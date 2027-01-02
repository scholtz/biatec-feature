import assert from 'node:assert/strict';
import http from 'node:http';
import { test } from 'node:test';
import { BiatecFeatureProvider } from '../dist/index.js';
import { FakeSource, flags, start, tick } from './helpers.mjs';

const options = { address: 'edge:8013', key: 'server-key', connectTimeout: 50 };

class FakeCollector {
  tracked = [];
  exposed = [];
  closed = 0;
  hook = { after: (context, details) => { this.exposed.push(details.flagKey); } };
  track(name, targetingKey, value, fields) { this.tracked.push({ name, targetingKey, value, fields }); }
  async close() { this.closed++; }
}

async function connected(more = {}, parts = {}) {
  const source = new FakeSource();
  const provider = new BiatecFeatureProvider({ ...options, ...more }, { source, ...parts });
  const started = await start(provider);
  source.snapshot(flags());
  await started.ready;
  return { ...started, provider, source };
}

test('track of OpenFeature reaches the collector, only for somebody', async () => {
  const collector = new FakeCollector();
  const { client } = await connected({}, { collector: () => collector });
  client.track('purchase', { targetingKey: 'u1' }, { value: 12.5 });
  client.track('visit', { targetingKey: 'u2' }, { page: '/', items: [1] });
  client.track('nobody', {});
  assert.deepEqual(collector.tracked, [
    { name: 'purchase', targetingKey: 'u1', value: 12.5, fields: {} },
    { name: 'visit', targetingKey: 'u2', value: undefined, fields: { page: '/', items: [1] } },
  ]);
});

test('every evaluation passes the hook of the collector', async () => {
  const collector = new FakeCollector();
  const { client } = await connected({}, { collector: () => collector });
  await client.getStringValue('text', 'code', { targetingKey: 'u1' });
  await client.getBooleanValue('on', false);
  assert.deepEqual(collector.exposed, ['text', 'on']);
});

test('without an address for events, nothing is sent, and the provider says so once', async () => {
  const warnings = [];
  const { client } = await connected({ logger: { error() {}, warn: (m) => warnings.push(m), info() {}, debug() {} } });
  client.track('purchase', { targetingKey: 'u1' });
  client.track('purchase', { targetingKey: 'u2' });
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
  assert.equal(warnings.filter((m) => m.includes('url')).length, 1);
});

test('a flag with a running experiment says it too, when evaluated', async () => {
  const warnings = [];
  const source = new FakeSource();
  const provider = new BiatecFeatureProvider({ ...options, logger: { error() {}, warn: (m) => warnings.push(m), info() {}, debug() {} } }, { source });
  const { client, ready } = await start(provider);
  source.snapshot(JSON.stringify({ flags: { f: { state: 'ENABLED', variants: { a: 1 }, defaultVariant: 'a', metadata: { biatecExposure: true } } } }));
  await ready;
  await client.getNumberValue('f', 0, { targetingKey: 'u' });
  await client.getNumberValue('f', 0, { targetingKey: 'u2' });
  assert.equal(warnings.filter((m) => m.includes('url')).length, 1);
});

test('a key with a line break is trimmed for the events as well', async () => {
  const received = [];
  const server = http.createServer((request, response) => { received.push(request.headers.authorization); request.resume(); response.writeHead(202).end(); });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { client, provider } = await connected({ key: 'server-key\n', url: `http://127.0.0.1:${server.address().port}`, flushInterval: 20 });
  client.track('purchase', { targetingKey: 'u1' });
  await provider.onClose();
  await new Promise((resolve) => server.close(resolve));
  assert.deepEqual(received, ['Bearer server-key']);
});

test('closing does not wait for ever for a collector that does not finish', async () => {
  const hanging = { hook: {}, track() {}, close: () => new Promise(() => {}) };
  const { provider } = await connected({ closeTimeout: 30 }, { collector: () => hanging });
  const started = Date.now();
  await provider.onClose();
  assert.ok(Date.now() - started < 1000);
});

test('closing delivers what is left, and a new start has a new collector', async () => {
  const made = [];
  const { provider } = await connected({}, { collector: () => { made.push(new FakeCollector()); return made.at(-1); } });
  await provider.onClose();
  assert.deepEqual(made.map((c) => c.closed), [1]);
  // A collector that fails to deliver does not stop the close.
  made.length = 0;
  const failing = new BiatecFeatureProvider(options, { source: new FakeSource(), collector: () => ({ hook: {}, track() {}, close: () => Promise.reject(new Error('down')) }) });
  const pending = failing.initialize().catch(() => undefined);
  await failing.onClose();
  await pending;
  const again = provider.initialize().catch(() => undefined);
  await tick();
  assert.equal(made.length, 1);
  await provider.onClose();
  await again;
});

test('with the address of the edge, the package itself sends the metrics, with the key', async () => {
  const received = [];
  const server = http.createServer((request, response) => {
    let body = '';
    request.on('data', (chunk) => { body += chunk; });
    request.on('end', () => { received.push({ path: request.url, authorization: request.headers.authorization, body: JSON.parse(body) }); response.writeHead(202).end(); });
  });
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { client, provider } = await connected({ url: `http://127.0.0.1:${server.address().port}`, flushInterval: 20 });
  client.track('purchase', { targetingKey: 'u1' }, { value: 3 });
  await provider.onClose();
  await new Promise((resolve) => server.close(resolve));
  assert.deepEqual(received, [{ path: '/v1/events', authorization: 'Bearer server-key', body: { exposures: [], metrics: [{ name: 'purchase', targetingKey: 'u1', value: 3 }] } }]);
});
