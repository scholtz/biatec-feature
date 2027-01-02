# Biatec providers: the contract

What an OpenFeature provider of Biatec Feature does, in every language. The Node.js provider, [projects/provider-js](../projects/provider-js), is the reference: where this document and its code differ, that is a fault in one of them. The words MUST, SHOULD and MAY are used as in the [OpenFeature specification](https://github.com/open-feature/spec/tree/v0.9.0/specification), version 0.9.0, which every provider also has to meet.

This is the contract of a **server** provider (dynamic context) that evaluates in the process. Client-side (static context) providers are not covered.

## 1. Names

| Item | Value |
|---|---|
| Provider metadata name | `Biatec Feature` |
| Paradigm | server |
| Lifecycle marker | where the SDK has a way for a provider to say that it emits its own lifecycle events, the provider uses it |

The metadata is immutable.

## 2. Options

Names follow the conventions of the language. Durations are in milliseconds here; a port MAY use the duration type of its language.

| Option | Default | Meaning |
|---|---|---|
| `address` | required | `host:port` of the flagd sync port of the edge, usually 8013 |
| `key` | required | Server SDK key |
| `project` | none | Name of the project, sent as a selector. Not needed when the key belongs to one |
| `tls` | off | System certificates, or the root certificates given |
| `url` | none | Base address of the HTTP port of the edge, usually `http://…:8080`, for exposure and tracking. Without it nothing is sent, and the provider logs that once when something would have been sent |
| `flushInterval` | 5000 | Between deliveries of events |
| `closeTimeout` | 5000 | Longest wait for the last events on shutdown |
| `connectTimeout` | 2000 | Longest wait of `initialize` for the edge before the saved copy is used, or the start fails |
| `backoff`, `maxBackoff` | 500, 30000 | Pause between connection attempts |
| `copy` | off | Saved copy: one of `directory` or `redis`, with `maxAge` (none) and `refresh` (see 6) |
| `cache` | off | Evaluation cache, with `max` (1000) entries (see 7) |
| `domainScoped` | off | Declares the provider domain-scoped; the domain becomes part of the identity of the saved copy |
| `logger` | none | Where the provider logs; nothing is logged without one, or the logging of the platform at its usual levels |

The key is trimmed of white space everywhere it is used: the header, the identity and the signature of the saved copy (a key read from a file often ends with a line break).

## 3. Sync protocol

gRPC, service `flagd.sync.v1.FlagSyncService`, [sync.proto](../projects/provider-js/proto/sync.proto). The provider calls `SyncFlags` once and keeps the stream.

| Part | Value |
|---|---|
| Request | `provider_id` empty. The deprecated field `selector` is not set |
| Metadata `authorization` | `Bearer <key>` |
| Metadata `flagd-selector` | `flagSetId=<project>`, only with `project` |
| Keepalive | ping every 30 s |
| Largest message accepted | 128 MiB |
| `flag_configuration` | All flags of the project as one flagd JSON document. Each message replaces the one before |
| `sync_context` | A `google.protobuf.Struct` with the context values of the edge (see 5), possibly absent |

The edge sends a message at once and after every change. It sends nothing while nothing changes.

### When the stream fails

| Status | Meaning | Class |
|---|---|---|
| `UNAUTHENTICATED`, `PERMISSION_DENIED` | The key is not valid, was revoked, or its organization is blocked | **refused** |
| `NOT_FOUND`, `INVALID_ARGUMENT` | No such project, or a selector is needed | **refused** |
| any other status, such as `UNAVAILABLE` or `RESOURCE_EXHAUSTED` (free requests used up); the end of the stream | The edge cannot serve for now | **unreachable** |

After either, the provider opens the stream again after a pause that starts at `backoff` and doubles up to `maxBackoff`; a stream that lasted 10 s or longer resets the pause. A refusal is retried too: a blocked organization gets its keys back when it is unblocked, and a new key may reach an edge later.

The settings can be such that no attempt can be made at all (a key that cannot be a header value, certificates that cannot be read). That is **fatal**: nothing is retried.

A configuration that cannot be read (not JSON, no `flags` object) is logged and ignored; the flags before stay.

## 4. States, events and start

The provider emits its events itself (requirements 2.8.1 to 2.8.3), also when its SDK emits events for `initialize` as well. Handlers of such an SDK then run twice; that is expected (Appendix E) and is documented to the user.

`initialize` returns or fails as follows. The event is emitted **before** it returns or fails.

| At the start | `initialize` | Event | Status |
|---|---|---|---|
| The edge sends flags | returns | `READY` | `READY` |
| Unreachable, a usable copy exists: at once on a failed connection, otherwise after `connectTimeout` | returns | `READY`, then `STALE` right after it returned | `STALE` |
| Unreachable, no usable copy, for `connectTimeout` | fails, `GENERAL` | `ERROR` with `GENERAL` | `ERROR` |
| Refused | fails, `GENERAL` | `ERROR` with `GENERAL` | `ERROR` |
| Settings that cannot be used | fails, `PROVIDER_FATAL` | `ERROR` with `PROVIDER_FATAL` | `FATAL` |
| Shut down while starting | fails | `ERROR` with `GENERAL` | — |

While running:

| What happens | Event | Status | Flags |
|---|---|---|---|
| Unreachable | `STALE`, once | `STALE` | Those loaded are used |
| Flags arrive again | `READY` | `READY` | Replaced |
| Refused | `ERROR` with `GENERAL`, once | `ERROR` | Dropped, the saved copy is deleted; evaluations answer `FLAG_NOT_FOUND` with the default value |
| Flags arrive after `ERROR` (also after a failed start) | `READY` | `READY` | Replaced |
| Flags differ from those before, also the first ones after a copy | `CONFIGURATION_CHANGED` with `flagsChanged` | unchanged | — |
| Anything after fatal | nothing | `FATAL` | Ignored |

Error events have a message and an error code. `FATAL` is terminal.

Shutdown stops the stream, delivers what is left of the events (up to `closeTimeout`), waits for a write of the copy, closes what the provider opened, and leaves the provider as new: it can be initialized again. It is idempotent.

## 5. Evaluation

Flags are in the [flagd format](https://flagd.dev/reference/flag-definitions/), evaluated as the in-process provider of flagd does: JsonLogic targeting with `$evaluators` and `$ref`, the operators `fractional`, `sem_ver`, `starts_with`, `ends_with`, and the properties `$flagd.flagKey` and `$flagd.timestamp` (seconds). A port SHOULD use the flagd evaluation library of its language, and MUST pass the [flagd testbed](https://github.com/open-feature/flagd-testbed) for in-process evaluation.

### Context

1. The context of the SDK (merged as the specification says).
2. The values of `sync_context` are added **on top**: the edge wins over the application. In OpenFeature this is a `before` hook of the provider.
3. A date and time value is evaluated as its ISO 8601 text in UTC with milliseconds (`2027-01-02T15:04:05.000Z`), as over OFREP, also inside maps and lists. The text is what date conditions compare.

### Reasons

| Reason | When |
|---|---|
| `STATIC` | No targeting |
| `TARGETING_MATCH` | Targeting chose the variant |
| `SPLIT` | A percentage split (`fractional`) chose the variant |
| `DEFAULT` | Targeting answered `null`; the default variant of the flag, or without one the default of the application |
| `DISABLED` | The flag is switched off; the default value of the application, no variant, no error code |
| `CACHED` | The answer is from the cache of the provider |
| `ERROR` | With an error code; the default value of the application |

Where flagd libraries say `TARGETING_MATCH` for a split, the provider finds `SPLIT` so: when the flags are loaded, make a second copy of the definitions of the flags whose targeting uses `fractional` (also through `$evaluators` and `$ref`; a circle of references counts as none), in which every `{"fractional": …}` is replaced by the string `"\u0000biatec:split"`, and add a variant with that name. After an answer with `TARGETING_MATCH` from such a flag, evaluate the copy with the same context: if its variant is the marker, the reason is `SPLIT`. Where `fractional` only takes part in a condition, or another operator changes its result, the reason stays `TARGETING_MATCH`.

A port MUST give the value, variant and reason of every case in [reasons-vectors.json](../projects/engine/tests/reasons-vectors.json), which the engine of the edge runs too.

### Error codes

| Code | When |
|---|---|
| `PROVIDER_NOT_READY` | Evaluation before the provider is ready, where the SDK does not answer it itself |
| `PROVIDER_FATAL` | The provider is fatal, where the SDK does not answer it itself |
| `FLAG_NOT_FOUND` | No such flag, also when no flags are loaded |
| `TYPE_MISMATCH` | The value is not of the type asked for |
| `PARSE_ERROR` | The targeting of the flag cannot be read |
| `GENERAL` | Anything else, such as a variant that the flag does not have |

Evaluation never throws to the application and never returns another type than asked for.

In a language that tells integers from floating point numbers: an integer evaluation of a number with no fraction (`2.0`) answers it; of a number with a fraction, `TYPE_MISMATCH`, not a cut value. A float evaluation of an integer answers it. A structure evaluation answers objects. Such a language MUST pass the three `@numeric-coercion` scenarios of the conformance suite, which Node.js skips.

### Flag metadata

The metadata of the flag set and of the flag, as the flagd library gives it: values are booleans, strings and numbers. When it has `flagSetId` (the edge sets it to the project) and no `version`, the provider adds `version`: the first 16 hex characters of the SHA-256 of the `flag_configuration` text. The edge sends no `contextId`; telemetry uses the targeting key.

## 6. Saved copy of the flags

Opt-in. It is used **only** when the edge is unreachable at the start, never after a refusal. It holds the flags and `sync_context`, never the key.

**When it is written:** after each snapshot that differs from the one written; after the first snapshot that follows a start from the copy or an outage; and every `refresh` while ready (default: the smaller of 5 minutes and `maxAge / 4`, at least 1 s). Writes run one after another. A refusal deletes it, after the writes that are under way.

**Age:** `savedAt` is when it was written, in milliseconds since 1970. With `maxAge`, a copy older than that, or more than 60 s in the future, is not used.

**Identity:** `id` is the SHA-256, in hex, of the compact JSON text (no spaces, nothing escaped that JSON does not require) of `[address, project or "", sha256hex(trimmed key)]`, with the domain as a fourth item when domain-scoped. A copy with another `id` is not used.

Anything that is not as described counts as no copy. Reading never fails the application; a failed write is logged and tried again at the next one.

### Directory

File `<first 24 characters of id>.json` in the directory:

```json
{"version":1,"id":"…","flags":"{\"flags\":{…}}","context":{"region":"eu"},"savedAt":1798900000000}
```

Written to a temporary file in the same directory and renamed. The directory is created with mode `0700`, the file is `0600`. On systems with file owners, a file of another user is not used.

### Redis

For containers without a disk that outlives them. Key `biatec:feature:copy:<id>` (the prefix is an option), value:

```json
{"version":1,"body":"{\"id\":\"…\",\"flags\":\"…\",\"context\":{…},\"savedAt\":1798900000000}","mac":"<base64>"}
```

`body` is a JSON **string**; `mac` is HMAC-SHA256 of the bytes of that string with the trimmed SDK key as the key. A value whose `mac` does not match is not used: someone who can write to Redis and does not have the key cannot change the flags (they can delete the copy, or put back an older one). `context` is left out when there is none. With `maxAge`, the key is set to expire after it (`PX`).

Every connect and command has a time limit (default 1000 ms), and commands are not queued while disconnected. No failure of Redis stops or fails the provider. A deletion that failed is remembered, and done before the copy is read again; it is not remembered across restarts. The Redis library is an optional dependency.

### Example

Address `edge.example.com:8013`, project `shop`, key `server-key` (a line break after it changes nothing), flags `{"flags":{}}`, context `{"region":"eu"}`, `savedAt` 1798900000000:

- `id`: `37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7`
- File: `37e3e56647df574cfffc0c37.json`
- Redis `body`: `{"id":"37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7","flags":"{\"flags\":{}}","context":{"region":"eu"},"savedAt":1798900000000}`
- Redis `mac`: `pixbWFzFzThokjynGDq82lhuNis/Ju7V4PgPzjRdxyQ=`

The order of the members of `body` is not significant to a reader, because the `mac` is over the string as stored.

## 7. Evaluation cache

Opt-in, in memory, bounded: at most `max` entries, the least recently used is dropped.

- **Key:** the type asked for, the flag key, and a canonical text of the whole merged context (map keys sorted). A context that cannot be written faithfully (functions, instances of classes, numbers that are not finite, circles) or whose text is longer than 4096 characters is not cached.
- **Not cached:** errors; answers without a variant, and `DISABLED` answers (they hold the default of the caller); flags whose targeting reads `$flagd.timestamp` or the whole of `$flagd`, reads a name that is computed, or uses an operator the provider does not know as depending on its arguments only. References are followed.
- **Answer:** the same value (a copy), variant and metadata, with reason `CACHED`.
- **Emptied** whenever flags are loaded or dropped, from the edge or from a copy, and on shutdown.

Hooks run for cached answers as for others, so no exposure is lost.

## 8. Exposure and tracking

With `url`. `POST {url}/v1/events` with `Content-Type: application/json` and `Authorization: Bearer <key>`:

```json
{
  "exposures": [{ "flag": "checkout", "variant": "on", "targetingKey": "user-1", "context": { "targetingKey": "user-1", "plan": "pro" } }],
  "metrics": [{ "name": "purchase", "targetingKey": "user-1", "value": 49.9 }]
}
```

The edge answers 202. It refuses the whole batch (400) for an unknown member at the top, more than 1000 events, a metric name that is empty or longer than 100 bytes, a value beyond ±1e15, or a NUL character; the body limit is 256 KiB.

**Exposure**, in an `after` hook, when there is a variant and a non-empty string `targetingKey`, and the flag metadata has `experiment` (the edge decided: no `context`) or `biatecExposure` = `true` (in-process: send the context, and the edge decides who takes part). A context longer than 8192 bytes of JSON, or that cannot be written, means no exposure.

- Report each combination of flag, variant, targeting key and measurement (`experiment`, otherwise `biatecMeasurement`) once; with a context, each different context, at most 3 times per combination. Keep at most 10,000 remembered and queued events, and 1000 queued contexts.

**Metric**, from `track` of the SDK: the name, the targeting key and the value (1 when none is given). Events without a targeting key are left out. A name must be 1 to 100 bytes and the value finite and within ±1e15. How custom fields of a tracked event are sent (requirement 6.2.2) is defined by the change that adds them to the edge.

**Delivery:** every `flushInterval`, one request at a time, at most 1000 events, 200,000 bytes and 50 events with a context per request. A metric MUST NOT be sent before an exposure that was recorded before it. Network errors, 429 and 5xx: keep the events and try again later. Any other status: drop them. Delivery is at least once. Request time limit 10 s. Never block or fail an evaluation.

## 9. With the SDK

Where the SDK of the language lacks the following, the provider package ships it, as a helper that the application opts into:

| Helper | For |
|---|---|
| Logging hook | Appendix A |
| Telemetry hook: one `feature_flag.evaluation` event per evaluation, with an option to leave out the value and the context id | Appendix D |
| Type check hook (other providers) | 1.3.4 |
| Shutdown that also resets hooks, handlers, context and the transaction context propagator, and leaves clients `NOT_READY` | 1.6.2, 1.7.6 |
| Factory of isolated API instances, in a module of its own | 1.8 |
| Immutable metadata in the hook context | 4.2.2 |

A helper is only written for what the SDK of that language really lacks, and each has a test that shows the gap and that the helper closes it. A port that cannot close a gap says so in its README.

## 10. What a port has to pass

- The Gherkin suites of Appendix B and the provider conformance suite, with the SDK of the language, against a server that speaks the sync protocol (see [conformance](../projects/provider-js/conformance)). `node scripts/fetch-conformance.mjs` downloads them at the fixed commits.
- [reasons-vectors.json](../projects/engine/tests/reasons-vectors.json).
- Tests for each row of the tables in sections 3, 4, 6, 7 and 8, with Redis tested against a real server.
- The provider inside the multi-provider of the SDK, where there is one.
- An end-to-end test against the real edge.
- Line coverage of at least 95%.
