using System.Net;
using System.Net.Http.Json;
using System.Text.Json;
using OpenFeature;

namespace Biatec.Feature.Provider.Tests;

/// <summary>Runs when <c>e2e.mjs</c> has started a control plane and an edge.</summary>
public sealed class RealEdgeFactAttribute : FactAttribute
{
    public RealEdgeFactAttribute()
    {
        if (string.IsNullOrEmpty(Environment.GetEnvironmentVariable("BIATEC_EDGE_ADDRESS"))) Skip = "run with e2e.mjs";
    }
}

[Trait("Category", "RealEdge")]
public class RealEdgeTests
{
    private static string Setting(string name) => Environment.GetEnvironmentVariable(name)!;

    private sealed class Admin : IDisposable
    {
        private readonly HttpClient _http = new(new HttpClientHandler { CookieContainer = new CookieContainer() }) { BaseAddress = new Uri(Setting("BIATEC_API") + "/api/v1/") };

        public async Task<JsonElement> Call(HttpMethod method, string path, object? body = null)
        {
            using var request = new HttpRequestMessage(method, path) { Content = body is null ? null : JsonContent.Create(body) };
            request.Headers.Add("X-Biatec-Client", "e2e");
            using var response = await _http.SendAsync(request);
            var text = await response.Content.ReadAsStringAsync();
            Assert.True(response.IsSuccessStatusCode, $"{method} {path}: {response.StatusCode} {text}");
            return text.Length == 0 ? default : JsonDocument.Parse(text).RootElement.Clone();
        }

        public async Task Configure(string project, string flag, object configuration)
        {
            var path = $"projects/{project}/flags/{flag}";
            var version = (await Call(HttpMethod.Get, path)).GetProperty("environments").GetProperty("development").GetProperty("version").GetInt32();
            await Call(HttpMethod.Put, $"{path}/environments/development?version={version}", configuration);
        }

        public void Dispose() => _http.Dispose();
    }

    [RealEdgeFact]
    public async Task Evaluates_follows_changes_reports_and_is_refused()
    {
        using var admin = new Admin();
        await admin.Call(HttpMethod.Post, "auth/login", new { username = "admin", password = Setting("BIATEC_PASSWORD"), method = "local" });
        var project = $"dotnet-{DateTime.UtcNow.Ticks:x}";
        await admin.Call(HttpMethod.Post, "projects", new { key = project, name = project });
        await admin.Call(HttpMethod.Post, $"projects/{project}/flags", new { key = "checkout", type = "boolean" });
        await admin.Call(HttpMethod.Post, $"projects/{project}/flags", new { key = "region", type = "boolean" });
        await admin.Configure(project, "checkout", new { enabled = true, fallthrough = new { split = new[] { new { variant = "on", weight = 100_000 }, new { variant = "off", weight = 0 } } } });
        await admin.Configure(project, "region", new
        {
            enabled = true,
            rules = new[] { new { conditions = new[] { new { attribute = "edgeRegion", @operator = "one_of", values = new[] { "local" } } }, serve = new { variant = "on" } } },
            fallthrough = new { variant = "off" },
        });
        var key = await admin.Call(HttpMethod.Post, $"projects/{project}/sdk-keys", new { environment = "development", kind = "server", name = "e2e" });

        var logs = new Logs();
        var copy = Directory.CreateTempSubdirectory().FullName;
        var provider = new BiatecFeatureProvider(new BiatecFeatureOptions
        {
            Address = Setting("BIATEC_EDGE_ADDRESS"),
            Key = key.GetProperty("key").GetString()!,
            Url = new Uri(Setting("BIATEC_EDGE_URL")),
            ConnectTimeout = TimeSpan.FromSeconds(10),
            Copy = new SavedCopyOptions { Directory = copy },
            Logger = logs,
        });
        await using var bound = Bound.To(provider);
        await bound.Ready;
        // A new project and key reach the edge a moment later.
        await Wait.Until(() => bound.Client.ProviderStatus == ProviderStatus.Ready, 30_000);
        var user = Make.Context("user-1");
        await Until(async () => await bound.Client.GetBooleanValueAsync("region", false, user));
        var checkout = await bound.Client.GetBooleanDetailsAsync("checkout", false, user);
        Assert.Equal((true, "on", Reason.Split), (checkout.Value, checkout.Variant, checkout.Reason));
        Assert.Equal(project, checkout.FlagMetadata!.GetString("flagSetId"));
        bound.Client.Track("purchase", user, TrackingEventDetails.Builder().SetValue(9.5).Set("currency", "EUR").Build());

        await admin.Configure(project, "checkout", new { enabled = false, fallthrough = new { variant = "on" } });
        await Wait.Until(() => bound.Count(ProviderEventTypes.ProviderConfigurationChanged) > 0, 30_000);
        await Until(async () => (await bound.Client.GetBooleanDetailsAsync("checkout", false, user)).Reason == Reason.Disabled);

        await admin.Call(HttpMethod.Delete, $"projects/{project}/sdk-keys/{key.GetProperty("id").GetRawText().Trim('"')}");
        await Wait.Until(() => bound.Client.ProviderStatus == ProviderStatus.Error, 60_000);
        await Wait.Until(() => Directory.GetFiles(copy).Length == 0);
        Directory.Delete(copy, true);
    }

    private static async Task Until(Func<Task<bool>> check)
    {
        for (var end = DateTime.UtcNow.AddSeconds(30); !await check(); await Task.Delay(100))
        {
            Assert.True(DateTime.UtcNow < end, "nothing happened");
        }
    }
}
