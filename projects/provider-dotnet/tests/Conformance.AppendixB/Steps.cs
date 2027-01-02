using System.Collections.Immutable;
using System.Globalization;
using System.Text.Json;
using System.Text.Json.Nodes;
using Biatec.Feature.Provider;

namespace Conformance;

// The Gherkin suites of Appendix B of the OpenFeature specification, through the .NET SDK and the Biatec
// provider, against an edge that speaks the sync protocol.
internal static class Edges
{
    public static FakeEdge Stable = null!;
    public static FakeEdge Refusing = null!;
    public static FakeEdge Silent = null!;

    // The flags of the suite say targeting in CEL. These are the same rules in the language of flagd.
    private const string Macrosoft = """{"==":[{"var":"email"},"ballmer@macrosoft.com"]}""";

    private static readonly Dictionary<string, string> Cel = new()
    {
        ["email == 'ballmer@macrosoft.com' ? 'zero' : ''"] = "{\"if\":[" + Macrosoft + ",\"zero\",null]}",
        ["!customer && email == 'ballmer@macrosoft.com' && age > 10 ? 'internal' : ''"] =
            "{\"if\":[{\"and\":[{\"!\":[{\"var\":\"customer\"}]}," + Macrosoft + ",{\">\":[{\"var\":\"age\"},10]}]},\"internal\",null]}",
    };

    public static string Flags()
    {
        var flags = new JsonObject();
        foreach (var (key, node) in JsonNode.Parse(Specification.Read("gherkin/test-flags.json"))!.AsObject())
        {
            var source = node!.AsObject();
            var flag = new JsonObject
            {
                ["state"] = source["disabled"]?.GetValue<bool>() == true ? "DISABLED" : "ENABLED",
                ["variants"] = source["variants"]!.DeepClone(),
            };
            if (source["defaultVariant"] is { } fallback) flag["defaultVariant"] = fallback.DeepClone();
            if (source["contextEvaluator"]?.GetValue<string>() is { Length: > 0 } rule) flag["targeting"] = JsonNode.Parse(Cel[rule]);
            if (source["flagMetadata"] is { } metadata) flag["metadata"] = metadata.DeepClone();
            flags[key] = flag;
        }

        // Only the deprecated evaluation.feature asks for this one; it is the flag of flagd-testbed.
        flags["context-aware"] = JsonNode.Parse("""
            {"state":"ENABLED","variants":{"internal":"INTERNAL","external":"EXTERNAL"},"defaultVariant":"external",
             "targeting":{"if":[{"and":[{"==":[{"var":"fn"},"Sulisław"]},{"==":[{"var":"ln"},"Świętopełk"]},
               {"==":[{"var":"age"},29]},{"==":[{"var":"customer"},"false"]}]},"internal",null]}}
            """);
        return new JsonObject { ["flags"] = flags }.ToJsonString();
    }
}

/// <summary>Keeps the context that reaches the provider: after all before hooks.</summary>
internal sealed class Seen : Hook
{
    public EvaluationContext? Context { get; private set; }

    public override ValueTask FinallyAsync<T>(HookContext<T> context, FlagEvaluationDetails<T> evaluationDetails,
        IReadOnlyDictionary<string, object>? hints = null, CancellationToken cancellationToken = default)
    {
        Context = context.EvaluationContext;
        return default;
    }
}

internal sealed class Recorder(Dictionary<string, object?> calls, List<string> order, string name) : Hook
{
    private void Note(string stage, object? details)
    {
        order.Add($"{name}:{stage}");
        calls[stage] = details;
    }

    public override ValueTask<EvaluationContext> BeforeAsync<T>(HookContext<T> context, IReadOnlyDictionary<string, object>? hints = null, CancellationToken cancellationToken = default)
    {
        Note("before", null);
        return new(EvaluationContext.Empty);
    }

    public override ValueTask AfterAsync<T>(HookContext<T> context, FlagEvaluationDetails<T> details, IReadOnlyDictionary<string, object>? hints = null, CancellationToken cancellationToken = default)
    {
        Note("after", Details.Of(details));
        return default;
    }

    public override ValueTask ErrorAsync<T>(HookContext<T> context, Exception error, IReadOnlyDictionary<string, object>? hints = null, CancellationToken cancellationToken = default)
    {
        Note("error", error);
        return default;
    }

    public override ValueTask FinallyAsync<T>(HookContext<T> context, FlagEvaluationDetails<T> evaluationDetails, IReadOnlyDictionary<string, object>? hints = null, CancellationToken cancellationToken = default)
    {
        Note("finally", Details.Of(evaluationDetails));
        return default;
    }
}

internal sealed class BeforeContext(EvaluationContext values) : Hook
{
    public override ValueTask<EvaluationContext> BeforeAsync<T>(HookContext<T> context, IReadOnlyDictionary<string, object>? hints = null, CancellationToken cancellationToken = default) => new(values);
}

/// <summary>The evaluation details of any type.</summary>
internal sealed record Details(string FlagKey, object? Value, ErrorType ErrorType, string? Reason, string? Variant, ImmutableMetadata? Metadata)
{
    public static Details Of<T>(FlagEvaluationDetails<T> d) => new(d.FlagKey, d.Value, d.ErrorType, d.Reason, d.Variant, d.FlagMetadata);

    public string Code => ErrorType switch
    {
        ErrorType.None => "",
        ErrorType.ProviderNotReady => "PROVIDER_NOT_READY",
        ErrorType.FlagNotFound => "FLAG_NOT_FOUND",
        ErrorType.ParseError => "PARSE_ERROR",
        ErrorType.TypeMismatch => "TYPE_MISMATCH",
        ErrorType.ProviderFatal => "PROVIDER_FATAL",
        _ => "GENERAL",
    };
}

[Binding]
public sealed class Steps
{
    private Api _api = null!;
    private FeatureClient _client = null!;
    private readonly Seen _seen = new();
    private bool _cache;
    private (string Type, string Key, object? Fallback) _flag;
    private readonly Dictionary<string, Value> _context = new();
    private Details _details = null!;
    private object? _value;
    private object? _fallback;
    private Task? _pending;
    private List<KeyValuePair<string, Value>>? _original;
    private readonly Dictionary<string, object?> _calls = new();
    private readonly List<string> _order = new();
    private FlagEvaluationOptions? _options;
    private readonly Dictionary<string, Dictionary<string, Value>> _levels = new();
    private List<string> _precedence = [];

    [BeforeTestRun]
    public static async Task Start()
    {
        Edges.Stable = await FakeEdge.StartAsync(Edges.Flags());
        Edges.Refusing = await FakeEdge.StartAsync();
        Edges.Refusing.Refuse = Grpc.Core.StatusCode.Unauthenticated;
        Edges.Silent = await FakeEdge.StartAsync();
    }

    [AfterTestRun]
    public static async Task Stop()
    {
        foreach (var edge in new[] { Edges.Stable, Edges.Refusing, Edges.Silent }) await edge.StopAsync();
    }

    [BeforeScenario]
    public void Before() => _api = OpenFeature.Isolated.OpenFeatureFactory.CreateIsolated();

    // The cache is an option, off by default: only the scenarios that ask for CACHED have it.
    [BeforeScenario("reason-codes-cached")]
    public void WithCache() => _cache = true;

    [AfterScenario]
    public async Task After() => await _api.ShutdownAsync();

    private async Task Use(FakeEdge edge, bool wait = true, Action<BiatecFeatureOptions>? configure = null)
    {
        var options = new BiatecFeatureOptions
        {
            Address = edge.Address,
            Key = "server-key",
            Backoff = TimeSpan.FromMilliseconds(50),
            MaxBackoff = TimeSpan.FromMilliseconds(200),
            Cache = _cache ? new EvaluationCacheOptions() : null,
        };
        configure?.Invoke(options);
        var ready = _api.SetProviderAsync(new BiatecFeatureProvider(options));
        if (wait) await ready;
        _client = _api.GetClient();
        _client.AddHooks(_seen);
    }

    [Given(@"^a stable provider(?: with retrievable context is registered)?$")]
    public Task Stable() => Use(Edges.Stable);

    // The edge accepts the stream and sends nothing.
    [Given(@"^a not ready provider$")]
    public Task NotReady() => Use(Edges.Silent, wait: false, o => o.ConnectTimeout = TimeSpan.FromMinutes(1));

    [Given(@"^a error provider$")]
    public Task Failing() => Use(Edges.Refusing);

    [Given(@"^a stale provider$")]
    public async Task Stale()
    {
        var own = await FakeEdge.StartAsync(Edges.Flags());
        await Use(own);
        await own.StopAsync();
        await Wait.Until(() => _client.ProviderStatus == ProviderStatus.Stale);
    }

    // A key that no header can hold: the settings can never work, so the provider is FATAL.
    [Given(@"^a fatal provider$")]
    public Task Fatal() => Use(Edges.Stable, configure: o => o.Key = "a\nkey");

    [Then(@"^the provider status should be ""(.*)""$")]
    public void Status(string status) =>
        Assert.Equal(status.Replace("_", ""), _client.ProviderStatus.ToString(), ignoreCase: true);

    // ---- typed flags, detailed evaluation

    private static object? Typed(string type, string text)
    {
        var plain = text.Replace("\\\"", "\"");
        return type.ToLowerInvariant() switch
        {
            "boolean" => plain == "true",
            "integer" => int.Parse(plain, CultureInfo.InvariantCulture),
            "float" => double.Parse(plain, CultureInfo.InvariantCulture),
            "object" => Json(plain),
            _ => plain,
        };
    }

    private static Value Json(string text)
    {
        using var json = JsonDocument.Parse(text);
        return JsonText.ToValue(json.RootElement);
    }

    private static Value ContextValue(string type, string text) => Typed(type, text) switch
    {
        bool b => new Value(b),
        int i => new Value(i),
        double d => new Value(d),
        Value v => v,
        var other => new Value((string)other!),
    };

    [Given(@"^an? (\w+)-flag with key ""(.*)"" and a fallback value ""(.*)""$")]
    public void AFlag(string type, string key, string fallback) => _flag = (type, key, Typed(type, fallback));

    [Given(@"^a context containing a key ""(.*)"", with type ""(.*)"" and with value ""(.*)""$")]
    public void ContextKey(string key, string type, string value) => _context[key] = ContextValue(type, value);

    [Given(@"^a context containing a key ""(.*)"" with null value$")]
    public void ContextNull(string key) => _context[key] = new Value();

    [Given(@"^an evaluation context with modifiable data$")]
    public void Modifiable()
    {
        _context["email"] = new Value("someone@example.com");
        _context["nested"] = new Value(new Structure(new Dictionary<string, Value> { ["a"] = new Value(1.0) }));
        _original = [.. _context];
    }

    private EvaluationContext Context() => Build(_context);

    private static EvaluationContext Build(Dictionary<string, Value> values)
    {
        var builder = EvaluationContext.Builder();
        foreach (var (name, value) in values) builder.Set(name, value);
        return builder.Build();
    }

    private async Task<Details> Evaluate(string type, string key, object? fallback, FlagEvaluationOptions? options = null) =>
        type.ToLowerInvariant() switch
        {
            "boolean" => Details.Of(await _client.GetBooleanDetailsAsync(key, (bool)fallback!, Context(), options)),
            "integer" => Details.Of(await _client.GetIntegerDetailsAsync(key, (int)fallback!, Context(), options)),
            "float" => Details.Of(await _client.GetDoubleDetailsAsync(key, (double)fallback!, Context(), options)),
            "object" => Details.Of(await _client.GetObjectDetailsAsync(key, (Value?)fallback ?? new Value(), Context(), options)),
            _ => Details.Of(await _client.GetStringDetailsAsync(key, (string)fallback!, Context(), options)),
        };

    [When(@"^the flag was evaluated with details$")]
    public async Task Evaluated() => _details = await Evaluate(_flag.Type, _flag.Key, _flag.Fallback, _options);

    [When(@"^the flag was evaluated with details asynchronously$")]
    public void EvaluatedAsynchronously() => _pending = Evaluated();

    [Then(@"^the evaluation should complete without blocking$")]
    public async Task Completes()
    {
        await _pending!.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.NotNull(_details);
    }

    private static void Same(object? expected, object? actual)
    {
        if (expected is Value value) Assert.Equal(value, (Value)actual!);
        else Assert.Equal(expected, actual);
    }

    [Then(@"^the resolved details value should be ""(.*)""$")]
    public void Value_(string value) => Same(Typed(_flag.Type, value), _details.Value);

    [Then(@"^the reason should be ""(.*)""$")]
    public void ReasonIs(string reason) => Assert.Equal(reason, _details.Reason);

    [Then(@"^the error-code should be ""(.*)""$")]
    public void Code(string code) => Assert.Equal(code, _details.Code);

    [Then(@"^the variant should be ""([^""]*)""$")]
    public void Variant(string variant) => Assert.Equal(variant, _details.Variant ?? "");

    [Then(@"^the flag key should be ""(.*)""$")]
    public void Key(string key) => Assert.Equal(key, _details.FlagKey);

    [Then(@"^the resolved metadata is empty$")]
    public void NoMetadata() => Assert.Equal(0, _details.Metadata?.Count ?? 0);

    [Then(@"^the resolved metadata should contain$")]
    public void Metadata_(Table table)
    {
        foreach (var row in table.Rows)
        {
            var (key, value) = (row["key"], row["value"]);
            var metadata = _details.Metadata!;
            switch (row["metadata_type"].ToLowerInvariant())
            {
                case "boolean": Assert.Equal(value == "true", metadata.GetBool(key)); break;
                case "integer": Assert.Equal(int.Parse(value, CultureInfo.InvariantCulture), metadata.GetInt(key)); break;
                case "float": Assert.Equal(double.Parse(value, CultureInfo.InvariantCulture), metadata.GetDouble(key)); break;
                default: Assert.Equal(value, metadata.GetString(key)); break;
            }
        }
    }

    [Then(@"^the original evaluation context should remain unmodified$")]
    public void Unmodified() => Assert.Equal(_original, _context.ToList());

    [Then(@"^the evaluation details should be immutable$")]
    public void Immutable() =>
        Assert.All(typeof(FlagEvaluationDetails<bool>).GetProperties(), p => Assert.False(p.SetMethod?.IsPublic ?? false, p.Name));

    // ---- hooks

    [Given(@"^evaluation options containing specific hooks$")]
    public void Options() => _options = new FlagEvaluationOptions(ImmutableList.Create<Hook>(
        new Recorder(_calls, _order, "first"), new Recorder(new(), _order, "second")));

    [When(@"^the flag was evaluated with details using the evaluation options$")]
    public Task WithOptions() => Evaluated();

    [Then(@"^the specified hooks should execute during evaluation$")]
    public void Executed()
    {
        Assert.Contains("first:before", _order);
        Assert.Contains("second:before", _order);
    }

    [Then(@"^the hook order should be maintained$")]
    public void Order() => Assert.Equal(
        ["first:before", "second:before", "second:after", "first:after", "second:finally", "first:finally"], _order);

    [Given(@"^a client with added hook$")]
    public void ClientHook() => _client.AddHooks(new Recorder(_calls, _order, "client"));

    [Then(@"^the ""(.*)"" hook should have been executed$")]
    public void Ran(string stage) => Assert.True(_calls.ContainsKey(stage), $"{stage} did not run");

    [Then(@"^the ""(.*)"" hooks should be called with evaluation details$")]
    public void CalledWith(string stages, Table table)
    {
        foreach (var stage in stages.Split(", "))
        {
            var details = Assert.IsType<Details>(_calls.GetValueOrDefault(stage));
            foreach (var row in table.Rows)
            {
                var (key, value) = (row["key"], row["value"]);
                object? actual = key switch
                {
                    "flag_key" => details.FlagKey,
                    "value" => details.Value,
                    "variant" => string.IsNullOrEmpty(details.Variant) ? null : details.Variant,
                    "reason" => details.Reason,
                    _ => details.Code.Length == 0 ? null : details.Code,
                };
                Assert.Equal(value == "null" ? null : Typed(row["data_type"], value), actual);
            }
        }
    }

    // ---- the deprecated evaluation.feature

    [When(@"^an? (boolean|string|integer|float) flag with key ""(.*)"" is evaluated with default value ""?(.*?)""?$")]
    public async Task Plain(string type, string key, string fallback) =>
        _value = (await Evaluate(type, key, Typed(type, fallback))).Value;

    [Then(@"^the resolved (boolean|string|integer|float) value should be ""?(.*?)""?$")]
    public void PlainValue(string type, string value) => Same(Typed(type, value), _value);

    [When(@"^an object flag with key ""(.*)"" is evaluated with a null default value$")]
    public async Task PlainObject(string key) => _value = await _client.GetObjectValueAsync(key, new Value());

    private static void Contains(Value actual, string a, string b, string c, string show, string title, string page)
    {
        var members = actual.AsStructure!;
        Assert.Equal(show == "true", members[a].AsBoolean);
        Assert.Equal(title, members[b].AsString);
        Assert.Equal(int.Parse(page, CultureInfo.InvariantCulture), members[c].AsInteger);
    }

    [Then(@"^the resolved object value should be contain fields ""(\w+)"", ""(\w+)"", and ""(\w+)"", with values ""(.*)"", ""(.*)"" and (\d+), respectively$")]
    public void ObjectFields(string a, string b, string c, string show, string title, string page) => Contains((Value)_value!, a, b, c, show, title, page);

    [When(@"^an? (boolean|string|integer|float) flag with key ""(.*)"" is evaluated with details and default value ""?(.*?)""?$")]
    public async Task Detailed(string type, string key, string fallback)
    {
        _flag = (type, key, Typed(type, fallback));
        _details = await Evaluate(type, key, _flag.Fallback);
    }

    [Then(@"^the resolved (boolean|string|integer|float) details value should be ""?(.*?)""?, the variant should be ""(.*)"", and the reason should be ""(.*)""$")]
    public void DetailedValue(string type, string value, string variant, string reason)
    {
        Same(Typed(type, value), _details.Value);
        Assert.Equal((variant, reason), (_details.Variant, _details.Reason));
    }

    [When(@"^an object flag with key ""(.*)"" is evaluated with details and a null default value$")]
    public async Task DetailedObject(string key) => _details = await Evaluate("object", key, null);

    [Then(@"^the resolved object details value should be contain fields ""(\w+)"", ""(\w+)"", and ""(\w+)"", with values ""(.*)"", ""(.*)"" and (\d+), respectively$")]
    public void DetailedFields(string a, string b, string c, string show, string title, string page) => Contains((Value)_details.Value!, a, b, c, show, title, page);

    [Then(@"^the variant should be ""(.*)"", and the reason should be ""(.*)""$")]
    public void VariantAndReason(string variant, string reason) => Assert.Equal((variant, reason), (_details.Variant, _details.Reason));

    [When(@"^context contains keys ""fn"", ""ln"", ""age"", ""customer"" with values ""(.*)"", ""(.*)"", (\d+), ""(.*)""$")]
    public void Keys(string fn, string ln, int age, string customer)
    {
        _context["fn"] = new Value(fn);
        _context["ln"] = new Value(ln);
        _context["age"] = new Value(age);
        _context["customer"] = new Value(customer);
    }

    [When(@"^a flag with key ""(.*)"" is evaluated with default value ""(.*)""$")]
    public async Task Aware(string key, string fallback)
    {
        _flag = ("string", key, fallback);
        _value = (await Evaluate("string", key, fallback)).Value;
    }

    [Then(@"^the resolved string response should be ""(.*)""$")]
    public void Response(string value) => Assert.Equal(value, _value);

    [Then(@"^the resolved flag value is ""(.*)"" when the context is empty$")]
    public async Task EmptyContext(string value) =>
        Assert.Equal(value, await _client.GetStringValueAsync(_flag.Key, (string)_flag.Fallback!, EvaluationContext.Empty));

    [When(@"^a non-existent string flag with key ""(.*)"" is evaluated with details and a fallback value ""(.*)""$")]
    public async Task Missing(string key, string fallback)
    {
        _fallback = fallback;
        _details = await Evaluate("string", key, fallback);
    }

    [When(@"^a string flag with key ""(.*)"" is evaluated as an integer, with details and a fallback value (\d+)$")]
    public async Task Mistyped(string key, int fallback)
    {
        _fallback = fallback;
        _details = await Evaluate("integer", key, fallback);
    }

    [Then(@"^the default (string|integer) value should be returned$")]
    public void Default(string kind) => Assert.Equal(_fallback, _details.Value);

    [Then(@"^the reason should indicate an error and the error code should indicate .* with ""(.*)""$")]
    public void Error(string code) => Assert.Equal(("ERROR", code), (_details.Reason, _details.Code));

    // ---- context merging

    [Given(@"^A table with levels of increasing precedence$")]
    public void Precedence(Table table) =>
        // The table has no header: the first row is a level as well.
        _precedence = [.. table.Header, .. table.Rows.Select(r => r[0])];

    private void Add(string level, string key, string value)
    {
        if (!_levels.TryGetValue(level, out var values)) _levels[level] = values = new();
        values[key] = new Value(value);
    }

    [Given(@"^A context entry with key ""(.*)"" and value ""(.*)"" is added to the ""(.*)"" level$")]
    public void Entry(string key, string value, string level) => Add(level, key, value);

    [Given(@"^Context entries for each level from API level down to the ""(.*)"" level, with key ""(.*)"" and value ""(.*)""$")]
    public void Entries(string level, string key, string value)
    {
        // The value of each level is its name.
        foreach (var each in _precedence.Take(_precedence.IndexOf(level) + 1)) Add(each, key, each);
    }

    [When(@"^Some flag was evaluated$")]
    public async Task SomeFlag()
    {
        _api.SetTransactionContextPropagator(new AsyncLocalTransactionContextPropagator());
        if (_levels.TryGetValue("API", out var api)) _api.SetContext(Build(api));
        if (_levels.TryGetValue("Client", out var client)) _client.SetContext(Build(client));
        if (_levels.TryGetValue("Transaction", out var transaction)) _api.SetTransactionContext(Build(transaction));
        if (_levels.TryGetValue("Before Hooks", out var before)) _client.AddHooks(new BeforeContext(Build(before)));
        var invocation = _levels.TryGetValue("Invocation", out var values) ? Build(values) : EvaluationContext.Empty;
        await _client.GetBooleanValueAsync("boolean-flag", false, invocation);
    }

    [Then(@"^The merged context contains an entry with key ""(.*)"" and value ""(.*)""$")]
    public void Merged(string key, string value) => Assert.Equal(value, _seen.Context!.GetValue(key).AsString);
}
