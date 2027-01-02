using System.Collections.Concurrent;
using System.Net;
using System.Security.Cryptography.X509Certificates;
using System.Threading.Channels;
using Google.Protobuf.WellKnownTypes;
using Grpc.Core;
using Microsoft.AspNetCore.Builder;
using Microsoft.AspNetCore.Hosting;
using Microsoft.AspNetCore.Hosting.Server;
using Microsoft.AspNetCore.Hosting.Server.Features;
using Microsoft.AspNetCore.Server.Kestrel.Core;
using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Logging;
using OpenFeature.Flagd.Grpc.Sync;

namespace TestEdge;

/// <summary>An edge as far as a provider sees it: the sync protocol, on a real port, so that it can be lost.</summary>
public sealed class FakeEdge : IAsyncDisposable
{
    private readonly ConcurrentDictionary<Channel<SyncFlagsResponse>, bool> _streams = new();
    private readonly X509Certificate2? _certificate;
    private WebApplication? _app;

    private FakeEdge(string? flags, X509Certificate2? certificate)
    {
        Flags = flags;
        _certificate = certificate;
    }

    /// <summary>The flag definition document; without one the edge never sends any.</summary>
    public string? Flags { get; set; }

    public Struct? Context { get; set; }

    /// <summary>The status with which every call is refused.</summary>
    public StatusCode? Refuse { get; set; }

    public ConcurrentQueue<IReadOnlyDictionary<string, string>> Requests { get; } = new();

    public int Port { get; private set; }

    public string Address => $"127.0.0.1:{Port}";

    public bool Running => _app is not null;

    public static async Task<FakeEdge> StartAsync(string? flags = null, X509Certificate2? certificate = null)
    {
        var edge = new FakeEdge(flags, certificate);
        await edge.RestartAsync();
        return edge;
    }

    public async Task RestartAsync()
    {
        var builder = WebApplication.CreateSlimBuilder();
        builder.Logging.ClearProviders();
        builder.Services.AddGrpc();
        builder.Services.AddSingleton(this);
        builder.WebHost.ConfigureKestrel(kestrel => kestrel.Listen(IPAddress.Loopback, Port, listen =>
        {
            listen.Protocols = HttpProtocols.Http2;
            if (_certificate is not null) listen.UseHttps(_certificate);
        }));
        if (_certificate is not null) builder.WebHost.UseKestrelHttpsConfiguration();
        var app = builder.Build();
        app.MapGrpcService<Service>();
        await app.StartAsync();
        Port = new Uri(app.Services.GetRequiredService<IServer>().Features.Get<IServerAddressesFeature>()!.Addresses.First()).Port;
        _app = app;
    }

    public async Task StopAsync()
    {
        var app = _app;
        _app = null;
        if (app is null) return;
        using var now = new CancellationTokenSource(TimeSpan.FromMilliseconds(100));
        try
        {
            await app.StopAsync(now.Token);
        }
        catch (OperationCanceledException)
        {
        }

        await app.DisposeAsync();
        _streams.Clear();
    }

    /// <summary>Other flags for everybody who is connected.</summary>
    public void Change(string flags)
    {
        Flags = flags;
        foreach (var stream in _streams.Keys) stream.Writer.TryWrite(Message());
    }

    private SyncFlagsResponse Message() => new() { FlagConfiguration = Flags, SyncContext = Context };

    public async ValueTask DisposeAsync() => await StopAsync();

    private sealed class Service(FakeEdge edge) : FlagSyncService.FlagSyncServiceBase
    {
        public override async Task SyncFlags(SyncFlagsRequest request, IServerStreamWriter<SyncFlagsResponse> responseStream, ServerCallContext context)
        {
            edge.Requests.Enqueue(context.RequestHeaders.Where(h => !h.IsBinary).ToDictionary(h => h.Key, h => h.Value));
            if (edge.Refuse is { } status) throw new RpcException(new Status(status, "the key is not valid"));
            var stream = Channel.CreateUnbounded<SyncFlagsResponse>();
            edge._streams[stream] = true;
            if (edge.Flags is not null) stream.Writer.TryWrite(edge.Message());
            try
            {
                await foreach (var message in stream.Reader.ReadAllAsync(context.CancellationToken))
                {
                    await responseStream.WriteAsync(message);
                }
            }
            catch (OperationCanceledException)
            {
            }
            finally
            {
                edge._streams.TryRemove(stream, out _);
            }
        }
    }
}

public static class Wait
{
    public static async Task Until(Func<bool> check, int milliseconds = 10_000)
    {
        var end = DateTime.UtcNow.AddMilliseconds(milliseconds);
        while (!check())
        {
            if (DateTime.UtcNow > end) throw new TimeoutException($"nothing happened within {milliseconds} ms");
            await Task.Delay(10);
        }
    }
}
