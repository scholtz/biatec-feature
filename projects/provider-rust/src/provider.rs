use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use biatec_engine::{EXPOSURE_MARKER, MEASUREMENT_MARKER, Reason};
use open_feature::provider::{
    FeatureProvider, ProviderMetadata, ProviderStatus, ResolutionDetails,
};
use open_feature::{
    EvaluationContext, EvaluationDetails, EvaluationError, EvaluationErrorCode, EvaluationReason,
    EvaluationResult, FlagMetadata, FlagMetadataValue, Hook, HookContext, HookHints, HookWrapper,
    StructValue, Value as OfValue,
};
use serde_json::{Map, Value};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::cache::{Cache, Key};
use crate::context::{overlay, to_json};
use crate::copy::{CopyStore, DirectoryCopy, Saved, copy_source};
use crate::emitter::{Emitter, ErrorCode, EventKind, HandlerId, ProviderEvent, call};
use crate::events::{Collector, Exposure, HttpCollector, TrackingDetails};
use crate::flags::{Answer, Flags, Kind, whole};
use crate::options::{ConfigError, CopyLocation, Options};
use crate::source::{Failure, FlagSource, GrpcSource, Snapshot, SourceListener, Watch};
use crate::writer::CopyWriter;

const DEFAULT_REFRESH: Duration = Duration::from_secs(5 * 60);
/// Whatever the settings say, the copy is not written more often than this.
const MIN_REFRESH: Duration = Duration::from_secs(1);
const FUTURE_TOLERANCE_MS: i64 = 60_000;

/// The time of the day, which rules read as `$flagd.timestamp` and the age of a copy is told by.
pub trait Clock: Send + Sync {
    /// Milliseconds since 1970.
    fn now_ms(&self) -> i64;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
    }
}

/// Makes the collector of a run.
pub type CollectorFactory = Arc<dyn Fn() -> Arc<dyn Collector> + Send + Sync>;

/// What a test, or an application with its own, replaces.
#[derive(Default, Clone)]
pub struct Parts {
    /// Instead of the gRPC stream of the edge.
    pub source: Option<Arc<dyn FlagSource>>,
    /// Instead of the copy of [`Options::copy`].
    pub store: Option<Arc<dyn CopyStore>>,
    pub clock: Option<Arc<dyn Clock>>,
    /// Instead of [`HttpCollector`]. It is called when the provider starts.
    pub collector: Option<CollectorFactory>,
}

/// Where the provider stands. The SDK has no fatal state, so its `status` says `Error` then.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderState {
    NotReady,
    Ready,
    /// The flags are from a copy, or the edge cannot be reached for now.
    Stale,
    /// The edge refused, or there was nothing to start from.
    Error,
    /// The settings can never work.
    Fatal,
}

/// Why [`BiatecFeatureProvider::start`] failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct InitError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Nothing from the edge or from a copy yet.
    Starting,
    Ready,
    Stale,
    Error,
    Fatal,
}

type Outcome = Option<Result<(), InitError>>;

/// From a start to the shutdown that ends it.
struct Run {
    id: u64,
    /// Taken by whatever ends the start.
    first: Option<watch::Sender<Outcome>>,
    outcome: watch::Receiver<Outcome>,
    watch: Option<Watch>,
    tasks: Vec<AbortHandle>,
    /// A read of the copy was begun because the connection failed.
    early_read: bool,
    /// One read of the copy at a time.
    reading: Arc<tokio::sync::Mutex<()>>,
    handle: Handle,
}

impl Drop for Run {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

struct State {
    phase: Phase,
    flags: Option<Arc<Flags>>,
    /// What the edge adds to every evaluation.
    context: Arc<Map<String, Value>>,
    current: Option<Snapshot>,
    last_saved: Option<Snapshot>,
    run: Option<Run>,
    runs: u64,
    writer: Option<Arc<CopyWriter>>,
    collector: Option<Arc<dyn Collector>>,
    cache: Option<Cache>,
    warned_events: bool,
}

struct Inner {
    options: Options,
    parts: Parts,
    clock: Arc<dyn Clock>,
    events: Emitter,
    state: Mutex<State>,
}

/// Evaluates flags in the application, with the flags that the edge sends. When the edge cannot
/// be reached at the start, it uses the copy of the last flags, if the application asked for one.
///
/// A clone is another handle on the same provider. Give one to the SDK and keep one: events,
/// [`track`](Self::track) and [`shutdown`](Self::shutdown) are here, not in the SDK. When the
/// last handle is dropped, the connection to the edge is closed.
#[derive(Clone)]
pub struct BiatecFeatureProvider {
    inner: Arc<Inner>,
    metadata: ProviderMetadata,
    hooks: Vec<HookWrapper>,
}

impl std::fmt::Debug for BiatecFeatureProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BiatecFeatureProvider")
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

impl BiatecFeatureProvider {
    /// Nothing is connected before [`start`](Self::start), which the SDK calls in `set_provider`.
    pub fn new(options: Options) -> Result<Self, ConfigError> {
        Self::with_parts(options, Parts::default())
    }

    pub fn with_parts(options: Options, parts: Parts) -> Result<Self, ConfigError> {
        if options.address.is_empty() && parts.source.is_none() {
            return Err(ConfigError("the address of the edge is needed".into()));
        }
        let cache = options.cache.map(Cache::new);
        let clock = parts.clock.clone().unwrap_or_else(|| Arc::new(SystemClock));
        let state = State {
            phase: Phase::Starting,
            flags: None,
            context: Arc::default(),
            current: None,
            last_saved: None,
            run: None,
            runs: 0,
            writer: None,
            collector: None,
            cache,
            warned_events: false,
        };
        let inner = Arc::new(Inner {
            options,
            parts,
            clock,
            events: Emitter::default(),
            state: Mutex::new(state),
        });
        let hooks = vec![HookWrapper::new(ProviderHook(Arc::downgrade(&inner)))];
        Ok(Self { inner, metadata: ProviderMetadata::new("Biatec Feature"), hooks })
    }

    /// Connects to the edge and waits for the flags. Call it to learn why a start failed, which
    /// the SDK cannot say. The provider keeps trying after a failure, unless it is fatal, and
    /// calling this again makes a new attempt at once and waits for it. While the provider has
    /// flags, it answers `Ok`.
    pub async fn start(&self) -> Result<(), InitError> {
        let mut outcome = self.begin();
        // A start that failed, of a provider that has the flags by now.
        if matches!(*outcome.borrow(), Some(Err(_)))
            && matches!(self.state(), ProviderState::Ready | ProviderState::Stale)
        {
            return Ok(());
        }
        let closed =
            || InitError { code: ErrorCode::General, message: "the provider was closed".into() };
        match outcome.wait_for(Option::is_some).await {
            Ok(answer) => answer.clone().unwrap_or_else(|| Err(closed())),
            Err(_) => Err(closed()),
        }
    }

    /// Starts a run, unless there is one.
    fn begin(&self) -> watch::Receiver<Outcome> {
        let inner = &self.inner;
        // Dropped after the lock: it stops the stream.
        let _failed;
        let (id, outcome) = {
            let mut state = inner.lock();
            // After a failure, a start is a new attempt, not the answer of the old one.
            let ended = state.run.as_ref().is_some_and(|run| run.first.is_none());
            _failed = (ended && state.phase == Phase::Error).then(|| state.run.take()).flatten();
            if let Some(run) = &state.run {
                return run.outcome.clone();
            }
            if _failed.is_some() {
                state.phase = Phase::Starting;
            }
            let handle = Handle::current();
            state.runs += 1;
            let id = state.runs;
            inner.open_store(&mut state, &handle);
            // What an attempt before has queued is still to be delivered.
            if state.collector.is_none() {
                state.collector = inner.collector();
            }
            let (first, outcome) = watch::channel(None);
            let mut tasks = Vec::new();

            let weak = Arc::downgrade(inner);
            let wait = inner.options.connect_timeout;
            tasks.push(
                handle
                    .spawn(async move {
                        tokio::time::sleep(wait).await;
                        if let Some(inner) = weak.upgrade() {
                            inner.give_up(id).await;
                        }
                    })
                    .abort_handle(),
            );
            if state.writer.is_some() {
                let weak = Arc::downgrade(inner);
                let every = inner.refresh();
                tasks.push(
                    handle
                        .spawn(async move {
                            loop {
                                tokio::time::sleep(every).await;
                                let Some(inner) = weak.upgrade() else { return };
                                let mut state = inner.lock();
                                if state.phase == Phase::Ready
                                    && let Some(current) = state.current.clone()
                                {
                                    save(&mut state, current, true);
                                }
                            }
                        })
                        .abort_handle(),
                );
            }
            state.run = Some(Run {
                id,
                first: Some(first),
                outcome: outcome.clone(),
                watch: None,
                tasks,
                early_read: false,
                reading: Arc::default(),
                handle,
            });
            (id, outcome)
        };
        let source: Arc<dyn FlagSource> =
            inner.parts.source.clone().unwrap_or_else(|| Arc::new(GrpcSource::new(&inner.options)));
        // Without the lock: a source may answer right away.
        let watch = source.watch(Arc::new(Listener { inner: Arc::downgrade(inner), run: id }));
        let mut state = inner.lock();
        // Not when the run is already over, or fatal: the watch is dropped then, and stops.
        if state.phase != Phase::Fatal
            && let Some(run) = state.run.as_mut().filter(|run| run.id == id)
        {
            run.watch = Some(watch);
        }
        outcome
    }

    /// Stops the stream, delivers what is left of the events and waits for the writes of the
    /// copy, both together at most [`Options::close_timeout`]. The provider is then as new and
    /// can be started again. Calling it again does nothing.
    pub async fn shutdown(&self) {
        let inner = &self.inner;
        let (run, collector, writer) = {
            let mut state = inner.lock();
            let run = state.run.take();
            let collector = state.collector.take();
            let writer = state.writer.clone();
            state.phase = Phase::Starting;
            state.flags = None;
            state.context = Arc::default();
            state.current = None;
            state.last_saved = None;
            if let Some(cache) = &mut state.cache {
                cache.clear();
            }
            (run, collector, writer)
        };
        let Some(mut run) = run else { return };
        run.watch = None;
        // Somebody who still waits for the start is told.
        if let Some(first) = run.first.take() {
            let error =
                InitError { code: ErrorCode::General, message: "the provider was closed".into() };
            inner.events.emit(&ProviderEvent::error(error.code, &error.message));
            first.send_replace(Some(Err(error)));
        }
        let handle = run.handle.clone();
        drop(run);
        // On their own, so that writes that are under way go on after the time limit.
        let saved = handle.spawn(async move {
            if let Some(writer) = writer {
                writer.idle().await;
                writer.store.close().await;
            }
        });
        let delivered = handle.spawn(async move {
            if let Some(collector) = collector {
                collector.close().await;
            }
        });
        let _ = tokio::time::timeout(inner.options.close_timeout, async {
            let _ = saved.await;
            let _ = delivered.await;
        })
        .await;
    }

    pub fn state(&self) -> ProviderState {
        let state = self.inner.lock();
        match state.phase {
            Phase::Starting => ProviderState::NotReady,
            Phase::Ready => ProviderState::Ready,
            Phase::Stale => ProviderState::Stale,
            Phase::Error => ProviderState::Error,
            Phase::Fatal => ProviderState::Fatal,
        }
    }

    /// Calls `handler` for every event of this kind. If the provider is already in the state of
    /// the event, it is called at once as well (specification 5.3.3). Handlers must be quick.
    pub fn on(
        &self,
        kind: EventKind,
        handler: impl Fn(&ProviderEvent) + Send + Sync + 'static,
    ) -> HandlerId {
        let handler: Arc<dyn Fn(&ProviderEvent) + Send + Sync> = Arc::new(handler);
        let id = self.inner.events.add(kind, handler.clone());
        let past = match (kind, self.state()) {
            (EventKind::Ready, ProviderState::Ready) | (EventKind::Stale, ProviderState::Stale) => {
                Some(ProviderEvent::new(kind, None))
            }
            (EventKind::Error, ProviderState::Error) => {
                Some(ProviderEvent::error(ErrorCode::General, "the provider is in the error state"))
            }
            (EventKind::Error, ProviderState::Fatal) => Some(ProviderEvent::error(
                ErrorCode::ProviderFatal,
                "the settings of the provider cannot be used",
            )),
            _ => None,
        };
        if let Some(event) = past {
            call(&handler, &event);
        }
        id
    }

    pub fn remove_handler(&self, id: HandlerId) {
        self.inner.events.remove(id);
    }

    /// Records something that an experiment measures, such as a purchase (specification 6). The
    /// Rust SDK has no `track`, so it is on the provider, and the context is the one given here.
    /// An event without a targeting key belongs to nobody and is left out. Never blocks.
    pub fn track(
        &self,
        name: &str,
        context: &EvaluationContext,
        details: Option<&TrackingDetails>,
    ) {
        let collector = {
            let mut state = self.inner.lock();
            if state.collector.is_none() {
                self.inner.no_events(&mut state);
            }
            state.collector.clone()
        };
        if let (Some(collector), Some(key)) = (collector, &context.targeting_key) {
            let default = TrackingDetails::default();
            collector.track(name, key, details.unwrap_or(&default));
        }
    }

    /// One evaluation, as the resolvers of the SDK do it.
    fn resolve(
        &self,
        kind: Kind,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<Answer> {
        let (flags, edge, cached) = {
            let state = self.inner.lock();
            let failure = match state.phase {
                Phase::Starting => {
                    Some((EvaluationErrorCode::ProviderNotReady, "the provider is not initialized"))
                }
                Phase::Fatal => Some((
                    EvaluationErrorCode::General("PROVIDER_FATAL".into()),
                    "the settings of the provider cannot be used",
                )),
                _ => None,
            };
            if let Some((code, message)) = failure {
                return Err(error(code, message));
            }
            let Some(flags) = state.flags.clone() else {
                return Err(error(
                    EvaluationErrorCode::FlagNotFound,
                    &format!("flag '{flag}' was not found"),
                ));
            };
            let cached = state.cache.is_some() && flags.cacheable(flag);
            (flags, state.context.clone(), cached)
        };
        let merged = overlay(context, &edge);
        let (json, faithful) = to_json(&merged);
        let key: Option<Key> =
            (cached && faithful).then(|| Cache::key(kind, flag, &json)).flatten();
        if let Some(key) = &key
            && let Some(mut answer) = self.inner.kept(&flags, key)
        {
            answer.reason_cached();
            return Ok(answer);
        }
        let now = self.inner.clock.now_ms().div_euclid(1000);
        let answer = flags.evaluate(flag, kind, json, now).map_err(|failed| {
            let code = match failed.code {
                "FLAG_NOT_FOUND" => EvaluationErrorCode::FlagNotFound,
                "PARSE_ERROR" => EvaluationErrorCode::ParseError,
                "TYPE_MISMATCH" => EvaluationErrorCode::TypeMismatch,
                other => EvaluationErrorCode::General(other.to_owned()),
            };
            error(code, &failed.message)
        })?;
        // Only an answer that the flag gave: the default of the application is evaluated again.
        if let Some(key) = key
            && answer.variant.is_some()
            && answer.value.is_some()
        {
            self.inner.keep(&flags, key, answer.clone());
        }
        Ok(answer)
    }

    fn typed<T>(
        &self,
        kind: Kind,
        flag: &str,
        context: &EvaluationContext,
        convert: impl FnOnce(&Value) -> Option<T>,
    ) -> EvaluationResult<ResolutionDetails<T>> {
        let answer = self.resolve(kind, flag, context)?;
        let Some(value) = &answer.value else {
            // The SDK has no way to answer "use your default" but an error.
            let code = if answer.reason == Reason::Disabled { "DISABLED" } else { "DEFAULT" };
            return Err(error(
                EvaluationErrorCode::General(code.into()),
                "the application uses its own default value",
            ));
        };
        let value = convert(value).ok_or_else(|| {
            error(EvaluationErrorCode::TypeMismatch, &format!("flag '{flag}' has another type"))
        })?;
        let metadata = FlagMetadata {
            values: answer
                .metadata
                .iter()
                .filter_map(|(name, value)| Some((name.clone(), metadata_value(value)?)))
                .collect(),
        };
        let mut details = ResolutionDetails::new(value);
        details.variant = answer.variant;
        details.reason = Some(if answer.cached {
            EvaluationReason::Cached
        } else {
            match answer.reason {
                Reason::Static => EvaluationReason::Static,
                Reason::Default => EvaluationReason::Default,
                Reason::TargetingMatch => EvaluationReason::TargetingMatch,
                Reason::Split => EvaluationReason::Split,
                Reason::Disabled => EvaluationReason::Disabled,
            }
        });
        details.flag_metadata = Some(metadata);
        Ok(details)
    }
}

fn error(code: EvaluationErrorCode, message: &str) -> EvaluationError {
    EvaluationError { code, message: Some(message.to_owned()) }
}

fn metadata_value(value: &Value) -> Option<FlagMetadataValue> {
    match value {
        Value::Bool(b) => Some((*b).into()),
        Value::String(s) => Some(s.clone().into()),
        Value::Number(n) => n
            .as_i64()
            .map(FlagMetadataValue::Int)
            .or_else(|| n.as_f64().map(FlagMetadataValue::Float)),
        _ => None,
    }
}

/// An object of a flag. The values of the SDK have no `null`: such a member is left out, and a
/// list with one cannot be given.
fn struct_value(value: &Value) -> Option<StructValue> {
    let fields: Option<HashMap<String, OfValue>> = value
        .as_object()?
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| Some((k.clone(), of_value(v)?)))
        .collect();
    Some(StructValue { fields: fields? })
}

fn of_value(value: &Value) -> Option<OfValue> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(b) => OfValue::Bool(*b),
        Value::Number(n) if n.is_f64() => OfValue::Float(n.as_f64()?),
        Value::Number(n) => OfValue::Int(n.as_i64()?),
        Value::String(s) => OfValue::String(s.clone()),
        Value::Array(items) => OfValue::Array(items.iter().map(of_value).collect::<Option<_>>()?),
        Value::Object(_) => OfValue::Struct(struct_value(value)?),
    })
}

#[async_trait]
impl FeatureProvider for BiatecFeatureProvider {
    /// The SDK has no way to fail here: see [`BiatecFeatureProvider::start`].
    async fn initialize(&mut self, _context: &EvaluationContext) {
        if let Err(error) = self.start().await {
            log::error!("Biatec Feature: the provider did not start: {error}");
        }
    }

    fn status(&self) -> ProviderStatus {
        match self.state() {
            ProviderState::NotReady => ProviderStatus::NotReady,
            ProviderState::Ready => ProviderStatus::Ready,
            ProviderState::Stale => ProviderStatus::STALE,
            ProviderState::Error | ProviderState::Fatal => ProviderStatus::Error,
        }
    }

    fn metadata(&self) -> &ProviderMetadata {
        &self.metadata
    }

    fn hooks(&self) -> &[HookWrapper] {
        &self.hooks
    }

    async fn resolve_bool_value(
        &self,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<ResolutionDetails<bool>> {
        self.typed(Kind::Boolean, flag, context, Value::as_bool)
    }

    async fn resolve_int_value(
        &self,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<ResolutionDetails<i64>> {
        self.typed(Kind::Integer, flag, context, whole)
    }

    async fn resolve_float_value(
        &self,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<ResolutionDetails<f64>> {
        self.typed(Kind::Float, flag, context, Value::as_f64)
    }

    async fn resolve_string_value(
        &self,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<ResolutionDetails<String>> {
        self.typed(Kind::String, flag, context, |v| v.as_str().map(str::to_owned))
    }

    async fn resolve_struct_value(
        &self,
        flag: &str,
        context: &EvaluationContext,
    ) -> EvaluationResult<ResolutionDetails<StructValue>> {
        self.typed(Kind::Object, flag, context, struct_value)
    }
}

/// Values that the edge adds win over those of the application, and exposures of experiments
/// that the edge does not see are reported.
struct ProviderHook(Weak<Inner>);

#[async_trait]
impl Hook for ProviderHook {
    async fn before<'a>(
        &self,
        context: &HookContext<'a>,
        _: Option<&'a HookHints>,
    ) -> Result<Option<EvaluationContext>, EvaluationError> {
        let Some(inner) = self.0.upgrade() else { return Ok(None) };
        let edge = inner.lock().context.clone();
        // On top of what the hooks before have made of it.
        Ok((!edge.is_empty()).then(|| overlay(context.evaluation_context, &edge)))
    }

    async fn after<'a>(
        &self,
        context: &HookContext<'a>,
        details: &EvaluationDetails<OfValue>,
        _: Option<&'a HookHints>,
    ) -> Result<(), EvaluationError> {
        let Some(inner) = self.0.upgrade() else { return Ok(()) };
        let metadata = &details.flag_metadata.values;
        let text = |name: &str| match metadata.get(name) {
            Some(FlagMetadataValue::String(text)) if !text.is_empty() => Some(text.clone()),
            _ => None,
        };
        let experiment = text("experiment");
        if experiment.is_none()
            && metadata.get(EXPOSURE_MARKER) != Some(&FlagMetadataValue::Bool(true))
        {
            return Ok(());
        }
        let (Some(variant), Some(targeting_key)) =
            (&details.variant, &context.evaluation_context.targeting_key)
        else {
            return Ok(());
        };
        let collector = {
            let mut state = inner.lock();
            if state.collector.is_none() {
                inner.no_events(&mut state);
            }
            state.collector.clone()
        };
        if let Some(collector) = collector {
            let (json, faithful) = to_json(context.evaluation_context);
            // A context that cannot be written means no exposure.
            if faithful || experiment.is_some() {
                collector.expose(Exposure {
                    flag: context.flag_key.to_owned(),
                    variant: variant.clone(),
                    targeting_key: targeting_key.clone(),
                    context: json,
                    experiment,
                    measurement: text(MEASUREMENT_MARKER),
                });
            }
        }
        Ok(())
    }

    async fn error<'a>(&self, _: &HookContext<'a>, _: &EvaluationError, _: Option<&'a HookHints>) {}

    async fn finally<'a>(
        &self,
        _: &HookContext<'a>,
        _: &EvaluationDetails<OfValue>,
        _: Option<&'a HookHints>,
    ) {
    }
}

struct Listener {
    inner: Weak<Inner>,
    run: u64,
}

impl SourceListener for Listener {
    fn snapshot(&self, snapshot: Snapshot) {
        if let Some(inner) = self.inner.upgrade() {
            inner.received(self.run, snapshot);
        }
    }

    fn failure(&self, failure: Failure) {
        if let Some(inner) = self.inner.upgrade() {
            inner.failed(self.run, &failure);
        }
    }
}

/// Writes the copy, if the snapshot differs from the one written, or `always`.
fn save(state: &mut State, snapshot: Snapshot, always: bool) {
    let Some(writer) = &state.writer else { return };
    if !always && state.last_saved.as_ref() == Some(&snapshot) {
        return;
    }
    state.last_saved = Some(snapshot.clone());
    writer.write(snapshot);
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A store and its writer for a run. The writes of the run before come first.
    fn open_store(self: &Arc<Self>, state: &mut State, handle: &Handle) {
        let options = &self.options;
        let store = self.parts.store.clone().or_else(|| {
            let copy = options.copy.as_ref()?;
            let source = copy_source(
                &options.address,
                options.project.as_deref(),
                &options.key,
                options.domain.as_deref(),
            );
            let store: Arc<dyn CopyStore> = match &copy.location {
                CopyLocation::Directory(directory) => {
                    Arc::new(DirectoryCopy::new(directory, &source, self.clock.clone()))
                }
                #[cfg(feature = "redis")]
                CopyLocation::Redis(redis) => Arc::new(crate::RedisCopy::new(
                    redis,
                    &source,
                    &options.key,
                    copy.max_age,
                    self.clock.clone(),
                )),
            };
            Some(store)
        });
        let before = state.writer.take();
        let weak = Arc::downgrade(self);
        state.writer = store.map(|store| {
            CopyWriter::new(store, handle.clone(), before, move |error| {
                log::warn!("Biatec Feature: the copy of the flags was not saved: {error}");
                if let Some(inner) = weak.upgrade() {
                    // Tried again with the next snapshot.
                    inner.lock().last_saved = None;
                }
            })
        });
    }

    fn collector(&self) -> Option<Arc<dyn Collector>> {
        if let Some(factory) = &self.parts.collector {
            return Some(factory());
        }
        let options = &self.options;
        let url = options.url.as_deref()?;
        Some(HttpCollector::new(url, &options.key, options.flush_interval))
    }

    /// Experiment data that goes nowhere is a mistake that nothing else would show. Said once.
    fn no_events(&self, state: &mut State) {
        // With an address there is a collector, only not now: before the start, or after it.
        if state.warned_events || self.options.url.is_some() || self.parts.collector.is_some() {
            return;
        }
        state.warned_events = true;
        log::warn!(
            "Biatec Feature: exposures and tracked events are not sent, because the option url is not set"
        );
    }

    fn refresh(&self) -> Duration {
        let copy = self.options.copy.as_ref();
        let max_age = copy.and_then(|copy| copy.max_age);
        copy.and_then(|copy| copy.refresh)
            .unwrap_or_else(|| max_age.map_or(DEFAULT_REFRESH, |age| DEFAULT_REFRESH.min(age / 4)))
            .max(MIN_REFRESH)
    }

    /// The kept answer, unless other flags were loaded meanwhile.
    fn kept(&self, flags: &Arc<Flags>, key: &Key) -> Option<Answer> {
        let mut state = self.lock();
        if !state.flags.as_ref().is_some_and(|current| Arc::ptr_eq(current, flags)) {
            return None;
        }
        state.cache.as_mut()?.get(key)
    }

    fn keep(&self, flags: &Arc<Flags>, key: Key, answer: Answer) {
        let mut state = self.lock();
        if state.flags.as_ref().is_some_and(|current| Arc::ptr_eq(current, flags))
            && let Some(cache) = &mut state.cache
        {
            cache.set(key, answer);
        }
    }

    /// Ends the start of the run, if nothing has ended it yet. The event comes before the answer.
    fn finish(&self, first: watch::Sender<Outcome>, result: Result<(), InitError>) {
        match &result {
            Ok(()) => self.events.emit(&ProviderEvent::new(EventKind::Ready, None)),
            Err(e) => self.events.emit(&ProviderEvent::error(e.code, &e.message)),
        }
        first.send_replace(Some(result));
    }

    /// A start that the edge refused ends when the copy is deleted, so that an application that
    /// gives up leaves none behind. It waits no longer than a shutdown does.
    async fn finish_refused(
        &self,
        id: u64,
        writer: Arc<CopyWriter>,
        first: watch::Sender<Outcome>,
        error: InitError,
    ) {
        if tokio::time::timeout(self.options.close_timeout, writer.idle()).await.is_err() {
            log::warn!("Biatec Feature: the copy of the flags is not deleted yet");
        }
        // Flags may have arrived meanwhile, or another run may have taken over.
        let (other, phase) = {
            let state = self.lock();
            (state.run.as_ref().is_some_and(|run| run.id != id), state.phase)
        };
        if other {
            first.send_replace(Some(Err(error)));
        } else if phase == Phase::Ready {
            first.send_replace(Some(Ok(())));
        } else {
            self.finish(first, Err(error));
        }
    }

    fn received(&self, id: u64, snapshot: Snapshot) {
        let (current, previous) = {
            let state = self.lock();
            let current = state.run.as_ref().is_some_and(|run| run.id == id);
            (current && state.phase != Phase::Fatal, state.flags.clone())
        };
        if !current {
            return;
        }
        // Without the lock: loading may take long, and evaluations go on meanwhile.
        let cache = self.options.cache.is_some();
        let (flags, changed) = match Flags::load(previous.as_deref(), &snapshot.flags, cache) {
            Ok(loaded) => loaded,
            Err(e) => {
                // The flags before stay in use.
                log::error!("Biatec Feature: the flags that the edge sent cannot be read: {e}");
                return;
            }
        };
        let mut state = self.lock();
        if state.run.as_ref().is_none_or(|run| run.id != id) || state.phase == Phase::Fatal {
            return;
        }
        state.flags = Some(Arc::new(flags));
        if let Some(cache) = &mut state.cache {
            cache.clear();
        }
        state.context = Arc::new(snapshot.context.clone().unwrap_or_default());
        state.current = Some(snapshot.clone());
        let before = state.phase;
        // After a start from the copy or an outage, the copy says again that the edge confirmed it.
        save(&mut state, snapshot, before != Phase::Ready);
        state.phase = Phase::Ready;
        let first = state.run.as_mut().and_then(|run| run.first.take());
        drop(state);
        if let Some(first) = first {
            self.finish(first, Ok(()));
        } else if before != Phase::Ready {
            let message = "the edge can be reached again".to_owned();
            self.events.emit(&ProviderEvent::new(EventKind::Ready, message));
        }
        if before != Phase::Starting && !changed.is_empty() {
            let mut event = ProviderEvent::new(EventKind::ConfigurationChanged, None);
            event.flags_changed = changed;
            self.events.emit(&event);
        }
    }

    fn failed(self: &Arc<Self>, id: u64, failure: &Failure) {
        let how = if failure.refused { "the edge refuses" } else { "the edge cannot be reached" };
        log::warn!("Biatec Feature: {how}: {}", failure.message);
        let mut state = self.lock();
        if state.run.as_ref().is_none_or(|run| run.id != id) || state.phase == Phase::Fatal {
            return;
        }
        let before = state.phase;
        if failure.refused {
            // The key or the project is not valid, so the flags are not trusted. A key that is
            // refused may be accepted later; settings that cannot be used never change.
            state.phase = if failure.fatal { Phase::Fatal } else { Phase::Error };
            state.flags = None;
            state.context = Arc::default();
            state.current = None;
            state.last_saved = None;
            if let Some(cache) = &mut state.cache {
                cache.clear();
            }
            if let Some(writer) = &state.writer {
                writer.clear();
            }
            let mut watch = None;
            let mut first = None;
            if let Some(run) = &mut state.run {
                first = run.first.take();
                if failure.fatal {
                    watch = run.watch.take();
                }
            }
            let phase = state.phase;
            let writer = state.writer.clone();
            let handle = state.run.as_ref().map(|run| run.handle.clone());
            drop(state);
            drop(watch);
            let code = if failure.fatal { ErrorCode::ProviderFatal } else { ErrorCode::General };
            if let Some(first) = first {
                let message = format!("the edge refuses this key: {}", failure.message);
                let error = InitError { code, message };
                match (writer, handle) {
                    (Some(writer), Some(handle)) => {
                        let inner = self.clone();
                        handle.spawn(async move {
                            inner.finish_refused(id, writer, first, error).await;
                        });
                    }
                    _ => self.finish(first, Err(error)),
                }
            } else if before != phase {
                self.events.emit(&ProviderEvent::error(code, &failure.message));
            }
        } else if before == Phase::Starting {
            let weak = Arc::downgrade(self);
            if let Some(run) = &mut state.run
                && !run.early_read
            {
                run.early_read = true;
                let task = run.handle.spawn(async move {
                    if let Some(inner) = weak.upgrade() {
                        inner.use_copy(id).await;
                    }
                });
                run.tasks.push(task.abort_handle());
            }
        } else if before == Phase::Ready {
            state.phase = Phase::Stale;
            drop(state);
            let message = failure.message.clone();
            self.events.emit(&ProviderEvent::new(EventKind::Stale, message));
        }
    }

    /// The start has waited long enough. A read of the copy that was begun early, and gave
    /// nothing, is tried once more: the store may have been away for a moment.
    async fn give_up(self: Arc<Self>, id: u64) {
        let early = self.lock().run.as_ref().is_some_and(|run| run.id == id && run.early_read);
        // After the early read, which holds the lock of reading.
        self.use_copy(id).await;
        if early {
            log::debug!("Biatec Feature: the copy was read once more");
        }
        let first = {
            let mut state = self.lock();
            if state.run.as_ref().is_none_or(|run| run.id != id) || state.phase != Phase::Starting {
                return;
            }
            state.phase = Phase::Error;
            state.run.as_mut().and_then(|run| run.first.take())
        };
        if let Some(first) = first {
            let mut message = format!(
                "the edge cannot be reached within {} ms",
                self.options.connect_timeout.as_millis()
            );
            if self.options.copy.is_some() || self.parts.store.is_some() {
                message.push_str(", and there is no usable copy of the flags");
            }
            self.finish(first, Err(InitError { code: ErrorCode::General, message }));
        }
    }

    /// Starts from the saved flags. The edge may still answer, and then replaces them.
    async fn use_copy(&self, id: u64) {
        let (writer, reading) = {
            let state = self.lock();
            match (&state.run, &state.writer) {
                (Some(run), Some(writer)) if run.id == id => (writer.clone(), run.reading.clone()),
                _ => return,
            }
        };
        let _one = reading.lock().await;
        let starting = || {
            let state = self.lock();
            state.run.as_ref().is_some_and(|run| run.id == id) && state.phase == Phase::Starting
        };
        if !starting() {
            return;
        }
        // After the writes of a run that closed: it may have had to delete the copy.
        writer.idle().await;
        let saved = writer.store.read().await;
        if !starting() {
            return;
        }
        let Some(saved) = saved else {
            log::warn!("Biatec Feature: there is no copy of the flags to start from");
            return;
        };
        if self.expired(&saved) {
            return;
        }
        let cache = self.options.cache.is_some();
        let Ok((flags, _)) = Flags::load(None, &saved.snapshot.flags, cache) else {
            log::warn!("Biatec Feature: the copy of the flags cannot be read");
            return;
        };
        let first = {
            let mut state = self.lock();
            if state.run.as_ref().is_none_or(|run| run.id != id) || state.phase != Phase::Starting {
                return;
            }
            state.flags = Some(Arc::new(flags));
            if let Some(cache) = &mut state.cache {
                cache.clear();
            }
            state.context = Arc::new(saved.snapshot.context.clone().unwrap_or_default());
            state.last_saved = Some(saved.snapshot);
            state.phase = Phase::Stale;
            state.run.as_mut().and_then(|run| run.first.take())
        };
        log::warn!("Biatec Feature: starting with the copy of the flags");
        if let Some(first) = first {
            self.events.emit(&ProviderEvent::new(EventKind::Ready, None));
            // Not if the edge has answered by now.
            if self.lock().phase == Phase::Stale {
                let message = "the flags are from a copy".to_owned();
                self.events.emit(&ProviderEvent::new(EventKind::Stale, message));
            }
            first.send_replace(Some(Ok(())));
        }
    }

    fn expired(&self, saved: &Saved) -> bool {
        let Some(max_age) = self.options.copy.as_ref().and_then(|copy| copy.max_age) else {
            return false;
        };
        let age = self.clock.now_ms().saturating_sub(saved.saved_at);
        // A time in the future is a clock that went wrong, or a file that somebody made.
        if age <= i64::try_from(max_age.as_millis()).unwrap_or(i64::MAX)
            && age >= -FUTURE_TOLERANCE_MS
        {
            return false;
        }
        log::warn!("Biatec Feature: the copy of the flags is too old to use");
        true
    }
}
