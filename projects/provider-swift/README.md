# BiatecFeatureProvider for Swift

[![Provider for Swift coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=provider-swift)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=provider-swift)

The [OpenFeature](https://openfeature.dev/) provider of Biatec Feature for the [Swift SDK](https://github.com/open-feature/swift-sdk): iOS 15, macOS 12, watchOS 8, tvOS 15 and later. It fetches the values of all flags for one context from the Biatec Feature edge over [OFREP](https://github.com/open-feature/protocol), and evaluations read them without the network.

- **Starts without the edge.** The values are kept in `UserDefaults`, for each user apart. An application that ran before starts with them at once, with the reason `CACHED`; the provider is `STALE` until the edge has confirmed them.
- **Live changes.** It listens on the change stream of the edge (`/ofrep/v1/stream`) and fetches with `If-None-Match`, so an unchanged answer is `304`. Without the stream it polls.
- **Context changes.** Nobody gets the values of another user: they are dropped as soon as the context changes.
- **Experiments.** It reports who saw which variant, and `client.track` reaches the edge.
- **Polite.** After `429` or `503` it waits as `Retry-After` says.

## Install

The package is released from [scholtz/biatec-feature-provider-swift](https://github.com/scholtz/biatec-feature-provider-swift). **Until the first release, that repository does not exist**; use the directory of this repository as a local package meanwhile.

```swift
dependencies: [
    .package(url: "https://github.com/scholtz/biatec-feature-provider-swift", from: "1.2.0"),
    .package(url: "https://github.com/open-feature/swift-sdk", .upToNextMinor(from: "0.7.1")),
],
targets: [
    .target(name: "App", dependencies: [
        .product(name: "BiatecFeatureProvider", package: "biatec-feature-provider-swift"),
        .product(name: "OpenFeature", package: "swift-sdk"),
    ])
]
```

## Use

```swift
import BiatecFeatureProvider
import OpenFeature

let provider = BiatecFeatureProvider(
    baseURL: URL(string: "https://flags.example.com")!, clientKey: "<client SDK key>")

await OpenFeatureAPI.shared.setProviderAndWait(
    provider: provider,
    initialContext: ImmutableContext(
        targetingKey: user.id,
        structure: ImmutableStructure(attributes: ["plan": .string(user.plan)])))

let client = OpenFeatureAPI.shared.getClient()
if client.getValue(key: "new-checkout", defaultValue: false) { /* ... */ }

client.track(key: "purchase", details: ImmutableTrackingEventDetails(value: 49.9))

// After a sign-in, for example.
await OpenFeatureAPI.shared.setEvaluationContextAndWait(evaluationContext: ImmutableContext(targetingKey: other.id))
```

Use a **client** key. It is public, and it sees only the flags that are marked as visible to clients. Pass the context as `initialContext`: the SDK does not hand a context that was set before to a new provider. The provider then takes it from the first evaluations, which answer `PROVIDER_NOT_READY` until its values have arrived.

Do not create a second provider for the same edge and key in one process: they would share the saved values.

## Options

`BiatecFeatureProvider(options:)` takes `BiatecFeatureOptions(baseURL:clientKey:)` with these properties. Durations are in milliseconds.

| Option | Default | Use |
|---|---|---|
| `cache` | `UserDefaultsStore()` | Where the values are kept, any `CacheStore`; `nil` keeps nothing |
| `maxAge` | 30 days | Older saved values are not used |
| `timeout` | 10000 | What one request may take |
| `stream` | `true` | `false` does not open the change stream |
| `staleAfter` | 5000 | Time without the stream after which the provider is `STALE` |
| `pollInterval` | 60000 | Between requests without a stream; 0 does not poll |
| `sendEvents` | `true` | `false` sends no exposures and no tracked events |
| `flushInterval` | 5000 | Between deliveries of events |
| `closeTimeout` | 2000 | Longest wait for the last events on shutdown |
| `logger` | none | An `OpenFeatureLogger` |
| `transport` | `URLSessionTransport()` | The HTTP, for certificate pinning or a proxy |
| `source` | the edge | Where the values come from (`FlagSource`) |
| `collector` | the edge | Where exposures and tracked events go (`EventCollector`) |
| `clock` | the system | Time and pauses (`ProviderClock`) |

`resume()` asks the edge at once when the values are not current, and `flush()` sends the queued events. On iOS and tvOS the provider does both itself when the application becomes active or goes to the background.

## What happens when something fails

| What happens | What the application gets |
|---|---|
| No edge, saved values of this user | Starts at once, `CACHED`, status `STALE`; `READY` when the edge answers |
| No edge, nothing saved | Status `ERROR`, the defaults of the code apply; `READY` when the edge answers |
| The edge refuses the key (`401`, `403`) | `FATAL`: the values and everything saved are dropped, nothing is asked again |
| The stream is lost or refused | Polls about every `pollInterval` (75 to 125 percent of it). `STALE` after `staleAfter`, `READY` when a poll or the stream answers |
| A context change without the edge, same user | The values stay, `CACHED` and `STALE` |
| A context change without the edge, another user | Their saved values; without them `ERROR` and the defaults |

The status and the events come from the provider (`OpenFeatureAPI.shared.observe()`). The Swift SDK emits none itself, so no handler runs twice.

## What is kept on the device

For each edge and key, the values of the last five users (all contexts without a targeting key share one of these places): the values, variants, metadata and the `ETag`. A user is told apart by the targeting key, and without one by the whole context. Of that only a SHA-256 is stored, which keeps identifiers from lying around and is no protection of a secret: whoever reads the storage can test a guess. The package has a privacy manifest that declares the use of `UserDefaults`.

Fields of `track` can hold personal data, and are sent as they are.

## Types and what differs in this SDK

Integers and floating point numbers are kept apart: an integer evaluation of `2.0` answers 2, of `0.5` it is `TYPE_MISMATCH`, and a float evaluation of an integer answers it. An object evaluation answers objects and lists.

Gaps of the Swift SDK 0.7.1 that a provider cannot close:

- Hooks of the same level run in the reverse order: `before` from the last one, `after` from the first one (requirement 4.4.2). Between the levels the order is right.
- There are no domains: one provider for an API, so `domainScoped` does not apply.
- A context set before the provider is not given to `initialize` (see above).

## Tests

```bash
node ../../scripts/fetch-conformance.mjs   # the Gherkin suites of the specification
swift test
```

Swift has no Cucumber runner that works under `swift test`, so [Gherkin.swift](Tests/BiatecFeatureProviderTests/Gherkin.swift) reads the feature files, and a step without exactly one definition fails. The server of the tests is [FakeEdge.swift](Tests/BiatecFeatureProviderTests/FakeEdge.swift), not the edge of the product.

| Suite | Passed | Skipped |
|---|---|---|
| Appendix B (0.9.0) | 102 | 30: 23 context merging rows that need a context of the client, the invocation, a transaction or a `before` hook, which a static context does not have; 4 that expect empty flag metadata, while the edge adds `revision` to every flag; 2 that expect `CACHED` for a second evaluation; 1 for the order of hooks above |
| Provider conformance (0.1.0, experimental) | 65 | none, the three `@numeric-coercion` included |

The test against the real edge runs when the three variables are set, for example with the container of [one container](https://github.com/scholtz/biatec-feature/blob/main/docs/OPERATIONS.md#one-container), whose log has the password:

```bash
BIATEC_CONTROL_URL=http://localhost:8080 BIATEC_EDGE_URL=http://localhost:8016 BIATEC_ADMIN_PASSWORD=... swift test --filter RealEdge
```

The pipeline does not run it: the macOS runners have no Docker.

Releases: [PUBLISHING.md](PUBLISHING.md).

Free and open source. If you like it, please [sponsor it on GitHub](https://github.com/sponsors/scholtz).
