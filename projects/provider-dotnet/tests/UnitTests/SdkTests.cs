using Microsoft.Extensions.DependencyInjection;
using Microsoft.Extensions.Hosting;
using OpenFeature;
using OpenFeature.Hosting;
using OpenFeature.Providers.MultiProvider;
using OpenFeature.Providers.MultiProvider.Models;
using OpenFeature.Telemetry;

namespace Biatec.Feature.Provider.Tests;

public class SdkTests
{
    private static async Task<(BiatecFeatureProvider, FakeCollector, FakeSource)> WithCollector(Action<BiatecFeatureOptions>? configure = null)
    {
        var collector = new FakeCollector();
        var (provider, source) = await Make.Ready(configure, new BiatecFeatureParts { Collector = () => collector });
        return (provider, collector, source);
    }

    // The instance is initialized by hand, so the SDK would not do it: the source gets the flags when the SDK asks.
    private static (BiatecFeatureProvider, FakeCollector) Fresh()
    {
        var collector = new FakeCollector();
        var source = new FakeSource { OnWatch = l => l.Snapshot(new FlagSnapshot(Flag.Document(), new Structure(new Dictionary<string, Value> { ["region"] = new Value("eu") }))) };
        return (new BiatecFeatureProvider(Make.Options(), new BiatecFeatureParts { Source = source, Collector = () => collector }), collector);
    }

    [Fact]
    public async Task Exposures_and_tracking_reach_the_collector()
    {
        var (provider, collector) = Fresh();
        await using var bound = Bound.To(provider);
        await bound.Ready;
        await bound.Client.GetBooleanValueAsync("exposed", false, Make.Context("u"));
        await bound.Client.GetBooleanValueAsync("nothing", false, Make.Context("u"));
        Assert.Equal(("exposed", "a", "u"), collector.Exposures[0]);
        bound.Client.Track("purchase", Make.Context("u"), TrackingEventDetails.Builder().SetValue(9.5).Set("currency", "EUR").Build());
        bound.Client.Track("visit", Make.Context("u"));
        bound.Client.Track("nobody");
        Assert.Equal(2, collector.Metrics.Count);
        Assert.Equal(("purchase", "u", 9.5), (collector.Metrics[0].Name, collector.Metrics[0].Key, collector.Metrics[0].Value));
        Assert.Equal("EUR", collector.Metrics[0].Fields["currency"].AsString);
        Assert.Equal(1, collector.Metrics[1].Value);
        await bound.Api.ShutdownAsync();
        Assert.True(collector.Closed);
    }

    [Fact]
    public async Task Without_an_address_for_events_it_says_so_once()
    {
        var log = new Logs();
        var (provider, _) = await Make.Ready(o => o.Logger = log);
        provider.Track("a", Make.Context("u"));
        provider.Track("a", Make.Context("u"));
        var hook = provider.GetProviderHooks()[0];
        var context = new HookContext<bool>("exposed", false, FlagValueType.Boolean, new ClientMetadata(null, null), new Metadata("p"), Make.Context("u"));
        await hook.AfterAsync(context, new FlagEvaluationDetails<bool>("exposed", true, ErrorType.None, null, "a", flagMetadata: new ImmutableMetadata(new() { ["biatecExposure"] = true })));
        Assert.Equal(1, log.Count("option Url"));
        await provider.ShutdownAsync();
    }

    [Fact]
    public async Task A_collector_that_fails_or_hangs_does_not_stop_the_application()
    {
        var (provider, collector, _) = await WithCollector(o => o.CloseTimeout = TimeSpan.FromMilliseconds(50));
        collector.OnClose = () => Task.Delay(Timeout.Infinite);
        await provider.ShutdownAsync();
        var (other, failing, _) = await WithCollector();
        failing.OnClose = () => throw new IOException("boom");
        await other.ShutdownAsync();
    }

    [Fact]
    public async Task Works_inside_the_multi_provider_with_the_values_of_the_edge_and_exposures()
    {
        var (provider, collector) = Fresh();
        var api = OpenFeature.Isolated.OpenFeatureFactory.CreateIsolated();
        await api.SetProviderAsync(new MultiProvider([new ProviderEntry(provider, "biatec")]));
        var client = api.GetClient();
        Assert.Equal("eu", await client.GetStringValueAsync("region", "x"));
        Assert.True(await client.GetBooleanValueAsync("exposed", false, Make.Context("u")));
        Assert.Contains(collector.Exposures, e => e.Flag == "exposed");
        Assert.Equal(ErrorType.TypeMismatch, (await client.GetStringDetailsAsync("on", "x")).ErrorType);
        client.Track("purchase", Make.Context("u"));
        Assert.Single(collector.Metrics);
        await api.ShutdownAsync();
    }

    [Fact]
    public async Task The_telemetry_hook_uses_the_targeting_key_and_can_leave_things_out()
    {
        var (provider, _) = Fresh();
        await using var bound = Bound.To(provider);
        await bound.Ready;
        async Task<EvaluationEvent> Event(bool excludeValue, bool excludeContextId, string? targetingKey)
        {
            EvaluationEvent? seen = null;
            bound.Client.ClearHooks();
            bound.Client.AddHooks(new TelemetryHook(e => seen = e, excludeValue, excludeContextId));
            await bound.Client.GetBooleanValueAsync("on", false, Make.Context(targetingKey));
            return seen!;
        }

        var all = await Event(false, false, "u");
        Assert.Equal("feature_flag.evaluation", all.Name);
        Assert.Equal("u", all.Attributes[TelemetryConstants.ContextId]);
        Assert.Equal(true, all.Attributes[TelemetryConstants.Value]);
        Assert.Equal("shop", all.Attributes[TelemetryConstants.FlagSetId]);
        var less = await Event(true, true, "u");
        Assert.False(less.Attributes.ContainsKey(TelemetryConstants.Value));
        Assert.False(less.Attributes.ContainsKey(TelemetryConstants.ContextId));
        Assert.False((await Event(false, false, null)).Attributes.ContainsKey(TelemetryConstants.ContextId));

        // The gap of the SDK that the hook closes: its builder does not take the targeting key.
        var context = new HookContext<bool>("on", false, FlagValueType.Boolean, new ClientMetadata(null, null), new Metadata("p"), Make.Context("u"));
        var built = EvaluationEventBuilder<bool>.Build(context, new FlagEvaluationDetails<bool>("on", true, ErrorType.None, null, null, flagMetadata: new ImmutableMetadata()));
        Assert.Null(built.Attributes[TelemetryConstants.ContextId]);
    }

    [Fact]
    public async Task Shutdown_of_the_SDK_resets_hooks_context_and_clients()
    {
        var (provider, _) = Fresh();
        var api = OpenFeature.Isolated.OpenFeatureFactory.CreateIsolated();
        await api.SetProviderAsync(provider);
        api.AddHooks(new TelemetryHook(_ => { }));
        api.SetContext(Make.Context("u"));
        var client = api.GetClient();
        await api.ShutdownAsync();
        Assert.Empty(api.GetHooks());
        Assert.Equal(0, api.GetContext().Count);
        Assert.Equal(ProviderStatus.NotReady, client.ProviderStatus);
        // A provider belongs to one instance of the API at a time.
        var second = OpenFeature.Isolated.OpenFeatureFactory.CreateIsolated();
        await api.SetProviderAsync(Fresh().Item1);
        await Assert.ThrowsAsync<InvalidOperationException>(() => second.SetProviderAsync((BiatecFeatureProvider)api.GetProvider()));
        await api.ShutdownAsync();
    }

    [Fact]
    public async Task Dependency_injection_registers_the_provider_and_the_host_starts_and_stops_it()
    {
        await using var edge = await FakeEdge.StartAsync(Flag.Document());
        var directory = Directory.CreateTempSubdirectory().FullName;
        var builder = Host.CreateApplicationBuilder();
        builder.Services.AddOpenFeature(features => features
            .AddBiatecFeature("shop", options =>
            {
                options.Address = edge.Address;
                // A busy machine may need more than the default for the first connection.
                options.ConnectTimeout = TimeSpan.FromSeconds(30);
                options.Key = "server-key\n";
                options.Project = "shop";
                options.DomainScoped = true;
                options.Copy = new SavedCopyOptions { Directory = directory };
                Assert.Equal("shop", options.Domain);
            })
            .AddPolicyName(o => o.DefaultNameSelector = _ => "shop"));
        using var host = builder.Build();
        await host.StartAsync();
        var client = host.Services.GetRequiredService<Api>().GetClient("shop");
        Assert.True(await client.GetBooleanValueAsync("on", false));
        var id = CopyIdentity.Id(edge.Address, "shop", "server-key", "shop");
        await Wait.Until(() => File.Exists(Path.Combine(directory, $"{id[..24]}.json")));
        Assert.Equal("Bearer server-key", edge.Requests.First()["authorization"]);
        await host.StopAsync();
        Directory.Delete(directory, true);
    }

    [Fact]
    public async Task A_container_can_be_disposed_of_synchronously()
    {
        await using var edge = await FakeEdge.StartAsync(Flag.Document());
        var services = new ServiceCollection().AddLogging();
        services.AddOpenFeature(features => features.AddBiatecFeature(options =>
        {
            options.Address = edge.Address;
            options.Key = "k";
        }));
        var container = services.BuildServiceProvider();
        var provider = Assert.IsType<BiatecFeatureProvider>(container.GetRequiredService<FeatureProvider>());
        await provider.InitializeAsync(EvaluationContext.Empty);
        container.Dispose();
        Assert.Equal(ErrorType.ProviderNotReady, (await provider.ResolveBooleanValueAsync("on", false)).ErrorType);
    }

    [Fact]
    public async Task Dependency_injection_registers_the_default_provider()
    {
        await using var edge = await FakeEdge.StartAsync(Flag.Document());
        var builder = Host.CreateApplicationBuilder();
        builder.Services.AddOpenFeature(features => features.AddBiatecFeature(options =>
        {
            options.Address = edge.Address;
            options.Key = "k";
            options.ConnectTimeout = TimeSpan.FromSeconds(30);
            Assert.NotNull(options.Logger);
        }));
        using var host = builder.Build();
        await host.StartAsync();
        Assert.True(await host.Services.GetRequiredService<Api>().GetClient().GetBooleanValueAsync("on", false));
        await host.StopAsync();
    }
}
