// What the provider adds for the OpenFeature specification: lifecycle events, FATAL, the cache,
// domain scope, hooks and the helpers for what the server SDK leaves open.
import assert from 'node:assert/strict';
import { afterEach, test } from 'node:test';
import * as sdk from '@openfeature/server-sdk';
import { BiatecFeatureProvider, freezeMetadata, loggingHook, shutdown, telemetryHook, typeCheckHook } from '../dist/index.js';
import { EvaluationCache } from '../dist/cache.js';
import { createOpenFeature } from '../dist/isolated.js';
import { FakeSource, FakeStore, flags, start, tick, until } from './helpers.mjs';

const { OpenFeature, ProviderStatus, ProviderEvents } = sdk;
const options = { address: 'edge:8013', key: 'server-key', connectTimeout: 50 };
const make = (source, more = {}, parts = {}) => new BiatecFeatureProvider({ ...options, ...more }, { source, ...parts });

afterEach(() => shutdown());

/** What the provider itself emits, noted while `initialize` is still running. */
function watch(provider) {
  const seen = [];
  for (const name of [ProviderEvents.Ready, ProviderEvents.Error, ProviderEvents.Stale]) {
    provider.events.addHandler(name, (details) => seen.push([name, details?.errorCode]));
  }
  return seen;
}

test('2.8.2: PROVIDER_READY is emitted before initialize returns', async () => {
  const source = new FakeSource();
  const provider = make(source);
  const seen = watch(provider);
  const started = provider.initialize().then(() => seen.push(['returned']));
  source.snapshot(flags());
  await started;
  assert.deepEqual(seen, [['PROVIDER_READY', undefined], ['returned']]);
  await provider.onClose();
});

test('2.8.3: PROVIDER_ERROR with its code is emitted before initialize fails', async () => {
  for (const [fail, code] of [
    [(source) => source.refused(), 'GENERAL'],
    [(source) => source.unreachable(), 'GENERAL'],
    [(source) => source.listener.failure({ refused: true, fatal: true, message: 'broken' }), 'PROVIDER_FATAL'],
    [(_, provider) => provider.onClose(), 'GENERAL'],
  ]) {
    const source = new FakeSource();
    const provider = make(source);
    const seen = watch(provider);
    const started = provider.initialize().catch((error) => seen.push(['failed', error.code]));
    await fail(source, provider);
    await started;
    assert.deepEqual(seen, [['PROVIDER_ERROR', code], ['failed', code]]);
    await provider.onClose();
  }
});

test('2.8.3: also when the source cannot be started', async () => {
  const provider = make({ watch() { throw new Error('no source'); } });
  const seen = watch(provider);
  await assert.rejects(provider.initialize(), /no source/);
  assert.deepEqual(seen, [['PROVIDER_ERROR', 'GENERAL']]);
});

test('SDK 1.23.0 emits the events too: handlers of the application run twice', async () => {
  assert.equal(new BiatecFeatureProvider(options).emitsLifecycleEvents, true);
  const source = new FakeSource();
  let ready = 0;
  const errors = [];
  const client = OpenFeature.getClient('twice');
  client.addHandler(ProviderEvents.Ready, () => ready++);
  client.addHandler(ProviderEvents.Error, (details) => errors.push(details.errorCode));
  const started = OpenFeature.setProviderAndWait('twice', make(source));
  source.snapshot(flags());
  await started;
  await until(() => ready === 2);
  const refused = new FakeSource();
  const failing = OpenFeature.setProviderAndWait('twice', make(refused)).catch(() => 'failed');
  refused.refused();
  assert.equal(await failing, 'failed');
  await until(() => errors.length === 2);
  // Once with the code, from the provider, and once without, from the SDK.
  assert.deepEqual(errors, ['GENERAL', undefined]);
});

test('1.7.5: settings that cannot be used make the provider FATAL, and it stays so', async () => {
  const provider = new BiatecFeatureProvider({ address: 'edge:8013', key: 'a\nkey' });
  const { client, ready } = await start(provider);
  await ready;
  assert.equal(client.providerStatus, ProviderStatus.FATAL);
  assert.equal((await client.getBooleanDetails('on', false)).errorCode, 'PROVIDER_FATAL');
  // The source fails while `initialize` is still running; the event reaches the application nevertheless.
  const codes = [];
  const late = OpenFeature.getClient('late');
  late.addHandler(ProviderEvents.Error, (details) => codes.push(details.errorCode));
  await assert.rejects(async () => OpenFeature.setProviderAndWait('late', new BiatecFeatureProvider({ address: 'edge:8013', key: 'a\nkey' })));
  await until(() => codes.length === 2);
  assert.deepEqual(codes, ['PROVIDER_FATAL', undefined]);
});

test('a fatal failure while running stops the source, and later flags are not taken', async () => {
  const source = new FakeSource();
  const { client, ready, events } = await start(make(source));
  source.snapshot(flags());
  await ready;
  source.listener.failure({ refused: true, fatal: true, message: 'never again' });
  assert.equal(source.watching, 0);
  source.snapshot(flags());
  await tick();
  assert.equal(client.providerStatus, ProviderStatus.FATAL);
  assert.equal(events.at(-1).errorCode, 'PROVIDER_FATAL');
});

const definition = (value = 'a') => JSON.stringify({
  metadata: { flagSetId: 'shop' },
  $evaluators: { later: { '>': [{ var: '$flagd.timestamp' }, 0] }, circle: { $ref: 'circle' } },
  flags: {
    plain: { state: 'ENABLED', variants: { a: { n: 1 }, b: { n: 2 } }, defaultVariant: value },
    who: { state: 'ENABLED', variants: { a: 'a', b: 'b' }, defaultVariant: 'a', targeting: { if: [{ '==': [{ var: ['user.plan', 'x'] }, 'pro'] }, 'b', 'a'] } },
    timed: { state: 'ENABLED', variants: { a: 'a', b: 'b' }, defaultVariant: 'a', targeting: { if: [{ $ref: 'later' }, 'b', 'a'] } },
    byName: { state: 'ENABLED', variants: { a: 'a', b: 'b' }, defaultVariant: 'a', targeting: { if: [{ var: { cat: ['$flagd.', 'timestamp'] } }, 'b', 'a'] } },
    other: { state: 'ENABLED', variants: { a: 'a', b: 'b' }, defaultVariant: 'a', targeting: { if: [{ '>': [{ val: ['$flagd', 'timestamp'] }, 0] }, 'b', 'a'] } },
    off: { state: 'DISABLED', variants: { a: 'a' }, defaultVariant: 'a' },
    loop: { state: 'ENABLED', variants: { a: 'a' }, defaultVariant: 'a', targeting: { if: [{ $ref: 'circle' }, 'a', 'a'] } },
  },
});

async function cached(more = { cache: true }, parts = {}) {
  const source = new FakeSource();
  const provider = make(source, more, parts);
  const started = await start(provider);
  source.snapshot(definition());
  await started.ready;
  return { source, provider, ...started };
}

test('the cache answers the same evaluation with CACHED, until the flags change', async () => {
  const { source, client } = await cached();
  const first = await client.getObjectDetails('plain', {}, { targetingKey: 'u' });
  assert.equal(first.reason, 'STATIC');
  first.value.n = 100;
  const second = await client.getObjectDetails('plain', {}, { targetingKey: 'u' });
  assert.deepEqual([second.reason, second.value, second.variant, second.flagMetadata.flagSetId], ['CACHED', { n: 1 }, 'a', 'shop']);
  source.snapshot(definition('b'));
  const third = await client.getObjectDetails('plain', {}, { targetingKey: 'u' });
  assert.deepEqual([third.reason, third.value], ['STATIC', { n: 2 }]);
});

test('the cache tells contexts apart, and leaves out what it cannot compare', async () => {
  const { client } = await cached();
  const ask = (context) => client.getStringDetails('who', 'code', context).then((d) => [d.value, d.reason]);
  const pro = { user: { plan: 'pro', since: new Date(0) }, list: [1, null, true, undefined] };
  assert.deepEqual(await ask(pro), ['b', 'TARGETING_MATCH']);
  assert.deepEqual(await ask(pro), ['b', 'CACHED']);
  assert.deepEqual(await ask({ user: { plan: 'free' } }), ['a', 'TARGETING_MATCH']);
  class User { get plan() { return 'pro'; } }
  const circle = {};
  circle.self = circle;
  const broken = Object.defineProperty({}, 'plan', { enumerable: true, get() { throw new Error('no'); } });
  // The SDK itself does not get past this one.
  assert.equal(new EvaluationCache({}).key('string', 'who', broken), undefined);
  let deep = {};
  for (let i = 0; i < 40; i++) deep = { deep };
  for (const context of [{ user: new User() }, { fn: () => 1 }, { n: Number.NaN }, circle, deep, { long: 'x'.repeat(5000) }, { many: Array(5000).fill(1) }, { pair: ['x'.repeat(2500), 'y'.repeat(2500)] }]) {
    await ask(context);
    assert.notEqual((await ask(context))[1], 'CACHED');
  }
});

test('the cache does not keep what depends on the time, errors or defaults of the caller', async () => {
  const { client } = await cached();
  for (const key of ['timed', 'byName', 'other', 'off', 'missing']) {
    await client.getStringDetails(key, 'one');
    const again = await client.getStringDetails(key, 'two');
    assert.notEqual(again.reason, 'CACHED', key);
    if (key === 'off' || key === 'missing') assert.equal(again.value, 'two', key);
  }
  await client.getBooleanDetails('who', false);
  assert.equal((await client.getBooleanDetails('who', false)).errorCode, 'TYPE_MISMATCH');
  // A circle of evaluators does not keep the provider from looking for the time.
  await client.getStringDetails('loop', 'x');
  assert.notEqual((await client.getStringDetails('loop', 'x')).reason, 'CACHED');
});

test('the cache is bounded, and off without the option', async () => {
  const one = await cached({ cache: { max: 1 } });
  const ask = (client, key) => client.getStringDetails('who', 'c', { targetingKey: key }).then((d) => d.reason);
  await ask(one.client, 'a');
  await ask(one.client, 'b');
  assert.equal(await ask(one.client, 'a'), 'TARGETING_MATCH');
  assert.equal(await ask(one.client, 'a'), 'CACHED');
  for (const more of [{}, { cache: { max: 0 } }]) {
    const none = await cached(more);
    await ask(none.client, 'a');
    assert.equal(await ask(none.client, 'a'), 'TARGETING_MATCH');
  }
});

test('a refusal empties the cache, and an exposure is reported also for a cached answer', async () => {
  const seen = [];
  const collector = () => ({ hook: { after: (context, details) => seen.push(details.reason) }, track() {}, async close() {} });
  const { client, source } = await cached({ cache: true }, { collector });
  await client.getStringDetails('who', 'c', { targetingKey: 'u' });
  await client.getStringDetails('who', 'c', { targetingKey: 'u' });
  assert.deepEqual(seen, ['TARGETING_MATCH', 'CACHED']);
  source.refused();
  assert.equal((await client.getStringDetails('who', 'c', { targetingKey: 'u' })).errorCode, 'FLAG_NOT_FOUND');
});

test('the metadata tells the flag set and its version', async () => {
  const { client, source } = await cached({});
  const { flagMetadata } = await client.getStringDetails('who', 'c');
  assert.match(flagMetadata.version, /^[0-9a-f]{16}$/);
  source.snapshot(definition('b'));
  assert.notEqual((await client.getStringDetails('who', 'c')).flagMetadata.version, flagMetadata.version);
});

test('2.4.3, 2.4.4 and 1.1.8: domain-scoped on request, with a copy for each domain', async (t) => {
  assert.equal(new BiatecFeatureProvider(options).domainScoped, false);
  const { mkdtemp, readdir, rm } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const directory = await mkdtemp(join(tmpdir(), 'biatec-domain-'));
  t.after(() => rm(directory, { recursive: true, force: true }));
  for (const domain of ['one', 'two']) {
    const source = new FakeSource();
    const provider = make(source, { domainScoped: true, copy: { directory } });
    const started = OpenFeature.setProviderAndWait(domain, provider);
    source.snapshot(flags());
    await started;
    await assert.rejects(async () => OpenFeature.setProviderAndWait(`${domain}-other`, provider), /more than one domain/);
    await provider.onClose();
  }
  assert.equal((await readdir(directory)).length, 2);
});

test('copy needs one place', () => {
  assert.throws(() => new BiatecFeatureProvider({ ...options, copy: {} }), /directory or redis/);
  assert.throws(() => new BiatecFeatureProvider({ ...options, copy: { directory: 'x', redis: { url: 'redis://x' } } }), /directory or redis/);
  assert.doesNotThrow(() => new BiatecFeatureProvider({ ...options, copy: { redis: { url: 'redis://x' } } }));
});

test('Appendix A: inside the multi-provider, with another one behind it', async () => {
  const source = new FakeSource();
  const tracked = [];
  const collector = () => ({ hook: {}, track: (...parts) => tracked.push(parts), async close() {} });
  const memory = new sdk.InMemoryProvider({ elsewhere: { disabled: false, variants: { a: 'from memory' }, defaultVariant: 'a' } });
  const multi = new sdk.MultiProvider([{ provider: make(source, {}, { collector }) }, { provider: memory }]);
  const started = OpenFeature.setProviderAndWait('multi', multi);
  source.snapshot(flags(), { region: 'eu' });
  await started;
  const client = OpenFeature.getClient('multi');
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
  assert.equal(await client.getStringValue('elsewhere', 'code'), 'from memory');
  client.track('bought', { targetingKey: 'u' }, { value: 2 });
  assert.deepEqual(tracked, [['bought', 'u', 2, {}]]);
  source.unreachable();
  await until(() => client.providerStatus === ProviderStatus.STALE);
});

test('Appendix A: the logging hook', async () => {
  const lines = [];
  const logger = Object.fromEntries(['debug', 'info', 'warn', 'error'].map((level) => [level, (text) => lines.push([level, text])]));
  await OpenFeature.setProviderAndWait(new sdk.InMemoryProvider({ on: { disabled: false, variants: { yes: true }, defaultVariant: 'yes' } }));
  const client = OpenFeature.getClient();
  await client.getBooleanValue('on', false, { plan: 'pro' }, { hooks: [loggingHook({ logger })] });
  const [before, after] = lines.map(([, text]) => JSON.parse(text));
  assert.deepEqual(before, { stage: 'before', provider_name: 'in-memory', flag_key: 'on', default_value: false });
  assert.deepEqual([after.stage, after.value, after.variant, after.reason], ['after', true, 'yes', 'STATIC']);
  lines.length = 0;
  OpenFeature.setLogger(logger);
  await client.getBooleanValue('nothing', false, { plan: 'pro' }, { hooks: [loggingHook({ includeEvaluationContext: true })] });
  const failed = lines.find(([level]) => level === 'error')[1];
  assert.deepEqual([JSON.parse(failed).error_code, JSON.parse(failed).evaluation_context], ['FLAG_NOT_FOUND', { plan: 'pro' }]);
  // Nothing of it reaches the evaluation.
  lines.length = 0;
  assert.equal(await client.getBooleanValue('on', false, { big: 1n }, { hooks: [loggingHook({ logger, includeEvaluationContext: true })] }), true);
  assert.deepEqual(lines, []);
  const hook = loggingHook({ logger });
  hook.error({ clientMetadata: {}, providerMetadata: {} }, 'odd');
  assert.equal(JSON.parse(lines[0][1]).error_code, 'GENERAL');
  OpenFeature.setLogger(new sdk.DefaultLogger());
});

test('Appendix D: the telemetry hook', async () => {
  const { client } = await cached({});
  const events = [];
  const ask = (more) => client.getStringValue('who', 'c', { targetingKey: 'u' }, { hooks: [telemetryHook({ emit: (event) => events.push(event), ...more })] });
  await ask({});
  await ask({ excludeValue: true, excludeContextId: true });
  const [{ name, attributes }, second] = events;
  assert.equal(name, 'feature_flag.evaluation');
  assert.equal(attributes['feature_flag.key'], 'who');
  assert.equal(attributes['feature_flag.provider.name'], 'Biatec Feature');
  assert.equal(attributes['feature_flag.context.id'], 'u');
  assert.equal(attributes['feature_flag.set.id'], 'shop');
  assert.match(attributes['feature_flag.version'], /^[0-9a-f]{16}$/);
  assert.equal(attributes['feature_flag.result.value'], 'a');
  assert.ok(!('feature_flag.result.value' in second.attributes) && !('feature_flag.context.id' in second.attributes));
  assert.equal(await ask({ emit: () => { throw new Error('no collector'); } }), 'a');
});

const other = (extra = {}) => ({
  metadata: { name: 'probe', details: { a: 1 } },
  runsOn: 'server',
  events: new sdk.OpenFeatureEventEmitter(),
  resolveBooleanEvaluation: async () => ({ value: true }),
  resolveStringEvaluation: async () => ({ value: 1 }),
  resolveNumberEvaluation: async () => ({ value: 1 }),
  resolveObjectEvaluation: async () => ({ value: {} }),
  ...extra,
});

test('1.3.4: the type check hook gives the default value for another type', async () => {
  await OpenFeature.setProviderAndWait(other());
  const client = OpenFeature.getClient();
  const details = await client.getStringDetails('key', 'fallback', {}, { hooks: [typeCheckHook] });
  assert.deepEqual([details.value, details.errorCode], ['fallback', 'TYPE_MISMATCH']);
  assert.equal(await client.getBooleanValue('key', false, {}, { hooks: [typeCheckHook] }), true);
});

test('1.6.2 and 1.7.6: shutdown() resets the API', async () => {
  let closed = 0;
  let handled = 0;
  const provider = other({ initialize: async () => {}, onClose: async () => { closed++; } });
  await OpenFeature.setProviderAndWait('domain', provider);
  const client = OpenFeature.getClient('domain');
  client.addHandler(ProviderEvents.ConfigurationChanged, () => handled++);
  OpenFeature.addHandler(ProviderEvents.ConfigurationChanged, () => handled++);
  OpenFeature.addHooks({});
  OpenFeature.setContext({ a: 1 });
  const propagator = new sdk.AsyncLocalStorageTransactionContextPropagator();
  OpenFeature.setTransactionContextPropagator(propagator);
  await shutdown();
  assert.equal(closed, 1);
  assert.deepEqual([OpenFeature.getHooks(), OpenFeature.getContext()], [[], {}]);
  OpenFeature.setTransactionContext({ b: 1 }, () => assert.deepEqual(OpenFeature.getTransactionContext(), {}));
  assert.equal(client.providerStatus, ProviderStatus.NOT_READY);
  // Registered again, neither the old handlers nor twice the listeners of the SDK.
  await OpenFeature.setProviderAndWait('domain', provider);
  let again = 0;
  OpenFeature.addHandler(ProviderEvents.ConfigurationChanged, () => again++);
  provider.events.emit(ProviderEvents.ConfigurationChanged, {});
  await tick();
  assert.deepEqual([handled, again], [0, 1]);
});

test('1.8: isolated instances share nothing, and a provider belongs to one', async () => {
  const first = createOpenFeature();
  const second = createOpenFeature();
  assert.notEqual(first, OpenFeature);
  first.addHooks({});
  first.setContext({ a: 1 });
  let ready = 0;
  first.addHandler(ProviderEvents.Ready, () => ready++);
  const provider = other({ initialize: async () => {} });
  await first.setProviderAndWait(provider);
  await first.setProviderAndWait('also', provider);
  assert.ok(ready > 0);
  assert.equal(first.getClient().metadata.providerMetadata.name, 'probe');
  assert.deepEqual([second.getHooks(), second.getContext(), OpenFeature.getHooks(), OpenFeature.getContext()], [[], {}, [], {}]);
  assert.notEqual(second.getClient().metadata.providerMetadata.name, 'probe');
  await assert.rejects(async () => second.setProviderAndWait(provider), /another instance/);
  await assert.rejects(async () => OpenFeature.setProviderAndWait(provider), /another instance/);
  assert.throws(() => second.setProvider('x', provider), /another instance/);
  await shutdown(first);
  await second.setProviderAndWait(provider);
  assert.equal(await second.getClient().getBooleanValue('key', false), true);
  await shutdown(second);
});

test('4.2.2.2 and 4.2.2.3: freezeMetadata makes what hooks see immutable', async () => {
  await OpenFeature.setProviderAndWait(other());
  const client = freezeMetadata(freezeMetadata(OpenFeature.getClient()));
  let frozen;
  await client.getBooleanValue('key', false, {}, {
    hooks: [{ before: (context) => { frozen = [context.clientMetadata, context.providerMetadata, context.providerMetadata.details].map(Object.isFrozen); } }],
  });
  assert.deepEqual(frozen, [true, true, true]);
  assert.ok(Object.isFrozen(new BiatecFeatureProvider(options).metadata));
  const plain = {};
  assert.equal(freezeMetadata(plain), plain);
});

test('a provider that is replaced and set again while it closes waits for flags of its own', async () => {
  const source = new FakeSource();
  let closing;
  const slow = new Promise((resolve) => { closing = resolve; });
  const collector = () => ({ hook: {}, track() {}, close: () => slow });
  const provider = make(source, { connectTimeout: 5000 }, { collector });
  const first = OpenFeature.setProviderAndWait('again', provider);
  source.snapshot(flags());
  await first;
  OpenFeature.setProvider('again', other());
  let done = false;
  const second = OpenFeature.setProviderAndWait('again', provider).then(() => { done = true; });
  closing();
  await tick();
  await tick();
  const client = OpenFeature.getClient('again');
  assert.equal(done, false);
  assert.equal(client.providerStatus, ProviderStatus.NOT_READY);
  source.snapshot(flags());
  await second;
  assert.equal(client.providerStatus, ProviderStatus.READY);
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
});

test('closed and started again at once: the run before does not touch the new one', async () => {
  const source = new FakeSource();
  const provider = make(source, { connectTimeout: 30 });
  const errors = [];
  provider.events.addHandler(ProviderEvents.Error, (details) => errors.push(details.message));
  const first = provider.initialize().catch((error) => error.message);
  const closed = provider.onClose();
  const second = provider.initialize().catch((error) => error.message);
  await closed;
  assert.match(await first, /closed/);
  // The timer of the new run still runs.
  assert.match(await second, /cannot be reached/);
  // Only of the new run: the closed one does not report into it.
  assert.equal(errors.length, 1);
  assert.match(errors[0], /cannot be reached/);
  await provider.onClose();
  // A run that was resolved and closed before its start returned reports nothing.
  const seen = watch(provider);
  const third = provider.initialize();
  source.snapshot(flags());
  const closing = provider.onClose();
  await Promise.all([third, closing]);
  assert.deepEqual(seen, []);
});

test('evaluating without the SDK says when the provider is not ready or fatal', async () => {
  const source = new FakeSource();
  const provider = make(source);
  const ask = () => provider.resolveStringEvaluation('text', 'code', {}, console);
  assert.deepEqual([(await ask()).errorCode, (await ask()).value], ['PROVIDER_NOT_READY', 'code']);
  const started = provider.initialize().catch(() => undefined);
  source.listener.failure({ refused: true, fatal: true, message: 'broken' });
  await started;
  assert.equal((await ask()).errorCode, 'PROVIDER_FATAL');
  await provider.onClose();
});

test('the limit of the cache key counts names, brackets and escapes', () => {
  const cache = new EvaluationCache({});
  const key = (context) => cache.key('string', 'k', context);
  assert.notEqual(key({ a: [{}, {}] }), undefined);
  assert.equal(key({ many: Array.from({ length: 2000 }, () => ({})) }), undefined);
  assert.equal(key(Object.fromEntries([['n'.repeat(5000), 1]])), undefined);
  assert.equal(key({ quotes: '"'.repeat(3000) }), undefined);
  assert.equal(key(Object.fromEntries(Array.from({ length: 5000 }, (_, i) => [`p${i}`, 1]))), undefined);
  for (const max of [Number.NaN, -1, 1.5, Infinity, '10']) assert.throws(() => new EvaluationCache({ max }), /cache.max/);
});

test('the helpers say when the SDK is not what they expect, and change nothing', async () => {
  let cleared = 0;
  await assert.rejects(shutdown({ clearProviders: async () => { cleared++; } }), /does not support/);
  assert.equal(cleared, 0);
  const prototype = sdk.OpenFeatureAPI.prototype;
  Object.defineProperty(prototype, 'setAwaitableProvider', { configurable: true, value: undefined });
  try {
    assert.throws(() => createOpenFeature(), /does not support/);
  } finally {
    delete prototype.setAwaitableProvider;
  }
});
