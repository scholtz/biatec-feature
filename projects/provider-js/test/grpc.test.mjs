import assert from 'node:assert/strict';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import * as grpc from '@grpc/grpc-js';
import * as loader from '@grpc/proto-loader';
import { GrpcSource } from '../dist/index.js';
import { until } from './helpers.mjs';

const proto = loader.loadSync(join(dirname(fileURLToPath(import.meta.url)), '..', 'proto', 'sync.proto'), { defaults: true, oneofs: true });
const { FlagSyncService } = grpc.loadPackageDefinition(proto).flagd.sync.v1;

/** The sync service of the edge, as far as it matters here. */
async function serve(handler) {
  const server = new grpc.Server();
  server.addService(FlagSyncService.service, { syncFlags: handler });
  const port = await new Promise((resolve, reject) => server.bindAsync('127.0.0.1:0', grpc.ServerCredentials.createInsecure(), (e, p) => (e ? reject(e) : resolve(p))));
  return { address: `127.0.0.1:${port}`, stop: () => server.forceShutdown() };
}

function watch(source) {
  const seen = { snapshots: [], failures: [] };
  const abort = new AbortController();
  source.watch({ snapshot: (s) => seen.snapshots.push(s), failure: (f) => seen.failures.push(f) }, abort.signal);
  return { seen, stop: () => abort.abort() };
}

const struct = { fields: { region: { stringValue: 'eu' }, n: { numberValue: 2 }, ok: { boolValue: true }, none: { nullValue: 0 }, list: { listValue: { values: [{ stringValue: 'x' }] } }, nested: { structValue: { fields: { a: { numberValue: 1 } } } } } };

test('sends the key and the project, and receives flags and the context of the edge', async () => {
  const requests = [];
  const server = await serve((call) => {
    requests.push(call.metadata.getMap());
    call.write({ flagConfiguration: '{"flags":{}}', syncContext: struct });
    call.write({ flagConfiguration: '{"flags":{"a":1}}' });
  });
  const { seen, stop } = watch(new GrpcSource({ address: server.address, key: 'k', project: 'shop' }));
  await until(() => seen.snapshots.length === 2);
  stop();
  server.stop();
  assert.equal(requests[0].authorization, 'Bearer k');
  assert.equal(requests[0]['flagd-selector'], 'flagSetId=shop');
  assert.deepEqual(seen.snapshots[0], { flags: '{"flags":{}}', context: { region: 'eu', n: 2, ok: true, none: null, list: ['x'], nested: { a: 1 } } });
  assert.equal(seen.snapshots[1].context, undefined);
});

test('no selector without a project', async () => {
  const requests = [];
  const server = await serve((call) => { requests.push(call.metadata.getMap()); call.write({ flagConfiguration: '{}' }); });
  const { seen, stop } = watch(new GrpcSource({ address: server.address, key: 'k' }));
  await until(() => seen.snapshots.length === 1);
  stop();
  server.stop();
  assert.equal(requests[0]['flagd-selector'], undefined);
});

test('a refusal is told apart from a connection that fails, and both are tried again', async () => {
  let calls = 0;
  const server = await serve((call) => {
    calls++;
    if (calls === 1) return call.emit('error', { code: grpc.status.UNAUTHENTICATED, details: 'revoked' });
    if (calls === 2) return call.emit('error', { code: grpc.status.UNAVAILABLE, details: 'busy' });
    if (calls === 3) return call.end();
    call.write({ flagConfiguration: '{"flags":{}}' });
  });
  const { seen, stop } = watch(new GrpcSource({ address: server.address, key: 'k', backoff: 5, maxBackoff: 10 }));
  await until(() => seen.snapshots.length === 1).catch((e) => { console.log(calls, JSON.stringify(seen)); throw e; });
  stop();
  server.stop();
  assert.deepEqual(seen.failures, [
    { refused: true, message: 'revoked' },
    { refused: false, message: 'busy' },
    { refused: false, message: 'the edge closed the stream' },
  ]);
});

test('an address where nobody listens is a failure that is not a refusal', async () => {
  const server = await serve(() => {});
  const address = server.address;
  server.stop();
  const { seen, stop } = watch(new GrpcSource({ address, key: 'k', backoff: 5, maxBackoff: 10 }));
  await until(() => seen.failures.length >= 2);
  stop();
  assert.ok(seen.failures.every((f) => !f.refused));
});

test('stopping ends the connection and nothing is reported after it', async () => {
  let open = 0;
  const server = await serve((call) => { open++; call.on('cancelled', () => { open--; }); call.write({ flagConfiguration: '{}' }); });
  const { seen, stop } = watch(new GrpcSource({ address: server.address, key: 'k' }));
  await until(() => seen.snapshots.length === 1);
  stop();
  await until(() => open === 0);
  server.stop();
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.deepEqual(seen.failures, []);
});

test('a line break after the key is left out, and settings that cannot be used are a refusal', async () => {
  const requests = [];
  const server = await serve((call) => { requests.push(call.metadata.getMap()); call.write({ flagConfiguration: '{}' }); });
  const { seen, stop } = watch(new GrpcSource({ address: server.address, key: 'k\n' }));
  await until(() => seen.snapshots.length === 1);
  stop();
  assert.equal(requests[0].authorization, 'Bearer k');
  const broken = watch(new GrpcSource({ address: server.address, key: 'k', project: 'a\nb' }));
  server.stop();
  assert.equal(broken.seen.failures.length, 1);
  assert.equal(broken.seen.failures[0].refused, true);
  assert.match(broken.seen.failures[0].message, /settings cannot be used/);
});
