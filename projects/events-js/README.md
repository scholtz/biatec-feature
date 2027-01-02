# @biatec/feature-events

[![Events for JavaScript coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=events-js)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=events-js)

Reports experiment exposures and metrics to Biatec Feature. You only need it for A/B tests. It works next to any OpenFeature provider for OFREP, and next to flagd providers that evaluate in the application.

`npm install @biatec/feature-events`. Until its first release is on npm, install it from `projects/events-js` of the repository, after `npm ci && npm run build`. Releases: [publishing](https://github.com/scholtz/biatec-feature/blob/main/docs/PUBLISHING.md).

```ts
import { OpenFeature } from '@openfeature/web-sdk';
import { FeatureEvents } from '@biatec/feature-events';

const events = new FeatureEvents({ baseUrl: 'https://flags.example.com', key: '<SDK key>' });
OpenFeature.addHooks(events.hook);      // records who saw which variant

events.track('purchase', user.id, 49.9);  // records what an experiment measures
```

You can also use the tracking function of OpenFeature. The providers for OFREP and flagd do not implement it, so wrap yours:

```ts
await OpenFeature.setProviderAndWait(events.withTracking(new OFREPWebProvider({ … })));
OpenFeature.getClient().track('purchase', { value: 49.9 });
```

### Custom fields

Everything in the tracking details other than `value` is kept with the event and sent to your data warehouse, if you connected one. So is the fourth argument of `events.track`:

```ts
OpenFeature.getClient().track('purchase', { value: 49.9, currency: 'EUR', items: 3 });
events.track('purchase', user.id, 49.9, { currency: 'EUR', items: 3 });
```

The fields can hold personal data and are not hashed as the targeting key is: send only what may be stored. They are deleted with the event, after 90 days for an organization; the events of the operator's own projects stay until the project or environment is deleted. At most 20 fields, names of at most 100 bytes, 5 levels deep and 2048 bytes as JSON. An event beyond that is sent without its fields, and `events.droppedFields` counts it. A server from before leaves the fields out.

On a server with the OFREP provider, the edge already records the exposure and the hook is not needed. With a flagd provider in in-process mode, the hook sends the context of the evaluation together with the exposure, and the edge decides who takes part in the experiment. Leave out of the context what must not leave your application: it is sent only for flags with a running experiment, up to 8 KiB, and `events.dropped` counts the evaluations that were too large or unreadable, also those whose targeting key, flag or variant the edge cannot read (half of a surrogate pair). Such a text never costs other events their delivery. Server-side applications in other languages can send metrics with `POST /v1/events` to the edge: `{"metrics": [{"name": "purchase", "targetingKey": "u1", "value": 49.9, "fields": {"currency": "EUR"}}]}`.

Delivery is at least once and in order: a batch that the edge does not answer in time (`timeout`, 10 seconds) or answers with an error is sent again, so a metric may count twice if the edge had stored it. Metrics are sent only after the exposures that were recorded before them. One delivery runs at a time.

For Node.js servers, [`@biatec/feature-provider`](../provider-js) does all of this in one package; do not use both.

Free and open source. If you like it, please [sponsor it on GitHub](https://github.com/sponsors/scholtz).
