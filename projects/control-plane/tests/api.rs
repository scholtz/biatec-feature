//! Tests of the API against PostgreSQL. `DATABASE_URL` must point to a server
//! on which databases can be created; every test gets its own.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use biatec_control_plane::config::{AuthConfig, Config};
use biatec_control_plane::grpc::SyncApi;
use biatec_control_plane::hub::Hub;
use biatec_control_plane::{App, api, internal, setup};
use biatec_engine::FlagSet;
use biatec_proto::sync::sync_service_server::SyncService;
use biatec_proto::sync::{
    EvaluationCount, Exposure, MetricEvent, ReportEventsRequest, SnapshotContent,
};
use prost::Message;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

const PASSWORD: &str = "correct horse battery";

struct Test {
    db: PgPool,
    app: App,
    router: Router,
}

#[derive(Clone)]
struct User(String);

impl Test {
    async fn new(db: PgPool) -> (Self, User) {
        let config = Config {
            database_url: String::new(),
            http_addr: "127.0.0.1:0".parse().unwrap(),
            grpc_addr: "127.0.0.1:0".parse().unwrap(),
            internal_addr: "127.0.0.1:0".parse().unwrap(),
            bootstrap_password: Some(PASSWORD.into()),
            admin_group: None,
            self_environment: "production".into(),
            auth: AuthConfig { cookie_secure: true, ldap: None, oidc: None },
        };
        // Twice, as with two replicas.
        setup::prepare(&db, &config).await.unwrap();
        setup::prepare(&db, &config).await.unwrap();
        let app = App {
            db: db.clone(),
            hub: Arc::new(Hub::default()),
            auth: Arc::new(config.auth),
            self_environment: config.self_environment.into(),
        };
        let test = Self { db, router: api::router(app.clone()), app };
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
        self.app.hub.refresh(&self.db).await.unwrap();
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

#[sqlx::test]
async fn every_route_needs_authentication(db: PgPool) {
    let (test, _) = Test::new(db).await;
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

#[sqlx::test]
async fn protected_environment_needs_a_second_person(db: PgPool) {
    let (test, admin) = Test::new(db).await;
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

#[sqlx::test]
async fn protection_covers_indirect_changes(db: PgPool) {
    let (test, admin) = Test::new(db).await;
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

#[sqlx::test]
async fn concurrent_edits_conflict(db: PgPool) {
    let (test, admin) = Test::new(db).await;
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

#[sqlx::test]
async fn permissions_are_scoped(db: PgPool) {
    let (test, admin) = Test::new(db).await;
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

#[sqlx::test]
async fn sign_in_is_hardened(db: PgPool) {
    let (test, admin) = Test::new(db).await;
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

#[sqlx::test]
async fn errors_use_the_language_of_the_caller(db: PgPool) {
    let (test, _) = Test::new(db).await;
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

#[sqlx::test]
async fn audit_log_is_complete_and_append_only(db: PgPool) {
    let (test, admin) = Test::new(db).await;
    test.shop(&admin).await;
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=0"), on()).await;
    let log = test.ok(&admin, "GET", "/audit?project=shop", json!({})).await;
    assert_eq!(log[0]["action"], "flag.enable");
    assert_eq!(log[0]["actor"], "admin (local)");
    assert_eq!(
        (&log[0]["before"]["enabled"], &log[0]["after"]["enabled"]),
        (&json!(false), &json!(true))
    );
    assert!(sqlx::query("delete from audit").execute(&test.db).await.is_err());
    assert!(sqlx::query("update audit set actor = 'x'").execute(&test.db).await.is_err());
}

#[sqlx::test]
async fn flagd_definitions_can_be_imported(db: PgPool) {
    let (test, admin) = Test::new(db).await;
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
    let ignored =
        ["links", "none", "reason", &long].map(|name| json!({"flag": "color", "name": name}));
    assert_eq!(result, json!({"imported": ["color"], "ignored_metadata": ignored}));
    // Many flags with a lot of shared metadata would not fit into a snapshot.
    let many: serde_json::Map<_, _> = (0..60)
        .map(|i| (format!("f{i}"), json!({"variants": {"a": "x"}, "defaultVariant": "a"})))
        .collect();
    let big = json!({"environments": [], "definition":
        {"metadata": {"note": "x".repeat(10_000)}, "flags": many}});
    let result = test.ok(&admin, "POST", "/projects/shop/import/flagd", big).await;
    let own: serde_json::Map<_, _> = (0..3)
        .map(|i| {
            let metadata = json!({"note": "x".repeat(200_000), "z": 1});
            let flag = json!({"variants": {"a": "x"}, "defaultVariant": "a", "metadata": metadata});
            (format!("own{i}"), flag)
        })
        .collect();
    let shared: serde_json::Map<_, _> = (10..60).map(|i| (format!("a{i}"), json!(i))).collect();
    let big = json!({"environments": [], "definition": {"metadata": shared, "flags": own}});
    let own = test.ok(&admin, "POST", "/projects/shop/import/flagd", big).await;
    let names = |flag: &str| -> Vec<&str> {
        let ignored = own["ignored_metadata"].as_array().unwrap();
        let of_flag = ignored.iter().filter(|i| i["flag"] == flag);
        of_flag.map(|i| i["name"].as_str().unwrap()).collect()
    };
    assert_eq!(names("own0"), ["a58", "a59"], "the metadata of the flag come first");
    assert_eq!(names("own2"), ["note", "a59"], "no space");
    // The space in the snapshot also depends on what is there already.
    let full = |i: i32| {
        let metadata = json!({"note": "x".repeat(400_000)});
        let flag = json!({"state": "ENABLED", "variants": {"a": "x"}, "defaultVariant": "a",
                          "metadata": metadata});
        json!({"environments": ["development"], "definition": {"flags": {format!("full{i}"): flag}}})
    };
    let mut left_out = 0;
    for i in 0..6 {
        let result = test.ok(&admin, "POST", "/projects/shop/import/flagd", full(i)).await;
        left_out += result["ignored_metadata"].as_array().unwrap().len();
    }
    assert!((1..6).contains(&left_out), "{left_out}");
    assert_eq!(result["imported"].as_array().unwrap().len(), 60);
    assert_eq!(result["ignored_metadata"], json!([{"flag": "*", "name": "note"}]));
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
    .fetch_one(&test.db)
    .await
    .unwrap();
    let content = SnapshotContent::decode(snapshot.as_slice()).unwrap();
    let definition: Value = serde_json::from_str(&content.flag_configuration).unwrap();
    assert_eq!(definition["flags"]["color"]["metadata"], json!({"owner": "eva"}));

    // A replica of the previous version published something else.
    let revisions = "select revision from snapshots where project = 'shop'
        and environment = 'development' order by revision desc limit 1";
    let last = async || sqlx::query_scalar::<_, i64>(revisions).fetch_one(&test.db).await.unwrap();
    let before = last().await;
    setup::republish_projects(&test.db).await;
    assert_eq!(last().await, before, "nothing to do");
    let spoil = "update snapshots set content = '', checksum = '' where revision = $1";
    sqlx::query(spoil).bind(before).execute(&test.db).await.unwrap();
    setup::republish_projects(&test.db).await;
    assert_eq!(last().await, before + 1);
}

#[sqlx::test]
async fn experiment_from_start_to_result(db: PgPool) {
    let (test, admin) = Test::new(db).await;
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
    test.app.hub.refresh(&test.db).await.unwrap();
    let sync = SyncApi { db: test.db.clone(), hub: test.app.hub.clone() };
    let id: String =
        sqlx::query_scalar("select id::text from experiments").fetch_one(&test.db).await.unwrap();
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
    // A repeated delivery must not count twice.
    sync.report_events(request(&batch, &key)).await.unwrap();
    sync.report_events(request(&batch, &key)).await.unwrap();
    assert!(sync.report_events(request(&batch, "bfe_wrong")).await.is_err());

    let results = test.ok(&admin, "GET", &format!("{experiments}/cta/results"), json!({})).await;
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
            .fetch_one(&test.db)
            .await
            .unwrap();
    assert_eq!(stored, 0);
    test.ok(&admin, "POST", &format!("{experiments}/cta/stop"), json!({})).await;
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=1"), split(60_000)).await;
}

#[sqlx::test]
async fn own_flags_and_openapi(db: PgPool) {
    let (test, admin) = Test::new(db).await;
    test.app.hub.refresh(&test.db).await.unwrap();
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

#[sqlx::test]
async fn metrics_show_edges_that_are_behind(db: PgPool) {
    let (test, _) = Test::new(db).await;
    sqlx::query(
        "insert into edges (environment, instance_id, version, revisions, last_error)
         select 'production', 'current', '1', jsonb_object_agg(project, revision), ''
         from (select project, max(revision) as revision from snapshots
               where environment = 'production' group by project) s
         union all select 'production', 'old', '1', '{}', ''",
    )
    .execute(&test.db)
    .await
    .unwrap();
    let request = Request::get("/metrics").body(Body::empty()).unwrap();
    let response = internal::router(test.db.clone()).oneshot(request).await.unwrap();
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

#[sqlx::test]
async fn projects_environments_and_keys_can_be_managed(db: PgPool) {
    let (test, admin) = Test::new(db).await;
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
    assert!(test.served("qa", json!({})).await.0 >= 1, "a new environment gets all projects");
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
    test.app.hub.refresh(&test.db).await.unwrap();
    assert_eq!(test.app.hub.environment_of(&hash).as_deref(), Some("qa"));
    assert_eq!(test.app.hub.snapshots("qa").len(), 2);
    assert!(test.app.hub.snapshot("qa", "shop").unwrap().published_at > 1_700_000_000);
    let listed = test.ok(&admin, "GET", "/edge-keys", none.clone()).await;
    assert!(listed[0].get("hash").is_none());
    let path = format!("/edge-keys/{}", key["id"].as_str().unwrap());
    test.ok(&admin, "DELETE", &path, none.clone()).await;
    test.app.hub.refresh(&test.db).await.unwrap();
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
    .execute(&test.db)
    .await
    .unwrap();
    test.fails(&admin, "DELETE", "/projects/shop", none.clone(), "conflict").await;
    sqlx::query("delete from flag_configs where project = 'shop'").execute(&test.db).await.unwrap();
    test.ok(&admin, "DELETE", "/projects/shop", none.clone()).await;
    test.fails(&admin, "DELETE", "/projects/shop", none.clone(), "not_found").await;
    let log = test.ok(&admin, "GET", "/audit?target=shop&limit=1", none).await;
    assert_eq!(log[0]["action"], "project.delete");
}

#[sqlx::test]
async fn users_roles_and_tokens_can_be_managed(db: PgPool) {
    let (test, admin) = Test::new(db).await;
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
        .execute(&test.db)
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
    let expire = "update api_tokens set expires_at = now() - interval '1 second'";
    sqlx::query(expire).execute(&test.db).await.unwrap();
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
