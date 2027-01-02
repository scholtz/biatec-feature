import assert from 'node:assert/strict';
import { test } from 'node:test';
import { OpenFeature, ProviderStatus } from '@openfeature/server-sdk';
import { BiatecFeatureProvider } from '../dist/index.js';
import { FakeSource, FakeStore, flags, start, tick, until } from './helpers.mjs';

const options = { address: 'edge:8013', key: 'server-key', connectTimeout: 50 };
const make = (source, store, more = {}) => new BiatecFeatureProvider({ ...options, ...more }, { source, store });

test('starts with the flags of the edge and keeps a copy', async () => {
  const source = new FakeSource();
  const store = new FakeStore();
  const { client, ready } = await start(make(source, store));
  source.snapshot(flags(), { region: 'eu' });
  await ready;
  assert.equal(client.providerStatus, ProviderStatus.READY);
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
  assert.equal(await client.getBooleanValue('on', false), true);
  assert.equal(await client.getBooleanValue('missing', true), true);
  await until(() => store.writes.length === 1);
  assert.deepEqual(store.writes[0], { flags: flags(), context: { region: 'eu' } });
});

test('values from the edge win over those of the application', async () => {
  const source = new FakeSource();
  const provider = make(source);
  const { client, ready } = await start(provider);
  source.snapshot(JSON.stringify({ flags: { who: { state: 'ENABLED', variants: { a: 'a', b: 'b' }, defaultVariant: 'a', targeting: { if: [{ '==': [{ var: 'region' }, 'eu'] }, 'b', 'a'] } } } }), { region: 'eu' });
  await ready;
  assert.equal(await client.getStringValue('who', 'code', { region: 'us' }), 'b');
});

test('a change is reported and replaces the flags; the same flags again do not write the copy again', async () => {
  const source = new FakeSource();
  const store = new FakeStore();
  const { client, ready, events } = await start(make(source, store));
  source.snapshot(flags());
  await ready;
  source.snapshot(flags());
  source.snapshot(flags({ defaultVariant: 'bye' }));
  await tick();
  assert.equal(await client.getStringValue('text', 'code'), 'bye');
  assert.deepEqual(events.filter((e) => e.name === 'PROVIDER_CONFIGURATION_CHANGED').map((e) => e.flagsChanged), [['text']]);
  await until(() => store.writes.length === 2);
  assert.equal(store.writes.length, 2);
});

test('starts from the copy when the edge cannot be reached, and says that it is stale', async () => {
  const source = new FakeSource();
  const store = new FakeStore({ flags: flags(), context: { region: 'eu' }, savedAt: 1 });
  const provider = make(source, store);
  const { client, ready, events } = await start(provider);
  source.unreachable();
  await ready;
  await tick();
  assert.equal(client.providerStatus, ProviderStatus.STALE);
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
  assert.equal(store.writes.length, 0, 'the copy is not written again');

  // The edge answers later: ready again, and the changes are reported.
  source.snapshot(flags({ defaultVariant: 'bye' }));
  await tick();
  assert.equal(client.providerStatus, ProviderStatus.READY);
  assert.equal(await client.getStringValue('text', 'code'), 'bye');
  assert.deepEqual(events.map((e) => e.name), ['PROVIDER_READY', 'PROVIDER_STALE', 'PROVIDER_READY', 'PROVIDER_CONFIGURATION_CHANGED']);
});

test('without a first answer the copy is used when the time is up', async () => {
  const source = new FakeSource();
  const { client, ready } = await start(make(source, new FakeStore({ flags: flags(), savedAt: 1 })));
  await ready;
  await tick();
  assert.equal(client.providerStatus, ProviderStatus.STALE);
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
});

test('without an edge and without a copy the start fails, and the provider recovers when the edge answers', async () => {
  const source = new FakeSource();
  const { client, ready, events, failures } = await start(make(source, new FakeStore()));
  source.unreachable();
  await ready;
  assert.match(failures[0], /no usable copy/);
  assert.equal(client.providerStatus, ProviderStatus.ERROR);
  assert.equal(await client.getStringValue('text', 'code'), 'code');
  source.snapshot(flags());
  await tick();
  assert.equal(client.providerStatus, ProviderStatus.READY);
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
  assert.ok(events.some((e) => e.name === 'PROVIDER_READY'));
});

test('no copy is used without the setting', async () => {
  const source = new FakeSource();
  const provider = new BiatecFeatureProvider(options, { source });
  const { client, ready } = await start(provider);
  source.unreachable();
  await ready;
  assert.equal(client.providerStatus, ProviderStatus.ERROR);
});

test('a refusal is not served from the copy, and removes it', async () => {
  const source = new FakeSource();
  const store = new FakeStore({ flags: flags(), savedAt: 1 });
  const { client, ready, failures } = await start(make(source, store));
  source.refused();
  await ready;
  assert.match(failures[0], /refuses/);
  assert.equal(client.providerStatus, ProviderStatus.ERROR);
  assert.equal(await client.getStringValue('text', 'code'), 'code');
  assert.equal(store.cleared, 1);
  await tick();
  assert.equal(store.saved, undefined);
});

test('a refusal while running stops the flags', async () => {
  const source = new FakeSource();
  const store = new FakeStore();
  const { client, ready, events } = await start(make(source, store));
  source.snapshot(flags());
  await ready;
  source.refused('key revoked');
  await tick();
  assert.equal(client.providerStatus, ProviderStatus.ERROR);
  assert.equal(await client.getStringValue('text', 'code'), 'code');
  assert.equal(store.cleared, 1);
  assert.deepEqual(events.map((e) => e.name), ['PROVIDER_READY', 'PROVIDER_ERROR']);
  // OpenFeature 5.1.5: an error event says what kind of error it is.
  assert.equal(events[1].errorCode, 'GENERAL');
  // The same refusal again says nothing new.
  source.refused('key revoked');
  assert.equal(events.length, 2);
});

test('the network away while running makes the flags stale, and ready when it is back', async () => {
  const source = new FakeSource();
  const { client, ready, events } = await start(make(source, new FakeStore()));
  source.snapshot(flags());
  await ready;
  source.unreachable();
  await tick();
  assert.equal(client.providerStatus, ProviderStatus.STALE);
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
  source.snapshot(flags());
  await tick();
  assert.equal(client.providerStatus, ProviderStatus.READY);
  assert.deepEqual(events.map((e) => e.name), ['PROVIDER_READY', 'PROVIDER_STALE', 'PROVIDER_READY']);
});

test('an old copy is not used', async () => {
  const source = new FakeSource();
  const store = new FakeStore({ flags: flags(), savedAt: 1_000 });
  const provider = new BiatecFeatureProvider({ ...options, copy: { directory: 'unused', maxAge: 500 } }, { source, store, now: () => 2_000 });
  const { client, ready } = await start(provider);
  source.unreachable();
  await ready;
  assert.equal(client.providerStatus, ProviderStatus.ERROR);
  // A younger one is.
  const young = new BiatecFeatureProvider({ ...options, copy: { directory: 'unused', maxAge: 5_000 } }, { source: new FakeSource(), store, now: () => 2_000 });
  const second = await start(young);
  await second.ready;
  assert.equal(await second.client.getStringValue('text', 'code'), 'hello');
});

test('flags that cannot be read do not replace the ones before', async () => {
  const source = new FakeSource();
  const store = new FakeStore();
  const { client, ready } = await start(make(source, store));
  source.snapshot(flags());
  await ready;
  source.snapshot('{ not json');
  source.snapshot(JSON.stringify({ flags: { text: { state: 'ENABLED', variants: {}, defaultVariant: 'x' } } }));
  await tick();
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
  assert.equal(store.writes.length, 1);
});

test('a copy that cannot be read is no copy', async () => {
  const source = new FakeSource();
  const { client, ready } = await start(make(source, new FakeStore({ flags: '{ not json', savedAt: 1 })));
  source.unreachable();
  await ready;
  assert.equal(client.providerStatus, ProviderStatus.ERROR);
});

test('a copy that cannot be saved does not disturb, and is tried again with the next flags', async () => {
  const source = new FakeSource();
  const store = new FakeStore();
  store.failing = 'disk full';
  const { client, ready } = await start(make(source, store));
  source.snapshot(flags());
  await ready;
  await tick();
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
  store.failing = undefined;
  source.snapshot(flags());
  await until(() => store.writes.length === 1);
});

test('closing stops the source', async () => {
  const source = new FakeSource();
  const provider = make(source, new FakeStore());
  const { ready, domain } = await start(provider);
  source.snapshot(flags());
  await ready;
  assert.equal(source.watching, 1);
  await provider.onClose();
  assert.equal(source.watching, 0);
  assert.ok(domain);
});

test('while the edge can be reached the copy is written again, so that its age is the time since the edge was last there', async () => {
  const source = new FakeSource();
  const store = new FakeStore();
  let time = 1_000;
  const provider = new BiatecFeatureProvider({ ...options, copy: { directory: 'unused', maxAge: 10_000, refresh: 1000 } }, { source, store, now: () => time });
  const { ready } = await start(provider);
  source.snapshot(flags());
  await ready;
  await until(() => store.writes.length >= 2, 4000);
  // Not while it cannot be reached.
  source.unreachable();
  await tick();
  const before = store.writes.length;
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.equal(store.writes.length, before);
  await provider.onClose();
});

test('the copy is written again when the edge is back, although the flags are the same', async () => {
  const source = new FakeSource();
  const store = new FakeStore({ flags: flags(), savedAt: 1 });
  const { ready } = await start(make(source, store));
  source.unreachable();
  await ready;
  source.snapshot(flags());
  await until(() => store.writes.length === 1);
});

test('an answer of the edge right after the start from the copy is not turned stale again', async () => {
  const source = new FakeSource();
  const { client, ready, events } = await start(make(source, new FakeStore({ flags: flags(), savedAt: 1 })));
  source.unreachable();
  await ready;
  source.snapshot(flags());
  await tick();
  await tick();
  assert.equal(client.providerStatus, ProviderStatus.READY);
  assert.ok(!events.some((e) => e.name === 'PROVIDER_STALE'));
});

test('a slow read of the copy is waited for when the time is up', async () => {
  const source = new FakeSource();
  const store = new FakeStore({ flags: flags(), savedAt: 1 });
  const read = store.read.bind(store);
  store.read = async () => { await new Promise((resolve) => setTimeout(resolve, 80)); return read(); };
  const { client, ready, failures } = await start(make(source, store, { connectTimeout: 30 }));
  source.unreachable();
  await ready;
  assert.deepEqual(failures, []);
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
});

test('a provider that was closed starts again from nothing', async () => {
  const source = new FakeSource();
  const provider = make(source, new FakeStore());
  const first = start(provider);
  source.snapshot(flags());
  await first.ready;
  await provider.onClose();
  assert.equal(source.watching, 0);
  const again = provider.initialize();
  assert.equal(source.watching, 1);
  // Nothing is left from before.
  assert.equal((await provider.resolveStringEvaluation('text', 'code', {}, console)).reason, 'ERROR');
  source.snapshot(flags());
  await again;
  assert.equal((await provider.resolveStringEvaluation('text', 'code', {}, console)).value, 'hello');
});

test('closing during the start ends the start, and nothing happens after it', async () => {
  const source = new FakeSource();
  const store = new FakeStore({ flags: flags(), savedAt: 1 });
  const provider = make(source, store);
  const pending = provider.initialize();
  await provider.onClose();
  await assert.rejects(pending, /closed/);
  // The time of the start passes: the closed provider does not start from the copy.
  await new Promise((resolve) => setTimeout(resolve, 120));
  assert.equal((await provider.resolveStringEvaluation('text', 'code', {}, console)).reason, 'ERROR');
  // And it can be started again.
  const again = provider.initialize();
  source.snapshot(flags());
  await again;
  assert.equal((await provider.resolveStringEvaluation('text', 'code', {}, console)).value, 'hello');
  await provider.onClose();
});

test('a copy that is being written when the edge refuses does not come back', async () => {
  const source = new FakeSource();
  const store = new FakeStore();
  store.slow = 40;
  const { ready } = await start(make(source, store));
  source.snapshot(flags());
  await ready;
  source.refused('revoked');
  await until(() => store.cleared === 1);
  assert.equal(store.saved, undefined);
  assert.equal(store.writes.length, 1, 'the write finished first, and then the copy was deleted');
});

test('a copy from the future is too old, too', async () => {
  const store = new FakeStore({ flags: flags(), savedAt: 10 * 24 * 3600_000 });
  const provider = new BiatecFeatureProvider({ ...options, copy: { directory: 'unused', maxAge: 3600_000 } }, { source: new FakeSource(), store, now: () => 1000 });
  const { client, ready } = await start(provider);
  await ready;
  assert.equal(client.providerStatus, ProviderStatus.ERROR);
});

test('a source that cannot start does not leave anything running', async () => {
  const source = { watch() { throw new Error('no'); } };
  const provider = make(source, new FakeStore());
  await assert.rejects(provider.initialize(), /no/);
  await new Promise((resolve) => setTimeout(resolve, 120));
  assert.equal((await provider.resolveStringEvaluation('text', 'code', {}, console)).reason, 'ERROR');
});

/** The rule of the condition "at is after a moment", as `projects/control-plane/src/compile.rs` writes it. */
function after(attribute, moment) {
  const text = { cat: [{ var: attribute }, ''] };
  const full = { cat: [{ var: attribute }, 'T00:00:00'] };
  const parts = [[0, 4], [5, 2], [8, 2], [11, 2], [14, 2], [17, 2]];
  const is = (at, c) => ({ '==': [{ substr: [text, at, 1] }, c] });
  const part = (at, length, allowed) => ({ in: [{ substr: [full, at, length] }, allowed] });
  const two = (from, to) => Array.from({ length: to - from + 1 }, (_, i) => String(from + i).padStart(2, '0')).join('');
  const digit = (at) => part(at, 1, '0123456789');
  return { and: [
    is(4, '-'), is(7, '-'),
    { or: [is(10, ''), { and: [is(16, ':'), { or: [{ ends_with: [text, 'Z'] }, { ends_with: [text, '+00:00'] }] }] }] },
    { and: [digit(0), digit(1), digit(2), digit(3), part(5, 2, two(1, 12)), part(8, 2, two(1, 31)), part(11, 2, two(0, 23)),
      part(14, 1, '012345'), digit(15), part(17, 1, '0123456'), digit(18)] },
    { '>=': [{ cat: parts.map(([start, length]) => ({ substr: [full, start, length] })) }, moment] },
  ] };
}

test('a Date in the context meets a date condition, as its text does over OFREP', async () => {
  const source = new FakeSource();
  const provider = make(source);
  const { client, ready } = await start(provider);
  const flag = (targeting) => ({ state: 'ENABLED', variants: { on: true, off: false }, defaultVariant: 'off', targeting: { if: [targeting, 'on', null] } });
  source.snapshot(JSON.stringify({ flags: { top: flag(after('at', 20270102000000)), nested: flag(after('order.dates.0', 20270102000000)) } }));
  await ready;
  const date = new Date('2027-01-02T10:00:00Z');
  assert.equal(await client.getBooleanValue('top', false, { at: date }), true);
  assert.equal(await client.getBooleanValue('top', false, { at: new Date('2027-01-01T10:00:00Z') }), false);
  assert.equal(await client.getBooleanValue('nested', false, { order: { dates: [date] } }), true);
  assert.equal(await client.getBooleanValue('top', false, { at: new Date('nonsense') }), false);
  await OpenFeature.close();
});

test('a context that contains itself, or cannot be read through, still evaluates', async () => {
  const source = new FakeSource();
  const provider = make(source);
  const { client, ready } = await start(provider);
  source.snapshot(flags());
  await ready;
  const request = { at: new Date('2027-01-02T10:00:00Z') };
  request.self = request;
  const broken = { get trap() { throw new Error('not for reading'); } };
  for (const context of [{ request }, { broken }, { connection: new (class { get trap() { throw new Error('read'); } })() }]) {
    const details = await provider.resolveBooleanEvaluation('on', false, context, { error() {}, warn() {}, info() {}, debug() {} });
    assert.deepEqual([details.value, details.errorCode], [true, undefined]);
  }
  assert.equal(await client.getBooleanValue('on', false, { request }), true);
  await OpenFeature.close();
});

test('dates keep their place in sparse arrays and in circles, beside a getter that throws', async () => {
  const source = new FakeSource();
  const provider = make(source);
  const { ready } = await start(provider);
  const names = ['order.dates.1', 'request.self.at', 'at'];
  const flag = (name) => ({ state: 'ENABLED', variants: { on: true, off: false }, defaultVariant: 'off', targeting: { if: [{ starts_with: [{ var: name }, '2027-01-02T'] }, 'on', null] } });
  source.snapshot(JSON.stringify({ flags: Object.fromEntries(names.map((name) => [name, flag(name)])) }));
  await ready;
  const date = new Date('2027-01-02T10:00:00Z');
  const request = { at: date };
  request.self = request;
  const dates = [];
  dates[1] = date;
  const context = { at: date, order: { dates }, request, lazy: { get relation() { throw new Error('not loaded'); } } };
  for (const name of names) assert.equal((await provider.resolveBooleanEvaluation(name, false, context, console)).value, true, name);
  await OpenFeature.close();
});
