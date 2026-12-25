use std::collections::HashMap;

use crate::db;
use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Redirect, Response};
use biatec_proto::sha256;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::Body;
use crate::App;
use crate::auth::{self, Flow, Identity, Principal, SESSION_COOKIE, github, oidc};
use crate::error::{Error, Result};
use crate::messages::Message;

const FLOW_COOKIE: &str = "biatec_sign_in";

pub async fn methods(State(app): State<App>) -> Json<Value> {
    Json(json!({
        "local": true,
        "ldap": app.auth.ldap.is_some(),
        "oidc": app.auth.oidc.is_some(),
        "github": app.auth.github.is_some(),
        "sign_up": app.auth.sign_up,
        "links": app.auth.links,
    }))
}

#[derive(Deserialize, JsonSchema)]
pub struct Login {
    /// `local` or `ldap`
    #[serde(default = "local")]
    method: String,
    username: String,
    password: String,
}

fn local() -> String {
    "local".into()
}

pub async fn login(State(app): State<App>, Body(login): Body<Login>) -> Result<Response> {
    let user = auth::login(&app, &login.method, &login.username, &login.password).await?;
    let cookie = auth::start_session(&app, user).await?;
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

pub async fn logout(State(app): State<App>, headers: HeaderMap) -> Result<impl IntoResponse> {
    // Without `Principal`, because this must not wait for others of the organization.
    let session = auth::cookie(&headers, SESSION_COOKIE).ok_or(Error::Unauthorized)?;
    auth::require_client(&headers)?;
    db::query("delete from sessions where hash = $1")
        .bind(sha256(session))
        .execute(&app.db)
        .await?;
    let cookie = auth::set_cookie(&app, SESSION_COOKIE, "", 0, "Strict");
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]))
}

pub async fn me(principal: Principal) -> Json<Principal> {
    Json(principal)
}

pub async fn oidc_start(State(app): State<App>) -> Result<Response> {
    let config = app.auth.oidc.as_ref().ok_or(Error::NotFound(Message::SignInMethodNotFound))?;
    let flow = Flow::new("oidc");
    let url = oidc::start(config, &flow).await?;
    Ok(redirect(&app, &url, &flow))
}

pub async fn github_start(State(app): State<App>) -> Result<Response> {
    let config = app.auth.github.as_ref().ok_or(Error::NotFound(Message::SignInMethodNotFound))?;
    let flow = Flow::new("github");
    let url = github::start(config, &flow)?;
    Ok(redirect(&app, &url, &flow))
}

fn redirect(app: &App, url: &str, flow: &Flow) -> Response {
    // Lax, because the provider returns with a cross-site navigation.
    let cookie = auth::set_cookie(app, FLOW_COOKIE, &flow.secret, 600, "Lax");
    ([(header::SET_COOKIE, cookie)], Redirect::to(url)).into_response()
}

pub async fn oidc_callback(
    State(app): State<App>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response> {
    let config = app.auth.oidc.as_ref().ok_or(Error::NotFound(Message::SignInMethodNotFound))?;
    returned(&app, &query, &headers, "oidc", async |flow, code| {
        oidc::finish(config, flow, code).await
    })
    .await
}

pub async fn github_callback(
    State(app): State<App>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response> {
    let config = app.auth.github.as_ref().ok_or(Error::NotFound(Message::SignInMethodNotFound))?;
    returned(&app, &query, &headers, "github", async |flow, code| {
        github::finish(config, flow, code).await
    })
    .await
}

async fn returned(
    app: &App,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
    provider: &'static str,
    finish: impl AsyncFnOnce(&Flow, &str) -> Result<Identity>,
) -> Result<Response> {
    let sign_in = async {
        let (Some(state), Some(code)) = (query.get("state"), query.get("code")) else {
            return Err(Error::InvalidCredentials);
        };
        // Binds the answer to the browser that started the flow.
        let secret = auth::cookie(headers, FLOW_COOKIE).ok_or(Error::InvalidCredentials)?;
        let flow = Flow::resume(provider, secret, state)?;
        let identity = finish(&flow, code).await?;
        flow.finish(&app.db).await?;
        auth::start_session(app, auth::register(&app.db, identity).await?).await
    };
    match sign_in.await {
        // The page load after a cross-site redirect would not send a strict
        // cookie, so the page navigates by itself.
        Ok(cookie) => Ok((
            [(header::SET_COOKIE, cookie), (header::CONTENT_TYPE, "text/html".into())],
            "<!doctype html><meta http-equiv=\"refresh\" content=\"0;url=/\">",
        )
            .into_response()),
        Err(error) => {
            tracing::warn!(?error, "sign-in with a provider failed");
            Ok(Redirect::to("/login?error=oidc").into_response())
        }
    }
}
