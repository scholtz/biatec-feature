// The requirements of OpenFeature 0.9.0 that a static context makes apply, through the web SDK.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { ErrorCode, OpenFeature, ProviderEvents, ProviderStatus } from '@openfeature/web-sdk';
import { flags, memory, pause, record, startEdge, until } from './helpers.mjs';

const ready = async (options, context) => {
  const edge = await startEdge(flags());
  const provider = edge.provider(options);
  await OpenFeature.setProviderAndWait(provider, context);
  return { edge, provider, client: OpenFeature.getClient() };
};

/** A gate that holds the bulk requests until it is opened. */
const gate = (edge) => {
  let open;
  edge.gate = new Promise((resolve) => { open = resolve; });
  return () => {
    edge.gate = undefined;
    open();
  };
};

test('1.3.2.1 and 1.4.2.1: typed and detailed methods without a context, which return the value at once', async () => {
  const { client } = await ready();
  assert.equal(client.getBooleanValue('bool', false), true);
  assert.equal(client.getStringValue('text', 'z'), 'A');
  assert.equal(client.getNumberValue('num', 0), 42);
  assert.deepEqual(client.getObjectValue('obj', {}), { deep: [1] });
  assert.equal(client.getBooleanDetails('bool', false).variant, 'on');
  assert.equal(client.getStringDetails('text', 'z').variant, 'a');
  assert.equal(client.getNumberDetails('num', 0).variant, 'n');
  assert.equal(client.getObjectDetails('obj', {}).variant, 'o');
});

test('3.2.2.1 and 3.2.4.1: the global context is set on the API, and the provider fetches for it', async () => {
  const { edge, client } = await ready();
  await OpenFeature.setContext({ targetingKey: 'u', plan: 'pro' });
  assert.deepEqual(edge.requests.at(-1).context, { targetingKey: 'u', plan: 'pro' });
  assert.deepEqual([client.getStringValue('text', 'z'), client.getStringDetails('text', 'z').reason], ['B', 'TARGETING_MATCH']);
  // The context of the start is the one that was set before it.
  await OpenFeature.clearProviders();
  await OpenFeature.setProviderAndWait(edge.provider());
  assert.equal(edge.requests.at(-1).context.plan, 'pro');
});

test('3.2.2.2: a context given to an evaluation is not used', async () => {
  const { edge, client } = await ready();
  client.getStringValue('text', 'z', { plan: 'pro' });
  assert.equal(client.setContext, undefined);
  assert.equal(edge.requests.length, 1);
});

test('3.2.2.3, 3.2.2.4 and 3.2.4.2: the context of a domain reaches only its provider', async () => {
  const one = await startEdge(flags());
  const two = await startEdge(flags());
  await OpenFeature.setProviderAndWait('one', one.provider());
  await OpenFeature.setProviderAndWait('two', two.provider());
  await OpenFeature.setContext('one', { plan: 'pro' });
  assert.deepEqual([one.requests.length, two.requests.length], [2, 1]);
  assert.equal(OpenFeature.getClient('one').getStringValue('text', 'z'), 'B');
  assert.equal(OpenFeature.getClient('two').getStringValue('text', 'z'), 'A');
  await OpenFeature.clearContext('one');
  assert.deepEqual(one.requests.at(-1).context, {});
  assert.equal(two.requests.length, 1);
});

test('1.1.8, 2.4.3 and 2.4.4: one instance serves one domain', async () => {
  const edge = await startEdge(flags());
  const provider = edge.provider();
  assert.equal(provider.domainScoped, true);
  await OpenFeature.setProviderAndWait('one', provider);
  await assert.rejects(async () => OpenFeature.setProviderAndWait('two', provider));
});

test('1.7.2.1 and 5.3.4.1: RECONCILING while the context changes, and the handlers of it run', async () => {
  const { edge, client } = await ready(undefined, { targetingKey: 'u' });
  const statuses = [];
  client.addHandler(ProviderEvents.Reconciling, () => statuses.push(client.providerStatus));
  const open = gate(edge);
  const change = OpenFeature.setContext({ targetingKey: 'u', plan: 'pro' });
  assert.equal(client.providerStatus, ProviderStatus.RECONCILING);
  // The values of the same user stay until the new ones arrive.
  assert.equal(client.getStringValue('text', 'z'), 'A');
  open();
  await change;
  assert.equal(client.providerStatus, ProviderStatus.READY);
  assert.ok(statuses.length > 0 && statuses.every((status) => status === ProviderStatus.RECONCILING));
});

test('2.8.2: a handler of the application runs twice for READY, for the provider and for the SDK', async () => {
  const seen = record();
  const edge = await startEdge(flags());
  let client = 0;
  OpenFeature.getClient('one').addHandler(ProviderEvents.Ready, (details) => { if (details.providerName === 'Biatec Feature') client++; });
  await OpenFeature.setProviderAndWait('one', edge.provider());
  await pause();
  assert.deepEqual([seen.count('READY'), client], [2, 2]);
});

test('5.3.4.2 and 2.8.4: CONTEXT_CHANGED, once from the provider and once from the SDK', async () => {
  await ready();
  const seen = record();
  await OpenFeature.setContext({ plan: 'pro' });
  await pause();
  assert.equal(seen.count('CONTEXT_CHANGED'), 2);
  assert.equal(seen.count('RECONCILING'), 2);
  assert.equal(seen.count('ERROR'), 0);
});

test('5.3.5: handlers of a context change find the new status', async () => {
  const { edge, client } = await ready(undefined, { targetingKey: 'u' });
  const statuses = [];
  for (const type of [ProviderEvents.ContextChanged, ProviderEvents.Error]) {
    client.addHandler(type, () => statuses.push(client.providerStatus));
  }
  await OpenFeature.setContext({ targetingKey: 'u', plan: 'pro' });
  await pause();
  assert.deepEqual(statuses, ['READY', 'READY']);
  statuses.length = 0;
  edge.fail = { status: 500 };
  await OpenFeature.setContext({ targetingKey: 'v' });
  await pause();
  assert.deepEqual(statuses, ['ERROR', 'ERROR']);
});

test('lifecycleEvents false leaves the events of initialize and of a context change to the SDK', async () => {
  const seen = record();
  await ready({ lifecycleEvents: false });
  await OpenFeature.setContext({ plan: 'pro' });
  await pause();
  assert.deepEqual([seen.count('READY'), seen.count('RECONCILING'), seen.count('CONTEXT_CHANGED')], [1, 1, 1]);
});

test('2.8.1 and 2.8.2: READY is emitted before initialize returns', async () => {
  const edge = await startEdge(flags());
  const provider = edge.provider();
  const events = [];
  provider.events.addHandler(ProviderEvents.Ready, () => events.push('READY'));
  await provider.initialize().then(() => events.push('returned'));
  assert.deepEqual(events, ['READY', 'returned']);
  await provider.onClose();
});

test('2.8.3: ERROR is emitted before initialize fails, with PROVIDER_FATAL for a refused key', async () => {
  for (const [status, code] of [[500, ErrorCode.GENERAL], [401, ErrorCode.PROVIDER_FATAL]]) {
    const edge = await startEdge(flags());
    edge.fail = { status };
    const provider = edge.provider();
    const events = [];
    provider.events.addHandler(ProviderEvents.Error, (details) => events.push(details.errorCode));
    await provider.initialize().catch(() => events.push('failed'));
    assert.deepEqual(events, [code, 'failed']);
    await provider.onClose();
  }
});

test('5.3.4.3 and 2.8.4: when the change fails, ERROR handlers run and the status is ERROR', async () => {
  const { edge, client } = await ready(undefined, { targetingKey: 'u' });
  const seen = record();
  edge.fail = { status: 500 };
  // Another user: the values of the one before are not for them.
  await OpenFeature.setContext({ targetingKey: 'v' });
  await pause();
  assert.equal(client.providerStatus, ProviderStatus.ERROR);
  assert.equal(seen.count('ERROR'), 2);
  assert.equal(seen.count('CONTEXT_CHANGED'), 0);
  assert.equal(client.getBooleanDetails('bool', false).errorCode, ErrorCode.PROVIDER_NOT_READY);
  edge.fail = undefined;
  await until(() => client.providerStatus === ProviderStatus.READY, 10_000);
  assert.equal(client.getBooleanValue('bool', false), true);
});

test('a change for the same user without the edge keeps the values as CACHED and STALE', async () => {
  const { edge, client } = await ready(undefined, { targetingKey: 'u' });
  edge.fail = { status: 500 };
  await OpenFeature.setContext({ targetingKey: 'u', plan: 'pro' });
  await until(() => client.providerStatus === ProviderStatus.STALE);
  assert.deepEqual([client.getBooleanValue('bool', false), client.getBooleanDetails('bool', false).reason], [true, 'CACHED']);
});

test('a change to a user that the cache knows starts from their values', async () => {
  const cache = memory();
  const { edge, client } = await ready({ cache }, { targetingKey: 'u', plan: 'pro' });
  await OpenFeature.setContext({ targetingKey: 'v' });
  assert.equal(client.getStringValue('text', 'z'), 'A');
  edge.fail = { status: 500 };
  await OpenFeature.setContext({ targetingKey: 'u', plan: 'pro' });
  await until(() => client.providerStatus === ProviderStatus.STALE);
  assert.deepEqual([client.getStringValue('text', 'z'), client.getStringDetails('text', 'z').reason], ['B', 'CACHED']);
});

test('5.3.4.2: of several changes only the last one is applied and reported', async () => {
  const { edge, client } = await ready();
  const seen = record();
  const open = gate(edge);
  const first = OpenFeature.setContext({ plan: 'free' });
  await until(() => edge.requests.length === 2);
  const last = OpenFeature.setContext({ plan: 'pro' });
  assert.equal(client.providerStatus, ProviderStatus.RECONCILING);
  open();
  await Promise.all([first, last]);
  await pause();
  assert.equal(client.getStringValue('text', 'z'), 'B');
  assert.equal(client.providerStatus, ProviderStatus.READY);
  // One from the provider, one from the SDK.
  assert.equal(seen.count('CONTEXT_CHANGED'), 2);
});

test('5.3.4.3: when the last of several changes fails, all of them end in ERROR', async () => {
  const { edge, client } = await ready(undefined, { targetingKey: 'u' });
  const seen = record();
  const open = gate(edge);
  const first = OpenFeature.setContext({ targetingKey: 'v' });
  await until(() => edge.requests.length === 2);
  edge.fail = { status: 500 };
  const last = OpenFeature.setContext({ targetingKey: 'w' });
  open();
  await Promise.all([first, last]);
  await pause();
  assert.equal(client.providerStatus, ProviderStatus.ERROR);
  assert.equal(seen.count('CONTEXT_CHANGED'), 0);
});

test('a context that is set during the start is the one that the start ends with', async () => {
  const edge = await startEdge(flags());
  const open = gate(edge);
  const start = OpenFeature.setProviderAndWait(edge.provider({ cache: memory() }));
  await until(() => edge.requests.length === 1);
  const change = OpenFeature.setContext({ plan: 'pro' });
  open();
  await Promise.all([start, change]);
  assert.equal(OpenFeature.getClient().getStringValue('text', 'z'), 'B');
});

test('4.3.3.1: what a before hook returns does not reach the values', async () => {
  const { edge, client } = await ready();
  client.getStringValue('text', 'z', { hooks: [{ before: () => ({ plan: 'pro' }) }] });
  assert.equal(client.getStringValue('text', 'z'), 'A');
  assert.equal(edge.requests.length, 1);
});

test('3.3.2.1: there is no transaction context', () => {
  assert.equal(OpenFeature.setTransactionContextPropagator, undefined);
  assert.equal(OpenFeature.setTransactionContext, undefined);
});

test('6.1.2.1: track takes no context, and the context of the API is used', async () => {
  const { edge, client } = await ready({ flushInterval: 10 }, { targetingKey: 'u' });
  assert.equal(client.track.length, 1);
  client.track('purchase');
  await OpenFeature.setContext({});
  // Nobody to count it for.
  client.track('purchase');
  await until(() => edge.events.length === 1);
  await pause();
  assert.deepEqual(edge.events.flatMap((batch) => batch.metrics), [{ name: 'purchase', targetingKey: 'u', value: 1 }]);
});
