package io.github.scholtz.biatec.feature;

import com.fasterxml.jackson.core.JsonProcessingException;
import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.node.ObjectNode;
import dev.openfeature.sdk.ErrorCode;
import dev.openfeature.sdk.EvaluationContext;
import dev.openfeature.sdk.EventProvider;
import dev.openfeature.sdk.FlagEvaluationDetails;
import dev.openfeature.sdk.Hook;
import dev.openfeature.sdk.HookContext;
import dev.openfeature.sdk.ImmutableMetadata;
import dev.openfeature.sdk.Metadata;
import dev.openfeature.sdk.ProviderEvaluation;
import dev.openfeature.sdk.ProviderEvent;
import dev.openfeature.sdk.ProviderEventDetails;
import dev.openfeature.sdk.Reason;
import dev.openfeature.sdk.TrackingEventDetails;
import dev.openfeature.sdk.Value;
import dev.openfeature.sdk.exceptions.FatalError;
import dev.openfeature.sdk.exceptions.GeneralError;
import dev.openfeature.sdk.exceptions.OpenFeatureError;
import java.time.Clock;
import java.time.Duration;
import java.util.Iterator;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.Set;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.Executor;
import java.util.concurrent.Future;
import java.util.concurrent.RejectedExecutionException;
import java.util.concurrent.ScheduledExecutorService;
import java.util.concurrent.ScheduledFuture;
import java.util.concurrent.ScheduledThreadPoolExecutor;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;
import java.util.function.Supplier;
import org.slf4j.Logger;
import org.slf4j.LoggerFactory;

/**
 * Evaluates the flags of Biatec Feature in the process, with the flags that the edge sends. When the
 * edge cannot be reached at the start, it uses the copy of the last flags, if the application asked for
 * one.
 *
 * <p>The provider emits {@code PROVIDER_READY} and {@code PROVIDER_ERROR} of its initialization itself
 * (specification 2.8.2 and 2.8.3), and the SDK emits them as well, so handlers of these two run twice.
 */
public final class BiatecFeatureProvider extends EventProvider {
    private static final Logger LOG = LoggerFactory.getLogger(BiatecFeatureProvider.class);
    private static final Metadata METADATA = () -> "Biatec Feature";
    private static final long MAX_REFRESH = 5 * 60_000;
    // Whatever the settings say, the copy is not written more often than this.
    private static final long MIN_REFRESH = 1000;
    private static final long FUTURE_TOLERANCE = 60_000;
    // After the start: the SDK takes the state for ready when initialize returns.
    private static final long STALE_AFTER = 100;

    private enum Phase {
        /** Nothing from the edge or from a copy yet. */
        STARTING,
        READY,
        /** The flags are from a copy, or the edge cannot be reached for now. */
        STALE,
        /** The edge refused, or there was nothing to start from. */
        ERROR,
        /** The settings can never work. */
        FATAL
    }

    /** Everything from a start to a shutdown. A shutdown drops it, and the next start makes another. */
    private final class Run {
        /** Changes the state, one thing after another. */
        final ScheduledThreadPoolExecutor loop = new ScheduledThreadPoolExecutor(1, Threads.daemon("biatec-provider"));
        final CompletableFuture<Void> first = new CompletableFuture<>();
        final String domain;
        final Engine engine = engines.get();
        volatile Phase phase = Phase.STARTING;
        volatile FlagSet flags;
        volatile boolean closed;
        CopyStore store;
        CopyWriter writer;
        EventCollector collector;
        FlagSource.Subscription subscription;
        Future<?> copyRead;
        ScheduledFuture<?> connectTimer;
        volatile String lastSaved = "";
        Snapshot current;

        Run(String domain) {
            this.domain = domain;
            loop.setRemoveOnCancelPolicy(true);
        }

        /** Runs on the loop, unless the run is over. */
        void post(Runnable task) {
            try {
                loop.execute(() -> {
                    if (!closed) {
                        task.run();
                    }
                });
            } catch (RejectedExecutionException e) {
                // Closed meanwhile.
            }
        }
    }

    private final BiatecFeatureOptions options;
    private final FlagSource source;
    private final CopyStore testStore;
    private final Clock clock;
    private final Supplier<EventCollector> collectors;
    private final Supplier<Engine> engines;
    /** What reads, writes and deletes the copy: one thread, so that runs do not overtake each other. */
    private final Executor io = Threads.serial("biatec-copy");
    /** Delivers the events in their order. */
    private final Executor emitter = Threads.serial("biatec-provider-events");
    private final List<Hook> hooks;
    private volatile Run run;
    private volatile boolean warnedEvents;

    /** A provider with these settings. */
    public BiatecFeatureProvider(BiatecFeatureOptions options) {
        this(options, new Parts());
    }

    /** A provider with other parts than the usual ones, as in a test. */
    public BiatecFeatureProvider(BiatecFeatureOptions options, Parts parts) {
        this.options = Objects.requireNonNull(options);
        this.source = parts.source != null ? parts.source : new GrpcSource(options);
        this.testStore = parts.store;
        this.clock = parts.clock != null ? parts.clock : Clock.systemUTC();
        this.engines = parts.engines != null ? parts.engines : Engine::new;
        if (parts.collector != null) {
            this.collectors = parts.collector;
        } else if (options.url() != null) {
            this.collectors = () -> new HttpEventCollector(
                    options.url(), options.key(), options.flushInterval(), Duration.ofSeconds(10));
        } else {
            this.collectors = null;
        }
        this.hooks = List.of(new EdgeHook());
    }

    /** What a test replaces. */
    public static final class Parts {
        private FlagSource source;
        private CopyStore store;
        private Clock clock;
        private Supplier<EventCollector> collector;
        Supplier<Engine> engines;

        /** Where the flags come from. */
        public Parts source(FlagSource source) {
            this.source = source;
            return this;
        }

        /** Where the copy of the flags is kept. */
        public Parts store(CopyStore store) {
            this.store = store;
            return this;
        }

        /** The time that the copy is dated with and that rules read. */
        public Parts clock(Clock clock) {
            this.clock = clock;
            return this;
        }

        /** Makes the collector of events at each start. */
        public Parts collector(Supplier<EventCollector> collector) {
            this.collector = collector;
            return this;
        }
    }

    @Override
    public Metadata getMetadata() {
        return METADATA;
    }

    @Override
    @SuppressWarnings("rawtypes")
    public List<Hook> getProviderHooks() {
        return hooks;
    }

    @Override
    public boolean isDomainScoped() {
        return options.domainScoped();
    }

    /** The values that the edge adds win over those of the application, and exposures are reported. */
    private final class EdgeHook implements Hook<Object> {
        @Override
        public Optional<EvaluationContext> before(HookContext<Object> context, Map<String, Object> hints) {
            Run current = run;
            FlagSet flags = current == null ? null : current.flags;
            return flags == null || flags.context == null
                    ? Optional.empty()
                    : Optional.of(Values.context(flags.context));
        }

        @Override
        public void after(
                HookContext<Object> context, FlagEvaluationDetails<Object> details, Map<String, Object> hints) {
            Run current = run;
            EventCollector collector = current == null ? null : current.collector;
            if (collector != null) {
                try {
                    collector.exposure(context, details);
                } catch (RuntimeException | StackOverflowError e) {
                    // The evaluation has its answer, whatever happens to the event.
                    LOG.warn("Biatec Feature: an exposure was not recorded: {}", e.toString());
                }
            } else if (details.getFlagMetadata() != null
                    && Boolean.TRUE.equals(details.getFlagMetadata().getBoolean("biatecExposure"))) {
                noEvents();
            }
        }
    }

    /** Experiment data that goes nowhere is a mistake that nothing else would show. Said once. */
    private void noEvents() {
        // With an address there is a collector, only not now: before the start, or after the shutdown.
        if (!warnedEvents && collectors == null) {
            warnedEvents = true;
            LOG.warn("Biatec Feature: exposures and tracked events are not sent, because the url is not set");
        }
    }

    @Override
    public void track(String eventName, EvaluationContext context, TrackingEventDetails details) {
        Run current = run;
        EventCollector collector = current == null ? null : current.collector;
        if (collector == null) {
            noEvents();
            return;
        }
        double value = 1;
        Map<String, Object> fields = Map.of();
        try {
            if (details != null) {
                value = details.getValue().map(Number::doubleValue).orElse(1.0);
                // Written now, so that a later change by the application is not sent.
                Map<String, Object> all = Values.plain(details.asUnmodifiableMap());
                all.remove("value");
                fields = all;
            }
        } catch (RuntimeException e) {
            // Fields that cannot be read: the event is sent without them, and the collector counts it.
            fields = Map.of("", new Object());
        }
        collector.track(eventName, context, value, fields);
    }

    // ---- lifecycle

    @Override
    public void initialize(EvaluationContext evaluationContext) throws Exception {
        initialize(evaluationContext, null);
    }

    @Override
    public void initialize(EvaluationContext evaluationContext, String domain) throws Exception {
        // A start that failed and has not recovered since: this start asks anew, and does not repeat the old error.
        Run failed = run;
        if (failed != null && failed.first.isCompletedExceptionally()
                && failed.phase != Phase.READY && failed.phase != Phase.STALE) {
            shutdown();
        }
        Run started;
        synchronized (this) {
            started = run;
            if (started == null) {
                started = start(options.domainScoped() ? domain : null);
            }
        }
        try {
            if (started.phase != Phase.READY && started.phase != Phase.STALE) {
                started.first.get();
            }
        } catch (ExecutionException e) {
            OpenFeatureError error = e.getCause() instanceof OpenFeatureError
                    ? (OpenFeatureError) e.getCause()
                    : new GeneralError(e.getCause().getMessage());
            // Specification 2.8.3: said by the provider, before the start fails.
            emitFor(started, ProviderEvent.PROVIDER_ERROR, ProviderEventDetails.builder()
                    .message(error.getMessage())
                    .errorCode(error.getErrorCode())
                    .build());
            throw error;
        }
        // Specification 2.8.2: said by the provider, before the start returns. Not for a run that is closed.
        if (run != started) {
            return;
        }
        emitFor(started, ProviderEvent.PROVIDER_READY, ProviderEventDetails.builder().build());
        Run current = started;
        try {
            current.loop.schedule(
                    () -> {
                        // A start from a copy is reported as stale right after.
                        if (!current.closed && current.phase == Phase.STALE) {
                            emitFor(current, ProviderEvent.PROVIDER_STALE, ProviderEventDetails.builder()
                                    .message("the flags are from a copy, or the edge cannot be reached")
                                    .build());
                        }
                    },
                    STALE_AFTER,
                    TimeUnit.MILLISECONDS);
        } catch (RejectedExecutionException e) {
            // Closed meanwhile.
        }
    }

    private Run start(String domain) {
        // Before the clock of the connection starts.
        WasmEngine.prepare();
        Run started = new Run(domain);
        run = started;
        CopyOptions copy = options.copy();
        started.store = testStore != null ? testStore : copy == null ? null : createStore(copy, domain);
        if (started.store != null) {
            started.writer = new CopyWriter(started.store, io, error -> {
                started.lastSaved = "";
                LOG.warn("Biatec Feature: the copy of the flags was not saved: {}", error.getMessage());
            });
        }
        try {
            started.collector = collectors == null ? null : collectors.get();
        } catch (RuntimeException e) {
            LOG.warn("Biatec Feature: exposures and tracked events are not sent: {}", e.getMessage());
        }
        long connectTimeout = options.connectTimeout().toMillis();
        started.connectTimer = started.loop.schedule(() -> giveUp(started), connectTimeout, TimeUnit.MILLISECONDS);
        if (started.writer != null) {
            long interval = refreshInterval(copy);
            started.loop.scheduleWithFixedDelay(
                    () -> {
                        if (started.phase == Phase.READY && started.current != null) {
                            save(started, started.current, true);
                        }
                    },
                    interval,
                    interval,
                    TimeUnit.MILLISECONDS);
        }
        try {
            started.subscription = source.watch(new FlagSource.Listener() {
                @Override
                public void snapshot(Snapshot snapshot) {
                    started.post(() -> received(started, snapshot));
                }

                @Override
                public void failure(FlagSource.Failure failure) {
                    started.post(() -> failed(started, failure));
                }
            });
        } catch (RuntimeException e) {
            // A source that cannot even start leaves nothing running.
            shutdown();
            throw e;
        }
        return started;
    }

    /** Often enough for the age of a copy to mean something. */
    static long refreshInterval(CopyOptions copy) {
        Duration refresh = copy == null ? null : copy.refresh();
        Duration maxAge = copy == null ? null : copy.maxAge();
        long interval = refresh != null
                ? refresh.toMillis()
                : maxAge == null ? MAX_REFRESH : Math.min(MAX_REFRESH, maxAge.toMillis() / 4);
        return Math.max(MIN_REFRESH, interval);
    }

    private CopyStore createStore(CopyOptions copy, String domain) {
        String id = CopyFormat.id(options.address(), options.project(), options.key(), domain);
        return copy.redis() != null
                ? new RedisCopy(copy.redis(), id, Texts.trim(options.key()), copy.maxAge(), clock)
                : new DirectoryCopy(copy.directory(), id, clock);
    }

    /**
     * Stops the stream, delivers what is left of the events and waits for the writes of the copy, together
     * at most the close timeout, and leaves the provider as new. It can be initialized again. The executor
     * of the events of the SDK is kept for that.
     */
    @Override
    public void shutdown() {
        Run closing;
        synchronized (this) {
            closing = run;
            run = null;
        }
        if (closing == null) {
            return;
        }
        // Everything of this run is cut off before the first wait.
        closing.closed = true;
        if (closing.subscription != null) {
            closing.subscription.close();
        }
        closing.loop.shutdownNow();
        // Somebody who still waits for the start is told.
        closing.first.completeExceptionally(new GeneralError("the provider was shut down"));

        CompletableFuture<Void> saved = new CompletableFuture<>();
        CopyStore store = closing.store;
        // After the writes that are waiting. The store of a test is the same for every run and stays open.
        io.execute(() -> {
            try {
                if (store != null && store != testStore) {
                    store.close();
                }
            } finally {
                saved.complete(null);
            }
        });
        CompletableFuture<Void> delivered = new CompletableFuture<>();
        EventCollector collector = closing.collector;
        Threads.daemon("biatec-close").newThread(() -> {
            try {
                if (collector != null) {
                    collector.close();
                }
            } finally {
                delivered.complete(null);
            }
        }).start();
        // A server or a store that does not answer must not keep the application from stopping.
        try {
            CompletableFuture.allOf(saved, delivered).get(options.closeTimeout().toMillis(), TimeUnit.MILLISECONDS);
        } catch (InterruptedException e) {
            Thread.currentThread().interrupt();
        } catch (ExecutionException | TimeoutException e) {
            LOG.warn("Biatec Feature: not everything was delivered and saved before the shutdown ended");
        }
    }

    // ---- events

    /** Emits in the order of the calls. The SDK alone may run two events at once. */
    private void emit(Supplier<Boolean> still, ProviderEvent event, ProviderEventDetails details) {
        emitter.execute(() -> {
            if (still.get()) {
                // Waits until the handlers have the event, which the SDK lets happen after a start.
                emit(event, details).await();
            }
        });
    }

    /** For a run that no later one has replaced. */
    private void emitFor(Run from, ProviderEvent event, ProviderEventDetails details) {
        emit(() -> run == from || run == null, event, details);
    }

    // ---- the state, on the loop of the run

    private void received(Run run, Snapshot snapshot) {
        if (run.phase == Phase.FATAL) {
            return;
        }
        FlagSet flags;
        try {
            flags = load(run, snapshot);
        } catch (IllegalArgumentException e) {
            // The flags before stay in use.
            LOG.error("Biatec Feature: the flags that the edge sent cannot be read: {}", e.getMessage());
            return;
        }
        run.flags = flags;
        run.current = snapshot;
        Phase before = run.phase;
        // After a start from the copy or an outage, the copy says again that the edge confirmed it.
        save(run, snapshot, before != Phase.READY);
        run.phase = Phase.READY;
        if (before == Phase.STARTING) {
            run.connectTimer.cancel(false);
            run.first.complete(null);
            return;
        }
        if (before != Phase.READY) {
            emitFor(run, ProviderEvent.PROVIDER_READY, ProviderEventDetails.builder()
                    .message("the edge can be reached again")
                    .build());
        }
        if (!flags.changed.isEmpty()) {
            emitFor(run, ProviderEvent.PROVIDER_CONFIGURATION_CHANGED, ProviderEventDetails.builder()
                    .flagsChanged(flags.changed)
                    .build());
        }
    }

    /** Reads the flags of a snapshot; throws IllegalArgumentException when they cannot be used. */
    private FlagSet load(Run run, Snapshot snapshot) {
        JsonNode definition;
        try {
            definition = Json.read(snapshot.flags());
        } catch (JsonProcessingException e) {
            throw new IllegalArgumentException("not JSON", e);
        }
        // Something that is not a set of flags must not empty the ones in use.
        if (!definition.path("flags").isObject()) {
            throw new IllegalArgumentException("the definition has no flags");
        }
        JsonNode context = null;
        if (snapshot.context() != null && !snapshot.context().isEmpty()) {
            try {
                context = Json.read(Json.write(snapshot.context()));
            } catch (JsonProcessingException | RuntimeException e) {
                throw new IllegalArgumentException("the context values cannot be read", e);
            }
        }
        List<String> changed = run.engine.load(snapshot.flags());
        Integer max = options.cacheSize();
        // Only a cache needs to know which flags read the time.
        Set<String> timed = Set.of();
        EvaluationCache cache = null;
        if (max != null && max > 0) {
            try {
                timed = TimeDependence.flags(definition, run.engine.invalid());
                cache = new EvaluationCache(max);
            } catch (StackOverflowError e) {
                LOG.warn("Biatec Feature: the flags are nested too deeply for the cache, which is off for them");
            }
        }
        return new FlagSet(snapshot.flags(), context, changed, timed, cache);
    }

    private void failed(Run run, FlagSource.Failure failure) {
        LOG.warn(
                "Biatec Feature: {}: {}",
                failure.isRefused() ? "the edge refuses" : "the edge cannot be reached",
                failure.message());
        if (failure.isRefused()) {
            // Not a matter of the network: the key or the project is not valid, so the flags are not
            // trusted. A refused key may be accepted later, so the source keeps asking.
            Phase before = run.phase;
            if (before == Phase.FATAL) {
                return;
            }
            run.phase = failure.isFatal() ? Phase.FATAL : Phase.ERROR;
            run.flags = null;
            run.current = null;
            run.engine.forget();
            run.lastSaved = "";
            CompletableFuture<Void> cleared =
                    run.writer != null ? run.writer.clear() : CompletableFuture.completedFuture(null);
            if (before == Phase.STARTING) {
                run.connectTimer.cancel(false);
                String message = "the edge refuses this key: " + failure.message();
                OpenFeatureError error = failure.isFatal() ? new FatalError(message) : new GeneralError(message);
                // The start fails when the copy is deleted, so that an application that ends then leaves
                // none behind. A store that does not answer is waited for as long as a shutdown waits.
                cleared.orTimeout(options.closeTimeout().toMillis(), TimeUnit.MILLISECONDS)
                        .whenComplete((ignored, late) -> run.first.completeExceptionally(error));
            } else if (before != run.phase) {
                emitFor(run, ProviderEvent.PROVIDER_ERROR, ProviderEventDetails.builder()
                        .message(failure.message())
                        .errorCode(failure.isFatal() ? ErrorCode.PROVIDER_FATAL : ErrorCode.GENERAL)
                        .build());
            }
        } else if (run.phase == Phase.STARTING) {
            readCopy(run);
        } else if (run.phase == Phase.READY) {
            run.phase = Phase.STALE;
            emitFor(run, ProviderEvent.PROVIDER_STALE, ProviderEventDetails.builder()
                    .message(failure.message())
                    .build());
        }
    }

    /** Reads the copy and starts from it, unless a read is under way. */
    private void readCopy(Run run) {
        if (run.store == null || run.copyRead != null) {
            return;
        }
        CompletableFuture<Void> done = new CompletableFuture<>();
        run.copyRead = done;
        CopyStore store = run.store;
        // After the writes of a run that closed: it may have had to delete the copy.
        io.execute(() -> {
            CopyStore.Saved saved = null;
            try {
                saved = run.closed ? null : store.read();
            } catch (RuntimeException e) {
                LOG.warn("Biatec Feature: the copy of the flags cannot be read: {}", e.getMessage());
            }
            CopyStore.Saved read = saved;
            run.post(() -> {
                startFrom(run, read);
                done.complete(null);
            });
        });
    }

    private void startFrom(Run run, CopyStore.Saved saved) {
        if (run.phase != Phase.STARTING) {
            return;
        }
        if (saved == null) {
            LOG.warn("Biatec Feature: there is no copy of the flags to start from");
            return;
        }
        if (expired(saved)) {
            return;
        }
        FlagSet flags;
        try {
            flags = load(run, saved.snapshot());
        } catch (IllegalArgumentException e) {
            LOG.warn("Biatec Feature: the copy of the flags cannot be read");
            return;
        }
        run.flags = flags;
        run.lastSaved = fingerprint(saved.snapshot());
        run.phase = Phase.STALE;
        LOG.warn("Biatec Feature: starting with the copy of the flags");
        run.connectTimer.cancel(false);
        run.first.complete(null);
    }

    private boolean expired(CopyStore.Saved saved) {
        Duration maxAge = options.copy() == null ? null : options.copy().maxAge();
        long age = clock.millis() - saved.savedAt();
        // A time in the future is a clock that went wrong, or a file that somebody made.
        if (maxAge == null || (age <= maxAge.toMillis() && age >= -FUTURE_TOLERANCE)) {
            return false;
        }
        LOG.warn("Biatec Feature: the copy of the flags is too old to use");
        return true;
    }

    /** The start has waited long enough. */
    private void giveUp(Run run) {
        if (run.closed || run.phase != Phase.STARTING) {
            return;
        }
        // A read that began when the connection failed, and found nothing, is tried once more: the
        // store may have been away for a moment.
        boolean early = run.copyRead != null;
        if (!early) {
            readCopy(run);
        }
        awaitCopy(run, () -> {
            if (early && run.phase == Phase.STARTING) {
                run.copyRead = null;
                readCopy(run);
                awaitCopy(run, () -> fail(run));
            } else {
                fail(run);
            }
        });
    }

    private void awaitCopy(Run run, Runnable then) {
        if (run.copyRead == null) {
            then.run();
        } else {
            ((CompletableFuture<?>) run.copyRead).whenComplete((ignored, error) -> run.post(then));
        }
    }

    private void fail(Run run) {
        if (run.phase != Phase.STARTING) {
            return;
        }
        run.phase = Phase.ERROR;
        run.first.completeExceptionally(new GeneralError("the edge cannot be reached within "
                + options.connectTimeout().toMillis() + " ms"
                + (run.store != null ? ", and there is no usable copy of the flags" : "")));
    }

    private static String fingerprint(Snapshot snapshot) {
        return Json.write(java.util.Arrays.asList(snapshot.flags(), snapshot.context()));
    }

    private void save(Run run, Snapshot snapshot, boolean always) {
        if (run.writer == null) {
            return;
        }
        String fingerprint = fingerprint(snapshot);
        if (fingerprint.equals(run.lastSaved) && !always) {
            return;
        }
        run.lastSaved = fingerprint;
        run.writer.write(snapshot);
    }

    // ---- evaluation

    @Override
    public ProviderEvaluation<Boolean> getBooleanEvaluation(String key, Boolean defaultValue, EvaluationContext context) {
        return evaluate("boolean", "boolean", key, defaultValue, context, JsonNode::booleanValue);
    }

    @Override
    public ProviderEvaluation<String> getStringEvaluation(String key, String defaultValue, EvaluationContext context) {
        return evaluate("string", "string", key, defaultValue, context, JsonNode::textValue);
    }

    /** A whole number that fits in 32 bits; {@code 2.0} is one, {@code 2.5} is a {@code TYPE_MISMATCH}. */
    @Override
    public ProviderEvaluation<Integer> getIntegerEvaluation(String key, Integer defaultValue, EvaluationContext context) {
        return evaluate("integer", "int", key, defaultValue, context, value -> value.decimalValue().intValueExact());
    }

    /** A whole number that fits in 64 bits, exact. */
    @Override
    public ProviderEvaluation<Long> getLongEvaluation(String key, Long defaultValue, EvaluationContext context) {
        return evaluate("integer", "long", key, defaultValue, context, value -> value.decimalValue().longValueExact());
    }

    @Override
    public ProviderEvaluation<Double> getDoubleEvaluation(String key, Double defaultValue, EvaluationContext context) {
        return evaluate("float", "double", key, defaultValue, context, JsonNode::doubleValue);
    }

    @Override
    public ProviderEvaluation<Value> getObjectEvaluation(String key, Value defaultValue, EvaluationContext context) {
        return evaluate("object", "object", key, defaultValue, context, Values::value);
    }

    private interface Reader<T> {
        T read(JsonNode value);
    }

    private static <T> ProviderEvaluation<T> error(T defaultValue, ErrorCode code, String message) {
        return ProviderEvaluation.<T>builder()
                .value(defaultValue)
                .reason(Reason.ERROR.toString())
                .errorCode(code)
                .errorMessage(message)
                .build();
    }

    private <T> ProviderEvaluation<T> evaluate(
            String type, String kind, String key, T defaultValue, EvaluationContext context, Reader<T> reader) {
        Run current = run;
        Phase phase = current == null ? Phase.STARTING : current.phase;
        // The SDK answers these itself; a caller such as a multi-provider may not.
        if (phase == Phase.FATAL) {
            return error(defaultValue, ErrorCode.PROVIDER_FATAL, "the settings of the provider cannot be used");
        }
        if (phase == Phase.STARTING) {
            return error(defaultValue, ErrorCode.PROVIDER_NOT_READY, "the provider is not initialized");
        }
        FlagSet flags = current.flags;
        if (flags == null) {
            return error(defaultValue, ErrorCode.FLAG_NOT_FOUND, "no flags are loaded");
        }
        try {
            Map<String, Object> merged =
                    context == null ? new LinkedHashMap<>() : Values.plain(context.asUnmodifiableMap());
            // Also here, for a caller that runs no hooks.
            if (flags.context != null) {
                for (Iterator<Map.Entry<String, JsonNode>> i = flags.context.fields(); i.hasNext(); ) {
                    Map.Entry<String, JsonNode> value = i.next();
                    merged.put(value.getKey(), Json.plain(value.getValue()));
                }
            }
            String cached = flags.cache != null && flags.cacheable(key) ? flags.cache.key(kind, key, merged) : null;
            if (cached != null) {
                JsonNode hit = flags.cache.get(cached);
                if (hit != null) {
                    return details(flags, hit, defaultValue, reader, Reason.CACHED.toString());
                }
            }
            Map<String, Object> request = new LinkedHashMap<>();
            request.put("flag", key);
            request.put("type", type);
            request.put("context", merged);
            request.put("now", clock.instant().getEpochSecond());
            JsonNode answer = current.engine.evaluate(flags, Json.writeWellFormed(request));
            ProviderEvaluation<T> result = details(flags, answer, defaultValue, reader, null);
            // Only an answer that the flag gave: an error, or the default of the caller, is evaluated again.
            if (cached != null && result.getErrorCode() == null && answer.has("variant")
                    && !"DISABLED".equals(answer.path("reason").asText())) {
                flags.cache.put(cached, answer);
            }
            return result;
        } catch (RuntimeException | StackOverflowError e) {
            return error(defaultValue, ErrorCode.GENERAL, "the flag cannot be evaluated: " + e.getMessage());
        }
    }

    private static <T> ProviderEvaluation<T> details(
            FlagSet flags, JsonNode answer, T defaultValue, Reader<T> reader, String reason) {
        ImmutableMetadata metadata = metadata(flags, answer.path("flagMetadata"));
        if (answer.has("errorCode")) {
            ProviderEvaluation<T> failed = error(
                    defaultValue, errorCode(answer.get("errorCode").asText()), answer.path("errorMessage").asText());
            failed.setFlagMetadata(metadata);
            return failed;
        }
        T value = defaultValue;
        // Without a value the application uses its own default.
        if (answer.has("value") && !answer.get("value").isNull()) {
            try {
                value = reader.read(answer.get("value"));
            } catch (ArithmeticException e) {
                return error(defaultValue, ErrorCode.TYPE_MISMATCH, "the number does not fit the type asked for");
            }
        }
        return ProviderEvaluation.<T>builder()
                .value(value)
                .variant(answer.has("variant") ? answer.get("variant").asText() : null)
                .reason(reason != null ? reason : answer.path("reason").asText())
                .flagMetadata(metadata)
                .build();
    }

    static ErrorCode errorCode(String name) {
        try {
            return ErrorCode.valueOf(name);
        } catch (IllegalArgumentException e) {
            return ErrorCode.GENERAL;
        }
    }

    private static ImmutableMetadata metadata(FlagSet flags, JsonNode node) {
        ImmutableMetadata.ImmutableMetadataBuilder builder = ImmutableMetadata.builder();
        JsonNode copy = node;
        // A flag set that names itself also says which version of it answered (Appendix D).
        if (node.has("flagSetId") && !node.has("version")) {
            copy = ((ObjectNode) node.deepCopy()).put("version", flags.version);
        }
        copy.fields().forEachRemaining(member -> {
            JsonNode value = member.getValue();
            String name = member.getKey();
            if (value.isBoolean()) {
                builder.addBoolean(name, value.booleanValue());
            } else if (value.isTextual()) {
                builder.addString(name, value.textValue());
            } else if (value.isIntegralNumber() && value.canConvertToInt()) {
                builder.addInteger(name, value.intValue());
            } else if (value.isIntegralNumber() && value.canConvertToLong()) {
                builder.addLong(name, value.longValue());
            } else if (value.isNumber()) {
                builder.addDouble(name, value.doubleValue());
            }
        });
        return builder.build();
    }
}
