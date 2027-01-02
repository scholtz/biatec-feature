// Edges that keep their flags in Redis start with them when nobody else has any, and do not
// need Redis for anything else.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { Session, adminPassword, compose, edge, evaluate, unique, until, variant } from './lib.mjs';

const management = ['control-plane-1', 'control-plane-2', 'database'];
const edges = ['edge-1', 'edge-2'];
// The outage test leaves a third one, which would be a peer with the flags.
const every = [...edges, 'edge-3'];
const withRedis = (args) =>
  compose(['--profile', 'redis', ...args], { EDGE_REDIS_URL: 'redis://:local-only@redis:6379' });
const start = (services) => withRedis(['up', '-d', '--no-build', '--no-deps', ...services]);

after(() => {
  try {
    withRedis(['unpause', 'redis']);
  } catch {
    // It was not paused.
  }
  compose(['up', '-d', '--no-build', '--no-deps', ...management, ...edges]);
  withRedis(['rm', '-sf', 'redis']);
});

test('edges with a Redis', async (t) => {
  withRedis(['up', '-d', '--no-build', '--wait', 'redis']);
  start(edges);
  const admin = await Session.login('admin', adminPassword);
  const project = unique('redis');
  const keys = await admin.project(project, [{ key: 'critical', type: 'boolean' }]);
  await admin.configure(project, 'critical', variant('on'));
  const value = async (base) => (await evaluate(base, keys.server, 'critical')).body?.value;
  const both = (what, expected) => Promise.all(edge.slice(0, 2).map((base) =>
    until(`${what} at ${base}`, async () => (await value(base)) === expected, 60_000)));
  await both('propagation', true);

  await t.test('all edges restart without control plane, with the flags from Redis', async () => {
    // Killed together, so that no replica can copy from another one.
    compose(['kill', ...management, ...every]);
    start(edges);
    await both('from Redis', true);
    assert.match(compose(['logs', 'edge-1']), /loaded stored snapshots/);
  });

  await t.test('edges without any flags get them when Redis is back', async () => {
    compose(['kill', ...management, ...every]);
    withRedis(['pause', 'redis']);
    start(edges);
    const ready = async () => (await fetch('http://127.0.0.1:19101/readyz')).status;
    await until('edge without flags', async () => (await ready()) === 503);
    withRedis(['unpause', 'redis']);
    await both('from Redis, later', true);
  });

  await t.test('an edge starts from its peer while Redis does not answer', async () => {
    withRedis(['pause', 'redis']);
    compose(['restart', '-t', '1', 'edge-2']);
    await both('from a peer', true);
  });

  await t.test('edges go on without Redis and write to it when it is back', async () => {
    start(management);
    await until('control plane', async () => (await admin.raw('GET', '/auth/me')).ok, 60_000);
    await until('change', () => admin.configure(project, 'critical', {
      enabled: true, fallthrough: { variant: 'off' }, off_variant: 'off',
    }).then(() => true), 30_000);
    await both('change without Redis', false);
    const logged = (message) => () => withRedis(['logs', 'edge-1']).includes(message);
    await until('the failed write', logged('the cache cannot be written'));
    withRedis(['unpause', 'redis']);
    await until('writes to Redis', logged('the cache can be written again'), 60_000);
    compose(['kill', ...management, ...every]);
    start(edges);
    await both('the change from Redis', false);
  });
});
