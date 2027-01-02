using Microsoft.Extensions.Logging;
using OpenFeature;

namespace Biatec.Feature.Provider.Tests;

internal static class Flag
{
    /// <summary>A document with a boolean flag <c>on</c> and one flag of each type.</summary>
    public static string Document(bool on = true) => """
        {"flags":{
          "on":{"state":"ENABLED","variants":{"yes":true,"no":false},"defaultVariant":"__on__"},
          "text":{"state":"ENABLED","variants":{"a":"hello"},"defaultVariant":"a"},
          "whole":{"state":"ENABLED","variants":{"a":42},"defaultVariant":"a"},
          "two":{"state":"ENABLED","variants":{"a":2.0},"defaultVariant":"a"},
          "half":{"state":"ENABLED","variants":{"a":0.5},"defaultVariant":"a"},
          "big":{"state":"ENABLED","variants":{"a":5000000000},"defaultVariant":"a"},
          "object":{"state":"ENABLED","variants":{"a":{"n":1,"list":[true,null,"x"]}},"defaultVariant":"a"},
          "list":{"state":"ENABLED","variants":{"a":[1]},"defaultVariant":"a"},
          "off":{"state":"DISABLED","variants":{"a":true},"defaultVariant":"a"},
          "broken":{"state":"ENABLED","variants":{"a":true},"defaultVariant":"a","targeting":{"nonsense":[1]}},
          "dated":{"state":"ENABLED","variants":{"yes":true,"no":false},"defaultVariant":"no",
            "targeting":{"if":[{"==":[{"var":"when"},"2027-01-02T15:04:05.000Z"]},"yes","no"]}},
          "region":{"state":"ENABLED","variants":{"eu":"eu","other":"other"},"defaultVariant":"other",
            "targeting":{"if":[{"==":[{"var":"region"},"eu"]},"eu","other"]}},
          "timed":{"state":"ENABLED","variants":{"yes":true,"no":false},"defaultVariant":"no",
            "targeting":{"if":[{">":[{"var":"$flagd.timestamp"},1]},"yes","no"]}},
          "exposed":{"state":"ENABLED","variants":{"a":true},"defaultVariant":"a",
            "metadata":{"biatecExposure":true,"biatecMeasurement":"m1","score":1.5,"count":3}}
        },"metadata":{"flagSetId":"shop"}}
        """.Replace("__on__", on ? "yes" : "no");
}

/// <summary>A source that a test speaks for.</summary>
internal sealed class FakeSource : IFlagSource
{
    public List<(IFlagListener Listener, CancellationToken Stop)> Watches { get; } = [];

    public Action<IFlagListener>? OnWatch { get; set; }

    public IFlagListener Listener => Watches[^1].Listener;

    public void Watch(IFlagListener listener, CancellationToken stop)
    {
        Watches.Add((listener, stop));
        OnWatch?.Invoke(listener);
    }

    public void Send(string document, Structure? context = null) => Listener.Snapshot(new FlagSnapshot(document, context));

    public void Unreachable() => Listener.Failure(new SourceFailure(false, "unreachable"));

    public void Refuse(bool fatal = false) => Listener.Failure(new SourceFailure(true, "refused", fatal));
}

internal sealed class FakeStore : ICopyStore, IAsyncDisposable
{
    public SavedFlags? Saved { get; set; }
    public List<FlagSnapshot> Written { get; } = [];
    public int Cleared { get; private set; }
    public int Reads { get; private set; }
    public int Disposed { get; private set; }
    public Func<Task>? BeforeRead { get; set; }
    public Func<Task>? BeforeWrite { get; set; }
    public Func<Task>? BeforeClear { get; set; }
    public Exception? Fail { get; set; }

    public async Task<SavedFlags?> ReadAsync()
    {
        Reads++;
        if (BeforeRead is not null) await BeforeRead();
        return Fail is null ? Saved : throw Fail;
    }

    public async Task WriteAsync(FlagSnapshot snapshot)
    {
        if (BeforeWrite is not null) await BeforeWrite();
        if (Fail is not null) throw Fail;
        lock (Written) Written.Add(snapshot);
    }

    public async Task ClearAsync()
    {
        Cleared++;
        Saved = null;
        if (BeforeClear is not null) await BeforeClear();
    }

    public ValueTask DisposeAsync()
    {
        Disposed++;
        return default;
    }
}

internal sealed class FakeCollector : IEventCollector
{
    public List<(string Flag, string Variant, string? Key)> Exposures { get; } = [];
    public List<(string Name, string Key, double Value, IReadOnlyDictionary<string, Value> Fields)> Metrics { get; } = [];
    public bool Closed { get; private set; }
    public Func<Task>? OnClose { get; set; }

    public void Expose(string flagKey, string variant, EvaluationContext context, ImmutableMetadata metadata) =>
        Exposures.Add((flagKey, variant, context.TargetingKey));

    public void Track(string name, string targetingKey, double value, IReadOnlyDictionary<string, Value> fields) =>
        Metrics.Add((name, targetingKey, value, fields));

    public async Task CloseAsync()
    {
        Closed = true;
        if (OnClose is not null) await OnClose();
    }
}

internal sealed class Logs : ILogger
{
    public List<(LogLevel Level, string Message)> Entries { get; } = [];

    public IDisposable? BeginScope<TState>(TState state) where TState : notnull => null;

    public bool IsEnabled(LogLevel logLevel) => true;

    public void Log<TState>(LogLevel logLevel, EventId eventId, TState state, Exception? exception, Func<TState, Exception?, string> formatter)
    {
        lock (Entries) Entries.Add((logLevel, formatter(state, exception)));
    }

    public int Count(string part)
    {
        lock (Entries) return Entries.Count(e => e.Message.Contains(part, StringComparison.Ordinal));
    }
}

/// <summary>A provider behind an instance of the API of its own, with everything it emits.</summary>
internal sealed class Bound : IAsyncDisposable
{
    public required Api Api { get; init; }
    public required FeatureClient Client { get; init; }
    public required BiatecFeatureProvider Provider { get; init; }
    public Task Ready { get; private set; } = Task.CompletedTask;
    public List<ProviderEventPayload> Events { get; } = [];

    public static Bound To(BiatecFeatureProvider provider)
    {
        var api = OpenFeature.Isolated.OpenFeatureFactory.CreateIsolated();
        var bound = new Bound { Api = api, Client = api.GetClient(), Provider = provider };
        foreach (var type in System.Enum.GetValues<ProviderEventTypes>())
        {
            api.AddHandler(type, details =>
            {
                lock (bound.Events) bound.Events.Add(details!);
            });
        }

        bound.Ready = api.SetProviderAsync(provider);
        return bound;
    }

    public int Count(ProviderEventTypes type)
    {
        lock (Events) return Events.Count(e => e.Type == type);
    }

    public async ValueTask DisposeAsync() => await Api.ShutdownAsync();
}

internal static class Make
{
    public static BiatecFeatureOptions Options(Action<BiatecFeatureOptions>? configure = null)
    {
        var options = new BiatecFeatureOptions { Address = "edge:8013", Key = "k", ConnectTimeout = TimeSpan.FromSeconds(5) };
        configure?.Invoke(options);
        return options;
    }

    /// <summary>A provider that is initialized by hand with the document, and its source.</summary>
    public static async Task<(BiatecFeatureProvider Provider, FakeSource Source)> Ready(
        Action<BiatecFeatureOptions>? configure = null, BiatecFeatureParts? parts = null, string? document = null)
    {
        var source = new FakeSource { OnWatch = l => l.Snapshot(new FlagSnapshot(document ?? Flag.Document())) };
        var provider = new BiatecFeatureProvider(Options(configure), new BiatecFeatureParts
        {
            Source = source,
            Store = parts?.Store,
            Time = parts?.Time,
            Collector = parts?.Collector,
        });
        await provider.InitializeAsync(EvaluationContext.Empty);
        return (provider, source);
    }

    public static EvaluationContext Context(string? targetingKey = null, params (string, Value)[] members)
    {
        var builder = EvaluationContext.Builder();
        if (targetingKey is not null) builder.SetTargetingKey(targetingKey);
        foreach (var (name, value) in members) builder.Set(name, value);
        return builder.Build();
    }
}
