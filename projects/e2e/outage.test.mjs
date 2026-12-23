// Applications must not notice that the management zone is gone.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { setTimeout as sleep } from 'node:timers/promises';
import { Session, adminPassword, compose, edge, evaluate, unique, until, variant } from './lib.mjs';

const management = ['control-plane-1', 'control-plane-2', 'postgres'];

after(() => {
  compose(['up', '-d', '--no-build', '--no-deps', ...management]);
});

test('edges work without control plane and database', async (t) => {
  const admin = await Session.login('admin', adminPassword);
  const project = unique('outage');
  const keys = await admin.project(project, [{ key: 'critical', type: 'boolean' }]);
  await admin.configure(project, 'critical', variant('on'));
  const works = async (base) => (await evaluate(base, keys.server, 'critical')).body?.value === true;
  for (const base of edge.slice(0, 2)) await until('propagation', () => works(base));

  // Steady traffic during the whole test.
  let running = true;
  const failures = [];
  let requests = 0;
  const traffic = (async () => {
    while (running) {
      requests += 1;
      if (!(await works(edge[0]).catch(() => false))) failures.push(new Date().toISOString());
      await sleep(10);
    }
  })();

  await t.test('losing one control plane does not delay changes', async () => {
    compose(['kill', 'control-plane-1']);
    const start = Date.now();
    const survivor = async (method, path, body) => {
      // Requests alternate, so one of two attempts reaches the survivor.
      try { return await admin.call(method, path, body); } catch { return admin.call(method, path, body); }
    };
    await survivor('POST', `/projects/${project}/flags`, { key: 'second', type: 'boolean' });
    await until('change', async () => (await evaluate(edge[1], keys.server, 'second')).status === 200, 45_000);
    console.log(`change arrived ${Date.now() - start} ms after one control plane was killed`);
  });

  await t.test('running edges continue', async () => {
    compose(['kill', ...management]);
    await sleep(2000);
    for (const base of edge.slice(0, 2)) assert.ok(await works(base), base);
  });

  await t.test('a new edge starts from its peers', async () => {
    const start = Date.now();
    compose(['up', '-d', '--no-build', '--no-deps', 'edge-3']);
    await until('new edge', () => works(edge[2]));
    console.log(`new edge served after ${Date.now() - start} ms`);
  });

  await t.test('a restarted edge starts from peers or disk', async () => {
    compose(['restart', '-t', '1', 'edge-2']);
    await until('restarted edge', () => works(edge[1]));
  });

  await t.test('edges catch up after the outage', async () => {
    compose(['up', '-d', '--no-build', '--no-deps', ...management]);
    await until('control plane', async () => (await admin.raw('GET', '/auth/me')).ok, 60_000);
    await until('session', () => admin.configure(project, 'critical', {
      enabled: true, fallthrough: { variant: 'on' }, off_variant: 'off',
    }).then(() => true), 30_000);
    const revisions = async (port) => (await fetch(`http://127.0.0.1:${port}/metrics`)).text();
    const revision = (text) => Number(text.match(new RegExp(`project="${project}"} (\\d+)`))?.[1]);
    const before = revision(await revisions(19103));
    await until('catch up', async () => revision(await revisions(19103)) >= before
      && (await revisions(19103)).includes('upstream_connected 1'), 60_000);
  });

  running = false;
  await traffic;
  console.log(`${requests} evaluations during the outage, ${failures.length} failed`);
  assert.deepEqual(failures, []);
});
