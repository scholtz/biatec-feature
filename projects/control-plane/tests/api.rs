//! Tests of the API against PostgreSQL. `DATABASE_URL` must point to a server
//! on which databases can be created; every test gets its own.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use biatec_control_plane::config::{AuthConfig, Config};
use biatec_control_plane::grpc::SyncApi;
use biatec_control_plane::hub::Hub;
use biatec_control_plane::{App, api, internal, setup};
use biatec_engine::FlagSet;
use biatec_proto::sha256;
use biatec_proto::sync::sync_service_server::SyncService;
use biatec_proto::sync::{
    EvaluationCount, Exposure, MetricEvent, ReportEventsRequest, SnapshotContent,
};
use biatec_signing::{Statement, TrustedKeys};
use prost::Message;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

mod database;

const PASSWORD: &str = "correct horse battery";

struct Test {
    /// To look at what is stored, and to change it behind the back of the control plane.
    sql: PgPool,
    app: App,
    router: Router,
    _own: database::Own,
}

#[derive(Clone)]
struct User(String);

impl Test {
    async fn new() -> (Self, User) {
        let (db, sql, own) = database::create().await;
        let config = Config {
            database_url: String::new(),
            http_addr: "127.0.0.1:0".parse().unwrap(),
            grpc_addr: "127.0.0.1:0".parse().unwrap(),
            internal_addr: "127.0.0.1:0".parse().unwrap(),
            bootstrap_password: Some(PASSWORD.into()),
            admin_group: None,
            self_environment: "production".into(),
            signer: None,
            auth: AuthConfig {
                cookie_secure: true,
                ldap: None,
                oidc: None,
                github: None,
                sign_up: true,
                max_organizations: 200,
                links: Default::default(),
            },
        };
        // Twice, as with two replicas.
        setup::prepare(&*db, &config).await.unwrap();
        setup::prepare(&*db, &config).await.unwrap();
        let app = App {
            db: db.clone(),
            hub: Arc::new(Hub::new(db.clone(), config.signer)),
            auth: Arc::new(config.auth),
            self_environment: config.self_environment.into(),
            turns: Default::default(),
        };
        let test = Self { sql, router: api::router(app.clone()), app, _own: own };
        let admin = test.login("admin").await;
        (test, admin)
    }

    async fn send(&self, request: Request<Body>) -> (StatusCode, Value, Option<String>) {
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let cookie = response.headers().get(header::SET_COOKIE);
        let cookie = cookie.map(|c| c.to_str().unwrap().to_owned());
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or(Value::Null), cookie)
    }

    async fn login(&self, username: &str) -> User {
        let body = json!({"username": username, "password": PASSWORD}).to_string();
        let request = Request::post("/api/v1/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .unwrap();
        let (status, body, cookie) = self.send(request).await;
        assert_eq!(status, StatusCode::NO_CONTENT, "{body}");
        let cookie = cookie.unwrap();
        assert!(cookie.contains("HttpOnly") && cookie.contains("Secure"), "{cookie}");
        User(cookie.split(';').next().unwrap().to_owned())
    }

    async fn call(
        &self,
        user: &User,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("x-biatec-client", "test")
            .header(header::CONTENT_TYPE, "application/json");
        request = match user.0.starts_with("bft_") {
            true => request.header(header::AUTHORIZATION, format!("Bearer {}", user.0)),
            false => request.header(header::COOKIE, &user.0),
        };
        let request = request.body(Body::from(body.to_string())).unwrap();
        let (status, body, _) = self.send(request).await;
        (status, body)
    }

    async fn ok(&self, user: &User, method: &str, path: &str, body: Value) -> Value {
        let (status, body) = self.call(user, method, path, body).await;
        assert!(status.is_success(), "{method} {path}: {status} {body}");
        body
    }

    async fn fails(&self, user: &User, method: &str, path: &str, body: Value, code: &str) {
        let (status, body) = self.call(user, method, path, body).await;
        assert_eq!(body["error"]["code"], code, "{method} {path}: {status} {body}");
    }

    async fn user(&self, admin: &User, name: &str, role: &str, scope: Value) -> User {
        let created =
            self.ok(admin, "POST", "/users", json!({"username": name, "password": PASSWORD})).await;
        let mut binding = json!({"user_id": created["id"], "role": role});
        binding.as_object_mut().unwrap().extend(scope.as_object().unwrap().clone());
        self.ok(admin, "POST", "/role-bindings", binding).await;
        self.login(name).await
    }

    async fn shop(&self, admin: &User) {
        self.ok(admin, "POST", "/projects", json!({"key": "shop", "name": "Shop"})).await;
        let flag = json!({"key": "checkout", "type": "boolean"});
        self.ok(admin, "POST", "/projects/shop/flags", flag).await;
    }

    /// Published revision and variant for a context.
    async fn served(&self, environment: &str, context: Value) -> (u64, Option<String>) {
        self.app.hub.refresh().await.unwrap();
        let snapshot = self.app.hub.snapshot(environment, "shop").unwrap();
        let content = SnapshotContent::decode(snapshot.content.as_slice()).unwrap();
        let flags = FlagSet::parse(&content.flag_configuration).unwrap();
        let variant = flags.evaluate("checkout", &context, 0).unwrap().variant;
        (snapshot.revision, variant.map(str::to_owned))
    }
}

fn on() -> Value {
    json!({"enabled": true, "fallthrough": {"variant": "on"}})
}

const PRODUCTION: &str = "/projects/shop/flags/checkout/environments/production";
const DEVELOPMENT: &str = "/projects/shop/flags/checkout/environments/development";

#[tokio::test]
async fn every_route_needs_authentication() {
    let (test, _) = Test::new().await;
    for route in api::ROUTES {
        let path = route.path.replace("{id}", "00000000-0000-0000-0000-000000000000");
        let path = path.replace(['{', '}'], "");
        let request = Request::builder()
            .method(route.method.to_uppercase().as_str())
            .uri(format!("/api/v1{path}?version=1"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap();
        let (status, body, _) = test.send(request).await;
        assert_ne!(status, StatusCode::METHOD_NOT_ALLOWED, "{path}");
        assert_eq!(status == StatusCode::UNAUTHORIZED, !route.public, "{path}: {status} {body}");
    }
}

#[tokio::test]
async fn protected_environment_needs_a_second_person() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let editor = test.user(&admin, "eva", "editor", json!({"project": "shop"})).await;
    let approver = test.user(&admin, "adam", "approver", json!({"project": "shop"})).await;

    test.ok(&editor, "PUT", &format!("{DEVELOPMENT}?version=0"), on()).await;
    assert_eq!(test.served("development", json!({})).await.1.as_deref(), Some("on"));
    // Not even an administrator can skip the approval.
    for user in [&editor, &admin] {
        let path = format!("{PRODUCTION}?version=0");
        test.fails(user, "PUT", &path, on(), "approval_required").await;
    }
    assert_eq!(test.served("production", json!({})).await.1, None);

    let change = json!({"kind": "flag_config", "flag": "checkout", "environment": "production",
                        "config": on(), "version": 0});
    let proposal = json!({"title": "Launch", "changes": [change]});
    let requests = "/projects/shop/change-requests";
    let id = test.ok(&approver, "POST", requests, proposal.clone()).await["id"].clone();
    let approve = |id: &Value| format!("{requests}/{}/approve", id.as_str().unwrap());
    test.fails(&approver, "POST", &approve(&id), json!({}), "forbidden").await;
    test.fails(&editor, "POST", &approve(&id), json!({}), "forbidden").await;
    test.ok(&admin, "POST", &approve(&id), json!({})).await;
    assert_eq!(test.served("production", json!({})).await.1.as_deref(), Some("on"));
    test.fails(&admin, "POST", &approve(&id), json!({}), "conflict").await;

    // A request that is based on an outdated version is refused.
    test.fails(&editor, "POST", requests, proposal, "conflict").await;

    test.fails(&editor, "POST", &format!("{PRODUCTION}/kill"), json!({}), "forbidden").await;
    test.ok(&approver, "POST", &format!("{PRODUCTION}/kill"), json!({})).await;
    assert_eq!(test.served("production", json!({})).await.1, None);
}

#[tokio::test]
async fn protection_covers_indirect_changes() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let segment = |domain: &str| {
        json!({"key": "staff", "name": "Staff", "rule": {"conditions": [
            {"attribute": "email", "operator": "ends_with", "values": [domain]}]}})
    };
    let segments = "/projects/shop/segments/staff";
    // Harmless while nothing in production uses the segment.
    test.ok(&admin, "PUT", &format!("{segments}?version=0"), segment("@a.io")).await;
    test.ok(&admin, "PUT", &format!("{segments}?version=1"), segment("@b.io")).await;

    let config = json!({"enabled": true, "fallthrough": {"variant": "off"}, "rules": [
        {"conditions": [{"operator": "in_segment", "values": ["staff"]}],
         "serve": {"variant": "on"}}]});
    test.ok(&admin, "PATCH", "/environments/production", json!({"protected": false})).await;
    test.ok(&admin, "PUT", &format!("{PRODUCTION}?version=0"), config).await;
    test.ok(&admin, "PATCH", "/environments/production", json!({"protected": true})).await;
    let staff = json!({"email": "x@b.io"});
    let (revision, variant) = test.served("production", staff.clone()).await;
    assert_eq!(variant.as_deref(), Some("on"));

    let denied = "approval_required";
    test.fails(&admin, "PUT", &format!("{segments}?version=2"), segment("@c.io"), denied).await;
    let flag = "/projects/shop/flags/checkout?version=1";
    let variants = json!({"variants": {"on": false, "off": false}});
    test.fails(&admin, "PATCH", flag, variants, denied).await;
    test.fails(&admin, "PATCH", flag, json!({"archived": true}), denied).await;
    test.fails(&admin, "PATCH", flag, json!({"client_visible": true}), denied).await;
    test.fails(&admin, "DELETE", segments, json!({}), "invalid").await;
    let import = json!({"environments": ["production"], "definition": {"flags": {
        "new": {"state": "ENABLED", "variants": {"a": 1}, "defaultVariant": "a"}}}});
    test.fails(&admin, "POST", "/projects/shop/import/flagd", import, denied).await;
    test.fails(&admin, "DELETE", "/projects/shop", json!({}), "conflict").await;

    // Properties without effect on evaluation are free, and do not publish.
    test.ok(&admin, "PATCH", flag, json!({"description": "New checkout"})).await;
    assert_eq!(test.served("production", staff).await.0, revision);
}

#[tokio::test]
async fn concurrent_edits_conflict() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let path = format!("{DEVELOPMENT}?version=0");
    let edits = (0..8).map(|_| test.call(&admin, "PUT", &path, on()));
    let mut accepted = 0;
    for (status, body) in futures_join(edits).await {
        accepted += usize::from(status.is_success());
        assert!(status.is_success() || body["error"]["outdated"] == true, "{body}");
    }
    assert_eq!(accepted, 1);
}

async fn futures_join<F: Future>(futures: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut pending: Vec<_> = futures.map(Box::pin).collect();
    let mut done: Vec<Option<F::Output>> = pending.iter().map(|_| None).collect();
    std::future::poll_fn(|context| {
        for (future, slot) in pending.iter_mut().zip(&mut done) {
            if slot.is_none()
                && let std::task::Poll::Ready(output) = future.as_mut().poll(context)
            {
                *slot = Some(output);
            }
        }
        match done.iter().all(Option::is_some) {
            true => std::task::Poll::Ready(()),
            false => std::task::Poll::Pending,
        }
    })
    .await;
    done.into_iter().flatten().collect()
}

#[tokio::test]
async fn permissions_are_scoped() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scope = json!({"project": "shop", "environment": "development"});
    let user = test.user(&admin, "dev", "editor", scope).await;
    let projects = test.ok(&user, "GET", "/projects", json!({})).await;
    assert_eq!(projects.as_array().unwrap().len(), 1);
    test.fails(&user, "GET", "/projects/biatec-feature/flags", json!({}), "not_found").await;
    test.ok(&user, "PUT", &format!("{DEVELOPMENT}?version=0"), on()).await;
    let staging = "/projects/shop/flags/checkout/environments/staging?version=0";
    test.fails(&user, "PUT", staging, on(), "forbidden").await;
    // Variants affect all environments.
    let flag = "/projects/shop/flags/checkout?version=1";
    test.fails(&user, "PATCH", flag, json!({"owner": "me"}), "forbidden").await;
    for path in ["/users", "/tokens", "/edge-keys", "/role-bindings", "/audit"] {
        test.fails(&user, "GET", path, json!({}), "forbidden").await;
    }

    let token = json!({"name": "ci", "role": "viewer", "project": "shop"});
    let created = test.ok(&admin, "POST", "/tokens", token).await;
    let token = User(created["token"].as_str().unwrap().into());
    test.ok(&token, "GET", "/projects/shop/flags", json!({})).await;
    test.fails(&token, "PUT", &format!("{DEVELOPMENT}?version=1"), on(), "forbidden").await;
    let listed = test.ok(&admin, "GET", "/tokens", json!({})).await;
    assert!(!listed.to_string().contains(&token.0) && listed[0]["hash"].is_null());
    test.ok(&admin, "DELETE", &format!("/tokens/{}", created["id"].as_str().unwrap()), json!({}))
        .await;
    test.fails(&token, "GET", "/projects/shop/flags", json!({}), "unauthorized").await;
}

#[tokio::test]
async fn sign_in_is_hardened() {
    let (test, admin) = Test::new().await;
    let login = |username: &str, password: &str| {
        Request::post("/api/v1/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"username": username, "password": password}).to_string()))
            .unwrap()
    };
    assert_eq!(test.send(login("admin", "")).await.0, StatusCode::UNAUTHORIZED);
    for _ in 0..10 {
        assert_eq!(test.send(login("admin", "wrong")).await.0, StatusCode::UNAUTHORIZED);
    }
    assert_eq!(test.send(login("admin", PASSWORD)).await.0, StatusCode::TOO_MANY_REQUESTS);

    // The cookie alone is not enough to change something.
    let forged = Request::post("/api/v1/projects")
        .header(header::COOKIE, &admin.0)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"key":"x","name":"x"}"#))
        .unwrap();
    assert_eq!(test.send(forged).await.0, StatusCode::FORBIDDEN);

    test.ok(&admin, "POST", "/auth/logout", json!({})).await;
    test.fails(&admin, "GET", "/auth/me", json!({}), "unauthorized").await;
}

#[tokio::test]
async fn errors_use_the_language_of_the_caller() {
    let (test, _) = Test::new().await;
    let slovak: Value = serde_json::from_str(include_str!("../locales/sk.json")).unwrap();
    let english: Value = serde_json::from_str(include_str!("../locales/en.json")).unwrap();
    assert_ne!(slovak["SignInRequired"], english["SignInRequired"]);
    for (accepted, language, catalog) in
        [("sk-SK,en;q=0.8", "sk", &slovak), ("en", "en", &english), ("xx", "en", &english)]
    {
        let request = Request::get("/api/v1/projects")
            .header(header::ACCEPT_LANGUAGE, accepted)
            .body(Body::empty())
            .unwrap();
        let response = test.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(response.headers()[header::CONTENT_LANGUAGE], language);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        let body: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(body["error"]["message"], catalog["SignInRequired"], "{body}");
    }
}

#[tokio::test]
async fn audit_log_is_complete_and_append_only() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=0"), on()).await;
    let log = test.ok(&admin, "GET", "/audit?project=shop", json!({})).await;
    assert_eq!(log[0]["action"], "flag.enable");
    assert_eq!(log[0]["actor"], "admin (local)");
    assert_eq!(
        (&log[0]["before"]["enabled"], &log[0]["after"]["enabled"]),
        (&json!(false), &json!(true))
    );
    assert!(sqlx::query("delete from audit").execute(&test.sql).await.is_err());
    assert!(sqlx::query("update audit set actor = 'x'").execute(&test.sql).await.is_err());
}

#[tokio::test]
async fn flagd_definitions_can_be_imported() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let definition = json!({
        "$evaluators": {"staff": {"ends_with": [{"var": "email"}, "@a.io"]}},
        "metadata": {"flagSetId": "old-name", "team": "web", "tier": [1], "links": "document"},
        "flags": {"color": {"state": "ENABLED", "metadata": {"tier": 2, "links": ["x"], "none": null, "reason": "x"}, "variants": {"r": "red", "b": "blue"},
            "defaultVariant": "r", "targeting": {"if": [{"$ref": "staff"}, "b"]}}}});
    let mut body = json!({"environments": ["development"], "definition": definition});
    let long = "x".repeat(101);
    body["definition"]["metadata"][&long] = json!(1);
    let result = test.ok(&admin, "POST", "/projects/shop/import/flagd", body.clone()).await;
    let color = ["links", "none", "reason"].map(|name| ("color", name));
    let ignored: Vec<_> = [("*", "tier"), ("*", &long)]
        .into_iter()
        .chain(color)
        .map(|(flag, name)| json!({"flag": flag, "name": name}))
        .collect();
    assert_eq!(result, json!({"imported": ["color"], "ignored_metadata": ignored}));
    let shared: serde_json::Map<_, _> = (10..60).map(|i| (format!("a{i}"), json!(i))).collect();
    let flag = json!({"variants": {"a": "x"}, "defaultVariant": "a", "metadata": {"z": 1}});
    let many = json!({"environments": [], "definition":
        {"metadata": shared, "flags": {"many": flag}}});
    let result = test.ok(&admin, "POST", "/projects/shop/import/flagd", many).await;
    let ignored = json!([{"flag": "many", "name": "a59"}]);
    assert_eq!(result["ignored_metadata"], ignored, "the metadata of the flag come first");
    // What does not fit into a snapshot, now or when the flags are switched on.
    let full: serde_json::Map<_, _> =
        (0..50).map(|i| (format!("n{i}"), json!("x".repeat(1_000)))).collect();
    let flag = |text: usize| json!({"state": "ENABLED", "variants": {"a": "x".repeat(text)}, "defaultVariant": "a"});
    let import = |environments: Value, flags: Value| json!({"environments": environments, "definition": {"metadata": full, "flags": flags}});
    let twelve: serde_json::Map<_, _> = (0..12).map(|i| (format!("off{i}"), flag(1))).collect();
    for body in [
        import(json!([]), json!(twelve)),
        import(json!(["development"]), json!({"big": flag(2_000_000), "small": flag(1)})),
    ] {
        let result = test.ok(&admin, "POST", "/projects/shop/import/flagd", body).await;
        let ignored = result["ignored_metadata"].as_array().unwrap();
        assert_eq!(ignored.len(), 50);
        assert!(ignored.iter().all(|i| i["flag"] == "*"));
    }
    let trial = json!({"environment": "development", "flag": "color",
                       "context": {"email": "x@a.io"}});
    let result = test.ok(&admin, "POST", "/projects/shop/evaluate", trial).await;
    assert_eq!(result, json!({"value": "blue", "variant": "b", "reason": "TARGETING_MATCH"}));
    test.fails(&admin, "POST", "/projects/shop/import/flagd", body, "conflict").await;

    let path = "/projects/shop/flags/color";
    let flag = test.ok(&admin, "GET", path, Value::Null).await;
    assert_eq!(flag["metadata"], json!({"team": "web", "tier": 2}));
    let update = |metadata| json!({"metadata": metadata});
    let path = format!("{path}?version={}", flag["version"]);
    test.fails(&admin, "PATCH", &path, update(json!({"revision": 1})), "invalid").await;
    test.ok(&admin, "PATCH", &path, update(json!({"owner": "eva"}))).await;
    let snapshot: Vec<u8> = sqlx::query_scalar(
        "select content from snapshots where project = 'shop' and environment = 'development'
         order by revision desc limit 1",
    )
    .fetch_one(&test.sql)
    .await
    .unwrap();
    let content = SnapshotContent::decode(snapshot.as_slice()).unwrap();
    let definition: Value = serde_json::from_str(&content.flag_configuration).unwrap();
    assert_eq!(definition["flags"]["color"]["metadata"], json!({"owner": "eva"}));

    // A replica of the previous version published something else.
    let revisions = "select revision from snapshots where project = 'shop'
        and environment = 'development' order by revision desc limit 1";
    let last = async || sqlx::query_scalar::<_, i64>(revisions).fetch_one(&test.sql).await.unwrap();
    let before = last().await;
    setup::republish_projects(&*test.app.db).await;
    assert_eq!(last().await, before, "nothing to do");
    let spoil = "update snapshots set content = '', checksum = '' where revision = $1";
    sqlx::query(spoil).bind(before).execute(&test.sql).await.unwrap();
    setup::republish_projects(&*test.app.db).await;
    assert_eq!(last().await, before + 1);
}

#[tokio::test]
async fn experiment_from_start_to_result() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let experiments = "/projects/shop/experiments";
    let experiment = json!({"key": "cta", "name": "Button", "environment": "development",
        "flag": "checkout", "control_variant": "off",
        "metrics": [{"event": "purchase", "kind": "conversion"},
                    {"event": "revenue", "kind": "mean"}]});
    test.ok(&admin, "POST", experiments, experiment).await;
    let start = format!("{experiments}/cta/start");
    test.fails(&admin, "POST", &start, json!({}), "conflict").await;
    let split = |on: u32| {
        json!({"enabled": true, "fallthrough": {"split": [
            {"variant": "on", "weight": on}, {"variant": "off", "weight": 100_000 - on}]}})
    };
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=0"), split(50_000)).await;
    test.ok(&admin, "POST", &start, json!({})).await;
    test.fails(&admin, "PUT", &format!("{DEVELOPMENT}?version=1"), split(60_000), "conflict").await;

    let key = json!({"environment": "development", "name": "edge"});
    let key = test.ok(&admin, "POST", "/edge-keys", key).await["key"].as_str().unwrap().to_owned();
    test.app.hub.refresh().await.unwrap();
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let id: String =
        sqlx::query_scalar("select id::text from experiments").fetch_one(&test.sql).await.unwrap();
    let now = 4_000_000_000_000;
    let mut batch = ReportEventsRequest {
        batch_id: "7b0a4ae8-3c58-4a86-bb7d-0a4c1f0e8a11".into(),
        ..Default::default()
    };
    for unit in 0..2_000 {
        let (name, on) = (format!("u{unit}"), unit % 2 == 0);
        batch.exposures.push(Exposure {
            experiment_id: id.clone(),
            unit: name.clone(),
            variant: if on { "on" } else { "off" }.into(),
            timestamp_ms: now,
        });
        // 30% against 20%, plus an event before the exposure that must not count.
        let converts = (unit / 2) % 10 < if on { 3 } else { 2 };
        let mut event = |name_: &str, timestamp_ms, value| {
            batch.metrics.push(MetricEvent {
                project: "shop".into(),
                name: name_.into(),
                unit: name.clone(),
                value,
                timestamp_ms,
            });
        };
        event("purchase", now - 1, 1.0);
        event("unrelated", now, 1.0);
        if converts {
            event("purchase", now, 1.0);
            event("purchase", now + 1, 1.0);
            event("revenue", now, 10.0 + f64::from(unit % 7));
        }
    }
    // One unit that changes its variant.
    for variant in ["on", "off"] {
        batch.exposures.push(Exposure {
            experiment_id: id.clone(),
            unit: "flicker".into(),
            variant: variant.into(),
            timestamp_ms: now,
        });
    }
    batch.evaluations.push(EvaluationCount {
        project: "shop".into(),
        flag_key: "checkout".into(),
        variant: "on".into(),
        count: 5,
    });
    let request = |batch: &ReportEventsRequest, key: &str| {
        let mut request = tonic::Request::new(batch.clone());
        request.metadata_mut().insert("authorization", format!("Bearer {key}").parse().unwrap());
        request
    };
    // During an upgrade, the next version can have metrics that this one does not know.
    let metrics = "update experiments set metrics = $1";
    let next = json!([{"event": "purchase", "kind": "median", "window": 7}, {"event": "revenue"}]);
    let known: Value =
        sqlx::query_scalar("select metrics from experiments").fetch_one(&test.sql).await.unwrap();
    sqlx::query(metrics).bind(next).execute(&test.sql).await.unwrap();
    // A repeated delivery must not count twice.
    sync.report_events(request(&batch, &key)).await.unwrap();
    sync.report_events(request(&batch, &key)).await.unwrap();
    assert!(sync.report_events(request(&batch, "bfe_wrong")).await.is_err());
    sqlx::query(metrics).bind(known).execute(&test.sql).await.unwrap();
    // The edge must not send a batch forever that the database cannot store.
    let mut unusable = batch.clone();
    unusable.batch_id = uuid::Uuid::new_v4().to_string();
    unusable.metrics[0].unit = "a\0".into();
    let error = sync.report_events(request(&unusable, &key)).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::InvalidArgument);

    // An edge of the previous version accepts values whose square is out of range.
    sqlx::query(
        "insert into metric_events (project, environment, name, unit, value, at)
         select project, environment, m.name, unit, v, at + interval '1 minute' from metric_events m,
             unnest(array[1e200, -1e308, 1e-200]::float8[]) v where m.name = 'revenue'",
    )
    .execute(&test.sql)
    .await
    .unwrap();
    let results = test.ok(&admin, "GET", &format!("{experiments}/cta/results"), json!({})).await;
    let revenue = results["metrics"][1]["variants"][1]["mean"].as_f64().unwrap();
    assert!((3.0..5.0).contains(&revenue), "{revenue}");
    assert_eq!(results["units"], json!({"on": 1000, "off": 1000}));
    assert_eq!(results["excluded_units"], 1);
    assert_eq!(results["sample_ratio"]["mismatch"], false);
    let on = &results["metrics"][0]["variants"][1];
    assert_eq!((on["variant"].as_str(), on["mean"].as_f64()), (Some("on"), Some(0.3)));
    assert!((on["comparison"]["lift"].as_f64().unwrap() - 0.5).abs() < 1e-9);
    assert_eq!(on["verdict"], "better");
    let usage = test.ok(&admin, "GET", "/projects/shop/flags/checkout/usage", json!({})).await;
    assert_eq!(usage[0]["count"], 5);
    let stored: i64 =
        sqlx::query_scalar("select count(*) from metric_events where name = 'unrelated'")
            .fetch_one(&test.sql)
            .await
            .unwrap();
    assert_eq!(stored, 0);
    test.ok(&admin, "POST", &format!("{experiments}/cta/stop"), json!({})).await;
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=1"), split(60_000)).await;
}

#[tokio::test]
async fn own_flags_and_openapi() {
    let (test, admin) = Test::new().await;
    test.app.hub.refresh().await.unwrap();
    let body = json!({"context": {}});
    let flags = test.ok(&admin, "POST", "/self/ofrep/v1/evaluate/flags", body).await;
    assert_eq!(flags["flags"].as_array().unwrap().len(), 3);

    let document = test.ok(&admin, "GET", "/openapi.json", json!({})).await;
    assert!(document["components"]["schemas"]["FlagConfig"].is_object());
    // All references must resolve.
    let text = document.to_string();
    for part in text.split("#/components/schemas/").skip(1) {
        let name = part.split('"').next().unwrap();
        assert!(document["components"]["schemas"][name].is_object(), "{name}");
    }
}

#[tokio::test]
async fn metrics_show_edges_that_are_behind() {
    let (test, _) = Test::new().await;
    sqlx::query(
        "insert into edges (environment, instance_id, version, revisions, last_error)
         select 'production', 'current', '1', jsonb_object_agg(project, revision), ''
         from (select project, max(revision) as revision from snapshots
               where environment = 'production' group by project) s
         union all select 'production', 'old', '1', '{}', ''",
    )
    .execute(&test.sql)
    .await
    .unwrap();
    let request = Request::get("/metrics").body(Body::empty()).unwrap();
    let response = internal::router(test.app.db.clone()).oneshot(request).await.unwrap();
    let body = axum::body::to_bytes(response.into_body(), 100_000).await.unwrap();
    let text = String::from_utf8(body.to_vec()).unwrap();
    for line in [
        "biatec_control_plane_database_up 1",
        "biatec_control_plane_edges{environment=\"production\",state=\"current\"} 1",
        "biatec_control_plane_edges{environment=\"production\",state=\"behind\"} 1",
        "biatec_control_plane_edges{environment=\"development\",state=\"current\"} 0",
    ] {
        assert!(text.contains(line), "{line} is missing in\n{text}");
    }
}

#[tokio::test]
async fn projects_environments_and_keys_can_be_managed() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let none = Value::Null;

    // Projects
    let project = json!({"key": "Not valid", "name": "x"});
    test.fails(&admin, "POST", "/projects", project, "invalid").await;
    test.fails(&admin, "POST", "/projects", json!({"key": "shop", "name": "x"}), "conflict").await;
    let renamed =
        test.ok(&admin, "PATCH", "/projects/shop", json!({"description": "Our shop"})).await;
    assert_eq!((&renamed["name"], &renamed["description"]), (&json!("Shop"), &json!("Our shop")));
    let projects = test.ok(&admin, "GET", "/projects", none.clone()).await;
    let shop = projects.as_array().unwrap().iter().find(|p| p["key"] == "shop").unwrap();
    assert_eq!((&shop["flags"], &shop["open_change_requests"]), (&json!(1), &json!(0)));

    // Environments
    let qa = json!({"key": "qa", "name": "QA", "position": 9});
    test.ok(&admin, "POST", "/environments", qa.clone()).await;
    test.fails(&admin, "POST", "/environments", qa, "conflict").await;
    let bad = json!({"key": "Q A", "name": "QA"});
    test.fails(&admin, "POST", "/environments", bad, "invalid").await;
    // In the background, one after the other.
    let mut left = 100;
    while sqlx::query_scalar::<_, i64>("select count(*) from snapshots where environment = 'qa'")
        .fetch_one(&test.sql)
        .await
        .unwrap()
        < 2
    {
        left -= 1;
        assert!(left > 0, "a new environment gets all projects");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(test.served("qa", json!({})).await.0 >= 1);
    test.ok(&admin, "PATCH", "/environments/qa", json!({"protected": true})).await;
    test.fails(&admin, "DELETE", "/environments/qa", none.clone(), "conflict").await;
    test.fails(&admin, "PATCH", "/environments/nope", json!({"name": "x"}), "not_found").await;

    // SDK keys
    let keys = "/projects/shop/sdk-keys";
    for (kind, prefix) in [("server", "bfs_"), ("client", "bfc_")] {
        let body = json!({"environment": "qa", "kind": kind, "name": kind});
        let key = test.ok(&admin, "POST", keys, body).await;
        assert!(key["key"].as_str().unwrap().starts_with(prefix));
    }
    let listed = test.ok(&admin, "GET", keys, none.clone()).await;
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert!(listed[0].get("hash").is_none() && listed[0]["hint"].is_string());
    let path = format!("{keys}/{}", listed[0]["id"].as_str().unwrap());
    test.ok(&admin, "DELETE", &path, none.clone()).await;
    test.fails(&admin, "DELETE", &path, none.clone(), "not_found").await;

    // Edge keys select an environment, also after the hub reads them again.
    let body = json!({"environment": "qa", "name": "cluster"});
    let key = test.ok(&admin, "POST", "/edge-keys", body).await;
    let hash = biatec_proto::sha256(key["key"].as_str().unwrap());
    test.app.hub.refresh().await.unwrap();
    assert_eq!(test.app.hub.environment_of(&hash).as_deref(), Some("qa"));
    assert_eq!(test.app.hub.snapshots("qa").len(), 2);
    assert!(test.app.hub.snapshot("qa", "shop").unwrap().published_at > 1_700_000_000);
    let listed = test.ok(&admin, "GET", "/edge-keys", none.clone()).await;
    assert!(listed[0].get("hash").is_none());
    let path = format!("/edge-keys/{}", key["id"].as_str().unwrap());
    test.ok(&admin, "DELETE", &path, none.clone()).await;
    test.app.hub.refresh().await.unwrap();
    assert_eq!(test.app.hub.environment_of(&hash), None);
    assert_eq!(test.ok(&admin, "GET", "/edges", none.clone()).await, json!([]));

    // Things go away in the right order.
    test.ok(&admin, "PATCH", "/environments/qa", json!({"protected": false})).await;
    test.ok(&admin, "DELETE", "/environments/qa", none.clone()).await;
    test.fails(&admin, "DELETE", "/projects/biatec-feature", none.clone(), "conflict").await;
    sqlx::query(
        "insert into flag_configs (project, flag, environment, config, updated_by)
         values ('shop', 'checkout', 'production', '{\"enabled\": true}', 'test')",
    )
    .execute(&test.sql)
    .await
    .unwrap();
    test.fails(&admin, "DELETE", "/projects/shop", none.clone(), "conflict").await;
    sqlx::query("delete from flag_configs where project = 'shop'")
        .execute(&test.sql)
        .await
        .unwrap();
    test.ok(&admin, "DELETE", "/projects/shop", none.clone()).await;
    test.fails(&admin, "DELETE", "/projects/shop", none.clone(), "not_found").await;
    let log = test.ok(&admin, "GET", "/audit?target=shop&limit=1", none).await;
    assert_eq!(log[0]["action"], "project.delete");
}

#[tokio::test]
async fn users_roles_and_tokens_can_be_managed() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let none = Value::Null;

    // Users
    let user = |name: &str, password: &str| json!({"username": name, "password": password});
    test.fails(&admin, "POST", "/users", user(" ", PASSWORD), "invalid").await;
    test.fails(&admin, "POST", "/users", user("eva", "short"), "invalid").await;
    let eva = test.user(&admin, "eva", "viewer", json!({"project": "shop"})).await;
    let users = test.ok(&admin, "GET", "/users", none.clone()).await;
    let id = |name: &str| {
        let user = users.as_array().unwrap().iter().find(|u| u["username"] == name).unwrap();
        assert!(user.get("password_hash").is_none());
        format!("/users/{}", user["id"].as_str().unwrap())
    };
    test.fails(&admin, "PATCH", &id("admin"), json!({"disabled": true}), "conflict").await;
    test.ok(&eva, "GET", "/projects/shop/flags", none.clone()).await;
    let password = json!({"password": "another long password"});
    test.ok(&admin, "PATCH", &id("eva"), password).await;
    let (status, _) = test.call(&eva, "GET", "/auth/me", none.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "a new password ends all sessions");
    sqlx::query("update users set provider = 'ldap' where username = 'eva'")
        .execute(&test.sql)
        .await
        .unwrap();
    let password = json!({"password": "another long password"});
    test.fails(&admin, "PATCH", &id("eva"), password, "invalid").await;

    // Roles
    let bindings = "/role-bindings";
    let both = json!({"role": "viewer"});
    test.fails(&admin, "POST", bindings, both, "invalid").await;
    let unknown = json!({"group_name": "x", "role": "viewer", "project": "nope"});
    let (status, _) = test.call(&admin, "POST", bindings, unknown).await;
    assert!(status.is_client_error());
    let group = json!({"group_name": " Developers ", "role": "editor", "environment": "staging"});
    let group = test.ok(&admin, "POST", bindings, group).await;
    assert_eq!(group["group_name"], "developers");
    let path = format!("{bindings}/{}", group["id"].as_str().unwrap());
    test.ok(&admin, "DELETE", &path, none.clone()).await;
    let all = test.ok(&admin, "GET", bindings, none.clone()).await;
    let last = all.as_array().unwrap().iter().find(|b| b["role"] == "admin").unwrap();
    let path = format!("{bindings}/{}", last["id"].as_str().unwrap());
    test.fails(&admin, "DELETE", &path, none.clone(), "conflict").await;

    // Tokens
    let body = json!({"name": "ci", "role": "viewer", "project": "shop", "expires_in_days": 1});
    let created = test.ok(&admin, "POST", "/tokens", body).await;
    let token = User(created["token"].as_str().unwrap().to_owned());
    test.ok(&token, "GET", "/projects/shop/flags", none.clone()).await;
    test.fails(&token, "GET", "/users", none.clone(), "forbidden").await;
    let listed = test.ok(&admin, "GET", "/tokens", none.clone()).await;
    assert!(listed[0].get("hash").is_none());
    let expire = "update organization_tokens set expires_at = now() - interval '1 second'";
    sqlx::query(expire).execute(&test.sql).await.unwrap();
    let (status, _) = test.call(&token, "GET", "/projects/shop/flags", none.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let path = format!("/tokens/{}", created["id"].as_str().unwrap());
    test.ok(&admin, "DELETE", &path, none.clone()).await;
    test.fails(&admin, "DELETE", &path, none.clone(), "not_found").await;

    // Sign-out
    test.ok(&admin, "GET", "/auth/me", none.clone()).await;
    test.ok(&admin, "POST", "/auth/logout", none.clone()).await;
    let (status, _) = test.call(&admin, "GET", "/auth/me", none).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

/// Another person with an organization of their own, which has one project.
async fn stranger(test: &Test, admin: &User, name: &str) -> User {
    test.ok(admin, "POST", "/users", json!({"username": name, "password": PASSWORD})).await;
    let user = test.login(name).await;
    test.ok(&user, "POST", "/organizations", json!({"key": name, "name": name})).await;
    let project = json!({"key": "web", "name": "Web"});
    let created = test.ok(&user, "POST", "/projects", project).await;
    assert_eq!(created["key"], format!("{name}.web"));
    user
}

/// Everything that a route could show or change, with a name that is easy to
/// find in an answer.
async fn furnish(test: &Test, user: &User, project: &str) -> Vec<(&'static str, String)> {
    let base = format!("/projects/{project}");
    let id = |v: Value| v["id"].as_str().unwrap().to_owned();
    let split = json!({"split": [{"variant": "on", "weight": 50_000}, {"variant": "off", "weight": 50_000}]});
    let flag = json!({"key": "secret-flag", "type": "boolean"});
    test.ok(user, "POST", &format!("{base}/flags"), flag).await;
    let config = json!({"enabled": true, "fallthrough": split});
    let path = format!("{base}/flags/secret-flag/environments/development?version=0");
    test.ok(user, "PUT", &path, config).await;
    let segment = json!({"key": "secret-segment", "name": "s", "rule": {"match": "all",
        "conditions": [{"attribute": "a", "operator": "one_of", "values": ["b"]}]}});
    test.ok(user, "PUT", &format!("{base}/segments/secret-segment?version=0"), segment).await;
    let experiment = json!({"key": "secret-experiment", "name": "e", "environment": "development",
        "flag": "secret-flag", "control_variant": "off",
        "metrics": [{"event": "buy", "kind": "conversion"}]});
    test.ok(user, "POST", &format!("{base}/experiments"), experiment).await;
    let sdk_key = json!({"environment": "development", "kind": "server", "name": "secret-key"});
    let sdk_key = id(test.ok(user, "POST", &format!("{base}/sdk-keys"), sdk_key).await);
    let change = json!({"title": "secret-request", "changes": [{"kind": "flag",
        "flag": "secret-flag", "update": {"owner": "me"}, "version": 1}]});
    let request = id(test.ok(user, "POST", &format!("{base}/change-requests"), change).await);
    let token = json!({"name": "secret-token", "role": "viewer", "project": project});
    let token = id(test.ok(user, "POST", "/tokens", token).await);
    let invitation = json!({"role": "viewer", "project": project});
    let invitation = id(test.ok(user, "POST", "/invitations", invitation).await);
    let binding = test.ok(user, "GET", "/role-bindings", json!({})).await;
    vec![
        ("sdk-keys", sdk_key),
        ("change-requests", request),
        ("tokens", token),
        ("invitations", invitation),
        ("role-bindings", id(binding[0].clone())),
        ("users", binding[0]["user_id"].as_str().unwrap().to_owned()),
    ]
}

/// Every row of every table that belongs to an organization or project.
async fn everything(db: &PgPool, organization: &str) -> String {
    sqlx::query_scalar(
        "select jsonb_build_array(
             (select jsonb_agg(to_jsonb(t) order by key) from organizations t where key = $1),
             (select jsonb_agg(to_jsonb(t) order by key) from projects t where organization = $1),
             (select jsonb_agg(to_jsonb(t) order by id) from organization_roles t where organization = $1),
             (select jsonb_agg(to_jsonb(t) order by id) from organization_tokens t where organization = $1),
             (select jsonb_agg(to_jsonb(t) order by id) from invitations t where organization = $1),
             (select jsonb_agg(to_jsonb(t) order by id) from audit t where organization = $1),
             (select jsonb_agg(to_jsonb(t) order by key) from flags t where project like $1 || '.%'),
             (select jsonb_agg(to_jsonb(t) order by flag, environment) from flag_configs t where project like $1 || '.%'),
             (select jsonb_agg(to_jsonb(t) order by key) from segments t where project like $1 || '.%'),
             (select jsonb_agg(to_jsonb(t) order by key) from experiments t where project like $1 || '.%'),
             (select jsonb_agg(to_jsonb(t) order by id) from sdk_keys t where project like $1 || '.%'),
             (select jsonb_agg(to_jsonb(t) order by id) from change_requests t where project like $1 || '.%'),
             (select jsonb_agg(to_jsonb(t) order by project, environment, revision) from snapshots t where project like $1 || '.%')
         )::text",
    )
    .bind(organization)
    .fetch_one(db)
    .await
    .unwrap()
}

/// A valid body, so that a route is not refused only because of its body.
fn body_of(method: &str, path: &str) -> Value {
    let config = json!({"enabled": true, "fallthrough": {"variant": "on"}});
    match (method, path) {
        ("post", "/environments") => json!({"key": "x", "name": "x"}),
        ("post", "/edge-keys") => json!({"environment": "development", "name": "x"}),
        ("post", "/projects") => json!({"key": "web", "name": "x"}),
        ("post", "/projects/{project}/sdk-keys") => {
            json!({"environment": "development", "kind": "server", "name": "x"})
        }
        ("post", "/projects/{project}/flags") => json!({"key": "x", "type": "boolean"}),
        ("patch", "/projects/{project}/flags/{flag}") => json!({"owner": "x"}),
        ("put", "/projects/{project}/flags/{flag}/environments/{environment}") => config,
        ("post", "/projects/{project}/evaluate") => json!({"flag": "secret-flag",
            "environment": "development", "context": {}}),
        ("post", "/projects/{project}/import/flagd") => json!({"environments": [],
            "definition": {"flags": {"x": {"state": "ENABLED", "variants": {"a": "b"},
                "defaultVariant": "a"}}}}),
        ("put", "/projects/{project}/segments/{segment}") => json!({"key": "secret-segment",
            "name": "x", "rule": {"match": "all", "conditions": [
                {"attribute": "a", "operator": "one_of", "values": ["c"]}]}}),
        ("post", "/projects/{project}/change-requests") => json!({"title": "x", "changes": [{
            "kind": "flag", "flag": "secret-flag", "update": {"owner": "x"}, "version": 1}]}),
        ("post", "/projects/{project}/experiments") => json!({"key": "x", "name": "x",
            "environment": "development", "flag": "secret-flag", "control_variant": "off",
            "metrics": [{"event": "buy", "kind": "conversion"}]}),
        ("post", "/users") => json!({"username": "x", "password": PASSWORD}),
        ("patch", "/users/{id}") => json!({"disabled": true}),
        ("post", "/role-bindings") => json!({"group_name": "x", "role": "admin"}),
        ("post", "/tokens") => json!({"name": "x", "role": "admin", "project": "acme.web"}),
        ("post", "/invitations") => json!({"role": "admin", "project": "acme.web"}),
        ("post", "/invitations/accept") => json!({"invitation": "bfi_wrong"}),
        ("post", "/organizations") => json!({"key": "acme", "name": "x"}),
        ("patch", "/all-organizations/{organization}") => json!({"blocked": true}),
        ("post", "/auth/organization") | ("delete", "/organization") => {
            json!({"organization": "acme"})
        }
        _ => json!({}),
    }
}

/// The list of routes is the one of the router. A new route is checked without
/// a change here, and fails if it accepts or shows anything of another
/// organization.
#[tokio::test]
async fn no_route_reaches_another_organization() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let ids = furnish(&test, &acme, "acme.web").await;
    let evil = stranger(&test, &operator, "evil").await;
    furnish(&test, &evil, "evil.web").await;
    let evil_token = json!({"name": "ci", "role": "admin"});
    let evil_token = test.ok(&evil, "POST", "/tokens", evil_token).await;
    let evil_token = User(evil_token["token"].as_str().unwrap().into());
    let before = everything(&test.sql, "acme").await;

    for route in api::ROUTES.iter().filter(|r| r.path != "/auth/logout") {
        // Their identifiers in their project, and in our own one.
        for project in ["acme.web", "evil.web"] {
            if project == "evil.web" && !route.path.contains("{id}") {
                continue;
            }
            let mut path = route.path.replace("{project}", project);
            for (list, id) in &ids {
                path = path.replace(&format!("{list}/{{id}}"), &format!("{list}/{id}"));
            }
            for (name, value) in [
                ("{flag}", "secret-flag"),
                ("{segment}", "secret-segment"),
                ("{experiment}", "secret-experiment"),
                ("{environment}", "development"),
                ("{organization}", "acme"),
                ("{id}", "00000000-0000-0000-0000-000000000000"),
            ] {
                path = path.replace(name, value);
            }
            let query = match route.path {
                "/audit" => "?project=acme.web",
                _ => "?version=1",
            };
            for user in [&evil, &evil_token] {
                let body = body_of(route.method, route.path);
                let request = format!("{} {path}", route.method);
                let method = route.method.to_uppercase();
                let (status, answer) =
                    test.call(user, &method, &format!("{path}{query}"), body).await;
                assert_ne!(status, StatusCode::INTERNAL_SERVER_ERROR, "{request}: {answer}");
                if route.path.contains('{') {
                    let refused =
                        [StatusCode::NOT_FOUND, StatusCode::FORBIDDEN, StatusCode::CONFLICT];
                    assert!(refused.contains(&status), "{request}: {status} {answer}");
                }
                // An error repeats the name that was asked for.
                if route.method == "get" && !route.public && status.is_success() {
                    assert!(!answer.to_string().contains("acme"), "{request}: {answer}");
                }
                for (_, id) in &ids {
                    assert!(!answer.to_string().contains(id), "{request}: {answer}");
                }
                assert_eq!(before, everything(&test.sql, "acme").await, "{request} changed data");
            }
        }
    }
    let environments: i64 =
        sqlx::query_scalar("select count(*) from environments").fetch_one(&test.sql).await.unwrap();
    assert_eq!(environments, 3);
}

#[tokio::test]
async fn organizations_work_alone() {
    let (mut test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let bob = stranger(&test, &operator, "bob").await;
    let none = json!({});

    // One person can change production, until the organization asks for two.
    let flag = json!({"key": "checkout", "type": "boolean"});
    test.ok(&acme, "POST", "/projects/acme.web/flags", flag).await;
    let production = "/projects/acme.web/flags/checkout/environments/production?version=";
    test.ok(&acme, "PUT", &format!("{production}0"), on()).await;
    let listed = test.ok(&acme, "GET", "/environments", none.clone()).await;
    assert!(listed.as_array().unwrap().iter().all(|e| e["needs_approval"] == false), "{listed}");
    // The setting of the installation stays visible.
    assert!(listed.as_array().unwrap().iter().any(|e| e["protected"] == true), "{listed}");
    test.ok(&acme, "PATCH", "/organization", json!({"approvals": true})).await;
    let off = json!({"enabled": false, "fallthrough": {"variant": "on"}});
    test.fails(&acme, "PUT", &format!("{production}1"), off, "approval_required").await;

    // The project is served by the edges of the installation.
    test.app.hub.refresh().await.unwrap();
    assert!(test.app.hub.snapshot("production", "acme.web").is_some());

    // An invitation works once, and gives only what it says.
    let invitation = json!({"role": "viewer", "project": "acme.web"});
    let invitation = test.ok(&acme, "POST", "/invitations", invitation).await;
    let accept = json!({"invitation": invitation["invitation"]});
    test.ok(&bob, "POST", "/invitations/accept", accept.clone()).await;
    test.fails(&bob, "POST", "/invitations/accept", accept, "not_found").await;
    test.ok(&bob, "GET", "/projects/acme.web/flags", none.clone()).await;
    test.fails(&bob, "GET", "/users", none.clone(), "forbidden").await;
    test.fails(&bob, "GET", "/projects/bob.web/flags", none.clone(), "not_found").await;
    let mine = test.ok(&bob, "GET", "/organizations", none.clone()).await;
    assert_eq!(mine.as_array().unwrap().len(), 2, "{mine}");
    test.ok(&bob, "POST", "/auth/organization", json!({"organization": "bob"})).await;
    test.ok(&bob, "GET", "/projects/bob.web/flags", none.clone()).await;
    test.fails(&bob, "GET", "/projects/acme.web/flags", none.clone(), "not_found").await;

    // A removed member loses access, also when the session still points there.
    test.ok(&bob, "POST", "/auth/organization", json!({"organization": "acme"})).await;
    let bindings = test.ok(&acme, "GET", "/role-bindings", none.clone()).await;
    let viewer = bindings.as_array().unwrap().iter().find(|b| b["role"] == "viewer").unwrap();
    let path = format!("/role-bindings/{}", viewer["id"].as_str().unwrap());
    test.ok(&acme, "DELETE", &path, none.clone()).await;
    test.fails(&bob, "GET", "/projects/acme.web/flags", none.clone(), "not_found").await;
    test.ok(&bob, "GET", "/projects/bob.web/flags", none.clone()).await;
    // Without an invitation nobody can be added.
    let binding = json!({"user_id": viewer["user_id"], "role": "admin"});
    test.fails(&acme, "POST", "/role-bindings", binding, "not_found").await;

    // The next session starts in the organization of the last one.
    test.ok(&bob, "POST", "/organizations", json!({"key": "aaa", "name": "x"})).await;
    test.ok(&bob, "POST", "/auth/organization", json!({"organization": "bob"})).await;
    let bob = test.login("bob").await;
    assert_eq!(test.ok(&bob, "GET", "/auth/me", none.clone()).await["organization"], "bob");

    // The history of a deleted project can still be found.
    test.ok(&bob, "DELETE", "/projects/bob.web", none.clone()).await;
    let log = test.ok(&bob, "GET", "/audit?project=bob.web", none.clone()).await;
    assert!(log.as_array().unwrap().iter().any(|e| e["action"] == "project.delete"), "{log}");

    // Limits hold.
    for n in 0..4 {
        let project = json!({"key": format!("p{n}"), "name": "x"});
        test.ok(&acme, "POST", "/projects", project).await;
    }
    let project = json!({"key": "p5", "name": "x"});
    test.fails(&acme, "POST", "/projects", project, "conflict").await;
    let big = |key: &str, size| json!({"key": key, "type": "string", "variants": {"a": "x".repeat(size)}});
    test.fails(&acme, "POST", "/projects/acme.p0/flags", big("big", 140_000), "invalid").await;
    test.ok(&operator, "POST", "/projects", json!({"key": "own", "name": "x"})).await;
    test.ok(&operator, "POST", "/projects/own/flags", big("big", 140_000)).await;
    for key in ["a", "b"] {
        test.ok(&acme, "POST", "/projects/acme.p0/flags", big(key, 100_000)).await;
    }
    test.fails(&acme, "POST", "/projects/acme.p0/flags", big("c", 100_000), "invalid").await;
    for n in 0..1 {
        let organization = json!({"key": format!("bob{n}"), "name": "x"});
        test.ok(&bob, "POST", "/organizations", organization).await;
    }
    let organization = json!({"key": "bob3", "name": "x"});
    test.fails(&bob, "POST", "/organizations", organization, "conflict").await;
    let auth = AuthConfig { sign_up: true, max_organizations: 4, ..closed() };
    let full = App { auth: Arc::new(auth), ..test.app.clone() };
    let router = std::mem::replace(&mut test.router, api::router(full));
    let organization = json!({"key": "late", "name": "x"});
    test.fails(&acme, "POST", "/organizations", organization, "forbidden").await;
    // Also when several people take the last place at once.
    let mut people = vec![];
    for n in 0..4 {
        let name = format!("person{n}");
        let account = json!({"username": name, "password": PASSWORD});
        test.ok(&operator, "POST", "/users", account).await;
        people.push(test.login(&name).await);
    }
    let places: i64 = sqlx::query_scalar("select count(*) from organizations")
        .fetch_one(&test.sql)
        .await
        .unwrap();
    let auth = AuthConfig { sign_up: true, max_organizations: places + 1, ..closed() };
    test.router = api::router(App { auth: Arc::new(auth), ..test.app.clone() });
    let answers = futures_join(people.iter().enumerate().map(|(n, person)| {
        let body = json!({"key": format!("p{n}"), "name": "x"});
        test.call(person, "POST", "/organizations", body)
    }))
    .await;
    assert_eq!(answers.iter().filter(|(s, _)| s.is_success()).count(), 1, "{answers:?}");
    test.router = router;

    // Leaving removes everything, also the history, and nothing of others.
    let wrong = json!({"organization": "bob"});
    test.fails(&acme, "DELETE", "/organization", wrong, "conflict").await;
    let bobs = everything(&test.sql, "bob").await;
    test.ok(&acme, "DELETE", "/organization", json!({"organization": "acme"})).await;
    assert_eq!(everything(&test.sql, "acme").await, everything(&test.sql, "never").await);
    assert_eq!(bobs, everything(&test.sql, "bob").await);
    let own = json!({"organization": "default"});
    test.fails(&operator, "DELETE", "/organization", own, "conflict").await;
    // Outside of that, the history still cannot be changed.
    assert!(sqlx::query("delete from audit").execute(&test.sql).await.is_err());
}

fn closed() -> AuthConfig {
    AuthConfig {
        cookie_secure: true,
        ldap: None,
        oidc: None,
        github: None,
        sign_up: false,
        max_organizations: 200,
        links: Default::default(),
    }
}

#[tokio::test]
async fn organizations_can_be_closed_to_the_public() {
    let (mut test, admin) = Test::new().await;
    test.app.auth = Arc::new(closed());
    test.router = api::router(test.app.clone());
    let user = test.user(&admin, "dev", "editor", json!({})).await;
    let body = |n: usize| json!({"key": format!("acme{n}"), "name": "Acme"});
    test.fails(&user, "POST", "/organizations", body(0), "forbidden").await;
    // The operator has no limit.
    for n in 0..5 {
        test.ok(&admin, "POST", "/organizations", body(n)).await;
        let own = json!({"organization": "default"});
        test.ok(&admin, "POST", "/auth/organization", own).await;
    }
}

#[tokio::test]
async fn administrators_of_a_part_create_its_keys() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    test.ok(&admin, "POST", "/projects", json!({"key": "other", "name": "x"})).await;
    let part = json!({"project": "shop", "environment": "staging"});
    let user = test.user(&admin, "part", "admin", part).await;
    let key =
        |environment: &str| json!({"environment": environment, "kind": "client", "name": "x"});
    test.ok(&user, "POST", "/projects/shop/sdk-keys", key("staging")).await;
    test.fails(&user, "POST", "/projects/shop/sdk-keys", key("production"), "forbidden").await;
    test.fails(&user, "POST", "/projects/other/sdk-keys", key("staging"), "not_found").await;
}

#[tokio::test]
async fn the_operator_can_block_an_organization() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    furnish(&test, &acme, "acme.web").await;
    let token = test.ok(&acme, "POST", "/tokens", json!({"name": "ci", "role": "admin"})).await;
    let token = User(token["token"].as_str().unwrap().into());
    let keys = async || {
        test.app.hub.refresh().await.unwrap();
        let snapshot = test.app.hub.snapshot("development", "acme.web").unwrap();
        SnapshotContent::decode(snapshot.content.as_slice()).unwrap().sdk_keys.len()
    };
    let before = keys().await;
    assert!(before > 0);
    let block = |blocked: bool| json!({"blocked": blocked});
    let path = "/all-organizations/acme";
    test.fails(&acme, "PATCH", path, block(true), "forbidden").await;
    test.fails(&operator, "PATCH", "/all-organizations/default", block(true), "not_found").await;
    test.ok(&operator, "PATCH", path, block(true)).await;
    let listed = test.ok(&operator, "GET", "/all-organizations", json!({})).await;
    let listed = listed.as_array().unwrap().iter().find(|o| o["key"] == "acme").unwrap();
    assert_eq!((&listed["blocked"], &listed["projects"]), (&json!(true), &json!(1)));
    test.fails(&token, "GET", "/projects", json!({}), "unauthorized").await;
    test.fails(&acme, "GET", "/projects/acme.web/flags", json!({}), "not_found").await;
    assert_eq!(keys().await, 0);
    let next = json!({"key": "acme2", "name": "x"});
    test.fails(&acme, "POST", "/organizations", next, "forbidden").await;
    test.ok(&operator, "PATCH", path, block(false)).await;
    test.ok(&token, "GET", "/projects/acme.web/flags", json!({})).await;
    assert_eq!(keys().await, before);

    test.fails(&acme, "DELETE", path, json!({}), "forbidden").await;
    test.fails(&operator, "DELETE", path, json!({}), "not_found").await;
    test.fails(&operator, "DELETE", "/all-organizations/default", json!({}), "not_found").await;
    test.ok(&operator, "PATCH", path, block(true)).await;
    test.ok(&operator, "DELETE", path, json!({})).await;
    let left: i64 = sqlx::query_scalar(
        "select (select count(*) from organizations where key = 'acme')
             + (select count(*) from projects where organization = 'acme')
             + (select count(*) from audit where organization = 'acme')",
    )
    .fetch_one(&test.sql)
    .await
    .unwrap();
    assert_eq!(left, 0);
    let log = test.ok(&operator, "GET", "/audit", json!({})).await;
    assert_eq!(log[0]["action"], "organization.delete");
}

#[tokio::test]
async fn snapshots_are_signed() {
    let (mut test, admin) = Test::new().await;
    assert_eq!(test.ok(&admin, "GET", "/signing-key", json!({})).await, Value::Null);
    test.app.hub.refresh().await.unwrap();
    let unsigned = test.app.hub.snapshot("production", setup::OWN_PROJECT).unwrap();
    assert!(unsigned.signature.is_empty() && unsigned.signing_key.is_empty());

    let signer = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8=".parse().unwrap();
    test.app.hub = Arc::new(Hub::new(test.app.db.clone(), Some(signer)));
    test.router = api::router(test.app.clone());
    let key = test.ok(&admin, "GET", "/signing-key", json!({})).await;
    let trusted: TrustedKeys = key["public_key"].as_str().unwrap().parse().unwrap();
    test.app.hub.refresh().await.unwrap();
    let snapshots = test.app.hub.snapshots("production");
    assert!(!snapshots.is_empty());
    for s in snapshots {
        assert_eq!(s.signing_key, key["id"]);
        let content = SnapshotContent::decode(s.content.as_slice()).unwrap();
        let statement = Statement {
            project: &s.project,
            environment: "production",
            revision: s.revision,
            schema_version: s.schema_version,
            content: &sha256(&s.content),
            definition: &sha256(&content.flag_configuration),
        };
        trusted.verify(&statement, &s.signing_key, &s.signature).unwrap();
    }
}

/// Small requests with a large effect.
#[tokio::test]
async fn lists_and_imports_have_a_limited_size() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let base = "/projects/acme.web";
    let flags = |n: usize| -> serde_json::Map<String, Value> {
        (0..n).map(|n| (format!("f{n}"), json!({"variants": {"a": 1}}))).collect()
    };
    let import = |environments: Value, n: usize| json!({"environments": environments, "definition": {"flags": flags(n)}});
    let path = format!("{base}/import/flagd");
    test.fails(&acme, "POST", &path, import(json!(["none"]), 1), "not_found").await;
    test.fails(&acme, "POST", &path, import(json!(["staging"]), 201), "conflict").await;
    test.ok(&acme, "POST", &path, import(json!(vec!["staging"; 1_000]), 2)).await;

    let metrics = vec![json!({"event": "buy", "kind": "conversion"}); 21];
    let experiment = json!({"key": "e", "name": "e", "environment": "staging", "flag": "f0",
        "control_variant": "a", "metrics": metrics});
    let path = format!("{base}/experiments");
    test.fails(&acme, "POST", &path, experiment, "conflict").await;

    // Many small objects need much more memory than their text.
    let custom = json!({"enabled": false, "fallthrough": {"variant": "a"},
        "custom": {"and": vec![json!({"!": 1}); 5_000]}});
    let path = format!("{base}/flags/f0/environments/development?version=0");
    test.fails(&acme, "PUT", &path, custom, "invalid").await;

    sqlx::query(
        "insert into audit (actor, action, target, organization, quota, after)
         select 'x', 'x', n::text, 'acme', 'change', to_jsonb((
             select string_agg(md5(random()::text || m), '') from generate_series(1, 32000) m))
         from generate_series(1, 11) n",
    )
    .execute(&test.sql)
    .await
    .unwrap();
    let page = test.ok(&acme, "GET", "/audit", json!({})).await;
    let page = page.as_array().unwrap();
    assert!((1..11).contains(&page.len()), "{}", page.len());
    let next = format!("/audit?before={}", page.last().unwrap()["id"]);
    assert!(!test.ok(&acme, "GET", &next, json!({})).await.as_array().unwrap().is_empty());
    let flag = json!({"key": "more", "type": "boolean"});
    test.fails(&acme, "POST", &format!("{base}/flags"), flag, "conflict").await;
}

/// The rights are read before the body, and it can take its time.
#[tokio::test]
async fn a_removed_administrator_cannot_finish_a_request() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let bob = stranger(&test, &operator, "bob").await;
    let invitation = test.ok(&acme, "POST", "/invitations", json!({"role": "admin"})).await;
    let accept = json!({"invitation": invitation["invitation"]});
    test.ok(&bob, "POST", "/invitations/accept", accept).await;
    let db = test.sql.clone();
    let late = futures::stream::once(async move {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let remove = "delete from organization_roles where organization = 'acme' and user_id =
            (select id from users where username = 'bob')";
        sqlx::query(remove).execute(&db).await.unwrap();
        Ok::<_, std::io::Error>(json!({"name": "back", "role": "admin"}).to_string())
    });
    let request = |method: &str, path: &str, body: Body| {
        Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header("x-biatec-client", "test")
            .header("x-biatec-organization", "acme")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, &bob.0)
            .body(body)
            .unwrap()
    };
    let later = |body: Value| {
        Body::from_stream(futures::stream::once(async move {
            tokio::time::sleep(Duration::from_millis(1_000)).await;
            Ok::<_, std::io::Error>(body.to_string())
        }))
    };
    let key = json!({"environment": "production", "kind": "server", "name": "x"});
    let own = json!({"organization": "acme"});
    let answers = futures_join(
        [
            request("POST", "/tokens", Body::from_stream(late)),
            request("POST", "/projects/acme.web/sdk-keys", later(key)),
            request("DELETE", "/organization", later(own)),
        ]
        .into_iter()
        .map(|request| test.send(request)),
    )
    .await;
    assert!(answers.iter().all(|a| a.0 == StatusCode::CONFLICT), "{answers:?}");
    let keys = test.ok(&acme, "GET", "/projects/acme.web/sdk-keys", json!({})).await;
    assert_eq!(keys, json!([]));
    assert_eq!(test.ok(&acme, "GET", "/tokens", json!({})).await, json!([]));
    test.fails(&acme, "DELETE", "/projects/acme.none", json!({}), "not_found").await;
}

/// Requests whose body never arrives do not take the turns of the others.
#[tokio::test]
async fn slow_senders_do_not_block_their_organization() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let mut slow = tokio::task::JoinSet::new();
    for _ in 0..10 {
        let request = Request::post("/api/v1/projects/acme.web/flags")
            .header("x-biatec-client", "test")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, &acme.0)
            .body(Body::from_stream(futures::stream::pending::<Result<Vec<u8>, std::io::Error>>()))
            .unwrap();
        slow.spawn(test.router.clone().oneshot(request));
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let flag = json!({"key": "f", "type": "boolean"});
    let request = test.ok(&acme, "POST", "/projects/acme.web/flags", flag);
    tokio::time::timeout(Duration::from_secs(10), request).await.unwrap();
    assert!(slow.try_join_next().is_none(), "they still wait");
}

/// Slow results have a place of their own, and turning off never waits for them.
#[tokio::test]
async fn slow_results_do_not_block_the_kill_switch() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    furnish(&test, &acme, "acme.web").await;
    let base = "/projects/acme.web";
    let mut lock = test.sql.begin().await.unwrap();
    sqlx::query("lock table metric_events").execute(&mut *lock).await.unwrap();
    let mut slow = tokio::task::JoinSet::new();
    for _ in 0..8 {
        let request = Request::get(format!("/api/v1{base}/experiments/secret-experiment/results"))
            .header(header::COOKIE, &acme.0)
            .body(Body::empty())
            .unwrap();
        slow.spawn(test.router.clone().oneshot(request));
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    let path = format!("{base}/flags/secret-flag/environments/development/kill");
    let kill = test.ok(&acme, "POST", &path, json!({}));
    tokio::time::timeout(Duration::from_secs(10), kill).await.unwrap();
    assert!(slow.try_join_next().is_none(), "they still wait");
    lock.rollback().await.unwrap();
    while let Some(answer) = slow.join_next().await {
        assert_eq!(answer.unwrap().unwrap().status(), StatusCode::OK);
    }

    // Whoever is removed while waiting gets nothing.
    let mut lock = test.sql.begin().await.unwrap();
    sqlx::query("lock table metric_events").execute(&mut *lock).await.unwrap();
    let request = Request::get(format!("/api/v1{base}/experiments/secret-experiment/results"))
        .header(header::COOKIE, &acme.0)
        .body(Body::empty())
        .unwrap();
    let late = tokio::spawn(test.router.clone().oneshot(request));
    tokio::time::sleep(Duration::from_millis(500)).await;
    sqlx::query("delete from organization_roles where organization = 'acme'")
        .execute(&test.sql)
        .await
        .unwrap();
    lock.rollback().await.unwrap();
    assert_eq!(late.await.unwrap().unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
}

/// A new environment publishes all projects, but never holds two of them.
#[tokio::test]
async fn a_new_environment_does_not_hold_up_other_organizations() {
    let (test, operator) = Test::new().await;
    for name in ["acme", "bob", "zed"] {
        let user = stranger(&test, &operator, name).await;
        furnish(&test, &user, &format!("{name}.web")).await;
    }
    let mut lock = test.sql.begin().await.unwrap();
    let hold = "select 1 from projects where key = 'bob.web' for update";
    sqlx::query(hold).execute(&mut *lock).await.unwrap();
    let create = test.ok(&operator, "POST", "/environments", json!({"key": "qa", "name": "QA"}));
    tokio::time::timeout(Duration::from_secs(5), create).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let published = "select count(*) from snapshots where environment = 'qa' and project = $1";
    let count = async |project: &str| -> i64 {
        sqlx::query_scalar(published).bind(project).fetch_one(&test.sql).await.unwrap()
    };
    assert_eq!(count("acme.web").await, 1);
    let acme = test.login("acme").await;
    let path = "/projects/acme.web/flags/secret-flag/environments/development/kill";
    let kill = test.ok(&acme, "POST", path, json!({}));
    tokio::time::timeout(Duration::from_secs(5), kill).await.unwrap();
    // The project disappears while the publishing waits for it.
    sqlx::query("delete from projects where key = 'bob.web'").execute(&mut *lock).await.unwrap();
    lock.commit().await.unwrap();
    // The one after it.
    let mut left = 100;
    while count("zed.web").await == 0 {
        left -= 1;
        assert!(left > 0, "goes on after a deleted project");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(count("bob.web").await, 0);
}

/// An account alone, which anybody can get with GitHub, shows nothing. The key that
/// checks signatures is public.
#[tokio::test]
async fn people_without_a_role_see_nothing() {
    let (test, operator) = Test::new().await;
    test.ok(&operator, "POST", "/users", json!({"username": "eve", "password": PASSWORD})).await;
    let eve = test.login("eve").await;
    for route in api::ROUTES.iter().filter(|r| r.method == "get" && !r.public) {
        if route.path.contains('{') {
            continue;
        }
        let (status, answer) = test.call(&eve, "GET", route.path, json!({})).await;
        let own = matches!(route.path, "/me" | "/auth/me" | "/signing-key");
        let nothing = status == StatusCode::FORBIDDEN || answer == json!([]);
        assert!(own || nothing, "{}: {status} {answer}", route.path);
    }
}

/// GitHub signs people in, and never by the name that they can choose.
#[tokio::test]
async fn sign_in_with_github() {
    let _ = biatec_control_plane::tls_provider().install_default();
    use axum::routing::{get, post};
    let github = Router::new()
        .route(
            "/login/oauth/access_token",
            post(|body: String| async move {
                match body.contains("code=good") && body.contains("code_verifier=") {
                    true => axum::Json(json!({"access_token": "t"})),
                    false => axum::Json(json!({"error": "bad_verification_code"})),
                }
            }),
        )
        .route(
            "/user",
            get(|| async { axum::Json(json!({"id": 7, "login": "admin", "name": null})) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, github).await });

    let (mut test, _) = Test::new().await;
    test.app.auth = Arc::new(AuthConfig {
        cookie_secure: true,
        ldap: None,
        oidc: None,
        github: Some(biatec_control_plane::config::GithubConfig {
            client_id: "id".into(),
            client_secret: "secret".into(),
            public_url: "https://app.example".into(),
            url: url.clone(),
            api_url: url,
        }),
        sign_up: true,
        max_organizations: 200,
        links: Default::default(),
    });
    test.router = api::router(test.app.clone());
    for (code, accepted) in [("good", true), ("bad", false)] {
        let start = Request::get("/api/v1/auth/github/start").body(Body::empty()).unwrap();
        let start = test.router.clone().oneshot(start).await.unwrap();
        assert_eq!(start.status(), StatusCode::SEE_OTHER);
        let value = |name| start.headers().get(name).unwrap().to_str().unwrap();
        let cookie = value(header::SET_COOKIE).split(';').next().unwrap().to_owned();
        let address = reqwest::Url::parse(value(header::LOCATION)).unwrap();
        let state = address.query_pairs().find(|(name, _)| name == "state").unwrap().1;
        assert!(!address.as_str().contains(cookie.split_once('=').unwrap().1), "stays secret");
        let callback = format!("/api/v1/auth/github/callback?state={state}&code={code}");
        // Another browser cannot finish the flow.
        let foreign = Request::get(&callback).body(Body::empty()).unwrap();
        assert!(test.send(foreign).await.2.is_none());
        let finish =
            || Request::get(&callback).header(header::COOKIE, &cookie).body(Body::empty()).unwrap();
        let session = test.send(finish()).await.2;
        assert_eq!(session.is_some(), accepted, "{code}");
        if let Some(session) = session {
            let user = User(session.split(';').next().unwrap().to_owned());
            let me = test.ok(&user, "GET", "/auth/me", json!({})).await;
            assert_eq!(me["name"], "admin (github)");
            assert_eq!(me["grants"], json!([]));
            test.fails(&user, "GET", "/users", json!({}), "forbidden").await;
            // Nothing tells which projects of the operator exist.
            for project in ["biatec-feature", "invented"] {
                let (path, flag) =
                    (format!("/projects/{project}/flags"), json!({"key": "a", "type": "boolean"}));
                test.fails(&user, "POST", &path, flag, "not_found").await;
            }
            test.fails(&user, "POST", "/projects", json!({"key": "a", "name": "a"}), "forbidden")
                .await;
            // The operator keeps no record of when others sign in.
            let sign_ins: Vec<String> =
                sqlx::query_scalar("select actor from audit where action = 'auth.login'")
                    .fetch_all(&test.sql)
                    .await
                    .unwrap();
            assert_eq!(sign_ins, ["admin (local)"]);
            // Once only.
            assert!(test.send(finish()).await.2.is_none());
            // Only sign-ins that worked store something, not everybody who starts one.
            let stored: i64 = sqlx::query_scalar("select count(*) from oidc_flows")
                .fetch_one(&test.sql)
                .await
                .unwrap();
            assert_eq!(stored, 1);
        }
    }
}

/// Two tabs of one browser share the session, but not the organization.
#[tokio::test]
async fn a_page_acts_only_in_the_organization_that_it_shows() {
    let (test, operator) = Test::new().await;
    let bob = stranger(&test, &operator, "bob").await;
    test.ok(&bob, "POST", "/organizations", json!({"key": "second", "name": "x"})).await;
    let create = async |organization: &str| {
        let request = Request::post("/api/v1/projects")
            .header("x-biatec-client", "test")
            .header("x-biatec-organization", organization)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, &bob.0)
            .body(Body::from(json!({"key": "tab", "name": "x"}).to_string()))
            .unwrap();
        let (status, body, _) = test.send(request).await;
        (status, body)
    };
    // The session has chosen the second one.
    assert_eq!(create("bob").await.1["key"], "bob.tab");
    assert_eq!(create("second").await.1["key"], "second.tab");
    for foreign in ["default", "never"] {
        assert_eq!(create(foreign).await.0, StatusCode::CONFLICT, "{foreign}");
    }
}

/// These are the statements of version 0.1.2, which runs during an upgrade and
/// after a rollback.
#[tokio::test]
async fn the_previous_version_sees_only_roles_of_the_operator() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    test.ok(&acme, "POST", "/tokens", json!({"name": "ci", "role": "admin"})).await;
    let count = async |query: &'static str| -> i64 {
        sqlx::query_scalar(query).fetch_one(&test.sql).await.unwrap()
    };
    let grants = "select count(*) from role_bindings b, users u where u.username = 'acme'
        and (b.user_id = u.id or (u.provider <> 'local' and b.group_name = any(u.groups)))";
    assert_eq!(count(grants).await, 0);
    assert_eq!(count("select count(*) from api_tokens").await, 0);
    // It can still work for the operator.
    for _ in 0..2 {
        sqlx::query(
            "insert into role_bindings (group_name, role) values ($1, 'admin')
             on conflict do nothing",
        )
        .bind("admins")
        .execute(&test.sql)
        .await
        .unwrap();
    }
    let row: Value = sqlx::query_scalar(
        "insert into role_bindings as b (user_id, group_name, role, project, environment)
         values ($1, $2, $3, $4, $5) returning to_jsonb(b)",
    )
    .bind(None::<uuid::Uuid>)
    .bind("viewers")
    .bind("viewer")
    .bind(None::<String>)
    .bind(None::<String>)
    .fetch_one(&test.sql)
    .await
    .unwrap();
    assert!(row["id"].is_string() && row["created_at"].is_string(), "{row}");
    sqlx::query(
        "insert into api_tokens (name, hash, hint, role, project, environment, created_by,
             expires_at)
         values ('old', 'x', 'x', 'viewer', null, null, 'x', now() + make_interval(days => 1))",
    )
    .execute(&test.sql)
    .await
    .unwrap();
    assert_eq!(count("select count(*) from organization_roles where organization = 'default' and group_name = 'admins'").await, 1);
    assert_eq!(
        count("select count(*) from organization_tokens where organization = 'default'").await,
        1
    );
    // It cannot remove what it does not see.
    sqlx::query("delete from role_bindings").execute(&test.sql).await.unwrap();
    assert_eq!(count("select count(*) from organization_roles").await, 1);
}

#[tokio::test]
async fn an_invitation_ends_with_the_rights_of_its_author() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let bob = stranger(&test, &operator, "bob").await;
    let invite = async |user: &User| {
        let invitation = test.ok(user, "POST", "/invitations", json!({"role": "admin"})).await;
        json!({"invitation": invitation["invitation"]})
    };
    let first = invite(&acme).await;
    test.ok(&bob, "POST", "/invitations/accept", first).await;
    let own = invite(&bob).await;
    let token = test.ok(&bob, "POST", "/tokens", json!({"name": "ci", "role": "admin"})).await;
    let robot = User(token["token"].as_str().unwrap().into());
    let by_token = invite(&robot).await;
    let kept = invite(&acme).await;

    let users = test.ok(&acme, "GET", "/users", json!({})).await;
    let id =
        users.as_array().unwrap().iter().find(|u| u["username"] == "bob").unwrap()["id"].clone();
    let bindings = test.ok(&acme, "GET", "/role-bindings", json!({})).await;
    let binding = bindings.as_array().unwrap().iter().find(|b| b["user_id"] == id).unwrap();
    let path = format!("/role-bindings/{}", binding["id"].as_str().unwrap());
    test.ok(&acme, "DELETE", &path, json!({})).await;
    test.fails(&bob, "POST", "/invitations/accept", own, "not_found").await;
    let path = format!("/tokens/{}", token["id"].as_str().unwrap());
    test.ok(&acme, "DELETE", &path, json!({})).await;
    test.fails(&bob, "POST", "/invitations/accept", by_token, "not_found").await;
    test.ok(&bob, "POST", "/invitations/accept", kept).await;
}

#[tokio::test]
async fn a_flag_can_be_turned_off_at_every_limit() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    for key in ["checkout", "other"] {
        let flag = json!({"key": key, "type": "boolean"});
        test.ok(&acme, "POST", "/projects/acme.web/flags", flag).await;
        let path = format!("/projects/acme.web/flags/{key}/environments/production?version=0");
        test.ok(&acme, "PUT", &path, on()).await;
    }
    // More than allowed, as after a limit was made lower.
    let snapshot = "update flags set variants = variants || jsonb_build_object('on', true, 'x',
        true), metadata = jsonb_build_object('text', repeat('x', 1200000)) where key = 'other'";
    sqlx::query(snapshot).execute(&test.sql).await.unwrap();
    sqlx::query(
        "insert into audit (actor, action, target, organization, quota)
         select 'x', 'x', 'x', 'acme', 'change' from generate_series(1, 1000)",
    )
    .execute(&test.sql)
    .await
    .unwrap();
    let project = json!({"key": "more", "name": "x"});
    test.fails(&acme, "POST", "/projects", project, "conflict").await;
    let path = "/projects/acme.web/flags/checkout/environments/production";
    let current = test.ok(&acme, "GET", "/projects/acme.web/flags/checkout", json!({})).await;
    let mut off = current["environments"]["production"]["config"].clone();
    off["enabled"] = false.into();
    test.ok(&acme, "PUT", &format!("{path}?version=1"), off).await;
    test.ok(
        &acme,
        "POST",
        "/projects/acme.web/flags/other/environments/production/kill",
        json!({}),
    )
    .await;
    let flag = "/projects/acme.web/flags/checkout";
    test.ok(&acme, "PATCH", &format!("{flag}?version=1"), json!({"archived": true})).await;
    let restore = json!({"archived": false});
    test.fails(&acme, "PATCH", &format!("{flag}?version=2"), restore, "conflict").await;
    // Archiving it again is no way to write more.
    let again = json!({"archived": true, "description": "x"});
    test.fails(&acme, "PATCH", &format!("{flag}?version=2"), again, "conflict").await;
}

/// Everybody adds a row that refers to the organization, and then waits for it.
#[tokio::test]
async fn members_can_add_things_at_the_same_moment() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let results = futures_join((0..12).map(|n| {
        let (test, acme) = (test.app.clone(), acme.clone());
        async move {
            let request = Request::post("/api/v1/tokens")
                .header("x-biatec-client", "test")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &acme.0)
                .body(Body::from(json!({"name": format!("t{n}"), "role": "viewer"}).to_string()))
                .unwrap();
            api::router(test).oneshot(request).await.unwrap().status()
        }
    }))
    .await;
    assert!(results.iter().all(|s| *s == StatusCode::CREATED), "{results:?}");
}

#[tokio::test]
async fn edges_name_foreign_projects_only_to_the_operator() {
    let (test, operator) = Test::new().await;
    test.shop(&operator).await;
    let acme = stranger(&test, &operator, "acme").await;
    let viewer = test.user(&operator, "guest", "viewer", json!({"project": "shop"})).await;
    sqlx::query(
        "insert into edges (environment, instance_id, version, revisions, last_error)
         values ('production', 'one', '1', jsonb_build_object('shop', 1, 'acme.web', 1), 'acme.web is wrong')",
    )
    .execute(&test.sql)
    .await
    .unwrap();
    let all = test.ok(&operator, "GET", "/edges", json!({})).await;
    assert_eq!(all[0]["revisions"], json!({"shop": 1, "acme.web": 1}));
    assert!(all[0]["expected"]["acme.web"].is_number(), "{all}");
    let own = test.ok(&viewer, "GET", "/edges", json!({})).await;
    assert_eq!(own[0]["revisions"], json!({"shop": 1}));
    assert!(own[0]["expected"]["shop"].is_number() && own[0]["online"] == true, "{own}");
    assert!(!own.to_string().contains("acme"), "{own}");
    assert_eq!(test.ok(&acme, "GET", "/edges", json!({})).await, json!([]));
}

/// The free service stores a limited number of events for each project.
#[tokio::test]
async fn events_of_a_project_have_a_daily_limit() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    furnish(&test, &acme, "acme.web").await;
    let start = "/projects/acme.web/experiments/secret-experiment/start";
    test.ok(&acme, "POST", start, json!({})).await;
    let key = json!({"environment": "development", "name": "edge"});
    let key = test.ok(&operator, "POST", "/edge-keys", key).await["key"].clone();
    test.app.hub.refresh().await.unwrap();
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let id: String =
        sqlx::query_scalar("select id::text from experiments").fetch_one(&test.sql).await.unwrap();
    let report = async |units: std::ops::Range<u32>| {
        let mut batch = ReportEventsRequest {
            batch_id: uuid::Uuid::new_v4().to_string(),
            ..Default::default()
        };
        for unit in units {
            batch.exposures.push(Exposure {
                experiment_id: id.clone(),
                unit: unit.to_string(),
                variant: "on".into(),
                timestamp_ms: 4_000_000_000_000,
            });
            batch.metrics.push(MetricEvent {
                project: "acme.web".into(),
                name: "buy".into(),
                unit: unit.to_string(),
                value: 1.0,
                timestamp_ms: 4_000_000_000_000,
            });
        }
        let mut request = tonic::Request::new(batch);
        let bearer = format!("Bearer {}", key.as_str().unwrap()).parse().unwrap();
        request.metadata_mut().insert("authorization", bearer);
        sync.report_events(request).await.unwrap();
        let rows: (i64, i64, i64) = sqlx::query_as(
            "select (select count(*) from exposures), (select count(*) from metric_events),
                 (select sum(count)::bigint from stored_events)",
        )
        .fetch_one(&test.sql)
        .await
        .unwrap();
        rows
    };
    assert_eq!(report(0..10).await, (10, 10, 20));
    // A repeated exposure adds no row.
    assert_eq!(report(0..10).await, (10, 20, 30));
    // The clock of an edge can be slow, and a new project can have an old key.
    sqlx::query("insert into erasures (project) values ('acme.web')")
        .execute(&test.sql)
        .await
        .unwrap();
    setup::erase(&*test.app.db).await.unwrap();
    sqlx::query("update metric_events set at = now() - interval '1 hour'")
        .execute(&test.sql)
        .await
        .unwrap();
    assert_eq!(report(0..5).await, (10, 5, 35));
    sqlx::query("update metric_events set at = now() - interval '1 hour'")
        .execute(&test.sql)
        .await
        .unwrap();
    setup::erase(&*test.app.db).await.unwrap();
    assert_eq!(report(5..10).await, (10, 10, 40), "nothing new was deleted");
    sqlx::query("update stored_events set count = 19990").execute(&test.sql).await.unwrap();
    assert_eq!(report(10..14).await, (14, 14, 19_998));
    assert_eq!(report(14..20).await, (16, 14, 20_000));
    // Units that are stored already need no room.
    sqlx::query("update stored_events set count = 19998").execute(&test.sql).await.unwrap();
    assert_eq!(report(0..18).await, (18, 14, 20_000));
    // Creating the project again does not start from zero.
    test.ok(&acme, "DELETE", "/projects/acme.web", json!({})).await;
    let counted: i64 =
        sqlx::query_scalar("select count from stored_events where project = 'acme.web'")
            .fetch_one(&test.sql)
            .await
            .unwrap();
    assert_eq!(counted, 20_000);
}

/// Two edges report the same projects in the opposite order, also while one
/// organization is deleted and somebody joins it.
#[tokio::test]
async fn reports_of_two_edges_do_not_wait_for_each_other() {
    let (test, operator) = Test::new().await;
    let (mut experiments, mut users) = (vec![], vec![]);
    for name in ["acme", "bob"] {
        let user = stranger(&test, &operator, name).await;
        let project = format!("{name}.web");
        furnish(&test, &user, &project).await;
        let start = format!("/projects/{project}/experiments/secret-experiment/start");
        test.ok(&user, "POST", &start, json!({})).await;
        let id: String = sqlx::query_scalar("select id::text from experiments where project = $1")
            .bind(&project)
            .fetch_one(&test.sql)
            .await
            .unwrap();
        experiments.push((project, id));
        users.push(user);
    }
    let key = json!({"environment": "development", "name": "edge"});
    let key = test.ok(&operator, "POST", "/edge-keys", key).await["key"].clone();
    test.app.hub.refresh().await.unwrap();
    let bearer = format!("Bearer {}", key.as_str().unwrap());
    let report = |n: usize| {
        let (exposed, measured) = (&experiments[n % 2], &experiments[(n + 1) % 2]);
        let batch = ReportEventsRequest {
            batch_id: uuid::Uuid::new_v4().to_string(),
            exposures: vec![Exposure {
                experiment_id: exposed.1.clone(),
                unit: n.to_string(),
                variant: "on".into(),
                timestamp_ms: 4_000_000_000_000,
            }],
            metrics: vec![MetricEvent {
                project: measured.0.clone(),
                name: "buy".into(),
                unit: n.to_string(),
                value: 1.0,
                timestamp_ms: 4_000_000_000_000,
            }],
            ..Default::default()
        };
        let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
        let mut request = tonic::Request::new(batch);
        request.metadata_mut().insert("authorization", bearer.parse().unwrap());
        async move { sync.report_events(request).await.map(|_| ()) }
    };
    let results = futures_join((0..40).map(report)).await;
    assert!(results.iter().all(|r| r.is_ok()), "{results:?}");
    let stored: i64 = sqlx::query_scalar("select sum(count)::bigint from stored_events")
        .fetch_one(&test.sql)
        .await
        .unwrap();
    assert_eq!(stored, 80);

    let invitation = json!({"role": "viewer", "project": "bob.web"});
    let invitation = test.ok(&users[1], "POST", "/invitations", invitation).await;
    let accept = json!({"invitation": invitation["invitation"]});
    // Everything that others may do at the same moment, first while a project is
    // deleted and an account is changed.
    test.ok(&users[1], "POST", "/projects", json!({"key": "old", "name": "x"})).await;
    let me = test.ok(&users[1], "GET", "/auth/me", json!({})).await;
    let account = format!("/users/{}", me["id"].as_str().unwrap().trim_start_matches("user:"));
    let scope = json!({"name": "t", "role": "viewer", "project": "bob.old"});
    let invite = json!({"role": "viewer", "project": "bob.old"});
    let select = json!({"organization": "bob"});
    let (own, enabled) = (&users[1], json!({"disabled": false}));
    let answers = futures_join(
        [
            (own, "POST", "/tokens", scope.clone()),
            (own, "POST", "/invitations", invite),
            (own, "DELETE", "/projects/bob.old", json!({})),
            (own, "POST", "/tokens", scope),
            (own, "POST", "/auth/organization", select.clone()),
            (&operator, "PATCH", account.as_str(), enabled.clone()),
            (own, "POST", "/auth/organization", select),
            (&operator, "PATCH", account.as_str(), enabled),
        ]
        .into_iter()
        .map(|(user, method, path, body)| test.call(user, method, path, body)),
    )
    .await;
    assert!(answers.iter().all(|(status, _)| status.as_u16() < 500), "{answers:?}");
    let token = json!({"name": "ci", "role": "viewer", "project": "bob.web"});
    let old = test.ok(&users[1], "POST", "/tokens", token.clone()).await;
    let approve = "/projects/bob.web/change-requests";
    let open: String = sqlx::query_scalar(
        "insert into change_requests (project, title, change, author_id, author)
         values ('bob.web', 'x', '[]', 'x', 'x') returning id::text",
    )
    .fetch_one(&test.sql)
    .await
    .unwrap();
    let (approve, revoke) =
        (format!("{approve}/{open}/approve"), format!("/tokens/{}", old["id"].as_str().unwrap()));
    let invite = json!({"role": "viewer", "project": "bob.web"});
    let calls = [
        ("POST", approve.as_str(), json!({})),
        ("DELETE", revoke.as_str(), json!({})),
        ("POST", "/tokens", token.clone()),
        ("POST", "/tokens", token),
        ("POST", "/invitations", invite),
        ("PATCH", "/organization", json!({"name": "Bob"})),
        ("POST", "/auth/organization", json!({"organization": "bob"})),
    ];
    let others = futures_join(
        calls.into_iter().map(|(method, path, body)| test.call(&users[1], method, path, body)),
    );
    let (results, others, _, (joined, body)) = tokio::join!(
        futures_join((40..80).map(report)),
        others,
        test.ok(&users[1], "DELETE", "/organization", json!({"organization": "bob"})),
        test.call(&users[0], "POST", "/invitations/accept", accept),
    );
    assert!(results.iter().all(|r| r.is_ok()), "{results:?}");
    assert!(others.iter().all(|(status, _)| status.as_u16() < 500), "{others:?}");
    assert!([StatusCode::OK, StatusCode::NOT_FOUND].contains(&joined), "{joined} {body}");
    assert_eq!(everything(&test.sql, "bob").await, everything(&test.sql, "never").await);
    setup::erase(&*test.app.db).await.unwrap();
    let left: Vec<String> = sqlx::query_scalar(
        "select distinct project from metric_events
         union select distinct coalesce(e.project, 'none')
         from exposures x left join experiments e on e.id = x.experiment",
    )
    .fetch_all(&test.sql)
    .await
    .unwrap();
    assert_eq!(left, ["acme.web"]);
}

/// Small requests that would need a lot of memory in every edge.
#[tokio::test]
async fn references_cannot_make_a_snapshot_huge() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let base = "/projects/acme.web";
    let values: Vec<String> = (0..9_000).map(|n| format!("user-{n}")).collect();
    let segment = json!({"key": "big", "name": "x", "rule": {"match": "all",
        "conditions": [{"attribute": "a", "operator": "one_of", "values": values}]}});
    test.ok(&acme, "PUT", &format!("{base}/segments/big?version=0"), segment).await;
    test.ok(&acme, "POST", &format!("{base}/flags"), json!({"key": "f", "type": "boolean"})).await;
    let path = format!("{base}/flags/f/environments/development?version=0");
    let config = |times: usize| {
        json!({"enabled": true, "rules": [{"name": "r", "match": "all", "conditions": [
                {"attribute": "", "operator": "in_segment", "values": vec!["big"; times]}],
                "serve": {"variant": "on"}}],
            "fallthrough": {"split": [
                {"variant": "on", "weight": 50_000}, {"variant": "off", "weight": 50_000}]}})
    };
    test.fails(&acme, "PUT", &path, config(4_000), "invalid").await;
    test.ok(&acme, "PUT", &path, config(2)).await;

    // An experiment writes the segments out.
    let experiment = json!({"key": "e", "name": "e", "environment": "development", "flag": "f",
        "control_variant": "off", "metrics": [{"event": "buy", "kind": "conversion"}]});
    test.ok(&acme, "POST", &format!("{base}/experiments"), experiment).await;
    let start = format!("{base}/experiments/e/start");
    test.fails(&acme, "POST", &start, json!({}), "invalid").await;
    let listed = test.ok(&acme, "GET", &format!("{base}/experiments"), json!({})).await;
    assert_eq!(listed[0]["status"], "draft");

    // A project that is over the limit can become smaller, but not larger.
    sqlx::query("update flag_configs set config = $1 where flag = 'f'")
        .bind(sqlx::types::Json(config(10)))
        .execute(&test.sql)
        .await
        .unwrap();
    let path = |version: i32| format!("{base}/flags/f/environments/development?version={version}");
    test.fails(&acme, "PUT", &path(1), config(11), "invalid").await;
    test.ok(&acme, "PUT", &path(1), config(8)).await;
    test.fails(&acme, "PUT", &path(2), config(9), "invalid").await;
    test.ok(&acme, "PUT", &path(2), config(2)).await;

    // Disabled flags count together, because each change checks all of them.
    let dates = |n: usize| json!({"key": format!("d{n}"), "type": "boolean", "variants": {"on": true, "off": false}});
    let config = json!({"enabled": false, "fallthrough": {"variant": "on"},
        "rules": [{"name": "r", "match": "any", "serve": {"variant": "on"}, "conditions": [
            {"attribute": "a", "operator": "before", "values": vec!["2027-01-31"; 450]}]}]});
    for n in 0..3 {
        test.ok(&acme, "POST", &format!("{base}/flags"), dates(n)).await;
        let path = format!("{base}/flags/d{n}/environments/staging?version=0");
        match n {
            0 | 1 => drop(test.ok(&acme, "PUT", &path, config.clone()).await),
            _ => test.fails(&acme, "PUT", &path, config.clone(), "invalid").await,
        }
    }

    // An import writes references out. Later requests have to send all of it.
    let long: Vec<String> = (0..1_000).map(|n| format!("{n:0>100}")).collect();
    let import = |times: usize| {
        let parts = vec![json!({"$ref": "long"}); times];
        json!({"environments": ["development"], "definition": {
            "$evaluators": {"long": {"in": [{"var": "a"}, long]}},
            "flags": {format!("long{times}"): {"state": "ENABLED",
                "variants": {"on": true, "off": false}, "defaultVariant": "off",
                "targeting": {"if": [{"or": parts}, "on", "off"]}}}}})
    };
    test.fails(&acme, "POST", &format!("{base}/import/flagd"), import(2), "invalid").await;
    test.ok(&acme, "POST", &format!("{base}/import/flagd"), import(1)).await;
    let long = test.ok(&acme, "GET", &format!("{base}/flags/long1"), json!({})).await;
    let mut config = long["environments"]["development"]["config"].clone();
    config["enabled"] = false.into();
    let path = format!("{base}/flags/long1/environments/development?version=1");
    test.ok(&acme, "PUT", &path, config).await;

    // A date is short, but the rule for it is not.
    let segment = json!({"key": "dates", "name": "x", "rule": {"match": "any",
        "conditions": [{"attribute": "a", "operator": "before", "values": vec!["2027-01-31"; 9_000]}]}});
    test.fails(&acme, "PUT", &format!("{base}/segments/dates?version=0"), segment, "invalid").await;

    let mut evaluators = serde_json::Map::new();
    for n in 0..18 {
        let next = json!({"$ref": format!("e{}", n + 1)});
        evaluators.insert(format!("e{n}"), json!({"or": [next, next]}));
    }
    evaluators.insert("e18".into(), json!(true));
    let import = json!({"environments": ["development"], "definition": {
        "$evaluators": evaluators, "flags": {"x": {"state": "ENABLED",
            "variants": {"on": true}, "defaultVariant": "on",
            "targeting": {"if": [{"$ref": "e0"}, "on"]}}}}});
    test.fails(&acme, "POST", &format!("{base}/import/flagd"), import, "invalid").await;
}

#[tokio::test]
async fn two_people_can_turn_a_flag_off_at_the_limit_of_a_day() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let bob = stranger(&test, &operator, "bob").await;
    let flag = json!({"key": "f", "type": "boolean"});
    test.ok(&acme, "POST", "/projects/acme.web/flags", flag).await;
    let path = "/projects/acme.web/flags/f/environments/production";
    test.ok(&acme, "PUT", &format!("{path}?version=0"), on()).await;
    let other = json!({"key": "g", "type": "boolean"});
    test.ok(&acme, "POST", "/projects/acme.web/flags", other).await;
    test.ok(&acme, "PATCH", "/organization", json!({"approvals": true})).await;
    let invitation = test.ok(&acme, "POST", "/invitations", json!({"role": "approver"})).await;
    let accept = json!({"invitation": invitation["invitation"]});
    test.ok(&bob, "POST", "/invitations/accept", accept).await;
    sqlx::query(
        "insert into audit (actor, action, target, organization, quota)
         select 'x', 'x', 'x', 'acme', 'change' from generate_series(1, 1000)",
    )
    .execute(&test.sql)
    .await
    .unwrap();

    // Neither what is always allowed nor other urgent proposals use up the reserve.
    sqlx::query(
        "insert into audit (actor, action, target, organization, quota)
         select 'x', 'flag.archive', 'x', 'acme', null from generate_series(1, 300)
         union all select 'x', 'x', 'x', 'acme', 'urgent' from generate_series(1, 199)",
    )
    .execute(&test.sql)
    .await
    .unwrap();
    // As many proposals as can be open.
    sqlx::query(
        "insert into change_requests (project, title, change, author_id, author)
         select 'acme.web', 'x', '[]', 'x', 'x' from generate_series(1, 50)",
    )
    .execute(&test.sql)
    .await
    .unwrap();

    let current = test.ok(&acme, "GET", "/projects/acme.web/flags/f", json!({})).await;
    let mut config = current["environments"]["production"]["config"].clone();
    let propose = |config: &Value| {
        json!({"title": "off", "changes": [{"kind": "flag_config", "flag": "f",
            "environment": "production", "config": config, "version": 1}]})
    };
    let requests = "/projects/acme.web/change-requests";
    config["off_variant"] = "off".into();
    test.fails(&acme, "POST", requests, propose(&config), "conflict").await;
    config["off_variant"] = Value::Null;
    config["enabled"] = false.into();
    let direct = format!("{path}?version=1");
    test.fails(&acme, "PUT", &direct, config.clone(), "approval_required").await;
    // One that is off already does not make it less urgent.
    let mut both = propose(&config);
    let other = test.ok(&acme, "GET", "/projects/acme.web/flags/g", json!({})).await;
    let (config, version) = (
        &other["environments"]["production"]["config"],
        &other["environments"]["production"]["version"],
    );
    both["changes"].as_array_mut().unwrap().push(json!({"kind": "flag_config", "flag": "g",
        "environment": "production", "config": config, "version": version}));
    let request = test.ok(&acme, "POST", requests, both).await;
    let approve = format!("{requests}/{}/approve", request["id"].as_str().unwrap());
    test.ok(&bob, "POST", &approve, json!({})).await;
    // The default was sent, so from now on it is stored.
    let other = test.ok(&acme, "GET", "/projects/acme.web/flags/g", json!({})).await;
    assert_eq!(other["environments"]["production"]["version"], 1);
    let current = test.ok(&acme, "GET", "/projects/acme.web/flags/f", json!({})).await;
    let config = &current["environments"]["production"]["config"];
    assert_eq!(config["enabled"], false);
    // It is off, so there is no hurry any more.
    let mut again = propose(config);
    again["changes"][0]["version"] = 2.into();
    test.fails(&acme, "POST", requests, again, "conflict").await;
}

/// The answers that are put together from more than one table.
#[tokio::test]
async fn lists_are_complete() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    furnish(&test, &acme, "acme.web").await;
    let base = "/projects/acme.web";
    let none = json!({});
    let segment = json!({"key": "123", "name": "n", "rule": {"conditions": [
        {"attribute": "a", "operator": "exists"}]}});
    test.ok(&acme, "PUT", &format!("{base}/segments/123?version=0"), segment).await;
    // A number names a segment too.
    let config = json!({"enabled": true, "fallthrough": {"variant": "on"}, "rules": [
        {"name": "r", "conditions": [{"operator": "not_in_segment", "values": ["secret-segment", 123]}],
         "serve": {"variant": "off"}}]});
    let path = format!("{base}/flags/secret-flag/environments/staging?version=0");
    test.ok(&acme, "PUT", &path, config).await;
    let usage = "insert into usage (project, environment, flag, variant, day, count)
         values ('acme.web', 'staging', 'secret-flag', 'on', current_date, 3)";
    sqlx::query(usage).execute(&test.sql).await.unwrap();
    let mut change = json!({"title": "second", "changes": [{"kind": "flag",
        "flag": "secret-flag", "update": {"owner": "you"}, "version": 1}]});
    test.ok(&acme, "POST", &format!("{base}/change-requests"), change.clone()).await;

    // The values that differ in every run are checked for their form only.
    let list = async |path: &str| {
        let mut list = test.ok(&acme, "GET", path, none.clone()).await;
        for row in list.as_array_mut().unwrap() {
            for (name, value) in row.as_object_mut().unwrap() {
                let text = value.as_str().unwrap_or_default().to_owned();
                if name == "id" || name.ends_with("_id") && text.len() == 36 {
                    text.parse::<uuid::Uuid>().unwrap();
                    *value = "id".into();
                } else if name.ends_with("_at") && !value.is_null() {
                    assert!(text.starts_with("20") && text.ends_with("+00:00"), "{text}");
                    assert_eq!(text.as_bytes()[10], b'T', "{text}");
                    *value = "time".into();
                } else if name == "hint" {
                    *value = "hint".into();
                }
            }
        }
        list
    };
    let flags = list(&format!("{base}/flags")).await;
    let day = flags[0]["last_evaluated"].clone();
    assert_eq!(day.as_str().unwrap().len(), "2026-12-25".len());
    assert_eq!(
        flags,
        json!([{"project": "acme.web", "key": "secret-flag", "type": "boolean", "kind": "release",
            "description": "", "owner": "", "tags": [], "variants": {"on": true, "off": false},
            "client_visible": false, "archived": false, "version": 1, "metadata": {},
            "created_at": "time", "updated_at": "time", "last_evaluated": day,
            "environments": {"development": {"enabled": true, "version": 1},
                             "staging": {"enabled": true, "version": 1}}}])
    );
    assert_eq!(
        list(&format!("{base}/flags/secret-flag/usage")).await,
        json!([{"environment": "staging", "variant": "on", "day": day, "count": 3}])
    );
    let matcher = json!({"match": "all",
        "conditions": [{"attribute": "a", "operator": "one_of", "values": ["b"]}]});
    let mut segments = list(&format!("{base}/segments")).await;
    let number = segments.as_array_mut().unwrap().remove(0);
    assert_eq!((&number["key"], &number["used_by"]), (&json!("123"), &json!(["secret-flag"])));
    assert_eq!(
        segments,
        json!([{"project": "acme.web", "key": "secret-segment", "name": "s", "description": "",
            "rule": matcher, "version": 1, "updated_at": "time", "used_by": ["secret-flag"]}])
    );
    let requests = list(&format!("{base}/change-requests")).await;
    let author = requests[0]["author_id"].clone();
    let request = |title: &str, change: &Value| {
        json!({"id": "id", "project": "acme.web", "title": title, "change": change["changes"],
            "status": "open", "author_id": author, "author": "acme (local)", "reviewer": null,
            "comment": "", "created_at": "time", "resolved_at": null})
    };
    // Parts that were not sent are stored as null.
    for request in requests.as_array().unwrap() {
        assert_eq!(request["change"][0]["update"]["archived"], Value::Null);
    }
    change["changes"] = requests[0]["change"].clone();
    let mut first = change.clone();
    first["changes"][0]["update"]["owner"] = "me".into();
    assert_eq!(requests, json!([request("second", &change), request("secret-request", &first)]));
    assert_eq!(
        list(&format!("{base}/sdk-keys")).await,
        json!([{"id": "id", "project": "acme.web", "environment": "development",
            "kind": "server", "name": "secret-key", "hint": "hint", "created_by": "acme (local)",
            "created_at": "time"}])
    );
    let experiments = list(&format!("{base}/experiments")).await;
    assert_eq!(
        (&experiments[0]["units"], &experiments[0]["allocation"], &experiments[0]["status"]),
        (&json!(0), &Value::Null, &json!("draft"))
    );
    assert_eq!(
        list("/projects").await,
        json!([{"key": "acme.web", "name": "Web", "description": "", "organization": "acme",
            "created_at": "time", "flags": 1, "open_change_requests": 2,
            "running_experiments": 0}])
    );
    // The database knows later years than this program.
    let token = json!({"name": "late", "role": "viewer", "expires_in_days": 3_000_000});
    test.ok(&acme, "POST", "/tokens", token).await;
    let tokens = test.ok(&acme, "GET", "/tokens", none.clone()).await;
    assert_eq!(tokens[1]["expires_at"], "9999-12-31T23:59:59.999999+00:00");
}
