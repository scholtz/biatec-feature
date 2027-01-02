// What docs/OPENFEATURE.md says about requirements that the Gherkin suites do not reach, checked
// against the installed server SDK. A test named "gap" asserts what is missing: when an update of
// the SDK closes the gap, the test fails, and the document has to change with it.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { afterEach, test } from 'node:test';
import * as sdk from '@openfeature/server-sdk';

const { OpenFeature, OpenFeatureEventEmitter, ProviderEvents, GeneralError, ProviderFatalError } = sdk;

const provider = (extra = {}) => ({
  metadata: { name: 'probe' },
  runsOn: 'server',
  events: new OpenFeatureEventEmitter(),
  resolveBooleanEvaluation: async () => ({ value: true, reason: 'STATIC' }),
  resolveStringEvaluation: async () => ({ value: 1 }),
  resolveNumberEvaluation: async () => ({ value: 1 }),
  resolveObjectEvaluation: async () => ({ value: {} }),
  ...extra,
});
const later = () => new Promise((resolve) => setTimeout(resolve, 20));

afterEach(async () => {
  await OpenFeature.clearProviders();
  OpenFeature.clearHooks();
  OpenFeature.clearHandlers();
  OpenFeature.setContext({});
  OpenFeature.setLogger(new sdk.DefaultLogger());
});

test('1.1.2.3: the provider that is replaced is shut down', async () => {
  let closed = 0;
  await OpenFeature.setProviderAndWait(provider({ onClose: async () => { closed++; } }));
  await OpenFeature.setProviderAndWait(provider());
  assert.equal(closed, 1);
});

test('1.1.8.1: a domain-scoped provider is bound to one domain only', async () => {
  const scoped = provider({ domainScoped: true });
  await OpenFeature.setProviderAndWait('one', scoped);
  await assert.rejects(async () => OpenFeature.setProviderAndWait('two', scoped));
});

test('gap 1.3.4: the SDK does not check the type that a provider returns', async () => {
  await OpenFeature.setProviderAndWait(provider());
  assert.equal(await OpenFeature.getClient().getStringValue('key', 'fallback'), 1);
});

test('1.4.10 and 1.4.11: a failing evaluation gives the default value and no log', async () => {
  const logs = [];
  const note = (...parts) => logs.push(parts);
  OpenFeature.setLogger({ error: note, warn: note, info: note, debug: note });
  await OpenFeature.setProviderAndWait(provider({ resolveBooleanEvaluation: async () => { throw new GeneralError('boom'); } }));
  const details = await OpenFeature.getClient().getBooleanDetails('key', false);
  assert.deepEqual([details.value, details.reason, details.errorCode, details.errorMessage], [false, 'ERROR', 'GENERAL', 'boom']);
  assert.deepEqual(logs, []);
});

test('gap 1.6.2: close() shuts the providers down and keeps hooks and context', async () => {
  let closed = 0;
  await OpenFeature.setProviderAndWait(provider({ onClose: async () => { closed++; } }));
  OpenFeature.addHooks({});
  OpenFeature.setContext({ a: 1 });
  await OpenFeature.close();
  assert.equal(closed, 1);
  assert.equal(OpenFeature.getHooks().length, 1);
  assert.deepEqual(OpenFeature.getContext(), { a: 1 });
});

test('gap 1.7.6: a client still says READY after its provider was shut down', async () => {
  await OpenFeature.setProviderAndWait('domain', provider({ initialize: async () => {}, onClose: async () => {} }));
  const client = OpenFeature.getClient('domain');
  await OpenFeature.close();
  assert.equal(client.providerStatus, 'READY');
});

test('gap 1.8: there is no factory for isolated instances of the API', () => {
  assert.deepEqual(Object.keys(sdk).filter((name) => /isolated|^createOpenFeature/i.test(name)), []);
  // 1.8.3 asks for a module of its own: neither package has another entry than the main one.
  for (const name of ['server-sdk', 'core']) {
    const { exports } = JSON.parse(readFileSync(new URL(`../node_modules/@openfeature/${name}/package.json`, import.meta.url), 'utf8'));
    assert.deepEqual(Object.keys(exports).filter((entry) => entry.startsWith('./') && entry !== './package.json'), [], name);
  }
});

test('1.7.5 and 5.3.5: the status follows an event before its handlers run, also FATAL', async () => {
  const events = new OpenFeatureEventEmitter();
  await OpenFeature.setProviderAndWait('domain', provider({ events, initialize: async () => {} }));
  const client = OpenFeature.getClient('domain');
  const seen = [];
  client.addHandler(ProviderEvents.Stale, () => seen.push(client.providerStatus));
  client.addHandler(ProviderEvents.Error, () => seen.push(client.providerStatus));
  events.emit(ProviderEvents.Stale, {});
  await later();
  events.emit(ProviderEvents.Error, { errorCode: 'PROVIDER_FATAL' });
  await later();
  assert.deepEqual(seen, ['STALE', 'FATAL']);
  await assert.rejects(async () => OpenFeature.setProviderAndWait('dead', provider({ initialize: async () => { throw new ProviderFatalError(); } })));
  assert.equal(OpenFeature.getClient('dead').providerStatus, 'FATAL');
});

test('5.1.3, 5.2.5, 5.2.6 and 5.2.7: handlers of events', async () => {
  const first = new OpenFeatureEventEmitter();
  await OpenFeature.setProviderAndWait('first', provider({ events: first }));
  await OpenFeature.setProviderAndWait('second', provider());
  let other = 0;
  OpenFeature.getClient('second').addHandler(ProviderEvents.ConfigurationChanged, () => other++);
  const ran = [];
  const failing = () => { throw new Error('a handler that fails'); };
  const working = (details) => ran.push(details.providerName);
  OpenFeature.addHandler(ProviderEvents.ConfigurationChanged, failing);
  OpenFeature.addHandler(ProviderEvents.ConfigurationChanged, working);
  first.emit(ProviderEvents.ConfigurationChanged, {});
  await later();
  assert.deepEqual([other, ran], [0, ['probe']]);
  OpenFeature.removeHandler(ProviderEvents.ConfigurationChanged, working);
  const next = new OpenFeatureEventEmitter();
  await OpenFeature.setProviderAndWait('second', provider({ events: next }));
  next.emit(ProviderEvents.ConfigurationChanged, {});
  await later();
  assert.deepEqual([other, ran.length], [1, 1]);
});

test('gap 4.2.2: hints are frozen, the metadata in the hook context is not', async () => {
  await OpenFeature.setProviderAndWait(provider());
  let frozen;
  await OpenFeature.getClient().getBooleanValue('key', false, {}, {
    hooks: [{ before: (context, hints) => { frozen = [hints, context.clientMetadata, context.providerMetadata].map(Object.isFrozen); } }],
  });
  assert.deepEqual(frozen, [true, false, false]);
});

test('4.4.3 to 4.4.7: a hook that fails does not stop the others, and gives the default value', async () => {
  await OpenFeature.setProviderAndWait(provider());
  const ran = [];
  const hook = (name) => ({
    before: () => { ran.push(`before ${name}`); if (name === 'a') throw new Error('before'); },
    error: () => { ran.push(`error ${name}`); if (name === 'b') throw new Error('error'); },
    finally: () => { ran.push(`finally ${name}`); if (name === 'b') throw new Error('finally'); },
  });
  assert.equal(await OpenFeature.getClient().getBooleanValue('key', false, {}, { hooks: [hook('a'), hook('b')] }), false);
  assert.deepEqual(ran, ['before a', 'error b', 'error a', 'finally b', 'finally a']);
});

test('6.1.3 and 6.1.4: the context of track is merged, and without tracking it does nothing', async () => {
  const tracked = [];
  await OpenFeature.setProviderAndWait(provider({ track: (...parts) => tracked.push(parts) }));
  OpenFeature.setTransactionContextPropagator(new sdk.AsyncLocalStorageTransactionContextPropagator());
  OpenFeature.setContext({ a: 'api', b: 'api', c: 'api' });
  const client = OpenFeature.getClient();
  client.setContext({ c: 'client', d: 'client' });
  OpenFeature.setTransactionContext({ b: 'transaction', c: 'transaction' }, () => client.track('bought', { d: 'invocation' }, { value: 1, currency: 'EUR' }));
  assert.deepEqual(tracked, [['bought', { a: 'api', b: 'transaction', c: 'client', d: 'invocation' }, { value: 1, currency: 'EUR' }]]);
  await OpenFeature.setProviderAndWait(provider());
  assert.doesNotThrow(() => OpenFeature.getClient().track('bought'));
});
