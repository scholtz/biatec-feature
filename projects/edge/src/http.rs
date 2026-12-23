//! OpenFeature Remote Evaluation Protocol (OFREP) and event collection.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use biatec_engine::{Evaluation, EvaluationError};
use biatec_proto::sync::SdkKeyKind;
use biatec_proto::{auth, sha256};
use futures::Stream;
use serde::Deserialize;
use serde_json::{Value, json};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;

use crate::events::{Events, unit};
use crate::store::{Project, Store, unix_now};
use crate::upstream::Upstream;

const MAX_BODY_BYTES: usize = 256 * 1024;
const MAX_EVENTS_PER_REQUEST: usize = 1_000;

#[derive(Clone)]
pub struct App {
    pub store: Arc<Store>,
    pub events: Arc<Events>,
}

pub fn router(app: App, cors_origins: &[String]) -> Router {
    let origins = match cors_origins.iter().any(|o| o == "*") {
        true => AllowOrigin::any(),
        false => AllowOrigin::list(cors_origins.iter().filter_map(|o| o.parse().ok())),
    };
    // Keys travel in headers and cookies are not used, so CORS only limits
    // which sites may use a client key from a browser.
    let cors = CorsLayer::new()
        .allow_origin(origins)
        .allow_methods([Method::GET, Method::POST])
        .allow_headers([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::IF_NONE_MATCH,
            HeaderName::from_static("x-api-key"),
        ])
        .expose_headers([header::ETAG])
        .max_age(Duration::from_secs(3600));
    Router::new()
        .route("/ofrep/v1/evaluate/flags/{key}", post(evaluate_one))
        .route("/ofrep/v1/evaluate/flags", post(evaluate_all))
        .route("/ofrep/v1/stream", get(stream))
        .route("/v1/events", post(collect))
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES))
        .layer(cors)
        .with_state(app)
}

/// Probes and metrics, on a port that is not exposed publicly.
pub fn internal(app: App, upstream: Arc<Upstream>) -> Router {
    let ready = app.store.clone();
    Router::new()
        .route("/livez", get(|| async { "ok" }))
        .route(
            "/readyz",
            get(move || async move {
                match ready.is_ready() {
                    true => (StatusCode::OK, "ready"),
                    false => (StatusCode::SERVICE_UNAVAILABLE, "waiting for the first snapshot"),
                }
            }),
        )
        .route("/metrics", get(move || async move { metrics(&app, &upstream) }))
}

fn metrics(app: &App, upstream: &Upstream) -> String {
    use std::fmt::Write;
    let connected = u8::from(upstream.connected.load(Ordering::Relaxed));
    let dropped = app.events.dropped.load(Ordering::Relaxed);
    let mut out = format!(
        "# TYPE biatec_edge_upstream_connected gauge\n\
         biatec_edge_upstream_connected {connected}\n\
         # TYPE biatec_edge_events_dropped_total counter\n\
         biatec_edge_events_dropped_total {dropped}\n\
         # TYPE biatec_edge_snapshot_error gauge\n\
         biatec_edge_snapshot_error {}\n\
         # TYPE biatec_edge_snapshot_revision gauge\n",
        u8::from(!app.store.last_error().is_empty()),
    );
    for project in app.store.projects() {
        let (name, revision) = (&project.snapshot.project, project.snapshot.revision);
        let _ = writeln!(out, "biatec_edge_snapshot_revision{{project=\"{name}\"}} {revision}");
    }
    out
}

struct Caller {
    project: Arc<Project>,
    kind: SdkKeyKind,
    key: String,
}

impl Caller {
    fn may_see(&self, flag: &str) -> bool {
        self.kind == SdkKeyKind::Server || self.project.client_visible.contains(flag)
    }
}

fn authenticate(app: &App, headers: &HeaderMap) -> Result<Caller, StatusCode> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let key = header("authorization")
        .map(auth::strip_scheme)
        .or_else(|| header("x-api-key"))
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let (project, kind) = app.store.authenticate(key).ok_or(StatusCode::UNAUTHORIZED)?;
    Ok(Caller { project, kind, key: key.to_owned() })
}

#[derive(Deserialize)]
struct EvaluationRequest {
    #[serde(default)]
    context: serde_json::Map<String, Value>,
}

type Body = Result<Json<EvaluationRequest>, JsonRejection>;

fn context(body: Body) -> Result<Value, (&'static str, String)> {
    let Json(body) = body.map_err(|e| ("INVALID_CONTEXT", e.body_text()))?;
    match body.context.get("targetingKey") {
        None | Some(Value::String(_) | Value::Null) => Ok(Value::Object(body.context)),
        Some(_) => Err(("INVALID_CONTEXT", "'targetingKey' must be a string".into())),
    }
}

fn success(project: &Project, flag: &str, e: &Evaluation, experiment: Option<&str>) -> Value {
    let mut body = json!({ "key": flag, "reason": e.reason.as_str() });
    // Without `value` the provider uses the default from the code.
    if let Some(value) = e.value {
        body["value"] = value.clone();
    }
    if let Some(variant) = e.variant {
        body["variant"] = variant.into();
    }
    let mut metadata = e.metadata.clone();
    metadata.insert("revision".into(), project.snapshot.revision.into());
    if let Some(experiment) = experiment {
        metadata.insert("experiment".into(), experiment.into());
    }
    body["metadata"] = metadata.into();
    body
}

fn failure(flag: &str, code: &str, details: &str) -> Value {
    json!({ "key": flag, "errorCode": code, "errorDetails": details })
}

async fn evaluate_one(
    State(app): State<App>,
    Path(flag): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let caller = match authenticate(&app, &headers) {
        Ok(caller) => caller,
        Err(status) => return status.into_response(),
    };
    let context = match context(body) {
        Ok(context) => context,
        Err((code, details)) => {
            return (StatusCode::BAD_REQUEST, Json(failure(&flag, code, &details))).into_response();
        }
    };
    let now = unix_now();
    let project = &caller.project;
    let result = match caller.may_see(&flag) {
        true => project.flags.evaluate(&flag, &context, now),
        false => Err(EvaluationError::FlagNotFound(flag.clone())),
    };
    match result {
        Ok(evaluation) => {
            let name = &project.snapshot.project;
            app.events.count(name, &flag, evaluation.variant);
            let experiment = project.exposed(&flag, &context, now);
            if let (Some(experiment), Some(variant), Some(key)) =
                (experiment, evaluation.variant, context["targetingKey"].as_str())
            {
                app.events.exposure(&experiment.id, unit(name, key), variant);
            }
            Json(success(project, &flag, &evaluation, experiment.map(|e| e.key.as_str())))
                .into_response()
        }
        Err(error) => {
            let status = match error {
                EvaluationError::FlagNotFound(_) => StatusCode::NOT_FOUND,
                _ => StatusCode::BAD_REQUEST,
            };
            (status, Json(failure(&flag, error.code(), &error.to_string()))).into_response()
        }
    }
}

async fn evaluate_all(State(app): State<App>, headers: HeaderMap, body: Body) -> Response {
    let caller = match authenticate(&app, &headers) {
        Ok(caller) => caller,
        Err(status) => return status.into_response(),
    };
    let context = match context(body) {
        Ok(context) => context,
        Err((code, details)) => {
            let body = json!({ "errorCode": code, "errorDetails": details });
            return (StatusCode::BAD_REQUEST, Json(body)).into_response();
        }
    };
    let now = unix_now();
    let project = &caller.project;
    let flags: Vec<Value> = project
        .flags
        .keys()
        .filter(|flag| caller.may_see(flag))
        .map(|flag| match project.flags.evaluate(flag, &context, now) {
            Ok(evaluation) => {
                let experiment = project.exposed(flag, &context, now).map(|e| e.key.as_str());
                success(project, flag, &evaluation, experiment)
            }
            Err(error) => failure(flag, error.code(), &error.to_string()),
        })
        .collect();
    let mut body = json!({
        "flags": flags,
        "metadata": { "flagSetId": project.snapshot.project, "revision": project.snapshot.revision },
    });
    if caller.kind == SdkKeyKind::Client {
        // Browsers cannot send headers with EventSource. A client key is
        // public, so it may appear in the address.
        let uri = format!("/ofrep/v1/stream?key={}", caller.key);
        body["eventStreams"] = json!([{ "type": "sse", "endpoint": { "requestUri": uri } }]);
    }
    let body = body.to_string();
    // The tag covers the result, so it also changes with the context and with
    // time based rules.
    let hash: String = sha256(&body)[..16].iter().map(|b| format!("{b:02x}")).collect();
    let etag = format!("\"{hash}\"");
    let known = headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok());
    let unchanged =
        known.is_some_and(|k| k.split(',').any(|t| t.trim().trim_start_matches("W/") == etag));
    let tag = [(header::ETAG, HeaderValue::from_str(&etag).expect("hex is a valid header"))];
    if unchanged {
        return (StatusCode::NOT_MODIFIED, tag).into_response();
    }
    (tag, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// Tells clients to fetch again after a change.
async fn stream(
    State(app): State<App>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    let key = query.get("key").cloned().ok_or(StatusCode::UNAUTHORIZED)?;
    let (project, _) = app.store.authenticate(&key).ok_or(StatusCode::UNAUTHORIZED)?;
    let start = (app.store.changes(), project.snapshot.revision);
    let events = futures::stream::unfold(start, move |(mut changes, seen)| {
        let (store, key) = (app.store.clone(), key.clone());
        async move {
            loop {
                changes.changed().await.ok()?;
                // Ends the stream when the key was revoked.
                let (project, _) = store.authenticate(&key)?;
                let revision = project.snapshot.revision;
                if revision != seen {
                    // Spreads the requests of many connected clients.
                    let jitter = u64::from(rand::random::<u16>() % 1_000);
                    tokio::time::sleep(Duration::from_millis(jitter)).await;
                    let data = json!({ "type": "refetchEvaluation", "etag": revision.to_string() });
                    let event = Event::default().id(revision.to_string()).data(data.to_string());
                    return Some((Ok(event), (changes, revision)));
                }
            }
        }
    });
    Ok(Sse::new(events).keep_alive(KeepAlive::new().interval(Duration::from_secs(20))))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EventBatch {
    #[serde(default)]
    exposures: Vec<ExposureEvent>,
    #[serde(default)]
    metrics: Vec<Metric>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExposureEvent {
    flag: String,
    variant: String,
    targeting_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metric {
    name: String,
    targeting_key: String,
    #[serde(default = "one")]
    value: f64,
}

fn one() -> f64 {
    1.0
}

async fn collect(
    State(app): State<App>,
    headers: HeaderMap,
    body: Result<Json<EventBatch>, JsonRejection>,
) -> Result<StatusCode, (StatusCode, String)> {
    let caller = authenticate(&app, &headers).map_err(|s| (s, String::new()))?;
    let Json(batch) = body.map_err(|e| (StatusCode::BAD_REQUEST, e.body_text()))?;
    let invalid = |message: &str| Err((StatusCode::BAD_REQUEST, message.to_owned()));
    if batch.exposures.len() + batch.metrics.len() > MAX_EVENTS_PER_REQUEST {
        return invalid("too many events in one request");
    }
    if batch.metrics.iter().any(|m| m.name.is_empty() || m.name.len() > 100) {
        return invalid("metric names must have 1 to 100 characters");
    }
    let project = &caller.project.snapshot.project;
    for event in batch.exposures {
        if caller.may_see(&event.flag)
            && let Some(experiment) = caller.project.experiment(&event.flag)
        {
            let unit = unit(project, &event.targeting_key);
            app.events.exposure(&experiment.id, unit, &event.variant);
        }
    }
    for metric in batch.metrics {
        let unit = unit(project, &metric.targeting_key);
        app.events.metric(project, metric.name, unit, metric.value);
    }
    Ok(StatusCode::ACCEPTED)
}
