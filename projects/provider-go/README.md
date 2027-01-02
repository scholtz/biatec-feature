# Biatec Feature provider for Go

The [OpenFeature](https://openfeature.dev) server provider of Biatec Feature for Go. It evaluates
flags inside your application, with the engine of the edge, on the flags that the edge sends over
the sync protocol of flagd. It follows [docs/PROVIDERS.md](../../docs/PROVIDERS.md).

Needs Go 1.26 and `github.com/open-feature/go-sdk` 1.21. No cgo: the engine is a WebAssembly
module that runs in [wazero](https://wazero.io).

```sh
go get github.com/scholtz/biatec-feature/projects/provider-go@v1.2.0
```

## Use

```go
import (
	"context"
	"os"

	"github.com/open-feature/go-sdk/openfeature"
	biatec "github.com/scholtz/biatec-feature/projects/provider-go"
)

provider, err := biatec.New(biatec.Options{
	Address: "localhost:8013",
	Key:     os.Getenv("BIATEC_SDK_KEY"), // a server key
	URL:     "http://localhost:8080",     // for exposures and tracking
})
if err != nil {
	return err
}
if err := openfeature.SetProviderAndWait(provider); err != nil {
	return err // it keeps trying, and evaluations answer with your defaults meanwhile
}
defer openfeature.Shutdown()

client := openfeature.NewDefaultClient()
user := openfeature.NewEvaluationContext("user-1", map[string]any{"plan": "pro"})
enabled := client.Boolean(context.Background(), "checkout", false, user)
client.Track(context.Background(), "purchase", user,
	openfeature.NewTrackingEventDetails(49.9).Add("currency", "EUR"))
```

The targeting key and the custom fields of tracked events are stored as they are sent. Custom
fields can hold personal data: send only what may be stored.

## Options

A zero duration means the default.

| Option | Default | Meaning |
|---|---|---|
| `Address` | required | `host:port` of the flagd sync port of the edge |
| `Key` | required | Server SDK key |
| `Project` | none | Name of the project, when the key belongs to several |
| `TLS` | off | `&biatec.TLSOptions{}` for the certificates of the system, or with `RootCertificates` in PEM |
| `URL` | none | HTTP address of the edge, for exposures and tracking |
| `FlushInterval` | 5 s | Between deliveries of events |
| `CloseTimeout` | 5 s | Longest wait on shutdown |
| `ConnectTimeout` | 2 s | Wait for the edge at the start, before the saved copy or an error |
| `Backoff`, `MaxBackoff` | 500 ms, 30 s | Pause between connection attempts |
| `Copy` | off | Saved copy of the flags, in `Directory` or `Redis`, with `MaxAge` and `Refresh` |
| `Cache` | off | `&biatec.CacheOptions{}`: evaluation cache, `Max` 1000 entries |
| `Domain` | none | Declares the provider domain-scoped, for this domain |
| `Logger` | none | A `*slog.Logger` |
| `Source`, `Store`, `Clock`, `Collector` | | Replace parts of the provider, for tests |

### Copy in Redis

go-redis is compiled only when you import the `redisstore` package.

```go
import "github.com/scholtz/biatec-feature/projects/provider-go/redisstore"

redis, err := redisstore.URL("rediss://:password@redis:6379", 0) // closed by the provider
// or: redis := &biatec.RedisOptions{Client: redisstore.New(yourClient)}
provider, err := biatec.New(biatec.Options{
	Address: address, Key: key,
	Copy: &biatec.CopyOptions{Redis: redis, MaxAge: 24 * time.Hour},
})
```

## In Go

- `Int` and `Float` evaluations are kept apart: `2.0` is an integer, `1.5` asked for as an
  integer is `TYPE_MISMATCH`. Integers keep all 64 bits. A structure is a `map[string]any` with
  `float64` numbers, as `encoding/json` gives them.
- Dates in the context (`time.Time`) are evaluated as ISO 8601 text in UTC with milliseconds,
  also inside maps and slices. A date inside a struct of your own is written as `encoding/json`
  writes it. `NaN` and infinity are `null`.
- A tracked event has the value 1 when you give `openfeature.TrackingEventDetails{}`.
  `NewTrackingEventDetails(0)` sends 0. The zero value cannot take `Add`.
- A tracked event with custom fields beyond the limits is sent without them, and an exposure with
  a context that is too large is not sent, nor is an event whose targeting key is not valid UTF-8.
  `provider.EventLosses()` counts them.
- `biatec.TelemetryHook` is the telemetry hook of Appendix D, on the event of the `telemetry`
  package of the SDK. The SDK has the logging hook (`openfeature/hooks`) and isolated API
  instances (`openfeature/isolated`).

## Gaps of the SDK (go-sdk 1.21.0)

Each has a test in [conformance](conformance/sdk_test.go) that fails once the SDK closes it.

- **Multi-provider.** It neither initializes a provider that has hooks nor forwards its events
  and tracking. Give it `biatec.ForMultiProvider(provider)`, which has no hooks and does their
  work in the evaluations.
- **Events of the start run handlers twice.** The provider emits `PROVIDER_READY` and
  `PROVIDER_ERROR` itself, as the specification asks, and the SDK cannot be told not to as well.
- **Domain scope (1.1.8.1).** The SDK lets one instance be set for several domains, also with
  `Domain`. The provider cannot see the domain it is set for.
- **Shutdown (1.6.2, 1.7.6).** `api.Shutdown` of an isolated instance keeps its context and
  hooks, and a client made before still says `READY`. Its evaluations answer
  `PROVIDER_NOT_READY`. Make a new instance instead of using one again.
- The SDK records the result of the start on its own goroutine. The provider holds the events
  that follow a start for 50 ms, so that the state of the client ends as the last one says.

## Test

```sh
node ../../scripts/fetch-conformance.mjs   # from the root of the repository: the Gherkin suites
BIATEC_TEST_REDIS_URL=redis://localhost:6379 go test ./...
bash e2e/run.sh                            # against the published images; needs Docker and jq
```

Releases: [PUBLISHING.md](PUBLISHING.md).
