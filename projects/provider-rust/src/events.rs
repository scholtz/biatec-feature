//! Exposure of experiments and tracked events (docs/PROVIDERS.md, section 8).

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use http::{Request, header};
use http_body_util::{BodyExt, Full};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use serde::Serialize;
use serde_json::{Map, Value};

const MAX_BATCH: usize = 1000;
const MAX_QUEUE: usize = 10_000;
const MAX_VALUE: f64 = 1e15;
const MAX_NAME: usize = 100;
const MAX_CONTEXT: usize = 8192;
const MAX_FIELDS: usize = 20;
const MAX_FIELD_DEPTH: usize = 5;
const MAX_FIELD_BYTES: usize = 2048;
const MAX_REQUEST: usize = 200_000;
const MAX_CHECKED: usize = 50;
const MAX_QUEUED_CONTEXTS: usize = 1000;
const MAX_TRIES: u32 = 3;
const TIMEOUT: Duration = Duration::from_secs(10);

/// A unit that saw a variant of a flag with a running experiment.
#[derive(Debug, Clone, PartialEq)]
pub struct Exposure {
    pub flag: String,
    pub variant: String,
    pub targeting_key: String,
    /// The context of the evaluation.
    pub context: Map<String, Value>,
    /// Set when the edge has decided who takes part; the context is then not sent.
    pub experiment: Option<String>,
    /// What is measured, for an experiment that the edge decides on.
    pub measurement: Option<String>,
}

/// The details of a tracked event (specification 6.2).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackingDetails {
    /// 1 when none is given.
    pub value: Option<f64>,
    /// Custom fields. They are not hashed and can hold personal data: send only what may be
    /// stored.
    pub fields: Map<String, Value>,
}

impl TrackingDetails {
    #[must_use]
    pub fn with_value(mut self, value: f64) -> Self {
        self.value = Some(value);
        self
    }

    #[must_use]
    pub fn with_field(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.fields.insert(name.into(), value.into());
        self
    }
}

/// Takes experiment data and delivers it in the background. [`HttpCollector`] is one; a test or
/// an application can give its own in [`crate::Parts`].
#[async_trait]
pub trait Collector: Send + Sync {
    /// Must not block: it runs for every evaluation of a flag with an experiment.
    fn expose(&self, exposure: Exposure);
    /// Must not block.
    fn track(&self, name: &str, targeting_key: &str, details: &TrackingDetails);
    /// Delivers what is left and stops.
    async fn close(&self);
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Seen {
    flag: String,
    variant: String,
    targeting_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    context: Option<Map<String, Value>>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Metric {
    name: String,
    targeting_key: String,
    value: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    fields: Option<Map<String, Value>>,
}

/// An event with the order in which it was recorded.
struct Queued<T> {
    order: u64,
    event: T,
}

#[derive(Default)]
struct Queues {
    order: u64,
    exposures: VecDeque<Queued<Seen>>,
    metrics: VecDeque<Queued<Metric>>,
    seen: HashSet<(String, u64)>,
    tries: HashMap<String, u32>,
    queued_contexts: usize,
}

#[derive(Default)]
struct Room {
    events: usize,
    bytes: usize,
    checked: usize,
}

/// Takes events from the front of a queue, as many as one request may have, and only those that
/// were recorded before `limit`.
fn take<T: Serialize>(
    queue: &mut VecDeque<Queued<T>>,
    room: &mut Room,
    limit: u64,
    checked: impl Fn(&T) -> bool,
) -> Vec<Queued<T>> {
    let mut taken = Vec::new();
    while room.events > 0 && queue.front().is_some_and(|next| next.order < limit) {
        let next = &queue[0].event;
        let size = serde_json::to_vec(next).map_or(0, |text| text.len()) + 1;
        let count = usize::from(checked(next));
        // One event always fits, whatever its size.
        if (room.bytes < size || room.checked < count) && !taken.is_empty() {
            break;
        }
        room.bytes = room.bytes.saturating_sub(size);
        room.checked = room.checked.saturating_sub(count);
        room.events -= 1;
        taken.extend(queue.pop_front());
    }
    taken
}

/// Whether the custom fields are within the limits of the edge.
fn within_limits(fields: &Map<String, Value>) -> bool {
    fn writable(text: &str) -> bool {
        !text.contains('\0')
    }
    fn level(value: &Value, depth: usize) -> bool {
        match value {
            Value::String(text) => writable(text),
            Value::Array(items) => {
                depth <= MAX_FIELD_DEPTH && items.iter().all(|item| level(item, depth + 1))
            }
            Value::Object(map) => {
                depth <= MAX_FIELD_DEPTH
                    && map.iter().all(|(name, item)| {
                        writable(name) && name.len() <= MAX_NAME && level(item, depth + 1)
                    })
            }
            _ => true,
        }
    }
    fields.len() <= MAX_FIELDS
        && serde_json::to_vec(fields).is_ok_and(|text| text.len() <= MAX_FIELD_BYTES)
        && fields
            .iter()
            .all(|(name, item)| writable(name) && name.len() <= MAX_NAME && level(item, 2))
}

struct Delivery {
    client: Option<Client<HttpsConnector<HttpConnector>, Full<Bytes>>>,
    url: String,
    authorization: String,
}

/// Sends the events to `POST {url}/v1/events` of the edge. Errors never reach the application;
/// undelivered events are kept up to a limit.
pub struct HttpCollector {
    delivery: Delivery,
    queues: Mutex<Queues>,
    /// One delivery at a time: a metric must not overtake the exposure before it.
    sending: tokio::sync::Mutex<()>,
    dropped: AtomicU64,
    dropped_fields: AtomicU64,
    timer: Mutex<Option<tokio::task::AbortHandle>>,
}

impl HttpCollector {
    /// Starts delivering every `flush_interval`. It needs a Tokio runtime.
    pub fn new(url: &str, key: &str, flush_interval: Duration) -> Arc<Self> {
        let connector = HttpsConnectorBuilder::new()
            .with_provider_and_native_roots(tonic_provider())
            .map(|builder| builder.https_or_http().enable_http1().build());
        let client = match connector {
            Ok(connector) => Some(Client::builder(TokioExecutor::new()).build(connector)),
            Err(e) => {
                log::error!("Biatec Feature: no events are sent: {e}");
                None
            }
        };
        let collector = Arc::new(Self {
            delivery: Delivery {
                client,
                url: format!("{}/v1/events", url.trim_end_matches('/')),
                authorization: format!("Bearer {}", crate::options::trim(key)),
            },
            queues: Mutex::default(),
            sending: tokio::sync::Mutex::new(()),
            dropped: AtomicU64::new(0),
            dropped_fields: AtomicU64::new(0),
            timer: Mutex::new(None),
        });
        let weak: Weak<Self> = Arc::downgrade(&collector);
        let interval = flush_interval.max(Duration::from_millis(10));
        let timer = tokio::spawn(async move {
            loop {
                tokio::time::sleep(interval).await;
                let Some(collector) = weak.upgrade() else { return };
                // On its own, so that stopping the timer does not break a request off.
                let _ = tokio::spawn(async move { collector.flush().await }).await;
            }
        });
        *collector.timer.lock().unwrap_or_else(PoisonError::into_inner) =
            Some(timer.abort_handle());
        collector
    }

    /// Evaluations whose context was too large, so that no exposure was sent.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Tracked events that were sent without their custom fields, which were beyond the limits.
    pub fn dropped_fields(&self) -> u64 {
        self.dropped_fields.load(Ordering::Relaxed)
    }

    fn queues(&self) -> MutexGuard<'_, Queues> {
        self.queues.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Delivers what is queued, until a request fails.
    pub async fn flush(&self) {
        let _one = self.sending.lock().await;
        while self.deliver().await {}
    }

    /// One request. Tells whether there is more to send right after it.
    async fn deliver(&self) -> bool {
        let (exposures, metrics) = {
            let mut queues = self.queues();
            let mut room = Room { events: MAX_BATCH, bytes: MAX_REQUEST, checked: MAX_CHECKED };
            let exposures =
                take(&mut queues.exposures, &mut room, u64::MAX, |e| e.context.is_some());
            // The edge counts what a person does after the exposure of that person. So a metric
            // waits until all exposures that were recorded before it are on their way.
            let limit = queues.exposures.front().map_or(u64::MAX, |first| first.order);
            let metrics = take(&mut queues.metrics, &mut room, limit, |_| false);
            queues.queued_contexts -=
                exposures.iter().filter(|e| e.event.context.is_some()).count();
            (exposures, metrics)
        };
        if exposures.is_empty() && metrics.is_empty() {
            return false;
        }
        #[derive(Serialize)]
        struct Batch<'a> {
            exposures: Vec<&'a Seen>,
            metrics: Vec<&'a Metric>,
        }
        let body = serde_json::to_vec(&Batch {
            exposures: exposures.iter().map(|e| &e.event).collect(),
            metrics: metrics.iter().map(|m| &m.event).collect(),
        });
        let Ok(body) = body else { return false };
        if self.send(body).await {
            let queues = self.queues();
            return !queues.exposures.is_empty() || !queues.metrics.is_empty();
        }
        let mut queues = self.queues();
        queues.queued_contexts += exposures.iter().filter(|e| e.event.context.is_some()).count();
        for event in exposures.into_iter().rev() {
            queues.exposures.push_front(event);
        }
        for event in metrics.into_iter().rev() {
            queues.metrics.push_front(event);
        }
        false
    }

    /// `false` when the events are to be kept: a network error, 429 or 5xx.
    async fn send(&self, body: Vec<u8>) -> bool {
        // Without a client or with a key that no header can hold, nothing ever arrives.
        let Some(client) = &self.delivery.client else { return true };
        let request = Request::post(&self.delivery.url)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, &self.delivery.authorization)
            .body(Full::new(Bytes::from(body)));
        let request = match request {
            Ok(request) => request,
            Err(e) => {
                log::error!("Biatec Feature: events cannot be sent: {e}");
                return true;
            }
        };
        let exchange = async {
            let response = client.request(request).await.ok()?;
            let status = response.status();
            let _ = response.into_body().collect().await;
            Some(status)
        };
        match tokio::time::timeout(TIMEOUT, exchange).await {
            Ok(Some(status)) => !(status.is_server_error() || status.as_u16() == 429),
            _ => false,
        }
    }
}

/// The cryptography of rustls that tonic brings, so that no provider has to be set up.
// Deprecated for the lack of post-quantum algorithms, which tonic does not have here either.
#[allow(deprecated)]
fn tonic_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

impl Drop for HttpCollector {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.lock().unwrap_or_else(PoisonError::into_inner).take() {
            timer.abort();
        }
    }
}

#[async_trait]
impl Collector for HttpCollector {
    fn expose(&self, exposure: Exposure) {
        let Exposure { flag, variant, targeting_key, context, experiment, measurement } = exposure;
        // The edge refuses a whole batch for a variant with NUL.
        if variant.is_empty() || variant.contains('\0') || targeting_key.is_empty() {
            return;
        }
        let decided = experiment.is_some();
        let measured = experiment.or(measurement);
        let base = Value::from(vec![
            Value::from(flag.as_str()),
            variant.as_str().into(),
            targeting_key.as_str().into(),
            measured.into(),
        ])
        .to_string();
        let mut queues = self.queues();
        let mut seen = Seen { flag, variant, targeting_key, context: None };
        let mut fingerprint = 0;
        if !decided {
            // Cheap checks first, because this runs for every evaluation.
            if queues.tries.get(&base).is_some_and(|tries| *tries >= MAX_TRIES)
                || queues.queued_contexts >= MAX_QUEUED_CONTEXTS
                || queues.exposures.len() >= MAX_QUEUE
            {
                return;
            }
            let text = serde_json::to_string(&context).unwrap_or_default();
            if text.is_empty() || text.len() > MAX_CONTEXT {
                self.dropped.fetch_add(1, Ordering::Relaxed);
                return;
            }
            let mut hasher = DefaultHasher::new();
            text.hash(&mut hasher);
            fingerprint = hasher.finish();
            seen.context = Some(context);
        }
        // The edge decides on the context, so another context is another try, a few times.
        let id = (base, fingerprint);
        // Not remembered as seen while there is no room, so that it is recorded later.
        if queues.seen.contains(&id) || queues.exposures.len() >= MAX_QUEUE {
            return;
        }
        if seen.context.is_some() {
            if queues.tries.len() >= MAX_QUEUE {
                queues.tries.clear();
            }
            *queues.tries.entry(id.0.clone()).or_default() += 1;
            queues.queued_contexts += 1;
        }
        if queues.seen.len() >= MAX_QUEUE {
            queues.seen.clear();
        }
        queues.seen.insert(id);
        queues.order += 1;
        let order = queues.order;
        queues.exposures.push_back(Queued { order, event: seen });
    }

    fn track(&self, name: &str, targeting_key: &str, details: &TrackingDetails) {
        let value = details.value.unwrap_or(1.0);
        // The edge refuses a whole batch for one unreadable event.
        if targeting_key.is_empty()
            || name.is_empty()
            || name.contains('\0')
            || name.len() > MAX_NAME
            || !value.is_finite()
            || value.abs() > MAX_VALUE
        {
            return;
        }
        let fields = if details.fields.is_empty() {
            None
        } else if within_limits(&details.fields) {
            Some(details.fields.clone())
        } else {
            self.dropped_fields.fetch_add(1, Ordering::Relaxed);
            None
        };
        let mut queues = self.queues();
        if queues.metrics.len() < MAX_QUEUE {
            queues.order += 1;
            let order = queues.order;
            let event = Metric {
                name: name.to_owned(),
                targeting_key: targeting_key.to_owned(),
                value,
                fields,
            };
            queues.metrics.push_back(Queued { order, event });
        }
    }

    async fn close(&self) {
        if let Some(timer) = self.timer.lock().unwrap_or_else(PoisonError::into_inner).take() {
            timer.abort();
        }
        self.flush().await;
    }
}
