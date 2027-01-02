//! What the tests share: an edge that serves flags over the real sync protocol, and fakes of the
//! parts of the provider.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use biatec_feature_provider::{
    BiatecFeatureProvider, Clock, Collector, CopyStore, EventKind, Exposure, Failure, FlagSource,
    Options, Parts, ProviderEvent, Saved, Snapshot, SourceListener, TrackingDetails, Watch,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio_stream::wrappers::TcpListenerStream;
use tonic::transport::{Identity, ServerTlsConfig};
use tonic::{Request, Response, Status};

pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/server/flagd.sync.v1.rs"));
}

use proto::flag_sync_service_server::{FlagSyncService, FlagSyncServiceServer};

// ---- the edge

#[derive(Clone, Default)]
pub struct Serving {
    /// Without flags the edge accepts the stream and sends nothing.
    pub flags: Option<Value>,
    pub context: Option<Value>,
    pub refuse: bool,
}

#[derive(Clone)]
struct Service {
    serving: watch::Sender<Serving>,
    seen: Arc<Mutex<Vec<BTreeMap<String, String>>>>,
    stop: watch::Receiver<bool>,
}

fn to_value(value: &Value) -> prost_types::Value {
    use prost_types::value::Kind;
    let kind = match value {
        Value::Null => Kind::NullValue(0),
        Value::Bool(b) => Kind::BoolValue(*b),
        Value::Number(n) => Kind::NumberValue(n.as_f64().unwrap()),
        Value::String(s) => Kind::StringValue(s.clone()),
        Value::Array(items) => {
            Kind::ListValue(prost_types::ListValue { values: items.iter().map(to_value).collect() })
        }
        Value::Object(_) => Kind::StructValue(to_struct(value)),
    };
    prost_types::Value { kind: Some(kind) }
}

fn to_struct(value: &Value) -> prost_types::Struct {
    prost_types::Struct {
        fields: value.as_object().unwrap().iter().map(|(k, v)| (k.clone(), to_value(v))).collect(),
    }
}

#[tonic::async_trait]
impl FlagSyncService for Service {
    type SyncFlagsStream = std::pin::Pin<
        Box<dyn tokio_stream::Stream<Item = Result<proto::SyncFlagsResponse, Status>> + Send>,
    >;

    async fn sync_flags(
        &self,
        request: Request<proto::SyncFlagsRequest>,
    ) -> Result<Response<Self::SyncFlagsStream>, Status> {
        let headers = ["authorization", "flagd-selector"]
            .iter()
            .filter_map(|name| {
                let value = request.metadata().get(*name)?.to_str().ok()?;
                Some((name.to_string(), value.to_owned()))
            })
            .collect();
        self.seen.lock().unwrap().push(headers);
        if self.serving.borrow().refuse {
            return Err(Status::unauthenticated("the key is not valid"));
        }
        let mut serving = self.serving.subscribe();
        serving.mark_changed();
        let mut stop = self.stop.clone();
        stop.mark_unchanged();
        let (send, receive) = tokio::sync::mpsc::channel(16);
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    changed = serving.changed() => if changed.is_err() { return },
                    _ = stop.changed() => return,
                    _ = send.closed() => return,
                }
                let now = serving.borrow_and_update().clone();
                if now.refuse {
                    let _ = send.send(Err(Status::permission_denied("blocked"))).await;
                    return;
                }
                let Some(flags) = now.flags else { continue };
                let response = proto::SyncFlagsResponse {
                    flag_configuration: json!({ "flags": flags }).to_string(),
                    sync_context: now.context.as_ref().map(to_struct),
                };
                if send.send(Ok(response)).await.is_err() {
                    return;
                }
            }
        });
        Ok(Response::new(Box::pin(tokio_stream::wrappers::ReceiverStream::new(receive))))
    }

    async fn fetch_all_flags(
        &self,
        _: Request<proto::FetchAllFlagsRequest>,
    ) -> Result<Response<proto::FetchAllFlagsResponse>, Status> {
        Err(Status::unimplemented("not used"))
    }

    async fn get_metadata(
        &self,
        _: Request<proto::GetMetadataRequest>,
    ) -> Result<Response<proto::GetMetadataResponse>, Status> {
        Err(Status::unimplemented("not used"))
    }
}

pub struct Edge {
    service: Service,
    stop: watch::Sender<bool>,
    server: Option<tokio::task::JoinHandle<()>>,
    port: u16,
    identity: Option<Identity>,
}

impl Edge {
    pub async fn start(flags: Option<Value>) -> Self {
        Self::serving(flags, None).await
    }

    /// With TLS when there is an identity.
    pub async fn serving(flags: Option<Value>, identity: Option<Identity>) -> Self {
        let serving = watch::Sender::new(Serving { flags, ..Default::default() });
        let stop = watch::Sender::new(false);
        let service = Service { serving, seen: Arc::default(), stop: stop.subscribe() };
        let mut edge = Self { service, stop, server: None, port: 0, identity };
        edge.listen().await;
        edge
    }

    pub async fn refusing() -> Self {
        let edge = Self::start(None).await;
        edge.serve(|serving| serving.refuse = true);
        edge
    }

    async fn listen(&mut self) {
        let address: SocketAddr = format!("127.0.0.1:{}", self.port).parse().unwrap();
        let mut attempts = 0;
        let listener = loop {
            match TcpListener::bind(address).await {
                Ok(listener) => break listener,
                Err(e) if attempts == 50 => panic!("cannot listen: {e}"),
                Err(_) => {
                    attempts += 1;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
        };
        self.port = listener.local_addr().unwrap().port();
        self.stop.send_replace(false);
        let mut stop = self.stop.subscribe();
        let mut builder = tonic::transport::Server::builder();
        if let Some(identity) = self.identity.clone() {
            builder = builder.tls_config(ServerTlsConfig::new().identity(identity)).unwrap();
        }
        let server = builder.add_service(FlagSyncServiceServer::new(self.service.clone()));
        self.server = Some(tokio::spawn(async move {
            let stopped = async move {
                let _ = stop.wait_for(|stop| *stop).await;
            };
            server
                .serve_with_incoming_shutdown(TcpListenerStream::new(listener), stopped)
                .await
                .unwrap();
        }));
    }

    pub fn serve(&self, change: impl FnOnce(&mut Serving)) {
        self.service.serving.send_modify(change);
    }

    pub fn change(&self, flags: Value) {
        self.serve(|serving| serving.flags = Some(flags));
    }

    pub async fn stop(&mut self) {
        self.stop.send_replace(true);
        if let Some(server) = self.server.take() {
            let _ = server.await;
        }
    }

    pub async fn restart(&mut self) {
        if self.server.is_none() {
            self.listen().await;
        }
    }

    pub fn address(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// The headers of every stream that was opened.
    pub fn seen(&self) -> Vec<BTreeMap<String, String>> {
        self.service.seen.lock().unwrap().clone()
    }

    pub fn options(&self) -> Options {
        let mut options = Options::new(self.address(), "server-key");
        options.backoff = Duration::from_millis(50);
        options.max_backoff = Duration::from_millis(200);
        options
    }

    pub fn provider(&self) -> BiatecFeatureProvider {
        BiatecFeatureProvider::new(self.options()).unwrap()
    }
}

// ---- fakes

pub fn flags() -> Value {
    json!({
        "on": { "state": "ENABLED", "variants": { "on": true, "off": false }, "defaultVariant": "on" },
        "text": { "state": "ENABLED", "variants": { "hello": "hello", "bye": "bye" }, "defaultVariant": "hello" },
    })
}

pub fn document(flags: Value) -> String {
    json!({ "flags": flags }).to_string()
}

/// A source that the test controls.
#[derive(Default)]
pub struct FakeSource {
    /// Of the run that watches now.
    listener: Arc<Mutex<Option<Arc<dyn SourceListener>>>>,
    last: Mutex<Option<Arc<dyn SourceListener>>>,
    pub started: AtomicUsize,
    pub watching: Arc<AtomicUsize>,
}

impl FakeSource {
    /// Also of a run that stopped watching, whose answers must not count.
    fn listener(&self) -> Arc<dyn SourceListener> {
        self.last.lock().unwrap().clone().expect("the source is not watched")
    }

    pub async fn watched(&self) {
        until(|| self.listener.lock().unwrap().is_some()).await;
    }

    pub fn snapshot(&self, flags: Value) {
        self.text(&document(flags), None);
    }

    pub fn text(&self, flags: &str, context: Option<Value>) {
        let context = context.map(|c| c.as_object().unwrap().clone());
        self.listener().snapshot(Snapshot { flags: flags.to_owned(), context });
    }

    pub fn unreachable(&self) {
        self.listener().failure(Failure {
            refused: false,
            fatal: false,
            message: "connection refused".into(),
        });
    }

    pub fn refused(&self, fatal: bool) {
        self.listener().failure(Failure {
            refused: true,
            fatal,
            message: "the key is not valid".into(),
        });
    }
}

impl FlagSource for FakeSource {
    fn watch(&self, listener: Arc<dyn SourceListener>) -> Watch {
        *self.listener.lock().unwrap() = Some(listener.clone());
        *self.last.lock().unwrap() = Some(listener);
        self.started.fetch_add(1, Ordering::SeqCst);
        self.watching.fetch_add(1, Ordering::SeqCst);
        let watching = self.watching.clone();
        let current = self.listener.clone();
        Watch::new(move || {
            current.lock().unwrap().take();
            watching.fetch_sub(1, Ordering::SeqCst);
        })
    }
}

/// A store in memory.
#[derive(Default)]
pub struct FakeStore {
    pub saved: Mutex<Option<Saved>>,
    pub writes: Mutex<Vec<Snapshot>>,
    pub reads: AtomicUsize,
    pub cleared: AtomicUsize,
    pub closed: AtomicUsize,
    pub failing: AtomicBool,
    pub slow_ms: AtomicUsize,
    pub slow_read_ms: AtomicUsize,
    pub slow_clear_ms: AtomicUsize,
}

impl FakeStore {
    pub fn holding(flags: Value, saved_at: i64) -> Self {
        let store = Self::default();
        *store.saved.lock().unwrap() =
            Some(Saved { snapshot: Snapshot { flags: document(flags), context: None }, saved_at });
        store
    }

    pub fn writes(&self) -> usize {
        self.writes.lock().unwrap().len()
    }
}

#[async_trait]
impl CopyStore for FakeStore {
    async fn read(&self) -> Option<Saved> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(self.slow_read_ms.load(Ordering::SeqCst) as u64))
            .await;
        self.saved.lock().unwrap().clone()
    }

    async fn write(&self, snapshot: &Snapshot) -> Result<(), String> {
        tokio::time::sleep(Duration::from_millis(self.slow_ms.load(Ordering::SeqCst) as u64)).await;
        if self.failing.load(Ordering::SeqCst) {
            return Err("the disk is full".into());
        }
        self.writes.lock().unwrap().push(snapshot.clone());
        *self.saved.lock().unwrap() = Some(Saved { snapshot: snapshot.clone(), saved_at: 1 });
        Ok(())
    }

    async fn clear(&self) {
        let wait = self.slow_clear_ms.load(Ordering::SeqCst) as u64;
        tokio::time::sleep(Duration::from_millis(wait)).await;
        self.cleared.fetch_add(1, Ordering::SeqCst);
        *self.saved.lock().unwrap() = None;
    }

    async fn close(&self) {
        self.closed.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
pub struct FakeCollector {
    pub exposures: Mutex<Vec<Exposure>>,
    pub tracked: Mutex<Vec<(String, String, TrackingDetails)>>,
    pub closed: AtomicUsize,
    pub slow_ms: AtomicUsize,
}

#[async_trait]
impl Collector for FakeCollector {
    fn expose(&self, exposure: Exposure) {
        self.exposures.lock().unwrap().push(exposure);
    }

    fn track(&self, name: &str, targeting_key: &str, details: &TrackingDetails) {
        self.tracked.lock().unwrap().push((name.into(), targeting_key.into(), details.clone()));
    }

    async fn close(&self) {
        tokio::time::sleep(Duration::from_millis(self.slow_ms.load(Ordering::SeqCst) as u64)).await;
        self.closed.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Default)]
pub struct FakeClock(pub AtomicI64);

impl Clock for FakeClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// A provider made of fakes, and what it says.
pub struct Harness {
    pub provider: BiatecFeatureProvider,
    pub source: Arc<FakeSource>,
    pub store: Arc<FakeStore>,
    pub collector: Arc<FakeCollector>,
    pub clock: Arc<FakeClock>,
    pub events: Arc<Mutex<Vec<ProviderEvent>>>,
}

pub const KINDS: [EventKind; 4] =
    [EventKind::Ready, EventKind::Stale, EventKind::Error, EventKind::ConfigurationChanged];

pub fn record(provider: &BiatecFeatureProvider) -> Arc<Mutex<Vec<ProviderEvent>>> {
    let events = Arc::new(Mutex::new(Vec::new()));
    for kind in KINDS {
        let events = events.clone();
        provider.on(kind, move |event| events.lock().unwrap().push(event.clone()));
    }
    events
}

pub fn harness_with(store: Option<FakeStore>, change: impl FnOnce(&mut Options)) -> Harness {
    let mut options = Options::new("edge:8013", "server-key");
    options.connect_timeout = Duration::from_millis(200);
    change(&mut options);
    let source = Arc::new(FakeSource::default());
    let with_store = store.is_some();
    let store = Arc::new(store.unwrap_or_default());
    let collector = Arc::new(FakeCollector::default());
    let clock = Arc::new(FakeClock(AtomicI64::new(1_798_900_000_000)));
    let made = collector.clone();
    let parts = Parts {
        source: Some(source.clone()),
        store: with_store.then(|| store.clone() as Arc<dyn CopyStore>),
        clock: Some(clock.clone()),
        collector: Some(Arc::new(move || made.clone() as Arc<dyn Collector>)),
    };
    let provider = BiatecFeatureProvider::with_parts(options, parts).unwrap();
    let events = record(&provider);
    Harness { provider, source, store, collector, clock, events }
}

pub fn harness() -> Harness {
    harness_with(None, |_| ())
}

impl Harness {
    pub fn kinds(&self) -> Vec<EventKind> {
        self.events.lock().unwrap().iter().map(|e| e.kind).collect()
    }

    /// Starts, and answers the start with these flags.
    pub async fn ready(&self, flags: Value) {
        let provider = self.provider.clone();
        let start = tokio::spawn(async move { provider.start().await });
        self.source.watched().await;
        self.source.snapshot(flags);
        start.await.unwrap().unwrap();
    }
}

pub async fn until(check: impl Fn() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(std::time::Instant::now() < end, "nothing happened");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}
