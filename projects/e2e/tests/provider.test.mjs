// The provider of Biatec Feature against the real edge: the flags, and a start while the edge cannot be reached.
import assert from 'node:assert/strict';
import { mkdtemp, readdir, readFile, rm } from 'node:fs/promises';
import net from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { BiatecFeatureProvider } from '@biatec/feature-provider';
import { OpenFeature, ProviderStatus } from '@openfeature/server-sdk';
import { Session, adminPassword, edge, evaluate, unique, until, variant } from '../lib.mjs';

const project = unique('provider');
let keys, directory, proxy;
const providers = [];

/** A connection to the edge that the test can cut: the provider needs the same address when it starts again. */
function relay(target, port = 0) {
  const sockets = new Set();
  const server = net.createServer((client) => {
    const upstream = net.connect(target);
    for (const socket of [client, upstream]) {
      sockets.add(socket);
      socket.on('close', () => sockets.delete(socket)).on('error', () => socket.destroy());
    }
    client.pipe(upstream).pipe(client);
  });
  return new Promise((resolve) => server.listen(port, '127.0.0.1', () => resolve({
    port: server.address().port,
    stop: () => new Promise((done) => { for (const socket of sockets) socket.destroy(); server.close(done); }),
  })));
}

const connect = async (name, options = {}) => {
  const provider = new BiatecFeatureProvider({
    address: `127.0.0.1:${proxy.port}`, key: keys.server, project, copy: { directory }, connectTimeout: 3000, backoff: 100, maxBackoff: 500, ...options,
  });
  providers.push(provider);
  const events = [];
  provider.events.addHandler('PROVIDER_STALE', () => events.push('stale'));
  provider.events.addHandler('PROVIDER_READY', () => events.push('ready'));
  const started = await OpenFeature.setProviderAndWait(name, provider).then(() => undefined, (error) => error);
  return { client: OpenFeature.getClient(name), events, started };
};

before(async () => {
  directory = await mkdtemp(join(tmpdir(), 'bf-provider-'));
  const admin = await Session.login('admin', adminPassword);
  keys = await admin.project(project, [
    { key: 'text', type: 'string', variants: { hello: 'hello', bye: 'bye' } },
    { key: 'plan', type: 'boolean' },
    { key: 'ab', type: 'string', variants: { a: 'A', b: 'B' } },
  ]);
  await admin.configure(project, 'text', variant('hello'));
  await admin.configure(project, 'plan', {
    enabled: true, fallthrough: { variant: 'off' },
    rules: [{ conditions: [{ attribute: 'plan', operator: 'one_of', values: ['pro'] }], serve: { variant: 'on' } }],
  });
  await admin.configure(project, 'ab', {
    enabled: true, fallthrough: { split: [{ variant: 'a', weight: 50_000 }, { variant: 'b', weight: 50_000 }] },
    rules: [{ conditions: [{ attribute: 'plan', operator: 'one_of', values: ['pro'] }], serve: { variant: 'b' } }],
  });
  proxy = await relay({ host: '127.0.0.1', port: 18013 });
});

after(async () => {
  for (const provider of providers) await provider.onClose();
  await proxy.stop();
  await rm(directory, { recursive: true, force: true });
});

test('evaluates the flags of the edge in the process, and keeps a copy without the key', async () => {
  const { client, started } = await connect('first');
  assert.equal(started, undefined);
  assert.equal(client.providerStatus, ProviderStatus.READY);
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
  assert.equal(await client.getBooleanValue('plan', false, { plan: 'pro' }), true);
  assert.equal(await client.getBooleanValue('plan', true, { plan: 'free' }), false);
  // A file that is being written has the name of a temporary file.
  const copies = async () => (await readdir(directory)).filter((name) => name.endsWith('.json'));
  await until('the copy', async () => (await copies()).length === 1);
  const text = await readFile(join(directory, (await copies())[0]), 'utf8');
  assert.ok(!text.includes(keys.server), 'the key is not in the copy');
  assert.ok(text.includes('plan'));
});

test('says SPLIT where the edge does, with the same variant', async () => {
  const { client } = await connect('split');
  for (const unit of ['u1', 'u2', 'u3', 'u4', 'u5', 'u6']) {
    for (const plan of ['free', 'pro']) {
      const context = { targetingKey: unit, plan };
      const mine = await client.getStringDetails('ab', 'code', context);
      const theirs = (await evaluate(edge[0], keys.server, 'ab', context)).body;
      assert.equal(mine.variant, theirs.variant, `${unit} ${plan}`);
      assert.equal(mine.reason, plan === 'pro' ? 'TARGETING_MATCH' : 'SPLIT', `${unit} ${plan}`);
      assert.equal(theirs.reason, mine.reason, `${unit} ${plan}`);
    }
  }
});

test('starts from the copy while the edge cannot be reached, and changes when it is back', async () => {
  await proxy.stop();
  const port = proxy.port;
  const started = Date.now();
  const { client, started: failure } = await connect('offline');
  assert.equal(failure, undefined);
  assert.ok(Date.now() - started < 3000, 'a refused connection does not wait for the end of the time');
  await until('stale', () => client.providerStatus === ProviderStatus.STALE);
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
  assert.equal(await client.getBooleanValue('plan', false, { plan: 'pro' }), true);

  // The edge is reachable again, with a change on the way.
  const admin = await Session.login('admin', adminPassword);
  await admin.configure(project, 'text', variant('bye'));
  proxy = await relay({ host: '127.0.0.1', port: 18013 }, port);
  await until('ready', () => client.providerStatus === ProviderStatus.READY, 30_000);
  await until('the change', async () => (await client.getStringValue('text', 'code')) === 'bye', 30_000);
});

test('without a copy there is nothing to start from, and a wrong key is not served from the copy', async () => {
  const empty = await mkdtemp(join(tmpdir(), 'bf-provider-empty-'));
  const before = providers.length;
  try {
    await proxy.stop();
    const port = proxy.port;
    const lonely = await connect('lonely', { copy: { directory: empty } });
    assert.match(lonely.started.message, /no usable copy/);
    assert.equal(lonely.client.providerStatus, ProviderStatus.ERROR);
    assert.equal(await lonely.client.getStringValue('text', 'code'), 'code');
    proxy = await relay({ host: '127.0.0.1', port: 18013 }, port);
    await until('ready after the start failed', () => lonely.client.providerStatus === ProviderStatus.READY, 30_000);

    const wrong = await connect('wrong', { key: 'server-not-a-key' });
    assert.match(wrong.started.message, /refuses/);
    assert.equal(wrong.client.providerStatus, ProviderStatus.ERROR);
    assert.equal(await wrong.client.getStringValue('text', 'code'), 'code');
  } finally {
    // One of them may still be writing its copy.
    for (const provider of providers.slice(before)) await provider.onClose();
    await rm(empty, { recursive: true, force: true, maxRetries: 10 });
  }
});

test('one package: experiments and clicks reach the edge without anything else installed', async () => {
  const admin = await Session.login('admin', adminPassword);
  const experiment = unique('one-package');
  const own = await admin.project(experiment, [{ key: 'button', type: 'boolean' }]);
  await admin.configure(experiment, 'button', {
    enabled: true, fallthrough: { split: [{ variant: 'on', weight: 50_000 }, { variant: 'off', weight: 50_000 }] },
  });
  await admin.call('POST', `/projects/${experiment}/experiments`, {
    key: 'button', name: 'Button', environment: 'development', flag: 'button', control_variant: 'off',
    metrics: [{ event: 'click', kind: 'conversion' }],
  });
  await admin.call('POST', `/projects/${experiment}/experiments/button/start`);
  await until('experiment on the edge', async () =>
    (await evaluate(edge[1], own.server, 'button', { targetingKey: 'probe' })).body?.metadata?.experiment);

  const provider = new BiatecFeatureProvider({ address: '127.0.0.1:18013', key: own.server, project: experiment, url: edge[1], flushInterval: 200 });
  providers.push(provider);
  await OpenFeature.setProviderAndWait('one-package', provider);
  const client = OpenFeature.getClient('one-package');
  // The definition has the experiment once the provider answers like this.
  await until('definition', async () => (await client.getBooleanDetails('button', false, { targetingKey: 'x' })).flagMetadata?.biatecExposure === true);
  const clicks = { on: 0, off: 0 };
  for (let i = 0; i < 100; i++) {
    const targetingKey = `person-${i}`;
    const { value } = await client.getBooleanDetails('button', false, { targetingKey });
    if (i % 10 < (value ? 6 : 2)) {
      client.track('click', { targetingKey });
      clicks[value ? 'on' : 'off'] += 1;
    }
  }
  // `x` of the definition, the probe of the edge, and the 100 people.
  await provider.onClose();
  const results = await until('results', async () => {
    const r = await admin.call('GET', `/projects/${experiment}/experiments/button/results`);
    const complete = r.metrics[0].variants.every((v) => Math.round(v.mean * r.units[v.variant]) === clicks[v.variant]);
    return (r.units.on ?? 0) + (r.units.off ?? 0) >= 102 && complete && r;
  }, 40_000);
  assert.equal(results.units.on + results.units.off, 102);
});
