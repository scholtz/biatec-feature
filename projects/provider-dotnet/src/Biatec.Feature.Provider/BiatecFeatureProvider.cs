using System.Collections.Immutable;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using Microsoft.Extensions.Logging;
using Microsoft.Extensions.Logging.Abstractions;
using OpenFeature;
using OpenFeature.Constant;
using OpenFeature.Error;
using OpenFeature.Model;
using Value = OpenFeature.Model.Value;

namespace Biatec.Feature.Provider;

/// <summary>
/// Evaluates flags in the process, with the flags that the edge of Biatec Feature sends, by the engine of the
/// edge. When the edge cannot be reached at the start, it uses the copy of the last flags, if the application
/// asked for one.
/// </summary>
public sealed class BiatecFeatureProvider : FeatureProvider, IAsyncDisposable, IDisposable
{
    private const string Name = "Biatec Feature";
    private static readonly TimeSpan MinRefresh = TimeSpan.FromSeconds(1);
    private static readonly TimeSpan DefaultRefresh = TimeSpan.FromMinutes(5);
    private static readonly TimeSpan FutureTolerance = TimeSpan.FromSeconds(60);

    // How long after the end of initialize the SDK is given to set the status, before a later event may change it.
    private static readonly TimeSpan Settle = TimeSpan.FromMilliseconds(100);

    private static readonly Metadata ProviderMetadata = new(Name);

    private enum Phase
    {
        /// <summary>Nothing from the edge or from a copy yet.</summary>
        Starting,
        Ready,
        /// <summary>The flags are from a copy, or the edge cannot be reached for now.</summary>
        Stale,
        /// <summary>The edge refused, or there was nothing to start from.</summary>
        Error,
        /// <summary>The settings can never work.</summary>
        Fatal,
    }

    /// <summary>Everything that belongs to one run, from an initialization to a shutdown.</summary>
    private sealed class Run : IFlagListener
    {
        public required BiatecFeatureProvider Provider { get; init; }
        public CancellationTokenSource Stop { get; } = new();
        public TaskCompletionSource First { get; } = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public required FlagEngines Engines;
        public ICopyStore? Store;
        public CopyWriter? Writer;
        public IEventCollector? Collector;
        public volatile Phase Phase = Phase.Starting;
        public FlagSnapshot? Current;
        public string LastSaved = "";
        public Task? CopyRead;
        public ITimer? Refresher;
        public ITimer? ConnectTimer;
        public long SettledAt;

        public void Snapshot(FlagSnapshot snapshot) => Provider.Received(this, snapshot);

        public void Failure(SourceFailure failure) => Provider.Failed(this, failure);
    }

    private readonly BiatecFeatureOptions _options;
    private readonly ILogger _logger;
    private readonly IFlagSource _source;
    private readonly ICopyStore? _givenStore;
    private readonly TimeProvider _time;
    private readonly Func<IEventCollector>? _createCollector;
    private readonly EvaluationCache? _cache;
    private readonly EventPump _events;
    private readonly IImmutableList<Hook> _hooks;
    private readonly object _lock = new();
    private volatile Run? _run;
    // The writes of runs that closed: the next run writes and reads after them.
    private Task _writes = Task.CompletedTask;
    private int _warnedEvents;

    /// <summary>Makes a provider. Nothing is connected before it is initialized.</summary>
    /// <param name="options">The settings.</param>
    /// <param name="parts">Own parts, for tests and special needs.</param>
    public BiatecFeatureProvider(BiatecFeatureOptions options, BiatecFeatureParts? parts = null)
    {
        ArgumentNullException.ThrowIfNull(options);
        _options = options;
        _logger = options.Logger ?? NullLogger.Instance;
        _time = parts?.Time ?? TimeProvider.System;
        _source = parts?.Source ?? new GrpcFlagSource(options);
        _givenStore = parts?.Store;
        if (options.Copy is { } copy && string.IsNullOrEmpty(copy.Directory) == (copy.Redis is null))
        {
            throw new ArgumentException("Copy needs either Directory or Redis", nameof(options));
        }

        if (options.Copy?.Redis is { } redis && redis.Client is null == redis.Connect is null)
        {
            throw new ArgumentException("Redis needs either Client or Connect", nameof(options));
        }

        if (options.CloseTimeout < TimeSpan.Zero || options.CloseTimeout.TotalMilliseconds > int.MaxValue)
        {
            throw new ArgumentException("CloseTimeout must be zero or more, and at most 24 days", nameof(options));
        }

        // "edge:8080" is a URI too, with the scheme "edge".
        if (options.Url is { } address && (!address.IsAbsoluteUri || (address.Scheme != Uri.UriSchemeHttp && address.Scheme != Uri.UriSchemeHttps)))
        {
            throw new ArgumentException("Url must be an http or https address", nameof(options));
        }

        if (options.Cache is { } cache) _cache = new EvaluationCache(cache.Max);
        _createCollector = parts?.Collector ?? (options.Url is { } url
            ? () => new EventCollector(url, options.Key, options.FlushInterval, _time, logger: _logger)
            : null);
        _events = new EventPump(EventChannel.Writer);
        _hooks = ImmutableList.Create<Hook>(new ProviderHook(this));
    }

    /// <inheritdoc />
    public override Metadata GetMetadata() => ProviderMetadata;

    /// <summary>The hook that adds what the edge adds to every evaluation, and reports exposures.</summary>
    public override IImmutableList<Hook> GetProviderHooks() => _hooks;

    /// <summary>
    /// Connects to the edge. Ends when the flags are there, from the edge or from a copy. Emits
    /// <c>PROVIDER_READY</c> or <c>PROVIDER_ERROR</c> itself; the SDK emits them as well, so handlers run twice.
    /// </summary>
    /// <exception cref="ProviderFatalException">The settings can never work.</exception>
    /// <exception cref="GeneralException">The edge refuses, cannot be reached and there is no copy, or the provider was shut down meanwhile.</exception>
    public override async Task InitializeAsync(EvaluationContext context, CancellationToken cancellationToken = default)
    {
        // A start that failed earlier does not answer for this one.
        if (_run is { First.Task.IsFaulted: true } failed)
        {
            if (failed.Phase is Phase.Ready or Phase.Stale) return;
            // Only that run: another retry may have started a new one meanwhile.
            await CloseAsync(failed, cancellationToken).ConfigureAwait(false);
        }

        Run run;
        var started = false;
        lock (_lock)
        {
            if (_run is { } current)
            {
                run = current;
            }
            else
            {
                run = NewRun();
                _run = run;
                started = true;
            }
        }

        if (started) Start(run);
        try
        {
            await run.First.Task.WaitAsync(cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException) when (cancellationToken.IsCancellationRequested)
        {
            await ShutdownAsync(CancellationToken.None).ConfigureAwait(false);
            throw;
        }
    }

    private Run NewRun()
    {
        var run = new Run { Provider = this, Engines = new FlagEngines(_options.Engines) };
        run.Store = _givenStore ?? CreateStore();
        if (run.Store is not null)
        {
            run.Writer = new CopyWriter(
                run.Store,
                error =>
                {
                    run.LastSaved = "";
                    _logger.LogWarning("Biatec Feature: the copy of the flags was not saved: {Message}", error.Message);
                },
                _writes);
        }

        // Rejected before anybody waits, when the start has timed out.
        _ = run.First.Task.ContinueWith(static t => t.Exception, CancellationToken.None, TaskContinuationOptions.OnlyOnFaulted, TaskScheduler.Default);
        return run;
    }

    private void Start(Run run)
    {
        try
        {
            lock (_lock)
            {
                if (_run != run) return;
                // Under the lock, so that a shutdown sees it and closes it.
                run.Collector = _createCollector?.Invoke();
                run.ConnectTimer = _time.CreateTimer(_ => _ = GiveUpAsync(run), null, _options.ConnectTimeout, Timeout.InfiniteTimeSpan);
                if (run.Store is not null)
                {
                    var period = RefreshPeriod();
                    run.Refresher = _time.CreateTimer(_ => Refresh(run), null, period, period);
                }
            }

            try
            {
                EngineProbe();
            }
            catch (Exception error)
            {
                CannotRun(run, error);
                return;
            }

            _source.Watch(run, run.Stop.Token);
        }
        catch (Exception error)
        {
            // Nothing can be started with these settings.
            Failed(run, new SourceFailure(true, $"the settings cannot be used: {error.Message}", Fatal: true));
        }
    }

    // The start fails once the copy is gone, as the application may end right after; the wait is bounded.
    private async Task RejectOnceDeletedAsync(Run run, Task deleted, FeatureProviderException error, ErrorType type)
    {
        try
        {
            await deleted.WaitAsync(_options.CloseTimeout).ConfigureAwait(false);
        }
        catch (TimeoutException)
        {
            _logger.LogWarning("Biatec Feature: the copy of the flags is not deleted yet");
        }

        lock (_lock)
        {
            if (_run == run && !run.First.Task.IsCompleted) Reject(run, error, type);
        }
    }

    /// <summary>The flags that are loaded, for tests.</summary>
    internal LoadedFlags? Loaded => _run?.Engines.Loaded;

    /// <summary>Loads the engine, which needs the native library of Wasmtime. Replaced by a test.</summary>
    internal Action EngineProbe { get; set; } = static () => new EngineInstance().Dispose();

    // Not a refusal of the edge: this platform cannot run the engine. The copy stays, as other machines may share it.
    private void CannotRun(Run run, Exception error)
    {
        lock (_lock)
        {
            if (_run != run) return;
            var message = $"the engine cannot run on {RuntimeInformation.RuntimeIdentifier}; Wasmtime supports "
                + $"linux-x64 and linux-arm64 with glibc, osx-x64, osx-arm64, win-x64 and win-arm64: {error.Message}";
            _logger.LogError("Biatec Feature: {Message}", message);
            run.Phase = Phase.Fatal;
            run.Stop.Cancel();
            Reject(run, new ProviderFatalException(message), ErrorType.ProviderFatal);
        }
    }

    // Often enough for the age of a copy to mean something.
    private TimeSpan RefreshPeriod()
    {
        var period = _options.Copy?.Refresh
            ?? (_options.Copy?.MaxAge is { } maxAge && maxAge / 4 < DefaultRefresh ? maxAge / 4 : DefaultRefresh);
        return period < MinRefresh ? MinRefresh : period;
    }

    private ICopyStore? CreateStore()
    {
        if (_options.Copy is not { } copy) return null;
        var domain = _options.DomainScoped ? _options.Domain : null;
        var key = _options.Key ?? "";
        var id = CopyIdentity.Id(_options.Address ?? "", _options.Project, key, domain);
        return copy.Redis is { } redis
            ? new RedisCopy(redis, id, key, copy.MaxAge, _time, _logger)
            : new DirectoryCopy(copy.Directory!, id, _time);
    }

    private void Refresh(Run run)
    {
        lock (_lock)
        {
            if (_run == run && run.Phase == Phase.Ready && run.Current is { } current) Save(run, current, always: true);
        }
    }

    /// <summary>
    /// Stops the stream, delivers what is left of the events and waits for the writes of the copy, together at
    /// most <see cref="BiatecFeatureOptions.CloseTimeout"/>. The provider can be initialized again.
    /// </summary>
    public override Task ShutdownAsync(CancellationToken cancellationToken = default) => CloseAsync(null, cancellationToken);

    // Closes the run that is current, or only the given one if it still is.
    private async Task CloseAsync(Run? only, CancellationToken cancellationToken)
    {
        Run? run;
        Task? written;
        lock (_lock)
        {
            run = _run;
            if (run is null || (only is not null && run != only)) return;
            _run = null;
            run.Stop.Cancel();
            run.ConnectTimer?.Dispose();
            run.Refresher?.Dispose();
            _cache?.Clear();
            if (!run.First.Task.IsCompleted) Reject(run, new GeneralException("the provider was shut down"), ErrorType.General);
            written = run.Writer?.Idle();
            if (written is not null) _writes = written;
        }

        // The store is closed once its writes are done, also when nobody waits for that any more. A store that
        // was given is left open.
        var saved = written?.ContinueWith(
            async _ =>
            {
                if (run.Store != _givenStore && run.Store is IAsyncDisposable store) await store.DisposeAsync().ConfigureAwait(false);
            },
            CancellationToken.None,
            TaskContinuationOptions.None,
            TaskScheduler.Default).Unwrap();
        var delivered = Quietly(run.Collector?.CloseAsync());
        try
        {
            // A server or a store that does not answer must not keep the application from stopping.
            await Task.WhenAll(saved ?? Task.CompletedTask, delivered)
                .WaitAsync(_options.CloseTimeout, cancellationToken)
                .ConfigureAwait(false);
        }
        catch (Exception error) when (error is TimeoutException or OperationCanceledException)
        {
            _logger.LogWarning("Biatec Feature: shutting down did not wait for the last writes and events");
        }

        run.Engines.Dispose();
    }

    private static async Task Quietly(Task? task)
    {
        try
        {
            if (task is not null) await task.ConfigureAwait(false);
        }
        catch (Exception)
        {
            // The collector does not stop the application.
        }
    }

    /// <summary>Shuts the provider down.</summary>
    public async ValueTask DisposeAsync() => await ShutdownAsync(CancellationToken.None).ConfigureAwait(false);

    /// <summary>Shuts the provider down and waits for it, for a container that is disposed of synchronously.</summary>
    // On the thread pool, so that nothing waits for the thread that is blocked here.
    public void Dispose() => Task.Run(() => ShutdownAsync(CancellationToken.None)).GetAwaiter().GetResult();

    private void Emit(Run run, ProviderEventTypes type, string? message = null, ErrorType? errorType = null, List<string>? flagsChanged = null) =>
        _events.Emit(
            new ProviderEventPayload
            {
                ProviderName = Name,
                Type = type,
                Message = message,
                ErrorType = errorType,
                FlagsChanged = flagsChanged,
            },
            run.SettledAt);

    // The two ends of initialize. The event is emitted before it ends, and later ones are held back until the
    // SDK has set the status for the end of initialize.
    private void Resolve(Run run)
    {
        Emit(run, ProviderEventTypes.ProviderReady);
        run.SettledAt = Stopwatch.GetTimestamp() + (long)(Settle.TotalSeconds * Stopwatch.Frequency);
        run.First.TrySetResult();
    }

    private void Reject(Run run, FeatureProviderException error, ErrorType errorType)
    {
        Emit(run, ProviderEventTypes.ProviderError, error.Message, errorType);
        run.SettledAt = Stopwatch.GetTimestamp() + (long)(Settle.TotalSeconds * Stopwatch.Frequency);
        run.First.TrySetException(error);
    }

    private void Received(Run run, FlagSnapshot snapshot)
    {
        lock (_lock)
        {
            if (_run != run || run.Phase == Phase.Fatal) return;
            IReadOnlyList<string> changed;
            try
            {
                changed = run.Engines.Load(snapshot.Flags, snapshot.Context);
            }
            catch (Exception error)
            {
                // The flags before stay in use.
                _logger.LogError("Biatec Feature: the flags that the edge sent cannot be read: {Message}", error.Message);
                return;
            }

            _cache?.Clear();
            run.Current = snapshot;
            var before = run.Phase;
            // After a start from the copy or an outage, the copy says again that the edge confirmed it.
            Save(run, snapshot, always: before != Phase.Ready);
            run.Phase = Phase.Ready;
            // Also while a refused start waits for the copy to be deleted.
            if (!run.First.Task.IsCompleted)
            {
                Resolve(run);
                return;
            }

            if (before != Phase.Ready) Emit(run, ProviderEventTypes.ProviderReady, "the edge can be reached again");
            if (changed.Count > 0) Emit(run, ProviderEventTypes.ProviderConfigurationChanged, flagsChanged: [.. changed]);
        }
    }

    private void Failed(Run run, SourceFailure failure)
    {
        var useCopy = false;
        lock (_lock)
        {
            if (_run != run || run.Phase == Phase.Fatal) return;
            if (failure.Refused) _logger.LogWarning("Biatec Feature: the edge refuses: {Message}", failure.Message);
            else _logger.LogWarning("Biatec Feature: the edge cannot be reached: {Message}", failure.Message);

            if (failure.Refused)
            {
                // Not a matter of the network: the key or the project is not valid, so the flags are not
                // trusted. A refused key may be accepted later; settings that cannot be used never change.
                var before = run.Phase;
                run.Phase = failure.Fatal ? Phase.Fatal : Phase.Error;
                if (failure.Fatal) run.Stop.Cancel();
                _cache?.Clear();
                var dropped = run.Engines;
                run.Engines = new FlagEngines(_options.Engines);
                dropped.Dispose();
                run.Current = null;
                run.LastSaved = "";
                run.Writer?.Clear();
                var type = failure.Fatal ? ErrorType.ProviderFatal : ErrorType.General;
                if (before == Phase.Starting)
                {
                    var message = $"the edge refuses this key: {failure.Message}";
                    FeatureProviderException error = failure.Fatal ? new ProviderFatalException(message) : new GeneralException(message);
                    if (run.Writer is null) Reject(run, error, type);
                    else _ = RejectOnceDeletedAsync(run, run.Writer.Idle(), error, type);
                }
                else if (before != run.Phase)
                {
                    Emit(run, ProviderEventTypes.ProviderError, failure.Message, type);
                }
            }
            else if (run.Phase == Phase.Starting)
            {
                useCopy = true;
            }
            else if (run.Phase == Phase.Ready)
            {
                run.Phase = Phase.Stale;
                Emit(run, ProviderEventTypes.ProviderStale, failure.Message);
            }
        }

        if (useCopy) _ = UseCopyAsync(run);
    }

    // The start has waited long enough.
    private async Task GiveUpAsync(Run run)
    {
        bool early;
        lock (_lock) early = run.CopyRead is not null;
        // A read that began when the connection failed, and found nothing, is tried once more: the store may
        // have been away for a moment.
        await UseCopyAsync(run).ConfigureAwait(false);
        if (early)
        {
            lock (_lock)
            {
                if (_run != run || run.Phase != Phase.Starting) return;
                run.CopyRead = null;
            }

            await UseCopyAsync(run).ConfigureAwait(false);
        }

        lock (_lock)
        {
            if (_run != run || run.Phase != Phase.Starting) return;
            run.Phase = Phase.Error;
            Reject(
                run,
                new GeneralException($"the edge cannot be reached within {_options.ConnectTimeout.TotalMilliseconds} ms"
                    + (run.Store is null ? "" : ", and there is no usable copy of the flags")),
                ErrorType.General);
        }
    }

    // Starts from the saved flags; calls while a read is under way wait for it. The edge may still answer, and
    // then replaces them.
    private Task UseCopyAsync(Run run)
    {
        lock (_lock)
        {
            return run.Store is null ? Task.CompletedTask : run.CopyRead ??= Task.Run(() => StartFromCopyAsync(run));
        }
    }

    private async Task StartFromCopyAsync(Run run)
    {
        // After the writes of a run that closed: it may have had to delete the copy.
        await run.Writer!.Idle().ConfigureAwait(false);
        if (_run != run) return;
        SavedFlags? saved;
        try
        {
            saved = await run.Store!.ReadAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            saved = null;
        }

        lock (_lock)
        {
            if (_run != run || run.Phase != Phase.Starting) return;
            if (saved is null)
            {
                _logger.LogWarning("Biatec Feature: there is no copy of the flags to start from");
                return;
            }

            if (Expired(saved)) return;
            try
            {
                run.Engines.Load(saved.Snapshot.Flags, saved.Snapshot.Context);
            }
            catch (Exception)
            {
                _logger.LogWarning("Biatec Feature: the copy of the flags cannot be read");
                return;
            }

            _cache?.Clear();
            run.LastSaved = Fingerprint(saved.Snapshot);
            run.Phase = Phase.Stale;
            _logger.LogWarning("Biatec Feature: starting with the copy of the flags");
            Resolve(run);
            // After the start: the SDK would take the state for ready again.
            Emit(run, ProviderEventTypes.ProviderStale, "the flags are from a copy");
        }
    }

    private bool Expired(SavedFlags saved)
    {
        if (_options.Copy?.MaxAge is not { } maxAge) return false;
        // In double, so that no saved time overflows.
        var age = (double)_time.GetUtcNow().ToUnixTimeMilliseconds() - saved.SavedAt;
        // A time in the future is a clock that went wrong, or a file that somebody made.
        if (age <= maxAge.TotalMilliseconds && age >= -FutureTolerance.TotalMilliseconds) return false;
        _logger.LogWarning("Biatec Feature: the copy of the flags is too old to use");
        return true;
    }

    private static string Fingerprint(FlagSnapshot snapshot)
    {
        var text = new StringBuilder(snapshot.Flags).Append('\n');
        // In the order of the names: the order of a structure says nothing.
        if (snapshot.Context is { } context) JsonText.Object(text, context.OrderBy(m => m.Key, StringComparer.Ordinal));
        return text.ToString();
    }

    private static void Save(Run run, FlagSnapshot snapshot, bool always)
    {
        if (run.Writer is null) return;
        var fingerprint = Fingerprint(snapshot);
        if (fingerprint == run.LastSaved && !always) return;
        run.LastSaved = fingerprint;
        run.Writer.Write(snapshot);
    }

    /// <inheritdoc />
    public override Task<ResolutionDetails<bool>> ResolveBooleanValueAsync(string flagKey, bool defaultValue,
        EvaluationContext? context = null, CancellationToken cancellationToken = default) =>
        Task.FromResult(Evaluate("boolean", flagKey, defaultValue, context, static (JsonElement value, out bool result) =>
        {
            result = value.ValueKind == JsonValueKind.True;
            return value.ValueKind is JsonValueKind.True or JsonValueKind.False;
        }));

    /// <inheritdoc />
    public override Task<ResolutionDetails<string>> ResolveStringValueAsync(string flagKey, string defaultValue,
        EvaluationContext? context = null, CancellationToken cancellationToken = default) =>
        Task.FromResult(Evaluate("string", flagKey, defaultValue, context, static (JsonElement value, out string result) =>
        {
            result = value.ValueKind == JsonValueKind.String ? value.GetString()! : "";
            return value.ValueKind == JsonValueKind.String;
        }));

    /// <inheritdoc />
    public override Task<ResolutionDetails<int>> ResolveIntegerValueAsync(string flagKey, int defaultValue,
        EvaluationContext? context = null, CancellationToken cancellationToken = default) =>
        Task.FromResult(Evaluate("integer", flagKey, defaultValue, context, static (JsonElement value, out int result) =>
        {
            result = 0;
            if (value.ValueKind != JsonValueKind.Number) return false;
            if (value.TryGetInt32(out result)) return true;
            // 2.0 is a whole number; a number beyond 32 bits is not an int.
            var number = value.GetDouble();
            if (number != Math.Truncate(number) || number < int.MinValue || number > int.MaxValue) return false;
            result = (int)number;
            return true;
        }));

    /// <inheritdoc />
    public override Task<ResolutionDetails<double>> ResolveDoubleValueAsync(string flagKey, double defaultValue,
        EvaluationContext? context = null, CancellationToken cancellationToken = default) =>
        Task.FromResult(Evaluate("float", flagKey, defaultValue, context, static (JsonElement value, out double result) =>
        {
            result = 0;
            return value.ValueKind == JsonValueKind.Number && value.TryGetDouble(out result);
        }));

    /// <inheritdoc />
    public override Task<ResolutionDetails<Value>> ResolveStructureValueAsync(string flagKey, Value defaultValue,
        EvaluationContext? context = null, CancellationToken cancellationToken = default) =>
        Task.FromResult(Evaluate("object", flagKey, defaultValue, context, static (JsonElement value, out Value result) =>
        {
            var structure = value.ValueKind == JsonValueKind.Object;
            result = structure ? JsonText.ToValue(value) : new Value();
            return structure;
        }));

    private delegate bool Convert<T>(JsonElement value, out T result);

    private static ResolutionDetails<T> Failure<T>(string flagKey, T defaultValue, ErrorType type, string message) =>
        new(flagKey, defaultValue, type, Reason.Error, errorMessage: message, flagMetadata: new ImmutableMetadata());

    // Never throws, and never answers another type than asked for.
    private ResolutionDetails<T> Evaluate<T>(string type, string flagKey, T defaultValue, EvaluationContext? context, Convert<T> convert)
    {
        try
        {
            // The SDK answers these itself; a caller such as a multi-provider may not.
            if (_run is not { } run || run.Phase == Phase.Starting)
            {
                return Failure(flagKey, defaultValue, ErrorType.ProviderNotReady, "the provider is not initialized");
            }

            if (run.Phase == Phase.Fatal)
            {
                return Failure(flagKey, defaultValue, ErrorType.ProviderFatal, "the settings of the provider cannot be used");
            }

            var engines = run.Engines;
            if (engines.Loaded is not { } flags) return Failure(flagKey, defaultValue, ErrorType.FlagNotFound, $"flag '{flagKey}' not found");

            context ??= EvaluationContext.Empty;
            var id = _cache is not null && flags.Cacheable(flagKey)
                ? EvaluationCache.Key(flags.Generation, type, flagKey, context)
                : null;
            if (id is not null && _cache!.TryGet(id, out var kept))
            {
                var hit = (ResolutionDetails<T>)kept;
                return new ResolutionDetails<T>(flagKey, hit.Value, reason: Reason.Cached, variant: hit.Variant, flagMetadata: hit.FlagMetadata);
            }

            var request = new StringBuilder("{\"flag\":");
            JsonText.String(request, flagKey);
            request.Append(",\"type\":\"").Append(type).Append("\",\"context\":");
            JsonText.Object(request, context.AsDictionary());
            request.Append(",\"now\":").Append(_time.GetUtcNow().ToUnixTimeSeconds()).Append('}');

            var details = Read(engines.Evaluate(Encoding.UTF8.GetBytes(request.ToString())), flags.Version, flagKey, defaultValue, convert);
            // Only an answer that the flag gave: an error, or the default of the caller, is evaluated again.
            if (id is not null && details.ErrorType == ErrorType.None && details.Variant is not null && details.Reason != Reason.Disabled)
            {
                _cache!.Set(id, details);
            }

            return details;
        }
        catch (Exception error)
        {
            return Failure(flagKey, defaultValue, ErrorType.General, error.Message);
        }
    }

    private static ResolutionDetails<T> Read<T>(byte[] answer, string version, string flagKey, T defaultValue, Convert<T> convert)
    {
        using var json = JsonDocument.Parse(answer, new JsonDocumentOptions { MaxDepth = 1000 });
        var root = json.RootElement;
        var reason = root.TryGetProperty("reason", out var found) ? found.GetString() : null;
        var variant = root.TryGetProperty("variant", out found) ? found.GetString() : null;
        var metadata = new Dictionary<string, object>(StringComparer.Ordinal);
        if (root.TryGetProperty("flagMetadata", out found) && found.ValueKind == JsonValueKind.Object)
        {
            foreach (var member in found.EnumerateObject())
            {
                switch (member.Value.ValueKind)
                {
                    case JsonValueKind.True: metadata[member.Name] = true; break;
                    case JsonValueKind.False: metadata[member.Name] = false; break;
                    case JsonValueKind.String: metadata[member.Name] = member.Value.GetString()!; break;
                    case JsonValueKind.Number:
                        metadata[member.Name] = member.Value.TryGetInt32(out var whole) ? whole : member.Value.GetDouble();
                        break;
                }
            }
        }

        // A flag set that names itself also says which version of it answered (Appendix D).
        if (metadata.ContainsKey("flagSetId") && !metadata.ContainsKey("version")) metadata["version"] = version;
        var flagMetadata = new ImmutableMetadata(metadata);

        if (root.TryGetProperty("errorCode", out found))
        {
            var type = found.GetString() switch
            {
                "PROVIDER_NOT_READY" => ErrorType.ProviderNotReady,
                "FLAG_NOT_FOUND" => ErrorType.FlagNotFound,
                "PARSE_ERROR" => ErrorType.ParseError,
                "TYPE_MISMATCH" => ErrorType.TypeMismatch,
                "INVALID_CONTEXT" => ErrorType.InvalidContext,
                _ => ErrorType.General,
            };
            var message = root.TryGetProperty("errorMessage", out var text) ? text.GetString() : null;
            return new ResolutionDetails<T>(flagKey, defaultValue, type, Reason.Error, errorMessage: message, flagMetadata: flagMetadata);
        }

        if (!root.TryGetProperty("value", out found))
        {
            return new ResolutionDetails<T>(flagKey, defaultValue, reason: reason, variant: variant, flagMetadata: flagMetadata);
        }

        return convert(found, out var value)
            ? new ResolutionDetails<T>(flagKey, value, reason: reason, variant: variant, flagMetadata: flagMetadata)
            : new ResolutionDetails<T>(flagKey, defaultValue, ErrorType.TypeMismatch, Reason.Error,
                errorMessage: "the value is not of the type asked for", flagMetadata: flagMetadata);
    }

    /// <summary>
    /// Records something that an experiment measures. Events without a targeting key belong to nobody and are
    /// left out.
    /// </summary>
    public override void Track(string trackingEventName, EvaluationContext? evaluationContext = null, TrackingEventDetails? trackingEventDetails = null)
    {
        var collector = _run?.Collector;
        if (collector is null) NoEvents();
        var targetingKey = evaluationContext?.TargetingKey;
        if (string.IsNullOrEmpty(targetingKey)) return;
        collector?.Track(
            trackingEventName,
            targetingKey,
            trackingEventDetails?.Value ?? 1,
            trackingEventDetails?.AsDictionary() ?? ImmutableDictionary<string, Value>.Empty);
    }

    // Experiment data that goes nowhere is a mistake that nothing else would show. Said once.
    private void NoEvents()
    {
        // With an address there is a collector, only not now: before the start, or after the shutdown.
        if (_createCollector is not null || Interlocked.Exchange(ref _warnedEvents, 1) != 0) return;
        _logger.LogWarning("Biatec Feature: exposures and tracked events are not sent, because the option Url is not set");
    }

    private sealed class ProviderHook(BiatecFeatureProvider provider) : Hook
    {
        // Values that the edge adds, such as the region, win over those of the application.
        public override ValueTask<EvaluationContext> BeforeAsync<T>(HookContext<T> context,
            IReadOnlyDictionary<string, object>? hints = null, CancellationToken cancellationToken = default)
        {
            if (provider._run?.Engines.Loaded?.Context is not { Count: > 0 } values) return new(EvaluationContext.Empty);
            var builder = EvaluationContext.Builder();
            foreach (var (name, value) in values) builder.Set(name, value);
            return new(builder.Build());
        }

        // The exposure of experiments, for flags that the edge does not evaluate.
        public override ValueTask AfterAsync<T>(HookContext<T> context, FlagEvaluationDetails<T> details,
            IReadOnlyDictionary<string, object>? hints = null, CancellationToken cancellationToken = default)
        {
            try
            {
                var collector = provider._run?.Collector;
                var metadata = details.FlagMetadata ?? new ImmutableMetadata();
                if (collector is null)
                {
                    if (metadata.GetBool("biatecExposure") == true) provider.NoEvents();
                }
                else if (details.Variant is { } variant)
                {
                    collector.Expose(context.FlagKey, variant, context.EvaluationContext, metadata);
                }
            }
            catch (Exception error)
            {
                provider._logger.LogDebug("Biatec Feature: an exposure was not recorded: {Message}", error.Message);
            }

            return default;
        }
    }
}
