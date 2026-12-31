// Version 1 of the flagd evaluation protocol against the edge. It is deprecated, and the
// current flagd provider speaks version 2, but older providers still use it. So the test
// calls it as they do, with the published schema and gRPC.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';
import { Metadata, credentials, loadPackageDefinition, status } from '@grpc/grpc-js';
import { loadSync } from '@grpc/proto-loader';
import { Session, adminPassword, edge, evaluate, unique, until, variant } from '../lib.mjs';

const schemas = fileURLToPath(new URL('../../proto/third_party/flagd-schemas/', import.meta.url));
const definition = loadSync('flagd/evaluation/v1/evaluation.proto', {
  includeDirs: [schemas], keepCase: false, longs: Number, defaults: true, oneofs: true,
});
const { Service } = loadPackageDefinition(definition).flagd.evaluation.v1;

const project = unique('flagd-v1');
let admin, keys, client;

/** A google.protobuf.Struct as the loader writes it, and back. */
const toValue = (value) => {
  if (value === null) return { nullValue: 0 };
  if (Array.isArray(value)) return { listValue: { values: value.map(toValue) } };
  if (typeof value === 'object') return { structValue: toStruct(value) };
  return { [`${typeof value}Value`.replace('boolean', 'bool')]: value };
};
const toStruct = (object) => ({ fields: Object.fromEntries(Object.entries(object).map(([k, v]) => [k, toValue(v)])) });
const fromValue = (value) => {
  if (value.kind === 'nullValue') return null;
  if (value.kind === 'listValue') return value.listValue.values.map(fromValue);
  if (value.kind === 'structValue') return fromStruct(value.structValue);
  return value[value.kind];
};
const fromStruct = (struct) => Object.fromEntries(Object.entries(struct?.fields ?? {}).map(([k, v]) => [k, fromValue(v)]));

const metadata = (entries) => {
  const out = new Metadata();
  for (const [name, value] of Object.entries(entries)) out.set(name, value);
  return out;
};
const bySelector = () => metadata({ 'flagd-selector': `flagSetId=${project}` });
const byKey = () => metadata({ authorization: `Bearer ${keys.server}` });

const call = (method, request, headers = bySelector()) => new Promise((resolve, reject) => {
  client[method](request, headers, { deadline: Date.now() + 10_000 }, (error, response) => (error ? reject(error) : resolve(response)));
});
const resolve = (kind, flagKey, context = {}, headers) => call(`resolve${kind}`, { flagKey, context: toStruct(context) }, headers);

before(async () => {
  admin = await Session.login('admin', adminPassword);
  keys = await admin.project(project, [
    { key: 'bool', type: 'boolean' },
    { key: 'text', type: 'string', variants: { hi: 'hello', empty: '' }, metadata: { team: 'pay' } },
    { key: 'num', type: 'number', variants: { int: 42, float: 0.5 } },
    { key: 'obj', type: 'object', variants: { a: { deep: { list: [1, 'x', null] } } } },
    { key: 'off', type: 'boolean' },
  ]);
  await admin.configure(project, 'bool', {
    enabled: true, fallthrough: { variant: 'off' },
    rules: [{ conditions: [{ attribute: 'plan', operator: 'one_of', values: ['beta'] }], serve: { variant: 'on' } }],
  });
  await admin.configure(project, 'text', variant('hi'));
  await admin.configure(project, 'num', {
    enabled: true, fallthrough: { variant: 'int' },
    rules: [{ conditions: [{ attribute: 'unit', operator: 'one_of', values: ['ratio'] }], serve: { variant: 'float' } }],
  });
  await admin.configure(project, 'obj', variant('a'));
  await until('propagation', async () => (await evaluate(edge[0], keys.server, 'obj')).body?.variant === 'a');
  client = new Service('127.0.0.1:18013', credentials.createInsecure());
});

after(() => client?.close());

test('each type is answered, with the reason, the variant and the metadata', async () => {
  const beta = await resolve('Boolean', 'bool', { plan: 'beta' });
  assert.deepEqual([beta.value, beta.variant, beta.reason], [true, 'on', 'TARGETING_MATCH']);
  const other = await resolve('Boolean', 'bool', { plan: 'free' });
  assert.deepEqual([other.value, other.variant, other.reason], [false, 'off', 'DEFAULT']);
  const text = await resolve('String', 'text');
  assert.deepEqual([text.value, text.variant, fromStruct(text.metadata).team], ['hello', 'hi', 'pay']);
  assert.equal((await resolve('Int', 'num')).value, 42);
  assert.equal((await resolve('Float', 'num', { unit: 'ratio' })).value, 0.5);
  assert.equal((await resolve('Float', 'num')).value, 42, 'a whole number is also a float');
  assert.deepEqual(fromStruct((await resolve('Object', 'obj')).value), { deep: { list: [1, 'x', null] } });
  assert.equal((await resolve('String', 'text', {}, byKey())).value, 'hello');
});

test('what cannot be answered is an error, as version 1 has no missing value', async () => {
  const refused = (kind, flag, code, details, context) => assert.rejects(
    resolve(kind, flag, context),
    (error) => {
      assert.deepEqual([error.code, error.details], [code, details], `${kind} ${flag}`);
      return true;
    },
  );
  await refused('Boolean', 'missing', status.NOT_FOUND, 'FLAG_NOT_FOUND');
  await refused('Boolean', 'off', status.NOT_FOUND, 'FLAG_DISABLED');
  await refused('Boolean', 'text', status.INVALID_ARGUMENT, 'TYPE_MISMATCH');
  await refused('Int', 'num', status.INVALID_ARGUMENT, 'TYPE_MISMATCH', { unit: 'ratio' });
  await assert.rejects(resolve('String', 'text', {}, metadata({ authorization: 'Bearer bfs_wrong' })), { code: status.UNAUTHENTICATED });
});

test('all flags at once, without those that are off', async () => {
  const { flags } = await call('resolveAll', { context: toStruct({ plan: 'beta' }) });
  assert.deepEqual(Object.keys(flags).sort(), ['bool', 'num', 'obj', 'text']);
  assert.deepEqual([flags.bool.value, flags.bool.boolValue, flags.bool.reason], ['boolValue', true, 'TARGETING_MATCH']);
  assert.deepEqual([flags.num.value, flags.num.doubleValue], ['doubleValue', 42]);
  assert.equal(flags.text.stringValue, 'hello');
  assert.deepEqual(fromStruct(flags.obj.objectValue), { deep: { list: [1, 'x', null] } });
});

test('the event stream names the flags after a change', async () => {
  const stream = client.eventStream({}, bySelector());
  try {
    const events = [];
    let failure;
    stream.on('data', (event) => events.push(event));
    stream.on('error', (error) => { failure = error; });
    const next = (type) => until(`event ${type}`, async () => {
      if (failure) throw failure;
      return events.find((event) => event.type === type);
    });
    await next('provider_ready');
    await admin.configure(project, 'text', variant('empty'));
    const changed = await next('configuration_change');
    assert.ok('text' in fromStruct(changed.data).flags, JSON.stringify(fromStruct(changed.data)));
    assert.equal((await resolve('String', 'text')).value, '');
  } finally {
    stream.cancel();
  }
});
