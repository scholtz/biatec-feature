# Biatec.Feature.Provider

An [OpenFeature](https://openfeature.dev) provider of Biatec Feature for .NET server applications. It reads the flags from the edge (the flagd sync stream, usually port 8013), evaluates them in your process with the engine of the edge, and keeps working when the edge cannot be reached.

| Package | Content |
|---|---|
| `Biatec.Feature.Provider` | The provider, dependency injection with `OpenFeature.Hosting`, the telemetry hook |
| `Biatec.Feature.Provider.Redis` | The saved copy in Redis or Valkey, with StackExchange.Redis |

```sh
dotnet add package Biatec.Feature.Provider
```

```csharp
using Biatec.Feature.Provider;
using OpenFeature;
using OpenFeature.Model;

await Api.Instance.SetProviderAsync(new BiatecFeatureProvider(new BiatecFeatureOptions
{
    Address = "edge.example.com:8013",
    Key = Environment.GetEnvironmentVariable("FEATURE_SERVER_KEY")!, // server key of the project
    Project = "shop",                                                // not needed when the key belongs to one project
    Tls = true,
    Copy = new SavedCopyOptions { Directory = "/var/lib/myapp/flags" },
}));

var client = Api.Instance.GetClient();
var context = EvaluationContext.Builder().SetTargetingKey(userId).Set("plan", "pro").Build();
var enabled = await client.GetBooleanValueAsync("new-checkout", false, context);

// When the application stops:
await Api.Instance.ShutdownAsync();
```

The provider follows [what Biatec providers in any language do](https://github.com/scholtz/biatec-feature/blob/main/docs/PROVIDERS.md).

## Platforms

.NET 10 or newer. The engine is a WebAssembly module that runs with [Wasmtime](https://github.com/bytecodealliance/wasmtime-dotnet), which has native libraries for `linux-x64` and `linux-arm64` with glibc, `osx-x64`, `osx-arm64`, `win-x64` and `win-arm64`. **Alpine and other musl systems, 32-bit processes and other architectures do not work**: use a Debian, Ubuntu or Azure Linux image. There the initialization fails as `FATAL`.

## Dependency injection

```csharp
builder.Services.AddOpenFeature(features => features.AddBiatecFeature(options =>
{
    options.Address = "edge:8013";
    options.Key = builder.Configuration["Feature:Key"]!;
}));
```

`OpenFeature.Hosting` initializes the provider when the application starts and shuts it down when it stops. The logger of the application is used. `AddBiatecFeature("shop", …)` registers a provider for one domain.

## Events and states

The provider emits `PROVIDER_READY` or `PROVIDER_ERROR` itself before its initialization ends, as specification 0.9.0 asks. The SDK (2.14.2) emits them too and has no way to say that a provider does, so **handlers of ready and error run twice** for each initialization; make them safe to run twice. A key that the edge refuses is `ERROR`, and the provider keeps asking. Settings that can never work, such as a key that no header can hold, are `FATAL`, and it stops.

A start that failed is not the end: the provider keeps connecting (unless `FATAL`) and reports ready when the edge answers.

The SDK does not initialize a provider that it has replaced or shut down a second time. **Use a new instance** after `SetProviderAsync` replaced it or after `Api.Instance.ShutdownAsync()`.

## Start without an edge

With `Copy`, the provider keeps the last flags. If the edge cannot be reached when the application starts, it starts from the copy and reports `STALE`; when the edge answers it becomes ready and reports the changes.

| Situation at the start | Result |
|---|---|
| Edge answers | ready, the copy is updated |
| Edge cannot be reached, a copy exists | stale, the flags of the copy |
| Edge cannot be reached, no usable copy | initialization fails after `ConnectTimeout`; ready when the edge answers |
| Edge refuses the key or the project | initialization fails, the copy is deleted and never used |

A refused start fails only once the copy is deleted, so that an application that then ends does not leave it behind; it waits for that at most `CloseTimeout`.

Rules for the copy:

- It is used only when the edge cannot be reached. A refusal (key revoked, project unknown) is never answered from the copy, and a running provider that is refused drops its flags.
- The directory copy is written to a temporary name and renamed, and only its owner can read it. The key is not in it. A copy of another edge, project, key or domain is not used.
- A copy that is missing, damaged, from another version or, on Linux and macOS, owned by another user counts as no copy. The check of the owner does not protect a process that runs as root.
- The sync stream is not signed. Whoever can write to the directory can change the flags of the application: give it to the account of the application only.
- `MaxAge` leaves out older copies. The age is the time since the edge was last reachable: while it is, the copy is written again every `Refresh` (default five minutes). Without `MaxAge` a copy never expires, so a flag that was switched off after the copy was made is on in it.

### Redis instead of a directory

For containers without a disk that outlives them. Add the package `Biatec.Feature.Provider.Redis`.

```csharp
using Biatec.Feature.Provider.Redis;

Copy = new SavedCopyOptions
{
    Redis = BiatecRedis.Connect("redis:6379,password=…,ssl=true"), // or BiatecRedis.Use(yourMultiplexer)
    MaxAge = TimeSpan.FromHours(24),
}
```

`Prefix` (default `biatec:feature:copy:`) and `Timeout` (default one second) are the other settings of `RedisCopyOptions`. The content is signed with the SDK key, which is not stored, so that somebody who can only write to Redis cannot change the flags; they can still delete the copy or put back an older one, so limit who can write. A Redis that is slow or away never stops or fails the provider. Another client of Redis can be used by implementing `IRedisCommands`.

## Experiments and tracking

With `Url`, the address of the HTTP port of the edge (usually 8080), the provider reports who is in an experiment and sends what `Track` records.

```csharp
options.Url = new Uri("https://edge.example.com");

client.Track("purchase", context, TrackingEventDetails.Builder().SetValue(49.9).Set("currency", "EUR").Build());
```

Everything in the details other than the value is kept with the event as custom fields. It can hold personal data: send only what may be stored. An event without a targeting key is left out, and so is an exposure whose context the edge could not read (half a surrogate pair, or nested more than 100 deep). Failed and refused deliveries are logged. Delivery is at least once. At most 10,000 exposures and 10,000 metrics are kept while the edge cannot be reached; the newest are dropped. Without `Url` nothing is sent, and the provider says so once in its log. The key, and the contexts of flags with a running experiment, go to that address: use `https` outside a trusted network.

## Values and types

- Integer and float are kept apart: `GetIntegerValueAsync` answers whole numbers that fit into `int` (32 bits), and `TYPE_MISMATCH` otherwise. Use `GetDoubleValueAsync` for larger numbers.
- The numbers of an `EvaluationContext` are `double`, so whole numbers beyond 2^53 are not exact. Give large identifiers as text.
- A `DateTime` in the context is compared as its ISO 8601 text with milliseconds. A `DateTime` of unspecified kind is taken as UTC.
- Values that the edge adds to every evaluation (for example the region) win over those of the application.

Reasons are those of the edge: `STATIC`, `TARGETING_MATCH`, `SPLIT`, `DISABLED`, `DEFAULT`, `CACHED`, `ERROR`.

## Cache

`Cache = new EvaluationCacheOptions { Max = 1000 }` keeps results in memory and answers the same evaluation (same flag, same whole context) with the reason `CACHED` until the flags change. Off by default: an evaluation in the process is cheap. Flags that read the time, errors and answers with your default are not cached, and hooks run as always.

## Hooks

The SDK has `LoggingHook` and `TraceEnricherHook`. This package adds a telemetry hook that hands the event of [Appendix D](https://openfeature.dev/specification/appendix-d) to the application. It uses the targeting key as the context id, which the edge relies on, and can leave out the value and the context id:

```csharp
Api.Instance.AddHooks(new TelemetryHook(
    e => Activity.Current?.AddEvent(new ActivityEvent(e.Name, tags: new(e.Attributes))),
    excludeValue: true));
```

The value, the targeting key and error messages can be personal data.

## Domains

The SDK does not tell a provider its domain. To keep a saved copy per domain, set `DomainScoped = true` and `Domain`, and bind the provider to that domain only; `AddBiatecFeature(domain, …)` sets `Domain`.

## Options

| Option | Meaning |
|---|---|
| `Address` | `host:port` of the flagd port of the edge |
| `Key` | Server key. It is sent as `authorization: Bearer …`, so use `Tls` outside a trusted network |
| `Project` | Name of the project. Sent as the selector `flagSetId=<project>` |
| `Tls`, `RootCertificates` | TLS with the certificates of the system, or with your own (PEM) |
| `Url` | Address of the HTTP port of the edge, for exposures and `Track` |
| `FlushInterval` | Between deliveries of events. Default 5 s |
| `CloseTimeout` | Longest wait for the last events and writes on shutdown. Default 5 s |
| `Copy` | `Directory` or `Redis`, `MaxAge`, `Refresh`, see above. Default off |
| `Cache` | See above. Default off |
| `DomainScoped`, `Domain` | See above |
| `ConnectTimeout` | How long the initialization waits for the edge before it turns to the copy. Default 2 s |
| `Backoff`, `MaxBackoff` | Pause between connection attempts, doubling. Default 500 ms and 30 s |
| `Engines` | Engine instances that may evaluate at the same time. Default: the processors, at most 4 |
| `Logger` | `ILogger`. Nothing is logged without one |

The second argument of the constructor, `BiatecFeatureParts`, replaces the source of the flags (`IFlagSource`), the copy store (`ICopyStore`), the event collector (`IEventCollector`) and the clock (`TimeProvider`), for tests and special needs.

## Development

From the root of the repository, with the .NET 10 SDK:

```sh
dotnet test projects/provider-dotnet/tests/UnitTests     # REDIS_URL=127.0.0.1:6379 also runs the Redis test
node projects/provider-dotnet/conformance.mjs            # the Gherkin suites of the specification
node projects/provider-dotnet/e2e.mjs                    # a real control plane and edge, needs Docker
bash projects/provider-dotnet/pack-test.sh /tmp/packages # pack, install into a new application, evaluate
```

Publishing is described in [PUBLISHING.md](https://github.com/scholtz/biatec-feature/blob/main/projects/provider-dotnet/PUBLISHING.md).
