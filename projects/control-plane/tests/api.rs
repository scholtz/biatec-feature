//! Tests of the API with a real database. `DATABASE_URL` must point to a server on which
//! databases can be created; every test gets its own.

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use biatec_control_plane::auth::{Flow, Identity, Provider};
use biatec_control_plane::billing;
use biatec_control_plane::change::AuditEntry;
use biatec_control_plane::config::{AuthConfig, Config, IdClaim, ScimConfig};
use biatec_control_plane::db::{
    Database, EdgeStatus, NewMetric, NewRequest, NewSnapshot, NewTemplate, NewUsage, Published,
    UserToProvision, WarehouseRecord, WarehouseSettings,
};
use biatec_control_plane::error::Error;
use biatec_control_plane::git_source::{Files, SIZE, Syncer, Unread};
use biatec_control_plane::grpc::SyncApi;
use biatec_control_plane::hub::Hub;
use biatec_control_plane::schedule::Scheduler;
use biatec_control_plane::warehouse::{Connect, Exporter, Table, Warehouse, WarehouseError};
use biatec_control_plane::webhooks::{
    Answer, Category, Message as Delivery, Post, Problem, Sender, Targets,
};
use biatec_control_plane::{App, api, auth, guard, internal, setup};
use biatec_engine::FlagSet;
use biatec_proto::clock::{Clock, SystemClock};
use biatec_proto::sha256;
use biatec_proto::sync::sync_service_server::SyncService;
use biatec_proto::sync::{
    EvaluationCount, Exposure, MetricEvent, ReportEventsRequest, RequestCount, SnapshotContent,
};
use biatec_signing::{Statement, TrustedKeys};
use prost::Message;
use serde_json::{Value, json};
use tower::ServiceExt;

mod database;

use database::Direct;

const PASSWORD: &str = "correct horse battery";

struct Test {
    /// To look at what is stored, and to change it behind the back of the control plane.
    direct: Arc<dyn Direct>,
    /// What would have been sent by e-mail.
    mail: Arc<biatec_control_plane::mail::Memory>,
    app: App,
    router: Router,
    _own: database::Own,
}

#[derive(Clone)]
struct User(String);

fn configuration(id_claim: IdClaim) -> Config {
    Config {
        database_url: String::new(),
        http_addr: "127.0.0.1:0".parse().unwrap(),
        grpc_addr: "127.0.0.1:0".parse().unwrap(),
        internal_addr: "127.0.0.1:0".parse().unwrap(),
        bootstrap_password: Some(PASSWORD.into()),
        admin_group: None,
        self_environment: "production".into(),
        signer: None,
        webhook_targets: Default::default(),
        billing: None,
        mail: None,
        alerts: None,
        auth: AuthConfig {
            cookie_secure: true,
            sign_up: true,
            max_organizations: 200,
            links: Default::default(),
            public_url: Some("https://feature.example".into()),
            mail_wait: std::time::Duration::ZERO,
            scim: Some(ScimConfig { url: SCIM.into(), id_claim }),
        },
        providers: Default::default(),
    }
}

impl Test {
    async fn new() -> (Self, User) {
        // The reason of an internal error is only in the log.
        let log = tracing_subscriber::fmt().with_max_level(tracing::Level::ERROR);
        let _ = log.with_test_writer().try_init();
        let (db, direct, own) = database::create().await;
        let config = configuration(IdClaim::default());
        // Twice, as with two replicas.
        setup::prepare(&*db, &config).await.unwrap();
        setup::prepare(&*db, &config).await.unwrap();
        let mail = Arc::new(biatec_control_plane::mail::Memory::default());
        let app = App {
            mailer: mail.clone(),
            db: db.clone(),
            hub: Arc::new(Hub::new(db.clone(), config.signer)),
            auth: Arc::new(config.auth),
            providers: Default::default(),
            self_environment: config.self_environment.into(),
            turns: Default::default(),
            clock: Arc::new(SystemClock),
            webhook_targets: config.webhook_targets,
            warehouses: Arc::new(biatec_control_plane::warehouse::Http {
                google: Default::default(),
                targets: config.webhook_targets,
            }),
            files: Arc::new(biatec_control_plane::git_source::Http {
                targets: config.webhook_targets,
            }),
            billing: None,
        };
        let test = Self { direct, mail, router: api::router(app.clone()), app, _own: own };
        let admin = test.login("admin").await;
        (test, admin)
    }

    async fn last_snapshot(&self, project: &str, environment: &str) -> Option<Published> {
        let all = self.app.db.published().await.unwrap();
        all.into_iter().find(|s| s.project == project && s.environment == environment)
    }

    /// The id of the only experiment of the project.
    async fn experiment(&self, user: &User, project: &str) -> String {
        let path = format!("/projects/{project}/experiments");
        let list = self.ok(user, "GET", &path, json!({})).await;
        assert_eq!(list.as_array().unwrap().len(), 1);
        list[0]["id"].as_str().unwrap().to_owned()
    }

    /// An edge in production that has these snapshots.
    async fn edge(&self, instance: &str, revisions: Vec<(String, u64)>, last_error: &str) {
        let status = EdgeStatus {
            environment: "production".into(),
            instance: instance.into(),
            version: "1".into(),
            revisions: revisions.into_iter().collect(),
            last_error: last_error.into(),
        };
        self.app.db.save_status(&status).await.unwrap();
    }

    /// Entries in the audit log of `acme`.
    async fn fill_audit(&self, count: usize, action: &str, quota: Option<&str>) {
        let mut tx = self.app.db.begin().await.unwrap();
        for _ in 0..count {
            let entry = AuditEntry { actor: "x", action, target: "x", ..Default::default() };
            tx.append("acme", entry, quota).await.unwrap();
        }
        tx.commit().await.unwrap();
    }

    /// Every row of every table that belongs to an organization or its projects.
    async fn everything(&self, organization: &str) -> String {
        let own = [
            "projects",
            "organization_roles",
            "organization_tokens",
            "invitations",
            "webhooks",
            "mail_templates",
            "audit",
        ]
        .map(|table| (table, format!("organization = '{organization}'")));
        let messages =
            format!("webhook in (select id from webhooks where organization = '{organization}')");
        let in_projects = [
            "flags",
            "flag_configs",
            "segments",
            "experiments",
            "sdk_keys",
            "change_requests",
            "snapshots",
        ]
        .map(|table| (table, format!("project like '{organization}.%'")));
        let tables: Vec<_> =
            own.into_iter().chain(in_projects).chain([("webhook_deliveries", messages)]).collect();
        let itself = self.app.db.begin().await.unwrap().organization(organization).await.ok();
        format!("{itself:?} {}", self.direct.dump(&tables).await)
    }

    /// Proposals without changes. Returns their ids.
    async fn propose(&self, project: &str, count: usize) -> Vec<uuid::Uuid> {
        let ids: Vec<_> = (0..count).map(|_| uuid::Uuid::new_v4()).collect();
        let mut tx = self.app.db.begin().await.unwrap();
        for id in &ids {
            let (title, author_id, author) = ("x", "x", "x");
            let request = NewRequest {
                id: *id,
                project,
                title,
                changes: &[],
                author_id,
                person: None,
                author,
                apply_in_seconds: None,
                series: None,
            };
            tx.insert_request(&request).await.unwrap();
        }
        tx.commit().await.unwrap();
        ids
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

/// Where identity providers reach the control plane.
const SCIM: &str = "https://feature.example/api/v1/scim/v2";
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

/// A token is not a second person: it counts as the one who created it.
#[tokio::test]
async fn nobody_approves_their_own_change_with_a_token() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let bob = test.user(&admin, "bob", "admin", json!({})).await;

    let requests = "/projects/shop/change-requests";
    let change = json!({"kind": "flag_config", "flag": "checkout", "environment": "production",
        "config": on(), "version": 0});
    let proposal = json!({"title": "Launch", "changes": [change]});
    let send = async |token: &str, path: &str, body: &Value| {
        let request = Request::post(format!("/api/v1{path}"))
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let (status, body, _) = test.send(request).await;
        (status, body)
    };
    let decide = |id: &Value, what: &str| format!("{requests}/{}/{what}", id.as_str().unwrap());

    let first = test.token(&admin, "admin", json!({})).await;
    // One that was created with the other one belongs to the same person.
    let body = json!({"name": "second", "role": "admin"});
    let second = send(&first, "/tokens", &body).await.1;
    let secret = second["token"].as_str().unwrap();

    let own = test.ok(&admin, "POST", requests, proposal.clone()).await["id"].clone();
    for token in [&first, secret] {
        let (status, body) = send(token, &decide(&own, "approve"), &json!({})).await;
        assert_eq!((status, &body["error"]["code"]), (StatusCode::FORBIDDEN, &json!("forbidden")));
    }
    let proposed = send(secret, requests, &proposal).await.1["id"].clone();
    let revoke = format!("/tokens/{}", second["id"].as_str().unwrap());
    test.ok(&admin, "DELETE", &revoke, json!({})).await;
    test.fails(&admin, "POST", &decide(&proposed, "approve"), json!({}), "forbidden").await;
    // They can take it back.
    test.ok(&admin, "POST", &decide(&proposed, "reject"), json!({})).await;
    let listed = test.ok(&admin, "GET", requests, json!({})).await;
    let listed = listed.as_array().unwrap().iter().find(|r| r["id"] == proposed).unwrap();
    assert_eq!(
        (&listed["status"], &listed["author"]),
        (&json!("cancelled"), &json!("second (token)"))
    );

    let pipeline = test.token(&bob, "editor", json!({})).await;
    let proposed = send(&pipeline, requests, &proposal).await.1["id"].clone();
    let roles = test.ok(&admin, "GET", "/role-bindings", json!({})).await;
    let me = test.ok(&bob, "GET", "/auth/me", json!({})).await;
    let mine =
        |role: &&Value| me["id"] == format!("user:{}", role["user_id"].as_str().unwrap_or(""));
    let role = roles.as_array().unwrap().iter().find(mine).unwrap();
    let role = format!("/role-bindings/{}", role["id"].as_str().unwrap());
    let viewer = json!({"user_id": me["id"].as_str().unwrap()[5..], "role": "viewer"});
    test.ok(&admin, "POST", "/role-bindings", viewer).await;
    test.ok(&admin, "DELETE", &role, json!({})).await;
    test.fails(&bob, "POST", &decide(&proposed, "reject"), json!({}), "forbidden").await;
    let approver = test.user(&admin, "eve", "admin", json!({})).await;

    // Another token of the author needs the role for that.
    let viewer = test.token(&admin, "viewer", json!({})).await;
    assert_eq!(send(&viewer, &decide(&own, "reject"), &json!({})).await.0, StatusCode::FORBIDDEN);

    // Nobody knows who created a token of the previous version.
    let token = test.token(&approver, "approver", json!({})).await;
    let forget = "update organization_tokens set owner = null where role = 'approver'";
    test.direct.run(forget).await.unwrap();
    let approve = decide(&own, "approve");
    assert_eq!(send(&token, &approve, &json!({})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&token, requests, &proposal).await.0, StatusCode::FORBIDDEN);
    test.direct.run("update organization_tokens set owner = null").await.unwrap();
    assert_eq!(send(&first, "/tokens", &body).await.0, StatusCode::FORBIDDEN);
    let first = test.token(&admin, "admin", json!({})).await;
    let token = test.token(&approver, "approver", json!({})).await;
    // It had stored the author, which is enough for a person.
    test.direct.run("update change_requests set person = null").await.unwrap();
    assert_eq!(send(&first, &approve, &json!({})).await.0, StatusCode::FORBIDDEN);
    assert_eq!(send(&token, &approve, &json!({})).await.0, StatusCode::NO_CONTENT);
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
    for path in ["/users", "/edge-keys", "/role-bindings", "/audit"] {
        test.fails(&user, "GET", path, json!({}), "forbidden").await;
    }
    // Everybody sees their own tokens, and others do not show.
    assert_eq!(test.ok(&user, "GET", "/tokens", json!({})).await, json!([]));

    // Reading is limited to the environment as well.
    let staging = "/projects/shop/flags/checkout/environments/staging?version=0";
    test.ok(&admin, "PUT", staging, on()).await;
    let key = json!({"environment": "staging", "kind": "server", "name": "staging-key"});
    test.ok(&admin, "POST", "/projects/shop/sdk-keys", key).await;
    let change = |environment: &str| {
        json!({"title": format!("off in {environment}"), "changes": [{"kind": "flag_config",
            "flag": "checkout", "environment": environment, "version": 1, "config": on()}]})
    };
    for environment in ["development", "staging"] {
        let path = "/projects/shop/change-requests";
        test.ok(&admin, "POST", path, change(environment)).await;
    }
    let flag = test.ok(&user, "GET", "/projects/shop/flags/checkout", json!({})).await;
    assert!(flag["environments"].get("development").is_some());
    assert!(flag["environments"].get("staging").is_none(), "{flag}");
    let listed = test.ok(&user, "GET", "/projects/shop/flags", json!({})).await;
    assert!(listed[0]["environments"].get("staging").is_none(), "{listed}");
    for path in ["sdk-keys", "change-requests"] {
        let path = format!("/projects/shop/{path}");
        let own = test.ok(&user, "GET", &path, json!({})).await;
        assert!(!own.to_string().contains("staging"), "{path}: {own}");
        let all = test.ok(&admin, "GET", &path, json!({})).await;
        assert!(all.to_string().contains("staging"), "{path}: {all}");
    }
    let log = test.ok(&user, "GET", "/audit?project=shop", json!({})).await;
    let entries = log.as_array().unwrap();
    assert!(entries.iter().all(|e| e["environment"] != "staging"), "{log}");
    let proposed = entries.iter().filter(|e| e["action"] == "change_request.create");
    let shown: Vec<bool> = proposed.map(|e| e["after"].is_null()).collect();
    // The newest first: the one of staging says nothing of what it would change.
    assert_eq!(shown, [true, false], "{log}");
    // A page is filled with what is within reach.
    let page = test.ok(&user, "GET", "/audit?project=shop&limit=2", json!({})).await;
    assert_eq!(page.as_array().unwrap().len(), 2);
    let path = "/audit?project=shop&environment=staging";
    test.fails(&user, "GET", path, json!({}), "forbidden").await;
    let trial = json!({"environment": "staging", "flag": "checkout", "context": {}});
    test.fails(&user, "POST", "/projects/shop/evaluate", trial, "forbidden").await;
    // A segment does not tell which flags use it elsewhere.
    let rules = json!({"key": "beta", "name": "Beta", "rule": {"conditions": [
        {"attribute": "a", "operator": "one_of", "values": ["1"]}]}});
    test.ok(&admin, "PUT", "/projects/shop/segments/beta?version=0", rules).await;
    let targeting = json!({"enabled": true, "fallthrough": {"variant": "on"}, "rules": [{
        "conditions": [{"attribute": "a", "operator": "in_segment", "values": ["beta"]}],
        "serve": {"variant": "on"}}]});
    let staging = "/projects/shop/flags/checkout/environments/staging?version=1";
    test.ok(&admin, "PUT", staging, targeting).await;
    let used = |listed: Value| listed[0]["used_by"].clone();
    let path = "/projects/shop/segments";
    assert_eq!(used(test.ok(&admin, "GET", path, json!({})).await), json!(["checkout"]));
    assert_eq!(used(test.ok(&user, "GET", path, json!({})).await), json!([]));
    // Nor why a scheduled change failed.
    let scheduled = json!({"title": "later", "at": test.in_hours(1), "changes": [{
        "kind": "flag_config", "flag": "checkout", "environment": "development", "version": 1,
        "config": on()}]});
    let id = test.ok(&admin, "POST", "/projects/shop/schedules", scheduled).await["id"].clone();
    let id = id.as_str().unwrap().parse().unwrap();
    let mut tx = test.app.db.begin().await.unwrap();
    tx.settle_schedule(id, "failed", Some("production says no")).await.unwrap();
    tx.commit().await.unwrap();
    let path = "/projects/shop/schedules";
    let own = test.ok(&user, "GET", path, json!({})).await;
    assert_eq!((&own[0]["status"], &own[0]["outcome"]), (&json!("failed"), &Value::Null));
    let all = test.ok(&admin, "GET", path, json!({})).await;
    assert_eq!(all[0]["outcome"], "production says no");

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
    // Nobody can have a name for which failures could not be stored.
    let long = "\u{1f680}".repeat(400);
    assert_eq!(test.send(login(&long, "wrong")).await.0, StatusCode::UNAUTHORIZED);
    let long = format!("{long}x");
    assert_eq!(test.send(login(&long, "wrong")).await.0, StatusCode::UNAUTHORIZED);
    let user = json!({"username": long, "password": PASSWORD});
    test.fails(&admin, "POST", "/users", user, "invalid").await;
    // Also for a right guess among many that arrive before the first one has failed.
    let user = json!({"username": "eva", "password": PASSWORD});
    test.ok(&admin, "POST", "/users", user).await;
    let at_once = |passwords: Vec<&'static str>| {
        futures::future::join_all(passwords.into_iter().map(|p| test.send(login("eva", p))))
    };
    for (status, ..) in at_once(vec![PASSWORD; 15]).await {
        assert_eq!(status, StatusCode::NO_CONTENT, "only failures count");
    }
    let mut guesses = vec!["wrong"; 40];
    guesses.push(PASSWORD);
    let answers = at_once(guesses).await;
    assert_eq!(answers[40].0, StatusCode::TOO_MANY_REQUESTS);
    let known = answers.iter().filter(|answer| answer.0 == StatusCode::UNAUTHORIZED).count();
    assert!(known < 20, "the right one looks like most others: {known}");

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
    assert!(test.direct.run("delete from audit").await.is_err());
    assert!(test.direct.run("update audit set actor = 'x'").await.is_err());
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
    let last = async || test.last_snapshot("shop", "development").await.unwrap();
    let snapshot = test.app.db.snapshot(&last().await).await.unwrap().unwrap().content;
    let content = SnapshotContent::decode(snapshot.as_slice()).unwrap();
    let definition: Value = serde_json::from_str(&content.flag_configuration).unwrap();
    assert_eq!(definition["flags"]["color"]["metadata"], json!({"owner": "eva"}));

    // A replica of the previous version published something else.
    let before = last().await.revision;
    setup::republish_projects(&*test.app.db).await;
    assert_eq!(last().await.revision, before, "nothing to do");
    let mut tx = test.app.db.begin().await.unwrap();
    let other = NewSnapshot {
        project: "shop",
        environment: "development",
        revision: before + 1,
        schema_version: 1,
        checksum: b"",
        content: b"",
    };
    tx.insert_snapshot(&other).await.unwrap();
    tx.commit().await.unwrap();
    setup::republish_projects(&*test.app.db).await;
    assert_eq!(last().await.revision, before + 2);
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
    let listed = test.ok(&admin, "GET", experiments, json!({})).await;
    let id = listed[0]["id"].as_str().unwrap().to_owned();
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
                fields_json: String::new(),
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
    let set_metrics = async |metrics: &Value| {
        let update = format!("update experiments set metrics = '{metrics}'");
        assert_eq!(test.direct.run(&update).await.unwrap(), 1);
    };
    let next = json!([{"event": "purchase", "kind": "median", "window": 7}, {"event": "revenue"}]);
    set_metrics(&next).await;
    // A repeated delivery must not count twice.
    sync.report_events(request(&batch, &key)).await.unwrap();
    sync.report_events(request(&batch, &key)).await.unwrap();
    assert!(sync.report_events(request(&batch, "bfe_wrong")).await.is_err());
    set_metrics(&listed[0]["metrics"]).await;
    // The edge must not send a batch forever that the database cannot store.
    let mut unusable = batch.clone();
    unusable.batch_id = uuid::Uuid::new_v4().to_string();
    unusable.metrics[0].timestamp_ms = i64::MAX;
    let error = sync.report_events(request(&unusable, &key)).await.unwrap_err();
    assert_eq!(error.code(), tonic::Code::InvalidArgument);

    // An edge of the previous version accepts values whose square is out of range.
    let revenue = batch.metrics.iter().filter(|m| m.name == "revenue");
    let too_large = revenue.flat_map(|m| {
        [1e200, -1e308, 1e-200].map(|value| NewMetric {
            project: m.project.clone(),
            name: m.name.clone(),
            unit: m.unit.clone(),
            value,
            at: m.timestamp_ms + 60_000,
            fields: None,
        })
    });
    let mut report = test.app.db.report().await.unwrap();
    report.add_metrics("development", &too_large.collect::<Vec<_>>()).await.unwrap();
    report.commit().await.unwrap();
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
    let unrelated = "select count(*) from metric_events where name = 'unrelated'";
    assert_eq!(test.direct.number(unrelated).await, 0);

    // A data warehouse reads the units in pages, and adds what it knows about them.
    let units = format!("{experiments}/cta/exposures");
    let first = test.ok(&admin, "GET", &format!("{units}?limit=3"), json!({})).await;
    assert_eq!(first["units"].as_array().unwrap().len(), 3);
    // "flicker" sorts first, and it has seen both variants.
    assert_eq!(first["units"][0]["multiple"], true);
    assert_eq!(first["units"][1]["multiple"], false);
    let cursor = first["next"].as_str().unwrap().to_owned();
    let next = test.ok(&admin, "GET", &format!("{units}?limit=3&after={cursor}"), json!({})).await;
    assert!(next["units"][0]["unit"].as_str().unwrap() > cursor.as_str());
    let all = test.ok(&admin, "GET", &format!("{units}?limit=5000"), json!({})).await;
    assert_eq!((all["units"].as_array().unwrap().len(), &all["next"]), (2_001, &Value::Null));
    let import = format!("{experiments}/cta/metrics");
    let at = "2020-01-01T00:00:00Z";
    let event = |extra: Value| {
        let mut event = json!({"event": "purchase", "at": at});
        event.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        json!({"events": [event]})
    };
    let hashed = biatec_proto::unit("shop", "person-1");
    test.ok(&admin, "POST", &import, event(json!({"targeting_key": "person-1"}))).await;
    test.ok(&admin, "POST", &import, event(json!({"unit": hashed, "value": 2.5}))).await;
    let stored = format!("select count(*) from metric_events where unit = '{hashed}'");
    assert_eq!(test.direct.number(&stored).await, 2);
    // A lost answer and a second try add nothing.
    let mut again = event(json!({"unit": hashed}));
    again["batch"] = json!("7b0a4ae8-3c58-4a86-bb7d-0a4c1f0e8a99");
    test.ok(&admin, "POST", &import, again.clone()).await;
    test.ok(&admin, "POST", &import, again).await;
    assert_eq!(test.direct.number(&stored).await, 3);
    for bad in [
        event(json!({})),
        event(json!({"targeting_key": "a", "unit": hashed})),
        event(json!({"unit": "ABC"})),
        event(json!({"targeting_key": "a", "event": "unrelated"})),
        event(json!({"targeting_key": "a", "value": 1e300})),
        event(json!({"targeting_key": "a", "at": "yesterday"})),
        event(json!({"targeting_key": "a", "at": "2999-01-01T00:00:00Z"})),
        event(json!({"targeting_key": "a", "at": "0001-01-01T00:00:00Z"})),
        json!({"events": []}),
    ] {
        test.fails(&admin, "POST", &import, bad, "invalid").await;
    }
    let viewer = test.user(&admin, "viewer", "viewer", json!({"project": "shop"})).await;
    test.fails(&viewer, "GET", &units, json!({}), "forbidden").await;
    test.ok(&admin, "POST", &import, event(json!({"unit": hashed.to_uppercase()}))).await;
    test.fails(&viewer, "POST", &import, event(json!({"targeting_key": "a"})), "forbidden").await;

    test.ok(&admin, "POST", &format!("{experiments}/cta/stop"), json!({})).await;
    test.fails(&admin, "POST", &import, event(json!({"targeting_key": "a"})), "conflict").await;
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=1"), split(60_000)).await;
}

/// With what the units did before the experiment, the results say something else than
/// without it, with numbers that can be checked by hand.
///
/// There are 200 units in each group. A quarter of a group has each combination of the
/// history x (two values, 10 apart) and of e (0 or 1). What a unit does is x + e, and 0.5
/// more with `on`. The groups differ in their history: the mean of x is 5 with `off` and 3
/// with `on`. Without CUPED `on` is 1.5 lower. With it, theta is 1, so the outcome minus
/// theta times the history is e, or e + 0.5: `on` is 0.5 higher.
#[tokio::test]
async fn experiment_results_are_adjusted_with_cuped() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let experiments = "/projects/shop/experiments";
    let mean = |event: &str| json!({"event": event, "kind": "mean"});
    let experiment = json!({"key": "cta", "name": "Button", "environment": "development",
        "flag": "checkout", "control_variant": "off",
        "metrics": [mean("spend"), mean("fresh"), mean("steady")]});
    test.ok(&admin, "POST", experiments, experiment).await;
    let split = json!({"enabled": true, "fallthrough": {"split": [
        {"variant": "on", "weight": 50_000}, {"variant": "off", "weight": 50_000}]}});
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=0"), split).await;
    test.ok(&admin, "POST", &format!("{experiments}/cta/start"), json!({})).await;
    let id = test.experiment(&admin, "shop").await;
    let key = json!({"environment": "development", "name": "edge"});
    let key = test.ok(&admin, "POST", "/edge-keys", key).await["key"].as_str().unwrap().to_owned();
    test.app.hub.refresh().await.unwrap();

    let now: i64 = 4_000_000_000_000;
    let day = 86_400_000;
    let mut batch =
        ReportEventsRequest { batch_id: uuid::Uuid::new_v4().to_string(), ..Default::default() };
    for n in 0..400u32 {
        let (unit, on) = (format!("u{n}"), n % 2 == 0);
        let cell = (n / 2) % 4;
        let history = if cell < 2 { 0.0 } else { 10.0 } - if on { 2.0 } else { 0.0 };
        let noise = f64::from(cell % 2);
        let done = history + noise + if on { 0.5 } else { 0.0 };
        batch.exposures.push(Exposure {
            experiment_id: id.clone(),
            unit: unit.clone(),
            variant: if on { "on" } else { "off" }.into(),
            timestamp_ms: now,
        });
        let mut event = |name: &str, timestamp_ms, value| {
            batch.metrics.push(MetricEvent {
                project: "shop".into(),
                name: name.into(),
                unit: unit.clone(),
                value,
                timestamp_ms,
                fields_json: String::new(),
            });
        };
        event("spend", now - day, history);
        event("spend", now, done);
        // Older than the 14 days that count as history.
        event("spend", now - 15 * day, f64::from(n) * 1000.0);
        // Nothing before the experiment.
        event("fresh", now, done);
        // The same history for everybody.
        event("steady", now - day, 3.0);
        event("steady", now, done);
    }
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let mut request = tonic::Request::new(batch);
    request.metadata_mut().insert("authorization", format!("Bearer {key}").parse().unwrap());
    sync.report_events(request).await.unwrap();

    let results = test.ok(&admin, "GET", &format!("{experiments}/cta/results"), json!({})).await;
    let number = |value: &Value| value.as_f64().unwrap_or_else(|| panic!("{results}"));
    let near = |value: &Value, expected: f64| {
        assert!((number(value) - expected).abs() < 1e-6, "{value} is not {expected}: {results}");
    };
    // The half width of the interval of a difference of two groups of 200, in each of which
    // the mean squared distance from the mean is this. The sample variance is 200/199 of it,
    // and the variance of the difference twice the sample variance by 200.
    let half = |variance: f64| 1.959_964 * (2.0 * variance / 199.0).sqrt();
    let width = |comparison: &Value| {
        (number(&comparison["interval"][1]) - number(&comparison["interval"][0])) / 2.0
    };

    let variants = &results["metrics"][0]["variants"];
    let (off, on) = (&variants[0], &variants[1]);
    assert_eq!((off["variant"].as_str(), on["variant"].as_str()), (Some("off"), Some("on")));
    near(&off["mean"], 5.5);
    near(&on["mean"], 4.0);
    // A history that adds up to nothing is none: half of `off` has 0.
    assert_eq!((&off["units_with_history"], &on["units_with_history"]), (&json!(100), &json!(200)));
    assert_eq!((&off["adjusted"], &off["comparison"]), (&Value::Null, &Value::Null));
    let plain = &on["comparison"];
    near(&plain["difference"], -1.5);
    // The variance of x is 25, that of e 0.25.
    near(&json!(width(plain)), half(25.25));
    let adjusted = &on["adjusted"];
    near(&adjusted["theta"], 1.0);
    near(&adjusted["correlation"], (25.0f64 / 25.25).sqrt());
    near(&adjusted["comparison"]["difference"], 0.5);
    // Relative to what the control did, not to its adjusted mean.
    near(&adjusted["comparison"]["lift"], 0.5 / 5.5);
    near(&json!(width(&adjusted["comparison"])), half(0.25));
    assert_eq!((&on["verdict_basis"], &on["verdict"]), (&json!("cuped"), &json!("better")));

    // Without history, or with the same one for all, there is nothing to adjust with.
    for (metric, with_history) in [(1, 0), (2, 200)] {
        let on = &results["metrics"][metric]["variants"][1];
        assert_eq!(on["units_with_history"], with_history, "{results}");
        assert_eq!(on["adjusted"], Value::Null, "{results}");
        assert_eq!(on["verdict_basis"], "plain", "{results}");
        near(&on["comparison"]["difference"], -1.5);
    }
}

/// In seconds. Stands still until a test sets it.
#[derive(Default)]
struct Stopped(AtomicI64);

impl Clock for Stopped {
    fn unix_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed) * 1000
    }
}

#[tokio::test]
async fn trials_and_own_flags_follow_the_clock() {
    let (mut test, admin) = Test::new().await;
    let clock = Arc::new(Stopped::default());
    test.app.clock = clock.clone();
    test.app.self_environment = "development".into();
    test.router = api::router(test.app.clone());
    let own = "/projects/biatec-feature";
    let flag = json!({"key": "timed", "type": "boolean"});
    test.ok(&admin, "POST", &format!("{own}/flags"), flag).await;
    let config = json!({"enabled": true, "fallthrough": {"variant": "off"}, "rules": [
        {"conditions": [
            {"attribute": "$flagd.timestamp", "operator": "greater_or_equal", "values": [100]}],
         "serve": {"variant": "on"}}]});
    let path = format!("{own}/flags/timed/environments/development?version=0");
    test.ok(&admin, "PUT", &path, config).await;
    test.app.hub.refresh().await.unwrap();
    for (time, expected) in [(99, "off"), (100, "on")] {
        clock.0.store(time, Ordering::Relaxed);
        let trial = json!({"environment": "development", "flag": "timed", "context": {}});
        let result = test.ok(&admin, "POST", &format!("{own}/evaluate"), trial).await;
        assert_eq!(result["variant"], expected);
        let all = test.ok(&admin, "POST", "/self/ofrep/v1/evaluate/flags", json!({})).await;
        let flags = all["flags"].as_array().unwrap();
        let timed = flags.iter().find(|flag| flag["key"] == "timed").unwrap();
        assert_eq!(timed["variant"], expected);
    }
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
    // Two types of the same name get a number, and generated clients would see a type
    // that they know change its meaning.
    for name in document["components"]["schemas"].as_object().unwrap().keys() {
        assert!(!name.ends_with(|c: char| c.is_ascii_digit()), "{name}");
    }
}

#[tokio::test]
async fn metrics_show_edges_that_are_behind() {
    let (test, _) = Test::new().await;
    let published = test.app.db.published().await.unwrap().into_iter();
    let current: Vec<_> = published
        .filter(|s| s.environment == "production")
        .map(|s| (s.project, s.revision as u64))
        .collect();
    test.edge("current", current, "").await;
    test.edge("old", vec![], "").await;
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
    while test.last_snapshot("shop", "qa").await.is_none()
        || test.last_snapshot("biatec-feature", "qa").await.is_none()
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
    let config = serde_json::from_value(on()).unwrap();
    let mut tx = test.app.db.begin().await.unwrap();
    tx.save_config("shop", "checkout", "production", &config, "test").await.unwrap();
    tx.commit().await.unwrap();
    test.fails(&admin, "DELETE", "/projects/shop", none.clone(), "conflict").await;
    test.direct.run("delete from flag_configs where project = 'shop'").await.unwrap();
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
    test.direct.run("update users set provider = 'ldap' where username = 'eva'").await.unwrap();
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
    let expire = "update organization_tokens set expires_at = '2020-01-01'";
    test.direct.run(expire).await.unwrap();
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

#[tokio::test]
async fn people_create_tokens_for_themselves_that_end_with_their_membership() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let none = Value::Null;
    let eva = test.user(&admin, "eva", "editor", json!({"project": "shop"})).await;
    let jan = test.user(&admin, "jan", "viewer", json!({"project": "shop"})).await;

    // At most their own role, in their own scope.
    let wish = |role: &str, scope: Value| {
        let mut body = json!({"name": "mine", "role": role});
        body.as_object_mut().unwrap().extend(scope.as_object().unwrap().clone());
        body
    };
    test.fails(&eva, "POST", "/tokens", wish("approver", json!({"project": "shop"})), "forbidden")
        .await;
    test.fails(&eva, "POST", "/tokens", wish("editor", json!({})), "forbidden").await;
    let created =
        test.ok(&eva, "POST", "/tokens", wish("editor", json!({"project": "shop"}))).await;
    let mine = User(created["token"].as_str().unwrap().to_owned());
    test.ok(&mine, "GET", "/projects/shop/flags", none.clone()).await;

    // A token makes no tokens, only that of an administrator does as before.
    test.fails(&mine, "POST", "/tokens", wish("viewer", json!({"project": "shop"})), "forbidden")
        .await;
    test.fails(
        &mine,
        "DELETE",
        &format!("/tokens/{}", created["id"].as_str().unwrap()),
        none.clone(),
        "forbidden",
    )
    .await;
    // One member does not use up the tokens of the organization.
    for _ in 0..9 {
        test.ok(&eva, "POST", "/tokens", wish("viewer", json!({"project": "shop"}))).await;
    }
    test.fails(&eva, "POST", "/tokens", wish("viewer", json!({"project": "shop"})), "conflict")
        .await;
    for token in
        test.ok(&eva, "GET", "/tokens", none.clone()).await.as_array().unwrap().iter().skip(1)
    {
        let path = format!("/tokens/{}", token["id"].as_str().unwrap());
        test.ok(&eva, "DELETE", &path, none.clone()).await;
    }

    // Each sees only their own, and cannot revoke the tokens of others.
    let theirs = test.ok(&jan, "POST", "/tokens", wish("viewer", json!({"project": "shop"}))).await;
    for (who, count) in [(&eva, 1), (&jan, 1), (&admin, 2)] {
        let listed = test.ok(who, "GET", "/tokens", none.clone()).await;
        assert_eq!(listed.as_array().unwrap().len(), count);
    }
    let path = format!("/tokens/{}", theirs["id"].as_str().unwrap());
    test.fails(&eva, "DELETE", &path, none.clone(), "not_found").await;
    test.ok(&jan, "DELETE", &path, none.clone()).await;

    // A smaller role of the owner makes the token smaller.
    let (status, _) = test.call(&mine, "GET", "/users", none.clone()).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    test.direct
        .run("update organization_roles set role = 'viewer' where role = 'editor'")
        .await
        .unwrap();
    let flag = json!({"key": "x", "type": "boolean"});
    let path = "/projects/shop/flags";
    let (status, _) = test.call(&mine, "POST", path, flag).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    test.ok(&mine, "GET", path, none.clone()).await;

    // It ends with the membership, and with the account.
    test.direct.run("delete from organization_roles where role = 'viewer'").await.unwrap();
    let (status, _) = test.call(&mine, "GET", path, none.clone()).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let id = test.ok(&admin, "GET", "/tokens", none.clone()).await[0]["id"].clone();
    assert!(id.is_string(), "the administrator can still revoke it");
}

#[tokio::test]
async fn an_invitation_of_a_token_ends_with_the_rights_of_its_owner() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let bob = stranger(&test, &operator, "bob").await;
    let token = json!({"name": "ci", "role": "admin"});
    let token =
        User(test.ok(&acme, "POST", "/tokens", token).await["token"].as_str().unwrap().into());
    let (status, _) = test.call(&token, "GET", "/tokens", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let invitation = json!({"role": "admin"});
    let invitation = test.ok(&token, "POST", "/invitations", invitation).await;
    let users = test.ok(&operator, "GET", "/users", json!({})).await;
    let acme_id = users.as_array().unwrap().iter().find(|u| u["username"] == "acme").unwrap();
    let path = format!("/users/{}", acme_id["id"].as_str().unwrap());
    test.ok(&operator, "PATCH", &path, json!({"disabled": true})).await;
    let (status, _) = test.call(&token, "GET", "/tokens", json!({})).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let accept = json!({"invitation": invitation["invitation"]});
    test.fails(&bob, "POST", "/invitations/accept", accept, "not_found").await;
}

#[tokio::test]
async fn the_administrator_of_a_project_delegates_within_it() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    test.ok(&admin, "POST", "/projects", json!({"key": "blog", "name": "Blog"})).await;
    let none = json!({});
    let pia = test.user(&admin, "pia", "admin", json!({"project": "shop"})).await;
    let eva = test.user(&admin, "eva", "viewer", json!({"project": "blog"})).await;

    // They see and change the roles within their project, and nothing else.
    let bindings = test.ok(&pia, "GET", "/role-bindings", none.clone()).await;
    assert!(bindings.as_array().unwrap().iter().all(|b| b["project"] == "shop"), "{bindings}");
    let users = test.ok(&admin, "GET", "/users", none.clone()).await;
    let eva_id =
        users.as_array().unwrap().iter().find(|u| u["username"] == "eva").unwrap()["id"].clone();
    let give =
        |role: &str, project: Value| json!({"user_id": eva_id, "role": role, "project": project});
    let given = test.ok(&pia, "POST", "/role-bindings", give("editor", json!("shop"))).await;
    test.fails(&pia, "POST", "/role-bindings", give("viewer", Value::Null), "forbidden").await;
    test.fails(&pia, "POST", "/role-bindings", give("viewer", json!("blog")), "not_found").await;
    test.ok(&eva, "GET", "/projects/shop/flags", none.clone()).await;
    let path = format!("/role-bindings/{}", given["id"].as_str().unwrap());
    test.ok(&pia, "DELETE", &path, none.clone()).await;
    let org_wide = bindings_of(&test, &admin, "admin").await;
    test.fails(&pia, "DELETE", &format!("/role-bindings/{org_wide}"), none.clone(), "not_found")
        .await;

    // Invitations: only to their project, and never with more than they have.
    let invite = |project: Value| json!({"role": "editor", "project": project});
    test.ok(&pia, "POST", "/invitations", invite(json!("shop"))).await;
    test.fails(&pia, "POST", "/invitations", invite(Value::Null), "forbidden").await;
    test.fails(&pia, "POST", "/invitations", invite(json!("blog")), "not_found").await;
    // The administrator of one project does not manage the organization.
    for path in ["/webhooks", "/audit"] {
        test.fails(&pia, "GET", path, none.clone(), "forbidden").await;
    }

    // A token with fewer permissions than its role: reads the audit log, changes nothing.
    let wish = json!({"name": "audit", "role": "admin", "permissions": ["audit_read"]});
    let token =
        User(test.ok(&admin, "POST", "/tokens", wish).await["token"].as_str().unwrap().into());
    test.ok(&token, "GET", "/audit", none.clone()).await;
    test.fails(&token, "GET", "/webhooks", none.clone(), "forbidden").await;
    test.fails(
        &token,
        "POST",
        "/role-bindings",
        json!({"group_name": "x", "role": "viewer"}),
        "forbidden",
    )
    .await;
    let flag = json!({"key": "x", "type": "boolean"});
    test.fails(&token, "POST", "/projects/shop/flags", flag, "forbidden").await;
    // One with a permission that changes things works, also under the lock of the organization.
    let wish = json!({"name": "keys", "role": "admin", "permissions": ["project_manage"]});
    let keys = test.ok(&admin, "POST", "/tokens", wish).await;
    let keys = User(keys["token"].as_str().unwrap().into());
    let key = json!({"environment": "production", "kind": "server", "name": "x"});
    test.ok(&keys, "POST", "/projects/shop/sdk-keys", key).await;
    test.fails(&keys, "GET", "/audit", none.clone(), "forbidden").await;
    // And a person cannot give a token more than they have.
    let wish = json!({"name": "more", "role": "admin", "project": "shop"});
    test.ok(&pia, "POST", "/tokens", wish).await;
    let wish = json!({"name": "more", "role": "editor", "project": "blog"});
    test.fails(&eva, "POST", "/tokens", wish, "forbidden").await;
}

/// The id of the role binding of the first person with this role in the whole organization.
async fn bindings_of(test: &Test, admin: &User, role: &str) -> String {
    let all = test.ok(admin, "GET", "/role-bindings", json!({})).await;
    let found =
        all.as_array().unwrap().iter().find(|b| b["role"] == role && b["project"].is_null());
    found.unwrap()["id"].as_str().unwrap().to_owned()
}

/// A person with the id, who has only the custom role.
async fn with_custom_role(test: &Test, admin: &User, name: &str, role: &str) -> User {
    let created =
        test.ok(admin, "POST", "/users", json!({"username": name, "password": PASSWORD})).await;
    let binding = json!({"user_id": created["id"], "custom_role": role});
    test.ok(admin, "POST", "/role-bindings", binding).await;
    test.login(name).await
}

/// Somebody whose only role is one that manages members.
async fn erik_for_invitations(test: &Test, admin: &User) -> User {
    let role = json!({"permissions": ["members_manage"]});
    test.ok(admin, "PUT", "/custom-roles/inviter", role).await;
    with_custom_role(test, admin, "inviter-user", "inviter").await
}

#[tokio::test]
async fn an_organization_defines_roles_from_permissions() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let none = json!({});
    let audit = json!({"description": "Reads the log", "permissions": ["audit_read"]});
    test.ok(&admin, "PUT", "/custom-roles/auditor", audit).await;
    let both = json!({"permissions": ["audit_read", "tokens_manage"]});
    test.ok(&admin, "PUT", "/custom-roles/billing", both).await;
    for (name, body) in [
        ("Auditor", json!({"permissions": ["audit_read"]})),
        ("a:b", json!({"permissions": ["audit_read"]})),
        ("empty", json!({"permissions": []})),
        ("unknown", json!({"permissions": ["everything"]})),
    ] {
        let (status, answer) =
            test.call(&admin, "PUT", &format!("/custom-roles/{name}"), body).await;
        assert!(status.is_client_error(), "{name}: {answer}");
    }
    let listed = test.ok(&admin, "GET", "/custom-roles", none.clone()).await;
    assert_eq!(listed.as_array().unwrap().len(), 2);
    assert_eq!(listed[0]["name"], "auditor");
    assert_eq!(listed[0]["permissions"], json!(["audit_read"]));

    // Somebody with the role has its permissions and nothing else.
    let dana = with_custom_role(&test, &admin, "dana", "auditor").await;
    test.ok(&dana, "GET", "/audit", none.clone()).await;
    test.ok(&dana, "GET", "/projects/shop/flags", none.clone()).await;
    test.fails(&dana, "GET", "/webhooks", none.clone(), "forbidden").await;
    let flag = json!({"key": "other", "type": "boolean"});
    test.fails(&dana, "POST", "/projects/shop/flags", flag, "forbidden").await;
    test.fails(
        &dana,
        "PUT",
        "/custom-roles/auditor",
        json!({"permissions": ["audit_read"]}),
        "forbidden",
    )
    .await;

    // The role is changed for the people who have it, at once.
    test.ok(&admin, "PUT", "/custom-roles/auditor", json!({"permissions": ["flags_write"]})).await;
    test.fails(&dana, "GET", "/audit", none.clone(), "forbidden").await;
    let flag = json!({"key": "other", "type": "boolean"});
    test.ok(&dana, "POST", "/projects/shop/flags", flag).await;

    // Permissions from several roles count together, also when a role is saved.
    test.ok(&admin, "PUT", "/custom-roles/boss", json!({"permissions": ["organization_manage"]}))
        .await;
    let gil = with_custom_role(&test, &admin, "gil", "boss").await;
    let people = test.ok(&admin, "GET", "/users", none.clone()).await;
    let gil_id =
        people.as_array().unwrap().iter().find(|u| u["username"] == "gil").unwrap()["id"].clone();
    test.ok(&admin, "POST", "/role-bindings", json!({"user_id": gil_id, "role": "editor"})).await;
    test.ok(
        &gil,
        "PUT",
        "/custom-roles/mixed",
        json!({"permissions": ["flags_write", "organization_manage"]}),
    )
    .await;
    // Approving goes with proposing, and nobody cuts what they could not give.
    let alone = json!({"permissions": ["changes_approve"]});
    test.fails(&admin, "PUT", "/custom-roles/reviewer", alone, "invalid").await;
    test.ok(
        &admin,
        "PUT",
        "/custom-roles/wide",
        json!({"permissions": ["flags_write", "audit_read", "tokens_manage"]}),
    )
    .await;
    test.fails(
        &gil,
        "PUT",
        "/custom-roles/wide",
        json!({"permissions": ["flags_write"]}),
        "forbidden",
    )
    .await;
    // A role that only manages members cannot write invitations that would never work.
    let invite = json!({"role": "viewer"});
    test.fails(
        &erik_for_invitations(&test, &admin).await,
        "POST",
        "/invitations",
        invite,
        "forbidden",
    )
    .await;
    // Nobody gives more than they have, also with a role of the organization.
    let manager = json!({"permissions": ["members_manage"]});
    test.ok(&admin, "PUT", "/custom-roles/members", manager).await;
    let erik = with_custom_role(&test, &admin, "erik", "members").await;
    let target =
        test.ok(&admin, "POST", "/users", json!({"username": "fay", "password": PASSWORD})).await;
    let wish = json!({"user_id": target["id"], "custom_role": "billing"});
    test.fails(&erik, "POST", "/role-bindings", wish, "forbidden").await;
    let wish = json!({"user_id": target["id"], "role": "editor"});
    test.fails(&erik, "POST", "/role-bindings", wish, "forbidden").await;
    let missing = json!({"user_id": target["id"], "custom_role": "nothing"});
    test.fails(&admin, "POST", "/role-bindings", missing, "not_found").await;
    let both = json!({"user_id": target["id"], "custom_role": "billing", "role": "viewer"});
    let (status, _) = test.call(&admin, "POST", "/role-bindings", both).await;
    assert!(status.is_client_error());
    // A role that is given cannot be deleted. Without people, it can.
    test.fails(&admin, "DELETE", "/custom-roles/auditor", none.clone(), "conflict").await;
    let all = test.ok(&admin, "GET", "/role-bindings", none.clone()).await;
    let held: Vec<&Value> =
        all.as_array().unwrap().iter().filter(|b| b["role"] == "c:auditor").collect();
    assert_eq!(held.len(), 1);
    let path = format!("/role-bindings/{}", held[0]["id"].as_str().unwrap());
    test.ok(&admin, "DELETE", &path, none.clone()).await;
    test.ok(&admin, "DELETE", "/custom-roles/auditor", none.clone()).await;
    test.fails(&admin, "DELETE", "/custom-roles/auditor", none.clone(), "not_found").await;
}

#[tokio::test]
async fn an_organization_keeps_its_custom_roles_to_itself() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let bob = stranger(&test, &operator, "bob").await;
    let none = json!({});
    test.ok(&acme, "PUT", "/custom-roles/secret", json!({"permissions": ["audit_read"]})).await;
    assert_eq!(test.ok(&bob, "GET", "/custom-roles", none.clone()).await, json!([]));
    assert_eq!(test.ok(&operator, "GET", "/custom-roles", none.clone()).await, json!([]));
    test.fails(&bob, "DELETE", "/custom-roles/secret", none, "not_found").await;
    // The role of one organization is nothing in another one.
    let created = test.ok(&bob, "GET", "/role-bindings", json!({})).await;
    let person = created[0]["user_id"].clone();
    let wish = json!({"user_id": person, "custom_role": "secret"});
    test.fails(&bob, "POST", "/role-bindings", wish, "not_found").await;
    // The limit is for each organization.
    for n in 0..19 {
        let body = json!({"permissions": ["audit_read"]});
        test.ok(&acme, "PUT", &format!("/custom-roles/r{n}"), body).await;
    }
    let body = json!({"permissions": ["audit_read"]});
    test.fails(&acme, "PUT", "/custom-roles/r19", body.clone(), "conflict").await;
    // Another one that exists can still be changed.
    test.ok(&acme, "PUT", "/custom-roles/r1", body.clone()).await;
    test.ok(&bob, "PUT", "/custom-roles/r19", body).await;
}

#[tokio::test]
async fn an_organization_changes_the_texts_of_its_messages() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let bob = stranger(&test, &operator, "bob").await;
    let none = json!({});

    // All languages, with the text of the program.
    let listed = test.ok(&acme, "GET", "/mail-templates", none.clone()).await;
    assert_eq!(listed["enabled"], true);
    let all = listed["templates"].as_array().unwrap();
    assert_eq!(all.len(), 17);
    assert!(
        all.iter().all(|t| t["custom"] == false && t["body"].as_str().unwrap().contains("{link}"))
    );
    assert_eq!(listed["placeholders"]["invitation"].as_array().unwrap().len(), 5);

    // What is not accepted: unknown or missing placeholders, markup is only text.
    let path = "/mail-templates/invitation/cs";
    for (subject, body) in [
        ("Pozvánka", "Bez odkazu"),
        ("{secret}", "{link}"),
        ("Dva\nřádky", "{link}"),
        ("Pozvánka", "{link} {"),
    ] {
        test.fails(&acme, "PUT", path, json!({"subject": subject, "body": body}), "invalid").await;
    }
    test.fails(
        &acme,
        "PUT",
        "/mail-templates/invitation/xx",
        json!({"subject": "x", "body": "{link}"}),
        "not_found",
    )
    .await;
    test.fails(
        &acme,
        "PUT",
        "/mail-templates/welcome/cs",
        json!({"subject": "x", "body": "{link}"}),
        "not_found",
    )
    .await;

    // Preview shows the values escaped, and saves nothing.
    let text = json!({"subject": "Pozvánka do {organization}", "body": "<b>Dobrý den</b>\n\n{inviter}: {link}"});
    let shown = test.ok(&acme, "POST", &format!("{path}/preview"), text.clone()).await;
    assert_eq!(shown["subject"], "Pozvánka do acme");
    assert!(shown["html"].as_str().unwrap().contains("&lt;b&gt;Dobrý den&lt;/b&gt;"), "{shown}");
    let listed = test.ok(&acme, "GET", "/mail-templates", none.clone()).await;
    assert!(listed["templates"].as_array().unwrap().iter().all(|t| t["custom"] == false));

    // Saved for one language of one organization.
    test.ok(&acme, "PUT", path, text).await;
    let listed = test.ok(&acme, "GET", "/mail-templates", none.clone()).await;
    let changed: Vec<_> =
        listed["templates"].as_array().unwrap().iter().filter(|t| t["custom"] == true).collect();
    assert_eq!(changed.len(), 1);
    assert_eq!(
        (changed[0]["language"].as_str(), changed[0]["subject"].as_str()),
        (Some("cs"), Some("Pozvánka do {organization}"))
    );
    let others = test.ok(&bob, "GET", "/mail-templates", none.clone()).await;
    assert!(others["templates"].as_array().unwrap().iter().all(|t| t["custom"] == false));

    // Only those who manage the organization.
    let eva = test.user(&operator, "eva", "viewer", json!({})).await;
    test.fails(&eva, "GET", "/mail-templates", none.clone(), "forbidden").await;
    test.fails(&eva, "PUT", path, json!({"subject": "x", "body": "{link}"}), "forbidden").await;

    // Invitations by e-mail use it, in the language that was asked for.
    let invite = |email: &str, language: &str| json!({"role": "viewer", "project": "acme.web", "email": email, "language": language});
    let sent = test.ok(&acme, "POST", "/invitations", invite("eva@example.com", "cs")).await;
    assert_eq!(sent["mail_sent"], true);
    let czech = test.mail.sent().pop().unwrap();
    assert_eq!(
        (czech.to.as_str(), czech.subject.as_str()),
        ("eva@example.com", "Pozvánka do acme")
    );
    let link =
        format!("https://feature.example/invitation#{}", sent["invitation"].as_str().unwrap());
    assert!(czech.text.contains(&link) && czech.html.contains(&format!("<a href=\"{link}\">")));
    // Another language, and the text of the program.
    test.ok(&acme, "POST", "/invitations", invite("jan@example.com", "de")).await;
    assert!(test.mail.sent().pop().unwrap().subject.contains("lädt Sie zu acme"));
    // A language that the program does not have is refused, not replaced.
    test.fails(&acme, "POST", "/invitations", invite("jan@example.com", "xx"), "invalid").await;
    test.ok(&acme, "POST", "/invitations", json!({"role": "viewer", "email": "jan@example.com"}))
        .await;
    assert!(test.mail.sent().pop().unwrap().subject.contains("invites you to acme"));
    // Not to something else than an address.
    for bad in ["eva", "eva@example.com\r\nBcc: x@example.com", "Eva <eva@example.com>"] {
        test.fails(&acme, "POST", "/invitations", invite(bad, "en"), "invalid").await;
    }
    // The address is not stored.
    let stored = test.ok(&acme, "GET", "/invitations", none.clone()).await;
    assert!(!stored.to_string().contains("example.com"), "{stored}");

    // The messages of an organization other than the operator's link only to the service.
    assert_eq!((&listed["restricted"], &listed["max_body"]), (&json!(true), &json!(1000)));
    let linking = json!({"subject": "Pozvánka", "body": "{link} nebo evil.com"});
    test.fails(&acme, "PUT", path, linking.clone(), "invalid").await;
    test.fails(&acme, "POST", &format!("{path}/preview"), linking.clone(), "invalid").await;
    test.ok(&operator, "PUT", path, linking).await;
    test.ok(&operator, "DELETE", path, none.clone()).await;
    // Also one that was saved before the rule.
    let mut tx = test.app.db.begin().await.unwrap();
    let old = NewTemplate {
        organization: "acme",
        kind: "invitation",
        language: "cs",
        subject: "Old",
        body: "{link} nebo evil.com",
        updated_by: "acme",
    };
    tx.save_template(&old).await.unwrap();
    tx.commit().await.unwrap();
    let shown = test.ok(&acme, "GET", "/mail-templates", none.clone()).await;
    let shown = shown["templates"].as_array().unwrap().iter();
    let ignored: Vec<_> = shown.filter(|t| t["ignored"] == true).map(|t| &t["language"]).collect();
    assert_eq!(ignored, [&json!("cs")]);
    test.ok(&acme, "POST", "/invitations", invite("eva@example.com", "cs")).await;
    let sent = test.mail.sent().pop().unwrap();
    assert!(sent.subject.contains("vás zve do organizace acme"), "{}", sent.subject);
    assert!(!sent.text.contains("evil.com") && !sent.html.contains("evil.com"));

    // Back to the text of the program.
    test.ok(&acme, "DELETE", path, none.clone()).await;
    test.fails(&acme, "DELETE", path, none.clone(), "not_found").await;
    test.ok(&acme, "POST", "/invitations", invite("eva@example.com", "cs")).await;
    assert!(test.mail.sent().pop().unwrap().subject.contains("vás zve do organizace acme"));

    // At most 20 messages a day for an organization, and none where nothing is set up.
    let before = test.mail.sent().len();
    for _ in before..=20 {
        let (status, _) =
            test.call(&acme, "POST", "/invitations", invite("eva@example.com", "en")).await;
        if !status.is_success() {
            break;
        }
    }
    test.fails(&acme, "POST", "/invitations", invite("eva@example.com", "en"), "conflict").await;
    assert!(test.mail.sent().len() <= 20);
}

#[tokio::test]
async fn a_new_organization_sends_no_mail_at_first() {
    let (mut test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let mut auth = (*test.app.auth).clone();
    auth.mail_wait = std::time::Duration::from_secs(24 * 3600);
    test.router = api::router(App { auth: Arc::new(auth), ..test.app.clone() });
    let by_mail = json!({"role": "viewer", "email": "eva@example.com"});
    test.fails(&acme, "POST", "/invitations", by_mail, "conflict").await;
    assert!(test.mail.sent().is_empty());
    // The organization of the operator has no such wait, and links work for everybody.
    test.ok(&acme, "POST", "/invitations", json!({"role": "viewer"})).await;
    let operator_mail = json!({"role": "viewer", "email": "eva@example.com"});
    test.ok(&operator, "POST", "/invitations", operator_mail).await;
    assert_eq!(test.mail.sent().len(), 1);
}

#[tokio::test]
async fn without_a_provider_no_message_is_sent() {
    let (mut test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let silent = App { mailer: Arc::new(biatec_control_plane::mail::Disabled), ..test.app.clone() };
    test.router = api::router(silent);
    let listed = test.ok(&acme, "GET", "/mail-templates", json!({})).await;
    assert_eq!(listed["enabled"], false);
    let by_mail = json!({"role": "viewer", "email": "eva@example.com"});
    test.fails(&acme, "POST", "/invitations", by_mail, "conflict").await;
    // The invitation by link works as before.
    test.ok(&acme, "POST", "/invitations", json!({"role": "viewer"})).await;
}

#[tokio::test]
async fn an_organization_sees_what_it_has_used() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let none = json!({});
    let usage = test.ok(&acme, "GET", "/usage", none.clone()).await;
    assert_eq!(usage["unlimited"], false);
    let limit = |name: &str| {
        let items = usage["limits"].as_array().unwrap();
        items.iter().find(|i| i["name"] == name).map(|i| (i["used"].as_i64(), i["max"].as_i64()))
    };
    assert_eq!(limit("projects"), Some((Some(1), Some(5))));
    assert_eq!(limit("members"), Some((Some(1), Some(25))));
    assert_eq!(usage["projects"][0]["flags"]["max"], 200);
    // Every change so far is an entry of today, and nothing was sent by mail.
    assert!(usage["changes"].as_array().is_some_and(|days| !days.is_empty()));
    assert_eq!(usage["mails"], json!([]));
    // Messages are counted on their own, and not as changes.
    let sum = |usage: &Value, series: &str| -> i64 {
        usage[series].as_array().unwrap().iter().map(|d| d["count"].as_i64().unwrap()).sum()
    };
    let changes_before = sum(&usage, "changes");
    test.fill_audit(3, "invitation.mail", Some("mail")).await;
    let again = test.ok(&acme, "GET", "/usage", none.clone()).await;
    assert_eq!((sum(&again, "mails"), sum(&again, "changes")), (3, changes_before));
    assert_eq!(usage["evaluations"], json!([]));
    // Only those who read the audit log, and the other organizations do not show up.
    let eva = test.user(&operator, "eva", "viewer", json!({})).await;
    test.fails(&eva, "GET", "/usage", none.clone(), "forbidden").await;
    assert_eq!(test.ok(&operator, "GET", "/usage", none).await["unlimited"], true);
    assert!(!usage.to_string().contains("shop"));
}

/// Deleting an archived flag and its environment at the same moment ends with both gone and
/// with a hub that can still publish (issue 54). The environment is not protected, as only
/// those can be deleted. The requests interleave at their awaits: this is best effort.
#[tokio::test]
async fn a_flag_and_its_environment_are_deleted_at_the_same_moment() {
    let (test, admin) = Test::new().await;
    let none = json!({});
    test.ok(&admin, "POST", "/projects", json!({"key": "shop", "name": "Shop"})).await;
    for round in 0..12 {
        let (environment, flag) = (format!("env{round}"), format!("flag{round}"));
        let body = json!({"key": environment, "name": environment});
        test.ok(&admin, "POST", "/environments", body).await;
        test.ok(
            &admin,
            "PATCH",
            &format!("/environments/{environment}"),
            json!({"protected": false}),
        )
        .await;
        let body = json!({"key": flag, "type": "boolean"});
        test.ok(&admin, "POST", "/projects/shop/flags", body).await;
        let path = format!("/projects/shop/flags/{flag}/environments/{environment}?version=0");
        test.ok(&admin, "PUT", &path, on()).await;
        test.ok(
            &admin,
            "PATCH",
            &format!("/projects/shop/flags/{flag}?version=1"),
            json!({"archived": true}),
        )
        .await;
        let flag_path = format!("/projects/shop/flags/{flag}");
        let environment_path = format!("/environments/{environment}");
        // A deadlock answers 503 and changes nothing: the caller asks again, as documented.
        let delete = |path: String| {
            let (test, admin, none) = (&test, &admin, none.clone());
            async move {
                let mut answer = test.call(admin, "DELETE", &path, none.clone()).await;
                for _ in 0..5 {
                    if answer.0 != StatusCode::SERVICE_UNAVAILABLE {
                        break;
                    }
                    answer = test.call(admin, "DELETE", &path, none.clone()).await;
                }
                answer
            }
        };
        let (flag_result, environment_result) =
            tokio::join!(delete(flag_path.clone()), delete(environment_path));
        assert_eq!(flag_result.0, StatusCode::NO_CONTENT, "round {round}: {}", flag_result.1);
        assert_eq!(
            environment_result.0,
            StatusCode::NO_CONTENT,
            "round {round}: {}",
            environment_result.1
        );
        test.fails(&admin, "GET", &flag_path, none.clone(), "not_found").await;
        let listed = test.ok(&admin, "GET", "/environments", none.clone()).await;
        assert!(listed.as_array().unwrap().iter().all(|e| e["key"] != json!(environment)));
        test.app.hub.refresh().await.unwrap();
    }
}

#[tokio::test]
async fn the_last_evaluation_is_only_that_of_environments_one_sees() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let part = json!({"project": "shop", "environment": "development"});
    let user = test.user(&admin, "part", "viewer", part).await;
    let usage = NewUsage {
        project: "shop".into(),
        flag: "checkout".into(),
        variant: "on".into(),
        count: 1,
    };
    let day = async |who: &User| {
        let flags = test.ok(who, "GET", "/projects/shop/flags", json!({})).await;
        flags[0]["last_evaluated"].clone()
    };
    for (environment, seen) in [("production", false), ("development", true)] {
        let mut report = test.app.db.report().await.unwrap();
        report.add_usage(environment, std::slice::from_ref(&usage)).await.unwrap();
        report.commit().await.unwrap();
        assert!(day(&admin).await.is_string());
        assert_eq!(day(&user).await.is_string(), seen, "{environment}");
    }
}

#[tokio::test]
async fn an_import_over_the_limit_of_the_day_stores_nothing() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    furnish(&test, &acme, "acme.web").await;
    let base = "/projects/acme.web/experiments/secret-experiment";
    test.ok(&acme, "POST", &format!("{base}/start"), json!({})).await;
    let events = json!({"events": [{"event": "buy", "targeting_key": "a",
        "at": "2020-01-01T00:00:00Z"}]});
    let import = format!("{base}/metrics");
    let stored = "select count(*) from metric_events";
    test.ok(&acme, "POST", &import, events.clone()).await;
    let before = test.direct.number(stored).await;
    assert!(before > 0);
    // Doubles the entries of today until they are over the limit.
    for _ in 0..11 {
        test.direct
            .run("insert into audit (organization, actor, action, target, quota)
                  select organization, actor, action, target, quota from audit where organization = 'acme'")
            .await
            .unwrap();
    }
    test.fails(&acme, "POST", &import, events, "conflict").await;
    assert_eq!(test.direct.number(stored).await, before);
}

#[tokio::test]
async fn only_those_who_manage_members_read_who_may_do_what() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let part = json!({"project": "shop"});
    let viewer = test.user(&admin, "view", "viewer", part.clone()).await;
    let manager = test.user(&admin, "lead", "admin", part).await;
    let token = json!({"name": "ci", "role": "editor", "project": "shop"});
    test.ok(&admin, "POST", "/tokens", token).await;
    let actions = async |who: &User, query: &str| {
        let log = test.ok(who, "GET", &format!("/audit{query}"), json!({})).await;
        let entries = log.as_array().unwrap().iter();
        entries.map(|e| e["action"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    let about = |actions: &[String], what: &str| actions.iter().any(|a| a.starts_with(what));
    for who in [&admin, &manager] {
        let seen = actions(who, "?project=shop").await;
        assert!(about(&seen, "role_binding.") && about(&seen, "token."), "{seen:?}");
    }
    let seen = actions(&viewer, "?project=shop").await;
    assert!(about(&seen, "flag.create"), "{seen:?}");
    assert!(!about(&seen, "role_binding.") && !about(&seen, "token."), "{seen:?}");
    // Also a page of one entry finds the newest that the viewer may see.
    assert_eq!(actions(&viewer, "?project=shop&limit=1").await, ["flag.create"]);
    // The history of a deleted project keeps them for those who manage everything.
    let archive = json!({"archived": true});
    test.ok(&admin, "PATCH", "/projects/shop/flags/checkout?version=1", archive).await;
    test.ok(&admin, "DELETE", "/projects/shop", json!({})).await;
    let seen = actions(&admin, "?project=shop").await;
    assert!(about(&seen, "role_binding.") && about(&seen, "token."), "{seen:?}");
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
    let source = json!({"url": "https://example.com/secret-flags.json", "token": "secret-token"});
    let path = format!("{base}/git-sources/development");
    test.ok(user, "PUT", &path, source).await;
    let webhook = json!({"name": "secret-webhook", "url": "https://example.com"});
    let webhook = id(test.ok(user, "POST", "/webhooks", webhook).await);
    test.ok(user, "POST", &format!("/webhooks/{webhook}/test"), json!({})).await;
    let binding = test.ok(user, "GET", "/role-bindings", json!({})).await;
    vec![
        ("sdk-keys", sdk_key),
        ("change-requests", request),
        ("tokens", token),
        ("invitations", invitation),
        ("webhooks", webhook),
        ("role-bindings", id(binding[0].clone())),
        ("users", binding[0]["user_id"].as_str().unwrap().to_owned()),
    ]
}

/// A valid body, so that a route is not refused only because of its body.
fn body_of(method: &str, path: &str) -> Value {
    let config = json!({"enabled": true, "fallthrough": {"variant": "on"}});
    match (method, path) {
        ("post", "/environments") => json!({"key": "x", "name": "x"}),
        ("put", "/mail-templates/{kind}/{language}") => json!({"subject": "x", "body": "{link}"}),
        ("put", "/custom-roles/{name}") => json!({"permissions": ["audit_read"]}),
        ("post", "/mail-templates/{kind}/{language}/preview") => {
            json!({"subject": "x", "body": "{link}"})
        }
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
        ("post", "/projects/{project}/schedules") => {
            json!({"title": "x", "at": "2999-01-01T00:00:00Z",
            "changes": [{"kind": "flag", "flag": "secret-flag", "update": {"owner": "x"}, "version": 1}]})
        }
        ("post", "/projects/{project}/rollouts") => json!({"title": "x", "flag": "secret-flag",
            "environment": "development", "to": "on", "steps": []}),
        ("post", "/projects/{project}/experiments") => json!({"key": "x", "name": "x",
            "environment": "development", "flag": "secret-flag", "control_variant": "off",
            "metrics": [{"event": "buy", "kind": "conversion"}]}),
        ("post", "/projects/{project}/experiments/{experiment}/metrics") => {
            json!({"events": [{"event": "buy", "targeting_key": "x", "at": "2020-01-01T00:00:00Z"}]})
        }
        ("post", "/users") => json!({"username": "x", "password": PASSWORD}),
        ("patch", "/users/{id}") => json!({"disabled": true}),
        ("post", "/role-bindings") => json!({"group_name": "x", "role": "admin"}),
        ("post", "/tokens") => json!({"name": "x", "role": "admin", "project": "acme.web"}),
        ("post", "/invitations") => json!({"role": "admin", "project": "acme.web"}),
        ("post", "/webhooks") => json!({"name": "x", "url": "https://example.com"}),
        ("patch", "/webhooks/{id}") => json!({"enabled": false}),
        ("patch", "/all-feedback/{id}") => json!({"status": "done"}),
        ("post", "/feedback") => json!({"message": "hello"}),
        ("put", "/warehouses/{kind}") => {
            json!({"url": "https://example.com", "database": "d", "username": "u", "password": "p"})
        }
        ("put", "/projects/{project}/git-sources/{environment}") => {
            json!({"url": "https://example.com/flags.json"})
        }
        ("post", "/invitations/accept") => json!({"invitation": "bfi_wrong"}),
        ("post", "/organizations") => json!({"key": "acme", "name": "x"}),
        ("patch", "/all-organizations/{organization}") => json!({"blocked": true}),
        ("post", "/all-invoices/{id}/credit") => json!({"reason": "r"}),
        ("post", "/auth/organization") | ("delete", "/organization") => {
            json!({"organization": "acme"})
        }
        _ => json!({}),
    }
}

/// A person who works in the organization of `boss`, and has there only a role of its own
/// with these permissions.
async fn only_custom_role(
    test: &Test,
    operator: &User,
    boss: &User,
    organization: &str,
    permissions: &[&str],
) -> User {
    let name = format!("{organization}-custom");
    test.ok(operator, "POST", "/users", json!({"username": name, "password": PASSWORD})).await;
    let user = test.login(&name).await;
    let invitation = test.ok(boss, "POST", "/invitations", json!({"role": "viewer"})).await;
    let accept = json!({"invitation": invitation["invitation"]});
    test.ok(&user, "POST", "/invitations/accept", accept).await;
    let role = json!({"permissions": permissions});
    test.ok(boss, "PUT", &format!("/custom-roles/{name}"), role).await;
    let bindings = test.ok(boss, "GET", "/role-bindings", json!({})).await;
    let viewer =
        bindings.as_array().unwrap().iter().find(|b| b["username"] == format!("{name} (local)"));
    let viewer = viewer.unwrap_or_else(|| panic!("{bindings}"));
    let binding = json!({"user_id": viewer["user_id"], "custom_role": name});
    test.ok(boss, "POST", "/role-bindings", binding).await;
    let path = format!("/role-bindings/{}", viewer["id"].as_str().unwrap());
    test.ok(boss, "DELETE", &path, json!({})).await;
    test.ok(&user, "POST", "/auth/organization", json!({"organization": organization})).await;
    user
}

const EVERY_PERMISSION: [&str; 8] = [
    "flags_write",
    "changes_approve",
    "project_manage",
    "members_manage",
    "tokens_manage",
    "webhooks_manage",
    "audit_read",
    "organization_manage",
];

/// Who, in an organization of their own, tries to reach another one: its administrator, and
/// those limited to a project, to an environment and to a role of the organization.
async fn attackers(test: &Test, operator: &User, evil: &User) -> Vec<(&'static str, User)> {
    let admin = User(test.token(evil, "admin", json!({})).await);
    let project = User(test.token(evil, "admin", json!({"project": "evil.web"})).await);
    let scope = json!({"project": "evil.web", "environment": "development"});
    let environment = User(test.token(evil, "admin", scope).await);
    let custom = only_custom_role(test, operator, evil, "evil", &EVERY_PERMISSION).await;
    let custom_token = User(test.token(&custom, "admin", json!({})).await);
    vec![
        ("administrator", evil.clone()),
        ("token of an administrator", admin),
        ("token of a project", project),
        ("token of an environment", environment),
        ("member with a custom role", custom),
        ("token of a member with a custom role", custom_token),
    ]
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
    let attackers = attackers(&test, &operator, &evil).await;
    let kept = json!({"permissions": ["audit_read"]});
    test.ok(&acme, "PUT", "/custom-roles/secret-role", kept).await;
    let before = test.everything("acme").await;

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
                ("{name}", "secret-role"),
                ("{id}", "00000000-0000-0000-0000-000000000000"),
            ] {
                path = path.replace(name, value);
            }
            let query = match route.path {
                "/audit" => "?project=acme.web",
                _ => "?version=1",
            };
            for (who, user) in &attackers {
                let body = body_of(route.method, route.path);
                let request = format!("{who}: {} {path}", route.method);
                let method = route.method.to_uppercase();
                let (status, answer) =
                    test.call(user, &method, &format!("{path}{query}"), body).await;
                assert_ne!(status, StatusCode::INTERNAL_SERVER_ERROR, "{request}: {answer}");
                // Defining or deleting a role of one's own is allowed, and leaves the other organization as it is.
                let own = route.path == "/custom-roles/{name}" && route.method != "get";
                if route.path.contains('{') && !own {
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
            }
            // Once for all of them: reading everything takes long with some engines.
            let request = format!("{} {path}", route.method);
            assert_eq!(before, test.everything("acme").await, "{request} changed data");
        }
    }
    assert_eq!(test.direct.number("select count(*) from environments").await, 3);
    // The role of the other organization is still there, with its permissions.
    let roles = test.ok(&acme, "GET", "/custom-roles", json!({})).await;
    assert_eq!(roles[0]["name"], "secret-role", "{roles}");
    assert_eq!(roles[0]["permissions"], json!(["audit_read"]));
}

/// SCIM has a router of its own, so its routes are listed here as `api/scim/mod.rs` has
/// them. It manages the accounts of the installation: no other organization reaches it, and
/// neither do those of its operator who are limited to a part.
#[tokio::test]
async fn scim_is_closed_to_other_organizations() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let evil = stranger(&test, &operator, "evil").await;
    test.shop(&operator).await;
    let provider = test.provider(&operator).await;
    let user = json!({"userName": "secret-person", "externalId": "s1"});
    let (status, user) = test.scim(&provider, "POST", "/Users", user).await;
    assert_eq!(status, 201, "{user}");
    let user = user["id"].as_str().unwrap().to_owned();
    let group = json!({"displayName": "secret-group", "members": [{"value": user}]});
    let (status, group) = test.scim(&provider, "POST", "/Groups", group).await;
    assert_eq!(status, 201, "{group}");
    let group = group["id"].as_str().unwrap().to_owned();
    let user_path = format!("/Users/{user}");
    let group_path = format!("/Groups/{group}");
    let kept_user = test.scim(&provider, "GET", &user_path, Value::Null).await;
    let kept_group = test.scim(&provider, "GET", &group_path, Value::Null).await;
    assert_eq!((kept_user.0, kept_group.0), (200, 200));

    let mut outsiders = attackers(&test, &operator, &evil).await;
    // The administrator of the other organization, and parts of the operator's.
    outsiders.push(("token of acme", User(test.token(&acme, "admin", json!({})).await)));
    let part = test.token(&operator, "admin", json!({"project": "shop"})).await;
    outsiders.push(("token of a project of the operator", User(part)));
    let part = json!({"project": "shop", "environment": "development"});
    let part = test.token(&operator, "admin", part).await;
    outsiders.push(("token of an environment of the operator", User(part)));
    let custom =
        only_custom_role(&test, &operator, &operator, "default", &EVERY_PERMISSION[..7]).await;
    outsiders.push(("custom role of the operator", custom));

    let change = patch_op(json!([{"op": "replace", "value": {"active": false}}]));
    let renamed = json!({"userName": "taken", "displayName": "taken"});
    let routes: [(&str, String, &Value); 17] = [
        ("GET", "/ServiceProviderConfig".into(), &Value::Null),
        ("GET", "/ResourceTypes".into(), &Value::Null),
        ("GET", "/ResourceTypes/User".into(), &Value::Null),
        ("GET", "/Schemas".into(), &Value::Null),
        ("GET", "/Schemas/urn:ietf:params:scim:schemas:core:2.0:User".into(), &Value::Null),
        ("GET", "/Users".into(), &Value::Null),
        ("POST", "/Users".into(), &renamed),
        ("GET", user_path.clone(), &Value::Null),
        ("PUT", user_path.clone(), &renamed),
        ("PATCH", user_path.clone(), &change),
        ("DELETE", user_path.clone(), &Value::Null),
        ("GET", "/Groups".into(), &Value::Null),
        ("POST", "/Groups".into(), &renamed),
        ("GET", group_path.clone(), &Value::Null),
        ("PUT", group_path.clone(), &renamed),
        ("PATCH", group_path.clone(), &change),
        ("DELETE", group_path.clone(), &Value::Null),
    ];
    let accounts = test.direct.number("select count(*) from users").await;
    let entries = test.direct.number("select count(*) from audit").await;
    for (who, outsider) in &outsiders {
        for (method, path, body) in &routes {
            let request = format!("{who}: {method} {path}");
            let path = format!("/scim/v2{path}");
            let (status, answer) = test.call(outsider, method, &path, (*body).clone()).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{request}: {answer}");
            assert!(!answer.to_string().contains("secret"), "{request}: {answer}");
        }
        // These are not supported, for anybody.
        for path in ["/Users/.search", "/Groups/.search", "/.search", "/Bulk", "/Me"] {
            let path = format!("/scim/v2{path}");
            let (status, answer) = test.call(outsider, "POST", &path, json!({})).await;
            assert!(!status.is_success(), "{who}: {path}: {answer}");
            assert!(!answer.to_string().contains("secret"), "{who}: {path}: {answer}");
        }
    }
    assert_eq!(test.direct.number("select count(*) from users").await, accounts);
    assert_eq!(test.direct.number("select count(*) from audit").await, entries);
    assert_eq!(test.scim(&provider, "GET", &user_path, Value::Null).await, kept_user);
    assert_eq!(test.scim(&provider, "GET", &group_path, Value::Null).await, kept_group);
}

/// The arguments of each tool that name what `furnish` made in the project. A new tool
/// fails here until it is added.
fn arguments_of(tool: &str, project: &str) -> Value {
    let flag = "secret-flag";
    let environment = "development";
    // Scheduled changes are at most a year ahead.
    let ahead = billing::today(&SystemClock).saturating_add(time::Duration::days(30));
    let at = format!("{}T00:00:00Z", billing::day(ahead));
    let update = json!({"kind": "flag", "flag": flag, "update": {"owner": "x"}, "version": 1});
    match tool {
        "who_am_i" | "list_environments" | "list_projects" => json!({}),
        "get_audit_log" => json!({"project": project}),
        "create_project" => json!({"project": {"key": "web", "name": "x"}}),
        "list_flags"
        | "list_segments"
        | "list_change_requests"
        | "list_scheduled_changes"
        | "list_experiments" => json!({"project": project}),
        "get_flag" | "get_flag_usage" => json!({"project": project, "flag": flag}),
        "create_flag" => {
            json!({"project": project, "definition": {"key": "planted", "type": "boolean"}})
        }
        "update_flag" => {
            json!({"project": project, "flag": flag, "version": 1, "changes": {"owner": "x"}})
        }
        "configure_flag" => json!({"project": project, "flag": flag, "environment": environment,
            "version": 1, "config": on()}),
        "turn_off_flag" => {
            json!({"project": project, "flag": flag, "environment": environment})
        }
        "evaluate_flag" => json!({"project": project,
            "trial": {"flag": flag, "environment": environment, "context": {}}}),
        "save_segment" => json!({"project": project, "segment": "secret-segment", "version": 1,
            "definition": {"key": "secret-segment", "name": "taken", "rule": {"match": "all",
                "conditions": [{"attribute": "a", "operator": "one_of", "values": ["c"]}]}}}),
        "propose_change" => {
            json!({"project": project, "proposal": {"title": "x", "changes": [update]}})
        }
        "schedule_change" => json!({"project": project, "schedule":
            {"title": "x", "at": at, "changes": [update]}}),
        "plan_rollout" => json!({"project": project, "rollout": {"title": "x", "flag": flag,
            "environment": environment, "to": "on",
            "steps": [{"percent": 10, "at": at}]}}),
        "create_experiment" => json!({"project": project, "experiment": {"key": "planted",
            "name": "x", "environment": environment, "flag": flag, "control_variant": "off",
            "metrics": [{"event": "buy", "kind": "conversion"}]}}),
        "start_experiment" | "stop_experiment" | "get_experiment_results" => {
            json!({"project": project, "experiment": "secret-experiment"})
        }
        _ => panic!("add the arguments of the tool {tool}"),
    }
}

/// Every tool that the server lists, called by the attackers for what another organization
/// has. Only tokens open this door, so there are no sessions here.
#[tokio::test]
async fn no_tool_of_assistants_reaches_another_organization() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let ids = furnish(&test, &acme, "acme.web").await;
    let evil = stranger(&test, &operator, "evil").await;
    furnish(&test, &evil, "evil.web").await;
    let tokens: Vec<_> = attackers(&test, &operator, &evil)
        .await
        .into_iter()
        .filter(|(_, user)| user.0.starts_with("bft_"))
        .collect();
    let owner = test.token(&acme, "admin", json!({})).await;
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let bearer = format!("Bearer {owner}");
    let (_, listed) = test.mcp(&[("authorization", &bearer)], list).await;
    let tools: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert!(tools.len() > 20, "{listed}");
    let before = test.everything("acme").await;
    for tool in &tools {
        // What names no project is about the own organization.
        let names_one =
            arguments_of(tool, "acme.web").get("project").is_some() && *tool != "create_project";
        for (who, token) in &tokens {
            let request = format!("{who}: {tool}");
            let arguments = arguments_of(tool, "acme.web");
            let (failed, answer) = test.tool(&token.0, tool, arguments).await;
            // The log of the own organization has nothing of a project of another one.
            if *tool == "get_audit_log" && !failed {
                assert_eq!(answer, json!([]), "{request}");
            } else if names_one {
                // Refused for the organization, not for a mistake in the arguments.
                let code = answer["error"]["code"].as_str().unwrap_or_default();
                assert!(
                    failed && ["not_found", "forbidden"].contains(&code),
                    "{request}: {answer}"
                );
            } else {
                assert!(!answer.to_string().contains("acme"), "{request}: {answer}");
            }
            for (_, id) in &ids {
                assert!(!answer.to_string().contains(id), "{request}: {answer}");
            }
            assert_eq!(before, test.everything("acme").await, "{request} changed data");
        }
    }
    // The same calls by the organization itself: the arguments are understood.
    for tool in &tools {
        let (_, answer) = test.tool(&owner, tool, arguments_of(tool, "acme.web")).await;
        let code = answer["error"]["code"].as_str().unwrap_or_default();
        // What it names exists, so "not found" above meant the other organization.
        assert!(!["invalid", "not_found", "forbidden"].contains(&code), "{tool}: {answer}");
        assert!(!answer.to_string().contains("argument"), "{tool}: {answer}");
    }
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
    let places = test.direct.number("select count(*) from organizations").await;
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
    let bobs = test.everything("bob").await;
    test.ok(&acme, "DELETE", "/organization", json!({"organization": "acme"})).await;
    assert_eq!(test.everything("acme").await, test.everything("never").await);
    assert_eq!(bobs, test.everything("bob").await);
    let own = json!({"organization": "default"});
    test.fails(&operator, "DELETE", "/organization", own, "conflict").await;
    // Outside of that, the history still cannot be changed.
    assert!(test.direct.run("delete from audit").await.is_err());
}

fn closed() -> AuthConfig {
    AuthConfig {
        cookie_secure: true,
        sign_up: false,
        max_organizations: 200,
        links: Default::default(),
        public_url: None,
        mail_wait: std::time::Duration::ZERO,
        scim: None,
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
async fn deleting_an_organization_does_not_give_back_its_creation() {
    let (mut test, admin) = Test::new().await;
    test.app.auth = Arc::new(AuthConfig { sign_up: true, ..closed() });
    test.router = api::router(test.app.clone());
    test.ok(&admin, "POST", "/users", json!({"username": "eve", "password": PASSWORD})).await;
    let eve = test.login("eve").await;
    let body = |n: usize| json!({"key": format!("eve{n}"), "name": "Eve"});
    for n in 0..5 {
        test.ok(&eve, "POST", "/organizations", body(n)).await;
        let own = json!({"organization": format!("eve{n}")});
        test.ok(&eve, "DELETE", "/organization", own).await;
    }
    test.fails(&eve, "POST", "/organizations", body(5), "conflict").await;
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
async fn an_invitation_is_revoked_only_with_what_it_gives() {
    let (test, admin) = Test::new().await;
    let only = json!({"permissions": ["members_manage"]});
    test.ok(&admin, "PUT", "/custom-roles/greeter", only).await;
    let created = json!({"username": "gina", "password": PASSWORD});
    let created = test.ok(&admin, "POST", "/users", created).await;
    let binding = json!({"user_id": created["id"], "custom_role": "greeter"});
    test.ok(&admin, "POST", "/role-bindings", binding).await;
    let greeter = test.login("gina").await;
    let invitation = test.ok(&admin, "POST", "/invitations", json!({"role": "admin"})).await;
    let path = format!("/invitations/{}", invitation["id"].as_str().unwrap());
    test.fails(&greeter, "DELETE", &path, json!({}), "forbidden").await;
    test.ok(&admin, "DELETE", &path, json!({})).await;
    // One within its reach it can revoke.
    let invitation = test.ok(&admin, "POST", "/invitations", json!({"role": "viewer"})).await;
    let path = format!("/invitations/{}", invitation["id"].as_str().unwrap());
    test.ok(&greeter, "DELETE", &path, json!({})).await;
}

#[tokio::test]
async fn actions_on_items_of_another_environment_do_not_find_them() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let part = json!({"project": "shop", "environment": "staging"});
    let user = test.user(&admin, "part", "admin", part).await;

    let key = json!({"environment": "production", "kind": "client", "name": "x"});
    let key = test.ok(&admin, "POST", "/projects/shop/sdk-keys", key).await;
    let key = format!("/projects/shop/sdk-keys/{}", key["id"].as_str().unwrap());
    test.fails(&user, "DELETE", &key, json!({}), "not_found").await;

    let changes = json!([{"kind": "flag_config", "flag": "checkout", "environment": "production",
        "version": 0, "config": on()}]);
    let proposal = json!({"title": "on", "changes": changes});
    let requests = "/projects/shop/change-requests";
    let request = test.ok(&admin, "POST", requests, proposal.clone()).await;
    let request = format!("{requests}/{}", request["id"].as_str().unwrap());
    for decision in ["approve", "reject"] {
        let path = format!("{request}/{decision}");
        test.fails(&user, "POST", &path, json!({}), "conflict").await;
        let (_, answer) = test.call(&user, "POST", &path, json!({})).await;
        assert!(!answer.to_string().contains("production"), "{answer}");
    }

    let schedules = "/projects/shop/schedules";
    let mut later = proposal.clone();
    later["at"] = json!(test.in_hours(1));
    later["changes"][0]["environment"] = json!("development");
    let schedule = test.ok(&admin, "POST", schedules, later).await;
    let schedule = format!("{schedules}/{}", schedule["id"].as_str().unwrap());
    test.fails(&user, "DELETE", &schedule, json!({}), "conflict").await;
    let (_, answer) = test.call(&user, "DELETE", &schedule, json!({})).await;
    assert!(!answer.to_string().contains("development"), "{answer}");

    // Its author can withdraw it, also after losing the role in that environment.
    let id =
        test.ok(&user, "GET", "/auth/me", json!({})).await["id"].as_str().unwrap()[5..].to_owned();
    let binding = json!({"user_id": id, "role": "editor", "project": "shop",
        "environment": "production"});
    let binding = test.ok(&admin, "POST", "/role-bindings", binding).await;
    let mut own = proposal;
    own["changes"][0]["environment"] = json!("production");
    let own = test.ok(&user, "POST", requests, own).await;
    let binding = format!("/role-bindings/{}", binding["id"].as_str().unwrap());
    test.ok(&admin, "DELETE", &binding, json!({})).await;
    let own = format!("{requests}/{}/reject", own["id"].as_str().unwrap());
    test.ok(&user, "POST", &own, json!({})).await;

    test.ok(&admin, "POST", &format!("{request}/reject"), json!({})).await;
    test.ok(&admin, "DELETE", &schedule, json!({})).await;
    test.ok(&admin, "DELETE", &key, json!({})).await;
}

#[tokio::test]
async fn a_role_is_not_replaced_by_what_somebody_did_not_see() {
    let (test, admin) = Test::new().await;
    let path = "/custom-roles/auditor";
    let audit = json!({"permissions": ["audit_read"]});
    let change = |replaces: &Value| json!({"permissions": ["flags_write"], "replaces": replaces});
    let seen = json!({"description": "", "permissions": ["audit_read"]});
    test.fails(&admin, "PUT", path, change(&seen), "conflict").await;
    let create = json!({"permissions": ["audit_read"], "new": true});
    test.ok(&admin, "PUT", path, create.clone()).await;
    test.fails(&admin, "PUT", path, create, "conflict").await;
    test.ok(&admin, "PUT", path, change(&seen)).await;
    test.fails(&admin, "PUT", path, change(&seen), "conflict").await;
    // Without either, as before.
    test.ok(&admin, "PUT", path, audit).await;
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
    let nothing = test.everything("never").await;
    assert_eq!(test.everything("acme").await, nothing);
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

    // Random, because the database compresses it.
    let text = || (0..32_000).map(|_| uuid::Uuid::new_v4().simple().to_string()).collect();
    let mut tx = test.app.db.begin().await.unwrap();
    for _ in 0..11 {
        let after = Some(Value::String(text()));
        let entry =
            AuditEntry { actor: "x", action: "x", target: "x", after, ..Default::default() };
        tx.append("acme", entry, Some("change")).await.unwrap();
    }
    tx.commit().await.unwrap();
    let page = test.ok(&acme, "GET", "/audit", json!({})).await;
    let page = page.as_array().unwrap();
    assert!((1..11).contains(&page.len()), "{}", page.len());
    let next = format!("/audit?before={}", page.last().unwrap()["id"]);
    assert!(!test.ok(&acme, "GET", &next, json!({})).await.as_array().unwrap().is_empty());
    let flag = json!({"key": "more", "type": "boolean"});
    test.fails(&acme, "POST", &format!("{base}/flags"), flag, "conflict").await;
}

/// Engines differ in what they can store, but not in the answer.
#[tokio::test]
async fn a_value_that_cannot_be_stored_is_a_mistake_of_the_caller() {
    let (test, operator) = Test::new().await;
    let stores_nul = database::engine() == database::Engine::MySql;
    let group = if stores_nul { "x".repeat(701) } else { "a\0b".into() };
    let binding = json!({"group_name": group, "role": "viewer"});
    test.fails(&operator, "POST", "/role-bindings", binding, "invalid").await;
    let value =
        if stores_nul { (0..101).fold(json!(1), |value, _| json!([value])) } else { json!("a\0b") };
    let acme = stranger(&test, &operator, "acme").await;
    let flag = json!({"key": "f", "type": "object", "variants": {"on": {"x": value}}});
    test.fails(&acme, "POST", "/projects/acme.web/flags", flag, "invalid").await;
}

/// The rights are read before the body, and it can take its time. After a while they are read
/// again, and in any case in the transaction.
#[tokio::test]
async fn a_removed_administrator_cannot_finish_a_request() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let bob = stranger(&test, &operator, "bob").await;
    for pause in [Duration::ZERO, Duration::from_millis(300)] {
        let invitation = test.ok(&acme, "POST", "/invitations", json!({"role": "admin"})).await;
        let accept = json!({"invitation": invitation["invitation"]});
        test.ok(&bob, "POST", "/invitations/accept", accept).await;
        // The rights of all of them were read when they wait for their body.
        let started = Arc::new(tokio::sync::Barrier::new(6));
        let removed = Arc::new(tokio::sync::Barrier::new(6));
        let request = |method: &str, path: &str, body: Value, removes: bool| {
            let (started, removed) = (started.clone(), removed.clone());
            let direct = test.direct.clone();
            let body = futures::stream::once(async move {
                started.wait().await;
                if removes {
                    let remove = "delete from organization_roles where organization = 'acme'
                        and user_id = (select id from users where username = 'bob')";
                    direct.run(remove).await.unwrap();
                    tokio::time::sleep(pause).await;
                }
                removed.wait().await;
                Ok::<_, std::io::Error>(body.to_string())
            });
            Request::builder()
                .method(method)
                .uri(format!("/api/v1{path}"))
                .header("x-biatec-client", "test")
                .header("x-biatec-organization", "acme")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &bob.0)
                .body(Body::from_stream(body))
                .unwrap()
        };
        let token = json!({"name": "back", "role": "admin"});
        let key = json!({"environment": "production", "kind": "server", "name": "x"});
        let own = json!({"organization": "acme"});
        let requests = [
            request("POST", "/tokens", token, true),
            request("POST", "/projects/acme.web/sdk-keys", key, false),
            request("DELETE", "/organization", own, false),
            request("POST", "/projects", json!({"key": "late", "name": "x"}), false),
            request("PATCH", "/projects/acme.web", json!({"name": "taken"}), false),
            request(
                "POST",
                "/projects/acme.web/flags",
                json!({"key": "late", "type": "boolean"}),
                false,
            ),
        ];
        let answers = futures_join(requests.into_iter().map(|request| test.send(request))).await;
        for (status, body, _) in &answers {
            // A slow computer can also make the first round take a while.
            let refused = *status == StatusCode::CONFLICT
                || pause.is_zero() && *status == StatusCode::FORBIDDEN;
            assert!(refused, "{status} {body}");
        }
    }
    let keys = test.ok(&acme, "GET", "/projects/acme.web/sdk-keys", json!({})).await;
    assert_eq!(keys, json!([]));
    let projects = test.ok(&acme, "GET", "/projects", json!({})).await;
    assert_eq!((projects.as_array().unwrap().len(), &projects[0]["name"]), (1, &json!("Web")));
    assert_eq!(test.ok(&acme, "GET", "/tokens", json!({})).await, json!([]));
    assert_eq!(test.ok(&acme, "GET", "/projects/acme.web/flags", json!({})).await, json!([]));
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
    let lock = test.direct.block_events().await;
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
    lock.free().await;
    while let Some(answer) = slow.join_next().await {
        assert_eq!(answer.unwrap().unwrap().status(), StatusCode::OK);
    }

    // Whoever is removed while waiting gets nothing.
    let lock = test.direct.block_events().await;
    let request = Request::get(format!("/api/v1{base}/experiments/secret-experiment/results"))
        .header(header::COOKIE, &acme.0)
        .body(Body::empty())
        .unwrap();
    let late = tokio::spawn(test.router.clone().oneshot(request));
    tokio::time::sleep(Duration::from_millis(500)).await;
    test.direct.run("delete from organization_roles where organization = 'acme'").await.unwrap();
    lock.free().await;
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
    let mut holder = test.app.db.begin().await.unwrap();
    assert!(holder.claim_project("bob.web").await.unwrap());
    let create = test.ok(&operator, "POST", "/environments", json!({"key": "qa", "name": "QA"}));
    tokio::time::timeout(Duration::from_secs(5), create).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let is_published = async |project| test.last_snapshot(project, "qa").await.is_some();
    assert!(is_published("acme.web").await);
    let acme = test.login("acme").await;
    let path = "/projects/acme.web/flags/secret-flag/environments/development/kill";
    let kill = test.ok(&acme, "POST", path, json!({}));
    tokio::time::timeout(Duration::from_secs(5), kill).await.unwrap();
    // The project disappears while the publishing waits for it.
    holder.delete_project("bob.web").await.unwrap();
    holder.commit().await.unwrap();
    // The one after it.
    let mut left = 100;
    while !is_published("zed.web").await {
        left -= 1;
        assert!(left > 0, "goes on after a deleted project");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(!is_published("bob.web").await);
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

/// Knows one person, who calls themselves like the administrator.
struct Stranger;

#[async_trait]
impl Provider for Stranger {
    async fn start(&self, flow: &Flow) -> Result<String, Error> {
        Ok(format!("https://provider.example/?state={}", flow.state()))
    }

    async fn finish(&self, _: &Flow, code: &str) -> Result<Identity, Error> {
        let identity = Identity {
            former_ids: vec![],
            provider: "github",
            external_id: "7".into(),
            username: "admin".into(),
            display_name: "admin".into(),
            groups: vec![],
        };
        (code == "good").then_some(identity).ok_or(Error::InvalidCredentials)
    }
}

/// GitHub signs people in, and never by the name that they can choose.
#[tokio::test]
async fn sign_in_with_github() {
    let (mut test, _) = Test::new().await;
    let start = "/api/v1/auth/github/start";
    let request = Request::get(start).body(Body::empty()).unwrap();
    assert_eq!(test.send(request).await.0, StatusCode::NOT_FOUND);

    test.app.providers.github = Some(Arc::new(Stranger));
    test.router = api::router(test.app.clone());
    let request = Request::get("/api/v1/auth/methods").body(Body::empty()).unwrap();
    let methods = test.send(request).await.1;
    assert_eq!((&methods["github"], &methods["oidc"]), (&json!(true), &json!(false)));
    for (code, accepted) in [("good", true), ("bad", false)] {
        let start = Request::get(start).body(Body::empty()).unwrap();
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
            let sign_ins = "select actor from audit where action = 'auth.login'";
            assert_eq!(test.direct.texts(sign_ins).await, ["admin (local)"]);
            // Once only.
            assert!(test.send(finish()).await.2.is_none());
            // Only sign-ins that worked store something, not everybody who starts one.
            assert_eq!(test.direct.number("select count(*) from oidc_flows").await, 1);
        }
    }
}

impl Test {
    /// A message of the Model Context Protocol, as clients sent it before July 2026.
    async fn mcp(&self, headers: &[(&str, &str)], message: Value) -> (StatusCode, Value) {
        let mut request = Request::post("/api/v1/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(header::HOST, "feature.example");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(message.to_string())).unwrap();
        let (status, body, _) = self.send(request).await;
        (status, body)
    }

    /// Whether the tool failed, and its answer.
    async fn tool(&self, token: &str, name: &str, arguments: Value) -> (bool, Value) {
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}});
        let bearer = format!("Bearer {token}");
        let (status, body) = self.mcp(&[("authorization", &bearer)], message).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        let result = &body["result"];
        let text = result["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{body}"));
        let answer = serde_json::from_str(text).unwrap_or_else(|_| text.into());
        (result["isError"].as_bool().unwrap_or(false), answer)
    }

    async fn token(&self, user: &User, role: &str, scope: Value) -> String {
        let mut token = json!({"name": "assistant", "role": role});
        token.as_object_mut().unwrap().extend(scope.as_object().unwrap().clone());
        let created = self.ok(user, "POST", "/tokens", token).await;
        created["token"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn an_assistant_works_with_the_rights_of_its_token() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let editor = test.token(&admin, "editor", json!({"project": "shop"})).await;
    let flag = json!({"project": "shop", "flag": "checkout"});
    let (failed, read) = test.tool(&editor, "get_flag", flag.clone()).await;
    assert!(!failed && read["environments"]["development"]["version"] == 0, "{read}");
    let on = json!({"enabled": true, "fallthrough": {"variant": "on"}});
    let configure = |environment: &str, version: i64| {
        json!({"project": "shop", "flag": "checkout", "environment": environment,
            "version": version, "config": on})
    };
    let done = (false, json!("Done"));
    assert_eq!(test.tool(&editor, "configure_flag", configure("development", 0)).await, done);
    let trial = json!({"environment": "development", "flag": "checkout"});
    let (_, tried) =
        test.tool(&editor, "evaluate_flag", json!({"project": "shop", "trial": trial})).await;
    assert_eq!(tried["variant"], "on");

    let refused = async |token: &str, tool: &str, arguments: Value, code: &str| {
        let (failed, answer) = test.tool(token, tool, arguments).await;
        assert!(failed && answer["error"]["code"] == code, "{tool}: {answer}");
    };
    refused(&editor, "configure_flag", configure("development", 0), "conflict").await;
    refused(&editor, "configure_flag", configure("production", 0), "approval_required").await;
    let change = json!({"kind": "flag_config", "flag": "checkout", "environment": "production",
        "config": on, "version": 0.0});
    let proposal = json!({"title": "Turn it on", "changes": [change]});
    let (failed, proposed) = test
        .tool(&editor, "propose_change", json!({"project": "shop", "proposal": proposal}))
        .await;
    assert!(!failed, "{proposed}");
    let emergency = json!({"project": "shop", "flag": "checkout", "environment": "production"});
    refused(&editor, "turn_off_flag", emergency.clone(), "forbidden").await;
    let approver = test.token(&admin, "approver", json!({})).await;
    assert_eq!(test.tool(&approver, "turn_off_flag", emergency).await, done);

    let viewer = test.token(&admin, "viewer", json!({})).await;
    assert!(!test.tool(&viewer, "get_flag", flag.clone()).await.0);
    refused(&viewer, "configure_flag", configure("development", 1), "forbidden").await;
    // Those of others are as good as not there.
    let bob = stranger(&test, &admin, "bob").await;
    let foreign = test.token(&bob, "admin", json!({})).await;
    refused(&foreign, "get_flag", flag, "not_found").await;
    let (_, projects) = test.tool(&foreign, "list_projects", json!({})).await;
    assert_eq!(projects.as_array().unwrap().len(), 1);
    let (failed, answer) = test.tool(&viewer, "get_flag", json!({"project": "shop"})).await;
    assert_eq!((failed, answer), (true, json!("the argument 'flag' must be a text")));

    let audit = test.ok(&admin, "GET", "/audit?target=checkout&environment=development", json!({}));
    assert_eq!(audit.await[0]["actor"], "assistant (token)");

    let mut mistake = configure("development", 1);
    mistake["config"]["fallthrough"] = json!({"split": [{"variant": "on", "weight": 0.5}]});
    refused(&editor, "configure_flag", mistake, "invalid").await;
    // What one tool returns fits the arguments of the next one.
    let split = json!({"split": [
        {"variant": "on", "weight": 50_000.0}, {"variant": "off", "weight": 50_000.0}]});
    let mut configure = configure("development", 1);
    configure["config"]["fallthrough"] = split;
    assert_eq!(test.tool(&editor, "configure_flag", configure).await, done);
    let experiment = json!({"key": "cta", "name": "Button", "environment": "development",
        "flag": "checkout", "control_variant": "off",
        "metrics": [{"event": "purchase", "kind": "conversion"}]});
    let experiment = json!({"project": "shop", "experiment": experiment});
    assert!(!test.tool(&editor, "create_experiment", experiment).await.0);
    let (_, listed) = test.tool(&editor, "list_experiments", json!({"project": "shop"})).await;
    let planned = json!({"project": "shop", "experiment": listed[0]["key"]});
    for tool in ["start_experiment", "get_experiment_results", "stop_experiment"] {
        let (failed, answer) = test.tool(&editor, tool, planned.clone()).await;
        assert!(!failed, "{tool}: {answer}");
    }
}

#[tokio::test]
async fn assistants_of_every_age_are_answered_without_a_session() {
    let (test, admin) = Test::new().await;
    let token = format!("Bearer {}", test.token(&admin, "viewer", json!({})).await);
    let authorized = ("authorization", token.as_str());
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});

    // Before July 2026, a client introduces itself.
    let hello = json!({"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": "2025-06-18", "capabilities": {},
        "clientInfo": {"name": "test", "version": "1"}}});
    let (_, answer) = test.mcp(&[authorized], hello).await;
    assert_eq!(answer["result"]["protocolVersion"], "2025-06-18", "{answer}");
    assert!(answer["result"]["capabilities"]["tools"].is_object());
    let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert_eq!(test.mcp(&[authorized], ready).await.0, StatusCode::ACCEPTED);
    let (_, answer) =
        test.mcp(&[authorized, ("mcp-protocol-version", "2025-06-18")], list.clone()).await;
    let tools = answer["result"]["tools"].as_array().unwrap().len();
    assert!(tools > 20);

    // After that, every message stands for itself.
    let version = "2026-07-28";
    let mut modern = list.clone();
    modern["params"] = json!({"_meta": {
        "io.modelcontextprotocol/protocolVersion": version,
        "io.modelcontextprotocol/clientInfo": {"name": "test", "version": "1"},
        "io.modelcontextprotocol/clientCapabilities": {}}});
    let headers = [authorized, ("mcp-protocol-version", version), ("mcp-method", "tools/list")];
    let (_, answer) = test.mcp(&headers, modern.clone()).await;
    assert_eq!(answer["result"]["tools"].as_array().map(Vec::len), Some(tools), "{answer}");
    modern["method"] = "server/discover".into();
    let headers =
        [authorized, ("mcp-protocol-version", version), ("mcp-method", "server/discover")];
    let (_, answer) = test.mcp(&headers, modern).await;
    let versions = answer["result"]["supportedVersions"].as_array();
    assert!(versions.is_some_and(|v| v.contains(&json!(version))), "{answer}");

    let unknown = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "approve_change", "arguments": {}}});
    let (_, answer) = test.mcp(&[authorized], unknown).await;
    assert_eq!(answer["error"]["code"], -32602, "{answer}");
}

#[tokio::test]
async fn only_tokens_open_the_door_for_assistants() {
    let (test, admin) = Test::new().await;
    let list = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"});
    let token = format!("Bearer {}", test.token(&admin, "viewer", json!({})).await);
    let cookie = [("cookie", admin.0.as_str()), ("x-biatec-client", "test")];
    for headers in [&[][..], &[("authorization", "Bearer bft_wrong")], &cookie] {
        let (status, body) = test.mcp(headers, list.clone()).await;
        assert_eq!(
            (status, &body["error"]["code"]),
            (StatusCode::UNAUTHORIZED, &json!("unauthorized"))
        );
    }
    let website = [("authorization", token.as_str()), ("origin", "https://evil.example")];
    assert_eq!(test.mcp(&website, list.clone()).await.0, StatusCode::FORBIDDEN);
    let own = [("authorization", token.as_str())];
    assert_eq!(test.mcp(&own, list).await.0, StatusCode::OK);
}

#[tokio::test]
async fn assistants_can_send_as_much_as_other_callers() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let users: Vec<_> = (0..20_000).map(|n| format!("customer-{n:06}")).collect();
    let rule = json!({"attribute": "targetingKey", "operator": "one_of", "values": users});
    let save = |project: &str| {
        json!({"project": project, "segment": "many", "version": 0.0,
            "definition": {"key": "many", "name": "Many", "rule": {"conditions": [rule]}}})
    };
    let operator = test.token(&admin, "admin", json!({})).await;
    let (failed, answer) = test.tool(&operator, "save_segment", save("shop")).await;
    assert!(!failed, "{answer}");

    let bob = stranger(&test, &admin, "bob").await;
    let token = format!("Bearer {}", test.token(&bob, "admin", json!({})).await);
    let message = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "save_segment", "arguments": save("bob.web")}});
    let (status, body) = test.mcp(&[("authorization", &token)], message).await;
    assert_eq!(
        (status, &body["error"]["code"]),
        (StatusCode::UNPROCESSABLE_ENTITY, &json!("invalid"))
    );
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
    let update = json!({"variants": {"on": true, "off": false, "x": true},
        "metadata": {"text": "x".repeat(1_200_000)}});
    let mut tx = test.app.db.begin().await.unwrap();
    let update = serde_json::from_value(update).unwrap();
    tx.update_flag("acme.web", "other", &update).await.unwrap();
    tx.commit().await.unwrap();
    test.fill_audit(1_000, "x", Some("change")).await;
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
    let revisions = vec![("shop".into(), 1), ("acme.web".into(), 1)];
    test.edge("one", revisions, "acme.web is wrong").await;
    let all = test.ok(&operator, "GET", "/edges", json!({})).await;
    assert_eq!(all[0]["revisions"], json!({"shop": 1, "acme.web": 1}));
    assert!(all[0]["expected"]["acme.web"].is_number(), "{all}");
    let own = test.ok(&viewer, "GET", "/edges", json!({})).await;
    assert_eq!(own[0]["revisions"], json!({"shop": 1}));
    assert!(own[0]["expected"]["shop"].is_number() && own[0]["online"] == true, "{own}");
    assert!(!own.to_string().contains("acme"), "{own}");
    assert_eq!(test.ok(&acme, "GET", "/edges", json!({})).await, json!([]));
}

/// The sums of API requests are what the hosted service bills, so they stay when what they
/// are about is deleted.
#[tokio::test]
async fn api_requests_are_counted_for_their_organization() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let key = json!({"environment": "development", "name": "edge"});
    let key = test.ok(&operator, "POST", "/edge-keys", key).await["key"].clone();
    test.app.hub.refresh().await.unwrap();
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let report = async |batch: ReportEventsRequest| {
        let mut request = tonic::Request::new(batch);
        let bearer = format!("Bearer {}", key.as_str().unwrap()).parse().unwrap();
        request.metadata_mut().insert("authorization", bearer);
        sync.report_events(request).await.unwrap();
    };
    let batch = |count| ReportEventsRequest {
        batch_id: uuid::Uuid::new_v4().to_string(),
        requests: ["acme.web", "gone.web"]
            .map(|project| RequestCount { project: project.into(), count })
            .into(),
        ..Default::default()
    };
    let first = batch(3);
    report(first.clone()).await;
    report(first).await;
    report(batch(4)).await;

    let usage = test.ok(&acme, "GET", "/usage", json!({})).await;
    assert_eq!(usage["requests"].as_array().unwrap().len(), 1);
    assert_eq!(usage["requests"][0]["count"], 7);
    // Nothing for a project that does not exist.
    let rows = "select count(*) from api_requests";
    assert_eq!(test.direct.number(rows).await, 1);

    test.ok(&acme, "DELETE", "/organization", json!({"organization": "acme"})).await;
    // Under a name that no organization can have.
    let sum = "select sum(count) from api_requests where organization like '~%'";
    assert_eq!(test.direct.number(sum).await, 7);
}

/// Above the free requests without billing details, evaluations stop after three days.
#[tokio::test]
async fn organizations_over_the_free_requests_are_stopped() {
    let (mut test, operator) = Test::new().await;
    let settings = Arc::new(billed());
    test.app.billing = Some(settings.clone());
    test.router = api::router(test.app.clone());
    let acme = stranger(&test, &operator, "acme").await;
    let edge = json!({"environment": "development", "name": "edge"});
    let edge = test.ok(&operator, "POST", "/edge-keys", edge).await["key"].clone();
    test.app.hub.refresh().await.unwrap();
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let batch = ReportEventsRequest {
        batch_id: uuid::Uuid::new_v4().to_string(),
        requests: vec![RequestCount { project: "acme.web".into(), count: 10_001 }],
        ..Default::default()
    };
    let mut request = tonic::Request::new(batch);
    let bearer = format!("Bearer {}", edge.as_str().unwrap()).parse().unwrap();
    request.metadata_mut().insert("authorization", bearer);
    sync.report_events(request).await.unwrap();

    // Booked on the first of the month, so that the days after it are in the same month.
    let first = billing::Period::of(billing::today(&SystemClock)).first_day();
    let moved = format!("update api_requests set day = '{}'", billing::day(first));
    assert_eq!(test.direct.run(&moved).await.unwrap(), 1);
    let first = first.midnight().assume_utc().unix_timestamp();
    let in_days = |days: i64| billing::Enforcer {
        db: test.app.db.clone(),
        settings: Some(settings.clone()),
        clock: Arc::new(At((first + days * 86_400) * 1000)),
    };
    let stops = "select count(*) from billing_stops";
    // A warning first.
    in_days(3).enforce().await.unwrap();
    assert_eq!(test.direct.number(stops).await, 0);
    let revisions = "select count(*) from snapshots where project = 'acme.web'";
    let before = test.direct.number(revisions).await;
    in_days(4).enforce().await.unwrap();
    in_days(4).enforce().await.unwrap();
    assert_eq!(test.direct.number(stops).await, 1);
    assert!(test.direct.number(revisions).await > before);
    // Billing details lift it at once.
    assert_eq!(test.ok(&acme, "GET", "/billing", json!({})).await["stopped"], true);
    let account = json!({"company": "Acme s.r.o.", "street": "Hlavna 1", "city": "Kosice",
        "postal_code": "040 01", "country": "SK", "registration_id": "87654321",
        "email": "invoices@acme.example", "accept_terms": true});
    test.ok(&acme, "PUT", "/billing/account", account).await;
    assert_eq!(test.direct.number(stops).await, 0);
    in_days(4).enforce().await.unwrap();
    assert_eq!(test.direct.number(stops).await, 0);
}

fn billed() -> billing::Settings {
    billing::Settings {
        seller: billing::Seller {
            name: "Seller".into(),
            address: "Street 1, Bratislava".into(),
            registration_id: "12345678".into(),
            tax_id: "1".into(),
            vat_id: String::new(),
            register: "register".into(),
            iban: "SK00".into(),
            swift: "X".into(),
        },
        vat: billing::Vat::None,
        countries: vec!["SK".into()],
        due_days: 14,
        prices: billing::Prices::default(),
        note: String::new(),
    }
}

struct At(i64);

impl biatec_proto::clock::Clock for At {
    fn unix_ms(&self) -> i64 {
        self.0
    }
}

/// Invoices are issued once a month is over, and stay when the organization is deleted.
#[tokio::test]
async fn finished_months_are_invoiced_once_and_kept() {
    let (mut test, operator) = Test::new().await;
    let settings = Arc::new(billed());
    test.app.billing = Some(settings.clone());
    test.router = api::router(test.app.clone());
    let acme = stranger(&test, &operator, "acme").await;
    let bob = stranger(&test, &operator, "bob").await;
    let edge = json!({"environment": "development", "name": "edge"});
    let edge = test.ok(&operator, "POST", "/edge-keys", edge).await["key"].clone();
    test.app.hub.refresh().await.unwrap();
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let carol = stranger(&test, &operator, "carol").await;
    let requests = ["acme.web", "bob.web", "carol.web"]
        .map(|project| RequestCount { project: project.into(), count: 1_000_000 });
    let batch = ReportEventsRequest {
        batch_id: uuid::Uuid::new_v4().to_string(),
        requests: requests.into(),
        ..Default::default()
    };
    let mut request = tonic::Request::new(batch);
    let bearer = format!("Bearer {}", edge.as_str().unwrap()).parse().unwrap();
    request.metadata_mut().insert("authorization", bearer);
    sync.report_events(request).await.unwrap();

    let none = json!({});
    assert_eq!(test.ok(&operator, "GET", "/billing", none.clone()).await["offered"], false);
    let before = test.ok(&acme, "GET", "/billing", none.clone()).await;
    assert_eq!(before["account"], Value::Null);
    assert_eq!(before["month"]["amount_cents"], 495);
    let account = |country: &str, accept: bool| {
        json!({"company": "Acme s.r.o.", "street": "Hlavna 1", "city": "Kosice",
            "postal_code": "040 01", "country": country, "registration_id": "87654321",
            "email": "invoices@acme.example", "accept_terms": accept})
    };
    test.fails(&acme, "PUT", "/billing/account", account("SK", false), "invalid").await;
    test.fails(&acme, "PUT", "/billing/account", account("DE", true), "invalid").await;
    test.ok(&acme, "PUT", "/billing/account", account("sk", true)).await;
    // A change keeps what was accepted.
    test.ok(&acme, "PUT", "/billing/account", account("SK", false)).await;
    let mut wrong = account("SK", false);
    wrong["email"] = "a@".into();
    test.fails(&acme, "PUT", "/billing/account", wrong, "invalid").await;

    // Deleted before its month is over: it is billed all the same.
    test.ok(&carol, "PUT", "/billing/account", account("SK", true)).await;
    test.ok(&carol, "DELETE", "/organization", json!({"organization": "carol"})).await;
    // Deleted with nothing to bill: its details are not kept.
    let dave = stranger(&test, &operator, "dave").await;
    test.ok(&dave, "PUT", "/billing/account", account("SK", true)).await;
    test.ok(&dave, "DELETE", "/organization", json!({"organization": "dave"})).await;
    // The prices of this month are kept.
    let now = billing::Issuer {
        db: test.app.db.clone(),
        settings: settings.clone(),
        clock: Arc::new(SystemClock),
    };
    now.issue_due().await.unwrap();

    // The fifth of the next month.
    let month = billing::Period::of(billing::today(&SystemClock));
    let later = month.end().midnight().assume_utc().unix_timestamp() + 4 * 86_400;
    // Prices that change after a month has begun do not reach it.
    let prices = billing::Prices { free: 0, ..Default::default() };
    let settings = Arc::new(billing::Settings { prices, ..(*settings).clone() });
    let issuer =
        billing::Issuer { db: test.app.db.clone(), settings, clock: Arc::new(At(later * 1000)) };
    issuer.issue_due().await.unwrap();
    // A settled month stays settled, also without kept prices.
    test.direct.run("delete from month_prices").await.unwrap();
    issuer.issue_due().await.unwrap();
    let kept = "select count(*) from billing_accounts where former in ('carol', 'dave')";
    assert_eq!(test.direct.number(kept).await, 1);
    let invoices = test.ok(&acme, "GET", "/billing", none.clone()).await["invoices"].clone();
    let invoices = invoices.as_array().unwrap();
    assert_eq!(invoices.len(), 1);
    let invoice = &invoices[0];
    assert_eq!(invoice["amount_cents"], 495);
    assert_eq!(invoice["requests"], 1_000_000);
    assert_eq!(invoice["period"], month.to_string());
    assert_eq!(invoice["number"].as_i64().unwrap() % 100_000, 1);
    assert_eq!(invoice["document"]["buyer"]["company"], "Acme s.r.o.");
    assert_eq!(invoice["document"]["buyer"]["email"], "invoices@acme.example");
    let id = invoice["id"].as_str().unwrap().to_owned();
    // Without billing details there is no invoice.
    assert_eq!(test.ok(&bob, "GET", "/billing", none.clone()).await["invoices"], json!([]));

    test.fails(&acme, "GET", "/all-invoices", none.clone(), "forbidden").await;
    let paid = format!("/all-invoices/{id}/paid");
    test.fails(&acme, "POST", &paid, none.clone(), "forbidden").await;
    test.ok(&operator, "POST", &paid, none.clone()).await;
    test.fails(&operator, "POST", &paid, none.clone(), "conflict").await;
    let credit = format!("/all-invoices/{id}/credit");
    let reason = json!({"reason": "counted twice"});
    test.ok(&operator, "POST", &credit, reason.clone()).await;
    test.fails(&operator, "POST", &paid, none.clone(), "conflict").await;
    test.fails(&operator, "POST", &credit, reason, "conflict").await;

    test.ok(&acme, "DELETE", "/organization", json!({"organization": "acme"})).await;
    let all = test.ok(&operator, "GET", "/all-invoices", none.clone()).await;
    let rows = all.as_array().unwrap().iter();
    let rows =
        rows.filter_map(|i| Some((i["organization"].as_str()?, i["amount_cents"].as_i64()?)));
    let mut rows: Vec<_> = rows.collect();
    rows.sort_unstable();
    assert_eq!(rows, [("acme", -495), ("acme", 495), ("carol", 495)]);
    // A new one with the same key starts anew.
    let again = stranger(&test, &operator, "acme2").await;
    test.ok(&again, "POST", "/organizations", json!({"key": "acme", "name": "Acme"})).await;
    let fresh = test.ok(&again, "GET", "/billing", none).await;
    assert_eq!(fresh["invoices"], json!([]));
    assert_eq!((&fresh["account"], &fresh["month"]["requests"]), (&Value::Null, &json!(0)));
}

/// The operator sees what every organization used and is billed, who may do what in it, and
/// what was done. The numbers agree with the invoices.
#[tokio::test]
async fn the_operator_oversees_all_organizations() {
    let (mut test, operator) = Test::new().await;
    let settings = Arc::new(billed());
    test.app.billing = Some(settings.clone());
    test.router = api::router(test.app.clone());
    let acme = stranger(&test, &operator, "acme").await;
    let _bob = stranger(&test, &operator, "bob").await;
    let carol = stranger(&test, &operator, "carol").await;
    let edge = json!({"environment": "development", "name": "edge"});
    let edge = test.ok(&operator, "POST", "/edge-keys", edge).await["key"].clone();
    test.app.hub.refresh().await.unwrap();
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let requests = ["acme.web", "bob.web", "carol.web"]
        .map(|project| RequestCount { project: project.into(), count: 1_000_000 });
    let batch = ReportEventsRequest {
        batch_id: uuid::Uuid::new_v4().to_string(),
        requests: requests.into(),
        ..Default::default()
    };
    let mut request = tonic::Request::new(batch);
    let bearer = format!("Bearer {}", edge.as_str().unwrap()).parse().unwrap();
    request.metadata_mut().insert("authorization", bearer);
    sync.report_events(request).await.unwrap();
    let account = json!({"company": "Acme s.r.o.", "street": "Hlavna 1", "city": "Kosice",
        "postal_code": "040 01", "country": "SK", "registration_id": "87654321",
        "email": "invoices@acme.example", "accept_terms": true});
    test.ok(&acme, "PUT", "/billing/account", account.clone()).await;
    test.ok(&carol, "PUT", "/billing/account", account).await;
    test.ok(&carol, "DELETE", "/organization", json!({"organization": "carol"})).await;

    let none = json!({});
    let month = billing::Period::of(billing::today(&SystemClock));
    let overview = test.ok(&operator, "GET", "/operator/overview", none.clone()).await;
    assert_eq!(overview["period"], month.to_string());
    let of = |overview: &Value, key: &str| {
        let all = overview["organizations"].as_array().unwrap();
        all.iter().find(|o| o["key"] == key).cloned().unwrap_or_else(|| panic!("{overview}"))
    };
    let numbers = |o: &Value| {
        ["requests", "free", "billable", "unbilled", "estimate_cents"]
            .map(|field| o[field].as_i64().unwrap())
    };
    assert_eq!(numbers(&of(&overview, "acme")), [1_000_000, 10_000, 990_000, 0, 495]);
    assert_eq!(numbers(&of(&overview, "bob")), [1_000_000, 10_000, 0, 990_000, 0]);
    let deleted = of(&overview, "carol");
    assert_eq!((&deleted["deleted"], &deleted["name"]), (&json!(true), &json!("Acme s.r.o.")));
    assert_eq!(numbers(&deleted), [1_000_000, 10_000, 990_000, 0, 495]);
    let acme_row = of(&overview, "acme");
    assert_eq!((&acme_row["members"], &acme_row["admins"]), (&json!(1), &json!(1)));
    assert_eq!(overview["totals"]["requests"], 3_000_000);
    assert_eq!(overview["totals"]["billable"], 1_980_000);
    assert_eq!(overview["estimate_cents"], 990);
    assert_eq!(overview["invoiced"], json!([]));

    // Once the month is invoiced, the invoices add up to what was shown, and the unpaid
    // ones are overdue after their due day.
    let later = month.end().midnight().assume_utc().unix_timestamp() + 4 * 86_400;
    let clock = Arc::new(At(later * 1000));
    let issuer = billing::Issuer { db: test.app.db.clone(), settings, clock };
    issuer.issue_due().await.unwrap();
    let invoices = test.ok(&operator, "GET", "/all-invoices", none.clone()).await;
    let first = invoices[0]["id"].as_str().unwrap().to_owned();
    test.ok(&operator, "POST", &format!("/all-invoices/{first}/paid"), none.clone()).await;
    test.app.clock = Arc::new(At((later + 30 * 86_400) * 1000));
    test.router = api::router(test.app.clone());
    let operator = test.login("admin").await;
    let path = format!("/operator/overview?period={month}");
    let overview = test.ok(&operator, "GET", &path, none.clone()).await;
    let invoiced = json!([{"period": month.to_string(), "invoices": 2, "billed_cents": 990,
        "paid_cents": 495, "outstanding_cents": 495, "overdue_cents": 495}]);
    assert_eq!(overview["invoiced"], invoiced);
    // What was credited is neither billed nor paid.
    test.ok(&operator, "POST", &format!("/all-invoices/{first}/credit"), json!({"reason": "test"}))
        .await;
    let credited = test.ok(&operator, "GET", &path, none.clone()).await;
    let sum = |field: &str| -> i64 {
        credited["invoiced"].as_array().unwrap().iter().map(|m| m[field].as_i64().unwrap()).sum()
    };
    assert_eq!((sum("billed_cents"), sum("paid_cents"), sum("overdue_cents")), (495, 0, 495));
    let bad = "/operator/overview?period=2027-13";
    test.fails(&operator, "GET", bad, none.clone(), "invalid").await;

    let access = test.ok(&operator, "GET", "/all-organizations/acme", none.clone()).await;
    assert_eq!(access["members"][0]["username"], "acme");
    assert_eq!(access["role_bindings"][0]["role"], "admin");
    let log = test.ok(&operator, "GET", "/all-organizations/acme/audit", none.clone()).await;
    let logged = log.as_array().unwrap();
    assert!(logged.iter().any(|e| e["action"] == "project.create"), "{log}");
    let gone = "/all-organizations/carol/audit";
    test.fails(&operator, "GET", gone, none.clone(), "not_found").await;
    // What the customers did with whole organizations outlives them.
    let activity = test.ok(&operator, "GET", "/operator/activity", none.clone()).await;
    for action in ["organization.create", "organization.delete"] {
        let found = activity.as_array().unwrap().iter().any(|e| {
            e["organization"] == "default" && e["action"] == action && e["target"] == "carol"
        });
        assert!(found, "{action}: {activity}");
    }
    let oldest = activity.as_array().unwrap().last().unwrap()["id"].as_i64().unwrap();
    let older = format!("/operator/activity?before={oldest}");
    let older = test.ok(&operator, "GET", &older, none.clone()).await;
    assert!(older.as_array().unwrap().iter().all(|e| e["id"].as_i64().unwrap() < oldest));

    let acme = test.login("acme").await;
    for path in [
        "/operator/overview",
        "/operator/activity",
        "/all-organizations/bob",
        "/all-organizations/bob/audit",
    ] {
        test.fails(&acme, "GET", path, none.clone(), "forbidden").await;
    }
}

/// Each thing that needs the operator's attention is noted once, told by e-mail and in the
/// operator's log, and can be acknowledged by the operator only.
#[tokio::test]
async fn the_operator_is_alerted_once() {
    let (mut test, operator) = Test::new().await;
    let settings = Arc::new(billed());
    test.app.billing = Some(settings.clone());
    test.router = api::router(test.app.clone());
    let acme = stranger(&test, &operator, "acme").await;
    for key in ["acme-two", "acme-three"] {
        test.ok(&acme, "POST", "/organizations", json!({"key": key, "name": key})).await;
    }
    test.ok(&acme, "POST", "/auth/organization", json!({"organization": "acme"})).await;
    let hook = json!({"name": "ci", "url": "https://hooks.example.com/x"});
    let hook = test.ok(&acme, "POST", "/webhooks", hook).await;
    let off = format!("/webhooks/{}", hook["id"].as_str().unwrap());
    test.ok(&acme, "PATCH", &off, json!({"enabled": false})).await;
    // As the sender leaves one that it gave up on.
    test.direct.run("update webhooks set failing_since = created_at").await.unwrap();
    let edge = json!({"environment": "development", "name": "edge"});
    let edge = test.ok(&operator, "POST", "/edge-keys", edge).await["key"].clone();
    test.app.hub.refresh().await.unwrap();
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let batch = ReportEventsRequest {
        batch_id: uuid::Uuid::new_v4().to_string(),
        requests: vec![RequestCount { project: "acme.web".into(), count: 20_000 }],
        ..Default::default()
    };
    let mut request = tonic::Request::new(batch);
    let bearer = format!("Bearer {}", edge.as_str().unwrap()).parse().unwrap();
    request.metadata_mut().insert("authorization", bearer);
    sync.report_events(request).await.unwrap();

    let wrong = json!({"username": "somebody", "password": "not the password"});
    for _ in 0..10 {
        let request = Request::post("/api/v1/auth/login")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(wrong.to_string()))
            .unwrap();
        assert_eq!(test.send(request).await.0, StatusCode::UNAUTHORIZED);
    }
    let failing = Arc::new(biatec_control_plane::mail::Watched::new(Arc::new(
        biatec_control_plane::mail::Disabled,
    )));
    for _ in 0..3 {
        let mail =
            test.mail.sent().first().cloned().unwrap_or_else(|| biatec_control_plane::mail::Mail {
                to: "a@example.com".into(),
                subject: String::new(),
                text: String::new(),
                html: String::new(),
            });
        biatec_control_plane::mail::Mailer::send(&*failing, &mail).await.unwrap_err();
    }

    let watcher = |now: i64| biatec_control_plane::alerts::Watcher {
        db: test.app.db.clone(),
        settings: Some(settings.clone()),
        auth: test.app.auth.clone(),
        mailer: test.mail.clone(),
        clock: Arc::new(At(now * 1000)),
        mail: Some(biatec_control_plane::config::AlertMail {
            address: "ops@example.com".into(),
            language: "sk".into(),
        }),
        offline: Default::default(),
    };
    let now = SystemClock.unix();
    let sent = test.mail.sent().len();
    assert!(watcher(now).check().await.unwrap() >= 3);
    assert_eq!(watcher(now).check().await.unwrap(), 0);
    assert_eq!(test.mail.sent().len(), sent + 1);
    let mail = test.mail.sent().pop().unwrap();
    assert_eq!(mail.to, "ops@example.com");
    assert!(mail.subject.contains("upozornenia"), "{}", mail.subject);

    let none = json!({});
    let alerts = test.ok(&operator, "GET", "/operator/alerts", none.clone()).await;
    let of = |alerts: &Value, kind: &str| {
        let all = alerts.as_array().unwrap();
        all.iter().find(|a| a["kind"] == kind).cloned().unwrap_or_else(|| panic!("{alerts}"))
    };
    assert_eq!(of(&alerts, "organizations_created")["subject"], "acme (local)");
    assert_eq!(of(&alerts, "organizations_created")["amount"], 3);
    assert_eq!(of(&alerts, "over_free")["subject"], "acme");
    assert_eq!(of(&alerts, "sign_in_failures")["amount"], 1);
    let broken = biatec_control_plane::alerts::Watcher { mailer: failing.clone(), ..watcher(now) };
    assert_eq!(broken.check().await.unwrap(), 1);
    let subject = of(&alerts, "webhook_disabled")["subject"].clone();
    assert!(subject.as_str().unwrap().starts_with("acme/ci ("), "{subject}");
    // The day after, yesterday's requests are unusual.
    assert!(watcher(now + 86_400).check().await.unwrap() > 0);
    let alerts = test.ok(&operator, "GET", "/operator/alerts", none.clone()).await;
    assert_eq!(of(&alerts, "request_spike")["amount"], 20_000);
    let log = test.ok(&operator, "GET", "/operator/activity", none.clone()).await;
    assert!(log.as_array().unwrap().iter().any(|e| e["action"] == "alert.raise"), "{log}");

    let id = of(&alerts, "over_free")["id"].as_str().unwrap().to_owned();
    let acknowledge = format!("/operator/alerts/{id}/acknowledge");
    test.fails(&acme, "GET", "/operator/alerts", none.clone(), "forbidden").await;
    test.fails(&acme, "POST", &acknowledge, none.clone(), "forbidden").await;
    test.ok(&operator, "POST", &acknowledge, none.clone()).await;
    test.fails(&operator, "POST", &acknowledge, none.clone(), "not_found").await;
    let alerts = test.ok(&operator, "GET", "/operator/alerts", none).await;
    let last = alerts.as_array().unwrap().last().unwrap().clone();
    assert_eq!((last["id"].as_str(), last["acknowledged_by"].is_string()), (Some(&*id), true));
}

impl Test {
    fn watcher(
        &self,
        now: i64,
        settings: Option<Arc<billing::Settings>>,
        auth: Arc<AuthConfig>,
    ) -> biatec_control_plane::alerts::Watcher {
        biatec_control_plane::alerts::Watcher {
            db: self.app.db.clone(),
            settings,
            auth,
            mailer: self.mail.clone(),
            clock: Arc::new(At(now * 1000)),
            mail: None,
            offline: Default::default(),
        }
    }

    /// The subjects and amounts of the alerts of one kind.
    async fn alerted(&self, kind: &str) -> Vec<(String, i64)> {
        let all = self.app.db.alerts(1000).await.unwrap();
        let mut found: Vec<_> =
            all.into_iter().filter(|a| a.kind == kind).map(|a| (a.subject, a.amount)).collect();
        found.sort();
        found
    }
}

fn found(expected: &[(&str, i64)]) -> Vec<(String, i64)> {
    expected.iter().map(|&(subject, amount)| (subject.to_owned(), amount)).collect()
}

/// Each condition of the alerts, just below and at its limit. The limits are in `alerts.rs`.
#[tokio::test]
async fn alerts_are_raised_at_their_limits() {
    let (test, operator) = Test::new().await;
    let settings = Arc::new(billed());
    let auth = test.app.auth.clone();
    for name in ["a", "b", "c", "d", "e", "f"] {
        stranger(&test, &operator, &format!("org-{name}")).await;
    }
    // Somebody creates two organizations, somebody else three.
    for (person, count) in [("twice", 2), ("thrice", 3)] {
        test.ok(&operator, "POST", "/users", json!({"username": person, "password": PASSWORD}))
            .await;
        let person_in = test.login(person).await;
        for n in 0..count {
            let key = format!("{person}-{n}");
            let body = json!({"key": key, "name": key});
            test.ok(&person_in, "POST", "/organizations", body).await;
        }
    }
    // 2030-05-20 12:00 UTC.
    let now = 1_905_508_800;
    assert_eq!(billing::day(billing::today(&At(now * 1000))), "2030-05-20");

    let mut requests = vec![
        // Yesterday, with no requests in the week before.
        ("org-a", "2030-05-19", 10_000),
        ("org-b", "2030-05-19", 10_001),
        // Five times the usual day: the seventh of 21,006 is 3,000.
        ("org-c", "2030-05-19", 15_000),
        ("org-d", "2030-05-19", 15_001),
        // What was before the week does not count as usual.
        ("org-e", "2030-05-11", 700_000),
        ("org-e", "2030-05-19", 10_001),
        // Today is not over.
        ("org-f", "2030-05-20", 1_000_000),
        ("ghost", "2030-05-19", 1_000_000),
        ("default", "2030-05-03", 1_000_000),
    ];
    for organization in ["org-c", "org-d"] {
        requests.push((organization, "2030-05-12", 3_006));
        for day in 13..19 {
            let day: &'static str = Box::leak(format!("2030-05-{day}").into_boxed_str());
            requests.push((organization, day, 3_000));
        }
    }
    for (organization, day, count) in requests {
        let insert = format!(
            "insert into api_requests (organization, project, day, count) values \
             ('{organization}', '{organization}.web', '{day}', {count})"
        );
        test.direct.run(&insert).await.unwrap();
    }
    // Evaluations stop until a moment: at it they run again.
    for (organization, until) in [("org-b", now), ("org-c", now + 1)] {
        let insert = format!(
            "insert into billing_stops (organization, until_at) values ('{organization}', {until})"
        );
        test.direct.run(&insert).await.unwrap();
    }
    let document = json!({});
    let mut tx = test.app.db.begin().await.unwrap();
    for (number, due_on, corrects) in [
        (1, "2030-05-19", 0),
        (2, "2030-05-20", 0),
        (3, "2030-05-01", 0),
        (4, "2030-05-01", 0),
        // A credit note, which corrects the fourth.
        (5, "2030-05-01", 4),
    ] {
        let invoice = invoice_to_pay(number, due_on, corrects, &document);
        tx.insert_invoice(&invoice).await.unwrap();
    }
    tx.commit().await.unwrap();
    let paid = "update invoices set paid_on = '2030-05-02' where number = 3";
    assert_eq!(test.direct.run(paid).await.unwrap(), 1);

    // An installation that bills nothing says nothing about billing.
    test.watcher(now, None, auth.clone()).check().await.unwrap();
    for kind in ["over_free", "evaluations_stopped", "invoice_overdue"] {
        assert_eq!(test.alerted(kind).await, found(&[]), "{kind}");
    }
    let spikes = [("org-b", 10_001), ("org-d", 15_001), ("org-e", 10_001)];
    assert_eq!(test.alerted("request_spike").await, found(&spikes));

    test.watcher(now, Some(settings.clone()), auth.clone()).check().await.unwrap();
    // Over the free requests of the month, which are 10,000: not at them.
    let over = [
        ("org-b", 10_001),
        ("org-c", 36_006),
        ("org-d", 36_007),
        ("org-e", 710_001),
        ("org-f", 1_000_000),
    ];
    assert_eq!(test.alerted("over_free").await, found(&over));
    assert_eq!(test.alerted("evaluations_stopped").await, found(&[("org-c", 0)]));
    assert_eq!(test.alerted("invoice_overdue").await, found(&[("1", 100)]));

    // With billing details, using more than is free is what one pays for.
    test.direct.run("delete from operator_alerts where kind = 'over_free'").await.unwrap();
    let account = "insert into billing_accounts (id, organization, company, street, city, \
        postal_code, country, registration_id, tax_id, vat_id, email, accepted_on, accepted_by) \
        select id, 'org-b', 'x', 'x', 'x', 'x', 'SK', 'x', '', '', 'a@b.example', 'x', 'x' \
        from invoices where number = 1";
    assert_eq!(test.direct.run(account).await.unwrap(), 1);
    test.watcher(now, Some(settings), auth.clone()).check().await.unwrap();
    assert_eq!(test.alerted("over_free").await, found(&over[1..]));

    // The month in which the organizations were created is the current one.
    test.watcher(SystemClock.unix(), None, auth.clone()).check().await.unwrap();
    assert_eq!(test.alerted("organizations_created").await, found(&[("thrice (local)", 3)]));

    // Sign-up is nearly full from four fifths of the limit.
    let organizations = test.app.db.all_organizations().await.unwrap().len();
    assert_eq!(organizations, 12);
    let limit = |max_organizations: i64, sign_up: bool| {
        Arc::new(AuthConfig {
            max_organizations,
            sign_up,
            ..configuration(IdClaim::default()).auth
        })
    };
    test.direct
        .run("delete from operator_alerts where kind = 'sign_up_nearly_full'")
        .await
        .unwrap();
    for quiet in [limit(16, true), limit(15, false)] {
        test.watcher(now, None, quiet).check().await.unwrap();
        assert_eq!(test.alerted("sign_up_nearly_full").await, found(&[]));
    }
    test.watcher(now, None, limit(15, true)).check().await.unwrap();
    assert_eq!(test.alerted("sign_up_nearly_full").await, found(&[("default", 12)]));
}

fn invoice_to_pay<'a>(
    number: i64,
    due_on: &'a str,
    corrects: i64,
    document: &'a Value,
) -> biatec_control_plane::db::NewInvoice<'a> {
    biatec_control_plane::db::NewInvoice {
        id: uuid::Uuid::new_v4(),
        number,
        account: uuid::Uuid::new_v4(),
        organization: "org-a",
        period: "2030-04",
        issued_on: "2030-04-05",
        due_on,
        requests: 1,
        amount_cents: 100 * number,
        corrects,
        document,
    }
}

/// Edges and webhooks: what raises an alert, and what looks alike but does not.
#[tokio::test]
async fn alerts_about_edges_and_webhooks_wait_for_their_condition() {
    let (test, admin) = Test::new().await;
    let edge = async |environment: &str, instance: &str, last_error: &str| {
        let status = EdgeStatus {
            environment: environment.into(),
            instance: instance.into(),
            version: "1".into(),
            revisions: Default::default(),
            last_error: last_error.into(),
        };
        test.app.db.save_status(&status).await.unwrap();
    };
    // Longer ago than the 30 seconds in which an edge counts as online.
    let silent = async |instance: &str| {
        let before = match database::engine() {
            database::Engine::Postgres => "now() - interval '1 minute'",
            database::Engine::MySql => "now(6) - interval 1 minute",
            database::Engine::SqlServer => "dateadd(minute, -1, sysutcdatetime())",
        };
        let update =
            format!("update edges set seen_at = {before} where instance_id = '{instance}'");
        assert_eq!(test.direct.run(&update).await.unwrap(), 1);
    };
    edge("development", "gone", "old trouble").await;
    silent("gone").await;
    edge("staging", "silent", "").await;
    silent("silent").await;
    edge("staging", "alive", "").await;
    edge("production", "back", "").await;
    silent("back").await;

    let watcher = test.watcher(SystemClock.unix(), None, test.app.auth.clone());
    watcher.check().await.unwrap();
    // Not at the first look: after an outage the edges need a moment.
    assert_eq!(test.alerted("edges_offline").await, found(&[]));
    // The error of an edge that is gone is history.
    assert_eq!(test.alerted("edge_error").await, found(&[]));
    edge("production", "back", "no snapshot").await;
    watcher.check().await.unwrap();
    assert_eq!(test.alerted("edges_offline").await, found(&[("development", 0)]));
    assert_eq!(test.alerted("edge_error").await, found(&[("production/back", 0)]));
    // One that goes silent now is told at the look after the next.
    silent("back").await;
    // Still calling, however long the test has taken.
    edge("staging", "alive", "").await;
    watcher.check().await.unwrap();
    assert_eq!(test.alerted("edges_offline").await, found(&[("development", 0)]));
    watcher.check().await.unwrap();
    let offline = [("development", 0), ("production", 0)];
    assert_eq!(test.alerted("edges_offline").await, found(&offline));

    for name in ["by-hand", "still-trying", "given-up"] {
        let hook = json!({"name": name, "url": "https://hooks.example.com/x"});
        let hook = test.ok(&admin, "POST", "/webhooks", hook).await;
        if name != "still-trying" {
            let path = format!("/webhooks/{}", hook["id"].as_str().unwrap());
            test.ok(&admin, "PATCH", &path, json!({"enabled": false})).await;
        }
    }
    let failing = "update webhooks set failing_since = created_at where name <> 'by-hand'";
    assert_eq!(test.direct.run(failing).await.unwrap(), 2);
    watcher.check().await.unwrap();
    let disabled = test.alerted("webhook_disabled").await;
    assert_eq!(disabled.len(), 1, "{disabled:?}");
    assert!(disabled[0].0.starts_with("default/given-up ("), "{disabled:?}");
}

/// People tell the operator, who alone reads it; a day has a limit.
#[tokio::test]
async fn feedback_reaches_the_operator() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let none = json!({});
    let told = json!({"message": " <b>Great</b>\nthank you ", "page": "/usage"});
    for _ in 0..5 {
        test.ok(&acme, "POST", "/feedback", told.clone()).await;
    }
    test.fails(&acme, "POST", "/feedback", told.clone(), "conflict").await;
    for wrong in ["  ".to_owned(), "a".repeat(2001), "a\u{0}b".to_owned()] {
        test.fails(&operator, "POST", "/feedback", json!({"message": wrong}), "invalid").await;
    }
    let token = json!({"name": "ci", "role": "admin"});
    let token = test.ok(&acme, "POST", "/tokens", token).await;
    let token = User(token["token"].as_str().unwrap().into());
    test.fails(&token, "POST", "/feedback", told, "forbidden").await;
    let nobody = json!({"username": "nobody", "password": PASSWORD});
    test.ok(&operator, "POST", "/users", nobody).await;
    let nobody = test.login("nobody").await;
    test.ok(&nobody, "POST", "/feedback", json!({"message": "how do I start?"})).await;
    let newest = test.ok(&operator, "GET", "/all-feedback", none.clone()).await;
    assert_eq!(newest[0]["organization"], "", "{newest}");
    let two = test.ok(&operator, "GET", "/all-feedback?limit=2", none.clone()).await;
    assert_eq!(two.as_array().unwrap().len(), 2);

    test.fails(&acme, "GET", "/all-feedback", none.clone(), "forbidden").await;
    let all = test.ok(&operator, "GET", "/all-feedback", none.clone()).await;
    let all_of_acme = all.as_array().unwrap().iter().filter(|f| f["name"] == "acme (local)");
    let first = all_of_acme.clone().next().unwrap().clone();
    assert_eq!(all.as_array().unwrap().len(), 6);
    assert_eq!(
        (&first["message"], &first["organization"], &first["name"], &first["status"]),
        (&json!("<b>Great</b>\nthank you"), &json!("acme"), &json!("acme (local)"), &json!("new"))
    );
    let path = format!("/all-feedback/{}", first["id"].as_str().unwrap());
    let done = json!({"status": "done"});
    test.fails(&acme, "PATCH", &path, done.clone(), "forbidden").await;
    test.ok(&operator, "PATCH", &path, done.clone()).await;
    let missing = "/all-feedback/00000000-0000-0000-0000-000000000000";
    test.fails(&operator, "PATCH", missing, done, "not_found").await;
    let all = test.ok(&operator, "GET", "/all-feedback", none).await;
    let last = all.as_array().unwrap().last().unwrap();
    assert_eq!((&last["id"], &last["status"]), (&first["id"], &json!("done")));
}

#[derive(Clone, Copy, PartialEq)]
enum Meanwhile {
    Changed,
    Deleted,
    Blocked,
}

/// Keeps what would be sent.
#[derive(Default)]
struct Sent {
    rows: std::sync::Mutex<Vec<(Table, String, Value)>>,
    refuse: std::sync::atomic::AtomicBool,
    /// What an administrator does while the next request is on its way.
    meanwhile: std::sync::Mutex<Option<(Arc<dyn Database>, Meanwhile)>>,
}

struct FakeWarehouse(Arc<Sent>);

#[async_trait]
impl Warehouse for FakeWarehouse {
    async fn check(&self) -> Result<(), WarehouseError> {
        Ok(())
    }

    async fn insert(
        &self,
        table: Table,
        token: &str,
        rows: &[Value],
    ) -> Result<(), WarehouseError> {
        if self.0.refuse.load(Ordering::SeqCst) {
            return Err(WarehouseError::Refused(403));
        }
        let meanwhile = self.0.meanwhile.lock().unwrap().take();
        if let Some((db, what)) = meanwhile {
            let mut tx = db.begin().await.unwrap();
            match what {
                Meanwhile::Deleted => {
                    assert!(tx.delete_warehouse("default", "clickhouse").await.unwrap());
                }
                Meanwhile::Blocked => {
                    assert!(tx.set_blocked("default", true).await.unwrap());
                }
                Meanwhile::Changed => {
                    let changed = WarehouseSettings {
                        id: uuid::Uuid::new_v4(),
                        organization: "default",
                        kind: "clickhouse",
                        settings: "{}",
                        secret: "another",
                        first_day: "2027-01-01",
                    };
                    tx.save_warehouse(&changed).await.unwrap();
                }
            }
            tx.commit().await.unwrap();
        }
        let mut sent = self.0.rows.lock().unwrap();
        sent.extend(rows.iter().map(|row| (table, token.to_owned(), row.clone())));
        Ok(())
    }
}

struct Fake(Arc<Sent>);

impl Connect for Fake {
    fn open(&self, _: &WarehouseRecord) -> Result<Box<dyn Warehouse>, WarehouseError> {
        Ok(Box::new(FakeWarehouse(self.0.clone())))
    }
}

fn settings_again(url: &str) -> Value {
    json!({"url": url, "database": "default", "username": "biatec",
        "password": "test-only-password"})
}

/// Each finished day is sent once, and only the organization's own data. The secret never
/// comes out. With `CLICKHOUSE_URL` also to a real ClickHouse, with the tables of the docs.
#[tokio::test]
async fn the_data_of_a_day_reaches_the_warehouse() {
    let (mut test, operator) = Test::new().await;
    test.app.webhook_targets = Targets { private: true };
    test.app.warehouses = Arc::new(biatec_control_plane::warehouse::Http {
        google: Default::default(),
        targets: test.app.webhook_targets,
    });
    test.router = api::router(test.app.clone());
    test.ok(&operator, "POST", "/projects", json!({"key": "web", "name": "Web"})).await;
    furnish(&test, &operator, "web").await;
    let start = "/projects/web/experiments/secret-experiment/start";
    test.ok(&operator, "POST", start, json!({})).await;
    let acme = stranger(&test, &operator, "acme").await;
    let key = json!({"environment": "development", "name": "edge"});
    let key = test.ok(&operator, "POST", "/edge-keys", key).await["key"].clone();
    test.app.hub.refresh().await.unwrap();
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let now = SystemClock.unix_ms();
    let mut batch =
        ReportEventsRequest { batch_id: uuid::Uuid::new_v4().to_string(), ..Default::default() };
    batch.exposures.push(Exposure {
        experiment_id: test.experiment(&operator, "web").await,
        unit: "u1".into(),
        variant: "on".into(),
        timestamp_ms: now,
    });
    for project in ["web", "acme.web"] {
        batch.metrics.push(MetricEvent {
            project: project.into(),
            name: "buy".into(),
            unit: format!("unit of {project}"),
            value: 2.5,
            timestamp_ms: now,
            fields_json: r#"{"currency":"EUR"}"#.into(),
        });
    }
    batch.evaluations.push(EvaluationCount {
        project: "web".into(),
        flag_key: "secret-flag".into(),
        variant: "on".into(),
        count: 7,
    });
    let mut request = tonic::Request::new(batch);
    let bearer = format!("Bearer {}", key.as_str().unwrap()).parse().unwrap();
    request.metadata_mut().insert("authorization", bearer);
    sync.report_events(request).await.unwrap();

    let address = std::env::var("CLICKHOUSE_URL").ok();
    let url = address.clone().unwrap_or_else(|| "http://127.0.0.1:8123".into());
    let settings = json!({"url": url, "database": "default", "username": "biatec",
        "password": "test-only-password"});
    let none = json!({});
    let path = "/warehouses/clickhouse";
    test.ok(&operator, "PUT", path, settings.clone()).await;
    let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
    assert_eq!(listed[0]["settings"]["username"], "biatec");
    assert!(!listed.to_string().contains("test-only-password"), "{listed}");
    // Without the password it stays, but never for another address or user.
    let mut kept = settings.clone();
    kept.as_object_mut().unwrap().remove("password");
    test.ok(&operator, "PUT", path, kept.clone()).await;
    kept["username"] = "other".into();
    test.fails(&operator, "PUT", path, kept, "invalid").await;
    // Others than the operator reach only public addresses, with TLS.
    test.fails(&acme, "PUT", path, settings, "invalid").await;
    assert_eq!(test.ok(&acme, "GET", "/warehouses", none.clone()).await, json!([]));
    test.fails(&acme, "POST", "/warehouses/clickhouse/test", none.clone(), "not_found").await;
    test.fails(&acme, "DELETE", path, none.clone(), "not_found").await;

    // Today is not finished: nothing of it is sent.
    let sent = Arc::new(Sent::default());
    let exporter = |connect: Arc<dyn Connect>, days: i64| Exporter {
        db: test.app.db.clone(),
        connect,
        clock: Arc::new(At((now / 86_400_000 + days) * 86_400_000 + 7_200_000)),
    };
    let fake = || Arc::new(Fake(sent.clone()));
    exporter(fake(), 0).export().await.unwrap();
    assert!(sent.rows.lock().unwrap().is_empty());
    // A refusal is noted, and the day is sent the next time.
    sent.refuse.store(true, Ordering::SeqCst);
    exporter(fake(), 1).export().await.unwrap();
    let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
    assert!(listed[0]["problem"].as_str().unwrap().contains("403"), "{listed}");
    sent.refuse.store(false, Ordering::SeqCst);
    // Not at once, but some hours later.
    exporter(fake(), 1).export().await.unwrap();
    assert!(sent.rows.lock().unwrap().is_empty());
    exporter(fake(), 2).export().await.unwrap();
    exporter(fake(), 2).export().await.unwrap();
    let rows = sent.rows.lock().unwrap().clone();
    let of = |table: Table| {
        rows.iter().filter(|r| r.0 == table).map(|r| r.2.clone()).collect::<Vec<_>>()
    };
    let exposures = of(Table::Exposures);
    assert_eq!(exposures.len(), 1, "{rows:?}");
    assert_eq!(
        (&exposures[0]["experiment"], &exposures[0]["flag"], &exposures[0]["variant"]),
        (&json!("secret-experiment"), &json!("secret-flag"), &json!("on"))
    );
    let events = of(Table::Events);
    assert_eq!(events.len(), 1, "{rows:?}");
    assert_eq!((&events[0]["unit"], &events[0]["value"]), (&json!("unit of web"), &json!(2.5)));
    assert_eq!(of(Table::Evaluations)[0]["count"], 7);
    let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
    assert_eq!(listed[0]["problem"], "");
    // Rows that differ are never taken for those sent before.
    let token = &rows.iter().find(|r| r.0 == Table::Events).unwrap().1;
    let hash = biatec_proto::sha256(Value::from(events.clone()).to_string());
    let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    assert!(token.ends_with(&hash), "{token}");

    // The first day of a new warehouse is not lost while sending fails until the next.
    test.ok(&operator, "DELETE", path, none.clone()).await;
    test.ok(&operator, "PUT", path, settings_again(&url)).await;
    sent.rows.lock().unwrap().clear();
    sent.refuse.store(true, Ordering::SeqCst);
    exporter(fake(), 1).export().await.unwrap();
    // The refused day is not shown as sent: only the empty one before it.
    let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
    let yesterday = biatec_control_plane::billing::day(
        biatec_control_plane::billing::today(&SystemClock).previous_day().unwrap(),
    );
    assert_eq!(listed[0]["exported_through"], yesterday.as_str());
    sent.refuse.store(false, Ordering::SeqCst);
    // A correction while sending fails keeps the days that wait.
    let mut moved = settings_again(&url);
    moved["database"] = "elsewhere".into();
    // Also a second one, after the first has cleared what went wrong.
    let waiting = "update warehouses set exported_through = '2000-01-01'";
    test.direct.run(waiting).await.unwrap();
    for settings in [moved.clone(), settings_again(&url)] {
        test.ok(&operator, "PUT", path, settings).await;
        let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
        assert_eq!(listed[0]["exported_through"], "2000-01-01");
    }
    let restored = format!("update warehouses set exported_through = '{yesterday}'");
    test.direct.run(&restored).await.unwrap();
    exporter(fake(), 2).export().await.unwrap();
    assert!(sent.rows.lock().unwrap().iter().any(|r| r.0 == Table::Exposures));
    // Another place than one that works starts anew, the same place keeps what was sent.
    let through =
        test.ok(&operator, "GET", "/warehouses", none.clone()).await[0]["exported_through"].clone();
    test.ok(&operator, "PUT", path, settings_again(&url)).await;
    let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
    assert_eq!(listed[0]["exported_through"], through);
    test.ok(&operator, "PUT", path, moved).await;
    let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
    assert_eq!(listed[0]["exported_through"], "");

    // Nothing more goes to a warehouse that is changed, deleted or blocked meanwhile.
    for what in [Meanwhile::Changed, Meanwhile::Blocked, Meanwhile::Deleted] {
        test.ok(&operator, "DELETE", path, none.clone()).await;
        test.ok(&operator, "PUT", path, settings_again(&url)).await;
        sent.rows.lock().unwrap().clear();
        *sent.meanwhile.lock().unwrap() = Some((test.app.db.clone(), what));
        exporter(fake(), 1).export().await.unwrap();
        let rows = sent.rows.lock().unwrap().clone();
        assert!(!rows.is_empty() && rows.iter().all(|r| r.0 == Table::Exposures), "{rows:?}");
        let stored = test.app.db.warehouses().await.unwrap();
        assert_eq!(stored.is_empty(), what == Meanwhile::Deleted);
        let mut tx = test.app.db.begin().await.unwrap();
        tx.set_blocked("default", false).await.unwrap();
        tx.commit().await.unwrap();
    }
    test.ok(&operator, "PUT", path, settings_again(&url)).await;
    // The log tells where the data goes, and never the password.
    let log = test.ok(&operator, "GET", "/audit", none.clone()).await.to_string();
    assert!(log.contains("warehouse.save") && log.contains(&url), "{log}");
    assert!(!log.contains("test-only-password"), "{log}");

    if address.is_some() {
        // As the program does when it starts.
        let _ = biatec_control_plane::tls_provider().install_default();
        let server = reqwest::Client::new();
        let run = async |query: &str| {
            let request = server
                .post(&url)
                .header("X-ClickHouse-User", "biatec")
                .header("X-ClickHouse-Key", "test-only-password")
                .body(query.to_owned());
            let answer = request.send().await.unwrap();
            let ok = answer.status().is_success();
            let text = answer.text().await.unwrap();
            assert!(ok, "{query}: {text}");
            text.trim().to_owned()
        };
        for table in Table::ALL {
            run(&format!("DROP TABLE IF EXISTS {}", table.name())).await;
        }
        let test_path = "/warehouses/clickhouse/test";
        test.fails(&operator, "POST", test_path, none.clone(), "conflict").await;
        let ddl = include_str!("../../../docs/warehouses/clickhouse.sql");
        let ddl: String =
            ddl.lines().filter(|l| !l.starts_with("--")).collect::<Vec<_>>().join("\n");
        for statement in ddl.split(';').filter(|s| !s.trim().is_empty()) {
            run(statement).await;
        }
        test.ok(&operator, "POST", test_path, none.clone()).await;
        // A column that is missing is found before anything is sent.
        run("ALTER TABLE biatec_events DROP COLUMN value").await;
        test.fails(&operator, "POST", test_path, none.clone(), "conflict").await;
        run("ALTER TABLE biatec_events ADD COLUMN value Float64 AFTER unit").await;
        test.ok(&operator, "POST", test_path, none.clone()).await;
        // Stricter types than those of the documentation do not stop it.
        run("ALTER TABLE biatec_evaluations MODIFY COLUMN environment Enum8('development' = 1)")
            .await;
        test.ok(&operator, "POST", test_path, none.clone()).await;
        run("ALTER TABLE biatec_evaluations MODIFY COLUMN environment String").await;
        let real = || {
            Arc::new(biatec_control_plane::warehouse::Http {
                google: Default::default(),
                targets: Targets { private: true },
            })
        };
        // Entered again it starts anew, and the same batches arrive twice.
        for _ in 0..2 {
            test.ok(&operator, "DELETE", path, none.clone()).await;
            test.ok(&operator, "PUT", path, settings_again(&url)).await;
            exporter(real(), 1).export().await.unwrap();
            let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
            assert_eq!(listed[0]["problem"], "", "{listed}");
        }
        let count = "SELECT count() FROM biatec_events WHERE unit = 'unit of web' AND value = 2.5";
        assert_eq!(run("SELECT count() FROM biatec_exposures").await, "1");
        assert_eq!(run("SELECT sum(count) FROM biatec_evaluations").await, "7");
        // The view of the documentation shows one row for a unit that was sent twice.
        run("INSERT INTO biatec_exposures SELECT project, environment, experiment, experiment_id, flag, unit, 'off', true, at FROM biatec_exposures").await;
        let once = "SELECT count(), any(variant), any(multiple) FROM biatec_exposures_once";
        assert_eq!(run(once).await.split('\t').nth(2), Some("true"));
        assert_eq!(run("SELECT count() FROM biatec_exposures_once").await, "1");
        assert_eq!(run(count).await, "1");
        let fields = "SELECT DISTINCT fields FROM biatec_events WHERE unit = 'unit of web'";
        assert_eq!(run(fields).await, r#"{"currency":"EUR"}"#);
        // A table that was created before events had custom fields keeps working.
        run("ALTER TABLE biatec_events DROP COLUMN fields").await;
        test.ok(&operator, "DELETE", path, none.clone()).await;
        test.ok(&operator, "PUT", path, settings_again(&url)).await;
        exporter(real(), 1).export().await.unwrap();
        let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
        assert_eq!(listed[0]["problem"], "", "{listed}");
        run("ALTER TABLE biatec_events ADD COLUMN fields String").await;
    }
    test.ok(&operator, "DELETE", path, none.clone()).await;
    test.fails(&operator, "DELETE", path, none, "not_found").await;
}

/// What the fake Google was asked, and what it answers to inserts.
#[derive(Default)]
struct FakeGoogle {
    tokens: std::sync::atomic::AtomicUsize,
    inserted: std::sync::Mutex<Vec<(String, Value)>>,
    refuse_rows: std::sync::atomic::AtomicBool,
}

/// Answers as the documentation of Google says, and nothing else.
async fn fake_google(public_key: Vec<u8>) -> (Arc<FakeGoogle>, String) {
    use axum::extract::{Path, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::{get, post};
    let fake = Arc::new(FakeGoogle::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let audience = format!("{address}/token");
    let signed_in =
        move |State(fake): State<Arc<FakeGoogle>>,
              axum::Form(form): axum::Form<std::collections::HashMap<String, String>>| {
            let (audience, public_key) = (audience.clone(), public_key.clone());
            async move {
                assert_eq!(form["grant_type"], "urn:ietf:params:oauth:grant-type:jwt-bearer");
                let mut rules = jsonwebtoken::Validation::new(jsonwebtoken::Algorithm::RS256);
                rules.set_audience(&[audience]);
                rules.set_issuer(&["export@acme.iam.gserviceaccount.com"]);
                let key = jsonwebtoken::DecodingKey::from_rsa_pem(&public_key).unwrap();
                let claims = jsonwebtoken::decode::<Value>(&form["assertion"], &key, &rules);
                let claims = claims.unwrap().claims;
                assert_eq!(claims["scope"], "https://www.googleapis.com/auth/bigquery");
                let lasts = claims["exp"].as_i64().unwrap() - claims["iat"].as_i64().unwrap();
                assert!(lasts <= 3600);
                fake.tokens.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({"access_token": "granted", "expires_in": 3600,
                "token_type": "Bearer"}))
            }
        };
    let bearer = |headers: &HeaderMap| assert_eq!(headers["authorization"], "Bearer granted");
    let looked = move |headers: HeaderMap, Path((project, table)): Path<(String, String)>| async move {
        bearer(&headers);
        assert_eq!(project, "acme-data");
        let table = Table::ALL.into_iter().find(|known| known.name() == table);
        match table {
            Some(table) => {
                let columns = table.columns().iter().chain(&["row_id", "sent_at"]);
                let fields: Vec<Value> = columns.map(|name| json!({ "name": name })).collect();
                Ok(axum::Json(json!({ "schema": { "fields": fields } })))
            }
            None => Err(StatusCode::NOT_FOUND),
        }
    };
    let insert = move |State(fake): State<Arc<FakeGoogle>>,
                       headers: HeaderMap,
                       Path((_, table)): Path<(String, String)>,
                       axum::Json(body): axum::Json<Value>| async move {
        bearer(&headers);
        if fake.refuse_rows.load(Ordering::SeqCst) {
            return axum::Json(json!({"insertErrors": [{"index": 0, "errors": []}]}));
        }
        let rows = body["rows"].as_array().unwrap();
        let mut inserted = fake.inserted.lock().unwrap();
        inserted.extend(rows.iter().map(|row| (table.clone(), row.clone())));
        axum::Json(json!({"kind": "bigquery#tableDataInsertAllResponse"}))
    };
    let tables = "/bigquery/v2/projects/{project}/datasets/analytics/tables/{table}";
    let router = axum::Router::new()
        .route("/token", post(signed_in))
        .route(tables, get(looked))
        .route(&format!("{tables}/insertAll"), post(insert))
        .with_state(fake.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (fake, address)
}

/// The fake has the formats of the documentation. The program never met the real service.
#[tokio::test]
async fn the_data_of_a_day_reaches_bigquery() {
    use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey, LineEnding};
    let private = rsa::RsaPrivateKey::new(&mut rand_of_rsa::thread_rng(), 2048).unwrap();
    let public = private.to_public_key().to_public_key_pem(LineEnding::LF).unwrap();
    let private = private.to_pkcs8_pem(LineEnding::LF).unwrap().to_string();
    let _ = biatec_control_plane::tls_provider().install_default();
    let (fake, address) = fake_google(public.into_bytes()).await;
    let google = biatec_control_plane::warehouse::Google {
        api: address.clone(),
        token: format!("{address}/token"),
    };
    let (mut test, operator) = Test::new().await;
    let http =
        Arc::new(biatec_control_plane::warehouse::Http { targets: Targets::default(), google });
    test.app.warehouses = http.clone();
    test.router = api::router(test.app.clone());
    test.ok(&operator, "POST", "/projects", json!({"key": "web", "name": "Web"})).await;
    furnish(&test, &operator, "web").await;
    let key = json!({"environment": "development", "name": "edge"});
    let key = test.ok(&operator, "POST", "/edge-keys", key).await["key"].clone();
    test.app.hub.refresh().await.unwrap();
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let mut batch =
        ReportEventsRequest { batch_id: uuid::Uuid::new_v4().to_string(), ..Default::default() };
    let now = SystemClock.unix_ms();
    batch.metrics.push(MetricEvent {
        project: "web".into(),
        name: "buy".into(),
        unit: "u1".into(),
        value: 2.5,
        timestamp_ms: now,
        fields_json: r#"{"currency":"EUR"}"#.into(),
    });
    let mut request = tonic::Request::new(batch);
    let bearer = format!("Bearer {}", key.as_str().unwrap()).parse().unwrap();
    request.metadata_mut().insert("authorization", bearer);
    sync.report_events(request).await.unwrap();

    // Addresses that a key file names are not used.
    let file = json!({"type": "service_account", "project_id": "acme-data",
        "client_email": "export@acme.iam.gserviceaccount.com", "private_key": private,
        "token_uri": "https://evil.example.com/token"})
    .to_string();
    let path = "/warehouses/bigquery";
    let none = json!({});
    for (body, field) in [
        (json!({"dataset": "analytics"}), "key"),
        (json!({"key": file, "dataset": "analytics", "url": "https://x"}), "url"),
        (json!({"dataset": "analytics", "key": "{}"}), "key"),
        (json!({"key": file}), "dataset"),
        (json!({"key": file, "dataset": "analytics", "project": "../x"}), "project"),
        (json!({"key": file, "dataset": "a/b"}), "dataset"),
    ] {
        let (_, refused) = test.call(&operator, "PUT", path, body).await;
        assert_eq!(refused["error"]["code"], "invalid", "{refused}");
        assert!(refused.to_string().contains(field), "{refused}");
    }
    test.ok(&operator, "PUT", path, json!({"key": file, "dataset": "analytics"})).await;
    // Without the key it stays.
    let kept = json!({"dataset": "analytics"});
    test.ok(&operator, "PUT", path, kept).await;
    let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
    assert_eq!(listed[0]["settings"]["project"], "acme-data");
    assert_eq!(listed[0]["settings"]["key_project"], "acme-data");
    let log = test.ok(&operator, "GET", "/audit", none.clone()).await;
    for shown in [listed.to_string(), log.to_string()] {
        assert!(!shown.contains("PRIVATE KEY"), "{shown}");
    }
    let check = "/warehouses/bigquery/test";
    test.ok(&operator, "POST", check, none.clone()).await;

    let exporter = Exporter {
        db: test.app.db.clone(),
        connect: http,
        clock: Arc::new(At((now / 86_400_000 + 1) * 86_400_000 + 7_200_000)),
    };
    // Refused rows come with the status of success.
    fake.refuse_rows.store(true, Ordering::SeqCst);
    exporter.export().await.unwrap();
    let listed = test.ok(&operator, "GET", "/warehouses", none.clone()).await;
    assert!(listed[0]["problem"].as_str().unwrap().contains("rows"), "{listed}");
    fake.refuse_rows.store(false, Ordering::SeqCst);
    let tokens = fake.tokens.load(Ordering::SeqCst);
    let later = Exporter {
        clock: Arc::new(At((now / 86_400_000 + 1) * 86_400_000 + 20 * 3_600_000)),
        ..exporter
    };
    later.export().await.unwrap();
    let listed = test.ok(&operator, "GET", "/warehouses", none).await;
    assert_eq!(listed[0]["problem"], "", "{listed}");
    // Signed in once for the day.
    assert_eq!(fake.tokens.load(Ordering::SeqCst), tokens + 1);
    let inserted = fake.inserted.lock().unwrap().clone();
    assert_eq!(inserted.len(), 1, "{inserted:?}");
    let (table, row) = &inserted[0];
    assert_eq!((table.as_str(), &row["json"]["value"]), ("biatec_events", &json!(2.5)));
    // As text, which a column STRING takes.
    assert_eq!(row["json"]["fields"], r#"{"currency":"EUR"}"#);
    assert_eq!(row["json"]["row_id"].as_str().unwrap().len(), 32);
    assert!(row["json"]["sent_at"].is_i64());
    // Google documents no `T` and no offset for streaming inserts.
    let at = row["json"]["at"].as_str().unwrap();
    assert!(at.len() >= 19 && at.as_bytes()[10] == b' ' && !at.contains('+'), "{at}");
    assert_eq!(row["insertId"].as_str().unwrap().len(), 32);
}

/// The hosted service stores a limited number of events for each project.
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
    let id = test.experiment(&acme, "acme.web").await;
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
                fields_json: String::new(),
            });
        }
        let mut request = tonic::Request::new(batch);
        let bearer = format!("Bearer {}", key.as_str().unwrap()).parse().unwrap();
        request.metadata_mut().insert("authorization", bearer);
        sync.report_events(request).await.unwrap();
        (
            test.direct.number("select count(*) from exposures").await,
            test.direct.number("select count(*) from metric_events").await,
            test.direct.number("select sum(count) from stored_events").await,
        )
    };
    assert_eq!(report(0..10).await, (10, 10, 20));
    // A repeated exposure adds no row.
    assert_eq!(report(0..10).await, (10, 20, 30));
    // The clock of an edge can be slow, and a new project can have an old key.
    test.direct.run("insert into erasures (project) values ('acme.web')").await.unwrap();
    setup::erase(&*test.app.db).await.unwrap();
    test.direct.run("update metric_events set at = '2020-01-01'").await.unwrap();
    assert_eq!(report(0..5).await, (10, 5, 35));
    test.direct.run("update metric_events set at = '2020-01-01'").await.unwrap();
    setup::erase(&*test.app.db).await.unwrap();
    assert_eq!(report(5..10).await, (10, 10, 40), "nothing new was deleted");
    test.direct.run("update stored_events set count = 19990").await.unwrap();
    assert_eq!(report(10..14).await, (14, 14, 19_998));
    assert_eq!(report(14..20).await, (16, 14, 20_000));
    // Units that are stored already need no room.
    test.direct.run("update stored_events set count = 19998").await.unwrap();
    assert_eq!(report(0..18).await, (18, 14, 20_000));
    // Creating the project again does not start from zero.
    test.ok(&acme, "DELETE", "/projects/acme.web", json!({})).await;
    let counted = "select count from stored_events where project = 'acme.web'";
    assert_eq!(test.direct.number(counted).await, 20_000);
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
        let id = test.experiment(&user, &project).await;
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
                fields_json: String::new(),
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
    assert_eq!(test.direct.number("select sum(count) from stored_events").await, 80);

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
    let open = test.propose("bob.web", 1).await[0];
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
    assert_eq!(test.everything("bob").await, test.everything("never").await);
    setup::erase(&*test.app.db).await.unwrap();
    let left = "select distinct project from metric_events
         union select distinct coalesce(e.project, 'none')
         from exposures x left join experiments e on e.id = x.experiment";
    assert_eq!(test.direct.texts(left).await, ["acme.web"]);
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
    let update = format!("update flag_configs set config = '{}' where flag = 'f'", config(10));
    assert_eq!(test.direct.run(&update).await.unwrap(), 1);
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
    test.fill_audit(1_000, "x", Some("change")).await;
    // Neither what is always allowed nor other urgent proposals use up the reserve.
    test.fill_audit(300, "flag.archive", None).await;
    test.fill_audit(199, "x", Some("urgent")).await;
    // As many proposals as can be open.
    test.propose("acme.web", 50).await;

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
    let usage = NewUsage {
        project: "acme.web".into(),
        flag: "secret-flag".into(),
        variant: "on".into(),
        count: 3,
    };
    let mut report = test.app.db.report().await.unwrap();
    report.add_usage("staging", &[usage]).await.unwrap();
    report.commit().await.unwrap();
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
            "status": "open", "author_id": author, "person": author, "author": "acme (local)", "reviewer": null,
            "comment": "", "created_at": "time", "resolved_at": null, "apply_at": null, "series": null})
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

/// Keeps the messages, and gives these answers.
#[derive(Default)]
struct Receiver {
    messages: std::sync::Mutex<Vec<Received>>,
    answers: std::sync::Mutex<Vec<Answer>>,
}

struct Received {
    url: String,
    id: String,
    signed: (i64, String),
    body: Value,
}

#[async_trait]
impl Sender for Receiver {
    async fn send(&self, message: &Delivery) -> Answer {
        self.messages.lock().unwrap().push(Received {
            url: message.url.clone(),
            id: message.id.clone(),
            signed: (message.timestamp, message.signature.clone()),
            body: serde_json::from_str(&message.body).unwrap(),
        });
        let ok = Answer::Status { status: 204, retry_after: None };
        self.answers.lock().unwrap().pop().unwrap_or(ok)
    }
}

impl Test {
    fn post(&self) -> (Post, Arc<Receiver>) {
        let sender = Arc::new(Receiver::default());
        let (db, clock) = (self.app.db.clone(), self.app.clock.clone());
        (Post { db, sender: sender.clone(), clock }, sender)
    }

    /// The address, and the event with what has changed, of everything that is due.
    async fn heard(&self) -> Vec<(String, String)> {
        let (post, receiver) = self.post();
        // The clock of the database can go back a little, and then nothing is due for a moment.
        let waiting = "select count(*) from webhook_deliveries where next_at is not null";
        let end = Instant::now() + Duration::from_secs(20);
        while post.send_one().await.unwrap() || self.direct.number(waiting).await > 0 {
            assert!(Instant::now() < end, "messages are still waiting");
        }
        let messages = std::mem::take(&mut *receiver.messages.lock().unwrap());
        let heard = messages.into_iter().map(|message| {
            let (event, target) = (&message.body["type"], &message.body["data"]["target"]);
            (message.url, format!("{} {}", event.as_str().unwrap(), target.as_str().unwrap()))
        });
        heard.collect()
    }

    async fn webhook(&self, user: &User, settings: Value) -> String {
        let made = self.ok(user, "POST", "/webhooks", settings).await;
        made["id"].as_str().unwrap().to_owned()
    }
}

#[tokio::test]
async fn webhooks_hear_about_the_changes_that_they_want() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let other = stranger(&test, &operator, "other").await;
    let project = json!({"key": "api", "name": "x"});
    test.ok(&acme, "POST", "/projects", project).await;
    let url = |name: &str| format!("https://{name}.example.com/hook");
    let hook = |name: &str, settings: Value| {
        let mut all = json!({"name": name, "url": url(name)});
        all.as_object_mut().unwrap().extend(settings.as_object().unwrap().clone());
        all
    };
    test.webhook(&acme, hook("flags", json!({"events": ["flag"]}))).await;
    test.webhook(&acme, hook("web", json!({"projects": ["acme.web"]}))).await;
    test.webhook(&other, hook("other", json!({"events": ["flag"]}))).await;
    let flag = json!({"key": "a", "type": "boolean"});
    test.ok(&acme, "POST", "/projects/acme.web/flags", flag).await;
    let flag = json!({"key": "b", "type": "boolean"});
    test.ok(&acme, "POST", "/projects/acme.api/flags", flag).await;
    test.ok(&acme, "PATCH", "/projects/acme.web", json!({"name": "y"})).await;
    // Nothing was changed.
    let wrong = json!({"key": "a", "type": "boolean"});
    test.fails(&acme, "POST", "/projects/acme.web/flags", wrong, "conflict").await;

    let mut heard = test.heard().await;
    heard.sort();
    let expected = [
        ("flags", "flag.create a"),
        ("flags", "flag.create b"),
        ("web", "flag.create a"),
        ("web", "project.update acme.web"),
    ];
    assert_eq!(heard, expected.map(|(name, what)| (url(name), what.to_owned())));
    assert!(test.heard().await.is_empty(), "only once");
}

/// Whoever hears that somebody got access also hears when it ends.
#[tokio::test]
async fn webhooks_of_a_project_hear_about_revoked_access() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let id = |made: Value| made["id"].as_str().unwrap().to_owned();
    let hook = json!({"name": "x", "url": "https://example.com", "projects": ["acme.web"]});
    test.webhook(&acme, hook).await;
    let token = json!({"name": "ci", "role": "viewer", "project": "acme.web"});
    let token = id(test.ok(&acme, "POST", "/tokens", token).await);
    let invitation = json!({"role": "viewer", "project": "acme.web"});
    let invitation = id(test.ok(&acme, "POST", "/invitations", invitation).await);
    let person = test.ok(&acme, "GET", "/auth/me", json!({})).await["id"].clone();
    let person = person.as_str().unwrap().trim_start_matches("user:");
    let role = json!({"user_id": person, "role": "viewer", "project": "acme.web"});
    let role = id(test.ok(&acme, "POST", "/role-bindings", role).await);
    for (list, id) in [("tokens", &token), ("invitations", &invitation), ("role-bindings", &role)] {
        test.ok(&acme, "DELETE", &format!("/{list}/{id}"), json!({})).await;
    }
    let heard = test.heard().await.into_iter().map(|(_, what)| what);
    let kinds: Vec<_> = heard.map(|what| what.split(' ').next().unwrap().to_owned()).collect();
    let expected = [
        "token.create",
        "invitation.create",
        "role_binding.create",
        "token.revoke",
        "invitation.revoke",
        "role_binding.delete",
    ];
    assert_eq!(kinds, expected);

    // The settings can be saved again after the project is gone.
    test.ok(&acme, "DELETE", "/projects/acme.web", json!({})).await;
    let stored = test.ok(&acme, "GET", "/webhooks", json!({})).await[0].clone();
    let path = format!("/webhooks/{}", stored["id"].as_str().unwrap());
    let same = json!({"name": "y", "projects": stored["projects"]});
    test.ok(&acme, "PATCH", &path, same).await;
    let unknown = json!({"projects": ["acme.web", "acme.unknown"]});
    test.fails(&acme, "PATCH", &path, unknown, "not_found").await;
}

#[tokio::test]
async fn a_message_is_sent_until_it_arrives() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let settings = json!({"name": "chat", "url": "https://example.com/secret-path"});
    let made = test.ok(&acme, "POST", "/webhooks", settings).await;
    let (id, secret) = (made["id"].as_str().unwrap(), made["secret"].as_str().unwrap());
    let messages = format!("/webhooks/{id}/deliveries");
    test.ok(&acme, "POST", &format!("/webhooks/{id}/test"), json!({})).await;

    let (post, receiver) = test.post();
    receiver.answers.lock().unwrap().push(Answer::Failed(Problem::Connection));
    // The webhook hears about itself too.
    test.direct.run("delete from webhook_deliveries where event <> 'webhook.test'").await.unwrap();
    assert!(post.send_one().await.unwrap());
    assert!(!post.send_one().await.unwrap(), "not again at once");
    let list = test.ok(&acme, "GET", &messages, json!({})).await;
    assert_eq!((&list[0]["attempts"], &list[0]["delivered"]), (&json!(1), &json!(false)));
    assert_eq!((&list[0]["problem"], &list[0]["status"]), (&json!("connection"), &Value::Null));
    assert!(list[0]["next_at"].is_string() && list[0]["sent_at"].is_string());
    let failing = test.ok(&acme, "GET", "/webhooks", json!({})).await;
    assert!(failing[0]["failing_since"].is_string());

    let due = "update webhook_deliveries set next_at = created_at";
    let free = "update webhooks set free_at = created_at";
    test.direct.run(due).await.unwrap();
    test.direct.run(free).await.unwrap();
    assert!(post.send_one().await.unwrap() && !post.send_one().await.unwrap());
    let list = test.ok(&acme, "GET", &messages, json!({})).await;
    assert_eq!((&list[0]["attempts"], &list[0]["status"]), (&json!(2), &json!(204)));
    assert_eq!((&list[0]["delivered"], &list[0]["next_at"]), (&json!(true), &Value::Null));

    let received = std::mem::take(&mut *receiver.messages.lock().unwrap());
    assert_eq!(received.len(), 2);
    assert_eq!((&received[0].id, &received[0].body), (&received[1].id, &received[1].body));
    assert_eq!(received[0].body["data"]["organization"], "acme");
    assert!(received.iter().all(|message| message.signed.1.starts_with("v1,")));
    assert!((SystemClock.unix() - received[1].signed.0).abs() < 60);
    // The secret is shown once, and the log does not have the address.
    let shown = test.ok(&acme, "GET", "/webhooks", json!({})).await;
    assert!(shown[0]["failing_since"].is_null() && !shown.to_string().contains(secret));
    let log = test.ok(&acme, "GET", "/audit", json!({})).await.to_string();
    assert!(log.contains("webhook.create") && log.contains("example.com"));
    assert!(!log.contains("secret-path") && !log.contains(secret));
}

#[tokio::test]
async fn a_webhook_that_does_not_work_is_turned_off() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let settings = |name: &str| json!({"name": name, "url": "https://example.com"});
    let id = test.webhook(&acme, settings("gone")).await;
    let ask = format!("/webhooks/{id}/test");
    test.ok(&acme, "POST", &ask, json!({})).await;
    test.ok(&acme, "POST", &ask, json!({})).await;
    let (post, receiver) = test.post();
    let answer = |status| Answer::Status { status, retry_after: None };
    receiver.answers.lock().unwrap().push(answer(410));
    assert!(post.send_one().await.unwrap() && !post.send_one().await.unwrap());
    let enabled =
        async || test.ok(&acme, "GET", "/webhooks", json!({})).await[0]["enabled"].clone();
    assert_eq!(enabled().await, json!(false));
    let waiting = "select count(*) from webhook_deliveries where next_at is not null";
    assert_eq!(test.direct.number(waiting).await, 0);
    // Also with nothing else waiting it says when it failed, for the operator's alert.
    let since = test.ok(&acme, "GET", "/webhooks", json!({})).await[0]["failing_since"].clone();
    assert!(since.is_string(), "{since}");
    let log = test.ok(&acme, "GET", "/audit?limit=1", json!({})).await;
    assert_eq!(
        (&log[0]["action"], &log[0]["actor"]),
        (&json!("webhook.disable"), &json!("system"))
    );
    test.fails(&acme, "POST", &ask, json!({}), "conflict").await;

    // After days without a success.
    let path = format!("/webhooks/{id}");
    test.ok(&acme, "PATCH", &path, json!({"enabled": true})).await;
    test.direct.run("delete from webhook_deliveries").await.unwrap();
    test.ok(&acme, "POST", &ask, json!({})).await;
    let long_ago = "update webhooks set failures = 10, failing_since = '2020-01-01 00:00:00'";
    test.direct.run(long_ago).await.unwrap();
    receiver.answers.lock().unwrap().push(answer(500));
    assert!(post.send_one().await.unwrap());
    assert_eq!(enabled().await, json!(false));

    // What waits is not sent any more, also not later.
    test.ok(&acme, "PATCH", &path, json!({"enabled": true})).await;
    test.ok(&acme, "POST", &ask, json!({})).await;
    test.ok(&acme, "PATCH", &path, json!({"enabled": false})).await;
    test.ok(&acme, "PATCH", &path, json!({"enabled": true, "events": ["token"]})).await;
    assert!(test.heard().await.is_empty());
    let log = test.ok(&acme, "GET", "/audit?limit=1", json!({})).await;
    assert_eq!(log[0]["after"]["url_changed"], false);
    let url = json!({"url": "https://example.com/other"});
    test.ok(&acme, "PATCH", &path, url).await;
    let log = test.ok(&acme, "GET", "/audit?limit=1", json!({})).await;
    assert_eq!(log[0]["after"]["url_changed"], true);
    assert_eq!(log[0]["before"]["host"], log[0]["after"]["host"]);
    // A change that ended only after the webhook was turned off.
    test.ok(&acme, "PATCH", &path, json!({"enabled": false})).await;
    test.direct.run("update webhook_deliveries set next_at = created_at").await.unwrap();
    test.ok(&acme, "PATCH", &path, json!({"enabled": true})).await;
    assert!(test.heard().await.is_empty());

    // Turning it off works also at the limit of a day.
    test.fill_audit(1000, "flag.update", Some("change")).await;
    test.fails(&acme, "PATCH", &path, json!({"enabled": false, "name": "y"}), "conflict").await;
    test.ok(&acme, "PATCH", &path, json!({"enabled": false})).await;
    test.ok(&acme, "DELETE", &path, json!({})).await;
    assert_eq!(test.direct.number("select count(*) from webhook_deliveries").await, 0);
}

#[tokio::test]
async fn webhooks_belong_to_administrators() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let hook = |url: &str| json!({"name": "x", "url": url});
    let private = hook("https://169.254.169.254/latest");
    test.fails(&acme, "POST", "/webhooks", private, "invalid").await;
    test.fails(&acme, "POST", "/webhooks", hook("http://example.com"), "invalid").await;
    let unnamed = json!({"name": " ", "url": "https://example.com"});
    test.fails(&acme, "POST", "/webhooks", unnamed, "invalid").await;
    let foreign =
        json!({"name": "x", "url": "https://example.com", "projects": ["biatec-feature"]});
    test.fails(&acme, "POST", "/webhooks", foreign, "not_found").await;
    for _ in 0..5 {
        test.webhook(&acme, hook("https://example.com")).await;
    }
    test.fails(&acme, "POST", "/webhooks", hook("https://example.com"), "conflict").await;
    let editor = test.token(&acme, "editor", json!({})).await;
    let web = test.token(&acme, "admin", json!({"project": "acme.web"})).await;
    for token in [editor, web] {
        test.fails(&User(token), "GET", "/webhooks", json!({}), "forbidden").await;
    }
    // Its messages go with the organization.
    test.ok(&acme, "DELETE", "/organization", json!({"organization": "acme"})).await;
    assert_eq!(test.direct.number("select count(*) from webhook_deliveries").await, 0);
}

/// Everything in the audit log can be chosen.
#[tokio::test]
async fn every_action_has_a_category() {
    let (test, operator) = Test::new().await;
    furnish(&test, &operator, "biatec-feature").await;
    let actions = test.direct.texts("select distinct action from audit").await;
    assert!(actions.len() > 8, "{actions:?}");
    for action in actions {
        let category = action.split('.').next().unwrap();
        serde_json::from_value::<Category>(category.into()).expect(&action);
    }
}

impl Test {
    /// As an identity provider, with a token.
    async fn scim(&self, user: &User, method: &str, path: &str, body: Value) -> (u16, Value) {
        let request = Request::builder()
            .method(method)
            .uri(format!("/api/v1/scim/v2{path}").replace(' ', "%20").replace('"', "%22"))
            .header(header::AUTHORIZATION, format!("Bearer {}", user.0))
            .header(header::CONTENT_TYPE, "application/scim+json");
        let body = if body.is_null() { Body::empty() } else { Body::from(body.to_string()) };
        let response = self.router.clone().oneshot(request.body(body).unwrap()).await.unwrap();
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        if status == 204 {
            assert!(body.is_empty());
            return (status, Value::Null);
        }
        assert_eq!(headers[header::CONTENT_TYPE], "application/scim+json", "{method} {path}");
        let body: Value = serde_json::from_slice(&body).unwrap();
        if status == 201 {
            assert_eq!(body["meta"]["location"], headers[header::LOCATION].to_str().unwrap());
        }
        if status >= 400 {
            assert_eq!(body["status"], status.to_string(), "{method} {path}: {body}");
            assert_eq!(body["schemas"][0], "urn:ietf:params:scim:api:messages:2.0:Error");
        }
        (status, body)
    }

    /// Signs in with OpenID Connect. `None` when the account is disabled.
    async fn arrives(&self, id: &str, name: &str, groups: &[&str]) -> Option<User> {
        let identity = Identity {
            provider: "oidc",
            external_id: id.into(),
            former_ids: vec![format!("former {id}")],
            username: name.into(),
            display_name: name.into(),
            groups: groups.iter().map(|&group| group.into()).collect(),
        };
        self.arrives_as(identity).await
    }

    async fn arrives_as(&self, identity: Identity) -> Option<User> {
        let person = auth::register(&*self.app.db, identity).await.ok()?;
        let cookie = auth::start_session(&self.app, person).await.unwrap();
        Some(User(cookie.split(';').next().unwrap().to_owned()))
    }

    /// The account of a session. `None` when it has ended.
    async fn person(&self, user: &User) -> Option<String> {
        let (status, me) = self.call(user, "GET", "/auth/me", json!({})).await;
        let id = || me["id"].as_str().unwrap().trim_start_matches("user:").to_owned();
        (status == StatusCode::OK).then(id)
    }

    async fn provider(&self, admin: &User) -> User {
        User(self.token(admin, "admin", json!({})).await)
    }
}

fn patch_op(operations: Value) -> Value {
    json!({"schemas": ["urn:ietf:params:scim:api:messages:2.0:PatchOp"], "Operations": operations})
}

/// Somebody starts, changes their name, leaves and comes back.
#[tokio::test]
async fn an_identity_provider_manages_accounts() {
    let (test, admin) = Test::new().await;
    let entra = test.provider(&admin).await;
    let eva = json!({"schemas": ["urn:ietf:params:scim:schemas:core:2.0:User"],
        "userName": "Eva@example.com", "externalId": "e1", "active": true,
        "name": {"givenName": "Eva", "familyName": "Nová"}, "title": "ignored"});
    let (status, created) = test.scim(&entra, "POST", "/Users", eva.clone()).await;
    assert_eq!((status, &created["active"]), (201, &json!(true)), "{created}");
    assert_eq!(created["title"], Value::Null);
    let id = created["id"].as_str().unwrap().to_owned();
    let path = format!("/Users/{id}");
    assert_eq!(created["meta"]["location"], format!("{SCIM}{path}"));

    // The same person signs in, and the token does not rename the account.
    let session = test.arrives("e1", "other name", &["staff"]).await.unwrap();
    let person = test.person(&session).await.unwrap();
    let users = test.ok(&admin, "GET", "/users", json!({})).await;
    let account = users.as_array().unwrap().iter().find(|user| user["id"] == person).unwrap();
    assert_eq!(account["username"], "Eva@example.com");
    assert_eq!(
        (&account["display_name"], &account["groups"]),
        (&json!("Eva Nová"), &json!(["staff"]))
    );

    // Entra ID looks for a person like this before it creates one.
    for (filter, found) in [
        ("userName eq \"eva@EXAMPLE.com\"", 1),
        ("externalId eq \"e1\"", 1),
        ("externalId eq \"E1\"", 0),
        ("userName eq \"eva\"", 0),
        ("userName sw \"eva\" and active eq true", 1),
        ("id eq \"x\"", 0),
    ] {
        let list = test.scim(&entra, "GET", &format!("/Users?filter={filter}"), Value::Null).await;
        assert_eq!((list.0, &list.1["totalResults"]), (200, &json!(found)), "{filter}: {}", list.1);
    }
    for (body, kind) in
        [(eva.clone(), "uniqueness"), (json!({"userName": "eva@example.com"}), "uniqueness")]
    {
        let (status, body) = test.scim(&entra, "POST", "/Users", body).await;
        assert_eq!((status, body["scimType"].as_str()), (409, Some(kind)));
    }

    let before = test.direct.number("select count(*) from audit").await;
    let (status, same) = test.scim(&entra, "PUT", &path, eva.clone()).await;
    assert_eq!((status, &same["meta"]), (200, &created["meta"]));
    assert_eq!(test.direct.number("select count(*) from audit").await, before, "nothing changed");

    let leave = patch_op(json!([{"op": "Replace", "path": "active", "value": "False"},
        {"op": "Add", "path": "displayName", "value": "Eva N."}]));
    let (status, left) = test.scim(&entra, "PATCH", &path, leave).await;
    assert_eq!(
        (status, &left["active"], &left["displayName"]),
        (200, &json!(false), &json!("Eva N."))
    );
    assert_eq!(test.call(&session, "GET", "/auth/me", json!({})).await.0, StatusCode::UNAUTHORIZED);
    assert!(test.arrives("e1", "eva", &[]).await.is_none());
    let last = test.ok(&admin, "GET", "/audit?limit=1", json!({})).await[0].clone();
    assert_eq!(
        (&last["action"], &last["target"]),
        (&json!("user.update"), &json!("Eva@example.com"))
    );
    assert_eq!(last["after"], json!({"disabled": true, "changed": ["displayName"]}));
    assert_eq!(last["actor"], "assistant (token)");

    // Without `externalId`, a disabled person does not get a second account.
    let anonymous = json!({"userName": "eva2", "active": false});
    let (status, renamed) = test.scim(&entra, "PUT", &path, anonymous).await;
    assert_eq!(
        (status, &renamed["externalId"], &renamed["name"]),
        (200, &Value::Null, &Value::Null)
    );
    assert!(test.arrives("e1", "eva", &[]).await.is_none());

    assert_eq!(test.scim(&entra, "DELETE", &path, Value::Null).await.0, 204);
    for method in ["GET", "DELETE"] {
        assert_eq!(test.scim(&entra, method, &path, Value::Null).await.0, 404);
    }
    assert!(test.arrives("e1", "eva", &[]).await.is_none());
    assert_eq!(test.scim(&entra, "POST", "/Users", eva).await.0, 201);
    let again = test.arrives("e1", "eva", &[]).await.unwrap();
    assert_eq!(test.person(&again).await.unwrap(), person, "the same account");
}

/// Local accounts and those of other providers are nothing that SCIM can see or take over.
#[tokio::test]
async fn an_identity_provider_reaches_only_its_own_accounts() {
    let (mut test, admin) = Test::new().await;
    let okta = test.provider(&admin).await;
    let users = test.ok(&admin, "GET", "/users", json!({})).await;
    let local = format!("/Users/{}", users[0]["id"].as_str().unwrap());
    let off = patch_op(json!([{"op": "replace", "value": {"active": false}}]));
    assert_eq!(test.scim(&okta, "PATCH", &local, off.clone()).await.0, 404);
    assert_eq!(test.scim(&okta, "DELETE", &local, Value::Null).await.0, 404);
    // An id that was removed still belongs to the account, and the provider learns to which.
    let user = json!({"userName": "quiet", "externalId": "q"});
    let quiet = test.scim(&okta, "POST", "/Users", user).await.1["id"].clone();
    let path = format!("/Users/{}", quiet.as_str().unwrap());
    test.scim(&okta, "PUT", &path, json!({"userName": "quiet"})).await;
    let user = json!({"userName": "loud", "externalId": "q"});
    let (status, problem) = test.scim(&okta, "POST", "/Users", user).await;
    assert_eq!(status, 409);
    assert!(problem["detail"].as_str().unwrap().contains(quiet.as_str().unwrap()), "{problem}");

    let same_name = json!({"userName": " admin ", "externalId": "admin"});
    let (status, other) = test.scim(&okta, "POST", "/Users", same_name).await;
    assert_eq!(status, 201);
    assert_ne!(format!("/Users/{}", other["id"].as_str().unwrap()), local);
    test.login("admin").await;

    // Somebody who has signed in before keeps the account, also when they were known by
    // another claim.
    let old = test.arrives("former x", "xena", &[]).await.unwrap();
    let me = test.arrives("x", "xena", &[]).await.unwrap();
    let person = test.person(&me).await;
    assert!(person.is_some() && test.person(&old).await == person);
    let xena = json!({"userName": "xena@example.com", "externalId": "x", "active": false});
    assert_eq!(test.scim(&okta, "POST", "/Users", xena).await.0, 201);
    assert_eq!(test.person(&me).await, None);
    assert!(test.arrives("x", "xena", &[]).await.is_none());

    // The id of an account that others cannot have.
    let two = json!({"userName": "two", "externalId": "x"});
    assert_eq!(test.scim(&okta, "POST", "/Users", two).await.0, 409);
    let two = test.scim(&okta, "POST", "/Users", json!({"userName": "two"})).await.1;
    let path = format!("/Users/{}", two["id"].as_str().unwrap());
    for change in [json!({"externalId": "x"}), json!({"userName": "XENA@example.com"})] {
        let change = patch_op(json!([{"op": "replace", "value": change}]));
        let (status, problem) = test.scim(&okta, "PATCH", &path, change).await;
        assert_eq!((status, &problem["scimType"]), (409, &json!("uniqueness")));
    }

    let editor = User(test.token(&admin, "editor", json!({})).await);
    test.shop(&admin).await;
    let project = User(test.token(&admin, "admin", json!({"project": "shop"})).await);
    for (user, expected) in [(&editor, 403), (&project, 403), (&User("bft_x".into()), 401)] {
        assert_eq!(test.scim(user, "GET", "/Users", Value::Null).await.0, expected);
        assert_eq!(test.scim(user, "POST", "/Users", json!({"userName": "x"})).await.0, expected);
    }
    let organization = json!({"key": "acme", "name": "Acme"});
    let owner = test.user(&admin, "owner", "viewer", json!({})).await;
    test.ok(&owner, "POST", "/organizations", organization).await;
    let foreign = User(test.token(&owner, "admin", json!({})).await);
    assert_eq!(test.scim(&foreign, "GET", "/Users", Value::Null).await.0, 403);

    test.app.auth = Arc::new(closed());
    test.router = api::router(test.app.clone());
    let (status, problem) = test.scim(&okta, "GET", "/Users", Value::Null).await;
    assert!(status == 404 && problem["detail"].as_str().unwrap().contains("OpenID"));
}

/// Only when the provider says so, not because it leaves `active` out.
#[tokio::test]
async fn a_disabled_account_is_not_enabled_by_accident() {
    let (test, admin) = Test::new().await;
    let entra = test.provider(&admin).await;
    let disabled = async |id: &str| {
        let user = test.arrives(id, id, &[]).await.unwrap();
        let path = format!("/users/{}", test.person(&user).await.unwrap());
        test.ok(&admin, "PATCH", &path, json!({"disabled": true})).await;
    };
    let active = json!({"op": "replace", "path": "active", "value": true});

    disabled("new").await;
    let user = json!({"userName": "new", "externalId": "new"});
    let (status, new) = test.scim(&entra, "POST", "/Users", user).await;
    assert_eq!((status, &new["active"]), (201, &json!(false)));
    let path = format!("/Users/{}", new["id"].as_str().unwrap());
    let (_, new) = test.scim(&entra, "PATCH", &path, patch_op(json!([active]))).await;
    assert_eq!(new["active"], true);

    for (id, says_so) in [("a", false), ("b", true)] {
        disabled(id).await;
        let user = json!({"userName": id, "externalId": format!("wrong {id}"), "active": true});
        let wrong = test.scim(&entra, "POST", "/Users", user).await.1;
        let path = format!("/Users/{}", wrong["id"].as_str().unwrap());
        let mut changes = vec![json!({"op": "replace", "path": "externalId", "value": id})];
        changes.extend(says_so.then(|| active.clone()));
        let (status, right) = test.scim(&entra, "PATCH", &path, patch_op(changes.into())).await;
        assert_eq!((status, &right["active"]), (200, &json!(says_so)), "{right}");
        assert_eq!(test.arrives(id, id, &[]).await.is_some(), says_so);
    }
}

/// The operator notices later that `externalId` was mapped to the wrong attribute.
#[tokio::test]
async fn a_wrong_external_id_can_be_corrected() {
    let (mut test, admin) = Test::new().await;
    let entra = test.provider(&admin).await;
    let rename = |id: &str| patch_op(json!([{"op": "replace", "path": "externalId", "value": id}]));
    let mut paths = vec![];
    for name in ["eva", "bob"] {
        let user = json!({"userName": name, "externalId": name});
        let id = test.scim(&entra, "POST", "/Users", user).await.1["id"].clone();
        paths.push(format!("/Users/{}", id.as_str().unwrap()));
    }
    // Eva already works with an account of her own. Somebody else got hers.
    let eva = test.arrives("oid-eva", "eva", &[]).await.unwrap();
    let person = test.person(&eva).await;
    let stranger = test.arrives("eva", "x", &[]).await.unwrap();
    let (status, corrected) = test.scim(&entra, "PATCH", &paths[0], rename("oid-eva")).await;
    assert_eq!((status, &corrected["externalId"]), (200, &json!("oid-eva")), "{corrected}");
    assert_eq!(format!("/Users/{}", corrected["id"].as_str().unwrap()), paths[0]);
    assert_eq!(test.person(&stranger).await, None);
    assert_eq!(test.person(&eva).await, person, "she keeps her session");
    let log = test.ok(&admin, "GET", "/audit?target=eva", json!({})).await;
    let mut entries = log.as_array().unwrap().iter().map(|entry| &entry["after"]);
    assert!(entries.any(|after| after["replacedBy"] == json!(person)), "{log}");
    // What the stranger gets now is another account, not the one that was Eva's.
    let again = test.arrives("eva", "x", &[]).await.unwrap();
    assert!(test.person(&again).await.is_some_and(|again| Some(&again) != person.as_ref()));
    let off = patch_op(json!([{"op": "replace", "path": "active", "value": false}]));
    assert_eq!(test.scim(&entra, "PATCH", &paths[0], off).await.0, 200);
    assert_eq!(test.person(&eva).await, None);
    assert!(test.arrives("oid-eva", "eva", &[]).await.is_none());

    // Bob has not signed in with the right id yet, so that his account only gets another one.
    let stranger = test.arrives("bob", "x", &[]).await.unwrap();
    let account = test.person(&stranger).await;
    assert_eq!(test.scim(&entra, "PATCH", &paths[1], rename("oid-eva")).await.0, 409);
    assert_eq!(test.scim(&entra, "PATCH", &paths[1], rename("oid-bob")).await.0, 200);
    assert_eq!(test.person(&stranger).await, None);
    let bob = test.arrives("oid-bob", "bob", &[]).await.unwrap();
    assert_eq!(test.person(&bob).await, account);

    // The operator chooses another claim. Eva stays disabled, and the provider still finds her.
    let claim: IdClaim = "oid".parse().unwrap();
    let scim = Some(ScimConfig { url: SCIM.into(), id_claim: claim.clone() });
    test.app.auth = Arc::new(AuthConfig { scim, ..closed() });
    test.router = api::router(test.app.clone());
    // Whoever is signed in has to do it again, and local accounts stay signed in.
    let before = test.arrives("someone", "x", &[]).await.unwrap();
    setup::prepare(&*test.app.db, &configuration(IdClaim::default())).await.unwrap();
    assert!(test.person(&before).await.is_some());
    setup::prepare(&*test.app.db, &configuration(claim.clone())).await.unwrap();
    assert_eq!(test.person(&before).await, None);
    assert!(test.person(&admin).await.is_some());
    let identity = |id: &str, former: &str| Identity {
        provider: "oidc",
        external_id: claim.key(id),
        former_ids: vec![former.into()],
        username: "eva".into(),
        display_name: "eva".into(),
        groups: vec![],
    };
    assert!(test.arrives_as(identity("new-eva", "oid-eva")).await.is_none());
    let filter = "/Users?filter=externalId eq \"new-eva\"";
    let list = test.scim(&entra, "GET", filter, Value::Null).await.1;
    assert_eq!(list["Resources"][0]["externalId"], "new-eva", "{list}");
    let (status, same) = test.scim(&entra, "PATCH", &paths[0], rename("new-eva")).await;
    assert_eq!((status, &same["active"]), (200, &json!(false)));

    // The ids of the two claims are not mixed up, whichever of two people comes first.
    let other = test.arrives_as(identity("oid-bob", "new-eva")).await.unwrap();
    assert!(test.person(&other).await.is_some_and(|other| Some(&other) != account.as_ref()));
    // The provider does not see the id from the former claim, and sends the new one.
    let bob = test.scim(&entra, "GET", &paths[1], Value::Null).await.1;
    assert_eq!((&bob["userName"], &bob["externalId"]), (&json!("bob"), &Value::Null), "{bob}");
    // Another change before that does not lose it.
    let name = patch_op(json!([{"op": "replace", "path": "displayName", "value": "Bob"}]));
    assert_eq!(test.scim(&entra, "PATCH", &paths[1], name).await.0, 200);
    test.arrives_as(identity("bob-1", "oid-bob")).await.unwrap();
    let filter = "/Users?filter=externalId eq \"bob-1\"";
    let list = test.scim(&entra, "GET", filter, Value::Null).await.1;
    assert_eq!(list["Resources"][0]["userName"], "bob", "{list}");
    let (status, bob) = test.scim(&entra, "PATCH", &paths[1], rename("bob-2")).await;
    assert_eq!((status, &bob["externalId"]), (200, &json!("bob-2")), "{bob}");
    let bob = test.arrives_as(identity("bob-2", "unknown")).await.unwrap();
    setup::prepare(&*test.app.db, &configuration(claim.clone())).await.unwrap();
    assert_eq!(test.person(&bob).await, account);
}

/// Groups decide about roles at once, and a sign-in does not bring back what they have taken.
#[tokio::test]
async fn an_identity_provider_manages_groups() {
    let (test, admin) = Test::new().await;
    let entra = test.provider(&admin).await;
    for (group, role) in [("staff", "editor"), ("0f-aa", "admin")] {
        let binding = json!({"group_name": group, "role": role});
        test.ok(&admin, "POST", "/role-bindings", binding).await;
    }
    let mut ids = vec![];
    for name in ["eva", "bob"] {
        let user = json!({"userName": name, "externalId": name});
        ids.push(test.scim(&entra, "POST", "/Users", user).await.1["id"].clone());
    }
    let (eva_id, bob_id) = (&ids[0], &ids[1]);
    let eva = test.arrives("eva", "eva", &["Staff", "other"]).await.unwrap();
    let bob = test.arrives("bob", "bob", &["Staff"]).await.unwrap();
    let groups_of = async |name: &str| {
        let users = test.ok(&admin, "GET", "/users", json!({})).await;
        let user = users.as_array().unwrap().iter().find(|user| user["username"] == name);
        // In any order.
        let mut groups = user.unwrap()["groups"].as_array().unwrap().clone();
        groups.sort_by_key(|group| group.to_string());
        Value::from(groups)
    };
    // The list contains only what somebody has a role for.
    test.ok(&admin, "POST", "/projects", json!({"key": "web", "name": "Web"})).await;
    let may = async |user: &User| {
        let projects = test.ok(user, "GET", "/projects", json!({})).await;
        !projects.as_array().unwrap().is_empty()
    };
    let stranger = test.arrives("stranger", "stranger", &["other"]).await.unwrap();
    assert!(!may(&stranger).await);

    // The list says who belongs to the provider.
    let users = test.ok(&admin, "GET", "/users", json!({})).await;
    let managed = users.as_array().unwrap().iter().filter(|user| user["provisioned"] == true);
    let managed: Vec<_> = managed.map(|user| user["username"].as_str().unwrap()).collect();
    assert_eq!(managed, ["bob", "eva"]);

    // The groups of the token count until the provider says something about the person.
    let empty = json!({"displayName": "Empty"});
    assert_eq!(test.scim(&entra, "POST", "/Groups", empty).await.0, 201);
    assert!(may(&eva).await && may(&bob).await);
    let members = json!([{"value": eva_id, "display": "ignored"}]);
    let boss = json!({"displayName": "Boss", "externalId": "0F-aa", "members": members});
    let (status, boss) = test.scim(&entra, "POST", "/Groups", boss).await;
    assert_eq!((status, &boss["displayName"]), (201, &json!("Boss")), "{boss}");
    let address = format!("{SCIM}/Users/{}", eva_id.as_str().unwrap());
    let member = json!([{"value": eva_id, "$ref": address, "display": "eva", "type": "User"}]);
    assert_eq!(boss["members"], member);
    let path = format!("/Groups/{}", boss["id"].as_str().unwrap());
    assert_eq!(groups_of("eva").await, json!(["0f-aa", "boss"]));
    assert_eq!(groups_of("bob").await, json!(["staff"]));
    test.ok(&eva, "GET", "/tokens", json!({})).await;

    // Out of it, and a new sign-in with the old token groups changes nothing.
    let remove = json!([{"op": "Remove", "path": "members", "value": [{"value": eva_id}]}]);
    let (status, after) = test.scim(&entra, "PATCH", &path, patch_op(remove.clone())).await;
    assert_eq!((status, after.get("members")), (200, None));
    assert_eq!(groups_of("eva").await, json!([]));
    assert_eq!(test.call(&eva, "GET", "/tokens", json!({})).await.0, 403);
    let eva = test.arrives("eva", "eva", &["0F-AA", "Staff"]).await.unwrap();
    assert_eq!(groups_of("eva").await, json!([]));
    assert_eq!(test.call(&eva, "GET", "/tokens", json!({})).await.0, 403);
    let log = test.ok(&admin, "GET", "/audit?target=Boss", json!({})).await;
    let removed = json!({"added": 0, "removed": 1, "namesOfAdded": [], "namesOfRemoved": ["eva"]});
    let last = &log[0];
    assert_eq!((&last["action"], &last["after"]["members"]), (&json!("group.update"), &removed));
    // The same again is no change.
    assert_eq!(test.scim(&entra, "PATCH", &path, patch_op(remove)).await.0, 200);
    let again = test.ok(&admin, "GET", "/audit?target=Boss", json!({})).await;
    assert_eq!(again[0]["id"], last["id"]);

    // Both, and then the group gets another name.
    let add = json!([{"op": "Add", "path": "members", "value": [{"value": eva_id}]},
        {"op": "Add", "path": "members", "value": [{"value": bob_id}]}]);
    let (_, both) = test.scim(&entra, "PATCH", &path, patch_op(add)).await;
    assert_eq!(both["members"].as_array().unwrap().len(), 2);
    let whole = json!({"displayName": "STAFF"});
    let (status, renamed) = test.scim(&entra, "PUT", &path, whole).await;
    assert_eq!(status, 200);
    assert_eq!((&renamed["externalId"], &renamed["members"]), (&Value::Null, &both["members"]));
    for name in ["eva", "bob"] {
        assert_eq!(groups_of(name).await, json!(["staff"]));
    }
    let without = format!("{path}?excludedAttributes=members");
    assert_eq!(test.scim(&entra, "GET", &without, Value::Null).await.1.get("members"), None);

    // The provider finds out that Eva works with another account, which follows her groups.
    let other = test.arrives("oid-eva", "eva2", &["x"]).await.unwrap();
    let rename = json!([{"op": "replace", "path": "externalId", "value": "oid-eva"}]);
    let user = format!("/Users/{}", eva_id.as_str().unwrap());
    assert_eq!(test.scim(&entra, "PATCH", &user, patch_op(rename)).await.0, 200);
    assert!(may(&other).await);
    let users = test.ok(&admin, "GET", "/users", json!({})).await;
    let users = users.as_array().unwrap().iter();
    let evas = users.filter(|user| user["username"].as_str().unwrap().starts_with("eva"));
    let evas: Vec<_> = evas.map(|user| (&user["disabled"], &user["groups"])).collect();
    assert!(evas.contains(&(&json!(true), &json!([]))), "{evas:?}");
    assert!(evas.contains(&(&json!(false), &json!(["staff"]))), "{evas:?}");

    // Also when it takes her out of all groups before it finds that out.
    let members =
        |op: &str| patch_op(json!([{"op": op, "path": "members", "value": [{"value": eva_id}]}]));
    assert_eq!(test.scim(&entra, "PATCH", &path, members("remove")).await.0, 200);
    let third = test.arrives("third-eva", "eva3", &["Staff"]).await.unwrap();
    assert!(may(&third).await);
    let rename = json!([{"op": "replace", "path": "externalId", "value": "third-eva"}]);
    assert_eq!(test.scim(&entra, "PATCH", &user, patch_op(rename)).await.0, 200);
    let third = test.arrives("third-eva", "eva3", &["Staff"]).await.unwrap();
    assert!(!may(&third).await);

    // Somebody leaves, comes back, and is still only in the groups of the provider.
    assert_eq!(test.scim(&entra, "DELETE", &user, Value::Null).await.0, 204);
    let back = json!({"userName": "eva", "externalId": "third-eva", "active": true});
    let (status, back) = test.scim(&entra, "POST", "/Users", back).await;
    assert_eq!(status, 201);
    let third = test.arrives("third-eva", "eva3", &["Staff"]).await.unwrap();
    assert!(!may(&third).await);
    let user = format!("/Users/{}", back["id"].as_str().unwrap());
    assert_eq!(test.scim(&entra, "DELETE", &user, Value::Null).await.0, 204);

    // Then the group goes.
    let (_, group) = test.scim(&entra, "GET", &path, Value::Null).await;
    assert_eq!(group["members"][0]["value"], *bob_id, "{group}");
    assert_eq!(group["members"].as_array().unwrap().len(), 1);
    assert_eq!(test.scim(&entra, "DELETE", &path, Value::Null).await.0, 204);
    assert_eq!(groups_of("bob").await, json!([]));
    for method in ["GET", "DELETE"] {
        assert_eq!(test.scim(&entra, method, &path, Value::Null).await.0, 404);
    }
}

#[tokio::test]
async fn groups_are_found_and_wrong_ones_refused() {
    let (test, admin) = Test::new().await;
    let okta = test.provider(&admin).await;
    let user = test.scim(&okta, "POST", "/Users", json!({"userName": "u"})).await.1["id"].clone();
    let user = user.as_str().unwrap();
    let mut ids = vec![];
    for (name, members) in [("A", json!([])), ("B", json!([{"value": user}]))] {
        let group =
            json!({"displayName": name, "externalId": format!("X{name}"), "members": members});
        let (status, group) = test.scim(&okta, "POST", "/Groups", group).await;
        assert_eq!(status, 201, "{group}");
        ids.push(group["id"].as_str().unwrap().to_owned());
    }
    let names = async |query: &str| {
        let (status, list) = test.scim(&okta, "GET", &format!("/Groups{query}"), Value::Null).await;
        assert_eq!(status, 200, "{query}: {list}");
        let found = list["Resources"].as_array().unwrap();
        let names: Vec<_> = found.iter().map(|g| g["displayName"].as_str().unwrap()).collect();
        (names.concat(), list["totalResults"].as_i64().unwrap())
    };
    let nobody = uuid::Uuid::new_v4();
    for (query, expected) in [
        ("".to_owned(), ("AB", 2)),
        ("?startIndex=2&count=1".into(), ("B", 2)),
        ("?count=0".into(), ("", 2)),
        ("?filter=displayName eq \"a\"".into(), ("A", 1)),
        ("?filter=externalId eq \"XB\"".into(), ("B", 1)),
        ("?filter=externalId eq \"xb\"".into(), ("", 0)),
        ("?filter=displayName co \"b\"".into(), ("B", 1)),
        ("?filter=id eq \"x\"".into(), ("", 0)),
        (format!("?filter=members eq \"{user}\""), ("B", 1)),
        (format!("?filter=members[value eq \"{user}\"]"), ("B", 1)),
        (format!("?filter=members eq \"{nobody}\""), ("", 0)),
        ("?filter=members eq \"x\"".into(), ("", 0)),
        (format!("?filter=id eq \"{}\" and members eq \"{user}\"", ids[0]), ("", 0)),
        (format!("?filter=id eq \"{}\" and members eq \"{user}\"", ids[1]), ("B", 1)),
    ] {
        assert_eq!(names(&query).await, (expected.0.to_owned(), expected.1), "{query}");
    }

    let path = format!("/Groups/{}", ids[0]);
    let other = &ids[1];
    let add =
        |id: &str| patch_op(json!([{"op": "add", "path": "members", "value": [{"value": id}]}]));
    for (method, path, body, status, kind) in [
        ("POST", "/Groups", json!({"displayName": "b"}), 409, json!("uniqueness")),
        (
            "POST",
            "/Groups",
            json!({"displayName": "c", "externalId": "XB"}),
            409,
            json!("uniqueness"),
        ),
        // Roles are given to both, so a name cannot be the external id of another group.
        ("POST", "/Groups", json!({"displayName": "xb"}), 409, json!("uniqueness")),
        (
            "POST",
            "/Groups",
            json!({"displayName": "c", "externalId": "xb"}),
            409,
            json!("uniqueness"),
        ),
        (
            "POST",
            "/Groups",
            json!({"displayName": "c", "externalId": "B"}),
            409,
            json!("uniqueness"),
        ),
        ("PUT", &path, json!({"displayName": "XB"}), 409, json!("uniqueness")),
        ("POST", "/Groups", json!({"displayName": " "}), 400, json!("invalidValue")),
        ("POST", "/Groups", json!({"displayName": "x".repeat(401)}), 400, json!("invalidValue")),
        // Nobody knows them, or they are groups.
        ("PATCH", &path, add("x"), 400, json!("invalidValue")),
        ("PATCH", &path, add(&nobody.to_string()), 400, json!("invalidValue")),
        ("PATCH", &path, add(other), 400, json!("invalidValue")),
        ("GET", "/Groups?filter=members pr", Value::Null, 400, json!("invalidFilter")),
        ("GET", "/Groups/x", Value::Null, 404, Value::Null),
        ("POST", "/Groups/.search", json!({}), 501, Value::Null),
    ] {
        let (found, problem) = test.scim(&okta, method, path, body).await;
        assert_eq!((found, &problem["scimType"]), (status, &kind), "{method} {path}: {problem}");
    }
    let names = format!("/Groups/{other}?attributes=members.display");
    let (_, names) = test.scim(&okta, "GET", &names, Value::Null).await;
    assert_eq!(names["members"], json!([{"display": "u"}]));
    // Removing somebody who is not there is no problem.
    let remove = json!([{"op": "remove", "path": "members", "value": [{"value": "x"}]}]);
    assert_eq!(test.scim(&okta, "PATCH", &path, patch_op(remove)).await.0, 200);
    let editor = User(test.token(&admin, "editor", json!({})).await);
    assert_eq!(test.scim(&editor, "GET", "/Groups", Value::Null).await.0, 403);
    assert_eq!(test.scim(&editor, "PATCH", &path, add(user)).await.0, 403);
}

/// Only `PATCH` may answer without the group.
#[tokio::test]
async fn a_change_of_a_large_group_has_a_short_answer() {
    let (test, admin) = Test::new().await;
    let entra = test.provider(&admin).await;
    let mut tx = test.app.db.begin().await.unwrap();
    let mut members = vec![];
    for n in 0..1001 {
        let (id, name) = (uuid::Uuid::new_v4(), format!("u{n}"));
        let user = UserToProvision {
            id,
            person: id,
            external_id: &name,
            user_name: &name,
            key: &name,
            display_name: &name,
            disabled: false,
            attributes: &json!({"userName": name}),
        };
        tx.insert_identity(&user).await.unwrap();
        tx.insert_provisioned(&user).await.unwrap();
        members.push(json!({"value": id}));
    }
    tx.commit().await.unwrap();
    let group = json!({"displayName": "All", "members": members});
    let (status, all) = test.scim(&entra, "POST", "/Groups", group.clone()).await;
    assert_eq!((status, all["members"].as_array().unwrap().len()), (201, 1001));
    let path = format!("/Groups/{}", all["id"].as_str().unwrap());
    let (status, all) = test.scim(&entra, "PUT", &path, group).await;
    assert_eq!((status, all["members"].as_array().unwrap().len()), (200, 1001));
    let name = || patch_op(json!([{"op": "replace", "path": "displayName", "value": "Staff"}]));
    assert_eq!(test.scim(&entra, "PATCH", &path, name()).await, (204, Value::Null));
    let asked = format!("{path}?attributes=displayName");
    let (status, staff) = test.scim(&entra, "PATCH", &asked, name()).await;
    assert_eq!((status, &staff["displayName"]), (200, &json!("Staff")));
}

#[tokio::test]
async fn scim_lists_and_describes_itself() {
    let (test, admin) = Test::new().await;
    let okta = test.provider(&admin).await;
    for name in ["a", "b", "c"] {
        let user =
            json!({"userName": name, "emails": [{"value": format!("{name}@x"), "type": "work"}]});
        assert_eq!(test.scim(&okta, "POST", "/Users", user).await.0, 201);
    }
    let names = async |query: &str| {
        let (status, list) = test.scim(&okta, "GET", &format!("/Users{query}"), Value::Null).await;
        assert_eq!(status, 200, "{query}: {list}");
        let found = list["Resources"].as_array().unwrap();
        assert_eq!(list["itemsPerPage"], found.len());
        let names: Vec<_> = found.iter().map(|user| user["userName"].as_str().unwrap()).collect();
        (
            names.concat(),
            list["totalResults"].as_i64().unwrap(),
            list["startIndex"].as_i64().unwrap(),
        )
    };
    let abc = |names: &str, total, start| (names.to_owned(), total, start);
    assert_eq!(names("").await, abc("abc", 3, 1));
    assert_eq!(names("?startIndex=2&count=1").await, abc("b", 3, 2));
    assert_eq!(names("?startIndex=-1&count=2").await, abc("ab", 3, 1));
    assert_eq!(names("?count=-5").await, abc("", 3, 1));
    assert_eq!(names("?startIndex=9").await, abc("", 3, 9));
    // With a filter, in any order, but always the same one.
    let some = async |page: &str| names(&format!("?filter=userName ge \"b\"{page}")).await;
    let (first, second) = (some("&count=1").await, some("&startIndex=2").await);
    assert_eq!(some("").await, (first.0.clone() + &second.0, 2, 1));
    assert_eq!((first.0.len(), first.1, second.0.len(), second.1, second.2), (1, 2, 1, 2, 2));
    assert_eq!(names("?filter=emails[value eq \"b@x\"]&attributes=userName").await, abc("b", 1, 1));

    let mails = "/Users?attributes=emails.value&count=1";
    let user = test.scim(&okta, "GET", mails, Value::Null).await.1["Resources"][0].clone();
    assert_eq!((&user["emails"], &user["userName"]), (&json!([{"value": "a@x"}]), &Value::Null));
    assert!(user["id"].is_string());

    for (method, path, body, status, kind) in [
        ("GET", "/Users?filter=x", Value::Null, 400, json!("invalidFilter")),
        ("GET", "/Users?count=x", Value::Null, 400, json!("invalidValue")),
        ("GET", "/Users/x", Value::Null, 404, Value::Null),
        ("GET", "/Nothing", Value::Null, 404, Value::Null),
        ("POST", "/Users", json!({}), 400, json!("invalidValue")),
        ("POST", "/Users", json!([1]), 400, json!("invalidSyntax")),
        ("POST", "/Users", Value::Null, 400, json!("invalidSyntax")),
        ("POST", "/Users", json!({"userName": "x".repeat(401)}), 400, json!("invalidValue")),
        (
            "POST",
            "/Users",
            json!({"userName": "x", "externalId": "x".repeat(401)}),
            400,
            json!("invalidValue"),
        ),
        (
            "POST",
            "/Users",
            json!({"userName": "x", "displayName": "x".repeat(70_000)}),
            400,
            json!("invalidValue"),
        ),
        ("DELETE", "/Users", Value::Null, 405, Value::Null),
        ("POST", "/Schemas", json!({}), 405, Value::Null),
        ("GET", "/Schemas?filter=x", Value::Null, 403, Value::Null),
        ("GET", "/ResourceTypes/Device", Value::Null, 404, Value::Null),
        ("GET", "/Schemas/x", Value::Null, 404, Value::Null),
        ("POST", "/Bulk", json!({}), 501, Value::Null),
    ] {
        let (found, problem) = test.scim(&okta, method, path, body).await;
        assert_eq!((found, &problem["scimType"]), (status, &kind), "{method} {path}: {problem}");
    }
    let id = user["id"].as_str().unwrap();
    let refused = patch_op(json!([{"op": "remove", "path": "active"}]));
    let (status, problem) = test.scim(&okta, "PATCH", &format!("/Users/{id}"), refused).await;
    assert_eq!((status, &problem["scimType"]), (400, &json!("mutability")));

    for address in [
        "/ServiceProviderConfig",
        "/ResourceTypes/User",
        "/Schemas/urn:ietf:params:scim:schemas:core:2.0:User",
    ] {
        let (status, about) = test.scim(&okta, "GET", address, Value::Null).await;
        assert_eq!((status, &about["meta"]["location"]), (200, &json!(format!("{SCIM}{address}"))));
    }
    for address in ["/ResourceTypes", "/Schemas"] {
        assert_eq!(test.scim(&okta, "GET", address, Value::Null).await.1["totalResults"], 2);
    }
}

impl Test {
    fn scheduler(&self) -> Scheduler {
        Scheduler { db: self.app.db.clone() }
    }

    /// RFC 3339 time, `hours` from now.
    fn in_hours(&self, hours: i64) -> String {
        let at = time::OffsetDateTime::from_unix_timestamp(self.app.clock.unix() + hours * 3600);
        at.unwrap().format(&time::format_description::well_known::Rfc3339).unwrap()
    }

    /// The time of what waits comes, in the order of the ids.
    async fn make_due(&self, ids: &[&str]) {
        for (number, id) in ids.iter().enumerate() {
            let id = match database::engine() {
                database::Engine::MySql => format!("uuid_to_bin('{id}')"),
                _ => format!("'{id}'"),
            };
            let update = format!(
                "update scheduled_changes set due_at = '2000-01-01 00:00:0{number}' where id = {id}"
            );
            assert_eq!(self.direct.run(&update).await.unwrap(), 1);
        }
    }

    /// The configuration of the flag `checkout` in an environment, with its version.
    async fn environment(&self, user: &User, environment: &str) -> Value {
        let flag = self.ok(user, "GET", "/projects/shop/flags/checkout", json!({})).await;
        flag["environments"][environment].clone()
    }

    async fn schedules(&self, user: &User) -> Vec<Value> {
        let list = self.ok(user, "GET", "/projects/shop/schedules", json!({})).await;
        list.as_array().unwrap().clone()
    }
}

/// A change does not outlast the rights of whoever scheduled it.
#[tokio::test]
async fn a_change_of_somebody_who_lost_the_right_is_not_applied() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let change = json!({"kind": "flag_config", "flag": "checkout", "environment": "development",
                        "config": on(), "version": 0});
    let at = json!({"title": "Open", "at": test.in_hours(1), "changes": [change]});
    let eva = test.user(&admin, "eva", "editor", json!({"project": "shop"})).await;
    let by_eva = test.ok(&eva, "POST", "/projects/shop/schedules", at.clone()).await;
    let token = json!({"name": "ci", "role": "editor", "project": "shop"});
    let token = test.ok(&admin, "POST", "/tokens", token).await;
    let key = User(token["token"].as_str().unwrap().into());
    let by_token = test.ok(&key, "POST", "/projects/shop/schedules", at.clone()).await;
    let old = json!({"name": "old", "role": "editor", "project": "shop"});
    let old = test.ok(&admin, "POST", "/tokens", old).await;
    let key = User(old["token"].as_str().unwrap().into());
    let by_expired = test.ok(&key, "POST", "/projects/shop/schedules", at).await;

    let users = test.ok(&admin, "GET", "/users", Value::Null).await;
    let id = users.as_array().unwrap().iter().find(|u| u["username"] == "eva").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    test.ok(&admin, "PATCH", &format!("/users/{id}"), json!({"disabled": true})).await;
    let token = format!("/tokens/{}", token["id"].as_str().unwrap());
    test.ok(&admin, "DELETE", &token, Value::Null).await;
    let expire = "update organization_tokens set expires_at = '2020-01-01' where name = 'old'";
    assert_eq!(test.direct.run(expire).await.unwrap(), 1);
    let ids = [&by_eva, &by_token, &by_expired].map(|s| s["id"].as_str().unwrap());
    test.make_due(&ids).await;
    for _ in ids {
        assert!(scheduler.apply_one().await.unwrap());
    }
    assert_eq!(test.served("development", json!({})).await.1, None);
    let states: Vec<_> = test.schedules(&admin).await.iter().map(|s| s["status"].clone()).collect();
    assert_eq!(states, ["failed", "failed", "failed"]);
}

#[tokio::test]
async fn a_change_waits_for_its_time() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let change = json!({"kind": "flag_config", "flag": "checkout", "environment": "development",
                        "config": on(), "version": 0});
    let at = |hours| json!({"title": "Open", "at": test.in_hours(hours), "changes": [change]});
    // In the past, too far, and not a time.
    for (when, code) in [(-1, "invalid"), (24 * 400, "invalid")] {
        test.fails(&admin, "POST", "/projects/shop/schedules", at(when), code).await;
    }
    let mut bad = at(1);
    bad["at"] = json!("tomorrow");
    test.fails(&admin, "POST", "/projects/shop/schedules", bad, "invalid").await;

    let id = test.ok(&admin, "POST", "/projects/shop/schedules", at(1)).await["id"].clone();
    let id = id.as_str().unwrap();
    // Nothing happens before its time.
    assert!(!scheduler.apply_one().await.unwrap());
    assert_eq!(test.served("development", json!({})).await.1, None);
    let waiting = test.schedules(&admin).await;
    assert_eq!(
        (waiting[0]["status"].as_str(), waiting[0]["approved"].as_bool()),
        (Some("waiting"), Some(false))
    );

    test.make_due(&[id]).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert!(!scheduler.apply_one().await.unwrap());
    assert_eq!(test.served("development", json!({})).await.1.as_deref(), Some("on"));
    assert_eq!(test.schedules(&admin).await[0]["status"], "applied");
    let log = test.ok(&admin, "GET", "/audit?project=shop", json!({})).await;
    let actions: Vec<_> =
        log.as_array().unwrap().iter().map(|e| e["action"].as_str().unwrap()).collect();
    assert!(actions.contains(&"schedule.apply") && actions.contains(&"flag.enable"), "{actions:?}");

    // What changed meanwhile is not overwritten: the version no longer fits. A version that
    // does not fit now is refused at once.
    let stale = json!({"title": "Stale", "at": test.in_hours(2), "changes": [change]});
    test.fails(&admin, "POST", "/projects/shop/schedules", stale, "conflict").await;
    let next = json!({"kind": "flag_config", "flag": "checkout", "environment": "development",
                      "config": {"enabled": false, "fallthrough": {"variant": "on"}}, "version": 1});
    let second = json!({"title": "Close", "at": test.in_hours(2), "changes": [next]});
    let second = test.ok(&admin, "POST", "/projects/shop/schedules", second).await["id"].clone();
    let by_hand = json!({"enabled": true, "fallthrough": {"variant": "off"}});
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=1"), by_hand).await;
    test.make_due(&[second.as_str().unwrap()]).await;
    assert!(scheduler.apply_one().await.unwrap());
    let failed = &test.schedules(&admin).await[0];
    assert_eq!(failed["status"], "failed");
    assert!(failed["outcome"].as_str().unwrap().contains("version"), "{failed}");

    // A change that waits can be cancelled by an editor, and only while it waits.
    let later = json!({"kind": "flag_config", "flag": "checkout", "environment": "development",
                       "config": on(), "version": 2});
    let third = json!({"title": "Again", "at": test.in_hours(3), "changes": [later]});
    let third = test.ok(&admin, "POST", "/projects/shop/schedules", third).await["id"].clone();
    let path = format!("/projects/shop/schedules/{}", third.as_str().unwrap());
    test.ok(&admin, "DELETE", &path, json!({})).await;
    test.fails(&admin, "DELETE", &path, json!({}), "conflict").await;
    let viewer = test.user(&admin, "vera", "viewer", json!({"project": "shop"})).await;
    test.fails(&viewer, "POST", "/projects/shop/schedules", at(1), "forbidden").await;
    // An editor of one environment cancels what they scheduled there.
    let narrow = test
        .user(&admin, "nils", "editor", json!({"project": "shop", "environment": "development"}))
        .await;
    let own = json!({"title": "Own", "at": test.in_hours(4), "changes": [later]});
    let made = test.ok(&narrow, "POST", "/projects/shop/schedules", own).await["id"].clone();
    let path = format!("/projects/shop/schedules/{}", made.as_str().unwrap());
    test.ok(&narrow, "DELETE", &path, json!({})).await;
    // Webhooks can choose what happens to schedules.
    for action in test.direct.texts("select distinct action from audit").await {
        let category = action.split('.').next().unwrap();
        serde_json::from_value::<Category>(category.into()).expect(&action);
    }
}

#[tokio::test]
async fn a_schedule_does_not_skip_the_approval_of_a_protected_environment() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let editor = test.user(&admin, "eva", "editor", json!({"project": "shop"})).await;
    let approver = test.user(&admin, "adam", "approver", json!({"project": "shop"})).await;
    let change = json!({"kind": "flag_config", "flag": "checkout", "environment": "production",
                        "config": on(), "version": 0});
    let schedule = json!({"title": "Launch", "at": test.in_hours(1), "changes": [change]});
    test.fails(&editor, "POST", "/projects/shop/schedules", schedule, "approval_required").await;

    let proposal = json!({"title": "Launch", "apply_at": test.in_hours(1), "changes": [change]});
    let requests = "/projects/shop/change-requests";
    let id = test.ok(&editor, "POST", requests, proposal).await["id"].clone();
    // Approved, and not applied: it waits for its time.
    let approve = format!("{requests}/{}/approve", id.as_str().unwrap());
    test.fails(&editor, "POST", &approve, json!({}), "forbidden").await;
    test.ok(&approver, "POST", &approve, json!({})).await;
    assert_eq!(test.served("production", json!({})).await.1, None);
    let waiting = test.schedules(&admin).await;
    assert_eq!(
        (waiting[0]["status"].as_str(), waiting[0]["approved"].as_bool()),
        (Some("waiting"), Some(true))
    );

    test.make_due(&[id.as_str().unwrap()]).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert_eq!(test.served("production", json!({})).await.1.as_deref(), Some("on"));
}

#[tokio::test]
async fn a_rollout_raises_the_share_step_by_step_and_stops_when_somebody_interferes() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let off = json!({"enabled": true, "fallthrough": {"variant": "off"}});
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=0"), off).await;
    let steps = |percents: &[f64]| -> Vec<Value> {
        let hours = 1..;
        percents
            .iter()
            .zip(hours)
            .map(|(p, h)| json!({"at": test.in_hours(h), "percent": p}))
            .collect()
    };
    let plan = |percents: &[f64]| {
        json!({"title": "Checkout", "flag": "checkout",
        "environment": "development", "to": "on", "steps": steps(percents)})
    };
    // Steps have to grow, and the share is at most 100 with three decimals.
    for percents in [&[50.0, 10.0][..], &[0.0], &[101.0], &[0.0001], &[]] {
        test.fails(&admin, "POST", "/projects/shop/rollouts", plan(percents), "invalid").await;
    }
    let mut unknown = plan(&[10.0]);
    unknown["to"] = json!("beta");
    test.fails(&admin, "POST", "/projects/shop/rollouts", unknown, "invalid").await;

    let made = test.ok(&admin, "POST", "/projects/shop/rollouts", plan(&[10.0, 50.0, 100.0])).await;
    assert_eq!((made["mode"].as_str(), made["steps"].as_u64()), (Some("scheduled"), Some(3)));
    let all = test.schedules(&admin).await;
    assert_eq!(all.len(), 3);
    let ids: Vec<&str> = all.iter().map(|s| s["id"].as_str().unwrap()).collect();
    let share = |config: &Value| config["fallthrough"].clone();
    let splits = |value: Value| value["split"].clone();
    let current = || async { share(&test.environment(&admin, "development").await["config"]) };

    test.make_due(&ids[..1]).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert_eq!(
        splits(current().await),
        json!([{"variant": "on", "weight": 10000}, {"variant": "off", "weight": 90000}])
    );
    // The first units that got the variant keep it when the share grows.
    let before = test.served("development", json!({"targetingKey": "u1"})).await.1;
    test.make_due(&ids[1..2]).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert_eq!(
        splits(current().await),
        json!([{"variant": "on", "weight": 50000}, {"variant": "off", "weight": 50000}])
    );
    if before.as_deref() == Some("on") {
        assert_eq!(
            test.served("development", json!({"targetingKey": "u1"})).await.1.as_deref(),
            Some("on")
        );
    }

    // Somebody changes the flag by hand: the last step does not run.
    let version = test.environment(&admin, "development").await["version"].clone();
    let by_hand = json!({"enabled": true, "fallthrough": {"variant": "off"}});
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version={version}"), by_hand).await;
    test.make_due(&ids[2..]).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert_eq!(current().await, json!({"variant": "off"}));
    let last = test.schedules(&admin).await.into_iter().find(|s| s["id"] == ids[2]).unwrap();
    assert_eq!(last["status"], "failed");
    assert!(last["outcome"].as_str().unwrap().contains("rollout"), "{last}");
}

#[tokio::test]
async fn a_rollout_in_a_protected_environment_is_approved_as_a_whole() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let editor = test.user(&admin, "eva", "editor", json!({"project": "shop"})).await;
    let approver = test.user(&admin, "adam", "approver", json!({"project": "shop"})).await;
    let off = json!({"enabled": true, "fallthrough": {"variant": "off"}});
    // Not through the API: it needs the approval that this test is about.
    let kill = test
        .ok(
            &admin,
            "POST",
            "/projects/shop/change-requests",
            json!({"title": "Start",
        "changes": [{"kind": "flag_config", "flag": "checkout", "environment": "production",
                     "config": off, "version": 0}]}),
        )
        .await["id"]
        .clone();
    let path = format!("/projects/shop/change-requests/{}/approve", kill.as_str().unwrap());
    test.ok(&approver, "POST", &path, json!({})).await;

    let plan = json!({"title": "Checkout", "flag": "checkout", "environment": "production",
        "to": "on", "steps": [{"at": test.in_hours(1), "percent": 25.0},
                              {"at": test.in_hours(2), "percent": 100.0}]});
    let made = test.ok(&editor, "POST", "/projects/shop/rollouts", plan).await;
    assert_eq!(made["mode"], "proposed");
    let list = test.ok(&editor, "GET", "/projects/shop/change-requests", json!({})).await;
    let open: Vec<&Value> =
        list.as_array().unwrap().iter().filter(|r| r["status"] == "open").collect();
    assert_eq!(open.len(), 2);
    // The approval comes late: all the times have passed, and the steps still follow each other.
    let mut late: Vec<(&str, &str)> =
        open.iter().map(|r| (r["title"].as_str().unwrap(), r["id"].as_str().unwrap())).collect();
    late.sort();
    for (number, (_, id)) in late.iter().enumerate() {
        let id = match database::engine() {
            database::Engine::MySql => format!("uuid_to_bin('{id}')"),
            _ => format!("'{id}'"),
        };
        let update = format!(
            "update change_requests set apply_at = '2000-01-01 0{number}:00:00' where id = {id}"
        );
        assert_eq!(test.direct.run(&update).await.unwrap(), 1);
    }
    // Approving one approves them all.
    let first = open[0]["id"].as_str().unwrap();
    test.ok(
        &approver,
        "POST",
        &format!("/projects/shop/change-requests/{first}/approve"),
        json!({}),
    )
    .await;
    let all = test.schedules(&admin).await;
    assert_eq!(all.len(), 2);
    assert!(all.iter().all(|s| s["approved"] == true && s["status"] == "waiting"));
    let ids: Vec<&str> = all.iter().map(|s| s["id"].as_str().unwrap()).collect();
    // An editor can hold it, and cannot choose when it goes live.
    let schedule = format!("/projects/shop/schedules/{}", ids[0]);
    test.ok(&editor, "POST", &format!("{schedule}/pause"), json!({})).await;
    test.fails(&editor, "POST", &format!("{schedule}/resume"), json!({}), "forbidden").await;
    test.ok(&approver, "POST", &format!("{schedule}/resume"), json!({})).await;
    test.make_due(&ids[..1]).await;
    assert!(scheduler.apply_one().await.unwrap());
    // The second step is late with the first one, and keeps its distance from it.
    assert!(!scheduler.apply_one().await.unwrap());
    test.make_due(&ids[1..]).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert_eq!(
        test.served("production", json!({"targetingKey": "u"})).await.1.as_deref(),
        Some("on")
    );
    // Whoever proposed a change cannot resume it alone, also as an approver.
    let proposal = json!({"title": "Later", "apply_at": test.in_hours(3),
        "changes": [{"kind": "flag_config", "flag": "checkout", "environment": "production",
                     "config": off, "version": 3}]});
    let own =
        test.ok(&approver, "POST", "/projects/shop/change-requests", proposal).await["id"].clone();
    let own = own.as_str().unwrap();
    let approve = format!("/projects/shop/change-requests/{own}/approve");
    test.ok(&admin, "POST", &approve, json!({})).await;
    let held = format!("/projects/shop/schedules/{own}");
    test.ok(&approver, "POST", &format!("{held}/pause"), json!({})).await;
    test.fails(&approver, "POST", &format!("{held}/resume"), json!({}), "forbidden").await;
    test.ok(&admin, "POST", &format!("{held}/resume"), json!({})).await;

    // Turning back where approval is needed stops the rest and proposes the change.
    let plan = json!({"title": "Back", "flag": "checkout", "environment": "production",
        "to": "off", "steps": [{"at": test.in_hours(1), "percent": 25.0},
                               {"at": test.in_hours(2), "percent": 100.0}]});
    test.ok(&editor, "POST", "/projects/shop/rollouts", plan).await;
    let list = test.ok(&editor, "GET", "/projects/shop/change-requests", json!({})).await;
    let step = list.as_array().unwrap().iter().find(|r| r["title"] == "Back (1/2)").unwrap();
    let first = step["id"].as_str().unwrap().to_owned();
    let approve = format!("/projects/shop/change-requests/{first}/approve");
    test.ok(&approver, "POST", &approve, json!({})).await;
    test.make_due(&[&first]).await;
    assert!(scheduler.apply_one().await.unwrap());
    let path = format!("/projects/shop/schedules/{first}/rollback");
    // The applied step no longer names the rollout.
    test.fails(&editor, "POST", &path, json!({}), "conflict").await;
    let all = test.schedules(&admin).await;
    let rest = all.iter().find(|s| s["title"] == "Back (2/2)").unwrap();
    let path = format!("/projects/shop/schedules/{}/rollback", rest["id"].as_str().unwrap());
    assert_eq!(test.ok(&editor, "POST", &path, json!({})).await["mode"], "proposed");
    let all = test.schedules(&admin).await;
    assert_eq!(all.iter().find(|s| s["title"] == "Back (2/2)").unwrap()["status"], "cancelled");
    let list = test.ok(&editor, "GET", "/projects/shop/change-requests", json!({})).await;
    let mut open = list.as_array().unwrap().iter().filter(|r| r["status"] == "open");
    assert!(open.any(|r| r["title"] == "↩ Back"), "{list}");
    let log = test.ok(&admin, "GET", "/audit?project=shop", json!({})).await;
    let mut entries = log.as_array().unwrap().iter();
    assert!(
        entries.any(|e| e["action"] == "change_request.create" && e["target"] == "↩ Back"),
        "{log}"
    );
}

/// A rollout of three steps in development, which serves `off` before it.
async fn rollout_of_three(test: &Test, admin: &User) -> Vec<String> {
    let off = json!({"enabled": true, "fallthrough": {"variant": "off"}});
    test.ok(admin, "PUT", &format!("{DEVELOPMENT}?version=0"), off).await;
    let steps: Vec<Value> = [(1, 10.0), (2, 50.0), (3, 100.0)]
        .iter()
        .map(|(hours, percent)| json!({"at": test.in_hours(*hours), "percent": percent}))
        .collect();
    let plan = json!({"title": "Checkout", "flag": "checkout", "environment": "development",
                      "to": "on", "steps": steps});
    test.ok(admin, "POST", "/projects/shop/rollouts", plan).await;
    test.schedules(admin).await.iter().map(|s| s["id"].as_str().unwrap().to_owned()).collect()
}

/// The condition that finds one schedule, as each database writes an id.
fn schedule_id(id: &str) -> String {
    match database::engine() {
        database::Engine::MySql => format!("id = uuid_to_bin('{id}')"),
        _ => format!("id = '{id}'"),
    }
}

/// Unix time of the `due_at` of a schedule.
fn due_at(schedule: &Value) -> i64 {
    let format = &time::format_description::well_known::Rfc3339;
    time::OffsetDateTime::parse(schedule["due_at"].as_str().unwrap(), format)
        .unwrap()
        .unix_timestamp()
}

#[tokio::test]
async fn a_change_that_does_not_work_for_now_holds_nothing_up() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let change = json!({"kind": "flag_config", "flag": "checkout", "environment": "development",
                        "config": on(), "version": 0});
    let body = json!({"title": "Open", "at": test.in_hours(1), "changes": [change]});
    let broken = test.ok(&admin, "POST", "/projects/shop/schedules", body.clone()).await;
    let good = test.ok(&admin, "POST", "/projects/shop/schedules", body).await;
    let [broken, good] = [&broken, &good].map(|s| s["id"].as_str().unwrap().to_owned());
    // Changes that this version cannot read are an internal error, as a fault of the server is.
    let spoil = format!(
        "update scheduled_changes set changes = '[{{\"kind\": \"nope\"}}]' where {}",
        schedule_id(&broken)
    );
    assert_eq!(test.direct.run(&spoil).await.unwrap(), 1);
    test.make_due(&[&broken, &good]).await;

    // The older one is tried, held back, and the next one is applied.
    assert!(scheduler.apply_one().await.unwrap());
    assert!(scheduler.apply_one().await.unwrap());
    assert!(!scheduler.apply_one().await.unwrap());
    assert_eq!(test.served("development", json!({})).await.1.as_deref(), Some("on"));
    let status = async |id: &str| {
        let all = test.schedules(&admin).await;
        all.into_iter().find(|s| s["id"] == id).unwrap()
    };
    assert_eq!(status(&good).await["status"], "applied");
    assert_eq!(status(&broken).await["status"], "waiting");

    // After a day of attempts it is given up.
    let last = format!(
        "update scheduled_changes set attempts = 99, retry_at = null where {}",
        schedule_id(&broken)
    );
    assert_eq!(test.direct.run(&last).await.unwrap(), 1);
    assert!(scheduler.apply_one().await.unwrap());
    let failed = status(&broken).await;
    assert_eq!(failed["status"], "failed");
    assert!(failed["outcome"].as_str().unwrap().contains("a day"), "{failed}");
}

fn until_of(all: &[Value], id: &str) -> Value {
    all.iter().find(|s| s["id"] == id).unwrap()["retry_at"].clone()
}

#[tokio::test]
async fn later_steps_wait_for_a_step_that_is_held_back() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let ids = rollout_of_three(&test, &admin).await;
    let spoil = format!(
        "update scheduled_changes set changes = '[{{\"kind\": \"nope\"}}]' where {}",
        schedule_id(&ids[0])
    );
    assert_eq!(test.direct.run(&spoil).await.unwrap(), 1);
    let all: Vec<&str> = ids.iter().map(String::as_str).collect();
    test.make_due(&all).await;
    assert!(scheduler.apply_one().await.unwrap());
    // Due as well, and not applied before the first one.
    assert!(!scheduler.apply_one().await.unwrap());
    assert!(test.schedules(&admin).await.iter().all(|s| s["status"] == "waiting"));
    // The list says until when it is held back, and no longer when that has passed.
    let until = async || {
        let all = test.schedules(&admin).await;
        all.iter().find(|s| s["id"] == ids[0].as_str()).unwrap()["retry_at"].clone()
    };
    assert!(until().await.is_string());
    // The later steps whose time has come say the same.
    let all = test.schedules(&admin).await;
    assert!(all.iter().all(|s| s["retry_at"] == until_of(&all, &ids[0])), "{all:?}");
    let passed = format!(
        "update scheduled_changes set retry_at = '2000-01-01 00:00:00' where {}",
        schedule_id(&ids[0])
    );
    assert_eq!(test.direct.run(&passed).await.unwrap(), 1);
    assert!(until().await.is_null());

    // What cannot be read can still be cancelled, by whoever may change the whole project.
    let narrow = test
        .user(&admin, "nils", "editor", json!({"project": "shop", "environment": "development"}))
        .await;
    let path = format!("/projects/shop/schedules/{}", ids[0]);
    test.fails(&narrow, "DELETE", &path, json!({}), "forbidden").await;
    // One that names an environment that they cannot see is not there for them.
    let hidden = format!(
        "update scheduled_changes set changes = '[{{\"kind\": \"nope\", \"environment\": \"production\"}}]' where {}",
        schedule_id(&ids[0])
    );
    assert_eq!(test.direct.run(&hidden).await.unwrap(), 1);
    test.fails(&narrow, "DELETE", &path, json!({}), "conflict").await;
    test.ok(&admin, "DELETE", &path, json!({})).await;
    assert!(test.schedules(&admin).await.iter().all(|s| s["status"] == "cancelled"));
}

#[tokio::test]
async fn a_late_rollout_keeps_the_time_between_its_steps() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let ids = rollout_of_three(&test, &admin).await;
    // All three were due long ago, an hour apart, as after an outage.
    for (hour, id) in ids.iter().enumerate() {
        let update = format!(
            "update scheduled_changes set due_at = '2000-01-01 0{hour}:00:00' where {}",
            schedule_id(id)
        );
        assert_eq!(test.direct.run(&update).await.unwrap(), 1);
    }
    assert!(scheduler.apply_one().await.unwrap());
    // The others wait: an hour and two hours from now.
    assert!(!scheduler.apply_one().await.unwrap());
    let all = test.schedules(&admin).await;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    for (number, id) in ids.iter().enumerate().skip(1) {
        let step = all.iter().find(|s| s["id"] == id.as_str()).unwrap();
        assert_eq!(step["status"], "waiting");
        let wait = due_at(step) - now - 3600 * number as i64;
        assert!(wait.abs() < 120, "step {number}: {wait}");
    }
    let log = test.ok(&admin, "GET", "/audit?project=shop", json!({})).await;
    assert!(log.as_array().unwrap().iter().any(|e| e["action"] == "schedule.delay"), "{log}");
}

#[tokio::test]
async fn a_paused_rollout_waits_until_it_is_resumed() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let ids = rollout_of_three(&test, &admin).await;
    let all: Vec<&str> = ids.iter().map(String::as_str).collect();
    let path = |id: &str, what: &str| format!("/projects/shop/schedules/{id}/{what}");
    let states = async || {
        let all = test.schedules(&admin).await;
        let state = |id| all.iter().find(|s| s["id"] == id).unwrap()["status"].clone();
        ids.iter().map(|id| state(id.as_str())).collect::<Vec<_>>()
    };
    let reader = test.user(&admin, "vera", "viewer", json!({"project": "shop"})).await;
    test.fails(&reader, "POST", &path(&ids[0], "pause"), json!({}), "forbidden").await;
    test.fails(&admin, "POST", &path(&ids[0], "resume"), json!({}), "conflict").await;

    // One step of a rollout pauses all that wait, and none of them is applied at its time.
    test.ok(&admin, "POST", &path(&ids[1], "pause"), json!({})).await;
    assert_eq!(states().await, ["paused", "paused", "paused"]);
    test.make_due(&all).await;
    assert!(!scheduler.apply_one().await.unwrap());
    test.fails(&admin, "POST", &path(&ids[0], "pause"), json!({}), "conflict").await;

    test.ok(&admin, "POST", &path(&ids[2], "resume"), json!({})).await;
    assert_eq!(states().await, ["waiting", "waiting", "waiting"]);
    assert!(scheduler.apply_one().await.unwrap());
    assert_eq!(states().await[0], "applied");

    // What is paused can be cancelled, and what is done stays as it is.
    test.ok(&admin, "POST", &path(&ids[1], "pause"), json!({})).await;
    assert_eq!(states().await, ["applied", "paused", "paused"]);
    test.fails(&admin, "POST", &path(&ids[0], "resume"), json!({}), "conflict").await;
    test.ok(&admin, "DELETE", &format!("/projects/shop/schedules/{}", ids[2]), json!({})).await;
    assert_eq!(states().await, ["applied", "cancelled", "cancelled"]);
    let log = test.ok(&admin, "GET", "/audit?project=shop", json!({})).await;
    for action in ["schedule.pause", "schedule.resume", "schedule.cancel"] {
        let entry = log.as_array().unwrap().iter().find(|e| e["action"] == action).unwrap();
        // The rollout, not one of its steps.
        assert!(!entry["target"].as_str().unwrap().contains('('), "{entry}");
    }
}

#[tokio::test]
async fn a_rollout_can_be_turned_back() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let ids = rollout_of_three(&test, &admin).await;
    test.make_due(&[&ids[0]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    let rollback = |id: &str| format!("/projects/shop/schedules/{id}/rollback");
    let reader = test.user(&admin, "vera", "viewer", json!({"project": "shop"})).await;
    test.fails(&reader, "POST", &rollback(&ids[2]), json!({}), "forbidden").await;
    // Changed by hand: refused, and the steps still wait.
    let hand = json!({"enabled": true, "fallthrough": {"variant": "on"}});
    let by_hand = format!("{DEVELOPMENT}?version=2");
    test.ok(&admin, "PUT", &by_hand, hand).await;
    test.fails(&admin, "POST", &rollback(&ids[2]), json!({}), "conflict").await;
    assert_eq!(test.schedules(&admin).await.iter().filter(|s| s["status"] == "waiting").count(), 2);
    let as_left = json!({"enabled": true, "fallthrough": {"split": [
        {"variant": "on", "weight": 10000}, {"variant": "off", "weight": 90000}]}});
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=3"), as_left).await;
    test.ok(&admin, "POST", &format!("/projects/shop/schedules/{}/pause", ids[2]), json!({})).await;

    let done = test.ok(&admin, "POST", &rollback(&ids[2]), json!({})).await;
    assert_eq!(done["mode"], "applied");
    let all = test.schedules(&admin).await;
    let states =
        ids.iter().map(|id| &all.iter().find(|s| s["id"] == id.as_str()).unwrap()["status"]);
    assert_eq!(states.collect::<Vec<_>>(), ["applied", "cancelled", "cancelled"]);
    let flag = test.ok(&admin, "GET", "/projects/shop/flags/checkout", json!({})).await;
    let fallthrough = &flag["environments"]["development"]["config"]["fallthrough"];
    assert_eq!(*fallthrough, json!({"variant": "off"}), "{flag}");
    test.fails(&admin, "POST", &rollback(&ids[2]), json!({}), "conflict").await;
}

/// The limit of open proposals is reached: the rollout is held, and can be turned back later.
#[tokio::test]
async fn a_rollout_that_cannot_be_turned_back_stays_paused() {
    let (test, admin) = Test::new().await;
    let acme = stranger(&test, &admin, "acme").await;
    let flag = json!({"key": "checkout", "type": "boolean"});
    test.ok(&acme, "POST", "/projects/acme.web/flags", flag).await;
    let config = "/projects/acme.web/flags/checkout/environments/development";
    let off = json!({"enabled": true, "fallthrough": {"variant": "off"}});
    test.ok(&acme, "PUT", &format!("{config}?version=0"), off).await;
    let plan = json!({"title": "Checkout", "flag": "checkout", "environment": "development",
        "to": "on", "steps": [{"at": test.in_hours(1), "percent": 25.0},
                              {"at": test.in_hours(2), "percent": 100.0}]});
    test.ok(&acme, "POST", "/projects/acme.web/rollouts", plan).await;
    let list = test.ok(&acme, "GET", "/projects/acme.web/schedules", json!({})).await;
    let ids: Vec<&str> =
        list.as_array().unwrap().iter().map(|s| s["id"].as_str().unwrap()).collect();
    test.make_due(&ids[..1]).await;
    assert!(test.scheduler().apply_one().await.unwrap());
    // Environments are those of the installation.
    let protect = json!({"name": "Development", "protected": true});
    test.ok(&admin, "PATCH", "/environments/development", protect).await;
    test.ok(&acme, "PATCH", "/organization", json!({"approvals": true})).await;
    test.propose("acme.web", 50).await;

    let path = format!("/projects/acme.web/schedules/{}/rollback", ids[1]);
    let done = test.ok(&acme, "POST", &path, json!({})).await;
    assert_eq!(done["mode"], "paused", "{done}");
    assert!(done["reason"].as_str().is_some_and(|r| !r.is_empty()), "{done}");
    let list = test.ok(&acme, "GET", "/projects/acme.web/schedules", json!({})).await;
    let states = list.as_array().unwrap().iter().filter(|s| s["status"] == "paused");
    assert_eq!(states.count(), 1, "{list}");
}

#[tokio::test]
async fn cancelling_a_step_cancels_the_rest_of_its_rollout() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let ids = rollout_of_three(&test, &admin).await;
    test.make_due(&[&ids[0]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    let path = format!("/projects/shop/schedules/{}", ids[1]);
    test.ok(&admin, "DELETE", &path, json!({})).await;
    let all = test.schedules(&admin).await;
    let states =
        ids.iter().map(|id| &all.iter().find(|s| s["id"] == id.as_str()).unwrap()["status"]);
    assert_eq!(states.collect::<Vec<_>>(), ["applied", "cancelled", "cancelled"]);
}

#[tokio::test]
async fn an_environment_that_became_protected_is_not_changed_by_an_old_schedule() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let change = json!({"kind": "flag_config", "flag": "checkout", "environment": "development",
                        "config": on(), "version": 0});
    let body = json!({"title": "Open", "at": test.in_hours(1), "changes": [change]});
    let id = test.ok(&admin, "POST", "/projects/shop/schedules", body).await["id"].clone();
    test.ok(&admin, "PATCH", "/environments/development", json!({"protected": true})).await;
    test.make_due(&[id.as_str().unwrap()]).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert_eq!(test.schedules(&admin).await[0]["status"], "failed");
    assert_eq!(test.served("development", json!({})).await.1, None);
}

#[tokio::test]
async fn changes_of_a_blocked_organization_wait() {
    let (test, operator) = Test::new().await;
    let acme = stranger(&test, &operator, "acme").await;
    let flag = json!({"key": "checkout", "type": "boolean"});
    test.ok(&acme, "POST", "/projects/acme.web/flags", flag).await;
    let change = json!({"kind": "flag_config", "flag": "checkout", "environment": "development",
                        "config": on(), "version": 0});
    let body = json!({"title": "Open", "at": test.in_hours(1), "changes": [change]});
    let id = test.ok(&acme, "POST", "/projects/acme.web/schedules", body).await["id"].clone();
    let block = |blocked: bool| json!({"blocked": blocked});
    test.ok(&operator, "PATCH", "/all-organizations/acme", block(true)).await;
    test.make_due(&[id.as_str().unwrap()]).await;
    let scheduler = test.scheduler();
    assert!(!scheduler.apply_one().await.unwrap());
    test.ok(&operator, "PATCH", "/all-organizations/acme", block(false)).await;
    assert!(scheduler.apply_one().await.unwrap());
    let all = test.ok(&acme, "GET", "/projects/acme.web/schedules", json!({})).await;
    assert_eq!(all[0]["status"], "applied");
}

/// A server with one flag file, and what was asked of it.
#[derive(Default)]
struct Repository {
    /// The status and the body of the answer.
    answer: std::sync::Mutex<(u16, String)>,
    /// The `Authorization` header of every request.
    asked: std::sync::Mutex<Vec<String>>,
}

impl Repository {
    async fn start() -> (Arc<Self>, String) {
        use axum::extract::State;
        use axum::http::{HeaderMap, header};
        let repository = Arc::new(Self::default());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let file = |State(repository): State<Arc<Self>>, headers: HeaderMap| async move {
            assert!(headers[header::ACCEPT].to_str().unwrap().contains("vnd.github.raw"));
            let token = headers.get(header::AUTHORIZATION);
            let token = token.map_or("", |t| t.to_str().unwrap()).to_owned();
            repository.asked.lock().unwrap().push(token);
            let (status, body) = repository.answer.lock().unwrap().clone();
            let status = StatusCode::from_u16(status).unwrap();
            (status, [(header::LOCATION, "/elsewhere.json")], body)
        };
        let router = axum::Router::new()
            .route("/flags.json", axum::routing::get(file))
            .route("/elsewhere.json", axum::routing::get(file))
            .with_state(repository.clone());
        tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        (repository, format!("{address}/flags.json"))
    }

    fn serves(&self, status: u16, body: impl ToString) {
        *self.answer.lock().unwrap() = (status, body.to_string());
    }

    fn requests(&self) -> usize {
        self.asked.lock().unwrap().len()
    }
}

fn boolean(enabled: bool, variant: &str) -> Value {
    json!({"state": if enabled { "ENABLED" } else { "DISABLED" },
        "variants": {"on": true, "off": false}, "defaultVariant": variant})
}

const SOURCE: &str = "/projects/shop/git-sources/development";

impl Test {
    /// The operator may also reach the server of the test.
    async fn with_repository() -> (Self, User, Arc<Repository>, String) {
        let _ = biatec_control_plane::tls_provider().install_default();
        let (mut test, admin) = Self::new().await;
        test.app.webhook_targets = Targets { private: true };
        test.app.files =
            Arc::new(biatec_control_plane::git_source::Http { targets: test.app.webhook_targets });
        test.router = api::router(test.app.clone());
        test.shop(&admin).await;
        let (repository, url) = Repository::start().await;
        (test, admin, repository, url)
    }

    fn syncer(&self) -> Syncer {
        Syncer {
            db: self.app.db.clone(),
            clock: self.app.clock.clone(),
            files: self.app.files.clone(),
        }
    }

    /// As a minute later.
    async fn look_again(&self) {
        self.direct.run("update git_sources set lease_until = 0").await.unwrap();
        self.syncer().sync_due().await.unwrap();
    }

    async fn source(&self, user: &User) -> Value {
        let list = self.ok(user, "GET", "/projects/shop/git-sources", json!({})).await;
        list[0].clone()
    }

    async fn flag(&self, user: &User, key: &str) -> Value {
        self.ok(user, "GET", &format!("/projects/shop/flags/{key}"), json!({})).await
    }

    /// Whether the flag is on there.
    async fn is_on(&self, user: &User, key: &str, environment: &str) -> bool {
        let flag = self.flag(user, key).await;
        flag["environments"][environment]["config"]["enabled"] == true
    }
}

#[tokio::test]
async fn an_environment_follows_a_flag_file() {
    let (test, admin, repository, url) = Test::with_repository().await;
    let mut targeted = boolean(true, "off");
    targeted["targeting"] = json!({"if": [{"$ref": "staff"}, "on"]});
    let file = json!({"$evaluators": {"staff": {"==": [{"var": "staff"}, true]}},
        "metadata": {"team": "shop"},
        "flags": {"checkout": targeted, "banner": boolean(true, "on")}});
    repository.serves(200, &file);
    let source = json!({"url": url, "token": "secret-token"});
    test.ok(&admin, "PUT", SOURCE, source).await;
    let production = test.last_snapshot("shop", "production").await.unwrap().revision;
    test.syncer().sync_due().await.unwrap();

    assert_eq!(repository.asked.lock().unwrap()[0], "Bearer secret-token");
    let shown = test.source(&admin).await;
    assert_eq!((&shown["problem"], &shown["flag_problems"]), (&json!(""), &json!([])), "{shown}");
    assert!(shown["applied_at"].is_string() && shown["has_token"] == true, "{shown}");
    assert!(!shown.to_string().contains("secret-token"), "{shown}");
    let staff = test.served("development", json!({"staff": true})).await;
    assert_eq!(staff.1.as_deref(), Some("on"));
    let others = test.served("development", json!({})).await;
    assert_eq!(others.1.as_deref(), Some("off"));
    let banner = test.flag(&admin, "banner").await;
    assert_eq!(banner["metadata"]["team"], "shop");
    assert!(test.is_on(&admin, "banner", "development").await);
    assert!(!test.is_on(&admin, "banner", "production").await);
    // Nothing that others see has changed: the flags of production are as before.
    assert!(!test.is_on(&admin, "checkout", "production").await);
    // Only the new flag is in the snapshot of production, switched off.
    let after = test.last_snapshot("shop", "production").await.unwrap().revision;
    assert_eq!(after, production + 1);
    let log = test.ok(&admin, "GET", "/audit", json!({})).await.to_string();
    assert!(log.contains("git_source.apply") && log.contains("(git source)"), "{log}");
    assert!(!log.contains("secret-token"), "{log}");

    // A kill switch stays while the file does not change.
    let kill = "/projects/shop/flags/banner/environments/development/kill";
    test.ok(&admin, "POST", kill, json!({})).await;
    test.look_again().await;
    assert_eq!(repository.requests(), 2);
    assert!(!test.is_on(&admin, "banner", "development").await);
    // Not before the next minute, and not after a new start of the same settings either.
    test.syncer().sync_due().await.unwrap();
    assert_eq!(repository.requests(), 2);
    // Sync now applies it again.
    let shown = test.ok(&admin, "POST", &format!("{SOURCE}/sync"), json!({})).await;
    assert_eq!(shown["problem"], "", "{shown}");
    assert!(test.is_on(&admin, "banner", "development").await);

    // One that fails does not make the next reading apply the unchanged file.
    test.ok(&admin, "POST", kill, json!({})).await;
    repository.serves(503, "later");
    let shown = test.ok(&admin, "POST", &format!("{SOURCE}/sync"), json!({})).await;
    assert_eq!(shown["problem"], "status_503", "{shown}");
    repository.serves(200, &file);
    test.look_again().await;
    assert!(!test.is_on(&admin, "banner", "development").await);

    // Saving again, such as for a new token, keeps what was changed by hand.
    test.ok(&admin, "POST", kill, json!({})).await;
    test.ok(&admin, "PUT", SOURCE, json!({"url": url, "token": "another-token"})).await;
    test.look_again().await;
    assert!(!test.is_on(&admin, "banner", "development").await);
    test.ok(&admin, "POST", &format!("{SOURCE}/sync"), json!({})).await;

    // A flag that was made by hand is not touched, and one that has left the file is
    // switched off.
    let flag = json!({"key": "manual", "type": "boolean"});
    test.ok(&admin, "POST", "/projects/shop/flags", flag).await;
    let manual = "/projects/shop/flags/manual/environments/development?version=0";
    test.ok(&admin, "PUT", manual, on()).await;
    let checkout = test.flag(&admin, "checkout").await;
    repository.serves(200, json!({"flags": {"checkout": boolean(true, "on")}}));
    test.look_again().await;
    assert!(!test.is_on(&admin, "banner", "development").await);
    assert!(test.is_on(&admin, "manual", "development").await);
    let changed = test.flag(&admin, "checkout").await;
    // Only this environment, and nothing of the flag itself.
    assert_eq!(changed["version"], checkout["version"]);
    for environment in ["staging", "production"] {
        assert_eq!(changed["environments"][environment], checkout["environments"][environment]);
    }
    assert_eq!(test.served("development", json!({})).await.1.as_deref(), Some("on"));
}

#[tokio::test]
async fn flags_that_cannot_follow_the_file_are_reported() {
    let (test, admin, repository, url) = Test::with_repository().await;
    for key in ["old", "tested"] {
        let flag = json!({"key": key, "type": "boolean"});
        test.ok(&admin, "POST", "/projects/shop/flags", flag).await;
    }
    let path = "/projects/shop/flags/old?version=1";
    test.ok(&admin, "PATCH", path, json!({"archived": true})).await;
    let split = json!({"split": [{"variant": "on", "weight": 50_000},
        {"variant": "off", "weight": 50_000}]});
    let path = "/projects/shop/flags/tested/environments/development?version=0";
    test.ok(&admin, "PUT", path, json!({"enabled": true, "fallthrough": split})).await;
    let experiment = json!({"key": "e", "name": "e", "environment": "development",
        "flag": "tested", "control_variant": "off",
        "metrics": [{"event": "buy", "kind": "conversion"}]});
    test.ok(&admin, "POST", "/projects/shop/experiments", experiment).await;
    let start = "/projects/shop/experiments/e/start";
    test.ok(&admin, "POST", start, json!({})).await;

    let mut broken = boolean(true, "on");
    broken["targeting"] = json!({"no-such-operator": []});
    let mut typo = boolean(true, "on");
    typo["state"] = "ENABELD".into();
    let file = json!({"flags": {
        "checkout": {"state": "ENABLED", "variants": {"on": true, "off": false, "maybe": true},
            "defaultVariant": "on"},
        "old": boolean(true, "on"),
        "tested": boolean(true, "on"),
        "broken": broken,
        "typo": typo,
        "not a key": boolean(true, "on"),
        "fine": boolean(true, "on"),
    }});
    repository.serves(200, &file);
    test.ok(&admin, "PUT", SOURCE, json!({"url": url})).await;
    test.syncer().sync_due().await.unwrap();
    let shown = test.source(&admin).await;
    assert_eq!(
        shown["flag_problems"],
        json!([{"flag": "", "code": "key"}, {"flag": "broken", "code": "invalid"},
            {"flag": "checkout", "code": "variants"}, {"flag": "old", "code": "archived"},
            {"flag": "tested", "code": "experiment"}, {"flag": "typo", "code": "invalid"}]),
        "{shown}"
    );
    // The others follow.
    assert!(test.is_on(&admin, "fine", "development").await);
    assert!(!test.is_on(&admin, "checkout", "development").await);
    assert_eq!(test.flag(&admin, "checkout").await["variants"], json!({"on": true, "off": false}));
    assert_eq!(repository.asked.lock().unwrap()[0], "");

    // The file can switch off a flag under an experiment. A targeting that is no rule is not
    // taken for none.
    let mut listed = boolean(true, "on");
    listed["targeting"] = json!([true]);
    let file = json!({"flags": {"tested": boolean(false, "on"), "fine": listed}});
    repository.serves(200, &file);
    test.look_again().await;
    assert!(!test.is_on(&admin, "tested", "development").await);
    assert!(test.is_on(&admin, "fine", "development").await);
    let shown = test.source(&admin).await;
    assert_eq!(
        shown["flag_problems"],
        json!([{"flag": "fine", "code": "invalid"}, {"flag": "tested", "code": "experiment"}]),
        "{shown}"
    );
}

#[tokio::test]
async fn a_file_that_cannot_be_read_or_understood_changes_nothing() {
    let (test, admin, repository, url) = Test::with_repository().await;
    repository.serves(200, "no JSON, but a secret of the other side");
    test.ok(&admin, "PUT", SOURCE, json!({"url": url, "token": "t"})).await;
    let revision = test.served("development", json!({})).await.0;
    test.syncer().sync_due().await.unwrap();
    let shown = test.source(&admin).await;
    assert_eq!(shown["problem"], "format", "{shown}");
    assert!(!shown.to_string().contains("other side"), "{shown}");
    for (status, body, problem) in [
        (200, r#"{"flags": []}"#.to_owned(), "format"),
        (404, "no".to_owned(), "status_404"),
        // Not followed, so that the token goes nowhere else.
        (302, String::new(), "status_302"),
        (200, " ".repeat(SIZE + 1), "too_large"),
    ] {
        repository.serves(status, body);
        test.look_again().await;
        assert_eq!(test.source(&admin).await["problem"], problem);
    }
    assert_eq!(repository.requests(), 5);
    assert_eq!(test.served("development", json!({})).await.0, revision);

    // The token is only for the address that it was entered for.
    let other = json!({"url": format!("{url}?ref=main")});
    test.fails(&admin, "PUT", SOURCE, other, "invalid").await;
    test.ok(&admin, "PUT", SOURCE, json!({"url": url})).await;
    assert_eq!(test.source(&admin).await["has_token"], true);
    let other = json!({"url": format!("{url}?ref=main"), "token": ""});
    test.ok(&admin, "PUT", SOURCE, other).await;
    assert_eq!(test.source(&admin).await["has_token"], false);
    for token in ["two words", "line\nbreak"] {
        test.fails(&admin, "PUT", SOURCE, json!({"url": url, "token": token}), "invalid").await;
    }

    // Others than the operator reach only public addresses, with TLS.
    let acme = stranger(&test, &admin, "acme").await;
    let path = "/projects/acme.web/git-sources/development";
    for url in [
        url.as_str(),
        "http://example.com/flags.json",
        "https://127.0.0.1/flags.json",
        "https://[::1]/flags.json",
        "https://169.254.169.254/latest",
        "https://user:password@example.com/flags.json",
        "https://example.com/flags.json#part",
        "file:///etc/passwd",
    ] {
        test.fails(&acme, "PUT", path, json!({"url": url}), "invalid").await;
    }
    // A name is checked when it is used.
    let name = url.replace("http://127.0.0.1", "https://localhost");
    test.ok(&acme, "PUT", path, json!({"url": name})).await;
    let shown = test.ok(&acme, "POST", &format!("{path}/sync"), json!({})).await;
    assert_eq!(shown["problem"], "address", "{shown}");
    assert_eq!(repository.requests(), 5);

    test.ok(&admin, "DELETE", SOURCE, json!({})).await;
    test.fails(&admin, "DELETE", SOURCE, json!({}), "not_found").await;
    test.fails(&admin, "POST", &format!("{SOURCE}/sync"), json!({}), "not_found").await;
}

#[tokio::test]
async fn a_protected_environment_follows_no_file() {
    let (test, admin, repository, url) = Test::with_repository().await;
    repository.serves(200, json!({"flags": {"checkout": boolean(true, "on")}}));
    let path = "/projects/shop/git-sources/production";
    test.fails(&admin, "PUT", path, json!({"url": url}), "conflict").await;
    test.ok(&admin, "PUT", SOURCE, json!({"url": url})).await;
    test.ok(&admin, "PATCH", "/environments/development", json!({"protected": true})).await;
    test.syncer().sync_due().await.unwrap();
    assert_eq!(test.source(&admin).await["problem"], "protected");
    assert!(!test.is_on(&admin, "checkout", "development").await);
    // The token is not even sent.
    assert_eq!(repository.requests(), 0);
    test.ok(&admin, "PATCH", "/environments/development", json!({"protected": false})).await;
    test.look_again().await;
    assert_eq!(test.source(&admin).await["problem"], "");
    assert!(test.is_on(&admin, "checkout", "development").await);
}

/// A source does not outlast the rights of whoever set it up.
#[tokio::test]
async fn a_file_is_applied_only_while_its_author_may() {
    let (test, admin, repository, url) = Test::with_repository().await;
    repository.serves(200, json!({"flags": {"checkout": boolean(true, "on")}}));
    let source = json!({"url": url});
    // Changing flags is not enough, and neither is it in another environment.
    let eva = test.user(&admin, "eva", "editor", json!({"project": "shop"})).await;
    test.fails(&eva, "PUT", SOURCE, source.clone(), "forbidden").await;
    let scope = json!({"project": "shop", "environment": "staging"});
    let sam = test.user(&admin, "sam", "admin", scope).await;
    test.fails(&sam, "PUT", SOURCE, source.clone(), "forbidden").await;
    test.fails(&sam, "POST", &format!("{SOURCE}/sync"), json!({}), "forbidden").await;
    // Who only changes flags does not see what the address may hide.
    let secret = json!({"url": format!("{url}?private_token=hidden")});
    test.ok(&admin, "PUT", SOURCE, secret).await;
    assert!(test.source(&admin).await["url"].as_str().unwrap().ends_with("hidden"));
    assert_eq!(test.source(&eva).await["url"], url);

    let ann = test.user(&admin, "ann", "admin", json!({"project": "shop"})).await;
    test.ok(&ann, "PUT", SOURCE, source.clone()).await;
    let users = test.ok(&admin, "GET", "/users", Value::Null).await;
    let id = users.as_array().unwrap().iter().find(|u| u["username"] == "ann").unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    test.ok(&admin, "PATCH", &format!("/users/{id}"), json!({"disabled": true})).await;
    test.syncer().sync_due().await.unwrap();
    assert_eq!(test.source(&admin).await["problem"], "author");
    assert!(!test.is_on(&admin, "checkout", "development").await);
    assert_eq!(repository.requests(), 0);
    // Somebody who may takes it over.
    test.ok(&admin, "PUT", SOURCE, source).await;
    test.syncer().sync_due().await.unwrap();
    assert!(test.is_on(&admin, "checkout", "development").await);
}

/// What one organization may use also bounds what a file makes of it.
#[tokio::test]
async fn a_file_keeps_to_the_limits_of_the_organization() {
    struct Given(std::sync::Mutex<String>);
    #[async_trait]
    impl Files for Given {
        async fn get(&self, _: &str, _: &str, _: &str) -> Result<Vec<u8>, Unread> {
            Ok(self.0.lock().unwrap().clone().into_bytes())
        }
    }
    let (mut test, operator) = Test::new().await;
    let flags: serde_json::Map<String, Value> =
        (0..201).map(|i| (format!("f{i}"), boolean(true, "on"))).collect();
    let file = Arc::new(Given(json!({ "flags": flags }).to_string().into()));
    test.app.files = file.clone();
    test.router = api::router(test.app.clone());
    let acme = stranger(&test, &operator, "acme").await;
    let base = "/projects/acme.web";
    let path = format!("{base}/git-sources/development");
    let source = json!({"url": "https://example.com/flags.json"});
    test.ok(&acme, "PUT", &path, source).await;
    let sync = format!("{path}/sync");
    let shown = test.ok(&acme, "POST", &sync, json!({})).await;
    assert_eq!(shown["problem"], "limit", "{shown}");
    let flags = format!("{base}/flags");
    assert_eq!(test.ok(&acme, "GET", &flags, json!({})).await, json!([]));
    // All or nothing: 200 flags and one that is there already are too many.
    test.ok(&acme, "POST", &flags, json!({"key": "own", "type": "boolean"})).await;
    let mut all: serde_json::Map<String, Value> =
        (0..200).map(|i| (format!("f{i}"), boolean(true, "on"))).collect();
    *file.0.lock().unwrap() = json!({ "flags": all }).to_string();
    let shown = test.ok(&acme, "POST", &sync, json!({})).await;
    assert_eq!(shown["problem"], "limit", "{shown}");
    assert_eq!(test.ok(&acme, "GET", &flags, json!({})).await.as_array().unwrap().len(), 1);
    all.retain(|key, _| key == "f0");
    *file.0.lock().unwrap() = json!({ "flags": all }).to_string();
    let shown = test.ok(&acme, "POST", &sync, json!({})).await;
    assert_eq!(shown["problem"], "", "{shown}");
    // A blocked organization changes nothing.
    let block = json!({"blocked": true});
    test.ok(&operator, "PATCH", "/all-organizations/acme", block).await;
    test.direct.run("update git_sources set content_hash = '', lease_until = 0").await.unwrap();
    assert!(test.app.db.due_git_sources(i64::MAX, 10).await.unwrap().is_empty());
}

/// Reports requests of these projects, as an edge does.
async fn report_requests(test: &Test, operator: &User, counts: &[(&str, u64)]) {
    let name = format!("edge-{}", uuid::Uuid::new_v4().simple());
    let edge = json!({"environment": "development", "name": name});
    let key = test.ok(operator, "POST", "/edge-keys", edge).await["key"].clone();
    test.app.hub.refresh().await.unwrap();
    let sync = SyncApi { telemetry: test.app.db.clone(), hub: test.app.hub.clone() };
    let requests = counts
        .iter()
        .map(|(project, count)| RequestCount { project: (*project).into(), count: *count });
    let batch = ReportEventsRequest {
        batch_id: uuid::Uuid::new_v4().to_string(),
        requests: requests.collect(),
        ..Default::default()
    };
    let mut request = tonic::Request::new(batch);
    let bearer = format!("Bearer {}", key.as_str().unwrap()).parse().unwrap();
    request.metadata_mut().insert("authorization", bearer);
    sync.report_events(request).await.unwrap();
}

fn billing_details(country: &str, vat_id: &str) -> Value {
    json!({"company": "Acme s.r.o.", "street": "Hlavna 1", "city": "Kosice",
        "postal_code": "040 01", "country": country, "registration_id": "87654321",
        "vat_id": vat_id, "email": "invoices@acme.example", "accept_terms": true})
}

/// A test with billing, and the month that is running.
async fn with_billing(settings: billing::Settings) -> (Test, User, billing::Period) {
    let (mut test, operator) = Test::new().await;
    test.app.billing = Some(Arc::new(settings));
    test.router = api::router(test.app.clone());
    (test, operator, billing::Period::of(billing::today(&SystemClock)))
}

/// When the invoices of `month` are issued: the fifth day of the next one.
fn after(month: billing::Period) -> Arc<At> {
    let seconds = month.end().midnight().assume_utc().unix_timestamp() + 4 * 86_400;
    Arc::new(At(seconds * 1000))
}

fn issuer(test: &Test, month: billing::Period) -> billing::Issuer {
    let settings = test.app.billing.clone().unwrap();
    billing::Issuer { db: test.app.db.clone(), settings, clock: after(month) }
}

async fn invoices_of(test: &Test, user: &User) -> Vec<Value> {
    let billing = test.ok(user, "GET", "/billing", json!({})).await;
    billing["invoices"].as_array().unwrap().clone()
}

/// A seller registered under §7a says so, and moves the tax to a business abroad.
#[tokio::test]
async fn invoices_say_how_the_tax_is_handled() {
    let settings = billing::Settings {
        vat: billing::Vat::Registered7a,
        countries: vec!["SK".into(), "CZ".into()],
        note: "Thank you.".into(),
        ..billed()
    };
    let (test, operator, month) = with_billing(settings).await;
    let buyers = [("abroad", "CZ", "CZ12345678"), ("home", "SK", "SK12"), ("person", "CZ", "")];
    let mut users = vec![];
    for (name, country, vat_id) in buyers {
        let user = stranger(&test, &operator, name).await;
        test.ok(&user, "PUT", "/billing/account", billing_details(country, vat_id)).await;
        users.push(user);
    }
    let counts = [("abroad.web", 1_000_000), ("home.web", 1_000_000), ("person.web", 1_000_000)];
    report_requests(&test, &operator, &counts).await;
    issuer(&test, month).issue_due().await.unwrap();

    for (user, reversed) in users.iter().zip([true, false, false]) {
        let invoices = invoices_of(&test, user).await;
        let notes: Vec<_> = invoices[0]["document"]["notes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|note| note.as_str().unwrap())
            .collect();
        assert!(notes[0].contains("section 7a"), "{notes:?}");
        assert_eq!(notes.iter().any(|note| note.contains("Reverse charge")), reversed, "{notes:?}");
        assert_eq!(notes.last(), Some(&"Thank you."), "{notes:?}");
        assert_eq!(notes.len(), if reversed { 3 } else { 2 });
    }
}

/// What was used before the organization accepted the terms is not billed.
#[tokio::test]
async fn only_the_days_since_the_terms_were_accepted_are_billed() {
    let (test, operator, month) = with_billing(billed()).await;
    let acme = stranger(&test, &operator, "acme").await;
    let late = stranger(&test, &operator, "late").await;
    for user in [&acme, &late] {
        test.ok(user, "PUT", "/billing/account", billing_details("SK", "")).await;
    }
    let day = |d: u8| billing::day(month.first_day().replace_day(d).unwrap());
    // One report for each day, moved there before the next one arrives.
    let counts = [("acme.web", 1_000_000), ("late.web", 1_000_000)];
    report_requests(&test, &operator, &counts).await;
    test.direct.run("update api_requests set day = '2000-01-01'").await.unwrap();
    report_requests(&test, &operator, &[("acme.web", 2_000_000)]).await;
    let moved = format!("update api_requests set day = '{}' where day <> '2000-01-01'", day(20));
    test.direct.run(&moved).await.unwrap();
    let moved = format!("update api_requests set day = '{}' where day = '2000-01-01'", day(10));
    test.direct.run(&moved).await.unwrap();
    for (name, accepted) in [("acme", day(15)), ("late", billing::day(month.end()))] {
        let statement = format!(
            "update billing_accounts set accepted_on = '{accepted}' where organization = '{name}'"
        );
        assert_eq!(test.direct.run(&statement).await.unwrap(), 1);
    }
    issuer(&test, month).issue_due().await.unwrap();

    let invoices = invoices_of(&test, &acme).await;
    assert_eq!(invoices.len(), 1);
    assert_eq!(
        (&invoices[0]["requests"], &invoices[0]["amount_cents"]),
        (&json!(2_000_000), &json!(995))
    );
    assert_eq!(invoices[0]["document"]["billed_from"], day(15));
    assert_eq!(invoices[0]["document"]["period_start"], day(1));
    // Accepted only after the month: nothing of it.
    assert_eq!(invoices_of(&test, &late).await, Vec::<Value>::new());
}

/// A smaller amount than the minimum is not invoiced, and not carried to later.
#[tokio::test]
async fn a_month_below_the_minimum_is_settled_without_an_invoice() {
    let (mut test, operator, month) = with_billing(billed()).await;
    let acme = stranger(&test, &operator, "acme").await;
    test.ok(&acme, "PUT", "/billing/account", billing_details("SK", "")).await;
    // Twenty cents, and the minimum is one euro.
    report_requests(&test, &operator, &[("acme.web", 50_000)]).await;
    issuer(&test, month).issue_due().await.unwrap();
    assert_eq!(invoices_of(&test, &acme).await, Vec::<Value>::new());

    // Also a minimum that is lowered later does not bring it back.
    let prices = billing::Prices { minimum_cents: 0, ..Default::default() };
    test.app.billing = Some(Arc::new(billing::Settings { prices, ..billed() }));
    test.direct.run("delete from month_prices").await.unwrap();
    issuer(&test, month).issue_due().await.unwrap();
    assert_eq!(test.direct.number("select count(*) from invoices").await, 0);
}

/// Prices that cannot be read are not replaced by others: the month waits.
#[tokio::test]
async fn unreadable_prices_hold_up_invoices_and_stops() {
    let (test, operator, month) = with_billing(billed()).await;
    let acme = stranger(&test, &operator, "acme").await;
    test.ok(&acme, "PUT", "/billing/account", billing_details("SK", "")).await;
    report_requests(&test, &operator, &[("acme.web", 1_000_000)]).await;
    test.app.db.plan_month_prices(&month.to_string(), "{}").await.unwrap();

    let error = issuer(&test, month).issue_due().await.unwrap_err();
    assert!(matches!(&error, Error::Internal(m) if m.contains(&month.to_string())), "{error:?}");
    assert_eq!(test.direct.number("select count(*) from invoices").await, 0);
    let enforcer = billing::Enforcer {
        db: test.app.db.clone(),
        settings: test.app.billing.clone(),
        clock: Arc::new(SystemClock),
    };
    assert!(matches!(enforcer.enforce().await, Err(Error::Internal(_))));

    // Once they are mended, the invoice is made.
    let prices = json!(billing::Prices::default()).to_string();
    test.app.db.plan_month_prices(&month.to_string(), &prices).await.unwrap();
    issuer(&test, month).issue_due().await.unwrap();
    assert_eq!(invoices_of(&test, &acme).await[0]["amount_cents"], 495);
}

/// Waits until a task in the background has done its work.
async fn until(test: &Test, query: &str, wanted: i64) {
    for _ in 0..1000 {
        if test.direct.number(query).await == wanted {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("{query} never gave {wanted}");
}

/// The issuer that runs all the time notes the present prices for the next month, also when
/// others were planned, and issues what is due at once.
#[tokio::test]
async fn the_issuer_plans_the_next_month_when_it_starts() {
    let (test, operator, month) = with_billing(billed()).await;
    let acme = stranger(&test, &operator, "acme").await;
    test.ok(&acme, "PUT", "/billing/account", billing_details("SK", "")).await;
    report_requests(&test, &operator, &[("acme.web", 1_000_000)]).await;
    // As the issuer sees it, `month` is over and the one after it is running.
    let next = billing::Period::of(billing::Period::of(month.end()).end()).to_string();
    let planned = billing::Prices { free: 1, ..Default::default() };
    test.app.db.plan_month_prices(&next, &json!(planned).to_string()).await.unwrap();

    let running = tokio::spawn(Arc::new(issuer(&test, month)).run());
    until(&test, "select count(*) from invoices", 1).await;
    running.abort();
    let noted = test.app.db.month_prices(&next).await.unwrap().unwrap();
    let noted: billing::Prices = serde_json::from_str(&noted).unwrap();
    assert_eq!(noted, billing::Prices::default());
}

/// The enforcer stops by itself, and switching billing off lifts every stop.
#[tokio::test]
async fn without_billing_nobody_stays_stopped() {
    let (test, operator, month) = with_billing(billed()).await;
    let _acme = stranger(&test, &operator, "acme").await;
    report_requests(&test, &operator, &[("acme.web", 10_001)]).await;
    let first = month.first_day();
    let moved = format!("update api_requests set day = '{}'", billing::day(first));
    test.direct.run(&moved).await.unwrap();
    let later = first.midnight().assume_utc().unix_timestamp() + 4 * 86_400;
    let enforcer = |settings| billing::Enforcer {
        db: test.app.db.clone(),
        settings,
        clock: Arc::new(At(later * 1000)),
    };
    let stops = "select count(*) from billing_stops";
    let running = tokio::spawn(Arc::new(enforcer(test.app.billing.clone())).run());
    until(&test, stops, 1).await;
    running.abort();

    let snapshots = "select count(*) from snapshots where project = 'acme.web'";
    let before = test.direct.number(snapshots).await;
    enforcer(None).enforce().await.unwrap();
    assert_eq!(test.direct.number(stops).await, 0);
    // The edges hear it.
    assert!(test.direct.number(snapshots).await > before);
}

#[tokio::test]
async fn a_file_that_nobody_serves_is_a_problem_of_the_connection() {
    let (test, admin, _repository, _) = Test::with_repository().await;
    // Nothing listens on this port, and no test can be given it.
    let closed = "127.0.0.1:1";
    let url = format!("http://{closed}/flags.json");
    test.ok(&admin, "PUT", SOURCE, json!({"url": url, "token": "t"})).await;
    test.syncer().sync_due().await.unwrap();
    assert_eq!(test.source(&admin).await["problem"], "connection");
}

/// The syncer that runs all the time reads what is due without being asked.
#[tokio::test]
async fn the_running_syncer_applies_a_file() {
    let (test, admin, repository, url) = Test::with_repository().await;
    repository.serves(200, json!({"flags": {"checkout": boolean(true, "on")}}));
    test.ok(&admin, "PUT", SOURCE, json!({"url": url})).await;
    let running = tokio::spawn(Arc::new(test.syncer()).run());
    let applied = "select count(*) from git_sources where content_hash <> ''";
    until(&test, applied, 1).await;
    running.abort();
    assert!(test.is_on(&admin, "checkout", "development").await);
}

/// Numbers are the same however the file writes them, and a rule that is too large for one
/// organization stays out, as does a file whose references grow too large.
#[tokio::test]
async fn a_file_is_compared_by_value_and_bounded_in_size() {
    struct Given(std::sync::Mutex<String>);
    #[async_trait]
    impl Files for Given {
        async fn get(&self, _: &str, _: &str, _: &str) -> Result<Vec<u8>, Unread> {
            Ok(self.0.lock().unwrap().clone().into_bytes())
        }
    }
    let (mut test, operator) = Test::new().await;
    let file = Arc::new(Given(Default::default()));
    test.app.files = file.clone();
    test.router = api::router(test.app.clone());
    let acme = stranger(&test, &operator, "acme").await;
    let base = "/projects/acme.web";
    let ratio = json!({"key": "ratio", "type": "number", "variants": {"low": 1, "high": 2}});
    test.ok(&acme, "POST", &format!("{base}/flags"), ratio).await;
    let path = format!("{base}/git-sources/development");
    let source = json!({"url": "https://example.com/flags.json"});
    test.ok(&acme, "PUT", &path, source).await;
    let sync = format!("{path}/sync");

    let names: Vec<String> = (0..10_000).map(|i| format!("customer-{i:05}")).collect();
    let mut huge = boolean(true, "off");
    huge["targeting"] = json!({"if": [{"in": [{"var": "id"}, names]}, "on"]});
    let ratio = json!({"state": "ENABLED", "variants": {"low": 1.0, "high": 2.0},
        "defaultVariant": "high"});
    *file.0.lock().unwrap() = json!({"flags": {"ratio": ratio, "huge": huge}}).to_string();
    let shown = test.ok(&acme, "POST", &sync, json!({})).await;
    assert_eq!(shown["problem"], "", "{shown}");
    let problems = json!([{"flag": "huge", "code": "too_large"}]);
    assert_eq!(shown["flag_problems"], problems, "{shown}");
    let flag = test.ok(&acme, "GET", &format!("{base}/flags/ratio"), json!({})).await;
    let config = &flag["environments"]["development"]["config"];
    assert_eq!(config["fallthrough"]["variant"], "high", "{flag}");

    // A small file that expands to more than a snapshot can hold changes nothing.
    let names: Vec<String> = (0..600).map(|i| format!("customer-{i:05}")).collect();
    let mut referring = boolean(true, "off");
    referring["targeting"] = json!({"if": [{"$ref": "listed"}, "on"]});
    let flags: serde_json::Map<String, Value> =
        (0..150).map(|i| (format!("f{i}"), referring.clone())).collect();
    let evaluators = json!({"listed": {"in": [{"var": "id"}, names]}});
    *file.0.lock().unwrap() = json!({"$evaluators": evaluators, "flags": flags}).to_string();
    let shown = test.ok(&acme, "POST", &sync, json!({})).await;
    assert_eq!(shown["problem"], "too_large", "{shown}");
    let all = test.ok(&acme, "GET", &format!("{base}/flags"), json!({})).await;
    assert_eq!(all.as_array().unwrap().len(), 1, "{all}");
}

/// Somebody who may change one environment but not make flags follows a file with the flags
/// that exist.
#[tokio::test]
async fn a_file_creates_flags_only_for_an_author_who_may() {
    let (test, admin, repository, url) = Test::with_repository().await;
    let manage = json!({"permissions": ["project_manage"]});
    test.ok(&admin, "PUT", "/custom-roles/keeper", manage).await;
    let user = json!({"username": "kim", "password": PASSWORD});
    let id = test.ok(&admin, "POST", "/users", user).await["id"].clone();
    let keeper = json!({"user_id": id, "custom_role": "keeper", "project": "shop"});
    test.ok(&admin, "POST", "/role-bindings", keeper).await;
    let editor = json!({"user_id": id, "role": "editor", "project": "shop",
        "environment": "development"});
    test.ok(&admin, "POST", "/role-bindings", editor).await;
    let kim = test.login("kim").await;

    let file = json!({"flags": {"checkout": boolean(true, "on"), "new": boolean(true, "on")}});
    repository.serves(200, &file);
    test.ok(&kim, "PUT", SOURCE, json!({"url": url})).await;
    test.syncer().sync_due().await.unwrap();
    let shown = test.source(&admin).await;
    let problems = json!([{"flag": "new", "code": "create_right"}]);
    assert_eq!((&shown["problem"], &shown["flag_problems"]), (&json!(""), &problems), "{shown}");
    assert!(test.is_on(&admin, "checkout", "development").await);
    test.fails(&admin, "GET", "/projects/shop/flags/new", json!({}), "not_found").await;
}

/// Slow servers of one organization must not take all the places of a replica.
#[tokio::test]
async fn one_organization_reads_only_some_files_at_once() {
    #[derive(Default)]
    struct Counting(std::sync::Mutex<Vec<String>>);
    #[async_trait]
    impl Files for Counting {
        async fn get(&self, _: &str, url: &str, _: &str) -> Result<Vec<u8>, Unread> {
            self.0.lock().unwrap().push(url.to_owned());
            Err(Unread::Timeout)
        }
    }
    let (mut test, admin) = Test::new().await;
    let files = Arc::new(Counting::default());
    test.app.files = files.clone();
    test.router = api::router(test.app.clone());
    for project in ["shop", "blog"] {
        let body = json!({"key": project, "name": project});
        test.ok(&admin, "POST", "/projects", body).await;
        for environment in ["development", "staging", "production"] {
            // Production needs an approval, so that no file may change it.
            if environment == "production" {
                continue;
            }
            let path = format!("/projects/{project}/git-sources/{environment}");
            let url = format!("https://example.com/{project}/{environment}.json");
            test.ok(&admin, "PUT", &path, json!({"url": url})).await;
        }
    }
    let docs = json!({"key": "docs", "name": "docs"});
    test.ok(&admin, "POST", "/projects", docs).await;
    let path = "/projects/docs/git-sources/development";
    test.ok(&admin, "PUT", path, json!({"url": "https://example.com/docs.json"})).await;

    let syncer =
        Syncer { db: test.app.db.clone(), clock: test.app.clock.clone(), files: files.clone() };
    syncer.sync_due().await.unwrap();
    assert_eq!(files.0.lock().unwrap().len(), 4);
    // The others are still due, and have their turn.
    syncer.sync_due().await.unwrap();
    let mut asked = files.0.lock().unwrap().clone();
    asked.sort();
    asked.dedup();
    assert_eq!(asked.len(), 5);
    let shown = test.ok(&admin, "GET", "/projects/docs/git-sources", json!({})).await;
    assert_eq!(shown[0]["problem"], "timeout", "{shown}");
}

/// The series of a rollout of 10, 50 and 100 percent that watches errors, with its steps.
async fn guarded_rollout(test: &Test, admin: &User, action: &str) -> (uuid::Uuid, Vec<String>) {
    let off = json!({"enabled": true, "fallthrough": {"variant": "off"}});
    test.ok(admin, "PUT", &format!("{DEVELOPMENT}?version=0"), off).await;
    let made = test.ok(admin, "POST", "/projects/shop/rollouts", guarded(test, action)).await;
    let series = made["series"].as_str().unwrap().parse().unwrap();
    let ids =
        test.schedules(admin).await.iter().map(|s| s["id"].as_str().unwrap().to_owned()).collect();
    (series, ids)
}

fn guarded(test: &Test, action: &str) -> Value {
    let steps: Vec<Value> = [(1, 10.0), (2, 50.0), (3, 100.0)]
        .iter()
        .map(|(hours, percent)| json!({"at": test.in_hours(*hours), "percent": percent}))
        .collect();
    let metric = json!({"event": "error", "kind": "conversion", "lower_is_better": true});
    json!({"title": "Checkout", "flag": "checkout", "environment": "development", "to": "on",
           "steps": steps, "guard": {"metrics": [metric], "action": action, "min_units": 30}})
}

/// What edges would report of a step: `units` of the new and of the old variant, of which
/// `errors` had an error.
async fn reports(test: &Test, series: uuid::Uuid, units: [u32; 2], errors: [u32; 2]) {
    let mut tx = test.app.db.begin().await.unwrap();
    let window = tx.guard(series).await.unwrap().expect("no measurement");
    tx.rollback().await.unwrap();
    let now = test.app.clock.unix() * 1_000;
    let mut request = ReportEventsRequest::default();
    for (variant, units, errors) in [("on", units[0], errors[0]), ("off", units[1], errors[1])] {
        for number in 0..units {
            let unit = format!("{}-{variant}-{number}", window.id);
            request.exposures.push(Exposure {
                experiment_id: window.id.to_string(),
                unit: unit.clone(),
                variant: variant.into(),
                timestamp_ms: now,
            });
            if number < errors {
                request.metrics.push(MetricEvent {
                    project: "shop".into(),
                    name: "error".into(),
                    unit,
                    value: 1.0,
                    timestamp_ms: now + 1,
                    fields_json: String::new(),
                });
            }
        }
    }
    let batch = uuid::Uuid::new_v4();
    biatec_control_plane::events::store(&*test.app.db, batch, "development", request)
        .await
        .unwrap();
}

/// Looks again at what waits for data.
async fn release(test: &Test) {
    let update = "update scheduled_changes set retry_at = null where status = 'waiting'";
    test.direct.run(update).await.unwrap();
}

async fn share_in_development(test: &Test, admin: &User) -> Value {
    test.environment(admin, "development").await["config"]["fallthrough"].clone()
}

#[tokio::test]
async fn a_guarded_rollout_waits_for_data_and_pauses_on_harm() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let (series, ids) = guarded_rollout(&test, &admin, "pause").await;
    let states = || async {
        let all = test.schedules(&admin).await;
        let of = |id: &String| all.iter().find(|s| s["id"] == id.as_str()).unwrap().clone();
        ids.iter().map(of).collect::<Vec<_>>()
    };
    let status = |states: &[Value]| {
        states.iter().map(|s| s["status"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };

    // The first step has nothing to compare with, and runs on time.
    test.make_due(&[&ids[0]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    guard::tend(&test.app.db, true).await.unwrap();
    // The measurement is not an experiment that people see.
    let experiments = test.ok(&admin, "GET", "/projects/shop/experiments", json!({})).await;
    assert_eq!(experiments, json!([]));
    let hidden = format!("/projects/shop/experiments/rollout-{}/results", series.simple());
    test.fails(&admin, "GET", &hidden, json!({}), "not_found").await;

    // The next step is due, and there is no data yet.
    test.make_due(&[&ids[1]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert!(!scheduler.apply_one().await.unwrap());
    let held = states().await;
    assert_eq!(status(&held), ["applied", "waiting", "waiting"]);
    assert!(held[1]["outcome"].as_str().unwrap().contains("waiting for data"), "{held:?}");

    // Enough units, and no difference: it goes on.
    reports(&test, series, [40, 360], [1, 9]).await;
    let path = format!("/projects/shop/schedules/{}/guard", ids[2]);
    let seen = test.ok(&admin, "GET", &path, json!({})).await;
    assert_eq!(seen["reading"]["state"], "healthy", "{seen}");
    assert_eq!(
        (&seen["reading"]["control_units"], &seen["reading"]["treatment_units"]),
        (&json!(360), &json!(40))
    );
    release(&test).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert_eq!(status(&states().await), ["applied", "applied", "waiting"]);

    // Measured afresh for the new share.
    guard::tend(&test.app.db, true).await.unwrap();
    let seen = test.ok(&admin, "GET", &path, json!({})).await;
    assert_eq!(seen["reading"]["control_units"], 0, "{seen}");

    // Far more errors with the new variant: paused, without waiting for the next step.
    reports(&test, series, [200, 200], [120, 4]).await;
    guard::tend(&test.app.db, true).await.unwrap();
    let paused = states().await;
    assert_eq!(status(&paused), ["applied", "applied", "paused"]);
    assert_eq!(paused[2]["outcome"], "significantly worse: error");
    let split = share_in_development(&test, &admin).await;
    assert_eq!(split["split"][0]["weight"], 50_000, "{split}");
    let log = test.ok(&admin, "GET", "/audit?project=shop", json!({})).await;
    let entry = log.as_array().unwrap().iter().find(|e| e["action"] == "schedule.pause").unwrap();
    assert_eq!(entry["after"]["guard"], "significantly worse: error", "{entry}");

    // Looked at by a person and resumed: what was measured before does not pause it again.
    let resume = format!("/projects/shop/schedules/{}/resume", ids[2]);
    test.ok(&admin, "POST", &resume, json!({})).await;
    guard::tend(&test.app.db, true).await.unwrap();
    assert_eq!(status(&states().await), ["applied", "applied", "waiting"]);
    reports(&test, series, [200, 200], [3, 4]).await;
    test.make_due(&[&ids[2]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert_eq!(share_in_development(&test, &admin).await, json!({"variant": "on"}));
    // Over: nothing is measured any more.
    guard::tend(&test.app.db, true).await.unwrap();
    let mut tx = test.app.db.begin().await.unwrap();
    assert!(tx.guard(series).await.unwrap().is_none());
}

#[tokio::test]
async fn a_guarded_rollout_turns_back_by_itself_when_that_was_chosen() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let (series, ids) = guarded_rollout(&test, &admin, "rollback").await;
    test.make_due(&[&ids[0]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    guard::tend(&test.app.db, false).await.unwrap();
    reports(&test, series, [100, 900], [60, 18]).await;
    // Found when the step is due, before the watcher has looked.
    test.make_due(&[&ids[1]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    assert_eq!(share_in_development(&test, &admin).await, json!({"variant": "off"}));
    let all = test.schedules(&admin).await;
    let cancelled = all.iter().filter(|s| s["status"] == "cancelled").count();
    assert_eq!(cancelled, 2, "{all:?}");
    let mut tx = test.app.db.begin().await.unwrap();
    assert!(tx.guard(series).await.unwrap().is_none());
}

#[tokio::test]
async fn a_flag_has_one_measurement_in_an_environment() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let (first, ids) = guarded_rollout(&test, &admin, "pause").await;
    test.make_due(&[&ids[0]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    // The flag is set back by hand, and a second rollout of it is planned, with the same share.
    let version = test.environment(&admin, "development").await["version"].clone();
    let off = json!({"enabled": true, "fallthrough": {"variant": "off"}});
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version={version}"), off).await;
    let second = test.ok(&admin, "POST", "/projects/shop/rollouts", guarded(&test, "pause")).await;
    let second: uuid::Uuid = second["series"].as_str().unwrap().parse().unwrap();
    let all = test.schedules(&admin).await;
    let step =
        all.iter().find(|s| s["series"] == second.to_string().as_str() && s["status"] == "waiting");
    let step = step.unwrap()["id"].as_str().unwrap().to_owned();
    test.make_due(&[&step]).await;
    assert!(scheduler.apply_one().await.unwrap());
    let measured = || async {
        let mut tx = test.app.db.begin().await.unwrap();
        let of =
            (tx.guard(first).await.unwrap().is_some(), tx.guard(second).await.unwrap().is_some());
        tx.rollback().await.unwrap();
        of
    };
    // Whoever is measured first keeps it, as long as both wait.
    guard::tend(&test.app.db, false).await.unwrap();
    guard::tend(&test.app.db, false).await.unwrap();
    let (a, b) = measured().await;
    assert!(a != b, "{a} {b}");

    // The one that waits takes it from the one that is paused.
    let holder = if a { first } else { second };
    let mut paused = test
        .schedules(&admin)
        .await
        .into_iter()
        .filter(|s| s["series"] == holder.to_string().as_str() && s["status"] == "waiting");
    let id = paused.next().unwrap()["id"].as_str().unwrap().to_owned();
    let pause = format!("/projects/shop/schedules/{id}/pause");
    test.ok(&admin, "POST", &pause, json!({})).await;
    guard::tend(&test.app.db, false).await.unwrap();
    assert_eq!(measured().await, (!a, !b));
}

#[tokio::test]
async fn a_held_step_fails_when_its_author_may_not_make_it_any_more() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let token = User(test.token(&admin, "admin", json!({})).await);
    let (_, ids) = guarded_rollout(&test, &token, "pause").await;
    test.make_due(&[&ids[0]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    let listed = test.ok(&admin, "GET", "/tokens", json!({})).await;
    let revoke = format!("/tokens/{}", listed[0]["id"].as_str().unwrap());
    test.ok(&admin, "DELETE", &revoke, json!({})).await;
    // There is no data, which alone would hold it back.
    test.make_due(&[&ids[1]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    let all = test.schedules(&admin).await;
    let step = all.iter().find(|s| s["id"] == ids[1].as_str()).unwrap();
    assert_eq!(step["status"], "failed", "{step}");
}

#[tokio::test]
async fn a_guard_is_part_of_a_rollout_and_is_checked() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let off = json!({"enabled": true, "fallthrough": {"variant": "off"}});
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=0"), off).await;
    let path = "/projects/shop/rollouts";
    let refused = |change: fn(&mut Value)| {
        let mut plan = guarded(&test, "pause");
        change(&mut plan);
        plan
    };
    for plan in [
        refused(|p| p["guard"]["metrics"] = json!([])),
        refused(|p| p["guard"]["metrics"][0]["event"] = json!("")),
        refused(|p| p["guard"]["min_units"] = json!(29)),
        // Every share below 100 percent is followed by a step that can be held back.
        refused(|p| p["steps"][2]["percent"] = json!(90)),
        refused(|p| p["steps"] = json!([p["steps"][2]])),
    ] {
        test.fails(&admin, "POST", path, plan, "invalid").await;
    }
    let step = json!({"kind": "guarded_rollout", "flag": "checkout", "environment": "development",
        "from": "off", "to": "on", "previous": 0, "percent": 1000,
        "guard": {"metrics": [{"event": "error", "kind": "conversion"}]}});
    let at = json!({"title": "Alone", "at": test.in_hours(1), "changes": [step]});
    test.fails(&admin, "POST", "/projects/shop/schedules", at, "invalid").await;
    let proposal = json!({"title": "Alone", "changes": [step]});
    test.fails(&admin, "POST", "/projects/shop/change-requests", proposal, "invalid").await;
}

#[tokio::test]
async fn a_guarded_step_waits_while_the_flag_is_off_and_a_person_is_not_overruled() {
    let (test, admin) = Test::new().await;
    test.shop(&admin).await;
    let scheduler = test.scheduler();
    let (series, ids) = guarded_rollout(&test, &admin, "rollback").await;
    test.make_due(&[&ids[0]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    guard::tend(&test.app.db, false).await.unwrap();
    reports(&test, series, [40, 360], [0, 0]).await;

    // Switched off, perhaps because of the new variant: its share does not grow meanwhile.
    let flag = |enabled: bool| {
        json!({"enabled": enabled, "fallthrough": {"split": [
            {"variant": "on", "weight": 10000}, {"variant": "off", "weight": 90000}]}})
    };
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=2"), flag(false)).await;
    test.make_due(&[&ids[1]]).await;
    assert!(scheduler.apply_one().await.unwrap());
    let all = test.schedules(&admin).await;
    let held = all.iter().find(|s| s["id"] == ids[1].as_str()).unwrap();
    assert_eq!(held["status"], "waiting");
    assert_eq!(
        held["outcome"], "waiting: the flag is switched off, archived or has custom targeting",
        "{held}"
    );
    test.ok(&admin, "PUT", &format!("{DEVELOPMENT}?version=3"), flag(true)).await;

    // Paused by a person. Every unit of the new variant fails and none of the old one, which
    // leaves no spread for the test and is harm all the same: noted, and nothing is undone.
    guard::tend(&test.app.db, false).await.unwrap();
    test.ok(&admin, "POST", &format!("/projects/shop/schedules/{}/pause", ids[2]), json!({})).await;
    reports(&test, series, [40, 360], [40, 0]).await;
    guard::tend(&test.app.db, true).await.unwrap();
    let all = test.schedules(&admin).await;
    let paused = all.iter().find(|s| s["id"] == ids[1].as_str()).unwrap();
    assert_eq!(paused["status"], "paused", "{all:?}");
    assert_eq!(paused["outcome"], "significantly worse: error");
    let split = share_in_development(&test, &admin).await;
    assert_eq!(split["split"][0]["weight"], 10_000, "{split}");
}
