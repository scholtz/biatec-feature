//! The providers that people sign in with, against servers that play their part.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Form, Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use biatec_control_plane::auth::{Flow, Identity, Provider, github::Github, oidc::Oidc};
use biatec_control_plane::config::{GithubConfig, OidcConfig};
use biatec_control_plane::error::Error;
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::{Value, json};

type Fields = HashMap<String, String>;

async fn serve(router: impl FnOnce(&str) -> Router) -> String {
    let _ = biatec_control_plane::tls_provider().install_default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = router(&url);
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

fn query(address: &str) -> Fields {
    reqwest::Url::parse(address).unwrap().query_pairs().into_owned().collect()
}

#[tokio::test]
async fn github() {
    let sent = Arc::new(Mutex::new(Fields::new()));
    let seen = sent.clone();
    let url = serve(|_| {
        let token = post(move |Form(form): Form<Fields>| {
            let good = form["code"] == "good";
            *seen.lock().unwrap() = form;
            // GitHub answers `200` either way.
            let answer = match good {
                true => json!({"access_token": "t"}),
                false => json!({"error": "bad_verification_code"}),
            };
            async { Json(answer) }
        });
        let user = get(async |headers: HeaderMap| match headers["authorization"] == "Bearer t" {
            true => Ok(Json(json!({"id": 7, "login": "octo", "name": null}))),
            false => Err(StatusCode::UNAUTHORIZED),
        });
        Router::new().route("/login/oauth/access_token", token).route("/user", user)
    })
    .await;
    let github = Github::new(GithubConfig {
        client_id: "id".into(),
        client_secret: "secret".into(),
        public_url: "https://app.example".into(),
        url: url.clone(),
        api_url: url.clone(),
    });
    let flow = Flow::new("github");
    let address = github.start(&flow).await.unwrap();
    assert!(address.starts_with(&format!("{url}/login/oauth/authorize?")), "{address}");
    assert!(!address.contains(&flow.secret) && !address.contains(&flow.verifier()));
    let asked = query(&address);
    assert_eq!((&asked["state"], &asked["code_challenge"]), (&flow.state(), &flow.challenge()));
    assert!(!asked.contains_key("scope"), "only the public profile");

    let person = Identity {
        former_ids: vec![],
        provider: "github",
        external_id: "7".into(),
        username: "octo".into(),
        display_name: "octo".into(),
        groups: vec![],
    };
    assert_eq!(github.finish(&flow, "good").await.unwrap(), person);
    {
        let sent = sent.lock().unwrap();
        assert_eq!(sent["code_verifier"], flow.verifier());
        assert_eq!(sent["redirect_uri"], asked["redirect_uri"]);
    }
    let answer = github.finish(&flow, "bad").await;
    assert!(matches!(answer, Err(Error::InvalidCredentials)), "{answer:?}");
}

/// What the OpenID Connect server hands out next.
#[derive(Clone, Default)]
struct Token(Arc<Mutex<String>>);

async fn exchange(
    State(token): State<Token>,
    Form(form): Form<Fields>,
) -> Result<Json<Value>, StatusCode> {
    let good = form["code"] == "good" && form["client_secret"] == "secret";
    let token = token.0.lock().unwrap().clone();
    good.then(|| Json(json!({"id_token": token}))).ok_or(StatusCode::BAD_REQUEST)
}

struct Key {
    private: EncodingKey,
    public: Vec<u8>,
}

impl Key {
    fn new() -> Self {
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).unwrap();
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        Self {
            private: EncodingKey::from_ed_der(pkcs8.as_ref()),
            public: pair.public_key().as_ref().into(),
        }
    }

    fn sign(&self, claims: &Value) -> String {
        let header = Header { kid: Some("k".into()), ..Header::new(Algorithm::EdDSA) };
        encode(&header, claims, &self.private).unwrap()
    }
}

async fn openid(key: &Key, token: &Token, issuer: Option<&str>) -> (String, OidcConfig) {
    let keys = json!({"keys": [
        {"kty": "OKP", "crv": "Ed25519", "alg": "EdDSA", "kid": "k", "x": URL_SAFE_NO_PAD.encode(&key.public)},
    ]});
    let url = serve(|url| {
        let about = json!({
            "issuer": issuer.unwrap_or(url),
            "authorization_endpoint": format!("{url}/authorize"),
            "token_endpoint": format!("{url}/token"),
            "jwks_uri": format!("{url}/keys"),
        });
        Router::new()
            .route("/.well-known/openid-configuration", get(Json(about)))
            .route("/keys", get(Json(keys)))
            .route("/token", post(exchange))
            .with_state(token.clone())
    })
    .await;
    let config = OidcConfig {
        issuer: url.clone(),
        client_id: "id".into(),
        client_secret: "secret".into(),
        public_url: "https://app.example".into(),
        groups_claim: "groups".into(),
        id_claim: Default::default(),
        scopes: "openid".into(),
    };
    (url, config)
}

#[tokio::test]
async fn openid_connect() {
    let (key, token) = (Key::new(), Token::default());
    let (url, config) = openid(&key, &token, None).await;
    let oidc = Oidc::new(config.clone());
    let flow = Flow::new("oidc");
    let asked = query(&oidc.start(&flow).await.unwrap());
    assert_eq!((&asked["state"], &asked["nonce"]), (&flow.state(), &flow.nonce()));
    assert_eq!(asked["code_challenge"], flow.challenge());

    let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_secs();
    let claims = json!({
        "iss": url, "aud": "id", "sub": "7", "exp": now + 300, "nonce": flow.nonce(),
        "preferred_username": "carol", "name": "Carol", "groups": ["Admins", 5],
    });
    let hand_out = |next: String| *token.0.lock().unwrap() = next;
    hand_out(key.sign(&claims));
    let person = Identity {
        former_ids: vec![],
        provider: "oidc",
        external_id: "7".into(),
        username: "carol".into(),
        display_name: "Carol".into(),
        groups: vec!["Admins".into()],
    };
    assert_eq!(oidc.finish(&flow, "good").await.unwrap(), person);
    let answer = oidc.finish(&flow, "bad").await;
    assert!(matches!(answer, Err(Error::InvalidCredentials)), "{answer:?}");

    let changed = |name: &str, value: Value| {
        let mut claims = claims.clone();
        claims[name] = value;
        key.sign(&claims)
    };
    // Another claim that never changes, with the way from the old one.
    let entra = Oidc::new(OidcConfig { id_claim: "oid".parse().unwrap(), ..config });
    assert!(matches!(entra.finish(&flow, "good").await, Err(Error::Unavailable(_))));
    hand_out(changed("oid", json!("o7")));
    let known = Identity { external_id: "oid=o7".into(), former_ids: vec!["7".into()], ..person };
    assert_eq!(entra.finish(&flow, "good").await.unwrap(), known);
    // Such a `sub` could be the id of somebody else.
    let mut other = claims.clone();
    (other["oid"], other["sub"]) = (json!("o7"), json!("oid=o8"));
    hand_out(key.sign(&other));
    assert_eq!(entra.finish(&flow, "good").await.unwrap().former_ids, Vec::<String>::new());

    // Whoever has the public key could sign with it, if this algorithm was accepted.
    let symmetric = Header { kid: Some("k".into()), ..Header::new(Algorithm::HS256) };
    let public = EncodingKey::from_secret(&key.public);
    for (what, forged) in [
        ("issuer", changed("iss", json!("https://other.example"))),
        ("audience", changed("aud", json!("other"))),
        ("time", changed("exp", json!(now - 300))),
        ("nonce", changed("nonce", json!("other"))),
        ("no nonce", changed("nonce", Value::Null)),
        ("subject", changed("sub", Value::Null)),
        ("key", Key::new().sign(&claims)),
        ("algorithm", encode(&symmetric, &claims, &public).unwrap()),
    ] {
        hand_out(forged);
        let answer = oidc.finish(&flow, "good").await;
        assert!(matches!(answer, Err(Error::Unavailable(_))), "{what}: {answer:?}");
    }
}

#[tokio::test]
async fn another_issuer_is_refused() {
    let (key, token) = (Key::new(), Token::default());
    let (_, config) = openid(&key, &token, Some("https://other.example")).await;
    let oidc = Oidc::new(config);
    let answer = oidc.start(&Flow::new("oidc")).await;
    assert!(matches!(answer, Err(Error::Unavailable(_))), "{answer:?}");
}
