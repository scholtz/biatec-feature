using Microsoft.Extensions.Logging;
using System.Net;
using System.Net.Http.Headers;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Net.Security;
using System.Text.Json;
using Google.Protobuf.WellKnownTypes;
using Grpc.Core;
using Value = OpenFeature.Model.Value;
using Metadata = OpenFeature.Model.Metadata;

namespace Biatec.Feature.Provider.Tests;

public class TransportTests
{
    private sealed class Seen : IFlagListener
    {
        public List<FlagSnapshot> Snapshots { get; } = [];
        public List<SourceFailure> Failures { get; } = [];
        public void Snapshot(FlagSnapshot snapshot) { lock (Snapshots) Snapshots.Add(snapshot); }
        public void Failure(SourceFailure failure) { lock (Failures) Failures.Add(failure); }
    }

    private static (Seen, CancellationTokenSource) Watch(BiatecFeatureOptions options)
    {
        var seen = new Seen();
        var stop = new CancellationTokenSource();
        new GrpcFlagSource(options).Watch(seen, stop.Token);
        return (seen, stop);
    }

    private static BiatecFeatureOptions To(string address, Action<BiatecFeatureOptions>? configure = null) => Make.Options(o =>
    {
        o.Address = address;
        o.Backoff = TimeSpan.FromMilliseconds(20);
        o.MaxBackoff = TimeSpan.FromMilliseconds(40);
        configure?.Invoke(o);
    });

    [Fact]
    public async Task Sends_the_key_and_the_project_and_receives_flags_and_the_context_of_the_edge()
    {
        await using var edge = await FakeEdge.StartAsync("{}");
        edge.Context = Struct.Parser.ParseJson("""{"region":"eu","n":2,"ok":true,"none":null,"list":["x"],"nested":{"a":1}}""");
        var (seen, stop) = Watch(To(edge.Address, o => { o.Key = " k\n"; o.Project = "shop"; }));
        await Wait.Until(() => seen.Snapshots.Count == 1);
        var request = edge.Requests.First();
        Assert.Equal("Bearer k", request["authorization"]);
        Assert.Equal("flagSetId=shop", request["flagd-selector"]);
        var context = seen.Snapshots[0].Context!;
        Assert.Equal("eu", context["region"].AsString);
        Assert.Equal(2, context["n"].AsInteger);
        Assert.True(context["ok"].AsBoolean);
        Assert.True(context["none"].IsNull);
        Assert.Equal("x", context["list"].AsList![0].AsString);
        Assert.Equal(1, context["nested"].AsStructure!["a"].AsInteger);

        edge.Context = null;
        edge.Change("""{"flags":{}}""");
        await Wait.Until(() => seen.Snapshots.Count == 2);
        Assert.Null(seen.Snapshots[1].Context);
        await stop.CancelAsync();

        var (other, second) = Watch(To(edge.Address));
        await Wait.Until(() => other.Snapshots.Count == 1);
        Assert.False(edge.Requests.Last().ContainsKey("flagd-selector"));
        await second.CancelAsync();
    }

    [Theory]
    [InlineData(StatusCode.Unauthenticated, true)]
    [InlineData(StatusCode.PermissionDenied, true)]
    [InlineData(StatusCode.NotFound, true)]
    [InlineData(StatusCode.InvalidArgument, true)]
    [InlineData(StatusCode.Unavailable, false)]
    [InlineData(StatusCode.ResourceExhausted, false)]
    public async Task Tells_a_refusal_from_a_failure_and_tries_again(StatusCode status, bool refused)
    {
        await using var edge = await FakeEdge.StartAsync("{}");
        edge.Refuse = status;
        var (seen, stop) = Watch(To(edge.Address));
        await Wait.Until(() => seen.Failures.Count >= 3);
        Assert.All(seen.Failures, f => Assert.Equal((refused, false), (f.Refused, f.Fatal)));
        edge.Refuse = null;
        await Wait.Until(() => seen.Snapshots.Count == 1);
        await stop.CancelAsync();
    }

    [Fact]
    public async Task An_edge_that_is_lost_or_not_there_is_unreachable()
    {
        await using var edge = await FakeEdge.StartAsync("{}");
        var (seen, stop) = Watch(To(edge.Address));
        await Wait.Until(() => seen.Snapshots.Count == 1);
        await edge.StopAsync();
        await Wait.Until(() => seen.Failures.Count >= 2);
        Assert.All(seen.Failures, f => Assert.False(f.Refused));
        await edge.RestartAsync();
        await Wait.Until(() => seen.Snapshots.Count == 2);
        await stop.CancelAsync();
    }

    [Theory]
    [InlineData("edge:8013", "a\nkey", null, null)]
    [InlineData("edge:8013", "klíč", null, null)]
    [InlineData("edge:8013", "  ", null, null)]
    [InlineData("edge:8013", "k", "a\nb", null)]
    [InlineData("", "k", null, null)]
    [InlineData("http://edge:8013", "k", null, null)]
    [InlineData("a b", "k", null, null)]
    [InlineData("edge:8013", "k", null, "not a certificate")]
    public void Settings_that_cannot_be_used_are_fatal(string address, string key, string? project, string? certificates)
    {
        var (seen, _) = Watch(Make.Options(o => { o.Address = address; o.Key = key; o.Project = project; o.RootCertificates = certificates; }));
        var failure = Assert.Single(seen.Failures);
        Assert.True(failure is { Refused: true, Fatal: true }, failure.Message);
    }

    [Fact]
    public async Task Connects_with_TLS_to_a_certificate_of_the_given_roots()
    {
        static X509Certificate2 Certificate()
        {
            using var key = RSA.Create(2048);
            var request = new CertificateRequest("CN=localhost", key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
            var names = new SubjectAlternativeNameBuilder();
            names.AddIpAddress(IPAddress.Loopback);
            request.CertificateExtensions.Add(names.Build());
            request.CertificateExtensions.Add(new X509BasicConstraintsExtension(true, false, 0, true));
            using var made = request.CreateSelfSigned(DateTimeOffset.UtcNow.AddMinutes(-5), DateTimeOffset.UtcNow.AddDays(1));
            return X509CertificateLoader.LoadPkcs12(made.Export(X509ContentType.Pfx), null);
        }

        using var certificate = Certificate();
        using var other = Certificate();
        await using var edge = await FakeEdge.StartAsync("{}", certificate);
        var (seen, stop) = Watch(To(edge.Address, o => o.RootCertificates = certificate.ExportCertificatePem()));
        await Wait.Until(() => seen.Snapshots.Count == 1);
        await stop.CancelAsync();
        foreach (var options in new[] { To(edge.Address, o => o.RootCertificates = other.ExportCertificatePem()), To(edge.Address, o => o.Tls = true) })
        {
            var (refused, second) = Watch(options);
            await Wait.Until(() => refused.Failures.Count > 0);
            Assert.False(refused.Failures[0].Refused);
            Assert.Empty(refused.Snapshots);
            await second.CancelAsync();
        }
    }

    [Fact]
    public void A_certificate_for_clients_only_is_not_a_server_certificate()
    {
        using var authorityKey = RSA.Create(2048);
        var request = new CertificateRequest("CN=authority", authorityKey, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
        request.CertificateExtensions.Add(new X509BasicConstraintsExtension(true, false, 0, true));
        using var authority = request.CreateSelfSigned(DateTimeOffset.UtcNow.AddMinutes(-10), DateTimeOffset.UtcNow.AddDays(1));

        X509Certificate2 Issued(params string[] usages)
        {
            using var key = RSA.Create(2048);
            var leaf = new CertificateRequest("CN=localhost", key, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
            if (usages.Length > 0)
            {
                var oids = new OidCollection();
                foreach (var usage in usages) oids.Add(new Oid(usage));
                leaf.CertificateExtensions.Add(new X509EnhancedKeyUsageExtension(oids, false));
            }

            return leaf.Create(authority, DateTimeOffset.UtcNow.AddMinutes(-5), DateTimeOffset.UtcNow.AddHours(1), [1, 2, 3, (byte)usages.Length]);
        }

        bool Trusted(X509Certificate2 leaf)
        {
            using (leaf) return GrpcFlagSource.Trusted([authority], leaf, null, SslPolicyErrors.RemoteCertificateChainErrors);
        }

        Assert.True(Trusted(Issued("1.3.6.1.5.5.7.3.1")));
        Assert.True(Trusted(Issued()));
        Assert.False(Trusted(Issued("1.3.6.1.5.5.7.3.2")));
    }

    [Fact]
    public async Task A_context_that_the_edge_cannot_read_does_not_cost_the_batch()
    {
        var server = new Server();
        var collector = Collector(server);
        var deep = new Value(1.0);
        for (var i = 0; i < 150; i++) deep = new Value(new List<Value> { deep });
        foreach (var (name, value) in new (string, Value)[]
        {
            ("text", new Value("x\ud800")), ("x\udc00", new Value(1.0)),
            ("list", new Value(new List<Value> { new Value("\ud800") })), ("deep", deep),
        })
        {
            collector.Expose("f", "a", Make.Context("u", (name, value)), Meta(("biatecExposure", true)));
        }

        collector.Expose("f", "a", Make.Context("good", ("text", new Value("fine \ud83d\ude00"))), Meta(("biatecExposure", true)));
        await collector.CloseAsync();
        Assert.Equal(1, Count(Assert.Single(server.Requests).Body, "exposures"));
        Assert.Equal(4, collector.Dropped);
    }

    [Fact]
    public async Task Failed_and_refused_deliveries_are_logged_once_until_one_succeeds()
    {
        var server = new Server();
        var log = new Logs();
        var collector = new EventCollector(new Uri("http://edge:8080"), "k", TimeSpan.FromHours(1), TimeProvider.System, server, logger: log);
        foreach (var status in new[] { HttpStatusCode.Unauthorized, HttpStatusCode.Unauthorized })
        {
            server.Answers.Enqueue(status);
            collector.Track("m", "u", 1, None);
            await collector.FlushAsync();
        }

        Assert.Single(log.Entries, e => e.Level == LogLevel.Warning && e.Message.Contains("refused"));
        server.Away = true;
        collector.Track("m", "u", 1, None);
        await collector.FlushAsync();
        await collector.FlushAsync();
        Assert.Single(log.Entries, e => e.Level == LogLevel.Warning && e.Message.Contains("tried again"));
        await collector.CloseAsync();
        Assert.Single(log.Entries, e => e.Level == LogLevel.Warning && e.Message.Contains("are lost"));
    }

    private sealed class Server : HttpMessageHandler
    {
        public List<(string Url, AuthenticationHeaderValue? Key, JsonElement Body)> Requests { get; } = [];
        public Queue<HttpStatusCode> Answers { get; } = new();
        public bool Away { get; set; }
        public Action? During { get; set; }

        protected override async Task<HttpResponseMessage> SendAsync(HttpRequestMessage request, CancellationToken cancellationToken)
        {
            During?.Invoke();
            if (Away) throw new HttpRequestException("away");
            var body = JsonDocument.Parse(await request.Content!.ReadAsStringAsync(cancellationToken)).RootElement;
            Requests.Add((request.RequestUri!.ToString(), request.Headers.Authorization, body));
            return new HttpResponseMessage(Answers.TryDequeue(out var status) ? status : HttpStatusCode.Accepted);
        }
    }

    private static EventCollector Collector(Server server) =>
        new(new Uri("http://edge:8080/"), "k\n", TimeSpan.FromHours(1), TimeProvider.System, server);

    private static ImmutableMetadata Meta(params (string, object)[] members) => new(members.ToDictionary(m => m.Item1, m => m.Item2));

    private static readonly IReadOnlyDictionary<string, Value> None = new Dictionary<string, Value>();

    private static int Count(JsonElement body, string name) => body.GetProperty(name).GetArrayLength();

    [Fact]
    public async Task Sends_exposures_once_for_each_measurement_and_with_the_context_a_few_times()
    {
        var server = new Server();
        var collector = Collector(server);
        for (var i = 0; i < 3; i++) collector.Expose("f", "a", Make.Context("u"), Meta(("experiment", "e1")));
        collector.Expose("f", "a", Make.Context("u"), Meta(("experiment", "e2")));
        for (var i = 0; i < 6; i++) collector.Expose("g", "a", Make.Context("u", ("n", new Value((double)i))), Meta(("biatecExposure", true)));
        collector.Expose("g", "a", Make.Context("u", ("n", new Value(0.0))), Meta(("biatecExposure", true), ("biatecMeasurement", 2)));
        // Nothing to report: no experiment, no targeting key, no variant, a context that cannot be sent.
        collector.Expose("h", "a", Make.Context("u"), Meta());
        collector.Expose("h", "a", Make.Context(), Meta(("experiment", "e")));
        collector.Expose("h", "", Make.Context("u"), Meta(("experiment", "e")));
        collector.Expose("h", "a", Make.Context("u", ("big", new Value(new string('x', 9000)))), Meta(("biatecExposure", true)));
        collector.Expose("h", "a", Make.Context("u", ("bad", new Value("\ud800"))), Meta(("biatecExposure", true)));
        Assert.Equal(2, collector.Dropped);
        await collector.CloseAsync();

        var (url, key, body) = Assert.Single(server.Requests);
        Assert.Equal(("http://edge:8080/v1/events", "k"), (url, key!.Parameter));
        var exposures = body.GetProperty("exposures").EnumerateArray().ToList();
        Assert.Equal(6, exposures.Count);
        Assert.False(exposures[0].TryGetProperty("context", out _));
        Assert.Equal("u", exposures[2].GetProperty("context").GetProperty("targetingKey").GetString());
    }

    [Fact]
    public async Task Sends_metrics_with_their_custom_fields_within_the_limits()
    {
        var server = new Server();
        var collector = Collector(server);
        var fields = new Dictionary<string, Value>
        {
            ["currency"] = new("EUR"),
            ["list"] = new(new List<Value> { new(1.0), new(), new(true) }),
            ["at"] = new(new DateTime(2027, 1, 1, 0, 0, 0, DateTimeKind.Utc)),
        };
        collector.Track("purchase", "u", 49.9, fields);
        collector.Track("plain", "u", 1, None);
        static Value Nested(int levels) => levels == 0 ? new Value(1.0) : new Value(new Structure(new Dictionary<string, Value> { ["a"] = Nested(levels - 1) }));
        var beyond = new Dictionary<string, Value>[]
        {
            Enumerable.Range(0, 21).ToDictionary(i => $"f{i}", _ => new Value(1.0)),
            new() { [new string('n', 101)] = new Value(1.0) },
            new() { ["a"] = Nested(5) },
            new() { ["a"] = new Value(new string('x', 2100)) },
            new() { ["a"] = new Value("\0") },
            new() { ["a"] = new Value(new string('é', 1500)) },
        };
        foreach (var each in beyond) collector.Track("m", "u", 1, each);
        collector.Track("deep", "u", 1, new Dictionary<string, Value> { ["a"] = Nested(4) });
        // Not sent at all.
        collector.Track("", "u", 1, None);
        collector.Track(new string('n', 101), "u", 1, None);
        collector.Track("m", "u", double.NaN, None);
        collector.Track("m", "u", 2e15, None);
        collector.Track("a\0", "u", 1, None);
        collector.Track("m", "\ud800", 1, None);
        Assert.Equal(beyond.Length, collector.DroppedFields);
        await collector.CloseAsync();

        var metrics = server.Requests[0].Body.GetProperty("metrics").EnumerateArray().ToList();
        Assert.Equal(3 + beyond.Length, metrics.Count);
        Assert.Equal("""{"currency":"EUR","list":[1,null,true],"at":"2027-01-01T00:00:00.000Z"}""".Length, metrics[0].GetProperty("fields").GetRawText().Length);
        Assert.Equal(49.9, metrics[0].GetProperty("value").GetDouble());
        Assert.All(metrics.Skip(1).Take(1 + beyond.Length), m => Assert.False(m.TryGetProperty("fields", out _)));
        Assert.True(metrics[^1].TryGetProperty("fields", out _));
    }

    [Fact]
    public async Task Keeps_what_was_not_delivered_and_drops_what_the_edge_refuses()
    {
        var server = new Server { Away = true };
        var collector = Collector(server);
        collector.Track("a", "u", 1, None);
        await collector.FlushAsync();
        server.Away = false;
        server.Answers.Enqueue(HttpStatusCode.InternalServerError);
        server.Answers.Enqueue(HttpStatusCode.TooManyRequests);
        await collector.FlushAsync();
        await collector.FlushAsync();
        await collector.FlushAsync();
        Assert.Equal(3, server.Requests.Count);
        server.Answers.Enqueue(HttpStatusCode.BadRequest);
        collector.Track("b", "u", 1, None);
        await collector.FlushAsync();
        await collector.FlushAsync();
        Assert.Equal(4, server.Requests.Count);
    }

    [Fact]
    public async Task A_request_is_bounded_and_a_metric_does_not_overtake_an_exposure_before_it()
    {
        var server = new Server();
        var collector = Collector(server);
        for (var i = 0; i < 120; i++) collector.Expose("f", "a", Make.Context($"u{i}"), Meta(("biatecExposure", true)));
        collector.Track("after", "u", 1, None);
        for (var i = 0; i < 1100; i++) collector.Track("m", "u", 1, None);
        await collector.CloseAsync();
        Assert.Equal([50, 50, 20, 0], server.Requests.Select(r => Count(r.Body, "exposures")));
        Assert.Equal([0, 0, 980, 121], server.Requests.Select(r => Count(r.Body, "metrics")));
    }

    [Fact]
    public async Task What_is_put_back_after_a_failed_delivery_stays_within_the_limit()
    {
        var server = new Server { Away = true };
        var collector = Collector(server);
        void Fill()
        {
            for (var i = 0; i < 10_000; i++)
            {
                collector.Track("m", "u", 1, None);
                collector.Expose("f", "a", Make.Context($"u{i}{Guid.NewGuid()}"), Meta(("biatecExposure", true)));
            }
        }

        Fill();
        server.During = Fill;
        await collector.FlushAsync();
        server.During = null;
        server.Away = false;
        await collector.CloseAsync();
        Assert.Equal(10_000, server.Requests.Sum(r => Count(r.Body, "metrics")));
        // Only 1000 events with a context are kept.
        Assert.InRange(server.Requests.Sum(r => Count(r.Body, "exposures")), 1, 10_000);
    }

    [Fact]
    public async Task Half_a_surrogate_pair_does_not_stop_the_delivery_of_others()
    {
        var server = new Server();
        var collector = Collector(server);
        collector.Expose("f", "a", Make.Context("u\ud800"), Meta(("experiment", "e")));
        collector.Expose("f", "a\0", Make.Context("u"), Meta(("experiment", "e")));
        collector.Expose("f", "a", Make.Context("u"), Meta(("experiment", "e\udc00")));
        collector.Track("m", "u\ud800", 1, None);
        collector.Expose("f", "a", Make.Context("good"), Meta(("experiment", "e")));
        collector.Track("m", "good", 1, None);
        await collector.CloseAsync();
        var body = Assert.Single(server.Requests).Body;
        Assert.Equal((1, 1), (Count(body, "exposures"), Count(body, "metrics")));
    }

    [Fact]
    public async Task An_exposure_that_did_not_fit_is_recorded_the_next_time()
    {
        var server = new Server { Away = true };
        var collector = Collector(server);
        for (var i = 0; i < 10_000; i++) collector.Expose("f", "a", Make.Context($"u{i}"), Meta(("experiment", "e")));
        collector.Expose("f", "a", Make.Context("late"), Meta(("experiment", "e")));
        server.Away = false;
        await collector.FlushAsync();
        collector.Expose("f", "a", Make.Context("late"), Meta(("experiment", "e")));
        await collector.CloseAsync();
        Assert.Equal(10_001, server.Requests.Sum(r => Count(r.Body, "exposures")));
    }

    [Fact]
    public async Task The_queues_are_bounded_and_delivered_on_their_own()
    {
        var server = new Server { Away = true };
        var collector = new EventCollector(new Uri("http://edge:8080"), "k", TimeSpan.FromMilliseconds(20), TimeProvider.System, server);
        for (var i = 0; i < 10_100; i++)
        {
            collector.Track("m", "u", 1, None);
            collector.Expose("f", "a", Make.Context($"u{i}"), Meta(("experiment", "e")));
        }

        // Waits for a delivery that is on its way, which puts its events back.
        await collector.FlushAsync();
        server.Away = false;
        await Wait.Until(() => server.Requests.Count >= 20);
        await Wait.Until(() => server.Requests.Sum(r => Count(r.Body, "metrics")) == 10_000);
        await collector.CloseAsync();
        Assert.Equal(10_000, server.Requests.Sum(r => Count(r.Body, "exposures")));
    }

    [Fact]
    public async Task The_provider_makes_a_collector_of_the_option_Url()
    {
        var source = new FakeSource { OnWatch = l => l.Snapshot(new FlagSnapshot(Flag.Document())) };
        var provider = new BiatecFeatureProvider(
            Make.Options(o => { o.Url = new Uri("http://127.0.0.1:1"); o.CloseTimeout = TimeSpan.FromSeconds(1); }),
            new BiatecFeatureParts { Source = source });
        await provider.InitializeAsync(EvaluationContext.Empty);
        provider.Track("a", Make.Context("u"));
        await provider.ShutdownAsync();
    }
}
