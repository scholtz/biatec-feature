// The copy of the flags in Redis. The tests with a server run when REDIS_URL names one, as in CI:
//   docker run --rm -d -p 6399:6379 redis:8-alpine && REDIS_URL=redis://127.0.0.1:6399 npm test
import assert from 'node:assert/strict';
import net from 'node:net';
import { test } from 'node:test';
import { ProviderStatus } from '@openfeature/server-sdk';
import { createClient } from 'redis';
import { BiatecFeatureProvider, DiskCopy, RedisCopy } from '../dist/index.js';
import { FakeSource, flags, start, tick, until } from './helpers.mjs';

const url = process.env.REDIS_URL;
const real = { skip: url ? false : 'REDIS_URL is not set' };
const prefix = `test:${process.pid}:${Date.now()}:`;
const snapshot = { flags: flags(), context: { region: 'eu' } };

/** What the copy asks of a client, in memory. */
class Fake {
  data = new Map();
  calls = [];
  async get(key) { await this.fail(); return this.data.get(key) ?? null; }
  async set(key, value, options) { await this.fail(); this.calls.push(options); this.data.set(key, value); }
  async del(key) { await this.fail(); this.data.delete(key); }
  async fail() {
    if (this.down) throw new Error('down');
    if (this.hanging) await new Promise(() => {});
  }
}

const copy = (client, context = {}, source = 'source', options = {}) => new RedisCopy({ client, ...options }, source, { key: 'server-key', now: () => 5, ...context });

test('keeps the flags, signed, without the key', async () => {
  const client = new Fake();
  const store = copy(client);
  assert.equal(await store.read(), undefined);
  await store.write(snapshot);
  assert.deepEqual(await store.read(), { ...snapshot, savedAt: 5 });
  const [[name, value]] = client.data;
  assert.match(name, /^biatec:feature:copy:[0-9a-f]{64}$/);
  assert.ok(!value.includes('server-key'));
  assert.deepEqual(client.calls, [undefined]);
  await copy(client, { maxAge: 1000.5 }).write(snapshot);
  assert.deepEqual(client.calls[1], { PX: 1001 });
  await store.clear();
  assert.equal(client.data.size, 0);
  await store.close();
});

test('does not use what was changed, what another key wrote, or what is not a copy', async () => {
  const client = new Fake();
  const store = copy(client);
  await store.write(snapshot);
  const [[name, good]] = client.data;
  assert.equal(await copy(client, { key: 'other' }).read(), undefined);
  assert.equal(await copy(client, {}, 'another source').read(), undefined);
  const parsed = JSON.parse(good);
  for (const bad of ['no json', 'null', '{}', JSON.stringify({ ...parsed, version: 2 }), JSON.stringify({ ...parsed, mac: 'short' }),
    JSON.stringify({ ...parsed, body: parsed.body.replace('hello', 'HELLO') })]) {
    client.data.set(name, bad);
    assert.equal(await store.read(), undefined, bad);
  }
  // The copy of another source under this name, signed with the same key.
  const other = new Fake();
  await copy(other, {}, 'another source').write(snapshot);
  client.data.set(name, [...other.data.values()][0]);
  assert.equal(await store.read(), undefined);
});

test('a Redis that fails or does not answer never reaches the application', async () => {
  const client = new Fake();
  const store = copy(client, {}, 'source', { timeout: 20 });
  await store.write(snapshot);
  for (const state of ['down', 'hanging']) {
    client[state] = true;
    assert.equal(await store.read(), undefined);
    await assert.rejects(store.write(snapshot));
    await store.clear();
    client[state] = false;
  }
  // What could not be deleted is not read, and is deleted as soon as Redis answers.
  client.down = true;
  await store.clear();
  assert.equal(await store.read(), undefined);
  client.down = false;
  assert.equal(await store.read(), undefined);
  assert.equal(client.data.size, 0);
});

test('needs a url or a client', () => {
  assert.throws(() => new RedisCopy({}, 'source', { key: 'k' }), /either url or client/);
  assert.throws(() => new RedisCopy({ url: 'redis://x', client: new Fake() }, 'source', { key: 'k' }), /either url or client/);
});

/** A port on which nothing listens. */
async function closedPort() {
  const server = net.createServer();
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  const { port } = server.address();
  await new Promise((resolve) => server.close(resolve));
  return port;
}

test('a Redis that cannot be reached: the calls end in time, and closing leaves nothing running', async () => {
  const store = new RedisCopy({ url: `redis://127.0.0.1:${await closedPort()}`, timeout: 200 }, 'source', { key: 'k' });
  const started = Date.now();
  assert.equal(await store.read(), undefined);
  await assert.rejects(store.write(snapshot));
  await store.clear();
  await store.close();
  await store.close();
  assert.ok(Date.now() - started < 3000);
  const bad = new RedisCopy({ url: 'not an address' }, 'source', { key: 'k' });
  assert.equal(await bad.read(), undefined);
  await bad.close();
});

test('the provider starts without a Redis, and from the copy in one without an edge', async () => {
  const client = new Fake();
  const options = { address: 'edge:8013', key: 'server-key', connectTimeout: 50, copy: { redis: { client, timeout: 20 } } };
  const first = new FakeSource();
  const one = new BiatecFeatureProvider(options, { source: first });
  const a = await start(one);
  first.snapshot(flags(), { region: 'eu' });
  await a.ready;
  await until(() => client.data.size === 1);
  await one.onClose();

  const second = new FakeSource();
  const two = new BiatecFeatureProvider(options, { source: second });
  const b = await start(two);
  second.unreachable();
  await b.ready;
  await tick();
  assert.equal(b.client.providerStatus, ProviderStatus.STALE);
  assert.equal(await b.client.getStringValue('text', 'code'), 'hello');
  await two.onClose();

  client.hanging = true;
  const third = new FakeSource();
  const three = new BiatecFeatureProvider(options, { source: third });
  const c = await start(three);
  third.snapshot(flags());
  await c.ready;
  assert.equal(c.client.providerStatus, ProviderStatus.READY);
  await three.onClose();
});

test('with a real Redis: write, read, expiry, clear and close', real, async () => {
  const store = new RedisCopy({ url, prefix }, 'source', { key: 'server-key', maxAge: 300, now: () => 7 });
  try {
    await store.write(snapshot);
    assert.deepEqual(await store.read(), { ...snapshot, savedAt: 7 });
    await until(async () => (await store.read()) === undefined);
    await store.write(snapshot);
    await store.clear();
    assert.equal(await store.read(), undefined);
    await store.close();
    // Used again after closing, it connects again.
    await store.write(snapshot);
    assert.ok(await store.read());
    await store.clear();
  } finally {
    await store.close();
  }
});

test('with a real Redis: a client of the application is used and not closed', real, async () => {
  const client = createClient({ url });
  await client.connect();
  try {
    const store = new RedisCopy({ client, prefix }, 'source', { key: 'server-key' });
    await store.write(snapshot);
    assert.deepEqual((await store.read()).flags, snapshot.flags);
    await store.clear();
    await store.close();
    assert.ok(client.isOpen);
  } finally {
    await client.close();
  }
});

test('with a real Redis: a connection that is lost is found again', real, async (t) => {
  // Between the store and Redis, so that the connection can be cut.
  const target = new URL(url);
  const sockets = new Set();
  const proxy = net.createServer((incoming) => {
    const outgoing = net.connect(Number(target.port || 6379), target.hostname);
    for (const socket of [incoming, outgoing]) { sockets.add(socket); socket.on('error', () => {}); }
    incoming.pipe(outgoing).pipe(incoming);
  });
  await new Promise((resolve) => proxy.listen(0, '127.0.0.1', resolve));
  const { port } = proxy.address();
  const cut = () => { for (const socket of sockets) socket.destroy(); };
  const store = new RedisCopy({ url: `redis://127.0.0.1:${port}`, prefix, timeout: 300 }, 'source', { key: 'server-key' });
  t.after(async () => { await store.close(); cut(); proxy.close(); });
  await store.write(snapshot);
  const closed = new Promise((resolve) => proxy.close(resolve));
  cut();
  await closed;
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(await store.read(), undefined);
  await new Promise((resolve) => proxy.listen(port, '127.0.0.1', resolve));
  await until(async () => (await store.read()) !== undefined, 5000);
  await store.clear();
});

const GOLDEN_ID = '37e3e56647df574cfffc0c37a0ea7f7c9cfdcf3b81ae0d65328c929591337ec7';
const GOLDEN_VALUE = '{"version":1,"body":"{\\"id\\":\\"' + GOLDEN_ID + '\\",\\"flags\\":\\"{\\\\\\"flags\\\\\\":{}}\\",\\"context\\":{\\"region\\":\\"eu\\"},\\"savedAt\\":1798900000000}","mac":"pixbWFzFzThokjynGDq82lhuNis/Ju7V4PgPzjRdxyQ="}';

// The example of docs/PROVIDERS.md, which providers in other languages have to reproduce.
test('the golden vector of the saved copy', async (t) => {
  const client = new Fake();
  const { mkdtemp, readdir, rm } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const directory = await mkdtemp(`${tmpdir()}/biatec-golden-`);
  t.after(() => rm(directory, { recursive: true, force: true }));
  // The line break after the key is not part of it.
  for (const copy of [{ redis: { client } }, { directory }]) {
    const source = new FakeSource();
    const provider = new BiatecFeatureProvider({ address: 'edge.example.com:8013', project: 'shop', key: 'server-key\n', copy }, { source, now: () => 1798900000000 });
    const started = provider.initialize();
    source.snapshot('{"flags":{}}', { region: 'eu' });
    await started;
    await provider.onClose();
  }
  assert.deepEqual([...client.data], [[`biatec:feature:copy:${GOLDEN_ID}`, GOLDEN_VALUE]]);
  assert.deepEqual(await readdir(directory), [`${GOLDEN_ID.slice(0, 24)}.json`]);
});

test('with a real Redis: a provider starts from what another one saved', real, async () => {
  const options = { address: 'edge:8013', key: 'server-key', connectTimeout: 2000, copy: { redis: { url, prefix } } };
  const first = new FakeSource();
  const one = new BiatecFeatureProvider(options, { source: first });
  const a = await start(one);
  first.snapshot(flags(), { region: 'eu' });
  await a.ready;
  await one.onClose();
  const second = new FakeSource();
  const two = new BiatecFeatureProvider(options, { source: second });
  const b = await start(two);
  try {
    second.unreachable();
    await b.ready;
    await tick();
    assert.equal(b.client.providerStatus, ProviderStatus.STALE);
    assert.equal(await b.client.getStringValue('text', 'code'), 'hello');
    // A refusal deletes it.
    second.refused();
  } finally {
    await two.onClose();
  }
  const client = createClient({ url });
  await client.connect();
  assert.deepEqual(await client.keys(`${prefix}*`), []);
  await client.close();
});

test('a Redis that hangs: queued snapshots are one write, and closing ends in time', async () => {
  const client = new Fake();
  let writes = 0;
  client.set = async () => { writes++; await new Promise(() => {}); };
  const source = new FakeSource();
  const provider = new BiatecFeatureProvider({ address: 'edge:8013', key: 'k', closeTimeout: 200, copy: { redis: { client, timeout: 500 } } }, { source });
  const a = await start(provider);
  source.snapshot(flags());
  await a.ready;
  for (let i = 0; i < 40; i++) source.snapshot(flags({ description: String(i) }));
  const begun = Date.now();
  await provider.onClose();
  assert.ok(Date.now() - begun < 450, `${Date.now() - begun} ms`);
  // The one under way and the latest one.
  await until(() => writes === 2, 2000);
});

test('the copy is read once more when the time is up, if the early read found nothing', async () => {
  const client = new Fake();
  await saveCopy(client);
  let reads = 0;
  const get = client.get.bind(client);
  client.get = async (key) => (reads++ === 0 ? null : get(key));
  const source = new FakeSource();
  const provider = new BiatecFeatureProvider({ address: 'edge:8013', key: 'k', connectTimeout: 60, copy: { redis: { client } } }, { source });
  const b = await start(provider);
  source.unreachable();
  await b.ready;
  await tick();
  assert.equal(b.client.providerStatus, ProviderStatus.STALE);
  assert.equal(reads, 2);
  await provider.onClose();
});

/** Saves a copy into the client, as a run of the provider before would have. */
async function saveCopy(client) {
  const source = new FakeSource();
  const provider = new BiatecFeatureProvider({ address: 'edge:8013', key: 'k', copy: { redis: { client } } }, { source });
  const started = provider.initialize();
  source.snapshot(flags());
  await started;
  await provider.onClose();
}

test('a run waits for the writes of the run before, also its deletion of the copy', async () => {
  const client = new Fake();
  await saveCopy(client);
  const del = client.del.bind(client);
  client.del = async (key) => { await new Promise((resolve) => setTimeout(resolve, 100)); await del(key); };
  const source = new FakeSource();
  const provider = new BiatecFeatureProvider({ address: 'edge:8013', key: 'k', connectTimeout: 500, closeTimeout: 10, copy: { redis: { client } } }, { source });
  const first = provider.initialize().catch(() => undefined);
  source.refused();
  await first;
  await provider.onClose();
  const second = provider.initialize().catch((error) => error.message);
  source.unreachable();
  assert.match(await second, /no usable copy/);
  await provider.onClose();
});

const SECOND_ID = "f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd";
const SECOND_VALUE = "{\"version\":1,\"body\":\"{\\\"id\\\":\\\"f4598100075c62b2e75f1c00d17dc46ffa32c901b3cc505eb2ae6d740a76b5fd\\\",\\\"flags\\\":\\\"{\\\\\\\"flags\\\\\\\":{},\\\\\\\"metadata\\\\\\\":{\\\\\\\"owner\\\\\\\":\\\\\\\"Žofia <&> /\\\\\\\"}}\\\",\\\"context\\\":{\\\"city\\\":\\\"Košice\\\"},\\\"savedAt\\\":1798900000000}\",\"mac\":\"aIyvz9kWEYf5RNOjbKWMpvy0Vtt3tPM5WbCnuYk3eII=\"}";

test('the second golden vector: other characters, and a domain', async () => {
  const client = new Fake();
  const source = new FakeSource();
  const provider = new BiatecFeatureProvider(
    { address: 'edge.example.com:8013', project: 'shop', key: '\t server-<&>-key\u00a0\r\n', domainScoped: true, copy: { redis: { client } } },
    { source, now: () => 1798900000000 },
  );
  const started = provider.initialize({}, 'ž obchod <&>');
  source.snapshot('{"flags":{},"metadata":{"owner":"Žofia <&> /"}}', { city: 'Košice' });
  await started;
  await provider.onClose();
  assert.deepEqual([...client.data], [[`biatec:feature:copy:${SECOND_ID}`, SECOND_VALUE]]);
});

test('a deletion that failed is not forgotten by a restart, or by another provider', async () => {
  for (const another of [false, true]) {
    const client = new Fake();
    await saveCopy(client);
    const make = (source) => new BiatecFeatureProvider({ address: 'edge:8013', key: 'k', connectTimeout: 100, copy: { redis: { client, timeout: 20 } } }, { source });
    const source = new FakeSource();
    const provider = make(source);
    const first = provider.initialize().catch(() => undefined);
    client.down = true;
    source.refused();
    await first;
    await provider.onClose();
    client.down = false;
    const next = another ? new FakeSource() : source;
    const again = another ? make(next) : provider;
    const second = again.initialize().catch((error) => error.message);
    next.unreachable();
    assert.match(await second, /no usable copy/);
    assert.equal(client.data.size, 0);
    await again.onClose();
  }
});

test('a deletion that is under way counts, and a write that began before it does not undo it', async () => {
  const client = new Fake();
  await copy(client).write(snapshot);
  const del = client.del.bind(client);
  let release;
  client.del = () => new Promise((resolve) => { release = () => resolve(); });
  const clearing = copy(client).clear();
  // Another store of the same copy, while the first one is still deleting.
  client.del = del;
  assert.equal(await copy(client).read(), undefined);
  release();
  await clearing;
  const set = client.set.bind(client);
  let written;
  client.set = (...parts) => new Promise((resolve) => { written = () => resolve(set(...parts)); });
  const writing = copy(client).write(snapshot);
  client.down = true;
  await copy(client).clear();
  client.down = false;
  written();
  await writing;
  assert.equal(await copy(client).read(), undefined);
});

test('the directory remembers a deletion that failed', async (t) => {
  const { mkdtemp, mkdir, readdir, readFile, rm, writeFile } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const directory = await mkdtemp(`${tmpdir()}/biatec-deletion-`);
  t.after(() => rm(directory, { recursive: true, force: true }));
  await new DiskCopy(directory, 'source').write(snapshot);
  const file = `${directory}/${(await readdir(directory))[0]}`;
  const content = await readFile(file, 'utf8');
  // Something that cannot be deleted in its place makes the deletion fail.
  await rm(file);
  await mkdir(file);
  await new DiskCopy(directory, 'source').clear();
  assert.equal(await new DiskCopy(directory, 'source').read(), undefined);
  await rm(file, { recursive: true });
  await writeFile(file, content);
  assert.equal(await new DiskCopy(directory, 'source').read(), undefined);
  assert.deepEqual(await readdir(directory), []);
  await new DiskCopy(directory, 'source').write(snapshot);
  assert.ok(await new DiskCopy(directory, 'source').read());
});

/** A client whose `SET` takes effect only when the test says so, whatever was sent after it. */
class Late extends Fake {
  held = [];
  async set(key, value) {
    await new Promise((arrive) => this.held.push(arrive));
    this.data.set(key, value);
  }
}

test('a write that was given up does not bring a deleted copy back', async () => {
  const client = new Late();
  const store = copy(client, {}, 'late', { timeout: 20 });
  await assert.rejects(store.write(snapshot), /did not answer/);
  await store.clear();
  // Arrived, and its answer not yet: not read, also by another store of the process.
  const [arrive] = client.held;
  client.data.set('unused', '');
  assert.equal(await copy(client, {}, 'late', { timeout: 20 }).read(), undefined);
  arrive();
  await until(() => client.data.size === 1);
  assert.equal(await store.read(), undefined);
  // The note is gone then: a later copy is read.
  const written = store.write(snapshot);
  await until(() => client.held.length === 2);
  client.held[1]();
  await written;
  assert.deepEqual(await store.read(), { ...snapshot, savedAt: 5 });
});

test('a write that was given up is left alone when nothing was to be deleted', async () => {
  const client = new Late();
  const store = copy(client, {}, 'left', { timeout: 20 });
  await assert.rejects(store.write(snapshot));
  client.held[0]();
  await tick();
  assert.deepEqual(await store.read(), { ...snapshot, savedAt: 5 });
});
