namespace Biatec.Feature.Provider.Tests;

public class EvaluationTests
{
    [Fact]
    public async Task Types_are_kept_apart()
    {
        var (provider, _) = await Make.Ready();
        await using var bound = Bound.To(provider);
        await bound.Ready;
        var client = bound.Client;
        Assert.Equal("hello", await client.GetStringValueAsync("text", "x"));
        Assert.Equal(42, await client.GetIntegerValueAsync("whole", 1));
        Assert.Equal(2, await client.GetIntegerValueAsync("two", 1));
        Assert.Equal(42d, await client.GetDoubleValueAsync("whole", 1));
        Assert.Equal(0.5, await client.GetDoubleValueAsync("half", 1));
        Assert.Equal(5_000_000_000d, await client.GetDoubleValueAsync("big", 1));

        foreach (var (key, expected) in new[] { ("half", ErrorType.TypeMismatch), ("big", ErrorType.TypeMismatch), ("text", ErrorType.TypeMismatch) })
        {
            var mismatch = await client.GetIntegerDetailsAsync(key, 7);
            Assert.Equal((7, expected), (mismatch.Value, mismatch.ErrorType));
        }

        Assert.Equal(ErrorType.TypeMismatch, (await client.GetBooleanDetailsAsync("text", true)).ErrorType);
        Assert.Equal(ErrorType.TypeMismatch, (await client.GetStringDetailsAsync("on", "x")).ErrorType);
        var value = await client.GetObjectValueAsync("object", new Value("d"));
        Assert.Equal(1, value.AsStructure!["n"].AsInteger);
        Assert.True(value.AsStructure!["list"].AsList![1].IsNull);
        Assert.Equal(ErrorType.TypeMismatch, (await client.GetObjectDetailsAsync("list", new Value("d"))).ErrorType);

        var missing = await client.GetBooleanDetailsAsync("nothing", true);
        Assert.Equal((true, ErrorType.FlagNotFound, Reason.Error), (missing.Value, missing.ErrorType, missing.Reason));
        var off = await client.GetBooleanDetailsAsync("off", false);
        Assert.Equal((false, ErrorType.None, Reason.Disabled, null), (off.Value, off.ErrorType, off.Reason, off.Variant));
        Assert.Equal(ErrorType.ParseError, (await client.GetBooleanDetailsAsync("broken", false)).ErrorType);
        var huge = await client.GetBooleanDetailsAsync("on", false, Make.Context(null, ("x", new Value(new string('x', 5_000_000)))));
        Assert.Equal(ErrorType.General, huge.ErrorType);
    }

    [Fact]
    public async Task Flag_metadata_has_the_version_of_the_document()
    {
        var (provider, source) = await Make.Ready();
        var details = await provider.ResolveBooleanValueAsync("exposed", false);
        var metadata = details.FlagMetadata!;
        Assert.Equal("shop", metadata.GetString("flagSetId"));
        var hash = System.Security.Cryptography.SHA256.HashData(System.Text.Encoding.UTF8.GetBytes(Flag.Document()));
        Assert.Equal(Convert.ToHexStringLower(hash)[..16], metadata.GetString("version"));
        Assert.True(metadata.GetBool("biatecExposure"));
        Assert.Equal(1.5, metadata.GetDouble("score"));
        Assert.Equal(3, metadata.GetInt("count"));
        await provider.ShutdownAsync();
    }

    [Fact]
    public async Task The_context_of_the_edge_wins_and_dates_are_text()
    {
        var context = new Structure(new Dictionary<string, Value> { ["region"] = new Value("eu") });
        var source = new FakeSource { OnWatch = l => l.Snapshot(new FlagSnapshot(Flag.Document(), context)) };
        var provider = new BiatecFeatureProvider(Make.Options(), new BiatecFeatureParts { Source = source });
        await using var bound = Bound.To(provider);
        await bound.Ready;
        Assert.Equal("eu", await bound.Client.GetStringValueAsync("region", "x", Make.Context("u", ("region", new Value("us")))));
        foreach (var when in new[]
        {
            new DateTime(2027, 1, 2, 15, 4, 5, DateTimeKind.Utc),
            new DateTime(2027, 1, 2, 15, 4, 5, DateTimeKind.Unspecified),
            new DateTime(2027, 1, 2, 15, 4, 5, DateTimeKind.Utc).ToLocalTime(),
        })
        {
            Assert.True(await bound.Client.GetBooleanValueAsync("dated", false, Make.Context("u", ("when", new Value(when)))));
        }
    }

    [Fact]
    public async Task The_cache_answers_the_same_again_until_the_flags_change()
    {
        var (provider, source) = await Make.Ready(o => o.Cache = new EvaluationCacheOptions());
        var context = Make.Context("u", ("a", new Value(1.0)), ("list", new Value(new List<Value> { new(true) })));
        Assert.Equal(Reason.Static, (await provider.ResolveBooleanValueAsync("on", false, context)).Reason);
        var hit = await provider.ResolveBooleanValueAsync("on", false, context);
        Assert.Equal((true, Reason.Cached, "yes", "shop"), (hit.Value, hit.Reason, hit.Variant, hit.FlagMetadata!.GetString("flagSetId")));
        // Another context, type or flag is another entry.
        Assert.Equal(Reason.Static, (await provider.ResolveBooleanValueAsync("on", false, Make.Context("v"))).Reason);
        // Not cached: the time, errors, disabled flags.
        foreach (var key in new[] { "timed", "off", "nothing" })
        {
            await provider.ResolveBooleanValueAsync(key, false, context);
            Assert.NotEqual(Reason.Cached, (await provider.ResolveBooleanValueAsync(key, false, context)).Reason);
        }

        source.Send(Flag.Document(on: false));
        var after = await provider.ResolveBooleanValueAsync("on", true, context);
        Assert.Equal((false, Reason.Static), (after.Value, after.Reason));
        await provider.ShutdownAsync();
    }

    [Fact]
    public void Contexts_that_cannot_be_written_faithfully_are_not_cached()
    {
        static string? Key(EvaluationContext context) => EvaluationCache.Key(1, "boolean", "f", context);
        static Value Nested(int levels)
        {
            var value = new Value(1.0);
            for (var i = 0; i < levels; i++) value = new Value(new Structure(new Dictionary<string, Value> { ["a"] = value }));
            return value;
        }

        Assert.Equal(
            Key(Make.Context("u", ("b", new Value(1.0)), ("a", new Value()))),
            Key(Make.Context(null, ("a", new Value()), ("b", new Value(1.0)), ("targetingKey", new Value("u")))));
        var date = new DateTime(2027, 1, 1, 0, 0, 0, DateTimeKind.Utc);
        Assert.NotEqual(Key(Make.Context(null, ("a", new Value(date)))), Key(Make.Context(null, ("a", new Value(JsonText.Date(date))))));
        Assert.Null(Key(Make.Context(null, ("a", new Value(double.NaN)))));
        Assert.Null(Key(Make.Context(null, ("a", new Value(new string('x', 4100))))));
        Assert.Null(Key(Make.Context(null, ("a", new Value(new string('"', 2100))))));
        Assert.Null(Key(Make.Context(null, (new string('n', 4100), new Value(1.0)))));
        Assert.Null(Key(Make.Context(null, ("a", new Value(Enumerable.Repeat(new Value(), 5000).ToList())))));
        // 32 levels with the context itself, not 33.
        Assert.NotNull(Key(Make.Context(null, ("a", Nested(31)))));
        Assert.Null(Key(Make.Context(null, ("a", Nested(32)))));
    }

    [Fact]
    public void The_cache_drops_the_least_recently_used()
    {
        var cache = new EvaluationCache(2);
        cache.Set("a", 1);
        cache.Set("b", 2);
        Assert.True(cache.TryGet("a", out _));
        cache.Set("c", 3);
        Assert.False(cache.TryGet("b", out _));
        Assert.True(cache.TryGet("a", out var a));
        Assert.Equal(1, a);
        cache.Clear();
        Assert.False(cache.TryGet("a", out _));
        var none = new EvaluationCache(0);
        none.Set("a", 1);
        Assert.False(none.TryGet("a", out _));
    }
}
