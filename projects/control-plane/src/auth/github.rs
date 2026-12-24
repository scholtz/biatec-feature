//! Sign-in with GitHub. GitHub is no OpenID Connect provider for people, but
//! its OAuth flow is the same: authorization code with PKCE.

use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use biatec_proto::sha256;
use reqwest::{Client, Url, header};
use serde::Deserialize;
use sqlx::PgPool;

use super::{Identity, secret};
use crate::config::GithubConfig;
use crate::error::{Error, Result};

#[derive(Deserialize)]
struct Tokens {
    /// GitHub answers `200` with an `error` for a wrong code.
    access_token: Option<String>,
}

#[derive(Deserialize)]
struct Profile {
    /// Stays the same when the person changes the login.
    id: u64,
    login: String,
    name: Option<String>,
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Unavailable(format!("GitHub: {error}"))
}

fn redirect_uri(config: &GithubConfig) -> String {
    format!("{}/api/v1/auth/github/callback", config.public_url)
}

/// Address for the browser, and the state that has to come back with it.
/// No scope is requested, so GitHub shows only the public profile.
pub async fn start(db: &PgPool, config: &GithubConfig) -> Result<(String, String)> {
    let (state, verifier) = (secret(""), secret(""));
    // The empty nonce keeps this flow apart from the one of OpenID Connect.
    sqlx::query(
        "insert into oidc_flows (state_hash, verifier, nonce, expires_at)
         values ($1, $2, '', now() + interval '10 minutes')",
    )
    .bind(sha256(&state))
    .bind(&verifier)
    .execute(db)
    .await?;
    let challenge = URL_SAFE_NO_PAD.encode(sha256(&verifier));
    let url = Url::parse_with_params(
        &format!("{}/login/oauth/authorize", config.url),
        [
            ("client_id", config.client_id.as_str()),
            ("redirect_uri", &redirect_uri(config)),
            ("state", &state),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ],
    )
    .map_err(failed)?;
    Ok((url.into(), state))
}

pub async fn finish(
    db: &PgPool,
    config: &GithubConfig,
    state: &str,
    code: &str,
) -> Result<Identity> {
    // Deleting makes each flow usable once.
    let verifier: Option<String> = sqlx::query_scalar(
        "delete from oidc_flows where state_hash = $1 and nonce = '' and expires_at > now()
         returning verifier",
    )
    .bind(sha256(state))
    .fetch_optional(db)
    .await?;
    let verifier = verifier.ok_or(Error::InvalidCredentials)?;

    let client = Client::builder()
        .timeout(Duration::from_secs(10))
        // GitHub refuses requests without a name.
        .user_agent("biatec-feature")
        .build()
        .map_err(failed)?;
    let tokens: Tokens = client
        .post(format!("{}/login/oauth/access_token", config.url))
        .header(header::ACCEPT, "application/json")
        .form(&[
            ("client_id", config.client_id.as_str()),
            ("client_secret", &config.client_secret),
            ("code", code),
            ("redirect_uri", &redirect_uri(config)),
            ("code_verifier", &verifier),
        ])
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(failed)?
        .json()
        .await
        .map_err(failed)?;
    let token = tokens.access_token.ok_or(Error::InvalidCredentials)?;
    let profile: Profile = client
        .get(format!("{}/user", config.api_url))
        .bearer_auth(token)
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(failed)?
        .json()
        .await
        .map_err(failed)?;
    Ok(Identity {
        provider: "github",
        external_id: profile.id.to_string(),
        display_name: profile.name.unwrap_or_else(|| profile.login.clone()),
        username: profile.login,
        groups: vec![],
    })
}
