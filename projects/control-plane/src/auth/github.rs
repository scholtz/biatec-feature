//! Sign-in with GitHub. GitHub is no OpenID Connect provider for people, but
//! its OAuth flow is the same: authorization code with PKCE.

use std::time::Duration;

use async_trait::async_trait;
use reqwest::{Client, Url, header};
use serde::Deserialize;

use super::{Flow, Identity, Provider};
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

/// GitHub, or a GitHub Enterprise Server.
pub struct Github {
    config: GithubConfig,
}

impl Github {
    pub fn new(config: GithubConfig) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Provider for Github {
    async fn start(&self, flow: &Flow) -> Result<String> {
        let config = &self.config;
        // No scope is requested, so GitHub shows only the public profile.
        let url = Url::parse_with_params(
            &format!("{}/login/oauth/authorize", config.url),
            [
                ("client_id", config.client_id.as_str()),
                ("redirect_uri", &redirect_uri(config)),
                ("state", &flow.state()),
                ("code_challenge", &flow.challenge()),
                ("code_challenge_method", "S256"),
            ],
        )
        .map_err(failed)?;
        Ok(url.into())
    }

    async fn finish(&self, flow: &Flow, code: &str) -> Result<Identity> {
        let config = &self.config;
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
                ("code_verifier", &flow.verifier()),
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
            former_ids: vec![],
            provider: "github",
            external_id: profile.id.to_string(),
            display_name: profile.name.unwrap_or_else(|| profile.login.clone()),
            username: profile.login,
            groups: vec![],
        })
    }
}
