use std::collections::HashMap;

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
use crate::auth::{self, Flow, Principal, Provider, SESSION_COOKIE};
use crate::error::{Error, Result};
use crate::messages::Message;

const FLOW_COOKIE: &str = "biatec_sign_in";

pub async fn methods(State(app): State<App>) -> Json<Value> {
    Json(json!({
        "local": true,
        "ldap": app.providers.directory.is_some(),
        "oidc": app.providers.oidc.is_some(),
        "github": app.providers.github.is_some(),
        "sign_up": app.auth.sign_up,
        // Invitations can be sent by e-mail.
        "mail": app.mailer.enabled() && app.auth.public_url.is_some(),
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
    app.db.end_session(&sha256(session)).await?;
    let cookie = auth::set_cookie(&app, SESSION_COOKIE, "", 0, "Strict");
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]))
}

pub async fn me(principal: Principal) -> Json<Principal> {
    Json(principal)
}

pub async fn oidc_start(State(app): State<App>) -> Result<Response> {
    start(&app, "oidc", app.providers.oidc.as_deref()).await
}

pub async fn github_start(State(app): State<App>) -> Result<Response> {
    start(&app, "github", app.providers.github.as_deref()).await
}

async fn start(app: &App, name: &'static str, provider: Option<&dyn Provider>) -> Result<Response> {
    let provider = provider.ok_or(Error::NotFound(Message::SignInMethodNotFound))?;
    let flow = Flow::new(name);
    let url = provider.start(&flow).await?;
    Ok(redirect(app, &url, &flow))
}

fn redirect(app: &App, url: &str, flow: &Flow) -> Response {
    // Lax, because the provider returns with a cross-site navigation.
    let cookie = auth::set_cookie(app, FLOW_COOKIE, &flow.secret, 600, "Lax");
    ([(header::SET_COOKIE, cookie)], Redirect::to(url)).into_response()
}

type Answer = Query<HashMap<String, String>>;

pub async fn oidc_callback(
    State(app): State<App>,
    Query(query): Answer,
    headers: HeaderMap,
) -> Result<Response> {
    returned(&app, &query, &headers, "oidc", app.providers.oidc.as_deref()).await
}

pub async fn github_callback(
    State(app): State<App>,
    Query(query): Answer,
    headers: HeaderMap,
) -> Result<Response> {
    returned(&app, &query, &headers, "github", app.providers.github.as_deref()).await
}

async fn returned(
    app: &App,
    query: &HashMap<String, String>,
    headers: &HeaderMap,
    name: &'static str,
    provider: Option<&dyn Provider>,
) -> Result<Response> {
    let provider = provider.ok_or(Error::NotFound(Message::SignInMethodNotFound))?;
    let sign_in = async {
        let (Some(state), Some(code)) = (query.get("state"), query.get("code")) else {
            return Err(Error::InvalidCredentials);
        };
        // Binds the answer to the browser that started the flow.
        let secret = auth::cookie(headers, FLOW_COOKIE).ok_or(Error::InvalidCredentials)?;
        let flow = Flow::resume(name, secret, state)?;
        let identity = provider.finish(&flow, code).await?;
        flow.finish(&*app.db).await?;
        auth::start_session(app, auth::register(&*app.db, identity).await?).await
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
