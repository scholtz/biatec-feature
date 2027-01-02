using System.Security.Cryptography;
using System.Text;
using System.Text.Json;
using Microsoft.Extensions.Logging;

namespace Biatec.Feature.Provider;

/// <summary>
/// The three commands that the copy needs. The package <c>Biatec.Feature.Provider.Redis</c> has one for
/// StackExchange.Redis. An implementation does not queue commands while it is disconnected.
/// </summary>
public interface IRedisCommands
{
    /// <summary>Which Redis this is, so that a deletion that failed is known to every provider that uses it.</summary>
    object Identity { get; }

    /// <summary>The value, or null.</summary>
    Task<string?> GetAsync(string key);

    /// <summary>Sets the value, which expires after <paramref name="expiry"/> if given.</summary>
    Task SetAsync(string key, string value, TimeSpan? expiry);

    /// <summary>Removes the key.</summary>
    Task DeleteAsync(string key);
}

/// <summary>The copy of the flags in Redis: <see cref="Client"/> or <see cref="Connect"/>.</summary>
public sealed class RedisCopyOptions
{
    /// <summary>A client of the application. The provider does not close it.</summary>
    public IRedisCommands? Client { get; set; }

    /// <summary>Makes a client that the provider disposes of when it is shut down. Gets <see cref="Timeout"/>.</summary>
    public Func<TimeSpan, IRedisCommands>? Connect { get; set; }

    /// <summary>What the names of the keys in Redis begin with.</summary>
    public string Prefix { get; set; } = "biatec:feature:copy:";

    /// <summary>How long the connection or one command may take.</summary>
    public TimeSpan Timeout { get; set; } = TimeSpan.FromSeconds(1);
}

/// <summary>
/// The last flags in Redis. The content is signed with the SDK key, which is not in Redis, so that somebody who
/// can only write to Redis cannot change the flags. Every command has a time limit, and no failure of Redis
/// reaches the application.
/// </summary>
internal sealed class RedisCopy : ICopyStore, IAsyncDisposable
{
    private static readonly Deletions Deletions = new();

    private readonly RedisCopyOptions _options;
    private readonly string _id;
    private readonly string _key;
    private readonly byte[] _secret;
    private readonly TimeSpan? _maxAge;
    private readonly TimeProvider _time;
    private readonly ILogger _logger;
    private readonly object _lock = new();
    private IRedisCommands? _own;
    // Writes that took too long and may still arrive.
    private Task _late = Task.CompletedTask;

    public RedisCopy(RedisCopyOptions options, string id, string sdkKey, TimeSpan? maxAge, TimeProvider time, ILogger logger)
    {
        if (options.Client is null == options.Connect is null) throw new ArgumentException("Redis needs either Client or Connect");
        _options = options;
        _id = id;
        _key = options.Prefix + id;
        _secret = Encoding.UTF8.GetBytes(JsonText.Trim(sdkKey));
        _maxAge = maxAge;
        _time = time;
        _logger = logger;
    }

    public async Task<SavedFlags?> ReadAsync()
    {
        try
        {
            var client = Client();
            var name = (client.Identity, _key);
            // A copy that had to be deleted is not used: it is deleted now, if it is not gone yet.
            if (Deletions.Of(name) is { } wanted)
            {
                await Within(client.DeleteAsync(_key)).ConfigureAwait(false);
                Deletions.Done(name, wanted);
                return null;
            }

            var read = client.GetAsync(_key);
            await Within(read).ConfigureAwait(false);
            if (await read.ConfigureAwait(false) is not { } text) return null;
            using var value = JsonDocument.Parse(text);
            var root = value.RootElement;
            if (!CopyContent.IsVersionOne(root)
                || !root.TryGetProperty("body", out var body) || body.ValueKind != JsonValueKind.String
                || !root.TryGetProperty("mac", out var mac) || mac.ValueKind != JsonValueKind.String)
            {
                return null;
            }

            var content = body.GetString()!;
            if (!CryptographicOperations.FixedTimeEquals(Encoding.UTF8.GetBytes(Sign(content)), Encoding.UTF8.GetBytes(mac.GetString()!)))
            {
                _logger.LogWarning("Biatec Feature: the copy of the flags in Redis was not written with this key");
                return null;
            }

            using var json = JsonDocument.Parse(content);
            return CopyContent.Read(json.RootElement, _id);
        }
        catch (Exception error)
        {
            _logger.LogWarning("Biatec Feature: the copy of the flags cannot be read from Redis: {Message}", error.Message);
            return null;
        }
    }

    public async Task WriteAsync(FlagSnapshot snapshot)
    {
        var body = new StringBuilder("{");
        CopyContent.Members(body, _id, snapshot, _time.GetUtcNow().ToUnixTimeMilliseconds());
        var content = body.Append('}').ToString();
        var value = $"{{\"version\":1,\"body\":{JsonText.String(content)},\"mac\":{JsonText.String(Sign(content))}}}";
        var client = Client();
        var name = (client.Identity, _key);
        // A deletion that is asked for while this is written still counts.
        var replaced = Deletions.Of(name);
        TimeSpan? expiry = _maxAge > TimeSpan.Zero ? TimeSpan.FromMilliseconds(Math.Ceiling(_maxAge.Value.TotalMilliseconds)) : null;
        var asked = Deletions.Latest(name);
        var set = client.SetAsync(_key, value, expiry);
        try
        {
            await Within(set).ConfigureAwait(false);
        }
        catch (Exception)
        {
            // It may still arrive, also after a deletion that is asked for meanwhile.
            var again = DeleteAgainAsync(client, name, set, asked);
            lock (_lock) _late = Task.WhenAll(_late, again);
            throw;
        }

        Deletions.Done(name, replaced);
    }

    public async Task ClearAsync()
    {
        try
        {
            var client = Client();
            var name = (client.Identity, _key);
            var wanted = Deletions.Want(name);
            await Within(client.DeleteAsync(_key)).ConfigureAwait(false);
            Deletions.Done(name, wanted);
        }
        catch (Exception error)
        {
            _logger.LogWarning("Biatec Feature: the copy of the flags was not deleted from Redis: {Message}", error.Message);
        }
    }

    // Once the write has settled: if the copy had to go since the write began, it is deleted again.
    private async Task DeleteAgainAsync(IRedisCommands client, (object, string) name, Task write, object? asked)
    {
        await write.ContinueWith(static _ => { }, CancellationToken.None, TaskContinuationOptions.ExecuteSynchronously, TaskScheduler.Default)
            .ConfigureAwait(false);
        if (Deletions.Latest(name) == asked) return;
        try
        {
            var wanted = Deletions.Want(name);
            await Within(client.DeleteAsync(_key)).ConfigureAwait(false);
            Deletions.Done(name, wanted);
        }
        catch (Exception error)
        {
            _logger.LogWarning("Biatec Feature: the copy of the flags was not deleted from Redis: {Message}", error.Message);
        }
    }

    public async ValueTask DisposeAsync()
    {
        Task late;
        lock (_lock) late = _late;
        // The connection stays for a write that is about to settle, but not for ever.
        await Task.WhenAny(late, Task.Delay(_options.Timeout)).ConfigureAwait(false);
        IRedisCommands? own;
        lock (_lock) (own, _own) = (_own, null);
        try
        {
            if (own is IAsyncDisposable asynchronous) await asynchronous.DisposeAsync().ConfigureAwait(false);
            else (own as IDisposable)?.Dispose();
        }
        catch (Exception)
        {
            // It is not connected.
        }
    }

    private IRedisCommands Client()
    {
        if (_options.Client is { } client) return client;
        lock (_lock) return _own ??= _options.Connect!(_options.Timeout);
    }

    private string Sign(string body) => Convert.ToBase64String(HMACSHA256.HashData(_secret, Encoding.UTF8.GetBytes(body)));

    private async Task Within(Task command)
    {
        // A command that is abandoned must not fail unobserved.
        _ = command.ContinueWith(static t => t.Exception, CancellationToken.None, TaskContinuationOptions.OnlyOnFaulted, TaskScheduler.Default);
        await command.WaitAsync(_options.Timeout).ConfigureAwait(false);
    }
}
