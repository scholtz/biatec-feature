using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using System.Text.Json.Nodes;
using Biatec.Feature.Provider;

namespace Conformance;

// The provider conformance suite of the specification (assets/provider-tck), which is experimental and newer
// than version 0.9.0. It checks the provider against a backend: here an edge that serves the canonical flags
// over the sync protocol, and that can be lost and changed.
[Binding]
public sealed class Steps
{
    private static FakeEdge _edge = null!;
    private static string _gone = "";

    private Api _api = null!;
    private FeatureClient _client = null!;
    private BiatecFeatureProvider _provider = null!;
    private (string Type, string Key, string Fallback) _flag;
    private string? _targetingKey;
    private (object? Value, string? Variant, string? Reason, ErrorType ErrorType, string? Message) _details;
    private object? _remembered;
    private readonly Dictionary<string, List<ProviderEventPayload>> _events = new();
    private readonly List<Exception> _thrown = [];
    private TimeSpan _shutdown;

    private static string Canonical() =>
        new JsonObject { ["flags"] = JsonNode.Parse(Specification.Read("provider-tck/flags/canonical-flags.json"))!["flags"]!.DeepClone() }.ToJsonString();

    [BeforeTestRun]
    public static async Task Start()
    {
        _edge = await FakeEdge.StartAsync(Canonical());
        // A port on which nothing listens.
        var gone = await FakeEdge.StartAsync();
        _gone = gone.Address;
        await gone.StopAsync();
    }

    [AfterTestRun]
    public static Task Stop() => _edge.StopAsync();

    [BeforeScenario]
    public async Task Before()
    {
        _edge.Flags = Canonical();
        if (!_edge.Running) await _edge.RestartAsync();
        _api = OpenFeature.Isolated.OpenFeatureFactory.CreateIsolated();
        _client = _api.GetClient("suite");
    }

    // The integer accessor of the .NET SDK is 32 bits wide (an int): 2^53 - 1 cannot be asked for.
    [BeforeScenario("large-integers")]
    public static void NoSuchAccessor(Reqnroll.UnitTestProvider.IUnitTestRuntimeProvider runtime) =>
        runtime.TestIgnore("the integer accessor of the .NET SDK is 32 bits wide");

    [AfterScenario]
    public async Task After() => await _api.ShutdownAsync();

    private async Task Use(string address, TimeSpan connectTimeout)
    {
        _provider = new BiatecFeatureProvider(new BiatecFeatureOptions
        {
            Address = address,
            Key = "server-key",
            ConnectTimeout = connectTimeout,
            Backoff = TimeSpan.FromMilliseconds(50),
            MaxBackoff = TimeSpan.FromMilliseconds(200),
        });
        await _api.SetProviderAsync("suite", _provider);
    }

    [Given(@"^a stable provider$")]
    public Task Stable() => Use(_edge.Address, TimeSpan.FromSeconds(5));

    [Given(@"^a unavailable provider$")]
    public Task Unavailable() => Use(_gone, TimeSpan.FromMilliseconds(500));

    // ---- events

    private static ProviderEventTypes Kind(string kind) => kind switch
    {
        "ready" => ProviderEventTypes.ProviderReady,
        "stale" => ProviderEventTypes.ProviderStale,
        "error" => ProviderEventTypes.ProviderError,
        _ => ProviderEventTypes.ProviderConfigurationChanged,
    };

    private int Count(string kind)
    {
        lock (_events) return _events.GetValueOrDefault(kind)?.Count ?? 0;
    }

    [Given(@"^an? (ready|stale|error|change) event handler$")]
    public void Handler(string kind) => _client.AddHandler(Kind(kind), details =>
    {
        lock (_events)
        {
            if (!_events.TryGetValue(kind, out var seen)) _events[kind] = seen = [];
            seen.Add(details!);
        }
    });

    [Then(@"^the (ready|stale|error|change) event handler should have been executed$")]
    public Task Executed(string kind) => Wait.Until(() => Count(kind) > 0, 5000);

    [Then(@"^the (ready|stale|error|change) event handler should have been executed within (\d+)ms$")]
    public Task ExecutedWithin(string kind, int ms) => Wait.Until(() => Count(kind) > 0, ms);

    [When(@"^a ready event was fired$")]
    public async Task ReadyFired()
    {
        await Wait.Until(() => Count("ready") > 0);
        // The provider and the SDK emit one each.
        await Task.Delay(100);
        lock (_events) _events["ready"].Clear();
    }

    [When(@"^the connection is lost$")]
    public Task Lost() => _edge.StopAsync();

    [When(@"^the connection is restored$")]
    public async Task Restored()
    {
        lock (_events) _events.Remove("ready");
        await _edge.RestartAsync();
    }

    [Then(@"^the client should be in (\w+) state$")]
    public Task State(string state) =>
        Wait.Until(() => string.Equals(_client.ProviderStatus.ToString(), state, StringComparison.OrdinalIgnoreCase));

    [When(@"^the flag was modified$")]
    public void Modified()
    {
        var document = JsonNode.Parse(Canonical())!;
        var flag = document["flags"]!["changing-flag"]!.AsObject();
        var current = flag["defaultVariant"]!.GetValue<string>();
        flag["defaultVariant"] = flag["variants"]!.AsObject().Select(v => v.Key).First(v => v != current);
        _edge.Change(document.ToJsonString());
    }

    [Then(@"^the flag should be part of the event payload$")]
    public void InPayload()
    {
        lock (_events) Assert.Contains(_flag.Key, _events["change"][^1].FlagsChanged!);
    }

    // ---- evaluation

    private static object Typed(string type, string text) => type switch
    {
        "Boolean" => text == "true",
        "Integer" => int.Parse(text, CultureInfo.InvariantCulture),
        "Float" => double.Parse(text, CultureInfo.InvariantCulture),
        "Object" => Json(text),
        _ => text,
    };

    private static Value Json(string text)
    {
        using var json = JsonDocument.Parse(text.Replace("\\\"", "\""));
        return JsonText.ToValue(json.RootElement);
    }

    [Given(@"^an? (\w+)-flag with key ""(.*)"" and a default value ""(.*)""$")]
    public void AFlag(string type, string key, string fallback) => _flag = (type, key, fallback);

    [Given(@"^a context containing a targeting key with value ""(.*)""$")]
    public void TargetingKey(string value) => _targetingKey = value;

    private static (object?, string?, string?, ErrorType, string?) Of<T>(FlagEvaluationDetails<T> d) =>
        (d.Value, d.Variant, d.Reason, d.ErrorType, d.ErrorMessage);

    [When(@"^the flag was evaluated with details$")]
    public async Task Evaluated()
    {
        var (type, key, fallback) = _flag;
        var builder = EvaluationContext.Builder();
        if (_targetingKey is not null) builder.SetTargetingKey(_targetingKey);
        var context = builder.Build();
        try
        {
            _details = type switch
            {
                "Boolean" => Of(await _client.GetBooleanDetailsAsync(key, (bool)Typed(type, fallback), context)),
                "Integer" => Of(await _client.GetIntegerDetailsAsync(key, (int)Typed(type, fallback), context)),
                "Float" => Of(await _client.GetDoubleDetailsAsync(key, (double)Typed(type, fallback), context)),
                "Object" => Of(await _client.GetObjectDetailsAsync(key, (Value)Typed(type, fallback), context)),
                _ => Of(await _client.GetStringDetailsAsync(key, fallback, context)),
            };
        }
        catch (Exception error)
        {
            _thrown.Add(error);
        }
    }

    [When(@"^the resolved value is remembered$")]
    public void Remember() => _remembered = _details.Value;

    [Then(@"^the resolved details value should have changed$")]
    public void Changed() => Assert.NotEqual(_remembered, _details.Value);

    [Then(@"^the resolved details value should be ""(.*)""$")]
    public void ValueIs(string value)
    {
        var expected = Typed(_flag.Type, value);
        if (expected is Value structured) Assert.Equal(structured, (Value)_details.Value!);
        else Assert.Equal(expected, _details.Value);
    }

    [Then(@"^the resolved object value should contain$")]
    public void ObjectContains(Table table)
    {
        var members = ((Value)_details.Value!).AsStructure!;
        foreach (var row in table.Rows)
        {
            var value = members[row["key"]];
            var expected = Typed(row["type"], row["value"]);
            Assert.Equal(expected, expected switch { bool => value.AsBoolean, int => value.AsInteger, double => value.AsDouble, _ => (object?)value.AsString });
        }
    }

    [Then(@"^the variant should be ""(.*)""$")]
    public void Variant(string variant) => Assert.Equal(variant, _details.Variant ?? "");

    [Then(@"^the reason should be ""(.*)""$")]
    public void ReasonIs(string reason) => Assert.Equal(reason, _details.Reason);

    [Then(@"^the error-code should be ""(.*)""$")]
    public void Code(string code) => Assert.Equal(code.Replace("_", ""), _details.ErrorType == ErrorType.None ? "" : _details.ErrorType.ToString(), ignoreCase: true);

    [Then(@"^the error message should be empty$")]
    public void NoMessage() => Assert.Equal("", _details.Message ?? "");

    [Then(@"^no exception should have been thrown$")]
    public void NothingThrown() => Assert.Empty(_thrown);

    // ---- lifecycle and metadata

    [When(@"^the provider is shut down$")]
    public async Task ShutDown()
    {
        var started = Stopwatch.GetTimestamp();
        try
        {
            await _provider.ShutdownAsync();
        }
        catch (Exception error)
        {
            _thrown.Add(error);
        }

        _shutdown = Stopwatch.GetElapsedTime(started);
    }

    [When(@"^the provider is initialized again$")]
    public Task InitializedAgain() => _provider.InitializeAsync(EvaluationContext.Empty);

    [Then(@"^the shutdown should have completed within (\d+)ms$")]
    public void Prompt(int ms) => Assert.True(_shutdown.TotalMilliseconds <= ms, $"{_shutdown.TotalMilliseconds} ms");

    [Then(@"^the provider metadata name should not be empty$")]
    public void Name() => Assert.NotEmpty(_provider.GetMetadata().Name!);
}
