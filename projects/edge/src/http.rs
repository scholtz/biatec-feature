//! OpenFeature Remote Evaluation Protocol (OFREP) and event collection.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, Query, State as Shared};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use biatec_engine::{Evaluation, EvaluationError, MAX_STEPS, Reason};
use biatec_proto::clock::Clock;
use biatec_proto::sync::SdkKeyKind;
use biatec_proto::{MAX_METRIC_VALUE, auth, fields, sha256};
use futures::Stream;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio::time::Instant;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;

use crate::events::{Events, unit};
use crate::limit::{RateLimit, Streams};
use crate::store::{Project, State, Store};
use crate::upstream::Upstream;

const MAX_BODY_BYTES: usize = 256 * 1024;
const MAX_EVENTS_PER_REQUEST: usize = 1_000;
/// How long a request waits for a revision that another replica announced.
const REFETCH_WAIT: Duration = Duration::from_secs(2);
/// How long after a change fetching it counts as a refetch.
const REFETCH_PERIOD: Duration = Duration::from_secs(60);
/// All browsers share one key and fetch at the same time after a change. They do
/// not try again after a 429 and would keep the old flags, even after an
/// emergency. Therefore these requests have a budget of their own, which is this
/// much larger for a moment. A client can pretend to answer a change, so it is much
/// smaller for a longer time.
const REFETCH_FACTOR: u32 = 100;
const REFETCH_FACTOR_LATER: u32 = 10;
/// Steps for all flags of one request.
pub const BULK_STEPS: u64 = 20 * MAX_STEPS;
/// Steps that a request may use before it counts as more than one.
const STEPS_PER_REQUEST: u64 = 5_000;

pub fn refetches(per_second: u32) -> RateLimit {
    RateLimit::with_burst(
        per_second.saturating_mul(REFETCH_FACTOR_LATER),
        per_second.saturating_mul(2 * REFETCH_FACTOR),
    )
}

#[derive(Clone)]
pub struct App {
    pub store: Arc<Store>,
    pub events: Arc<Events>,
    pub limit: Arc<RateLimit>,
    pub refetches: Arc<RateLimit>,
    pub streams: Arc<Streams>,
    pub context_values: Arc<Map<String, Value>>,
    pub clock: Arc<dyn Clock>,
}

impl App {
    /// Expensive rules use up more of the rate limit than one request, so the
    /// limit also bounds the computing time of a key.
    fn charge(&self, caller: &Caller, steps: u64) {
        self.budget(caller).charge(&caller.key, price(steps));
    }

    fn budget(&self, caller: &Caller) -> &RateLimit {
        if caller.refetch { &self.refetches } else { &self.limit }
    }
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
            HeaderName::from_static("last-event-id"),
        ])
        .expose_headers([header::ETAG, header::RETRY_AFTER])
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
    let limited = [&app.limit, &app.refetches].map(|l| l.refused.load(Ordering::Relaxed));
    let limited: u64 = limited.iter().sum();
    let mut out = format!(
        "# TYPE biatec_edge_upstream_connected gauge\n\
         biatec_edge_upstream_connected {connected}\n\
         # TYPE biatec_edge_events_dropped_total counter\n\
         biatec_edge_events_dropped_total {dropped}\n\
         # TYPE biatec_edge_rate_limited_total counter\n\
         biatec_edge_rate_limited_total {limited}\n\
         # TYPE biatec_edge_snapshot_error gauge\n\
         biatec_edge_snapshot_error {}\n\
         # TYPE biatec_edge_snapshot_revision gauge\n",
        u8::from(!app.store.last_error().is_empty()),
    );
    for project in app.store.projects() {
        let (name, revision) = (&project.snapshot.project, project.snapshot.revision);
        let _ = writeln!(out, "biatec_edge_snapshot_revision{{project=\"{name}\"}} {revision}");
    }
    out += "# TYPE biatec_edge_snapshot_signed gauge\n";
    for project in app.store.projects() {
        let (name, key) = (&project.snapshot.project, &project.snapshot.signing_key);
        let signed = u8::from(app.store.checks_signatures() && !key.is_empty());
        let _ = writeln!(
            out,
            "biatec_edge_snapshot_signed{{project=\"{name}\",key=\"{}\"}} {signed}",
            key.escape_default()
        );
    }
    out
}

/// What expensive rules cost in a budget.
fn price(steps: u64) -> f64 {
    (steps / STEPS_PER_REQUEST) as f64
}

struct Caller {
    project: Arc<Project>,
    kind: SdkKeyKind,
    key: String,
    /// Answers a change event, and has the budget of these requests.
    refetch: bool,
}

impl Caller {
    fn may_see(&self, flag: &str) -> bool {
        self.kind == SdkKeyKind::Server || self.project.client_visible.contains(flag)
    }
}

/// An edge that has not caught up with the upstream cannot know whether a key is
/// valid. Providers give up for good after a 401, so they must not get one.
///
/// `state` has to be the one in which the key was not found.
fn unknown_key(state: &State) -> Response {
    match state.is_complete() {
        true => StatusCode::UNAUTHORIZED.into_response(),
        false => refused(StatusCode::SERVICE_UNAVAILABLE, 1, "the key is not known yet"),
    }
}

fn refused(status: StatusCode, retry_after: u64, details: &str) -> Response {
    let retry = [(header::RETRY_AFTER, retry_after.to_string())];
    (status, retry, Json(json!({ "errorDetails": details }))).into_response()
}

#[allow(clippy::result_large_err)]
fn authenticate(app: &App, headers: &HeaderMap) -> Result<Caller, Response> {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let key = header("authorization").map(auth::strip_scheme).or_else(|| header("x-api-key"));
    let key = key.ok_or_else(|| StatusCode::UNAUTHORIZED.into_response())?;
    let state = app.store.state();
    let (project, kind) = state.authenticate(key).ok_or_else(|| unknown_key(&state))?;
    Ok(Caller { project, kind, key: key.to_owned(), refetch: false })
}

/// What an evaluation says when the free requests are used up.
pub const OVER_FREE: &str =
    "the free requests of this month are used up: an administrator can enter billing details";

#[allow(clippy::result_large_err)]
fn paid_for(app: &App, caller: &Caller) -> Result<(), Response> {
    // Soon again: billing details lift it at once.
    match app.clock.unix() < caller.project.over_free_until {
        true => Err(refused(StatusCode::TOO_MANY_REQUESTS, 60, OVER_FREE)),
        false => Ok(()),
    }
}

#[allow(clippy::result_large_err)]
fn within(limit: &RateLimit, caller: &Caller) -> Result<(), Response> {
    // The clock of tokio stands still in tests.
    limit.check(&caller.key, Instant::now().into_std()).map_err(|seconds| {
        refused(StatusCode::TOO_MANY_REQUESTS, seconds, "too many requests with this key")
    })
}

/// Whether the request is the answer to a change event. The revision in it may
/// be older than the current one, when changes follow each other quickly, or
/// newer, when this replica is behind. An invented one cannot be told apart, so
/// the budget for refetches is the upper limit for everybody.
fn is_refetch(project: &Project, query: &HashMap<String, String>) -> bool {
    let recent = project.installed.elapsed() < REFETCH_PERIOD;
    behind(project, query) || (recent && revision(query) > 0)
}

fn revision(query: &HashMap<String, String>) -> u64 {
    number(query, "flagConfigEtag")
}

fn number(query: &HashMap<String, String>, name: &str) -> u64 {
    query.get(name).and_then(|v| v.trim_matches('"').parse().ok()).unwrap_or(0)
}

/// Whether the client knows of a newer revision than this replica has.
fn behind(project: &Project, query: &HashMap<String, String>) -> bool {
    match (revision(query), number(query, "flagConfigLastModified")) {
        // The time is not exact: overlapping changes may get it in another order.
        (0, modified) => {
            let published = u64::try_from(project.snapshot.published_at).unwrap_or(0);
            published != 0 && published < modified
        }
        (revision, _) => project.snapshot.revision < revision,
    }
}

/// After a change event, a client may reach a replica that does not have the
/// change yet. The client sends what the event told it, and the replica waits
/// a moment for that revision instead of serving the old state.
#[allow(clippy::result_large_err)]
async fn caught_up(
    app: &App,
    mut caller: Caller,
    query: &HashMap<String, String>,
) -> Result<Caller, Response> {
    let project = caller.project.clone();
    if behind(&project, query)
        && let Ok(_place) = project.waiting.try_acquire()
    {
        let mut changes = app.store.changes();
        // Without the announced revision, the newest one that arrived.
        let _ = tokio::time::timeout(REFETCH_WAIT, async {
            while app.store.authenticate(&caller.key).is_some_and(|(p, _)| behind(&p, query))
                && changes.changed().await.is_ok()
            {}
        })
        .await;
        // The change may also have revoked the key.
        let state = app.store.state();
        (caller.project, _) = state.authenticate(&caller.key).ok_or_else(|| unknown_key(&state))?;
    }
    Ok(caller)
}

/// Finds the caller of a bulk request, within its limits and with the revision
/// that it asks for.
#[allow(clippy::result_large_err)]
async fn bulk_caller(
    app: &App,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
) -> Result<Caller, Response> {
    let mut caller = authenticate(app, headers)?;
    caller.refetch = is_refetch(&caller.project, query);
    if !caller.refetch {
        within(&app.limit, &caller)?;
        paid_for(app, &caller)?;
        return Ok(caller);
    }
    within(&app.refetches, &caller)?;
    // In the revision that the client asks for, which may lift the stop or set it.
    let caller = caught_up(app, caller, query).await?;
    paid_for(app, &caller)?;
    Ok(caller)
}

#[derive(Deserialize)]
struct EvaluationRequest {
    #[serde(default)]
    context: serde_json::Map<String, Value>,
}

type Body = Result<Json<EvaluationRequest>, JsonRejection>;

fn context(app: &App, body: Body) -> Result<Value, (&'static str, String)> {
    let Json(body) = body.map_err(|e| match e {
        JsonRejection::JsonSyntaxError(_) => ("PARSE_ERROR", e.body_text()),
        _ => ("INVALID_CONTEXT", e.body_text()),
    })?;
    let mut context = body.context;
    context.extend(app.context_values.iter().map(|(k, v)| (k.clone(), v.clone())));
    match context.get("targetingKey") {
        None | Some(Value::String(_) | Value::Null) => Ok(Value::Object(context)),
        Some(_) => Err(("INVALID_CONTEXT", "'targetingKey' must be a string".into())),
    }
}

fn success(project: &Project, flag: &str, e: &Evaluation, experiment: Option<&str>) -> Value {
    let mut metadata = e.metadata.clone();
    let reason = match e.reason {
        // OFREP has no DEFAULT in its list of reasons, although OpenFeature
        // has. The exact reason is in the metadata.
        Reason::Default => {
            metadata.insert("reason".into(), e.reason.as_str().into());
            "UNKNOWN"
        }
        reason => reason.as_str(),
    };
    let mut body = json!({ "key": flag, "reason": reason });
    // Without `value` the provider uses the default from the code.
    if let Some(value) = e.value {
        body["value"] = value.clone();
    }
    if let Some(variant) = e.variant {
        body["variant"] = variant.into();
    }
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
    Shared(app): Shared<App>,
    Path(flag): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let caller = match authenticate(&app, &headers) {
        Ok(caller) => caller,
        Err(response) => return response,
    };
    if let Err(response) = within(&app.limit, &caller).and_then(|()| paid_for(&app, &caller)) {
        return response;
    }
    let context = match context(&app, body) {
        Ok(context) => context,
        Err((code, details)) => {
            return (StatusCode::BAD_REQUEST, Json(failure(&flag, code, &details))).into_response();
        }
    };
    let now = app.clock.unix();
    let project = &caller.project;
    let mut left = 2 * MAX_STEPS;
    let result = match caller.may_see(&flag) {
        true => project.flags.evaluate_within(&flag, &context, now, &mut left),
        false => Err(EvaluationError::FlagNotFound(flag.clone())),
    };
    let experiment = match &result {
        Ok(_) => project.exposed(&flag, &context, now, &mut left),
        Err(_) => None,
    };
    app.charge(&caller, 2 * MAX_STEPS - left);
    app.events.request(&project.snapshot.project);
    match result {
        Ok(evaluation) => {
            let name = &project.snapshot.project;
            app.events.count(name, &flag, evaluation.variant);
            if let (Some(experiment), Some(variant), Some(key)) =
                (experiment, evaluation.variant, context["targetingKey"].as_str())
            {
                app.events.exposure(name, &experiment.id, unit(name, key), variant);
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

async fn evaluate_all(
    Shared(app): Shared<App>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let caller = match bulk_caller(&app, &headers, &query).await {
        Ok(caller) => caller,
        Err(response) => return response,
    };
    let context = match context(&app, body) {
        Ok(context) => context,
        Err((code, details)) => {
            let body = json!({ "errorCode": code, "errorDetails": details });
            return (StatusCode::BAD_REQUEST, Json(body)).into_response();
        }
    };
    let now = app.clock.unix();
    let project = &caller.project;
    let mut flags: Vec<Value> = vec![];
    let (mut left, mut resumed) = (BULK_STEPS, BULK_STEPS);
    for flag in project.flags.keys().filter(|flag| caller.may_see(flag)) {
        flags.push(match project.flags.evaluate_within(flag, &context, now, &mut left) {
            Ok(evaluation) => {
                let experiment = project.exposed(flag, &context, now, &mut left);
                success(project, flag, &evaluation, experiment.map(|e| e.key.as_str()))
            }
            Err(error) => failure(flag, error.code(), &error.to_string()),
        });
        // Expensive rules must not keep other requests from being answered.
        if resumed - left > MAX_STEPS / 5 {
            app.charge(&caller, resumed - left);
            resumed = left;
            tokio::task::yield_now().await;
            // Many such requests at once were all let in before the first cost anything.
            let budget = app.budget(&caller);
            if budget.overdrawn(&caller.key, price(BULK_STEPS - left))
                && let Err(refused) = within(budget, &caller)
            {
                return refused;
            }
        }
    }
    app.charge(&caller, resumed - left);
    app.events.request(&project.snapshot.project);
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

/// Spreads the requests of many connected clients.
async fn spread() {
    let jitter = u64::from(rand::random::<u16>() % 1_000);
    tokio::time::sleep(Duration::from_millis(jitter)).await;
}

/// Tells clients to fetch again after a change.
///
/// Every event carries the revision as its id, which a browser sends back when
/// it connects again. So a change in between is announced then.
async fn stream(
    Shared(app): Shared<App>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, Response> {
    let key = query.get("key").cloned().unwrap_or_default();
    let changes = app.store.changes();
    let state = app.store.state();
    let (project, kind) = state.authenticate(&key).ok_or_else(|| unknown_key(&state))?;
    let caller = Caller { project, kind, key, refetch: true };
    // All browsers connect again at the same time after a restart.
    within(&app.refetches, &caller)?;
    let Caller { project, key, .. } = caller;
    let place = app.streams.enter(&project.snapshot.project).ok_or_else(|| {
        refused(StatusCode::TOO_MANY_REQUESTS, 60, "too many open streams of this project")
    })?;
    let revision = project.snapshot.revision;
    let announce = |project: &Project| {
        let revision = project.snapshot.revision;
        let mut data = json!({ "type": "refetchEvaluation", "etag": revision.to_string() });
        if project.snapshot.published_at > 0 {
            data["lastModified"] = project.snapshot.published_at.into();
        }
        Event::default().id(revision.to_string()).data(data.to_string())
    };
    let known = headers.get("last-event-id").and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    let missed = known.is_some_and(|known| known < revision);
    // Clients ignore this type. Safari keeps the id only of an event with data.
    let connected = Event::default().data(json!({ "type": "connected" }).to_string());
    let first = match known {
        _ if missed => announce(&project),
        // This replica is behind: the client keeps its id and its values.
        Some(known) if known > revision => connected,
        _ => connected.id(revision.to_string()),
    };
    let first = futures::stream::once(async move {
        if missed {
            spread().await;
        }
        Ok(first)
    });
    let start = (changes, revision);
    let changed = futures::stream::unfold(start, move |(mut changes, seen)| {
        // Free again when the client leaves.
        let _ = &place;
        let (store, key) = (app.store.clone(), key.clone());
        async move {
            loop {
                changes.changed().await.ok()?;
                // Ends the stream when the key was revoked.
                let (project, _) = store.authenticate(&key)?;
                let revision = project.snapshot.revision;
                if revision != seen {
                    spread().await;
                    return Some((Ok(announce(&project)), (changes, revision)));
                }
            }
        }
    });
    let events = futures::StreamExt::chain(first, changed);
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
    /// From in-process providers, which cannot know whether the unit takes
    /// part in the experiment. Without it the sender has decided.
    #[serde(default)]
    context: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Metric {
    name: String,
    targeting_key: String,
    #[serde(default = "one")]
    value: f64,
    #[serde(default)]
    fields: Value,
}

fn one() -> f64 {
    1.0
}

async fn collect(
    Shared(app): Shared<App>,
    headers: HeaderMap,
    body: Result<Json<EventBatch>, JsonRejection>,
) -> Result<StatusCode, Response> {
    let caller = authenticate(&app, &headers)?;
    within(&app.limit, &caller)?;
    let invalid =
        |message: &str| Err((StatusCode::BAD_REQUEST, message.to_owned()).into_response());
    let Json(batch) = match body {
        Ok(batch) => batch,
        Err(e) => return invalid(&e.body_text()),
    };
    if batch.exposures.len() + batch.metrics.len() > MAX_EVENTS_PER_REQUEST {
        return invalid("too many events in one request");
    }
    if batch.metrics.iter().any(|m| m.name.is_empty() || m.name.len() > 100) {
        return invalid("metric names must have 1 to 100 characters");
    }
    if batch.metrics.iter().any(|m| m.value.abs() > MAX_METRIC_VALUE) {
        return invalid("metric values must be between -1e15 and 1e15");
    }
    // The database refuses them, together with all other events of the edge.
    let texts = batch.metrics.iter().map(|m| &m.name);
    if texts.chain(batch.exposures.iter().map(|e| &e.variant)).any(|text| text.contains('\0')) {
        return invalid("texts must not have NUL characters");
    }
    let project = &caller.project.snapshot.project;
    let now = app.clock.unix();
    // Checking who takes part costs as much as evaluating, and all events of a
    // request share the capacity of a bulk evaluation. The SDK sends few of
    // them at a time; what exceeds it does not count, because the rule is too
    // expensive to check.
    let (mut left, started) = (BULK_STEPS, BULK_STEPS);
    for event in batch.exposures {
        if caller.may_see(&event.flag)
            && caller.project.flags.has_variant(&event.flag, &event.variant)
            && let Some(experiment) = caller.project.experiment(&event.flag)
            && match event.context {
                None => true,
                Some(mut context) => {
                    context.extend(app.context_values.iter().map(|(k, v)| (k.clone(), v.clone())));
                    context.insert("targetingKey".into(), event.targeting_key.clone().into());
                    caller
                        .project
                        .exposed(&event.flag, &Value::Object(context), now, &mut left)
                        .is_some()
                }
            }
        {
            let unit = unit(project, &event.targeting_key);
            app.events.exposure(project, &experiment.id, unit, &event.variant);
        }
    }
    app.charge(&caller, started - left);
    // The control plane stores only what a running experiment uses.
    let metrics = match caller.project.wants_metrics() {
        true => batch.metrics,
        false => vec![],
    };
    for metric in metrics {
        // Left out and not refused: an SDK does not send a refused request again, so all
        // other events of it would be lost.
        let written = match &metric.fields {
            Value::Null => Some(String::new()),
            Value::Object(fields) => fields::write(fields),
            _ => None,
        };
        let fields = written.unwrap_or_else(|| {
            app.events.dropped.fetch_add(1, Ordering::Relaxed);
            String::new()
        });
        let unit = unit(project, &metric.targeting_key);
        app.events.metric(project, metric.name, unit, metric.value, fields);
    }
    Ok(StatusCode::ACCEPTED)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::tests::Stopped;
    use crate::source::tests::Script;
    use crate::store::tests::{FLAGS, snapshot};
    use axum::body::Body as HttpBody;
    use axum::http::Request;
    use biatec_proto::sync::SnapshotContent;
    use prost::Message;
    use tower::ServiceExt;

    fn app(limit: u32, context: Value) -> App {
        App {
            store: {
                let store = Store::empty();
                store.retain(&[]).unwrap();
                Arc::new(store)
            },
            events: Arc::default(),
            clock: Arc::new(Stopped::default()),
            limit: Arc::new(RateLimit::new(limit)),
            context_values: Arc::new(context.as_object().unwrap().clone()),
            refetches: Arc::new(refetches(limit)),
            streams: Streams::new(0),
        }
    }

    async fn post(app: &App, path: &str, key: &str, body: &str) -> (StatusCode, HeaderMap, Value) {
        let request = Request::post(path)
            .header("x-api-key", key)
            .header("content-type", "application/json")
            .body(HttpBody::from(body.to_owned()))
            .unwrap();
        let response = router(app.clone(), &["*".into()]).oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        (parts.status, parts.headers, serde_json::from_slice(&body).unwrap_or(Value::Null))
    }

    const ONE: &str = "/ofrep/v1/evaluate/flags/public";
    const ALL: &str = "/ofrep/v1/evaluate/flags";
    const RULE: &str = r#"{"flags":{"public":{"state":"ENABLED","variants":{"on":true,"off":false},
        "defaultVariant":"off","targeting":{"if":[{"==":[{"var":"region"},"eu"]},"on"]}}}}"#;

    #[tokio::test]
    async fn keys_decide_what_is_visible() {
        let app = app(0, json!({}));
        app.store.install(snapshot("shop", 1, FLAGS), false).unwrap();
        for (key, flags, status) in [("server-shop", 2, 200), ("client-shop", 1, 404)] {
            let (_, _, body) = post(&app, ALL, key, "{}").await;
            assert_eq!(body["flags"].as_array().unwrap().len(), flags);
            assert_eq!(body["eventStreams"].is_array(), key.starts_with("client"));
            let (found, _, _) = post(&app, "/ofrep/v1/evaluate/flags/secret", key, "{}").await;
            assert_eq!(found, status);
        }
        assert_eq!(post(&app, ALL, "wrong", "{}").await.0, StatusCode::UNAUTHORIZED);
        assert_eq!(post(&app, "/v1/events", "wrong", "{}").await.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn rules_can_depend_on_the_time() {
        const RULE: &str = r#"{"flags":{"public":{"state":"ENABLED",
            "variants":{"on":true,"off":false},"defaultVariant":"off",
            "targeting":{"if":[{">=":[{"var":"$flagd.timestamp"},100]},"on"]}}}}"#;
        let clock = Arc::new(Stopped::default());
        let app = App { clock: clock.clone(), ..app(0, json!({})) };
        app.store.install(snapshot("shop", 1, RULE), false).unwrap();
        for (time, expected) in [(99_999, "off"), (100_000, "on")] {
            clock.0.store(time, Ordering::Relaxed);
            assert_eq!(post(&app, ONE, "server-shop", "{}").await.2["variant"], expected);
            let all = post(&app, ALL, "server-shop", "{}").await.2;
            assert_eq!(all["flags"][0]["variant"], expected);
        }
    }

    #[tokio::test]
    async fn an_edge_without_flags_asks_to_try_again() {
        let app = App { store: Arc::new(Store::empty()), ..app(0, json!({})) };
        // Valid, but its project has not arrived yet.
        app.store.install(snapshot("other", 1, FLAGS), false).unwrap();
        for path in [ONE, ALL, "/v1/events"] {
            let (status, headers, body) = post(&app, path, "server-shop", "{}").await;
            assert_eq!(
                (status, &headers["retry-after"]),
                (StatusCode::SERVICE_UNAVAILABLE, &"1".parse().unwrap())
            );
            assert!(body["errorDetails"].is_string());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn too_many_requests_are_refused_per_key() {
        let app = app(1, json!({}));
        app.store.install(snapshot("shop", 1, FLAGS), false).unwrap();
        for path in [ONE, ALL] {
            assert_eq!(post(&app, path, "server-shop", "{}").await.0, StatusCode::OK);
        }
        for path in [ONE, ALL, "/v1/events"] {
            let (status, headers, body) = post(&app, path, "server-shop", "{}").await;
            assert_eq!(
                (status, &headers["retry-after"]),
                (StatusCode::TOO_MANY_REQUESTS, &"1".parse().unwrap())
            );
            assert!(body["errorDetails"].is_string());
        }
        assert_eq!(post(&app, ONE, "client-shop", "{}").await.0, StatusCode::OK);

        // Everybody may fetch a recent change, also when the next one followed
        // it at once or has not arrived here yet.
        app.store.install(snapshot("shop", 2, FLAGS), false).unwrap();
        for (query, status) in [
            ("flagConfigEtag=2", StatusCode::OK),
            ("flagConfigEtag=1", StatusCode::OK),
            ("flagConfigEtag=", StatusCode::TOO_MANY_REQUESTS),
            // Last, because it waits, and the budgets fill up again.
            ("flagConfigEtag=3", StatusCode::OK),
        ] {
            let path = format!("{ALL}?{query}");
            assert_eq!(post(&app, &path, "server-shop", "{}").await.0, status, "{query}");
        }
        // An invented number does not switch the limit off.
        let path = format!("{ALL}?flagConfigEtag=2");
        let mut allowed = 0;
        while post(&app, &path, "client-shop", "{}").await.0 == StatusCode::OK {
            allowed += 1;
            assert!(allowed < 5_000);
        }
        assert!(allowed >= 2 * REFETCH_FACTOR);
        // Connections to the stream have the same limit.
        let request = Request::get("/ofrep/v1/stream?key=client-shop").body(HttpBody::empty());
        let refused = router(app.clone(), &["*".into()]).oneshot(request.unwrap()).await.unwrap();
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn open_streams_are_limited_per_project() {
        let mut app = app(1, json!({}));
        app.streams = Streams::new(25);
        for name in ["shop", "other"] {
            app.store.install(snapshot(name, 1, FLAGS), false).unwrap();
        }
        let open = async |key: &str| {
            let request = Request::get(format!("/ofrep/v1/stream?key={key}"));
            let request = request.body(HttpBody::empty()).unwrap();
            router(app.clone(), &["*".into()]).oneshot(request).await.unwrap()
        };
        let mut held = vec![];
        for _ in 0..25 {
            held.push(open("client-shop").await);
        }
        assert!(held.iter().all(|r| r.status() == StatusCode::OK));
        assert_eq!(open("server-shop").await.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(open("client-other").await.status(), StatusCode::OK);
        held.pop();
        assert_eq!(open("server-shop").await.status(), StatusCode::OK);
    }

    #[tokio::test(start_paused = true)]
    async fn answered_evaluations_are_requests_and_nothing_else() {
        let app = app(1, json!({}));
        app.store.install(snapshot("shop", 1, FLAGS), false).unwrap();
        let asked = || {
            let batch = app.events.next_batch();
            app.events.confirm();
            batch.map_or(0, |b| b.requests.iter().map(|r| r.count).sum::<u64>())
        };
        // Refused: an unknown key, a context that is none, and collected events count nothing.
        post(&app, ALL, "wrong", "{}").await;
        post(&app, ONE, "client-shop", r#"{"context":{"targetingKey":1}}"#).await;
        post(&app, "/v1/events", "client-shop", "{}").await;
        assert_eq!(asked(), 0);
        // One for each request, also for all flags at once and for an unknown flag.
        post(&app, ONE, "server-shop", "{}").await;
        post(&app, ALL, "server-shop", "{}").await;
        assert_eq!(asked(), 2);
        // Beyond the rate limit.
        assert_eq!(post(&app, ONE, "server-shop", "{}").await.0, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(asked(), 0);
    }

    #[tokio::test]
    async fn a_project_over_the_free_requests_is_not_evaluated() {
        let app = app(0, json!({}));
        let mut over = snapshot("shop", 1, FLAGS);
        let mut content = SnapshotContent::decode(over.content.as_slice()).unwrap();
        content.over_free_until = 100;
        over.content = content.encode_to_vec();
        over.checksum = biatec_proto::sha256(&over.content).to_vec();
        app.store.install(over, false).unwrap();
        for path in [ONE, ALL] {
            let (status, headers, body) = post(&app, path, "server-shop", "{}").await;
            assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
            assert_eq!(headers["retry-after"], "60");
            assert_eq!(body["errorDetails"], OVER_FREE);
        }
        // Collected events are not billed, and are taken.
        assert_eq!(post(&app, "/v1/events", "server-shop", "{}").await.0, StatusCode::ACCEPTED);
        assert!(app.events.next_batch().is_none());
        // It ends by itself, also for an edge that hears nothing.
        let later = App { clock: Arc::new(Stopped(100_000.into())), ..app.clone() };
        assert_eq!(post(&later, ALL, "server-shop", "{}").await.0, StatusCode::OK);
        // It is lifted with the next revision.
        app.store.install(snapshot("shop", 2, FLAGS), false).unwrap();
        assert_eq!(post(&app, ALL, "server-shop", "{}").await.0, StatusCode::OK);
    }

    #[tokio::test(start_paused = true)]
    async fn expensive_rules_use_up_the_limit() {
        let list: Vec<u32> = (0..250).collect();
        let inner = json!({"map": [list, {"var": ""}]});
        let rule = json!({"if": [{"in": [-1, {"map": [list, inner]}]}, "on", "off"]});
        let flag = json!({
            "state": "ENABLED", "variants": {"on": true, "off": false},
            "defaultVariant": "on", "targeting": rule,
        });
        let flags = |n: usize| {
            let all: Map<String, Value> = (0..n).map(|i| (format!("f{i}"), flag.clone())).collect();
            json!({ "flags": all }).to_string()
        };
        let codes = |body: &Value| -> Vec<bool> {
            let flags = body["flags"].as_array().unwrap();
            flags.iter().map(|f| f["errorCode"] == "GENERAL").collect()
        };

        // Without a limit, all flags of a request share their steps.
        let free = app(0, json!({}));
        free.store.install(snapshot("shop", 1, &flags(200)), false).unwrap();
        let (status, _, body) = post(&free, ALL, "server-shop", "{}").await;
        let failed = codes(&body);
        assert_eq!((status, failed.len()), (StatusCode::OK, 200));
        assert!(!failed[0] && failed[199]);

        let app = app(100, json!({}));
        app.store.install(snapshot("shop", 1, &flags(3)), false).unwrap();
        assert_eq!(post(&app, ALL, "server-shop", "{}").await.0, StatusCode::OK);
        let mut allowed = 1;
        while post(&app, ALL, "server-shop", "{}").await.0 == StatusCode::OK {
            allowed += 1;
        }
        assert!(allowed < 10, "{allowed} of 200 cheap ones");
        // A request is not refused because of its own cost.
        let small = super::tests::app(1, json!({}));
        small.store.install(snapshot("shop", 1, &flags(10)), false).unwrap();
        let (status, _, body) = post(&small, ALL, "server-shop", "{}").await;
        assert_eq!((status, codes(&body)), (StatusCode::OK, vec![false; 10]));
        assert_eq!(post(&small, ALL, "server-shop", "{}").await.0, StatusCode::TOO_MANY_REQUESTS);
        // Others that were let in at the same moment are.
        let many = super::tests::app(5, json!({}));
        many.store.install(snapshot("shop", 1, &flags(10)), false).unwrap();
        let all = (0..10).map(|_| post(&many, ALL, "server-shop", "{}"));
        let all = futures::future::join_all(all).await;
        let refused = all.iter().filter(|r| r.0 == StatusCode::TOO_MANY_REQUESTS).count();
        assert!(refused > 5, "{refused}");
        // Other keys, and the answers to a change, have their own budget.
        assert_eq!(post(&app, ONE, "client-shop", "{}").await.0, StatusCode::NOT_FOUND);
        app.store.install(snapshot("shop", 2, &flags(3)), false).unwrap();
        let path = format!("{ALL}?flagConfigEtag=2");
        assert_eq!(post(&app, &path, "server-shop", "{}").await.0, StatusCode::OK);
    }

    #[tokio::test]
    async fn invalid_requests_have_openfeature_error_codes() {
        let app = app(0, json!({}));
        app.store.install(snapshot("shop", 1, FLAGS), false).unwrap();
        for (body, code) in [
            ("{", "PARSE_ERROR"),
            (r#"{"context":5}"#, "INVALID_CONTEXT"),
            (r#"{"context":{"targetingKey":5}}"#, "INVALID_CONTEXT"),
        ] {
            for (path, key) in [(ONE, json!("public")), (ALL, Value::Null)] {
                let (status, _, answer) = post(&app, path, "server-shop", body).await;
                assert_eq!(status, StatusCode::BAD_REQUEST);
                assert_eq!((&answer["errorCode"], &answer["key"]), (&json!(code), &key), "{body}");
            }
        }
    }

    #[tokio::test]
    async fn values_of_the_edge_win_over_the_application() {
        let edge = app(0, json!({"region": "eu"}));
        let plain = app(0, json!({}));
        let body = r#"{"context":{"region":"us"}}"#;
        for (app, reason, value) in [(edge, "TARGETING_MATCH", true), (plain, "UNKNOWN", false)] {
            app.store.install(snapshot("shop", 1, RULE), false).unwrap();
            let (_, _, answer) = post(&app, ONE, "server-shop", body).await;
            assert_eq!((&answer["reason"], &answer["value"]), (&json!(reason), &json!(value)));
            let exact = if value { Value::Null } else { json!("DEFAULT") };
            assert_eq!(answer["metadata"]["reason"], exact);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_refetch_waits_for_the_announced_revision() {
        let app = app(0, json!({}));
        let mut first = snapshot("shop", 7, FLAGS);
        first.published_at = 1_000;
        app.store.install(first, false).unwrap();
        let revision = |answer: &Value| answer["metadata"]["revision"].as_u64().unwrap();
        for query in ["flagConfigEtag=8", "flagConfigEtag=%228%22", "flagConfigLastModified=1001"] {
            // Nothing newer arrives: the answer is what the edge has.
            let start = tokio::time::Instant::now();
            let path = format!("{ALL}?{query}");
            assert_eq!(revision(&post(&app, &path, "client-shop", "{}").await.2), 7);
            assert_eq!(start.elapsed(), REFETCH_WAIT, "{query}");
        }
        for query in ["flagConfigEtag=7", "flagConfigEtag=other", "flagConfigLastModified=1000"] {
            let start = tokio::time::Instant::now();
            post(&app, &format!("{ALL}?{query}"), "client-shop", "{}").await;
            assert_eq!(start.elapsed(), Duration::ZERO, "{query}");
        }
        // Only a limited number of requests waits.
        let project = app.store.project("shop").unwrap();
        let all = u32::try_from(project.waiting.available_permits()).unwrap();
        let places = project.waiting.try_acquire_many(all).unwrap();
        let start = tokio::time::Instant::now();
        post(&app, &format!("{ALL}?flagConfigEtag=8"), "client-shop", "{}").await;
        assert_eq!(start.elapsed(), Duration::ZERO);
        drop(places);
        let store = app.store.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            store.install(snapshot("shop", 8, FLAGS), false).unwrap();
        });
        let path = format!("{ALL}?flagConfigEtag=8");
        assert_eq!(revision(&post(&app, &path, "client-shop", "{}").await.2), 8);

        // The number decides, because the times of two changes may be swapped.
        let start = tokio::time::Instant::now();
        let mut ninth = snapshot("shop", 9, FLAGS);
        ninth.published_at = 900;
        app.store.install(ninth, false).unwrap();
        let path = format!("{ALL}?flagConfigEtag=8&flagConfigLastModified=1000");
        post(&app, &path, "client-shop", "{}").await;
        assert_eq!(start.elapsed(), Duration::ZERO);

        // Another revision arrives, but not the announced one.
        let store = app.store.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            store.install(snapshot("shop", 10, FLAGS), false).unwrap();
        });
        let path = format!("{ALL}?flagConfigEtag=11");
        assert_eq!(revision(&post(&app, &path, "client-shop", "{}").await.2), 10);

        // The awaited revision revokes the key.
        let store = app.store.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            let mut other = snapshot("other", 11, FLAGS);
            other.project = "shop".into();
            store.install(other, false).unwrap();
        });
        let path = format!("{ALL}?flagConfigEtag=11");
        assert_eq!(post(&app, &path, "client-shop", "{}").await.0, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn event_batches_are_checked() {
        let app = app(0, json!({}));
        app.store.install(with_experiment(), false).unwrap();
        let metric = |name: &str| json!({"name": name, "targetingKey": "u"});
        let many = vec![metric("m"); MAX_EVENTS_PER_REQUEST + 1];
        for (body, status) in [
            (json!({"metrics": [metric("paid")]}), StatusCode::ACCEPTED),
            (json!({"metrics": [metric("")]}), StatusCode::BAD_REQUEST),
            (json!({"metrics": many}), StatusCode::BAD_REQUEST),
            (
                json!({"metrics": [{"name": "paid", "targetingKey": "u", "value": -1e200}]}),
                StatusCode::BAD_REQUEST,
            ),
            (json!({"metrics": [metric("a\0")]}), StatusCode::BAD_REQUEST),
            (
                json!({"exposures": [{"flag": "public", "variant": "\0", "targetingKey": "u"}]}),
                StatusCode::BAD_REQUEST,
            ),
            (json!({"other": 1}), StatusCode::BAD_REQUEST),
        ] {
            let body = body.to_string();
            assert_eq!(post(&app, "/v1/events", "client-shop", &body).await.0, status);
        }
        assert_eq!(app.events.next_batch().unwrap().metrics[0].value, 1.0);
        app.events.confirm();

        // Accepted, but not kept without an experiment.
        app.store.install(snapshot("shop", 2, FLAGS), false).unwrap();
        let body = json!({"metrics": [metric("paid")]}).to_string();
        assert_eq!(post(&app, "/v1/events", "client-shop", &body).await.0, StatusCode::ACCEPTED);
        assert!(app.events.next_batch().is_none());

        // An experiment that has not started wants them for the time before.
        use prost::Message;
        let mut waiting = snapshot("shop", 3, FLAGS);
        let mut content =
            biatec_proto::sync::SnapshotContent::decode(waiting.content.as_slice()).unwrap();
        content.collect_metrics = true;
        waiting.content = content.encode_to_vec();
        waiting.checksum = sha256(&waiting.content);
        app.store.install(waiting, false).unwrap();
        assert_eq!(post(&app, "/v1/events", "client-shop", &body).await.0, StatusCode::ACCEPTED);
        assert_eq!(app.events.next_batch().unwrap().metrics.len(), 1);
    }

    #[tokio::test]
    async fn custom_fields_of_a_metric_are_passed_on() {
        let app = app(0, json!({}));
        app.store.install(with_experiment(), false).unwrap();
        let send = |fields: Value| {
            let metric = json!({"name": "paid", "targetingKey": "u", "fields": fields});
            let body = json!({"metrics": [metric]}).to_string();
            let app = app.clone();
            async move { post(&app, "/v1/events", "client-shop", &body).await.0 }
        };
        for (fields, expected) in [
            (json!({"currency": "EUR", "items": [{"id": 1}]}), true),
            (json!({}), false),
            (Value::Null, false),
        ] {
            assert_eq!(send(fields.clone()).await, StatusCode::ACCEPTED);
            let sent = app.events.next_batch().unwrap().metrics.remove(0).fields_json;
            app.events.confirm();
            match expected {
                true => assert_eq!(serde_json::from_str::<Value>(&sent).unwrap(), fields),
                false => assert_eq!(sent, ""),
            }
        }
        // The event counts without what cannot be kept, and so do the others of its request.
        for fields in [json!("text"), json!([1]), json!({"a": "x".repeat(fields::MAX_BYTES)})] {
            assert_eq!(send(fields).await, StatusCode::ACCEPTED);
            assert_eq!(app.events.next_batch().unwrap().metrics[0].fields_json, "");
            app.events.confirm();
        }
        // Within the limit as JavaScript writes these numbers, and beyond it here.
        let numbers = vec!["18446744073709552000"; 97].join(",");
        let body = format!(
            r#"{{"metrics": [{{"name": "paid", "targetingKey": "u", "fields": {{"a": [{numbers}]}}}},
                {{"name": "paid", "targetingKey": "v", "fields": {{"b": 1}}}}]}}"#
        );
        assert!(numbers.len() + 10 < fields::MAX_BYTES);
        assert_eq!(post(&app, "/v1/events", "client-shop", &body).await.0, StatusCode::ACCEPTED);
        let mut sent: Vec<_> =
            app.events.next_batch().unwrap().metrics.into_iter().map(|m| m.fields_json).collect();
        sent.sort();
        assert_eq!(sent, ["", r#"{"b":1}"#]);
        assert_eq!(app.events.dropped.load(Ordering::Relaxed), 4);
    }

    /// A project with an experiment on `public`, for everybody but staff.
    fn with_experiment() -> biatec_proto::sync::Snapshot {
        use prost::Message;
        let mut snapshot = snapshot("shop", 1, FLAGS);
        let mut content =
            biatec_proto::sync::SnapshotContent::decode(snapshot.content.as_slice()).unwrap();
        content.experiments.push(biatec_proto::sync::Experiment {
            id: "id".into(),
            key: "colour".into(),
            flag_key: "public".into(),
            eligibility: r#"{"!":[{"var":"staff"}]}"#.into(),
        });
        snapshot.content = content.encode_to_vec();
        snapshot.checksum = sha256(&snapshot.content);
        snapshot
    }

    #[tokio::test]
    async fn participants_of_an_experiment_are_recorded() {
        let app = app(0, json!({}));
        app.store.install(with_experiment(), false).unwrap();
        for (context, experiment) in [
            (json!({"targetingKey": "u"}), json!("colour")),
            (json!({"targetingKey": "s", "staff": true}), Value::Null),
        ] {
            let body = json!({ "context": context }).to_string();
            let (_, _, one) = post(&app, ONE, "client-shop", &body).await;
            let (_, _, all) = post(&app, ALL, "client-shop", &body).await;
            assert_eq!(one["metadata"]["experiment"], experiment);
            assert_eq!(all["flags"][0]["metadata"]["experiment"], experiment);
        }
        let event = |flag: &str| json!({"flag": flag, "variant": "on", "targetingKey": "web"});
        let mut invented = event("public");
        invented["variant"] = "x".repeat(100_000).into();
        let body = json!({"exposures": [event("public"), event("secret"), invented]}).to_string();
        post(&app, "/v1/events", "client-shop", &body).await;
        let batch = app.events.next_batch().unwrap();
        assert_eq!(batch.exposures.len(), 2, "the evaluation of `u` and the event of `web`");
        assert_eq!(batch.evaluations.iter().map(|e| e.count).sum::<u64>(), 2);
    }

    #[tokio::test]
    async fn in_process_exposures_with_a_context_count_only_for_participants() {
        let app = app(0, json!({}));
        app.store.install(with_experiment(), false).unwrap();
        let event = |key: &str, context: Value| json!({"flag": "public", "variant": "on", "targetingKey": key, "context": context});
        let body = json!({"exposures": [
            event("u", json!({"plan": "pro"})),
            event("s", json!({"staff": true})),
            // The key of the event wins over what the context says.
            event("k", json!({"targetingKey": "s", "staff": false})),
        ]})
        .to_string();
        assert_eq!(post(&app, "/v1/events", "client-shop", &body).await.0, StatusCode::ACCEPTED);
        let batch = app.events.next_batch().unwrap();
        assert_eq!(batch.exposures.len(), 2, "not the member of staff");
    }

    #[tokio::test(start_paused = true)]
    async fn the_stream_announces_changes_until_the_key_is_revoked() {
        use futures::StreamExt;
        let app = App { store: Arc::new(Store::empty()), ..app(0, json!({})) };
        let open = |key: &str| {
            let request = Request::get(format!("/ofrep/v1/stream?key={key}"));
            router(app.clone(), &["https://example.com".into()])
                .oneshot(request.body(HttpBody::empty()).unwrap())
        };
        assert_eq!(open("client-shop").await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
        app.store.install(snapshot("shop", 1, FLAGS), false).unwrap();
        app.store.retain(&["shop".into()]).unwrap();
        assert_eq!(open("wrong").await.unwrap().status(), StatusCode::UNAUTHORIZED);
        let mut stream = open("client-shop").await.unwrap().into_body().into_data_stream();
        // The browser sends the id back when it connects again.
        let text = String::from_utf8(stream.next().await.unwrap().unwrap().to_vec()).unwrap();
        assert!(text.contains("id: 1") && text.contains("connected"), "{text}");
        let mut next = snapshot("shop", 2, FLAGS);
        next.published_at = 1_700_000_000;
        app.store.install(next, false).unwrap();
        let text = String::from_utf8(stream.next().await.unwrap().unwrap().to_vec()).unwrap();
        let data = text.lines().find_map(|l| l.strip_prefix("data: ")).unwrap();
        let expected =
            json!({"type": "refetchEvaluation", "etag": "2", "lastModified": 1_700_000_000});
        assert_eq!(serde_json::from_str::<Value>(data).unwrap(), expected);

        // A client that was away hears of the change at once, one that was not does not.
        for (seen, missed, id) in [("1", true, true), ("2", false, true), ("3", false, false)] {
            let request = Request::get("/ofrep/v1/stream?key=client-shop")
                .header("last-event-id", seen)
                .body(HttpBody::empty())
                .unwrap();
            let response = router(app.clone(), &["https://example.com".into()]);
            let mut again = response.oneshot(request).await.unwrap().into_body().into_data_stream();
            let text = String::from_utf8(again.next().await.unwrap().unwrap().to_vec()).unwrap();
            assert_eq!(text.contains("refetchEvaluation"), missed, "{text}");
            assert_eq!(text.contains("id: 2"), id, "{text}");
        }

        app.store.install(snapshot("other", 1, FLAGS), false).unwrap();
        app.store.retain(&["other".into()]).unwrap();
        assert!(stream.next().await.is_none());
    }

    #[tokio::test]
    async fn metrics_describe_the_edge() {
        let app = app(3, json!({}));
        app.store.install(snapshot("shop", 5, FLAGS), false).unwrap();
        let upstream = crate::upstream::tests::upstream(Arc::new(Script::default()));
        let get = |path: &str| {
            let request = Request::get(path).body(HttpBody::empty()).unwrap();
            internal(app.clone(), upstream.clone()).oneshot(request)
        };
        for path in ["/livez", "/readyz"] {
            assert_eq!(get(path).await.unwrap().status(), StatusCode::OK);
        }
        let body = get("/metrics").await.unwrap().into_body();
        let body = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        for line in [
            "biatec_edge_upstream_connected 0",
            "biatec_edge_rate_limited_total 0",
            "biatec_edge_snapshot_revision{project=\"shop\"} 5",
            "biatec_edge_snapshot_signed{project=\"shop\",key=\"\"} 0",
        ] {
            assert!(text.lines().any(|l| l == line), "{line} is missing in\n{text}");
        }
    }
}
