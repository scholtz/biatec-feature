using StackExchange.Redis;

namespace Biatec.Feature.Provider.Redis;

/// <summary>The saved copy of the flags in Redis or Valkey, with StackExchange.Redis.</summary>
public static class BiatecRedis
{
    /// <summary>
    /// The provider connects by itself, with a configuration of StackExchange.Redis such as
    /// <c>redis:6379,password=…,ssl=true</c>, and closes the connection when it is shut down.
    /// </summary>
    public static RedisCopyOptions Connect(string configuration)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(configuration);
        return new RedisCopyOptions { Connect = timeout => new StackExchangeRedisCommands(configuration, timeout) };
    }

    /// <summary>
    /// The connection of the application, which the provider does not close. Give it
    /// <see cref="BacklogPolicy.FailFast"/>, so that commands are not queued while it is disconnected.
    /// </summary>
    public static RedisCopyOptions Use(IConnectionMultiplexer connection)
    {
        ArgumentNullException.ThrowIfNull(connection);
        return new RedisCopyOptions { Client = new StackExchangeRedisCommands(connection) };
    }
}

/// <summary><see cref="IRedisCommands"/> with StackExchange.Redis.</summary>
public sealed class StackExchangeRedisCommands : IRedisCommands, IAsyncDisposable
{
    private readonly Lazy<Task<IConnectionMultiplexer>> _connection;
    private readonly bool _own;

    internal StackExchangeRedisCommands(string configuration, TimeSpan timeout)
    {
        Identity = configuration;
        _own = true;
        var options = ConfigurationOptions.Parse(configuration);
        var milliseconds = (int)Math.Clamp(timeout.TotalMilliseconds, 1, int.MaxValue);
        options.ConnectTimeout = milliseconds;
        options.AsyncTimeout = milliseconds;
        // A Redis that is away is connected to in the background, and commands fail until then.
        options.AbortOnConnectFail = false;
        options.BacklogPolicy = BacklogPolicy.FailFast;
        _connection = new Lazy<Task<IConnectionMultiplexer>>(
            async () => await ConnectionMultiplexer.ConnectAsync(options).ConfigureAwait(false));
    }

    internal StackExchangeRedisCommands(IConnectionMultiplexer connection)
    {
        Identity = connection;
        _connection = new Lazy<Task<IConnectionMultiplexer>>(Task.FromResult(connection));
    }

    /// <inheritdoc />
    public object Identity { get; }

    /// <inheritdoc />
    public async Task<string?> GetAsync(string key) =>
        await (await Database().ConfigureAwait(false)).StringGetAsync(key).ConfigureAwait(false);

    /// <inheritdoc />
    public async Task SetAsync(string key, string value, TimeSpan? expiry)
    {
        var database = await Database().ConfigureAwait(false);
        if (expiry is { } time) await database.StringSetAsync(key, value, time).ConfigureAwait(false);
        else await database.StringSetAsync(key, value).ConfigureAwait(false);
    }

    /// <inheritdoc />
    public async Task DeleteAsync(string key) =>
        await (await Database().ConfigureAwait(false)).KeyDeleteAsync(key).ConfigureAwait(false);

    private async Task<IDatabase> Database() => (await _connection.Value.ConfigureAwait(false)).GetDatabase();

    /// <summary>Closes the connection, if this opened it.</summary>
    public async ValueTask DisposeAsync()
    {
        if (!_own || !_connection.IsValueCreated) return;
        try
        {
            await (await _connection.Value.ConfigureAwait(false)).DisposeAsync().ConfigureAwait(false);
        }
        catch (Exception)
        {
            // It never connected.
        }
    }
}
