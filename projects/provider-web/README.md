# @biatec/feature-provider-web

[![Provider for browsers coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=provider-web)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=provider-web)

The [OpenFeature](https://openfeature.dev/) provider for browsers, for `@openfeature/web-sdk`. It fetches the values of all flags for one context from the Biatec Feature edge over [OFREP](https://github.com/open-feature/protocol), and evaluations read them without the network.

- **Starts without the edge.** The values are kept in `localStorage`. A page that was opened before starts with them at once, with the reason `CACHED`; the provider is `STALE` until the edge has confirmed them.
- **Live changes.** It listens on the change stream of the edge (`/ofrep/v1/stream`) and fetches with `If-None-Match`, so an unchanged answer is `304`.
- **Context changes.** `OpenFeature.setContext` fetches the values of the new context. The provider is `RECONCILING` meanwhile.
- **Experiments.** It reports who saw which variant, and `client.track()` reaches the edge.
- **Polite.** After `429` or `503` it waits as `Retry-After` says.

The package is not on npm yet. Until then, build it in this repository:

```bash
(cd projects/events-js && npm ci) && (cd projects/provider-web && npm ci && npm pack)
```

and install the `.tgz` file in your application, next to `@openfeature/web-sdk` and `@openfeature/core`.

## Use

```ts
import { OpenFeature } from '@openfeature/web-sdk';
import { BiatecFeatureWebProvider } from '@biatec/feature-provider-web';

await OpenFeature.setProviderAndWait(
  new BiatecFeatureWebProvider({ baseUrl: 'https://flags.example.com', clientKey: '<client SDK key>' }),
  { targetingKey: user.id, plan: user.plan },
);

const client = OpenFeature.getClient();
if (client.getBooleanValue('new-checkout', false)) { /* ... */ }
client.track('purchase', { value: 49.9 });

await OpenFeature.setContext({ targetingKey: other.id }); // after a sign-in, for example
```

Use a **client** key. It is public, and it sees only the flags that are marked as visible to clients. The edge has to allow the origin of your page (`CORS_ORIGINS`).

Do not add the hook of `@biatec/feature-events`, and do not wrap the provider with `withTracking`: the provider contains both, and every event would be sent twice.

## Options

| Option | Default | Use |
|---|---|---|
| `baseUrl`, `clientKey` | required | The HTTP port of the edge, and a client SDK key |
| `cache` | `localStorage` | Any object with `getItem`, `setItem` and `removeItem`, which may return promises; `false` keeps nothing |
| `maxAge` | 30 days | Older values of the cache are not used, in milliseconds |
| `timeout` | 10000 | Milliseconds that one request may take |
| `stream` | `true` | `false` does not open the change stream |
| `staleAfter` | 5000 | Milliseconds without the stream after which the provider is `STALE` |
| `pollInterval` | 60000 | Milliseconds between requests when there is no stream, or while it is lost; 0 does not poll |
| `sendEvents` | `true` | `false` sends no exposures and no tracked events |
| `flushInterval` | 5000 | Milliseconds between deliveries of events |
| `lifecycleEvents` | `true` | See [events](#events) |
| `logger`, `fetch` | none, the one of the browser | |

## What is kept, and what happens when something fails

The cache holds, for each edge, key and domain, the values of the last five users (all contexts without a targeting key share one of these places): the values, their variants and metadata, and the `ETag`. Whoever uses the browser can read the values, as with everything that a client key shows.

A user is told by the targeting key, and without one by the whole context: then any change of the context starts from nothing. With a targeting key, a page that starts with another value of some other attribute starts with the values of the last context of that key, as `CACHED`, and fetches the right ones at once.

Of that the cache stores a SHA-256, never the text. This keeps identifiers from lying around in the storage, and is no protection of a secret: whoever can read the storage can test a guess, such as an e-mail address. Pages without TLS have no SHA-256 in the browser and store a shorter hash.

An edge behind a proxy that serves it under a path (`https://example.com/flags`) works: the path is used for the stream too.

| What happens | What the application gets |
|---|---|
| No edge, values in the cache | Starts at once, `CACHED`, status `STALE`; `READY` when the edge answers |
| No edge, nothing in the cache | The start fails (`ERROR`), the defaults of the code apply; `READY` when the edge answers |
| The edge refuses the key (`401`, `403`) | `FATAL`: the values and the cache are dropped, nothing is asked again |
| The stream is lost or refused | Polls about every `pollInterval` (a random pause of 75 to 125 percent). `STALE` after `staleAfter`, and `READY` again when a poll or the stream answers. With `pollInterval` 0, values that are fetched meanwhile are `STALE` again after `staleAfter` |
| A context change without the edge, same user | The values stay, `CACHED` and `STALE` |
| A context change without the edge, another user | Its values from the cache; without them `ERROR` and the defaults |

## Events

OpenFeature 0.9.0 asks the provider to emit `PROVIDER_READY`, `PROVIDER_ERROR`, `PROVIDER_RECONCILING` and `PROVIDER_CONTEXT_CHANGED` itself. `@openfeature/web-sdk` 1.10.0 also emits them for the provider, and has no way for a provider to say that it does. So **each handler of these four runs twice** for one change. Handlers that only read the current values do not mind. With `lifecycleEvents: false` the provider leaves them to the SDK, and each runs once. `PROVIDER_STALE` and `PROVIDER_CONFIGURATION_CHANGED`, and the `READY` after an outage, come from the provider only.

## Exposure and tracking

The edge does not count a bulk evaluation as exposure, so the provider reports it when a flag with a running experiment is evaluated. `client.track()` records the event for the targeting key of the global context; without one nothing is sent. Closing the provider (`OpenFeature.close()`) and leaving the page send what is queued.

## Tests

```bash
node ../../scripts/fetch-conformance.mjs   # the Gherkin suites and the description of OFREP
(cd ../events-js && npm ci)
npm ci
npm test               # unit tests
npm run conformance    # the Gherkin suites of the specification
```

The server of these tests is [conformance/edge.mjs](conformance/edge.mjs), not the edge of the product; its answers are checked against the published description of OFREP. [web-provider.test.mjs](../e2e/tests/web-provider.test.mjs) runs the provider against the real edge.

| Suite | Passed | Skipped |
|---|---|---|
| Appendix B (0.9.0) | 103 | 29: 23 context merging rows that need a context of the client, the invocation, a transaction or a `before` hook, which a static context does not have; 4 that expect empty flag metadata, while the edge adds `revision` to every flag; 2 that expect `CACHED` for a second evaluation |
| Provider conformance (0.1.0, experimental) | 62 | 3 `@numeric-coercion`: JavaScript has one number type |

## Releases

The workflow [package-provider-web.yml](../../.github/workflows/package-provider-web.yml) tests and packs on every pull request that touches the package. A tag `provider-web-v<version>` publishes it: the version has to be the one of `package.json`, and the tagged commit has to be on `main`. The job that tests packs the file, and the job that publishes only downloads and publishes it: no script of the repository or of a dependency runs where the token is. Without one of the two ways below the publishing job fails.

**The environment.** In GitHub: *Settings, Environments, New environment*, name `npm`. Under *Deployment branches and tags* choose *Selected branches and tags* and add the tag rule `provider-web-v*`; add required reviewers if a release should wait for a person.

The steps for all npm packages, and what to do if npm no longer takes a token, are in [docs/PUBLISHING.md](../../docs/PUBLISHING.md).

**With a token** (needed for the first release, because npm can set up trusted publishing only for a package that exists):

1. On npmjs.com, with an account that may publish to the scope `@biatec` (create the organization `biatec` there if nobody has it), create a *granular access token* with read and write access to the packages of the scope, and an expiry.
2. In GitHub: in the environment `npm`, *Add environment secret*, name `NPM_TOKEN`. Or: `gh secret set NPM_TOKEN --env npm`.

**With trusted publishing** (no secret to keep, afterwards):

1. On npmjs.com, in the settings of the package, add a trusted publisher: GitHub Actions, organization `scholtz`, repository `biatec-feature`, workflow `package-provider-web.yml`, environment `npm`.
2. In GitHub: *Settings, Secrets and variables, Actions, Variables*, add `NPM_TRUSTED_PUBLISHING` with the value `true`. Or: `gh variable set NPM_TRUSTED_PUBLISHING --body true`.
3. Delete the secret `NPM_TOKEN`.

Then release, from `main`:

```bash
git tag provider-web-v1.2.0 origin/main && git push origin provider-web-v1.2.0
```

Free and open source. If you like it, please [sponsor it on GitHub](https://github.com/sponsors/scholtz).
