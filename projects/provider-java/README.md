# Biatec Feature provider for Java

An [OpenFeature](https://openfeature.dev) provider for servers on Java 11 or later, for Java, Kotlin and other languages of the JVM. It reads the flags from the edge of Biatec Feature (the flagd sync stream, usually port 8013), evaluates them in your process with the engine module of Biatec Feature ([WebAssembly](../../docs/ENGINE-WASM.md), run by [Chicory](https://chicory.dev) without native code), and keeps working when the edge cannot be reached.

Not on Maven Central yet ([publishing](PUBLISHING.md)). Until the first release, build it from this repository with `./mvnw install`.

```xml
<dependency>
  <groupId>io.github.scholtz</groupId>
  <artifactId>biatec-feature-provider</artifactId>
  <version>1.2.0</version>
</dependency>
```

```kotlin
implementation("io.github.scholtz:biatec-feature-provider:1.2.0")
```

The OpenFeature SDK (`dev.openfeature:sdk`) comes with it.

```java
import dev.openfeature.sdk.Client;
import dev.openfeature.sdk.ImmutableContext;
import dev.openfeature.sdk.OpenFeatureAPI;
import dev.openfeature.sdk.Value;
import io.github.scholtz.biatec.feature.BiatecFeatureOptions;
import io.github.scholtz.biatec.feature.BiatecFeatureProvider;
import io.github.scholtz.biatec.feature.CopyOptions;
import java.nio.file.Path;
import java.util.Map;

OpenFeatureAPI api = OpenFeatureAPI.getInstance();
api.setProviderAndWait(new BiatecFeatureProvider(BiatecFeatureOptions
        .builder("edge.example.com:8013", System.getenv("FEATURE_SERVER_KEY")) // server key of the project
        .project("shop")                                   // not needed when the key belongs to one project
        .copy(CopyOptions.directory(Path.of("/var/lib/myapp/flags")))
        .build()));

Client client = api.getClient();
boolean on = client.getBooleanValue("new-checkout", false,
        new ImmutableContext(userId, Map.of("plan", new Value("pro"))));

api.shutdown(); // when the application ends
```

In Kotlin:

```kotlin
val api = OpenFeatureAPI.getInstance()
api.setProviderAndWait(
    BiatecFeatureProvider(
        BiatecFeatureOptions.builder("edge.example.com:8013", System.getenv("FEATURE_SERVER_KEY")).build()
    )
)
val on = api.client.getBooleanValue("new-checkout", false)
```

Flags are typed as the SDK types them: boolean, string, integer, double and object, each with its own method. An integer beyond 32 bits is read with `getLongValue`.

## Events and states

The provider emits `PROVIDER_READY` or `PROVIDER_ERROR` itself before `initialize` ends, as specification 0.9.0 asks. SDK 1.23.0 emits them too and has no marker with which a provider can tell it not to, so **handlers of `PROVIDER_READY` and `PROVIDER_ERROR` can run twice** for each initialization; make them safe to run twice. See [lifecycle events](../../docs/OPENFEATURE.md#lifecycle-events). A key that the edge refuses is `ERROR`, and the provider keeps asking. Settings that can never work are `FATAL`, and it stops.

A start that failed (key refused, or no edge and no copy) keeps trying in the background and recovers when the edge answers. `api.shutdown()` stops that.

## Start without an edge

With `copy`, the provider keeps the last flags. If the edge cannot be reached when the application starts, the provider starts from the copy and reports `STALE`. It goes on connecting, and when the edge answers it becomes `READY` and reports the changes. Without a copy, nothing is written, and a start without an edge fails.

| Situation at the start | Result |
|---|---|
| Edge answers | `READY`, the copy is updated |
| Edge cannot be reached, a copy exists | `STALE`, the flags of the copy |
| Edge cannot be reached, no usable copy | start fails after `connectTimeout`; `READY` when the edge answers |
| Edge refuses the key or the project | start fails, the copy is deleted and never used |

For containers without a disk that outlives them the copy can be in Redis. Add `redis.clients:jedis` to your dependencies (an optional dependency of this package), or give the provider an implementation of `RedisCommands` over the client that you have; the provider does not close that one.

```java
.copy(CopyOptions.redis(RedisOptions.url(System.getenv("REDIS_URL"))).withMaxAge(Duration.ofDays(1)))
```

The content in Redis is signed with the SDK key, which is not stored, so that somebody who can only write to Redis cannot change the flags; they can still delete the copy or put back an older one, so limit who can write. A Redis that is slow or away never stops or fails the provider. The rules of the copy (when it is used, how old it may be, who may write it) are in [section 6 of the provider contract](../../docs/PROVIDERS.md#6-saved-copy-of-the-flags). A directory must be writable by the service account of the application only: the sync stream is not signed.

## Experiments and tracking

With `url`, the address of the HTTP port of the edge (usually 8080), the provider reports who is in an experiment, although the edge does not see in-process evaluations, and delivers what `client.track()` records. The key is the same. Without `url` nothing is sent.

```java
.url("http://edge.example.com:8080")

client.track("purchase", new ImmutableContext(userId), new MutableTrackingEventDetails(49.9).add("currency", "EUR"));
```

The custom fields of the details are kept with the event, within [the limits of custom fields](../events-js#custom-fields). They can hold personal data: send only what may be stored. Delivery is at least once, so a metric may count twice after a timeout. `api.shutdown()` delivers what is left. Contexts of up to 8 KiB leave the application with the exposure of flags that have a running experiment.

## Cache

`.cache()` (at most 1000 results) or `.cache(n)` keeps results in memory and answers the same evaluation of the same flag with the same whole context with the reason `CACHED`, until the flags change. Off by default. Flags that read the time, errors and answers with your default are not cached, and hooks run as always. [Details](../../docs/PROVIDERS.md#7-evaluation-cache).

## Hooks

Hooks of the SDK work as with any provider, and the SDK has a `LoggingHook`. The package adds the telemetry hook of Appendix D, which does not depend on OpenTelemetry:

```java
api.addHooks(new TelemetryHook(event ->
        myTracing.record(event.getName(), event.getAttributes())));   // your own tracing
```

`new TelemetryHook(emit, true, true)` leaves out the value of the flag and the targeting key, which can be personal data.

## Reasons

The reasons are those of the edge over OFREP: `STATIC`, `TARGETING_MATCH`, `SPLIT` when a percentage split chose the variant, `DISABLED` and `DEFAULT`. The provider runs the cases of [reasons-vectors.json](../engine/tests/reasons-vectors.json), which the edge runs too.

## Options

| Option | Meaning |
|---|---|
| `builder(address, key)` | `host:port` of the flagd port of the edge, and a server key. The key is sent as `authorization: Bearer …`, so use `tls` outside a trusted network |
| `project` | Name of the project. Sent as the selector `flagSetId=<project>` |
| `tls` | `tls(true)` for the certificates that the Java runtime trusts (`cacerts` or `javax.net.ssl.trustStore`, not the store of the operating system), `tls(bytes)` for your own root certificates (PEM) |
| `url` | Address of the HTTP port of the edge, for exposure and `track`. The key and the contexts of experiments go there: use `https` outside a trusted network |
| `flushInterval` | Between deliveries of events. Default 5 s |
| `closeTimeout` | How long shutdown waits for the last events. Default 5 s |
| `copy` | `CopyOptions.directory(path)` or `CopyOptions.redis(...)`, with `withMaxAge` and `withRefresh` |
| `cache` | See above. Default off |
| `domainScoped` | The provider belongs to one domain, and the saved copy too. Default off |
| `connectTimeout` | How long the start waits for the edge before it looks at the copy. Default 2 s |
| `backoff` | First and longest pause between connection attempts. Default 500 ms and 30 s |

The second argument of the constructor, `BiatecFeatureProvider.Parts`, takes what a test replaces: `source` (a `FlagSource`), `store` (a `CopyStore`), `collector` (an `EventCollector`) and `clock`.

Values that the edge adds to every evaluation (`CONTEXT_VALUES`, for example the region) win over those of your application, as with flagd. A date in the context (`Value` of an `Instant`) is compared as its ISO 8601 text with milliseconds, as over OFREP.

Logging goes through SLF4J. Add a binding (for example `slf4j-simple` or Logback) to see it.

## What the Java SDK leaves open

Checked against `dev.openfeature:sdk` 1.23.0; the tests in `SdkGapsTest` fail when an update closes one of them.

- Two hooks given to the same evaluation run their `before` stage in the reverse order (requirement 4.4.2). The Appendix B scenario "Evaluation options with hooks" fails for this reason.
- There is no marker for a provider that emits its lifecycle events itself, see above.
- A provider instance stays bound to the first `OpenFeatureAPI` that it was given to, also after `shutdown()`. Make a new instance for another one, for example in each test with `OpenFeatureAPI.createIsolated()`.

[OpenFeature compliance](../../docs/OPENFEATURE.md); [what Biatec providers in any language do](../../docs/PROVIDERS.md).

## Development

`./mvnw verify` runs the unit tests and checks the line coverage (at least 95%). `node ../../scripts/fetch-conformance.mjs` followed by `./mvnw verify -Dtest.excluded=e2e` also runs the Gherkin suites of the specification. `RealEdgeTest` needs an edge (`E2E_HOST`, `E2E_PASSWORD`) and runs with `-Dtest.excluded=none`; the tests of Redis need `REDIS_URL`.
