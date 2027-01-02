import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { after, before, beforeEach, test } from 'node:test';
import { FeatureEvents } from '../dist/index.js';

let server, baseUrl, requests, status, delay, active, overlapped;

before(async () => {
  server = createServer(async (request, response) => {
    let body = '';
    for await (const part of request) body += part;
    requests.push({ url: request.url, key: request.headers.authorization, ...JSON.parse(body) });
    active++;
    if (active > 1) overlapped = true;
    if (delay === Infinity) return;
    if (delay) await new Promise((resolve) => setTimeout(resolve, delay));
    active--;
    response.writeHead(status).end();
  });
  await new Promise((done) => server.listen(0, '127.0.0.1', done));
  baseUrl = `http://127.0.0.1:${server.address().port}/`;
});
beforeEach(() => { requests = []; status = 202; delay = 0; active = 0; overlapped = false; });
after(() => server.close());

const create = (options) => new FeatureEvents({ baseUrl, key: 'bfs_test', flushInterval: 60_000, ...options });
const evaluated = (events, targetingKey, details) =>
  events.hook.after({ context: { targetingKey } }, { flagKey: 'f', variant: 'on', flagMetadata: { experiment: 'e' }, ...details });

test('the hook reports each exposure once, and only for experiments', async () => {
  const events = create();
  evaluated(events, 'u1');
  evaluated(events, 'u1');
  evaluated(events, 'u2');
  evaluated(events, undefined);
  evaluated(events, 'u3', { flagMetadata: {} });
  evaluated(events, 'u3', { variant: undefined });
  await events.close();
  assert.equal(requests.length, 1);
  assert.deepEqual([requests[0].url, requests[0].key], ['/v1/events', 'Bearer bfs_test']);
  assert.deepEqual(requests[0].exposures, ['u1', 'u2'].map((targetingKey) => ({ flag: 'f', variant: 'on', targetingKey })));
});

test('a provider gets the tracking function of OpenFeature', async () => {
  const events = create();
  const provider = { metadata: { name: 'p' } };
  assert.equal(events.withTracking(provider), provider);
  provider.track('purchase', { targetingKey: 'u' }, { value: 49.9, currency: 'EUR' });
  provider.track('visit', { targetingKey: 'u' }, {});
  provider.track('visit', { targetingKey: 'u' });
  provider.track('visit', {}, {});
  await events.close();
  assert.deepEqual(requests[0].metrics.map((m) => [m.name, m.value, m.fields]), [
    ['purchase', 49.9, { currency: 'EUR' }], ['visit', 1, undefined], ['visit', 1, undefined],
  ]);
});

test('custom fields are sent within the limits, and the event also beyond them', async () => {
  const events = create();
  const kept = { s: 'žltý 😀', b: false, n: 0, o: { list: [[{ a: 1 }]] }, at: new Date(0) };
  events.track('kept', 'u', undefined, kept);
  const many = Object.fromEntries(Array.from({ length: 21 }, (_, i) => [`f${i}`, i]));
  const cyclic = {};
  cyclic.self = cyclic;
  const beyond = [
    many, cyclic, { a: 'x'.repeat(2_048) }, { ['n'.repeat(101)]: 1 }, { a: { ['n'.repeat(101)]: 1 } },
    { a: [[[[[1]]]]] }, { a: 'x\0' }, { 'x\0': 1 }, { a: '\ud800' }, { a: 1n }, 'abc', [1],
  ];
  for (const fields of beyond) events.track('beyond', 'u', 2, fields);
  await events.close();
  const [first, ...rest] = requests[0].metrics;
  assert.deepEqual(first, { name: 'kept', targetingKey: 'u', value: 1, fields: { ...kept, at: '1970-01-01T00:00:00.000Z' } });
  assert.deepEqual(rest, beyond.map(() => ({ name: 'beyond', targetingKey: 'u', value: 2 })));
  assert.equal(events.droppedFields, beyond.length);
});

test('a provider keeps its own tracking', async () => {
  const events = create();
  const provider = { seen: [], track(...args) { this.seen.push(args); } };
  // Wrapping it again changes nothing.
  events.withTracking(events.withTracking(provider)).track('purchase', { targetingKey: 'u' }, { value: 2 });
  await events.close();
  assert.deepEqual(provider.seen, [['purchase', { targetingKey: 'u' }, { value: 2 }]]);
  assert.equal(requests[0].metrics.length, 1);
});

test('one unreadable event does not spoil the others', async () => {
  const events = create();
  for (const value of [NaN, Infinity, -1.8e18, '19.99', null, true]) events.track('m', 'u', value);
  events.track('m', 5);
  events.track('', 'u');
  events.track('a\0', 'u');
  events.track('m'.repeat(101), 'u');
  events.track('ж'.repeat(60), 'u');
  evaluated(events, 5);
  events.track('good', 'u', 2);
  await events.close();
  assert.deepEqual(requests.map((r) => [r.exposures.length, r.metrics]), [[0, [{ name: 'good', targetingKey: 'u', value: 2 }]]]);
});

test('large queues are split, nothing is sent without events', async () => {
  const events = create();
  await events.flush();
  assert.equal(requests.length, 0);
  for (let i = 0; i < 2_500; i++) events.track('m', String(i));
  await events.close();
  assert.deepEqual(requests.map((r) => r.metrics.length), [1000, 1000, 500]);
});

test('events survive an outage and too many requests, but not a refusal', async () => {
  for (const problem of [503, 429]) {
    const events = create();
    events.track('m', 'u');
    status = problem;
    await events.flush();
    status = 202;
    requests = [];
    await events.close();
    assert.equal(requests[0].metrics.length, 1, String(problem));
  }
  const refused = create();
  refused.track('m', 'u');
  status = 401;
  await refused.flush();
  requests = [];
  await refused.close();
  assert.equal(requests.length, 0);

  const offline = create({ baseUrl: 'http://127.0.0.1:1' });
  offline.track('m', 'u');
  await offline.close();
});

test('the queue is limited', async () => {
  const events = create();
  for (let i = 0; i < 10_050; i++) events.track('m', 'u');
  await events.close();
  assert.equal(requests.reduce((sum, r) => sum + r.metrics.length, 0), 10_000);
});

test('events are delivered by themselves', async () => {
  const events = create({ flushInterval: 10 });
  events.track('m', 'u');
  const end = Date.now() + 5_000;
  while (!requests.length && Date.now() < end) await new Promise((done) => setTimeout(done, 10));
  assert.equal(requests.length, 1);
  await events.close();
});

test('an in-process provider sends its context, so that the edge can decide who takes part', async () => {
  const events = create();
  const marked = { flagMetadata: { biatecExposure: true } };
  const circular = {};
  circular.self = circular;
  events.hook.after({ context: { targetingKey: 'u1', plan: 'pro' } }, { flagKey: 'f', variant: 'on', ...marked });
  events.hook.after({ context: { targetingKey: 'u1', plan: 'pro' } }, { flagKey: 'f', variant: 'on', ...marked });
  // An answer of the edge says it already, and keeps its context to itself.
  events.hook.after({ context: { targetingKey: 'u2', plan: 'pro' } }, { flagKey: 'f', variant: 'on', flagMetadata: { experiment: 'e', biatecExposure: true } });
  // Nothing that the edge could read, or too much of it.
  events.hook.after({ context: { targetingKey: 'u3', circular } }, { flagKey: 'f', variant: 'on', ...marked });
  events.hook.after({ context: { targetingKey: 'u4', text: 'x'.repeat(9000) } }, { flagKey: 'f', variant: 'on', ...marked });
  events.hook.after({ context: { targetingKey: 'u5' } }, { flagKey: 'f', variant: 'on', flagMetadata: { biatecExposure: false } });
  await events.close();
  assert.deepEqual(requests[0].exposures, [
    { flag: 'f', variant: 'on', targetingKey: 'u1', context: { targetingKey: 'u1', plan: 'pro' } },
    { flag: 'f', variant: 'on', targetingKey: 'u2' },
  ]);
});

test('a request stays small enough for the edge, and another context is another try', async () => {
  const events = create();
  const marked = { flagMetadata: { biatecExposure: true } };
  const context = (targetingKey, plan) => ({ context: { targetingKey, plan, text: 'é'.repeat(3000) } });
  for (let i = 0; i < 100; i++) events.hook.after(context(`u${i}`, 'pro'), { flagKey: 'f', variant: 'on', ...marked });
  // Too large in bytes, though not in characters.
  events.hook.after({ context: { targetingKey: 'big', text: 'é'.repeat(5000) } }, { flagKey: 'f', variant: 'on', ...marked });
  events.hook.after(context('u0', 'free'), { flagKey: 'f', variant: 'on', ...marked });
  events.hook.after(context('u0', 'free'), { flagKey: 'f', variant: 'on', ...marked });
  // Contexts that change all the time do not make an exposure each time.
  for (let i = 0; i < 10; i++) events.hook.after({ context: { targetingKey: 'busy', now: i } }, { flagKey: 'f', variant: 'on', ...marked });
  await events.close();
  assert.ok(requests.length > 1);
  assert.equal(requests.flatMap((r) => r.exposures).filter((e) => e.targetingKey === 'busy').length, 3);
  assert.deepEqual(requests.flatMap((r) => r.exposures.map((e) => e.targetingKey)).filter((k) => k === 'big'), []);
  assert.equal(requests.flatMap((r) => r.exposures).length, 104);
  assert.equal(events.dropped, 1);
  for (const r of requests) assert.ok(r.exposures.length <= 50);
  for (const r of requests) assert.ok(JSON.stringify(r).length < 200_000);
});

test('metrics come after the exposures of the same people, also when the exposures need several requests', async () => {
  const events = create();
  const marked = { flagMetadata: { biatecExposure: true } };
  for (let i = 0; i < 120; i++) {
    events.hook.after({ context: { targetingKey: `u${i}`, plan: 'pro' } }, { flagKey: 'f', variant: 'on', ...marked });
    events.track('click', `u${i}`);
  }
  await events.close();
  assert.ok(requests.length >= 3);
  assert.equal(requests.reduce((sum, r) => sum + r.exposures.length, 0), 120);
  assert.equal(requests.reduce((sum, r) => sum + r.metrics.length, 0), 120);
  // Every metric comes in the request of its exposure, or later.
  const exposed = new Set();
  for (const request of requests) {
    for (const exposure of request.exposures) exposed.add(exposure.targetingKey);
    for (const metric of request.metrics) assert.ok(exposed.has(metric.targetingKey), metric.targetingKey);
  }
});

test('deliveries do not overlap, so a metric cannot overtake the exposure before it', async () => {
  const events = create();
  const marked = { flagMetadata: { biatecExposure: true } };
  delay = 60;
  events.hook.after({ context: { targetingKey: 'u1', plan: 'pro' } }, { flagKey: 'f', variant: 'on', ...marked });
  const first = events.flush();
  await new Promise((resolve) => setTimeout(resolve, 10));
  events.track('click', 'u1');
  await Promise.all([first, events.flush(), events.close()]);
  assert.equal(overlapped, false);
  assert.deepEqual(requests.map((r) => [r.exposures.length, r.metrics.length]), [[1, 0], [0, 1]]);
});

test('a metric is not held back by exposures that were recorded after it', async () => {
  const events = create();
  const marked = { flagMetadata: { biatecExposure: true } };
  events.hook.after({ context: { targetingKey: 'early', plan: 'pro' } }, { flagKey: 'f', variant: 'on', ...marked });
  events.track('click', 'early');
  for (let i = 0; i < 120; i++) events.hook.after({ context: { targetingKey: `late${i}`, plan: 'pro' } }, { flagKey: 'f', variant: 'on', ...marked });
  await events.close();
  assert.ok(requests.length >= 3);
  // The first request already has the metric, with the exposure before it.
  assert.deepEqual([requests[0].exposures[0].targetingKey, requests[0].metrics.map((m) => m.targetingKey)], ['early', ['early']]);
});

test('a server that does not answer does not hold the delivery for ever', async () => {
  const events = create({ timeout: 80 });
  delay = Infinity;
  events.track('click', 'u1');
  await events.close();
  delay = 0;
  await events.close();
  assert.deepEqual(requests.map((r) => r.metrics.length), [1, 1]);
});

test('timer ticks do not pile up behind a delivery that does not finish', async () => {
  const events = create({ flushInterval: 10, timeout: 150 });
  delay = Infinity;
  events.track('click', 'u1');
  await new Promise((resolve) => setTimeout(resolve, 100));
  // Only one request has started, although many ticks passed.
  assert.equal(requests.length, 1);
  delay = 0;
  await events.close();
});

test('text that the edge cannot read costs no other event its delivery', async () => {
  const events = create();
  const half = '\ud800';
  evaluated(events, `u${half}`);
  evaluated(events, 'u1', { variant: half });
  evaluated(events, 'u1', { flagKey: half });
  for (const context of [{ targetingKey: 'u2', note: half }, { targetingKey: 'u2', [half]: 1 }, { targetingKey: 'u2', list: [{ deep: half }] }]) {
    events.hook.after({ context }, { flagKey: 'f', variant: 'on', flagMetadata: { biatecExposure: true } });
  }
  evaluated(events, 'u3');
  events.track('paid', `u${half}`);
  events.track(half, 'u4');
  events.track('paid', 'u4', 1, { note: half });
  // A whole pair is an ordinary character.
  events.track('paid', 'u\u{1F600}');
  await events.close();
  assert.deepEqual(requests[0].exposures.map((e) => e.targetingKey), ['u3']);
  assert.deepEqual(requests[0].metrics.map((m) => [m.targetingKey, m.fields]), [['u4', undefined], ['u\u{1F600}', undefined]]);
  assert.deepEqual([events.dropped, events.droppedFields], [6, 1]);
});

test('an exposure that found the queue full is reported later', async () => {
  const events = create();
  for (let i = 0; i < 10_000; i++) evaluated(events, `u${i}`);
  evaluated(events, 'late');
  await events.flush();
  evaluated(events, 'late');
  await events.close();
  assert.equal(requests.flatMap((r) => r.exposures).filter((e) => e.targetingKey === 'late').length, 1);
});

/** Fills the queue, lets a delivery fail while as much as it took is queued again. */
async function failedWhileFull(events, count, batch, record) {
  status = 500;
  delay = 50;
  for (let i = 0; i < count; i++) record(`old${i}`);
  const failing = events.flush();
  while (requests.length === 0) await new Promise((resolve) => setTimeout(resolve, 5));
  for (let i = 0; i < batch; i++) record(`new${i}`);
  await failing;
  status = 202;
  delay = 0;
  requests = [];
  await events.flush();
}
const sent = (kind) => requests.flatMap((r) => r[kind]).map((event) => event.targetingKey);

test('a batch that is put back does not make the queues longer than their limit', async () => {
  const events = create();
  await failedWhileFull(events, 10_000, 1_000, (key) => evaluated(events, key));
  // The oldest stay.
  assert.deepEqual([sent('exposures').length, sent('exposures')[0], sent('exposures').at(-1)], [10_000, 'old0', 'old9999']);
  // A dropped exposure was not reported.
  requests = [];
  evaluated(events, 'new0');
  await events.flush();
  assert.deepEqual(sent('exposures'), ['new0']);

  requests = [];
  await failedWhileFull(events, 10_000, 1_000, (key) => events.track('paid', key));
  assert.deepEqual([sent('metrics').length, sent('metrics').at(-1)], [10_000, 'old9999']);
  await events.close();
});

test('nor the contexts in the queue', async () => {
  const events = create();
  const record = (targetingKey) => events.hook.after({ context: { targetingKey } }, { flagKey: 'f', variant: 'on', flagMetadata: { biatecExposure: true } });
  await failedWhileFull(events, 1_000, 50, record);
  assert.equal(sent('exposures').length, 1_000);
  requests = [];
  record('new0');
  await events.flush();
  assert.deepEqual(sent('exposures'), ['new0']);
  await events.close();
});
