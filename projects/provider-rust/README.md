# biatec-feature-provider

The [OpenFeature](https://openfeature.dev) provider of [Biatec Feature](https://feature.biatec.io) for Rust servers. It reads the flags from the edge (the flagd sync stream, usually port 8013), evaluates them in your process with [`biatec-engine`](https://crates.io/crates/biatec-engine), the engine of the edge, and keeps working when the edge cannot be reached. It follows the [contract of the Biatec providers](https://github.com/scholtz/biatec-feature/blob/main/docs/PROVIDERS.md) and OpenFeature specification 0.9.0, as far as the [`open-feature`](https://crates.io/crates/open-feature) SDK 0.3 allows (see below).

Not published to crates.io yet: see [PUBLISHING.md](PUBLISHING.md).

```sh
cargo add biatec-feature-provider open-feature
cargo add biatec-feature-provider --features redis   # only for the saved copy in Redis
```

It needs the Tokio runtime and Rust 1.90 or newer.

## Use

```rust
use biatec_feature_provider::{BiatecFeatureProvider, CopyOptions, Options, TrackingDetails};
use open_feature::{EvaluationContext, OpenFeature};

let mut options = Options::new("edge.example.com:8013", std::env::var("FEATURE_SERVER_KEY")?);
options.project = Some("shop".into());          // not needed when the key belongs to one project
options.url = Some("http://edge.example.com:8080".into()); // for experiments and tracking
options.copy = Some(CopyOptions::directory("/var/lib/myapp/flags"));

let provider = BiatecFeatureProvider::new(options)?;
provider.start().await?;                         // says why a start failed
OpenFeature::singleton_mut().await.set_provider(provider.clone()).await;

let client = OpenFeature::singleton().await.create_client();
let context = EvaluationContext::default()
    .with_targeting_key("user-1")
    .with_custom_field("plan", "pro");
let on = client.get_bool_value("new-checkout", Some(&context), None).await.unwrap_or(false);

provider.track("purchase", &context, Some(&TrackingDetails::default().with_value(49.9)));
provider.shutdown().await;                       // delivers what is left
```

Keep a clone of the provider: the clones share one state, and the SDK has no way to give the provider back.

## Options

| Field | Default | Meaning |
|---|---|---|
| `address` | required | `host:port` of the flagd sync port of the edge |
| `key` | required | Server SDK key |
| `project` | none | Sent as a selector. Not needed when the key belongs to one project |
| `tls` | off | `Tls::System`, or `Tls::Roots` with root certificates in PEM. Without it the key travels unencrypted |
| `url` | none | Address of the HTTP port of the edge, for exposure and tracking. Without it nothing is sent |
| `flush_interval` | 5 s | Between deliveries of events |
| `close_timeout` | 5 s | Longest wait for the last events on shutdown |
| `connect_timeout` | 2 s | How long a start waits for the edge before it turns to the copy, or fails |
| `backoff`, `max_backoff` | 500 ms, 30 s | Pause between connection attempts |
| `copy` | off | Saved copy in a directory or in Redis, with `max_age` and `refresh` |
| `cache` | off | Evaluation cache with at most this many results (`Options::DEFAULT_CACHE_SIZE` is 1000) |
| `domain` | none | Declares the provider bound to this domain; it becomes part of the identity of the copy |

The provider logs through the [`log`](https://crates.io/crates/log) crate.

## States and events

`start` returns when the flags are there, from the edge or from the copy, and returns an error otherwise. A failed start is not the end: the provider keeps connecting, except when its settings can never work (state `Fatal`). Calling `start` again makes a new attempt at once. A start that the edge refused returns when the saved copy is deleted, or after `close_timeout`.

The SDK has no provider events, so register handlers on the provider:

```rust
use biatec_feature_provider::EventKind;

provider.on(EventKind::ConfigurationChanged, |event| println!("changed: {:?}", event.flags_changed));
```

The kinds are `Ready`, `Error`, `Stale` and `ConfigurationChanged`. A handler for the state that the provider is already in is called at once. As the SDK emits no events of its own, no handler runs twice. `provider.state()` also tells `Fatal` from `Error`, which the status of the SDK cannot.

## Saved copy of the flags

With `copy`, the provider keeps the last flags. If the edge cannot be reached when the application starts, it starts from the copy and reports `Stale`. The copy never holds the key, and it is never used after a refusal of the edge, which also deletes it.

```rust
use std::time::Duration;
use biatec_feature_provider::{CopyOptions, RedisOptions};   // feature "redis"

let mut copy = CopyOptions::redis(RedisOptions::url("rediss://redis.example.com:6379"));
copy.max_age = Some(Duration::from_secs(24 * 3600));
options.copy = Some(copy);
```

- Without `max_age` a copy never expires, so a flag that was switched off after the copy was made is on in it. Choose a value that fits your risk.
- The content in Redis is signed with the SDK key, so somebody who can only write to Redis cannot change the flags. They can delete the copy or put back an older one, so limit who can write.
- The file in a directory is not signed. Give the directory to the service account of the application only.
- `RedisOptions::client` takes a client of your own (the trait `RedisCommands`), which the provider does not close.

## Experiments and tracking

With `url`, the provider reports who saw which variant of a flag with an experiment, and `provider.track` records what the experiment measures. An event without a targeting key is left out.

Custom fields (`TrackingDetails::with_field`) are sent as they are. Unlike the targeting key they are not hashed, so **they can hold personal data: send only what may be stored**. The exposure of an experiment that the application decides in the process also sends the evaluation context to the edge. At most 20 fields, names of at most 100 bytes, 5 levels and 2048 bytes of JSON: an event beyond that is sent without its fields.

## What the Rust SDK lacks

| Specification | In this package |
|---|---|
| Provider events and handlers (5.x) | `provider.on` and `remove_handler`. No handlers on the API or a client |
| Tracking (6.x) | `provider.track`, with the context that you give it: the SDK merges no contexts for it |
| Shutdown of providers (2.5) | `provider.shutdown`. `OpenFeature::shutdown` alone leaves clients that panic; `biatec_feature_provider::shutdown(&mut api)` resets the API and keeps them working |
| Failure of `initialize` (2.4) | `provider.start` |
| Default value and error code in the details (1.4) | An evaluation without a value is an `Err`. `detailed(flag, default, result)` gives the default, the reason and the error |
| Flags that are switched off | `Err` with `General("DISABLED")`, or `General("DEFAULT")` for a flag without a default variant; `detailed` turns both into the reason without an error |
| `PROVIDER_FATAL` code | `General("PROVIDER_FATAL")` |
| Domain given to the provider | The option `domain` |
| `null` in a structure | Members that are `null` are left out; a list with `null` is a `TYPE_MISMATCH` |
| Telemetry hook (Appendix D) | `TelemetryHook`, which gives each evaluation to your function; `without_value` and `without_context_id` |
| Logging hook (Appendix A) | In the SDK: `client.with_logging_hook(false)` |
| Isolated API instances (1.8) | In the SDK: `OpenFeature::default()` |
| Transaction context (3.3), multi-provider | Not available |

Integers and floating point numbers are kept apart: `get_int_value` of `2.5` is a `TYPE_MISMATCH`, of `2.0` it is 2, and `get_float_value` of an integer answers it.

## Tests

`cargo test -p biatec-feature-provider --features redis` runs the tests, the Gherkin suites of the specification (run `node scripts/fetch-conformance.mjs` first) and, with a Redis server at `REDIS_URL` (default `redis://127.0.0.1:6379`), the tests of the copy in Redis. `tests/real-edge.sh` runs a test against the edge of the all-in-one image.

Parts can be replaced for tests of an application or of the provider: `BiatecFeatureProvider::with_parts` takes a source of flags, a store of the copy, a clock and a collector of events.

## License

MIT. The schema in `proto/` is from [flagd](https://github.com/open-feature/flagd-schemas), see `proto/LICENSE`.
