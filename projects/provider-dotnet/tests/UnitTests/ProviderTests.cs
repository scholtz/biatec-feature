using Microsoft.Extensions.Logging;
using OpenFeature;
using OpenFeature.Error;

namespace Biatec.Feature.Provider.Tests;

public class ProviderTests
{
    private static (BiatecFeatureProvider, FakeSource) New(FakeStore? store = null, Action<BiatecFeatureOptions>? configure = null, TimeProvider? time = null, Func<IEventCollector>? collector = null)
    {
        var source = new FakeSource();
        var provider = new BiatecFeatureProvider(Make.Options(configure), new BiatecFeatureParts { Source = source, Store = store, Time = time, Collector = collector });
        return (provider, source);
    }

    private static SavedFlags Saved(long? at = null, bool on = true) =>
        new(new FlagSnapshot(Flag.Document(on)), at ?? DateTimeOffset.UtcNow.ToUnixTimeMilliseconds());

    private static async Task<bool> On(Bound bound) => await bound.Client.GetBooleanValueAsync("on", false);

    [Fact]
    public async Task The_edge_sends_flags_and_the_provider_is_ready()
    {
        var (provider, source) = New();
        await using var bound = Bound.To(provider);
        Assert.Equal(ProviderStatus.NotReady, bound.Client.ProviderStatus);
        Assert.Equal(ErrorType.ProviderNotReady, (await provider.ResolveBooleanValueAsync("on", true)).ErrorType);
        await Wait.Until(() => source.Watches.Count == 1);
        source.Send(Flag.Document());
        await bound.Ready;
        Assert.Equal(ProviderStatus.Ready, bound.Client.ProviderStatus);
        Assert.True(await On(bound));
        // The provider and the SDK both emit READY.
        await Wait.Until(() => bound.Count(ProviderEventTypes.ProviderReady) == 2);
        Assert.Equal(0, bound.Count(ProviderEventTypes.ProviderConfigurationChanged));

        source.Send(Flag.Document(on: false));
        await Wait.Until(() => bound.Count(ProviderEventTypes.ProviderConfigurationChanged) == 1);
        lock (bound.Events) Assert.Equal(["on"], bound.Events.Single(e => e.Type == ProviderEventTypes.ProviderConfigurationChanged).FlagsChanged!);
        Assert.False(await On(bound));

        // What cannot be read is ignored.
        source.Send("nonsense");
        source.Send(Flag.Document(on: false));
        Assert.False(await On(bound));

        source.Unreachable();
        source.Unreachable();
        await Wait.Until(() => bound.Client.ProviderStatus == ProviderStatus.Stale);
        Assert.False(await On(bound));
        source.Send(Flag.Document());
        await Wait.Until(() => bound.Client.ProviderStatus == ProviderStatus.Ready);
        Assert.Equal(1, bound.Count(ProviderEventTypes.ProviderStale));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task A_refusal_while_running_drops_the_flags_and_the_copy(bool fatal)
    {
        var store = new FakeStore();
        var (provider, source) = New(store);
        await using var bound = Bound.To(provider);
        await Wait.Until(() => source.Watches.Count == 1);
        source.Send(Flag.Document());
        await bound.Ready;

        source.Refuse(fatal);
        source.Refuse(fatal);
        await Wait.Until(() => bound.Client.ProviderStatus == (fatal ? ProviderStatus.Fatal : ProviderStatus.Error));
        await Wait.Until(() => store.Cleared >= 1);
        var details = await bound.Client.GetBooleanDetailsAsync("on", false);
        Assert.Equal(fatal ? ErrorType.ProviderFatal : ErrorType.FlagNotFound, details.ErrorType);
        Assert.False(details.Value);
        Assert.Equal(1, bound.Count(ProviderEventTypes.ProviderError));
        Assert.Equal(fatal, source.Watches[0].Stop.IsCancellationRequested);

        source.Send(Flag.Document());
        if (fatal)
        {
            source.Unreachable();
            Assert.Equal(ErrorType.ProviderFatal, (await provider.ResolveBooleanValueAsync("on", false)).ErrorType);
        }
        else
        {
            await Wait.Until(() => bound.Client.ProviderStatus == ProviderStatus.Ready);
            Assert.True(await On(bound));
        }
    }

    [Fact]
    public async Task A_platform_without_the_engine_is_fatal_and_keeps_the_copy()
    {
        var store = new FakeStore { Saved = Saved() };
        var (provider, source) = New(store);
        provider.EngineProbe = () => throw new DllNotFoundException("wasmtime");
        var error = await Assert.ThrowsAsync<ProviderFatalException>(() => provider.InitializeAsync(EvaluationContext.Empty));
        Assert.Contains("the engine cannot run on", error.Message);
        Assert.Empty(source.Watches);
        Assert.Equal(ErrorType.ProviderFatal, (await provider.ResolveBooleanValueAsync("on", false)).ErrorType);
        await provider.ShutdownAsync();
        Assert.Equal(0, store.Cleared);
    }

    [Fact]
    public async Task A_refused_start_fails_only_when_the_copy_is_deleted()
    {
        var deletion = new TaskCompletionSource();
        var store = new FakeStore { Saved = Saved(), BeforeClear = () => deletion.Task };
        var (provider, source) = New(store);
        source.OnWatch = l => l.Failure(new SourceFailure(true, "no"));
        var start = provider.InitializeAsync(EvaluationContext.Empty);
        await Task.Delay(100);
        Assert.False(start.IsCompleted);
        deletion.SetResult();
        await Assert.ThrowsAsync<GeneralException>(() => start);
        Assert.Equal(1, store.Cleared);
        await provider.ShutdownAsync();
    }

    [Fact]
    public async Task A_deletion_that_never_ends_does_not_hold_the_start_for_ever()
    {
        var store = new FakeStore { BeforeClear = () => new TaskCompletionSource().Task };
        var (provider, source) = New(store, o => o.CloseTimeout = TimeSpan.FromMilliseconds(100));
        source.OnWatch = l => l.Failure(new SourceFailure(true, "no"));
        await Assert.ThrowsAsync<GeneralException>(() => provider.InitializeAsync(EvaluationContext.Empty).WaitAsync(TimeSpan.FromSeconds(30)));
        await provider.ShutdownAsync();
    }

    [Fact]
    public async Task A_start_after_a_failed_one_does_not_answer_with_the_old_error()
    {
        var (provider, source) = New();
        source.OnWatch = l => l.Failure(new SourceFailure(true, "no"));
        await Assert.ThrowsAsync<GeneralException>(() => provider.InitializeAsync(EvaluationContext.Empty));

        // The edge accepted in the meantime.
        source.Send(Flag.Document());
        await provider.InitializeAsync(EvaluationContext.Empty);
        Assert.Single(source.Watches);
        await provider.ShutdownAsync();

        await Assert.ThrowsAsync<GeneralException>(() => provider.InitializeAsync(EvaluationContext.Empty));
        source.OnWatch = l => l.Snapshot(new FlagSnapshot(Flag.Document()));
        await provider.InitializeAsync(EvaluationContext.Empty);
        Assert.True((await provider.ResolveBooleanValueAsync("on", false)).Value);
        await provider.ShutdownAsync();
    }

    [Fact]
    public async Task A_copy_with_an_impossible_time_does_not_hang_the_start()
    {
        var store = new FakeStore { Saved = Saved(long.MaxValue) };
        var (provider, source) = New(store, o =>
        {
            o.ConnectTimeout = TimeSpan.FromMilliseconds(30);
            o.Copy = new SavedCopyOptions { Directory = "unused", MaxAge = TimeSpan.FromHours(1) };
        });
        await Assert.ThrowsAsync<GeneralException>(() => provider.InitializeAsync(EvaluationContext.Empty).WaitAsync(TimeSpan.FromSeconds(30)));
        await provider.ShutdownAsync();
    }

    [Fact]
    public async Task A_shutdown_during_the_start_closes_the_collector()
    {
        var collector = new ClosingCollector();
        BiatecFeatureProvider? provider = null;
        Task? shutdown = null;
        (provider, _) = New(collector: () =>
        {
            shutdown = Task.Run(() => provider!.ShutdownAsync());
            // Long enough for the shutdown to run, if nothing held it back.
            Thread.Sleep(300);
            return collector;
        });
        await Assert.ThrowsAsync<GeneralException>(() => provider.InitializeAsync(EvaluationContext.Empty));
        await shutdown!;
        Assert.True(collector.Closed);
    }

    private sealed class ClosingCollector : IEventCollector
    {
        public bool Closed { get; private set; }

        public void Expose(string flagKey, string variant, EvaluationContext context, ImmutableMetadata metadata)
        {
        }

        public void Track(string name, string targetingKey, double value, IReadOnlyDictionary<string, Value> fields)
        {
        }

        public Task CloseAsync()
        {
            Closed = true;
            return Task.CompletedTask;
        }
    }

    [Theory]
    [InlineData("edge:8080", 5000)]
    [InlineData("ftp://edge", 5000)]
    [InlineData("/events", 5000)]
    [InlineData(null, -1)]
    [InlineData(null, -5000)]
    public void Settings_that_make_no_sense_are_refused(string? url, int closeMilliseconds) =>
        Assert.Throws<ArgumentException>(() => new BiatecFeatureProvider(Make.Options(o =>
        {
            o.Url = url is null ? null : new Uri(url, UriKind.RelativeOrAbsolute);
            o.CloseTimeout = TimeSpan.FromMilliseconds(closeMilliseconds);
        })));

    [Theory]
    [InlineData(false, ErrorType.General, ProviderStatus.Error)]
    [InlineData(true, ErrorType.ProviderFatal, ProviderStatus.Fatal)]
    public async Task A_refusal_at_the_start_fails_it(bool fatal, ErrorType code, ProviderStatus status)
    {
        var store = new FakeStore { Saved = Saved() };
        var (provider, source) = New(store);
        source.OnWatch = l => l.Failure(new SourceFailure(true, "no", fatal));
        var error = await Assert.ThrowsAnyAsync<FeatureProviderException>(() => provider.InitializeAsync(EvaluationContext.Empty));
        Assert.Equal(fatal ? typeof(ProviderFatalException) : typeof(GeneralException), error.GetType());
        var channel = provider.GetEventChannel().Reader;
        var emitted = (ProviderEventPayload)await channel.ReadAsync();
        Assert.Equal((ProviderEventTypes.ProviderError, code), (emitted.Type, emitted.ErrorType));
        await provider.ShutdownAsync();

        // The same through the SDK, which compares the type of the exception.
        var (second, other) = New(new FakeStore { Saved = Saved() });
        other.OnWatch = l => l.Failure(new SourceFailure(true, "no", fatal));
        await using var bound = Bound.To(second);
        await bound.Ready;
        await Task.Delay(250);
        Assert.Equal(status, bound.Client.ProviderStatus);
        // Never answered from the copy.
        Assert.Equal(0, store.Reads);
        Assert.False(await On(bound));
    }

    [Fact]
    public async Task Without_an_edge_and_a_copy_the_start_fails_and_recovers_later()
    {
        var (provider, source) = New(configure: o => o.ConnectTimeout = TimeSpan.FromMilliseconds(100));
        source.OnWatch = l => l.Failure(new SourceFailure(false, "away"));
        await using var bound = Bound.To(provider);
        await bound.Ready;
        await Wait.Until(() => bound.Client.ProviderStatus == ProviderStatus.Error);
        Assert.Equal(ErrorType.FlagNotFound, (await bound.Client.GetBooleanDetailsAsync("on", false)).ErrorType);
        source.Unreachable();
        source.Send(Flag.Document());
        await Wait.Until(() => bound.Client.ProviderStatus == ProviderStatus.Ready);
        Assert.True(await On(bound));
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task Starts_from_the_copy_ready_and_then_stale(bool atOnce)
    {
        // Several times: the SDK sets its status on another thread than the events arrive on.
        for (var i = 0; i < 10; i++)
        {
            var store = new FakeStore { Saved = Saved() };
            var (provider, source) = New(store, o => o.ConnectTimeout = TimeSpan.FromMilliseconds(atOnce ? 10_000 : 30));
            if (atOnce) source.OnWatch = l => l.Failure(new SourceFailure(false, "away"));
            await using var bound = Bound.To(provider);
            await bound.Ready;
            await Wait.Until(() => bound.Count(ProviderEventTypes.ProviderStale) == 1);
            await Task.Delay(30);
            Assert.Equal(ProviderStatus.Stale, bound.Client.ProviderStatus);
            Assert.True(await On(bound));
            if (i > 0) continue;

            source.Send(Flag.Document(on: false));
            await Wait.Until(() => bound.Client.ProviderStatus == ProviderStatus.Ready);
            await Wait.Until(() => bound.Count(ProviderEventTypes.ProviderConfigurationChanged) == 1 && store.Written.Count == 1);
            Assert.False(await On(bound));
        }
    }

    [Theory]
    [InlineData(-200, false)]
    [InlineData(-50, true)]
    [InlineData(30, true)]
    [InlineData(120, false)]
    public async Task A_copy_that_is_too_old_or_from_the_future_is_not_used(int seconds, bool used)
    {
        var store = new FakeStore { Saved = Saved(DateTimeOffset.UtcNow.AddSeconds(seconds).ToUnixTimeMilliseconds()) };
        var (provider, source) = New(store, o =>
        {
            o.ConnectTimeout = TimeSpan.FromMilliseconds(30);
            o.Copy = new SavedCopyOptions { Directory = "unused", MaxAge = TimeSpan.FromSeconds(100) };
        });
        var start = provider.InitializeAsync(EvaluationContext.Empty);
        if (used) await start;
        else await Assert.ThrowsAsync<GeneralException>(() => start);
        await provider.ShutdownAsync();
    }

    [Fact]
    public async Task A_copy_that_cannot_be_used_or_read_counts_as_none()
    {
        foreach (var store in new[]
        {
            new FakeStore { Saved = new SavedFlags(new FlagSnapshot("nonsense"), 0) },
            new FakeStore { Fail = new IOException("gone") },
            new FakeStore(),
        })
        {
            var (provider, source) = New(store, o => o.ConnectTimeout = TimeSpan.FromMilliseconds(30));
            source.OnWatch = l => l.Failure(new SourceFailure(false, "away"));
            var error = await Assert.ThrowsAsync<GeneralException>(() => provider.InitializeAsync(EvaluationContext.Empty));
            Assert.Contains("no usable copy", error.Message);
            // A read that gave nothing early is tried once more.
            Assert.Equal(2, store.Reads);
            await provider.ShutdownAsync();
        }
    }

    [Fact]
    public async Task The_copy_is_written_on_change_and_again_while_the_edge_is_there()
    {
        var store = new FakeStore();
        var log = new Logs();
        var (provider, source) = New(store, o =>
        {
            o.Logger = log;
            o.Copy = new SavedCopyOptions { Directory = "unused", MaxAge = TimeSpan.FromSeconds(4) };
        });
        var start = provider.InitializeAsync(EvaluationContext.Empty);
        source.Send(Flag.Document());
        await start;
        await Wait.Until(() => store.Written.Count == 1);
        source.Send(Flag.Document());
        // The same again only after the refresh: a quarter of the age, at least a second.
        await Wait.Until(() => store.Written.Count == 2, 3000);

        store.Fail = new IOException("disk full");
        source.Send(Flag.Document(on: false));
        await Wait.Until(() => log.Count("was not saved: disk full") >= 1);
        store.Fail = null;
        source.Send(Flag.Document(on: false));
        await Wait.Until(() => store.Written[^1].Flags == Flag.Document(on: false));
        await provider.ShutdownAsync();
        // A store that was given is left open.
        Assert.Equal(0, store.Disposed);
    }

    [Fact]
    public async Task Shut_down_while_starting_fails_the_start()
    {
        var (provider, source) = New();
        var first = provider.InitializeAsync(EvaluationContext.Empty);
        var second = provider.InitializeAsync(EvaluationContext.Empty);
        await provider.ShutdownAsync();
        await provider.ShutdownAsync();
        await Assert.ThrowsAsync<GeneralException>(() => first);
        await Assert.ThrowsAsync<GeneralException>(() => second);
        Assert.Single(source.Watches);
        Assert.True(source.Watches[0].Stop.IsCancellationRequested);
        var emitted = (ProviderEventPayload)await provider.GetEventChannel().Reader.ReadAsync();
        Assert.Equal(ProviderEventTypes.ProviderError, emitted.Type);
    }

    [Fact]
    public async Task Cancelling_initialize_shuts_down()
    {
        var (provider, source) = New();
        using var cancel = new CancellationTokenSource(30);
        await Assert.ThrowsAnyAsync<OperationCanceledException>(() => provider.InitializeAsync(EvaluationContext.Empty, cancel.Token));
        Assert.True(source.Watches[0].Stop.IsCancellationRequested);
    }

    [Fact]
    public async Task Can_be_initialized_again_and_the_run_before_does_not_touch_it()
    {
        var store = new FakeStore();
        var release = new TaskCompletionSource();
        store.BeforeWrite = () => release.Task;
        var (provider, source) = New(store, o => o.CloseTimeout = TimeSpan.FromMilliseconds(50));
        var start = provider.InitializeAsync(EvaluationContext.Empty);
        source.Send(Flag.Document());
        await start;
        var old = source.Listener;
        // The write hangs: shutdown does not wait for it for ever.
        await provider.ShutdownAsync();
        Assert.Equal(ErrorType.ProviderNotReady, (await provider.ResolveBooleanValueAsync("on", false)).ErrorType);

        var again = provider.InitializeAsync(EvaluationContext.Empty);
        old.Snapshot(new FlagSnapshot(Flag.Document(on: false)));
        old.Failure(new SourceFailure(true, "old"));
        source.Send(Flag.Document());
        await again;
        Assert.True((await provider.ResolveBooleanValueAsync("on", false)).Value);
        Assert.Empty(store.Written);
        release.SetResult();
        await Wait.Until(() => store.Written.Count == 2);
        await provider.DisposeAsync();
    }

    [Fact]
    public async Task A_source_that_cannot_start_is_fatal()
    {
        var (provider, source) = New();
        source.OnWatch = _ => throw new InvalidOperationException("boom");
        var error = await Assert.ThrowsAsync<ProviderFatalException>(() => provider.InitializeAsync(EvaluationContext.Empty));
        Assert.Contains("boom", error.Message);
        await provider.ShutdownAsync();
    }

    [Fact]
    public async Task A_replaced_instance_is_not_initialized_again_by_the_SDK()
    {
        var (provider, source) = New();
        source.OnWatch = l => l.Snapshot(new FlagSnapshot(Flag.Document()));
        await using var bound = Bound.To(provider);
        await bound.Ready;
        var (other, second) = New();
        second.OnWatch = source.OnWatch;
        await bound.Api.SetProviderAsync(other);
        await Wait.Until(() => source.Watches[0].Stop.IsCancellationRequested);
        await bound.Api.SetProviderAsync(provider);
        // The status stays READY in the SDK, so it does not call InitializeAsync: use a new instance.
        Assert.Single(source.Watches);
        Assert.Equal(ErrorType.ProviderNotReady, (await bound.Client.GetBooleanDetailsAsync("on", false)).ErrorType);
    }

    [Fact]
    public void Refuses_settings_that_contradict_each_other()
    {
        Assert.Throws<ArgumentException>(() => new BiatecFeatureProvider(Make.Options(o => o.Copy = new SavedCopyOptions())));
        Assert.Throws<ArgumentException>(() => new BiatecFeatureProvider(Make.Options(o => o.Copy = new SavedCopyOptions { Directory = "d", Redis = new RedisCopyOptions() })));
        Assert.Throws<ArgumentException>(() => new BiatecFeatureProvider(Make.Options(o => o.Copy = new SavedCopyOptions { Redis = new RedisCopyOptions() })));
        Assert.Throws<ArgumentOutOfRangeException>(() => new BiatecFeatureProvider(Make.Options(o => o.Cache = new EvaluationCacheOptions { Max = -1 })));
        Assert.Equal("Biatec Feature", new BiatecFeatureProvider(Make.Options()).GetMetadata().Name);
    }
}
