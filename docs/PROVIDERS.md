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
| `tls` | off | TLS with the certificate authorities that the platform trusts by default, or with only the root certificates given. For Node.js these are the list that comes with Node.js and `NODE_EXTRA_CA_CERTS`, not the store of the operating system (unless Node.js is started with `--use-system-ca`, or `GRPC_DEFAULT_SSL_ROOTS_FILE_PATH` names other ones). A port says in its README which ones it uses |
| `url` | none | Base address of the HTTP port of the edge, usually `http://…:8080`, for exposure and tracking. Without it nothing is sent, and the provider logs that once when something would have been sent |
| `flushInterval` | 5000 | Between deliveries of events |
| `closeTimeout` | 5000 | Longest wait for the last events on shutdown |
| `connectTimeout` | 2000 | How long `initialize` waits for the edge before it turns to the saved copy, or fails. Reading the copy comes on top (see 4) |
| `backoff`, `maxBackoff` | 500, 30000 | Pause between connection attempts |
| `copy` | off | Saved copy: one of `directory` or `redis`, with `maxAge` (none) and `refresh` (see 6) |
| `cache` | off | Evaluation cache, with `max` (1000) entries, a whole number of 0 or more; anything else is refused (see 7) |
| `domainScoped` | off | Declares the provider domain-scoped; the domain becomes part of the identity of the saved copy |
| `logger` | none | Where the provider logs; nothing is logged without one, or the logging of the platform at its usual levels |

The key is trimmed everywhere it is used: the header, the identity and the signature of the saved copy (a key read from a file often ends with a line break). *Trimmed* means that these characters, and no others, are removed from both ends, as ECMAScript `String.prototype.trim` does: U+0009 to U+000D, U+0020, U+00A0, U+1680, U+2000 to U+200A, U+2028, U+2029, U+202F, U+205F, U+3000 and U+FEFF. The trim functions of other languages differ (U+0085 and U+FEFF above all).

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

**A refusal and the saved copy.** An `initialize` that fails because the edge refuses MUST NOT fail before the deletion of the copy is done, or has failed: an application may end its process as soon as it has the error. The wait is limited (Node.js: `closeTimeout`), so that a store that does not answer cannot hold the start.

**`initialize` again.** While one is under way, another call shares its outcome. After one that ended: with flags loaded (also flags that arrived after a failed start) it returns at once; when fatal it fails as before; in the state `ERROR` without flags it starts a new attempt from nothing, as after a shutdown. It MUST NOT answer with a failure that is kept from an earlier attempt once flags have arrived.

**The time of `initialize`.** `connectTimeout` is not its longest duration when the copy is slow. The copy is read at once when the connection fails, otherwise at `connectTimeout`. A read that was begun early and gave nothing is tried once more at `connectTimeout`. So `initialize` takes at most `connectTimeout` plus two reads. A read from Redis is limited by `timeout` for the connection and for each command: up to twice `timeout`, also when a deletion that failed is done instead. A directory has no time limit of its own.

**`initialize` during shutdown.** The SDK does not wait for a provider that it replaces, and may initialize it again at once. A shutdown therefore resets the provider before it waits for anything, and an `initialize` that is called while it is under way starts a new run from nothing, which shares no state and no connection with the run that is closing. The writes of the closing run, and a deletion of the copy, are done before the new run writes or reads it. The closing run emits nothing on behalf of the new one, and its timers and answers do not touch it.

Shutdown stops the stream, delivers what is left of the events and waits for the writes of the copy (both together at most `closeTimeout`; writes that are still under way go on), closes what the provider opened once they are done, and leaves the provider as new: it can be initialized again. It is idempotent.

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

The walks of a port over a definition, such as this one and that of section 7, MUST take time in proportion to the document, not to what it is with every `$ref` written out. The flagd libraries may write references out in full (that of Node.js does); the edge limits what it accepts.

Where flagd libraries say `TARGETING_MATCH` for a split, the provider finds `SPLIT` so: when the flags are loaded, make a second copy of the definitions of the flags whose targeting uses `fractional` (also through `$evaluators` and `$ref`; a circle of references counts as none), in which every `{"fractional": …}` is replaced by the string `"\u0000biatec:split"`, and add a variant with that name. After an answer with `TARGETING_MATCH` from such a flag, evaluate the copy with the same context: if its variant is the marker, the reason is `SPLIT`. Where `fractional` only takes part in a condition, or another operator changes its result, the reason stays `TARGETING_MATCH`.

A port MUST give the value, variant and reason of every case in [reasons-vectors.json](../projects/engine/tests/reasons-vectors.json), which the engine of the edge runs too.

### Error codes

A provider answers these itself also when it is called without the SDK, such as by a multi-provider.

| Code | When |
|---|---|
| `PROVIDER_NOT_READY` | No `initialize` yet, one under way, or after a shutdown |
| `PROVIDER_FATAL` | The provider is fatal |
| `FLAG_NOT_FOUND` | No such flag, also in the state `ERROR` with no flags loaded |
| `TYPE_MISMATCH` | The value is not of the type asked for |
| `PARSE_ERROR` | The targeting of the flag cannot be read |
| `GENERAL` | Anything else, such as a variant that the flag does not have |

Evaluation never throws to the application and never returns another type than asked for.

In a language that tells integers from floating point numbers: an integer evaluation of a number with no fraction (`2.0`) answers it; of a number with a fraction, `TYPE_MISMATCH`, not a cut value. A float evaluation of an integer answers it. A structure evaluation answers objects. Such a language MUST pass the three `@numeric-coercion` scenarios of the conformance suite, which Node.js skips.

### Flag metadata

The metadata of the flag set and of the flag, as the flagd library gives it: values are booleans, strings and numbers. When it has `flagSetId` (the edge sets it to the project) and no `version`, the provider adds `version`: the first 16 hex characters of the SHA-256 of the `flag_configuration` text. The edge sends no `contextId`; telemetry uses the targeting key.

## 6. Saved copy of the flags

Opt-in. It is used **only** when the edge is unreachable at the start, never after a refusal. It holds the flags and `sync_context`, never the key.

**When it is written:** after each snapshot that differs from the one written (snapshots that arrive while a write is under way replace one another: only the latest waits); after the first snapshot that follows a start from the copy or an outage; and every `refresh` while ready (default: the smaller of 5 minutes and `maxAge / 4`, at least 1 s). Writes run one after another. A refusal deletes it, after the writes that are under way (see 4 for a refusal at the start).

**Age:** `savedAt` is when it was written, in milliseconds since 1970: a whole number from 0 to 253402300799999 (the end of the year 9999). A copy with anything else is no copy, with or without `maxAge`; it MUST NOT make the reader fail. With `maxAge`, a copy older than that, or more than 60 s in the future, is not used.

**Identity:** `id` is the SHA-256, in hex, of the compact JSON text (no spaces, see below) of `[address, project or "", sha256hex(trimmed key)]`, with the domain as a fourth item when domain-scoped. A copy with another `id` is not used.

*Compact JSON* is what ECMAScript `JSON.stringify` writes: no spaces; only `"`, `\` and the characters below U+0020 are escaped (`\b`, `\t`, `\n`, `\f`, `\r`, the others as `\u00xx` with lower case), and lone surrogates as `\udxxx`. `/`, `<`, `>`, `&`, U+2028, U+2029 and other non-ASCII characters are written as they are; several JSON libraries escape some of them by default. Every hash and `mac` is over the UTF-8 bytes of the text.

**Deletion.** A copy that has to be deleted is not used until it is gone, however long that takes: the deletion is noted before it is tried, done again before the copy is read, and forgotten only when it succeeded or a later write replaced the copy. The note is shared by everything in the process that uses the same copy (also a provider that is initialized again, or another instance), for the directory and for Redis. It does not outlast the process.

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

Every connect and command has a time limit (default 1000 ms), and commands are not queued while disconnected. A time limit does not take a command back: a `SET` that was given up can take effect after the `DEL` of a refusal, for example with a client that has more than one connection or sends again. When such a write ends, in whatever way, the provider MUST delete again if a deletion was asked for since the write began, and until then MUST NOT forget the note (see Deletion). A process that ends before that cannot do it. No failure of Redis stops or fails the provider. The Redis library is an optional dependency.

### Example

Address `edge.example.com:8013`, project `shop`, key `server-key` (a line break after it changes nothing), flags `{"flags":{}}`, context `{"region":"eu"}`, `savedAt` 1798900000000:

- `id`: `37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7`
- File: `37e3e56647df574cfffc0c37.json`
- Redis `body`: `{"id":"37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7","flags":"{\"flags\":{}}","context":{"region":"eu"},"savedAt":1798900000000}`
- Redis `mac`: `pixbWFzFzThokjynGDq82lhuNis/Ju7V4PgPzjRdxyQ=`

The order of the members of `body` is not significant to a reader, because the `mac` is over the string as stored.

A second one, with other characters and a domain. Project `shop`, domain `ž obchod <&>`, key `server-<&>-key` given as a tab, a space, the key, U+00A0 and a line break; flags `{"flags":{},"metadata":{"owner":"Žofia <&> /"}}`, context `{"city":"Košice"}`, the same address and `savedAt`:

- `id`: `f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd`
- File: `f4598100075c62b2e75f1c00.json`
- Redis `body`: `{"id":"f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd","flags":"{\"flags\":{},\"metadata\":{\"owner\":\"Žofia <&> /\"}}","context":{"city":"Košice"},"savedAt":1798900000000}`
- Redis `mac`: `aIyvz9kWEYf5RNOjbKWMpvy0Vtt3tPM5WbCnuYk3eII=`

## 7. Evaluation cache

Opt-in, in memory, bounded: at most `max` entries, the least recently used is dropped.

- **Key:** the type asked for, the flag key, and a canonical text of the whole merged context (map keys sorted). Not cached: a context that cannot be written faithfully (functions, instances of classes, numbers that are not finite, circles), one whose canonical text, with its names, brackets and escapes, is longer than 4096 characters, and one with maps or lists nested more than 32 deep, the context itself counted. The walk stops as soon as the limit is passed.
- **Not cached either:** errors; answers without a variant, and `DISABLED` answers (they hold the default of the caller); flags whose targeting may depend on the time.
- **Which targeting may depend on the time:** walk the targeting, every item of a list and every member (operator and argument) of an object, and follow `{"$ref": "name"}` into `$evaluators` (a circle, or a name that is not there, adds nothing). Each evaluator is looked at once, not once for each reference: written out, a document of a few kilobytes can be millions of times larger. The walk is needed only with the cache. It may depend on the time when it holds
  - an operator that is none of `var`, `missing`, `missing_some`, `if`, `==`, `===`, `!=`, `!==`, `!`, `!!`, `or`, `and`, `>`, `>=`, `<`, `<=`, `max`, `min`, `+`, `-`, `*`, `/`, `%`, `map`, `filter`, `reduce`, `all`, `none`, `some`, `merge`, `in`, `cat`, `substr`, `log`, `starts_with`, `ends_with`, `sem_ver`, `fractional`, `resolve` (every other member name of an object counts as an operator), or
  - a `var` whose name (the argument, or its first item when it is a list) is not a number and not a literal non-empty string: `{"var": ""}`, an empty list, `null` or a computed name read or may read everything, also the time; or
  - a `var` whose name begins with `$flagd` and is not exactly `$flagd.flagKey`.
- **Answer:** the same value (a copy), variant and metadata, with reason `CACHED`.
- **Emptied** whenever flags are loaded or dropped, from the edge or from a copy, and on shutdown.

Hooks run for cached answers as for others, so no exposure is lost.

## 8. Exposure and tracking

With `url`. `POST {url}/v1/events` with `Content-Type: application/json` and `Authorization: Bearer <key>`:

```json
{
  "exposures": [{ "flag": "checkout", "variant": "on", "targetingKey": "user-1", "context": { "targetingKey": "user-1", "plan": "pro" } }],
  "metrics": [{ "name": "purchase", "targetingKey": "user-1", "value": 49.9, "fields": { "currency": "EUR", "items": 3 } }]
}
```

The edge answers 202. It refuses the whole batch (400) for an unknown member at the top, more than 1000 events, a metric name that is empty or longer than 100 bytes, a value beyond ±1e15, or a NUL character in a metric name or a variant, and a body that is not valid JSON (half of a surrogate pair is not); the body limit is 256 KiB.

**Exposure**, in an `after` hook, when there is a variant and a non-empty string `targetingKey`, and the flag metadata has `experiment` (the edge decided: no `context`) or `biatecExposure` = `true` (in-process: send the context, and the edge decides who takes part). A context longer than 8192 bytes of JSON, or that cannot be written, means no exposure.

- A flag key, variant or targeting key with half of a surrogate pair, or a context with one in a name or a text, means no exposure; so does a metric with one in its name or targeting key: the event is left out, and the others are delivered. The edge cannot read such a text and refuses the whole batch.
- An exposure counts as reported only once it is in the queue: while the queue is full, it is not remembered.
- Report each combination of flag, variant, targeting key and measurement (`experiment`, otherwise `biatecMeasurement`) once; with a context, each different context, at most 3 times per combination. Keep at most 10,000 remembered and queued events, and 1000 queued contexts. The limits also hold when a batch that was not delivered is put back in front: the newest events beyond them are dropped, and a dropped exposure is not remembered.

**Metric**, from `track` of the SDK: the name, the targeting key and the value (1 when none is given). Events without a targeting key are left out. A name must be 1 to 100 bytes and the value finite and within ±1e15. What else the application gives to `track` are the custom fields of the event (requirement 6.2.2).

**Custom fields:** all tracking details except `value`, sent as the object `fields` of the metric: booleans, strings, numbers, nulls, structures and lists, written as JSON when `track` is called, so that a later change by the application is not sent. Without any, leave `fields` out. The limits, the same in the edge:

- at most 20 fields, not counting what is inside them;
- names of at most 100 bytes of UTF-8, at every level;
- at most 5 levels of structures and lists, counting the object `fields` as the first;
- at most 2048 bytes of UTF-8 as compact JSON;
- no NUL and no half of a surrogate pair in a name or a string.

An event beyond the limits, or whose fields cannot be written, MUST still be sent, without `fields`; count it, so that the application can see that it happens. Do not rely on the edge for this: it leaves out the fields that it finds beyond the limits, but text that it cannot read makes it refuse the whole batch. The fields are not hashed, as the targeting key is: the documentation of a port says that they can hold personal data. An edge from before ignores them.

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
