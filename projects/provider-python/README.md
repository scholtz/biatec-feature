# biatec-feature-provider

The [OpenFeature](https://openfeature.dev) provider of [Biatec Feature](https://github.com/scholtz/biatec-feature) for Python server applications. It takes the flags from the edge over the flagd sync protocol and evaluates them in the process, with the engine of the edge as a WebAssembly module, so that it answers as the edge does.

Python 3.10 or newer, [openfeature-sdk](https://pypi.org/project/openfeature-sdk/) 0.11.

```sh
pip install biatec-feature-provider          # with the saved copy in Redis: "biatec-feature-provider[redis]"
```

```python
from openfeature import api
from openfeature.evaluation_context import EvaluationContext
from openfeature.track import TrackingEventDetails
from biatec_feature_provider import BiatecFeatureProvider, DirectoryCopy

api.set_provider_and_wait(BiatecFeatureProvider(
    "edge.example.com:8013",                    # the flagd sync port of the edge
    "your-server-sdk-key",
    tls=True,
    url="https://edge.example.com",             # for exposures and tracking
    copy=DirectoryCopy(directory="/var/lib/app/flags"),
))

client = api.get_client()
context = EvaluationContext("user-1", {"plan": "pro"})
if client.get_boolean_value("checkout", False, context):
    ...
client.track("purchase", context, TrackingEventDetails(49.9, {"currency": "EUR"}))

api.shutdown()                                  # delivers the last events
```

## Options

All are keyword arguments, except `address` and `key`. Durations are seconds.

| Option | Default | Meaning |
|---|---|---|
| `address` | required | `host:port` of the flagd sync port of the edge, usually 8013 |
| `key` | required | Server SDK key |
| `project` | none | Name of the project, when the key does not belong to one |
| `tls` | `False` | `True` for gRPC's and the system's root certificates ([what is trusted](#what-tls-trusts)), or the root certificates as PEM `bytes` |
| `url` | none | Address of the HTTP port of the edge, for exposures and `track`. Without it nothing is sent |
| `flush_interval` | 5 | Between deliveries of events |
| `close_timeout` | 5 | Longest wait on shutdown |
| `connect_timeout` | 2 | How long the start waits for the edge before it uses the copy, or fails |
| `backoff`, `max_backoff` | 0.5, 30 | Pause between connection attempts, doubling |
| `copy` | off | `DirectoryCopy(directory=…, max_age=…, refresh=…)` or `RedisCopy(url=… or client=…, prefix=…, timeout=…, max_age=…, refresh=…)` |
| `cache` | `False` | `True` or `CacheOptions(max=1000)`: repeated evaluations answer with the reason `CACHED` until the flags change |
| `domain_scoped`, `domain` | `False`, none | The saved copy belongs to one domain, see below |
| `logger` | `biatec_feature_provider` | A `logging.Logger` |
| `source`, `store`, `collector`, `clock` | | Replace a part of the provider, for example in a test |

What the provider does in each situation (start, outage, refused key, saved copy, cache, events) is the [provider contract](https://github.com/scholtz/biatec-feature/blob/main/docs/PROVIDERS.md).

## Flags and types

- `get_integer_value` and `get_float_value` are separate. A number without a fraction (`2.0`) answers an integer evaluation, a number with a fraction is `TYPE_MISMATCH`; a float evaluation of an integer answers it.
- `get_object_value` answers objects (`dict`). A flag whose value is a list is `TYPE_MISMATCH`, as on the edge for flagd providers.
- A `datetime` in the context is compared as its ISO 8601 text in UTC (`2027-01-02T15:04:05.000Z`); one without a zone is local time.
- The flag metadata is a `dict` that cannot be changed.

## Events, threads and processes

The provider is thread safe, and the `_async` methods of the SDK work with it: an evaluation does no input or output. One instance of the engine is used from one thread at a time.

The SDK runs event handlers on threads of its own. It announces `PROVIDER_READY` or `PROVIDER_ERROR` after `initialize`, and the provider does so too, as the contract asks: **handlers of these two events run twice at a start**.

### What `tls` trusts

For the sync stream, `tls=True` trusts all of these together:

- the root certificates that come with gRPC (`grpc/_cython/_credentials/roots.pem`);
- the certificates that Python loads by default: the `ROOT` and `CA` stores of Windows, elsewhere the system's certificate file, or the file named by `SSL_CERT_FILE`;
- the PEM files in the directories of `SSL_CERT_DIR`, when it is set (without it, the system's certificate directory is read only where there is no certificate file).

An authority that is only in the macOS keychain is not found: name its file in `SSL_CERT_FILE`, or pass it as `tls`. When `GRPC_DEFAULT_SSL_ROOTS_FILE_PATH` is set, that file alone is trusted. With `tls=b"…"` (PEM), those certificates alone are trusted.

Exposures and tracked events go to `url` with the standard library of Python, which trusts what Python trusts and not the list of gRPC.

Threads and gRPC connections do not survive `fork`. A forked child does not hang on the locks of its parent, but its flags do not change any more. With pre-forking servers (gunicorn `--preload`, `multiprocessing`) set the provider in each worker, for example in `post_fork`.

## Hooks and helpers

The SDK has the logging hook (`openfeature.hook.logging_hook.LoggingHook`), checks the types that providers answer, and `openfeature.api.shutdown()` resets hooks, handlers, context and propagator. This package adds what is missing:

```python
from biatec_feature_provider import freeze_metadata, telemetry_hook

api.add_hooks([telemetry_hook(lambda name, attributes, body:       # Appendix D
                              span.add_event(name, {**attributes, **body}),
                              exclude_value=True, exclude_context_id=True)])
client = freeze_metadata(api.get_client())                        # hooks cannot change the metadata
```

The value and the targeting key can be personal data, and so can the custom fields of tracked events.

## What openfeature-sdk 0.11 lacks

These cannot be added by a provider:

- **Isolated API instances** (specification 1.8): the API is module state.
- **Domain-scoped providers** (1.1.8, 2.4.3): the SDK neither passes the domain to `initialize` nor refuses to bind a provider to a second one. With `domain_scoped=True`, give the domain as `domain="…"` too, and bind the provider to that domain only.
- **A marker for providers that emit their own lifecycle events** (2.8): hence the handlers that run twice.
- **A multi-provider**: there is none to test in.

## Development

```sh
pip install -e ".[redis]" pytest pytest-bdd pytest-cov grpcio-tools
REDIS_URL=redis://127.0.0.1:6379 python -m pytest --cov     # unit tests
node ../../scripts/fetch-conformance.mjs                    # once
python -m pytest conformance                                # the Gherkin suites of the specification
python -m pytest e2e                                        # the real edge, needs Docker
```

The build copies [the engine module](https://github.com/scholtz/biatec-feature/blob/main/docs/ENGINE-WASM.md) into the wheel and the sdist. Releases: [PUBLISHING.md](PUBLISHING.md).

MIT licence.
