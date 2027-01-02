using System.Diagnostics;
using System.Net.Security;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using OpenFeature.Flagd.Grpc.Sync;
using Google.Protobuf.WellKnownTypes;
using Grpc.Core;
using Grpc.Net.Client;
using OpenFeature.Model;
using Value = OpenFeature.Model.Value;
using Metadata = Grpc.Core.Metadata;

namespace Biatec.Feature.Provider;

/// <summary>The sync stream of flagd, which the edge offers to in-process providers.</summary>
internal sealed class GrpcFlagSource(BiatecFeatureOptions options) : IFlagSource
{
    // The flags of a large project; the default of 4 MiB would let it fail for good.
    private const int MaxMessage = 128 * 1024 * 1024;

    // A stream that lasted this long was working: the next failure starts again with the short pause.
    private static readonly TimeSpan Stable = TimeSpan.FromSeconds(10);

    public void Watch(IFlagListener listener, CancellationToken stop)
    {
        GrpcChannel channel;
        Metadata headers;
        try
        {
            (channel, headers) = Open();
        }
        catch (Exception error)
        {
            // The settings are wrong, and nothing will make them right. Not a matter of the network.
            listener.Failure(new SourceFailure(true, $"the settings cannot be used: {error.Message}", Fatal: true));
            return;
        }

        _ = Task.Run(() => RunAsync(channel, headers, listener, stop), CancellationToken.None);
    }

    private static string Header(string value, string name) =>
        // A header holds printable ASCII only; anything else would never arrive.
        value.All(c => c is >= ' ' and <= '~') ? value : throw new ArgumentException($"{name} cannot be sent in a header");

    private (GrpcChannel, Metadata) Open()
    {
        var key = JsonText.Trim(options.Key ?? "");
        if (key.Length == 0) throw new ArgumentException("there is no Key");
        var headers = new Metadata { { "authorization", Header($"Bearer {key}", "the key") } };
        if (!string.IsNullOrEmpty(options.Project)) headers.Add("flagd-selector", Header($"flagSetId={options.Project}", "the project"));

        var tls = options.Tls || options.RootCertificates is not null;
        var address = options.Address ?? "";
        if (address.Contains('/') || !Uri.TryCreate($"{(tls ? "https" : "http")}://{address}", UriKind.Absolute, out var uri)
            || uri.Host.Length == 0 || uri.UserInfo.Length > 0)
        {
            throw new ArgumentException("Address is not host:port");
        }

        var handler = new SocketsHttpHandler
        {
            KeepAlivePingDelay = TimeSpan.FromSeconds(30),
            KeepAlivePingTimeout = TimeSpan.FromSeconds(20),
            KeepAlivePingPolicy = HttpKeepAlivePingPolicy.WithActiveRequests,
            EnableMultipleHttp2Connections = true,
        };
        if (options.RootCertificates is { } pem)
        {
            var roots = new X509Certificate2Collection();
            roots.ImportFromPem(pem);
            if (roots.Count == 0) throw new ArgumentException("RootCertificates holds no certificate");
            handler.SslOptions.RemoteCertificateValidationCallback = (_, certificate, presented, errors) => Trusted(roots, certificate, presented, errors);
        }

        var channel = GrpcChannel.ForAddress(uri, new GrpcChannelOptions
        {
            HttpHandler = handler,
            DisposeHttpClient = true,
            MaxReceiveMessageSize = MaxMessage,
        });
        return (channel, headers);
    }

    internal static bool Trusted(X509Certificate2Collection roots, X509Certificate? certificate, X509Chain? presented, SslPolicyErrors errors)
    {
        // The name must be right, and the chain must end in one of the given roots.
        if (certificate is not X509Certificate2 leaf || (errors & ~SslPolicyErrors.RemoteCertificateChainErrors) != 0) return false;
        using var chain = new X509Chain();
        chain.ChainPolicy.TrustMode = X509ChainTrustMode.CustomRootTrust;
        chain.ChainPolicy.CustomTrustStore.AddRange(roots);
        chain.ChainPolicy.RevocationMode = X509RevocationMode.NoCheck;
        // For a server: a certificate that the same authority issued to a client must not pass.
        chain.ChainPolicy.ApplicationPolicy.Add(new Oid("1.3.6.1.5.5.7.3.1"));
        if (presented is not null) chain.ChainPolicy.ExtraStore.AddRange(presented.ChainPolicy.ExtraStore);
        return chain.Build(leaf);
    }

    private async Task RunAsync(GrpcChannel channel, Metadata headers, IFlagListener listener, CancellationToken stop)
    {
        using var owned = channel;
        var client = new FlagSyncService.FlagSyncServiceClient(channel);
        var first = options.Backoff;
        var pause = first;
        while (!stop.IsCancellationRequested)
        {
            var opened = Stopwatch.GetTimestamp();
            SourceFailure failure;
            try
            {
                using var call = client.SyncFlags(new SyncFlagsRequest(), headers, cancellationToken: stop);
                while (await call.ResponseStream.MoveNext(stop).ConfigureAwait(false))
                {
                    var message = call.ResponseStream.Current;
                    listener.Snapshot(new FlagSnapshot(message.FlagConfiguration, message.SyncContext is { } context ? ToStructure(context) : null));
                }

                failure = new SourceFailure(false, "the edge closed the stream");
            }
            catch (RpcException error)
            {
                var refused = error.StatusCode is StatusCode.Unauthenticated or StatusCode.PermissionDenied or StatusCode.NotFound or StatusCode.InvalidArgument;
                failure = new SourceFailure(refused, string.IsNullOrEmpty(error.Status.Detail) ? error.Status.StatusCode.ToString() : error.Status.Detail);
            }
            catch (Exception error)
            {
                failure = new SourceFailure(false, error.Message);
            }

            if (stop.IsCancellationRequested) return;
            if (Stopwatch.GetElapsedTime(opened) >= Stable) pause = first;
            listener.Failure(failure);
            try
            {
                await Task.Delay(pause, stop).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                return;
            }

            pause = TimeSpan.FromTicks(Math.Min(pause.Ticks * 2, options.MaxBackoff.Ticks));
        }
    }

    internal static Structure ToStructure(Struct value) =>
        new(value.Fields.ToDictionary(field => field.Key, field => ToValue(field.Value)));

    private static Value ToValue(Google.Protobuf.WellKnownTypes.Value value) => value.KindCase switch
    {
        Google.Protobuf.WellKnownTypes.Value.KindOneofCase.BoolValue => new Value(value.BoolValue),
        Google.Protobuf.WellKnownTypes.Value.KindOneofCase.NumberValue => new Value(value.NumberValue),
        Google.Protobuf.WellKnownTypes.Value.KindOneofCase.StringValue => new Value(value.StringValue),
        Google.Protobuf.WellKnownTypes.Value.KindOneofCase.StructValue => new Value(ToStructure(value.StructValue)),
        Google.Protobuf.WellKnownTypes.Value.KindOneofCase.ListValue => new Value(value.ListValue.Values.Select(ToValue).ToList()),
        _ => new Value(),
    };
}
