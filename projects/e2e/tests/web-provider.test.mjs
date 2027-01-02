// The web provider of projects/provider-web, built, against the edge. Build it first:
// npm ci in projects/events-js and in projects/provider-web.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { OpenFeature, ProviderEvents, ProviderStatus } from '../../provider-web/node_modules/@openfeature/web-sdk/dist/esm/index.js';
import { BiatecFeatureWebProvider } from '../../provider-web/dist/index.js';
import { Session, adminPassword, edge, evaluate, unique, until, variant } from '../lib.mjs';

const project = unique('web');
let admin, keys;
const items = new Map();
const cache = { getItem: (key) => items.get(key) ?? null, setItem: (key, value) => void items.set(key, value), removeItem: (key) => void items.delete(key) };
const requests = [];
let lost = false;

const provider = () => new BiatecFeatureWebProvider({
  baseUrl: edge[0],
  clientKey: keys.client,
  cache,
  fetch: async (url, options) => {
    if (lost) throw new TypeError('fetch failed');
    const response = await fetch(url, options);
    requests.push({ url: String(url), status: response.status });
    return response;
  },
});

before(async () => {
  admin = await Session.login('admin', adminPassword);
  keys = await admin.project(project, [
    { key: 'text', type: 'string', variants: { a: 'A', b: 'B' }, client_visible: true },
    { key: 'off', type: 'boolean', client_visible: true },
    { key: 'open', type: 'boolean', client_visible: true },
    { key: 'hidden', type: 'boolean' },
  ]);
  await admin.configure(project, 'text', {
    enabled: true, fallthrough: { variant: 'a' },
    rules: [{ conditions: [{ attribute: 'plan', operator: 'one_of', values: ['pro'] }], serve: { variant: 'b' } }],
  });
  await admin.configure(project, 'open', variant(null));
  await until('flags on the edge', async () => (await evaluate(edge[0], keys.client, 'open')).body?.metadata?.reason === 'DEFAULT');
});
after(() => OpenFeature.close());

test('the values of the edge, its reasons, a context change and a live change', async () => {
  await OpenFeature.setProviderAndWait(provider(), { targetingKey: 'u' });
  const client = OpenFeature.getClient();
  const text = client.getStringDetails('text', 'z');
  assert.deepEqual([text.value, text.variant, text.errorCode], ['A', 'a', undefined]);
  assert.equal(client.getBooleanDetails('off', true).reason, 'DISABLED');
  assert.equal(client.getBooleanDetails('off', true).value, true);
  assert.equal(client.getBooleanDetails('open', true).reason, 'DEFAULT');
  assert.equal(client.getBooleanDetails('hidden', true).errorCode, 'FLAG_NOT_FOUND');

  await OpenFeature.setContext({ targetingKey: 'u', plan: 'pro' });
  assert.deepEqual([client.getStringValue('text', 'z'), client.getStringDetails('text', 'z').reason], ['B', 'TARGETING_MATCH']);

  const changed = [];
  client.addHandler(ProviderEvents.ConfigurationChanged, ({ flagsChanged }) => changed.push(...(flagsChanged ?? [])));
  await until('the stream', () => requests.some((request) => request.url.includes('/ofrep/v1/stream') && request.status === 200));
  await admin.configure(project, 'off', variant('on'));
  await until('the change', () => changed.includes('off'));
  assert.equal(client.getBooleanValue('off', false), true);
  assert.equal(client.providerStatus, ProviderStatus.READY);
});

test('a page starts from the cache without the edge, and confirms it with the ETag', async () => {
  await OpenFeature.clearProviders();
  lost = true;
  await OpenFeature.setProviderAndWait(provider(), { targetingKey: 'u', plan: 'pro' });
  const client = OpenFeature.getClient();
  await until('stale', () => client.providerStatus === ProviderStatus.STALE);
  assert.deepEqual([client.getStringValue('text', 'z'), client.getStringDetails('text', 'z').reason], ['B', 'CACHED']);
  lost = false;
  const count = requests.length;
  await until('ready', () => client.providerStatus === ProviderStatus.READY);
  assert.equal(client.getStringDetails('text', 'z').reason, 'TARGETING_MATCH');
  assert.ok(requests.slice(count).some((request) => request.status === 304), 'nothing changed');
});
