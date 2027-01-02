import { afterEach } from 'node:test';
import { OpenFeature, ProviderEvents } from '@openfeature/web-sdk';
import { Edge, memory, until } from '../conformance/edge.mjs';

export { Edge, memory, until };
export const pause = (ms = 30) => new Promise((resolve) => setTimeout(resolve, ms));

export const flags = () => ({
  bool: { variants: { on: true, off: false }, defaultVariant: 'on' },
  text: {
    variants: { a: 'A', b: 'B' }, defaultVariant: 'a',
    targeting: (context) => (context.plan === 'pro' ? 'b' : null),
  },
  num: { variants: { n: 42 }, defaultVariant: 'n' },
  obj: { variants: { o: { deep: [1] } }, defaultVariant: 'o', metadata: { team: 'pay', tier: 2, on: true, list: [1] } },
  off: { state: 'DISABLED', variants: { on: true }, defaultVariant: 'on' },
});

const edges = [];
export const startEdge = async (...args) => {
  const edge = await new Edge(...args).start();
  edges.push(edge);
  return edge;
};

/** Every event of the API, in order. */
export const record = () => {
  const events = [];
  for (const type of Object.values(ProviderEvents)) {
    const handler = (details) => events.push({ type, ...details });
    OpenFeature.addHandler(type, handler);
  }
  return {
    events,
    types: () => events.map((event) => event.type.replace('PROVIDER_', '')),
    // Without the run of a new handler for the provider that was there before.
    count: (type) => events.filter((event) => event.type === `PROVIDER_${type}` && event.providerName === 'Biatec Feature').length,
  };
};

afterEach(async () => {
  await OpenFeature.clearProviders();
  await OpenFeature.clearContexts();
  OpenFeature.clearHandlers();
  OpenFeature.clearHooks();
  for (const edge of edges.splice(0)) edge.stop();
});
