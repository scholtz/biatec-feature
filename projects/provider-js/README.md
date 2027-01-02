# @biatec/feature-provider

An [OpenFeature](https://openfeature.dev) provider for Node.js servers. It reads the flags from the edge of Biatec Feature (the flagd sync stream, usually port 8013), evaluates them in your process with [`@openfeature/flagd-core`](https://github.com/open-feature/js-sdk-contrib/tree/main/libs/shared/flagd-core), and keeps working when the edge cannot be reached.

Not published to npm yet: build it from this repository (`npm ci`, `npm test`).

```js
import { OpenFeature } from '@openfeature/server-sdk';
import { BiatecFeatureProvider } from '@biatec/feature-provider';

await OpenFeature.setProviderAndWait(new BiatecFeatureProvider({
  address: 'edge.example.com:8013',
  key: process.env.FEATURE_SERVER_KEY,   // server key of the project
  project: 'shop',                       // not needed when the key belongs to one project
  copy: { directory: '/var/lib/myapp/flags' },
}));

const client = OpenFeature.getClient();
await client.getBooleanValue('new-checkout', false, { targetingKey: user.id, plan: user.plan });
```

## Start without an edge

With `copy`, the provider keeps the last flags in that directory. If the edge cannot be reached when the application starts, the provider starts from the copy and reports `STALE`. It goes on connecting, and when the edge answers it becomes `READY` and reports the changes. Without a copy, nothing is written, and a start without an edge fails as with any provider; the provider still recovers when the edge answers later.

| Situation at the start | Result |
|---|---|
| Edge answers | `READY`, the copy is updated |
| Edge cannot be reached, a copy exists | `STALE`, the flags of the copy |
| Edge cannot be reached, no usable copy | start fails after `connectTimeout`; `READY` when the edge answers |
| Edge refuses the key or the project | start fails, the copy is deleted and never used |

Rules for the copy:

- It is used only when the edge cannot be reached. A refusal (key revoked, project unknown) is never answered from the copy. A provider that is running and gets a refusal drops its flags and reports an error.
- The file is written to a temporary name and renamed, and only its owner can read it. The key is not in it. The name and the content say which edge, project and key the flags belong to, so a copy of another one is not used.
- A file that is missing, damaged, from another version of this package or owned by another user counts as no copy.
- `copy.maxAge` (milliseconds) leaves out older copies. The age is the time since the edge was last reachable: while it is, the copy is written again every `copy.refresh` (default five minutes), because the stream sends nothing when the flags do not change. Without `maxAge` a copy never expires, so a flag that was switched off after the copy was made is on in it. Choose a value that fits your risk.
- The sync stream is not signed. Whoever can write to the directory can change the flags of that application: give it to the service account of the application only.

## Experiments and tracking

With `url`, the address of the HTTP port of the edge (usually 8080), the provider does what `@biatec/feature-events` does for other providers. Its hook reports who is in an experiment, also though the edge does not see in-process evaluations, `client.track()` reaches the edge, and `OpenFeature.close()` delivers what is left. The key is the same.

```js
new BiatecFeatureProvider({ address: 'edge:8013', url: 'http://edge:8080', key, project: 'shop' });

client.track('purchase', { targetingKey: user.id }, { value: 49.9 });
```

Everything in the tracking details other than `value` is kept with the event, within [the limits of custom fields](../events-js#custom-fields). It can hold personal data: send only what may be stored.

Delivery is at least once: when the edge does not answer in time, the batch is sent again, and a metric may count twice if the edge had stored it. Do not combine this with `withTracking` or the hook of `@biatec/feature-events`: every event would be sent twice. Metrics are sent after the exposures that were recorded before them. Without `url` nothing is sent, and the provider says so once in its log. Contexts of up to 8 KiB leave the application with the exposure of flags that have a running experiment, so that the edge can decide who takes part.

## Reasons

The reasons are those of the edge over OFREP: `STATIC`, `TARGETING_MATCH`, `SPLIT` when a percentage split chose the variant, `DISABLED` and `DEFAULT`. `@openfeature/flagd-core` alone says `TARGETING_MATCH` for a split. The provider agrees with the edge for the cases in [reasons-vectors.json](../engine/tests/reasons-vectors.json), which both run. It says `TARGETING_MATCH` where the edge says `SPLIT` if `fractional` only takes part in a condition, or if another operator changes its result (for example `cat` with text before it). Flags that the GUI makes never do that.

## Options

| Option | Meaning |
|---|---|
| `address` | `host:port` of the flagd port of the edge |
| `key` | Server key. It is sent as `authorization: Bearer …`, so use `tls` outside a trusted network |
| `project` | Name of the project. Sent as the selector `flagSetId=<project>` |
| `tls` | `true` for the certificates of the system, `{ rootCerts }` for your own |
| `url` | Address of the HTTP port of the edge, for exposure and `track`. Without it nothing is sent. The key and the contexts of experiments go there: use `https` outside a trusted network |
| `flushInterval` | Milliseconds between deliveries of events. Default 5000 |
| `closeTimeout` | Milliseconds that `OpenFeature.close()` waits for the last events. Default 5000 |
| `copy` | `{ directory, maxAge?, refresh? }`, see above |
| `connectTimeout` | Milliseconds that the start waits for the edge before it looks at the copy. Default 2000 |
| `backoff`, `maxBackoff` | Pause between connection attempts, doubling. Default 500 and 30000 ms |
| `logger` | An OpenFeature logger. Nothing is logged without one |

The second argument of the constructor takes the parts that a test replaces: `source` (a `FlagSource`), `store` (a `CopyStore`), `collector` (a function that makes a `Collector`) and `now`.

A provider whose start failed (key refused, or no edge and no copy) keeps trying in the background and recovers when the edge answers. Close it with `OpenFeature.close()` to stop that.

Values that the edge adds to every evaluation (`CONTEXT_VALUES`, for example the region) win over those of your application, as with flagd.

A `Date` in the context, also inside plain objects and arrays, is compared as its ISO 8601 text, as over OFREP. A `Date` inside an instance of a class is not converted: put its text into the context. To find dates, each evaluation walks the plain objects and arrays of the context and runs their getters, so keep large data and lazy loading out of it.

[OpenFeature compliance](../../docs/OPENFEATURE.md); `npm run conformance` runs the Gherkin suites of the specification.

Specification: section 4.14 of [docs/SPECIFICATION.md](../../docs/SPECIFICATION.md).
