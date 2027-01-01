//! OpenID Connect: authorization code flow with PKCE, for Entra ID and others.

use std::time::Duration;

use async_trait::async_trait;
use jsonwebtoken::jwk::JwkSet;
use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use reqwest::{Client, Url};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Flow, Identity, Provider};
use crate::config::OidcConfig;
use crate::error::{Error, Result};

/// Signatures only. Symmetric algorithms would accept forged tokens.
const ALGORITHMS: [Algorithm; 7] = [
    Algorithm::RS256,
    Algorithm::RS384,
    Algorithm::RS512,
    Algorithm::PS256,
    Algorithm::ES256,
    Algorithm::ES384,
    Algorithm::EdDSA,
];

#[derive(Deserialize)]
struct Discovery {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    jwks_uri: String,
}

#[derive(Deserialize)]
struct Tokens {
    id_token: String,
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Unavailable(format!("OpenID Connect: {error}"))
}

fn client() -> Result<Client> {
    Client::builder().timeout(Duration::from_secs(10)).build().map_err(failed)
}

async fn get<T: for<'de> Deserialize<'de>>(client: &Client, url: &str) -> Result<T> {
    let response = client.get(url).send().await.and_then(|r| r.error_for_status());
    response.map_err(failed)?.json().await.map_err(failed)
}

async fn discover(client: &Client, config: &OidcConfig) -> Result<Discovery> {
    let base = config.issuer.trim_end_matches('/');
    let found: Discovery = get(client, &format!("{base}/.well-known/openid-configuration")).await?;
    if found.issuer.trim_end_matches('/') != base {
        return Err(failed(format!("the provider reports issuer '{}'", found.issuer)));
    }
    Ok(found)
}

fn redirect_uri(config: &OidcConfig) -> String {
    format!("{}/api/v1/auth/oidc/callback", config.public_url)
}

/// The provider that `OIDC_ISSUER` names.
pub struct Oidc {
    config: OidcConfig,
}

impl Oidc {
    pub fn new(config: OidcConfig) -> Self {
        Self { config }
    }
}

#[async_trait]
impl Provider for Oidc {
    async fn start(&self, flow: &Flow) -> Result<String> {
        let config = &self.config;
        let provider = discover(&client()?, config).await?;
        let url = Url::parse_with_params(
            &provider.authorization_endpoint,
            [
                ("response_type", "code"),
                ("client_id", &config.client_id),
                ("redirect_uri", &redirect_uri(config)),
                ("scope", &config.scopes),
                ("state", &flow.state()),
                ("nonce", &flow.nonce()),
                ("code_challenge", &flow.challenge()),
                ("code_challenge_method", "S256"),
            ],
        )
        .map_err(failed)?;
        Ok(url.into())
    }

    async fn finish(&self, flow: &Flow, code: &str) -> Result<Identity> {
        let config = &self.config;
        let client = client()?;
        let provider = discover(&client, config).await?;
        let response = client
            .post(&provider.token_endpoint)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", &redirect_uri(config)),
                ("client_id", &config.client_id),
                ("client_secret", &config.client_secret),
                ("code_verifier", &flow.verifier()),
            ])
            .send()
            .await
            .map_err(failed)?;
        if response.status().is_client_error() {
            return Err(Error::InvalidCredentials);
        }
        let tokens: Tokens =
            response.error_for_status().map_err(failed)?.json().await.map_err(failed)?;
        let keys: JwkSet = get(&client, &provider.jwks_uri).await?;
        let claims =
            verify(&tokens.id_token, &keys, &provider.issuer, &config.client_id, &flow.nonce())?;
        identity(claims, config)
    }
}

fn verify(
    token: &str,
    keys: &JwkSet,
    issuer: &str,
    audience: &str,
    nonce: &str,
) -> Result<Map<String, Value>> {
    let header = decode_header(token).map_err(failed)?;
    if !ALGORITHMS.contains(&header.alg) {
        return Err(failed("the token uses an algorithm that is not allowed"));
    }
    let key = match &header.kid {
        Some(id) => keys.find(id),
        None => keys.keys.first(),
    };
    let key = DecodingKey::from_jwk(key.ok_or_else(|| failed("unknown signing key"))?);
    let mut validation = Validation::new(header.alg);
    validation.set_issuer(&[issuer]);
    validation.set_audience(&[audience]);
    validation.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    let claims =
        decode::<Map<String, Value>>(token, &key.map_err(failed)?, &validation).map_err(failed)?;
    if claims.claims.get("nonce").and_then(Value::as_str) != Some(nonce) {
        return Err(failed("the nonce does not match"));
    }
    Ok(claims.claims)
}

fn identity(claims: Map<String, Value>, config: &OidcConfig) -> Result<Identity> {
    let text = |name: &str| claims.get(name).and_then(Value::as_str).map(str::to_owned);
    let subject = text("sub").ok_or_else(|| failed("the token has no subject"))?;
    let missing = || failed(format!("the token has no claim '{}'", config.id_claim.name()));
    let id = text(config.id_claim.name()).filter(|id| !id.is_empty()).ok_or_else(missing)?;
    let external_id = config.id_claim.key(&id);
    // One that looks like an id of the new claim could belong to somebody else.
    let follows = external_id != subject && config.id_claim.value(&subject).is_none();
    let username =
        text("preferred_username").or_else(|| text("email")).unwrap_or_else(|| subject.clone());
    let groups = claims.get(&config.groups_claim).and_then(Value::as_array);
    Ok(Identity {
        provider: "oidc",
        former_ids: follows.then_some(subject).into_iter().collect(),
        external_id,
        display_name: text("name").unwrap_or_else(|| username.clone()),
        username,
        groups: groups
            .into_iter()
            .flatten()
            .filter_map(|g| g.as_str().map(str::to_owned))
            .collect(),
    })
}
