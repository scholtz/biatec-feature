using System.Text;
using System.Text.Json;
using Biatec.Feature.Provider.Redis;
using Microsoft.Extensions.Logging.Abstractions;
using StackExchange.Redis;

namespace Biatec.Feature.Provider.Tests;

/// <summary>Runs when <c>REDIS_URL</c> names a server, as it does in CI.</summary>
public sealed class RedisFactAttribute : FactAttribute
{
    public static string? Server => Environment.GetEnvironmentVariable("REDIS_URL");

    public RedisFactAttribute()
    {
        if (string.IsNullOrEmpty(Server)) Skip = "REDIS_URL is not set";
    }
}

public class CopyTests
{
    private const string Address = "edge.example.com:8013";
    private const long SavedAt = 1798900000000;

    private sealed class Clock(long milliseconds) : TimeProvider
    {
        public override DateTimeOffset GetUtcNow() => DateTimeOffset.FromUnixTimeMilliseconds(milliseconds);
    }

    private sealed class MemoryRedis : IRedisCommands, IDisposable
    {
        public Dictionary<string, string> Values { get; } = [];
        public TimeSpan? Expiry { get; private set; }
        public bool Away { get; set; }
        public bool Hang { get; set; }
        public int Disposed { get; private set; }
        public object Identity { get; init; } = new();

        private async Task Reach()
        {
            if (Hang) await Task.Delay(Timeout.Infinite);
            if (Away) throw new IOException("away");
        }

        public async Task<string?> GetAsync(string key)
        {
            await Reach();
            return Values.GetValueOrDefault(key);
        }

        public async Task SetAsync(string key, string value, TimeSpan? expiry)
        {
            await Reach();
            Values[key] = value;
            Expiry = expiry;
        }

        public async Task DeleteAsync(string key)
        {
            await Reach();
            Values.Remove(key);
        }

        public void Dispose() => Disposed++;
    }

    public static TheoryData<string, string?, string, string?, string, string?, string, string, string> Golden => new()
    {
        {
            "shop", null, "server-key\n", """{"region":"eu"}""", """{"flags":{}}""", null,
            "37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7",
            """{"id":"37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7","flags":"{\"flags\":{}}","context":{"region":"eu"},"savedAt":1798900000000}""",
            "pixbWFzFzThokjynGDq82lhuNis/Ju7V4PgPzjRdxyQ="
        },
        {
            "shop", "ž obchod <&>", "\t server-<&>-key\u00a0\n", """{"city":"Košice"}""", """{"flags":{},"metadata":{"owner":"Žofia <&> /"}}""", "domain",
            "f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd",
            """{"id":"f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd","flags":"{\"flags\":{},\"metadata\":{\"owner\":\"Žofia <&> /\"}}","context":{"city":"Košice"},"savedAt":1798900000000}""",
            "aIyvz9kWEYf5RNOjbKWMpvy0Vtt3tPM5WbCnuYk3eII="
        },
    };

    [Theory]
    [MemberData(nameof(Golden))]
    public async Task The_golden_vectors_of_the_contract(string project, string? domain, string key, string? context, string flags, string? _, string id, string body, string mac)
    {
        Assert.Equal(id, CopyIdentity.Id(Address, project, key, domain));
        var snapshot = new FlagSnapshot(flags, context is null ? null : JsonText.ToStructure(JsonDocument.Parse(context).RootElement));
        var redis = new MemoryRedis();
        var copy = new RedisCopy(new RedisCopyOptions { Client = redis }, id, key, null, new Clock(SavedAt), NullLogger.Instance);
        await copy.WriteAsync(snapshot);
        var stored = JsonDocument.Parse(redis.Values[$"biatec:feature:copy:{id}"]).RootElement;
        Assert.Equal(1, stored.GetProperty("version").GetInt32());
        Assert.Equal(body, stored.GetProperty("body").GetString());
        Assert.Equal(mac, stored.GetProperty("mac").GetString());
        Assert.Equal(flags, (await copy.ReadAsync())!.Snapshot.Flags);

        var directory = Directory.CreateTempSubdirectory().FullName;
        var file = new DirectoryCopy(directory, id, new Clock(SavedAt));
        await file.WriteAsync(snapshot);
        Assert.Equal(Path.Combine(directory, $"{id[..24]}.json"), file.File);
        Assert.Equal("{\"version\":1," + body[1..], File.ReadAllText(file.File, Encoding.UTF8));
        var read = await file.ReadAsync();
        Assert.Equal((flags, SavedAt), (read!.Snapshot.Flags, read.SavedAt));
        Assert.Equal(context is null, read.Snapshot.Context is null);
        Directory.Delete(directory, true);
    }

    [Fact]
    public void Text_is_written_as_JSON_stringify_writes_it()
    {
        Assert.Equal("\"\\\"\\\\\\b\\t\\n\\f\\r\\u0001\\u001f/<>&\u2028\u007f😀\\ud800x\\udc00\"", JsonText.String("\"\\\b\t\n\f\r\u0001\u001f/<>&\u2028\u007f😀\ud800x\udc00"));
        Assert.Equal("\u0085x\u200b", JsonText.Trim("\ufeff\u3000\u0085x\u200b "));
    }

    [Fact]
    public async Task A_directory_copy_that_is_not_as_described_counts_as_none()
    {
        var directory = Path.Combine(Directory.CreateTempSubdirectory().FullName, "sub");
        var copy = new DirectoryCopy(directory, new string('a', 64), TimeProvider.System);
        await copy.ClearAsync();
        Assert.Null(await copy.ReadAsync());
        await copy.WriteAsync(new FlagSnapshot("{}"));
        if (!OperatingSystem.IsWindows())
        {
            Assert.Equal(UnixFileMode.UserRead | UnixFileMode.UserWrite, File.GetUnixFileMode(copy.File));
            Assert.Equal(UnixFileMode.UserRead | UnixFileMode.UserWrite | UnixFileMode.UserExecute, File.GetUnixFileMode(directory));
        }

        foreach (var content in new[]
        {
            "nonsense", "[]", """{"version":2}""", """{"version":1,"id":"other","flags":"{}","savedAt":1}""",
            $$"""{"version":1,"id":"{{new string('a', 64)}}","flags":1,"savedAt":1}""",
            $$"""{"version":1,"id":"{{new string('a', 64)}}","flags":"{}"}""",
        })
        {
            File.WriteAllText(copy.File, content);
            Assert.Null(await copy.ReadAsync());
        }

        Assert.Empty(Directory.GetFiles(directory, "*.tmp"));
        await copy.ClearAsync();
        Assert.False(File.Exists(copy.File));
        // A directory where the file should be: the write fails, and nothing is left behind.
        Directory.CreateDirectory(copy.File);
        await Assert.ThrowsAnyAsync<Exception>(() => copy.WriteAsync(new FlagSnapshot("{}")));
        Assert.Empty(Directory.GetFiles(directory, "*.tmp"));
        await copy.ClearAsync();
        Assert.Null(await copy.ReadAsync());
    }

    [Fact]
    public async Task A_deletion_that_failed_is_done_before_the_copy_is_read_again()
    {
        var redis = new MemoryRedis();
        var log = new Logs();
        RedisCopy Copy() => new(new RedisCopyOptions { Client = redis, Timeout = TimeSpan.FromMilliseconds(100) }, "id", "k", null, TimeProvider.System, log);
        var copy = Copy();
        await copy.WriteAsync(new FlagSnapshot("{}"));
        redis.Away = true;
        await copy.ClearAsync();
        Assert.Equal(1, log.Count("not deleted"));
        Assert.Null(await Copy().ReadAsync());
        redis.Away = false;
        // Another store of the same Redis knows of it.
        Assert.Null(await Copy().ReadAsync());
        Assert.Empty(redis.Values);

        redis.Hang = true;
        Assert.Null(await copy.ReadAsync());
        await Assert.ThrowsAsync<TimeoutException>(() => copy.WriteAsync(new FlagSnapshot("{}")));
    }

    [Theory]
    [InlineData("1e400")]
    [InlineData("1e300")]
    [InlineData("-5")]
    public void A_copy_with_an_impossible_time_is_no_copy(string savedAt)
    {
        using var json = System.Text.Json.JsonDocument.Parse("{\"id\":\"i\",\"flags\":\"{}\",\"savedAt\":" + savedAt + "}");
        Assert.Null(CopyContent.Read(json.RootElement, "i"));
    }

    [Theory]
    [InlineData(true)]
    [InlineData(false)]
    public async Task A_late_write_does_not_bring_a_deleted_copy_back(bool refused)
    {
        var redis = new LateRedis();
        var copy = new RedisCopy(new RedisCopyOptions { Client = redis, Timeout = TimeSpan.FromMilliseconds(50) }, "id", "k", null, TimeProvider.System, NullLogger.Instance);
        await Assert.ThrowsAsync<TimeoutException>(() => copy.WriteAsync(new FlagSnapshot("{}")));
        if (refused) await copy.ClearAsync();
        redis.Arrive.SetResult();
        await copy.DisposeAsync();
        Assert.Equal(refused, redis.Value is null);
        Assert.Equal(refused ? 2 : 0, redis.Deletes);
    }

    private sealed class LateRedis : IRedisCommands
    {
        public TaskCompletionSource Arrive { get; } = new();
        public string? Value { get; private set; }
        public int Deletes { get; private set; }
        public object Identity { get; } = new();

        public Task<string?> GetAsync(string key) => Task.FromResult(Value);

        public async Task SetAsync(string key, string value, TimeSpan? expiry)
        {
            await Arrive.Task;
            Value = value;
        }

        public Task DeleteAsync(string key)
        {
            Deletes++;
            Value = null;
            return Task.CompletedTask;
        }
    }

    [Fact]
    public async Task A_value_in_Redis_that_was_not_written_with_this_key_is_not_used()
    {
        var redis = new MemoryRedis();
        var log = new Logs();
        RedisCopy Copy(string key) => new(new RedisCopyOptions { Client = redis }, "id", key, TimeSpan.FromSeconds(90.0005), TimeProvider.System, log);
        await Copy("k").WriteAsync(new FlagSnapshot("{}"));
        Assert.Equal(TimeSpan.FromMilliseconds(90001), redis.Expiry);
        Assert.Null(await Copy("other").ReadAsync());
        Assert.Equal(1, log.Count("not written with this key"));
        foreach (var value in new[] { "nonsense", "[]", """{"version":1,"body":1,"mac":""}""" })
        {
            redis.Values["biatec:feature:copy:id"] = value;
            Assert.Null(await Copy("k").ReadAsync());
        }

        redis.Values.Clear();
        Assert.Null(await Copy("k").ReadAsync());
    }

    [Fact]
    public async Task A_client_that_the_provider_made_is_disposed_of_and_one_that_was_given_is_not()
    {
        var made = new MemoryRedis();
        var given = new MemoryRedis();
        var own = new RedisCopy(new RedisCopyOptions { Connect = _ => made }, "id", "k", null, TimeProvider.System, NullLogger.Instance);
        await own.DisposeAsync();
        await own.ReadAsync();
        await own.DisposeAsync();
        var other = new RedisCopy(new RedisCopyOptions { Client = given }, "id", "k", null, TimeProvider.System, NullLogger.Instance);
        await other.ReadAsync();
        await other.DisposeAsync();
        Assert.Equal((1, 0), (made.Disposed, given.Disposed));
    }

    [Fact]
    public async Task A_Redis_that_is_not_there_never_stops_the_provider()
    {
        var log = new Logs();
        var source = new FakeSource { OnWatch = l => l.Failure(new SourceFailure(false, "away")) };
        var provider = new BiatecFeatureProvider(
            Make.Options(o =>
            {
                o.Logger = log;
                o.ConnectTimeout = TimeSpan.FromMilliseconds(100);
                var redis = BiatecRedis.Connect("127.0.0.1:1");
                redis.Timeout = TimeSpan.FromMilliseconds(100);
                o.Copy = new SavedCopyOptions { Redis = redis };
            }),
            new BiatecFeatureParts { Source = source });
        await Assert.ThrowsAsync<OpenFeature.Error.GeneralException>(() => provider.InitializeAsync(EvaluationContext.Empty));
        source.Send(Flag.Document());
        Assert.True((await provider.ResolveBooleanValueAsync("on", false)).Value);
        await provider.ShutdownAsync();
        Assert.True(log.Count("Redis") > 0);
    }

    [RedisFact]
    public async Task A_provider_starts_from_the_copy_in_a_real_Redis()
    {
        var prefix = $"test:{Guid.NewGuid():N}:";
        SavedCopyOptions Copy(RedisCopyOptions redis)
        {
            redis.Prefix = prefix;
            // The first write is lost, not repeated, when connecting takes longer.
            redis.Timeout = TimeSpan.FromSeconds(10);
            return new SavedCopyOptions { Redis = redis, MaxAge = TimeSpan.FromMinutes(1) };
        }

        var (first, _) = await Make.Ready(o => o.Copy = Copy(BiatecRedis.Connect(RedisFactAttribute.Server!)));
        await using var connection = await ConnectionMultiplexer.ConnectAsync(RedisFactAttribute.Server!);
        var key = prefix + CopyIdentity.Id("edge:8013", null, "k", null);
        await Wait.Until(() => connection.GetDatabase().KeyExists(key));
        Assert.InRange(connection.GetDatabase().KeyTimeToLive(key)!.Value, TimeSpan.FromSeconds(1), TimeSpan.FromMinutes(1));
        await first.ShutdownAsync();

        var source = new FakeSource { OnWatch = l => l.Failure(new SourceFailure(false, "away")) };
        var second = new BiatecFeatureProvider(Make.Options(o => o.Copy = Copy(BiatecRedis.Use(connection))), new BiatecFeatureParts { Source = source });
        await second.InitializeAsync(EvaluationContext.Empty);
        Assert.True((await second.ResolveBooleanValueAsync("on", false)).Value);
        source.Refuse();
        await Wait.Until(() => !connection.GetDatabase().KeyExists(key));
        await second.ShutdownAsync();
        // The connection of the application stays open.
        Assert.True(connection.IsConnected);
    }
}
