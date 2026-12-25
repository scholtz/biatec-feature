// The unmodified OpenFeature providers against the edge.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { FlagdProvider } from '@openfeature/flagd-provider';
import { OFREPProvider } from '@openfeature/ofrep-provider';
import { OFREPWebProvider } from '@openfeature/ofrep-web-provider';
import { AsyncLocalStorageTransactionContextPropagator, OpenFeature } from '@openfeature/server-sdk';
import { OpenFeature as WebOpenFeature, ProviderEvents } from '@openfeature/web-sdk';
import { EventSource } from 'eventsource';
import { Session, adminPassword, edge, evaluate, unique, until, variant } from '../lib.mjs';

globalThis.EventSource ??= EventSource;

const project = unique('providers');
let admin, keys;
const servers = {};

before(async () => {
  admin = await Session.login('admin', adminPassword);
  keys = await admin.project(project, [
    { key: 'bool', type: 'boolean', client_visible: true },
    { key: 'text', type: 'string', variants: { hi: 'hello', empty: '' }, client_visible: true },
    { key: 'num', type: 'number', variants: { int: 42, float: 0.5 } },
    { key: 'obj', type: 'object', variants: { a: { deep: { list: [1, 'x'] } } } },
    { key: 'off', type: 'boolean' },
    { key: 'ab', type: 'string', variants: { a: 'A', b: 'B', c: 'C' } },
    { key: 'company', type: 'string', variants: { a: 'A', b: 'B' } },
    { key: 'context', type: 'string', variants: { yes: 'yes', no: 'no' }, metadata: { team: 'pay', tier: 2, critical: true } },
    { key: 'live.update', type: 'string', variants: { one: '1', two: '2' }, client_visible: true },
  ]);
  const split = (weights) => Object.entries(weights).map(([v, weight]) => ({ variant: v, weight }));
  await admin.call('PUT', `/projects/${project}/segments/staff?version=0`, {
    key: 'staff', name: 'Staff',
    rule: { conditions: [{ attribute: 'user.email', operator: 'ends_with', values: ['@corp.io'] }] },
  });
  await admin.configure(project, 'bool', {
    enabled: true, fallthrough: { variant: 'off' },
    rules: [
      { conditions: [{ operator: 'in_segment', values: ['staff'] }], serve: { variant: 'on' } },
      { match: 'all', serve: { variant: 'on' }, conditions: [
        { attribute: 'version', operator: 'semver_greater_or_equal', values: ['2.1.0'] },
        { attribute: 'age', operator: 'greater_than', values: [17] }] },
    ],
  });
  await admin.configure(project, 'text', variant('empty'));
  await admin.configure(project, 'num', {
    enabled: true, fallthrough: { variant: 'int' },
    rules: [{ conditions: [{ attribute: 'unit', operator: 'one_of', values: ['ratio'] }], serve: { variant: 'float' } }],
  });
  await admin.configure(project, 'obj', variant('a'));
  await admin.configure(project, 'ab', { enabled: true, fallthrough: { split: split({ a: 12_345, b: 37_655, c: 50_000 }) } });
  await admin.configure(project, 'company', {
    enabled: true, fallthrough: { split: split({ a: 50_000, b: 50_000 }), bucket_by: 'company' },
  });
  await admin.configure(project, 'context', {
    enabled: true, fallthrough: { variant: 'no' },
    rules: [{ match: 'all', serve: { variant: 'yes' }, conditions: [
      { attribute: 'edgeRegion', operator: 'one_of', values: ['local'] },
      { attribute: 'joined', operator: 'before', values: ['2027-01-01'] },
      ...['global', 'transaction', 'client', 'hook', 'call'].map((level) => ({ attribute: level, operator: 'one_of', values: [level] })),
    ] }],
  });
  await admin.configure(project, 'live.update', variant('one'));
  for (const base of edge.slice(0, 2)) {
    await until('propagation', async () => (await evaluate(base, keys.server, 'live.update')).body?.value === '1');
  }

  const selector = `flagSetId=${project}`;
  const providers = {
    ofrep: new OFREPProvider({ baseUrl: edge[0], headers: [['Authorization', `Bearer ${keys.server}`]] }),
    'flagd-rpc': new FlagdProvider({ host: '127.0.0.1', port: 18013, resolverType: 'rpc', selector, cache: 'disabled' }),
    'flagd-in-process': new FlagdProvider({ host: '127.0.0.1', port: 18013, syncPort: 18013, resolverType: 'in-process', selector }),
  };
  for (const [name, provider] of Object.entries(providers)) {
    await OpenFeature.setProviderAndWait(name, provider);
    servers[name] = OpenFeature.getClient(name);
  }
});

after(async () => {
  await OpenFeature.close();
  await WebOpenFeature.close();
});

for (const name of ['ofrep', 'flagd-rpc', 'flagd-in-process']) {
  test(`${name}: types, rules and defaults`, async () => {
    const client = servers[name];
    const staff = { targetingKey: 'u', user: { email: 'eva@corp.io' } };
    assert.equal(await client.getBooleanValue('bool', false, staff), true);
    assert.equal(await client.getBooleanValue('bool', true, { targetingKey: 'u' }), false);
    assert.equal(await client.getBooleanValue('bool', false, { version: 'v2.1.0', age: 18 }), true);
    assert.equal(await client.getBooleanValue('bool', false, { version: '2.0.9', age: 18 }), false);
    assert.equal(await client.getStringValue('text', 'default'), '');
    assert.equal(await client.getNumberValue('num', 1), 42);
    assert.equal(await client.getNumberValue('num', 1, { unit: 'ratio' }), 0.5);
    assert.deepEqual(await client.getObjectValue('obj', {}), { deep: { list: [1, 'x'] } });

    const details = await client.getBooleanDetails('bool', false, staff);
    assert.deepEqual([details.variant, details.reason], ['on', 'TARGETING_MATCH']);
    // A flag that is off leaves the decision to the application.
    assert.equal(await client.getBooleanValue('off', true), true);
    assert.equal(await client.getBooleanValue('off', false), false);
    const missing = await client.getBooleanDetails('missing', true);
    assert.deepEqual([missing.value, missing.errorCode], [true, 'FLAG_NOT_FOUND']);
    const mismatch = await client.getBooleanDetails('text', true);
    assert.deepEqual([mismatch.value, mismatch.errorCode], [true, 'TYPE_MISMATCH']);
  });
}

// What the SDK does and what the provider gets from us, together.
for (const name of ['ofrep', 'flagd-rpc', 'flagd-in-process']) {
  test(`${name}: merged context, hooks, dates and metadata`, async () => {
    const calls = [];
    const hook = {
      before: () => { calls.push('before'); return { hook: 'hook' }; },
      after: (_, details) => calls.push(`after ${details.value}`),
      error: (_, error) => calls.push(`error ${error.code}`),
      finally: () => calls.push('finally'),
    };
    const client = OpenFeature.getClient(name, undefined, { client: 'client', call: 'overwritten' }).addHooks(hook);
    OpenFeature.setContext({ global: 'global', client: 'overwritten' });
    OpenFeature.setTransactionContextPropagator(new AsyncLocalStorageTransactionContextPropagator());
    const joined = '2026-12-24T10:00:00.000Z';
    const details = await new Promise((resolve, reject) => {
      OpenFeature.setTransactionContext({ transaction: 'transaction', joined }, () => {
        client.getStringDetails('context', '-', { call: 'call' }).then(resolve, reject);
      });
    });
    assert.equal(details.value, 'yes', 'every level of the context and the values of the edge arrive');
    const { team, tier, critical, flagSetId } = details.flagMetadata;
    assert.deepEqual({ team, tier, critical, flagSetId }, { team: 'pay', tier: 2, critical: true, flagSetId: project });
    assert.deepEqual(calls, ['before', 'after yes', 'finally']);
    assert.equal(await client.getStringValue('missing', '-', {}), '-');
    assert.deepEqual(calls.slice(3), ['before', 'error FLAG_NOT_FOUND', 'finally']);
    OpenFeature.setContext({});
  });
}

test('an attribute of another type does not break a date rule', async () => {
  for (const [name, client] of Object.entries(servers)) {
    for (const joined of [1766570400, true, 'soon', 'YYYY-MM-DD', '2026-1a-01', '0000-00-00', { a: 1 }]) {
      const { value, errorCode } = await client.getStringDetails('context', '-', { joined, edgeRegion: 'local' });
      assert.deepEqual([value, errorCode], ['no', undefined], `${name} ${JSON.stringify(joined)}`);
    }
  }
});

test('dates are sent as text', async () => {
  const levels = Object.fromEntries(['global', 'transaction', 'client', 'hook', 'call'].map((l) => [l, l]));
  const date = new Date('2026-12-24T10:00:00Z');
  for (const [name, client] of Object.entries(servers)) {
    const ask = async (joined) => {
      const { value, errorCode } = await client.getStringDetails('context', '-', { ...levels, joined });
      return [value, errorCode];
    };
    assert.deepEqual(await ask(date.toISOString()), ['yes', undefined], name);
    // Only the OFREP provider converts a Date. The others must at least not fail.
    assert.deepEqual(await ask(date), [name === 'ofrep' ? 'yes' : 'no', undefined], name);
  }
});

test('reasons', async () => {
  const reason = async (name, flag, context) => (await servers[name].getStringDetails(flag, '-', context)).reason;
  for (const name of ['ofrep', 'flagd-rpc']) {
    assert.equal(await reason(name, 'ab', { targetingKey: 'u' }), 'SPLIT', name);
    assert.equal(await reason(name, 'text', {}), 'STATIC', name);
  }
  // OFREP does not have DEFAULT in its list.
  assert.equal(await reason('ofrep', 'context', {}), 'UNKNOWN');
  assert.equal(await reason('flagd-rpc', 'context', {}), 'DEFAULT');
});

test('all providers put a user into the same group', async () => {
  const counts = { A: 0, B: 0, C: 0 };
  const check = async (i) => {
    const targetingKey = `user-${i}-ž`;
    const context = { targetingKey, company: `company-${i % 100}` };
    for (const flag of ['ab', 'company']) {
      const details = await Promise.all(Object.values(servers).map((c) => c.getStringDetails(flag, '-', context)));
      const values = details.map((d) => d.value);
      assert.equal(new Set(values).size, 1, `${flag} ${targetingKey}: ${JSON.stringify(details)}`);
      if (flag === 'ab') counts[values[0]] += 1;
    }
  };
  // In groups: Docker Desktop refuses connections when 1000 are opened at once.
  for (let first = 0; first < 1000; first += 50) {
    await Promise.all(Array.from({ length: 50 }, (_, i) => check(first + i)));
  }
  assert.ok(Math.abs(counts.A - 123) < 40 && Math.abs(counts.B - 377) < 60, JSON.stringify(counts));
});

test('flagd providers report changes', async () => {
  const waiting = ['flagd-rpc', 'flagd-in-process'].map((name) => new Promise((resolve, reject) => {
    servers[name].addHandler('PROVIDER_CONFIGURATION_CHANGED', (event) => {
      if (event.flagsChanged?.includes('late')) resolve();
    });
    setTimeout(() => reject(new Error(`${name}: no event`)), 10_000).unref();
  }));
  await admin.call('POST', `/projects/${project}/flags`, { key: 'late', type: 'boolean' });
  await Promise.all(waiting);
});

test('web provider: visibility, caching and live updates', async () => {
  const requests = [];
  const fetchImplementation = async (input, init) => {
    const response = await fetch(input, init);
    requests.push(response.status);
    return response;
  };
  const provider = new OFREPWebProvider({
    baseUrl: edge[1], fetchImplementation, pollInterval: 1000, cacheMode: 'disabled',
    headers: [['Authorization', `Bearer ${keys.client}`]],
  });
  await WebOpenFeature.setContext({ targetingKey: 'u', user: { email: 'x@corp.io' } });
  await WebOpenFeature.setProviderAndWait(provider);
  const client = WebOpenFeature.getClient();
  assert.equal(client.getBooleanValue('bool', false), true);
  assert.equal(client.getStringValue('live.update', ''), '1');
  assert.equal(client.getNumberDetails('num', 7).errorCode, 'FLAG_NOT_FOUND', 'not client visible');
  await WebOpenFeature.setContext({ targetingKey: 'u' });
  assert.equal(client.getBooleanValue('bool', true), false);

  const changed = new Promise((resolve) => {
    client.addHandler(ProviderEvents.ConfigurationChanged, () => {
      if (client.getStringValue('live.update', '') === '2') resolve();
    });
  });
  const start = Date.now();
  await admin.configure(project, 'live.update', variant('two'));
  await Promise.race([changed, new Promise((_, no) => setTimeout(() => no(new Error('no update')), 10_000))]);
  console.log(`web client updated after ${Date.now() - start} ms, responses: ${requests.join(' ')}`);
});

test('bulk evaluation supports ETag', async () => {
  const bulk = (context, tag) => fetch(`${edge[0]}/ofrep/v1/evaluate/flags`, {
    method: 'POST',
    headers: { 'X-API-Key': keys.client, 'Content-Type': 'application/json', ...(tag && { 'If-None-Match': tag }) },
    body: JSON.stringify({ context }),
  });
  const first = await bulk({ targetingKey: 'u' });
  const tag = first.headers.get('etag');
  const { flags, eventStreams } = await first.json();
  assert.deepEqual(flags.map((f) => f.key).sort(), ['bool', 'live.update', 'text']);
  assert.equal(eventStreams[0].type, 'sse');
  assert.equal((await bulk({ targetingKey: 'u' }, tag)).status, 304);
  assert.equal((await bulk({ user: { email: 'x@corp.io' } }, tag)).status, 200, 'the context changes the result');
});

test('keys and invalid requests', async () => {
  assert.equal((await evaluate(edge[0], 'bfs_wrong', 'bool')).status, 401);
  assert.equal((await evaluate(edge[0], keys.client, 'num')).status, 404, 'not client visible');
  assert.equal((await evaluate(edge[0], keys.server, 'missing')).body.errorCode, 'FLAG_NOT_FOUND');
  const invalid = await evaluate(edge[0], keys.server, 'bool', { targetingKey: 5 });
  assert.deepEqual([invalid.status, invalid.body.errorCode], [400, 'INVALID_CONTEXT']);

  const empty = await fetch(`${edge[0]}/ofrep/v1/evaluate/flags/bool`, {
    method: 'POST', headers: { Authorization: `Bearer ${keys.server}`, 'Content-Type': 'application/json' }, body: '{}',
  });
  assert.equal(empty.status, 200, 'the context is optional');

  const key = await admin.call('POST', `/projects/${project}/sdk-keys`, { environment: 'development', kind: 'server', name: 'temporary' });
  await until('new key', async () => (await evaluate(edge[0], key.key, 'num')).status === 200);
  await admin.call('DELETE', `/projects/${project}/sdk-keys/${key.id}`);
  await until('revoked key', async () => (await evaluate(edge[0], key.key, 'num')).status === 401);
});
