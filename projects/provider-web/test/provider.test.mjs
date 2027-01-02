import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ErrorCode, OpenFeature, ProviderStatus } from '@openfeature/web-sdk';
import { KEY } from '../conformance/edge.mjs';
import { BiatecFeatureWebProvider } from '../dist/index.js';
import { flags, memory, pause, record, startEdge, until } from './helpers.mjs';

test('values, reasons and metadata of the edge, read without the network', async () => {
  const edge = await startEdge(flags());
  await OpenFeature.setProviderAndWait(edge.provider());
  const client = OpenFeature.getClient();
  assert.equal(client.providerStatus, ProviderStatus.READY);
  assert.deepEqual(client.getBooleanDetails('bool', false), {
    flagKey: 'bool', value: true, variant: 'on', reason: 'STATIC', flagMetadata: { revision: 1 },
  });
  const text = client.getStringDetails('text', 'z');
  assert.deepEqual([text.value, text.reason, text.flagMetadata], ['A', 'DEFAULT', { revision: 1 }]);
  assert.equal(client.getNumberValue('num', 0), 42);
  // Only booleans, texts and numbers are metadata.
  assert.deepEqual(client.getObjectDetails('obj', {}).flagMetadata, { team: 'pay', tier: 2, on: true, revision: 1 });
  client.getObjectValue('obj', {}).deep.push(2);
  assert.deepEqual(client.getObjectValue('obj', {}), { deep: [1] });
  const off = client.getBooleanDetails('off', false);
  assert.deepEqual([off.value, off.reason, off.errorCode], [false, 'DISABLED', undefined]);
  assert.equal(client.getStringDetails('bool', 'z').errorCode, ErrorCode.TYPE_MISMATCH);
  assert.equal(client.getBooleanDetails('none', true).errorCode, ErrorCode.FLAG_NOT_FOUND);
  assert.equal(edge.requests.length, 1);
  assert.equal(edge.requests[0].headers.authorization, `Bearer ${KEY}`);
});

test('an error of one flag, and one that is not known', async () => {
  const edge = await startEdge(flags());
  edge.evaluate = () => [
    { key: 'a', errorCode: 'PARSE_ERROR', errorDetails: 'bad rule' },
    { key: 'b', errorCode: 'SOMETHING' },
    { key: 'c', value: null, reason: 'STATIC' },
  ];
  await OpenFeature.setProviderAndWait(edge.provider());
  const client = OpenFeature.getClient();
  const a = client.getBooleanDetails('a', true);
  assert.deepEqual([a.value, a.errorCode, a.errorMessage], [true, 'PARSE_ERROR', 'bad rule']);
  assert.equal(client.getBooleanDetails('b', true).errorCode, 'GENERAL');
  assert.equal(client.getObjectDetails('c', {}).errorCode, 'TYPE_MISMATCH');
});

test('a Date reaches the edge as text', async () => {
  const edge = await startEdge(flags());
  await OpenFeature.setProviderAndWait(edge.provider(), { targetingKey: 'u', joined: new Date('2027-01-01T00:00:00Z'), nested: { list: [1] } });
  assert.deepEqual(edge.requests[0].context, { targetingKey: 'u', joined: '2027-01-01T00:00:00.000Z', nested: { list: [1] } });
});

test('a change is announced on the stream, fetched with what the event said, and reported', async () => {
  const edge = await startEdge(flags());
  const seen = record();
  await OpenFeature.setProviderAndWait(edge.provider());
  await until(() => edge.streams.size === 1);
  const changed = flags();
  changed.bool.defaultVariant = 'off';
  edge.change(changed);
  await until(() => seen.count('CONFIGURATION_CHANGED') === 1);
  // Only the flags whose answer changed, not all because of the revision.
  assert.deepEqual(seen.events.at(-1).flagsChanged, ['bool']);
  assert.equal(OpenFeature.getClient().getBooleanValue('bool', true), false);
  assert.equal(edge.requests.at(-1).query.flagConfigEtag, '2');
  assert.ok(edge.requests.at(-1).headers['if-none-match']);
});

test('the same values are answered with 304, and nothing is reported', async () => {
  const edge = await startEdge(flags());
  const seen = record();
  await OpenFeature.setProviderAndWait(edge.provider());
  await until(() => edge.streams.size === 1);
  // The revision goes up, the answer stays the same.
  edge.revision = 1;
  edge.evaluate = ((evaluate) => () => evaluate.call(edge, {}))(edge.evaluate);
  for (const stream of edge.streams) stream.write(edge.announcement());
  await until(() => edge.requests.length === 2);
  await pause();
  assert.equal(seen.count('CONFIGURATION_CHANGED'), 0);
});

test('a lost edge makes the provider stale, and ready again', async () => {
  const edge = await startEdge(flags());
  const seen = record();
  await OpenFeature.setProviderAndWait(edge.provider());
  const client = OpenFeature.getClient();
  await until(() => edge.streams.size === 1);
  edge.stop();
  await until(() => client.providerStatus === ProviderStatus.STALE);
  assert.equal(seen.count('STALE'), 1);
  assert.deepEqual([client.getBooleanDetails('bool', false).value, client.getBooleanDetails('bool', false).reason], [true, 'CACHED']);
  const ready = seen.count('READY');
  edge.flags = { ...flags(), bool: { variants: { off: false }, defaultVariant: 'off' } };
  edge.revision = 2;
  await edge.start();
  await until(() => client.providerStatus === ProviderStatus.READY, 10_000);
  await until(() => client.getBooleanValue('bool', true) === false);
  assert.equal(seen.count('READY'), ready + 1);
});

test('a page starts from the cache without the edge: CACHED and STALE', async () => {
  const edge = await startEdge(flags());
  const cache = memory();
  await OpenFeature.setProviderAndWait(edge.provider({ cache }), { targetingKey: 'u' });
  await until(() => cache.items.size === 1);
  assert.ok(![...cache.items.values()][0].includes('"u"'), 'the targeting key is not stored');
  await OpenFeature.clearProviders();
  edge.stop();
  const seen = record();
  await OpenFeature.setProviderAndWait(edge.provider({ cache }), { targetingKey: 'u' });
  const client = OpenFeature.getClient();
  await until(() => client.providerStatus === ProviderStatus.STALE);
  const details = client.getBooleanDetails('bool', false);
  assert.deepEqual([details.value, details.reason], [true, 'CACHED']);
  assert.equal(seen.count('STALE'), 1);
  assert.equal(seen.count('ERROR'), 0);
  // The edge answers again: the values are confirmed.
  await edge.start();
  await until(() => client.providerStatus === ProviderStatus.READY, 15_000);
  assert.equal(client.getBooleanDetails('bool', false).reason, 'STATIC');
});

test('values from the cache are confirmed with 304, and the stream is opened again', async () => {
  const edge = await startEdge(flags());
  const cache = memory();
  await OpenFeature.setProviderAndWait(edge.provider({ cache }));
  await OpenFeature.clearProviders();
  await until(() => edge.streams.size === 0);
  await OpenFeature.setProviderAndWait(edge.provider({ cache }));
  const client = OpenFeature.getClient();
  await until(() => client.getBooleanDetails('bool', false).reason === 'STATIC');
  await until(() => edge.streams.size === 1);
  assert.ok(edge.requests.at(-1).headers['if-none-match']);
  assert.equal(client.providerStatus, ProviderStatus.READY);
});

test('the cache is per user, key and domain, and old values are not used', async () => {
  const edge = await startEdge(flags());
  const cache = memory();
  await OpenFeature.setProviderAndWait(edge.provider({ cache }), { targetingKey: 'u' });
  await OpenFeature.clearProviders();
  await OpenFeature.clearContexts();
  edge.fail = { status: 500 };
  const start = async (options, context, domain = '') => {
    const provider = edge.provider({ cache, ...options });
    const failed = await provider.initialize(context, domain).then(() => false, () => true);
    await provider.onClose();
    return !failed;
  };
  assert.equal(await start({}, { targetingKey: 'u' }), true);
  assert.equal(await start({}, { targetingKey: 'other' }), false);
  assert.equal(await start({}, { targetingKey: 'u' }, 'another-domain'), false);
  assert.equal(await start({ maxAge: -1 }, { targetingKey: 'u' }), false);
});

test('without the edge and without a cache the start fails, and the provider recovers', async () => {
  const edge = await startEdge(flags());
  edge.fail = { status: 503, retryAfter: 0 };
  const seen = record();
  await assert.rejects(OpenFeature.setProviderAndWait(edge.provider()), { code: ErrorCode.GENERAL });
  const client = OpenFeature.getClient();
  assert.equal(client.providerStatus, ProviderStatus.ERROR);
  assert.equal(client.getBooleanDetails('bool', false).errorCode, ErrorCode.PROVIDER_NOT_READY);
  assert.ok(seen.count('ERROR') >= 1);
  edge.fail = undefined;
  await until(() => client.providerStatus === ProviderStatus.READY);
  assert.equal(client.getBooleanValue('bool', false), true);
});

test('a refused key is fatal: the values and the cache are dropped, and nothing is asked again', async () => {
  const edge = await startEdge(flags());
  const cache = memory();
  await OpenFeature.setProviderAndWait(edge.provider({ cache }));
  await until(() => cache.items.size === 1 && edge.streams.size === 1);
  const client = OpenFeature.getClient();
  edge.fail = { status: 401 };
  edge.change(flags());
  await until(() => client.providerStatus === ProviderStatus.FATAL);
  assert.equal(client.getBooleanDetails('bool', false).errorCode, ErrorCode.PROVIDER_FATAL);
  await until(() => cache.items.size === 0);
  const requests = edge.requests.length;
  await OpenFeature.setContext({ targetingKey: 'x' });
  await pause();
  assert.equal(client.providerStatus, ProviderStatus.FATAL);
  assert.equal(edge.requests.length, requests);
});

test('a key that the edge does not know fails the start for good', async () => {
  const edge = await startEdge(flags());
  edge.fail = { status: 401 };
  await assert.rejects(OpenFeature.setProviderAndWait(edge.provider()), { code: ErrorCode.PROVIDER_FATAL });
  assert.equal(OpenFeature.getClient().providerStatus, ProviderStatus.FATAL);
});

test('an invalid context is not asked again', async () => {
  const edge = await startEdge(flags());
  edge.fail = { status: 400, body: { errorCode: 'INVALID_CONTEXT', errorDetails: 'bad' } };
  await assert.rejects(OpenFeature.setProviderAndWait(edge.provider()), { code: ErrorCode.INVALID_CONTEXT });
  await pause(100);
  assert.equal(edge.requests.length, 1);
  // A context that cannot be written as JSON is not sent.
  const circle = {};
  circle.self = circle;
  await OpenFeature.setContext({ circle });
  assert.equal(edge.requests.length, 1);
  assert.equal(OpenFeature.getClient().providerStatus, ProviderStatus.ERROR);
});

test('429: nothing is sent before Retry-After has passed', async () => {
  const edge = await startEdge(flags());
  await OpenFeature.setProviderAndWait(edge.provider({ stream: false, pollInterval: 20 }));
  const client = OpenFeature.getClient();
  edge.fail = { status: 429, retryAfter: 1 };
  await until(() => client.providerStatus === ProviderStatus.STALE);
  const refused = edge.requests.at(-1).at;
  const count = edge.requests.length;
  // A context change in this time asks nothing either.
  await OpenFeature.setContext({ targetingKey: '' });
  await pause(500);
  assert.equal(edge.requests.length, count);
  edge.fail = undefined;
  await until(() => client.providerStatus === ProviderStatus.READY);
  assert.ok(edge.requests[count].at - refused >= 900, `${edge.requests[count].at - refused} ms`);
});

test('Retry-After as a date', async () => {
  const edge = await startEdge(flags());
  edge.fail = { status: 429, retryAfter: new Date(Date.now() + 60_000).toUTCString() };
  await assert.rejects(OpenFeature.setProviderAndWait(edge.provider()));
  edge.fail = undefined;
  await pause(1200);
  assert.equal(edge.requests.length, 1);
});

test('a stream that the edge refuses waits for Retry-After, and sends the last event id', async () => {
  const edge = await startEdge(flags());
  edge.streamFail = { status: 429, retryAfter: 1 };
  await OpenFeature.setProviderAndWait(edge.provider());
  await until(() => edge.connections.length === 1);
  await until(() => OpenFeature.getClient().providerStatus === ProviderStatus.STALE);
  edge.streamFail = undefined;
  await until(() => edge.streams.size === 1);
  assert.ok(edge.connections[1].at - edge.connections[0].at >= 900);
  await until(() => OpenFeature.getClient().providerStatus === ProviderStatus.READY);
  // A change while the stream is away is announced when it connects again.
  for (const stream of edge.streams) stream.destroy();
  edge.flags = { ...flags(), num: { variants: { n: 7 }, defaultVariant: 'n' } };
  edge.revision = 5;
  await until(() => OpenFeature.getClient().getNumberValue('num', 0) === 7, 10_000);
  assert.equal(edge.connections.at(-1).last, '1');
});

test('Retry-After 0 does not make the provider ask without a pause', async () => {
  const edge = await startEdge(flags());
  edge.fail = { status: 503, retryAfter: 0 };
  edge.streamFail = { status: 429, retryAfter: 0 };
  await assert.rejects(OpenFeature.setProviderAndWait(edge.provider()));
  await pause(300);
  assert.equal(edge.requests.length, 1);
  edge.fail = undefined;
  await until(() => edge.connections.length === 1);
  await pause(300);
  assert.equal(edge.connections.length, 1);
});

test('a change while nothing is held uses the values of the cache', async () => {
  const edge = await startEdge(flags());
  const cache = memory();
  await OpenFeature.setProviderAndWait(edge.provider({ cache }), { targetingKey: 'u' });
  await OpenFeature.clearProviders();
  await OpenFeature.clearContexts();
  edge.fail = { status: 500 };
  await assert.rejects(OpenFeature.setProviderAndWait(edge.provider({ cache }), { targetingKey: 'other' }));
  await OpenFeature.setContext({ targetingKey: 'u' });
  await pause();
  const client = OpenFeature.getClient();
  assert.deepEqual([client.getBooleanValue('bool', false), client.getBooleanDetails('bool', false).reason], [true, 'CACHED']);
  assert.equal(client.providerStatus, ProviderStatus.STALE);
});

test('a key that the stream refuses is checked, and fatal', async () => {
  const edge = await startEdge(flags());
  await OpenFeature.setProviderAndWait(edge.provider());
  await until(() => edge.streams.size === 1);
  edge.fail = edge.streamFail = { status: 401 };
  for (const stream of edge.streams) stream.destroy();
  await until(() => OpenFeature.getClient().providerStatus === ProviderStatus.FATAL, 10_000);
});

test('the stream of the edge: lines, comments and events that are not for a refetch', async () => {
  const edge = await startEdge(flags());
  await OpenFeature.setProviderAndWait(edge.provider());
  await until(() => edge.streams.size === 1);
  const [stream] = edge.streams;
  stream.write(': keep alive\r\n\r\ndata: not json\n\ndata: {"type":"other"}\n\nretry\n\ndata: {"type":\r\ndata: "refetchEvaluation","lastModified":17}\r\n\r\n');
  await until(() => edge.requests.length === 2);
  assert.deepEqual(edge.requests[1].query, { flagConfigLastModified: '17' });
});

test('a change during a fetch is fetched after it', async () => {
  const edge = await startEdge(flags());
  await OpenFeature.setProviderAndWait(edge.provider());
  await until(() => edge.streams.size === 1);
  let open;
  edge.gate = new Promise((resolve) => { open = resolve; });
  edge.change(flags());
  await until(() => edge.requests.length === 2);
  edge.change(flags());
  await pause();
  edge.gate = undefined;
  open();
  await until(() => edge.requests.length === 3);
  assert.equal(edge.requests[2].query.flagConfigEtag, '3');
});

test('without a stream the provider polls; with pollInterval 0 it does not', async () => {
  const edge = await startEdge(flags(), { advertise: false });
  const seen = record();
  await OpenFeature.setProviderAndWait(edge.provider({ pollInterval: 20 }));
  edge.flags = { ...flags(), num: { variants: { n: 7 }, defaultVariant: 'n' } };
  await until(() => seen.count('CONFIGURATION_CHANGED') === 1);
  await OpenFeature.clearProviders();
  const count = edge.requests.length;
  await OpenFeature.setProviderAndWait(edge.provider({ pollInterval: 0 }));
  await pause(100);
  assert.equal(edge.requests.length, count + 1);
});

test('a page that is seen or online again asks at once, and a page that is left sends its events', async () => {
  const edge = await startEdge(flags());
  const page = Object.assign(new EventTarget(), { visibilityState: 'visible' });
  const window_ = new EventTarget();
  globalThis.document = page;
  globalThis.addEventListener = window_.addEventListener.bind(window_);
  globalThis.removeEventListener = window_.removeEventListener.bind(window_);
  try {
    await OpenFeature.setProviderAndWait(edge.provider({ stream: false, pollInterval: 0, flushInterval: 60_000 }), { targetingKey: 'u' });
    const client = OpenFeature.getClient();
    edge.fail = { status: 500 };
    await OpenFeature.setContext({ targetingKey: 'u', plan: 'pro' });
    await until(() => client.providerStatus === ProviderStatus.STALE);
    edge.fail = undefined;
    const count = edge.requests.length;
    window_.dispatchEvent(new Event('online'));
    await until(() => client.providerStatus === ProviderStatus.READY, 500);
    assert.equal(edge.requests.length, count + 1);
    // Nothing is asked for when all is well.
    page.dispatchEvent(new Event('visibilitychange'));
    await pause();
    assert.equal(edge.requests.length, count + 1);
    client.track('seen');
    page.visibilityState = 'hidden';
    page.dispatchEvent(new Event('visibilitychange'));
    await until(() => edge.events.length === 1);
    await OpenFeature.clearProviders();
  } finally {
    delete globalThis.document;
    delete globalThis.addEventListener;
    delete globalThis.removeEventListener;
  }
});

test('exposures of experiments and tracked events reach the edge, once', async () => {
  const edge = await startEdge({ ab: { variants: { a: 'A' }, defaultVariant: 'a', experiment: 'checkout' }, ...flags() });
  await OpenFeature.setProviderAndWait(edge.provider(), { targetingKey: 'u' });
  const client = OpenFeature.getClient();
  client.getStringValue('ab', '');
  client.getStringValue('ab', '');
  client.getBooleanValue('bool', false);
  client.track('purchase', { value: 49 });
  await until(() => edge.events.length > 0);
  await pause(80);
  assert.deepEqual(edge.events.flatMap((batch) => batch.exposures), [{ flag: 'ab', variant: 'a', targetingKey: 'u' }]);
  assert.deepEqual(edge.events.flatMap((batch) => batch.metrics), [{ name: 'purchase', targetingKey: 'u', value: 49 }]);
});

test('with sendEvents false nothing is sent', async () => {
  const edge = await startEdge({ ab: { variants: { a: 'A' }, defaultVariant: 'a', experiment: 'checkout' } });
  await OpenFeature.setProviderAndWait(edge.provider({ sendEvents: false }), { targetingKey: 'u' });
  OpenFeature.getClient().getStringValue('ab', '');
  OpenFeature.getClient().track('purchase');
  await pause(80);
  assert.equal(edge.events.length, 0);
});

test('on shutdown the last events are sent, and the provider can start again', async () => {
  const edge = await startEdge(flags());
  const provider = edge.provider({ flushInterval: 60_000 });
  await provider.initialize({ targetingKey: 'u' });
  provider.track('last', { targetingKey: 'u' });
  await provider.onClose();
  await provider.onClose();
  assert.equal(edge.events.length, 1);
  await until(() => edge.streams.size === 0);
  assert.equal(provider.resolveBooleanEvaluation('bool', false).errorCode, ErrorCode.PROVIDER_NOT_READY);
  await provider.initialize();
  assert.equal(provider.resolveBooleanEvaluation('bool', false).value, true);
  await provider.onClose();
});

test('shutdown aborts a start', async () => {
  const edge = await startEdge(flags());
  edge.gate = new Promise(() => {});
  const provider = edge.provider();
  const start = provider.initialize();
  await until(() => edge.requests.length === 1);
  await provider.onClose();
  await assert.rejects(start, /shut down/);
});

test('a request that takes too long is given up', async () => {
  const edge = await startEdge(flags());
  edge.gate = new Promise(() => {});
  const provider = edge.provider({ timeout: 50 });
  await assert.rejects(provider.initialize(), /cannot be reached/);
  await provider.onClose();
});

test('a store that fails or holds something else does not reach the application', async () => {
  const edge = await startEdge(flags());
  const warnings = [];
  const logger = { error() {}, warn: (message) => warnings.push(message), info() {}, debug() {} };
  const broken = { getItem: async () => 'not json', setItem: async () => { throw new Error('full'); }, removeItem() {} };
  await OpenFeature.setProviderAndWait(edge.provider({ cache: broken, logger }));
  await until(() => warnings.some((message) => message.includes('full')));
  await OpenFeature.clearProviders();
  await OpenFeature.setProviderAndWait(edge.provider({ cache: { ...broken, getItem: () => { throw new Error('no'); } }, logger }));
  assert.equal(OpenFeature.getClient().getBooleanValue('bool', false), true);
});

test('localStorage is the store, where there is one', async () => {
  const edge = await startEdge(flags());
  const original = Object.getOwnPropertyDescriptor(globalThis, 'localStorage');
  const store = memory();
  const start = async () => {
    const provider = new BiatecFeatureWebProvider({ baseUrl: `${edge.url}/`, clientKey: ` ${KEY}\n` });
    await provider.initialize();
    await provider.onClose();
  };
  try {
    Object.defineProperty(globalThis, 'localStorage', { configurable: true, value: store });
    await start();
    assert.equal(store.items.size, 1);
    // Blocked storage: reading the property throws.
    Object.defineProperty(globalThis, 'localStorage', { configurable: true, get() { throw new Error('blocked'); } });
    await start();
  } finally {
    if (original) Object.defineProperty(globalThis, 'localStorage', original);
    else delete globalThis.localStorage;
  }
});
