using System.Text;
using System.Text.Json;
using System.Text.Json.Nodes;

namespace Biatec.Feature.Provider.Tests;

public class EngineTests
{
    private static JsonDocument Vectors(string name) =>
        JsonDocument.Parse(File.ReadAllText(Path.Combine(AppContext.BaseDirectory, name)), new JsonDocumentOptions { MaxDepth = 1000 });

    // JSON with numbers by their value.
    private static bool Same(JsonNode? a, JsonNode? b) => (a, b) switch
    {
        (null, null) => true,
        (JsonObject x, JsonObject y) => x.Count == y.Count && x.All(m => y.ContainsKey(m.Key) && Same(m.Value, y[m.Key])),
        (JsonArray x, JsonArray y) => x.Count == y.Count && x.Zip(y).All(p => Same(p.First, p.Second)),
        (JsonValue x, JsonValue y) when x.GetValueKind() == JsonValueKind.Number && y.GetValueKind() == JsonValueKind.Number =>
            double.Parse(x.ToJsonString(), System.Globalization.CultureInfo.InvariantCulture)
                == double.Parse(y.ToJsonString(), System.Globalization.CultureInfo.InvariantCulture),
        (JsonValue x, JsonValue y) => x.ToJsonString() == y.ToJsonString() || x.ToString() == y.ToString() && x.GetValueKind() == y.GetValueKind(),
        _ => false,
    };

    private static JsonNode Comparable(byte[] answer)
    {
        var node = JsonNode.Parse(answer, documentOptions: new JsonDocumentOptions { MaxDepth = 1000 })!.AsObject();
        node.Remove("errorMessage");
        if (node["error"] is JsonObject error) return new JsonObject { ["error"] = error["code"]!.GetValue<string>() };
        if (node["invalid"] is JsonObject invalid)
        {
            node["invalid"] = new JsonArray([.. invalid.Select(m => m.Key).Order(StringComparer.Ordinal).Select(k => (JsonNode)k!)]);
        }

        return node;
    }

    [Fact]
    public void Runs_the_shared_vectors_of_the_module()
    {
        using var vectors = Vectors("vectors.json");
        var cases = 0;
        foreach (var suite in vectors.RootElement.GetProperty("suites").EnumerateArray())
        {
            using var engine = new EngineInstance();
            var index = 0;
            foreach (var step in suite.GetProperty("steps").EnumerateArray())
            {
                byte[] Text(string name) => Encoding.UTF8.GetBytes(step.GetProperty(name).GetString()!);
                byte[] Raw(string name) => Encoding.UTF8.GetBytes(step.GetProperty(name).GetRawText());
                byte[] answer;
                if (step.TryGetProperty("load", out _)) answer = engine.Load(Raw("load"));
                else if (step.TryGetProperty("loadText", out _)) answer = engine.Load(Text("loadText"));
                else if (step.TryGetProperty("evaluate", out _)) answer = engine.Evaluate(Raw("evaluate"));
                else if (step.TryGetProperty("evaluateText", out _)) answer = engine.Evaluate(Text("evaluateText"));
                else throw new InvalidOperationException("a step of another kind");

                var actual = Comparable(answer);
                var expected = JsonNode.Parse(step.GetProperty("expect").GetRawText(), documentOptions: new JsonDocumentOptions { MaxDepth = 1000 });
                Assert.True(Same(expected, actual), $"{suite.GetProperty("name")} #{index}: expected {expected?.ToJsonString()}, got {actual.ToJsonString()}");
                index++;
                cases++;
            }
        }

        Assert.True(cases > 50, $"only {cases} steps");
    }

    [Fact]
    public async Task The_reasons_are_those_of_the_engine_of_the_edge()
    {
        using var vectors = Vectors("reasons-vectors.json");
        var definition = vectors.RootElement.GetProperty("definition");
        var (provider, _) = await Make.Ready(document: definition.GetRawText());
        var covered = new HashSet<string>();
        foreach (var @case in vectors.RootElement.GetProperty("cases").EnumerateArray())
        {
            var key = @case.GetProperty("flag").GetString()!;
            covered.Add(key);
            var context = JsonText.ToStructure(@case.GetProperty("context"));
            var builder = EvaluationContext.Builder();
            foreach (var (name, value) in context) builder.Set(name, value);
            var details = await provider.ResolveStringValueAsync(key, "code", builder.Build());
            var expect = @case.GetProperty("expect");
            var label = $"{key} {@case.GetProperty("context").GetRawText()}";
            Assert.True(expect.GetProperty("reason").GetString() == details.Reason, $"{label}: {details.Reason} {details.ErrorMessage}");
            Assert.True(expect.GetProperty("variant").GetString() == details.Variant, $"{label}: variant {details.Variant}");
            Assert.Equal(expect.GetProperty("value").GetString() ?? "code", details.Value);
        }

        Assert.All(definition.GetProperty("flags").EnumerateObject(), f => Assert.Contains(f.Name, covered));
        await provider.ShutdownAsync();
    }

    [Fact]
    public void A_text_that_cannot_be_used_keeps_the_flags_before()
    {
        using var engines = new FlagEngines(2);
        Assert.NotEmpty(engines.Load(Flag.Document(), null));
        Assert.Throws<InvalidDataException>(() => engines.Load("not json", null));
        Assert.Throws<InvalidDataException>(() => engines.Load("{}", null));
        Assert.Throws<EngineRefusedException>(() => engines.Load(new string(' ', 5 * 1024 * 1024), null));
        Assert.Equal(1, engines.Loaded!.Generation);
        Assert.Equal(["on"], engines.Load(Flag.Document(on: false), null));
        Assert.Equal(16, engines.Loaded.Version.Length);
    }

    [Fact]
    public async Task Many_evaluations_at_once_and_while_the_flags_change()
    {
        var (provider, source) = await Make.Ready(o => o.Engines = 3);
        using var stop = new CancellationTokenSource();
        var changes = Task.Run(() =>
        {
            for (var i = 0; !stop.IsCancellationRequested && i < 200; i++) source.Send(Flag.Document(i % 2 == 0));
        });
        await Task.WhenAll(Enumerable.Range(0, 12).Select(_ => Task.Run(async () =>
        {
            for (var i = 0; i < 100; i++)
            {
                var details = await provider.ResolveBooleanValueAsync("on", false);
                Assert.Equal(ErrorType.None, details.ErrorType);
                Assert.Equal(details.Value ? "yes" : "no", details.Variant);
            }
        })));
        await stop.CancelAsync();
        await changes;
        await provider.ShutdownAsync();
    }

    [Theory]
    [InlineData("""{"flags":{"a":{"targeting":{"==":[{"var":"x"},1]}}}}""", false)]
    [InlineData("""{"flags":{"a":{"targeting":{"var":"$flagd.flagKey"}}}}""", false)]
    [InlineData("""{"flags":{"a":{"targeting":{"var":["x","d"]}}}}""", false)]
    [InlineData("""{"flags":{"a":{"targeting":{"var":1}}}}""", false)]
    [InlineData("""{"flags":{"a":{"targeting":{"var":"$flagd.timestamp"}}}}""", true)]
    [InlineData("""{"flags":{"a":{"targeting":{"var":""}}}}""", true)]
    [InlineData("""{"flags":{"a":{"targeting":{"var":[]}}}}""", true)]
    [InlineData("""{"flags":{"a":{"targeting":{"var":null}}}}""", true)]
    [InlineData("""{"flags":{"a":{"targeting":{"var":{"cat":["$flagd",".timestamp"]}}}}}""", true)]
    [InlineData("""{"flags":{"a":{"targeting":{"var":["x",{"var":"$flagd.timestamp"}]}}}}""", true)]
    [InlineData("""{"flags":{"a":{"targeting":{"now":[]}}}}""", true)]
    [InlineData("""{"$evaluators":{"t":{"var":"$flagd.timestamp"}},"flags":{"a":{"targeting":{"if":[{"$ref":"t"},1]}}}}""", true)]
    [InlineData("""{"$evaluators":{"t":{"$ref":"t"}},"flags":{"a":{"targeting":{"if":[{"$ref":"t"},{"$ref":"none"}]}}}}""", false)]
    public void Knows_which_rules_may_read_the_time(string document, bool timed) =>
        Assert.Equal(timed, Targeting.TimeDependent(Encoding.UTF8.GetBytes(document))!.Contains("a"));

    [Fact]
    public void Rules_that_cannot_be_walked_are_taken_as_reading_the_time()
    {
        var deep = string.Concat(Enumerable.Repeat("{\"!\":", 600)) + "1" + new string('}', 600);
        Assert.Contains("a", Targeting.TimeDependent(Encoding.UTF8.GetBytes("{\"flags\":{\"a\":{\"targeting\":" + deep + "}}}"))!);
        Assert.Empty(Targeting.TimeDependent("[]"u8.ToArray())!);
    }

    [Fact]
    public void After_a_trap_nothing_is_loaded_until_the_last_flags_are_in_again()
    {
        using var engines = new FlagEngines(1);
        engines.Load(Flag.Document(), null);
        var given = new List<byte[]>();
        engines.BeforeLoad = _ => throw new InvalidOperationException("trap");
        Assert.Throws<InvalidOperationException>(() => engines.Load(Flag.Document(on: false), null));
        Assert.Throws<InvalidOperationException>(() => engines.Load(Flag.Document(on: false), null));
        var version = engines.Loaded!.Version;

        engines.BeforeLoad = given.Add;
        Assert.Equal(["on"], engines.Load(Flag.Document(on: false), null));
        Assert.Equal(2, given.Count);
        Assert.NotEqual(version, engines.Loaded!.Version);
    }

    [Fact]
    public void A_flag_that_cannot_be_walked_is_not_cached()
    {
        var timed = Targeting.TimeDependent(Encoding.UTF8.GetBytes(
            """{"flags":{"a":{"targeting":{"var":"\ud800"}},"c":{}}}"""))!;
        Assert.Equal(["a"], timed);
        Assert.Null(Targeting.TimeDependent("{"u8.ToArray()));
    }

    // Without remembering each evaluator, this would be 2^40 walks.
    [Fact(Timeout = 30_000)]
    public async Task Evaluators_that_use_each_other_twice_are_walked_once()
    {
        var evaluators = string.Join(',', Enumerable.Range(1, 40).Select(i =>
            $$$"""
            "e{{{i}}}":{"and":[{"$ref":"e{{{i - 1}}}"},{"$ref":"e{{{i - 1}}}"}]}
            """));
        var document = Encoding.UTF8.GetBytes(
            "{\"flags\":{\"a\":{\"targeting\":{\"$ref\":\"e40\"}}},\"$evaluators\":{\"e0\":true," + evaluators + "}}");
        Assert.Empty(await Task.Run(() => Targeting.TimeDependent(document)!));
    }

    [Theory]
    [InlineData(false)]
    [InlineData(true)]
    public async Task The_rules_are_walked_only_for_the_cache(bool cache)
    {
        using var engines = new FlagEngines(1);
        engines.Load(Flag.Document(), null);
        Assert.False(engines.Loaded!.Walked);

        var (provider, source) = await Make.Ready(o => o.Cache = cache ? new EvaluationCacheOptions() : null);
        await provider.ResolveBooleanValueAsync("on", false);
        Assert.Equal(cache, provider.Loaded!.Walked);
        await provider.ShutdownAsync();
    }
}
