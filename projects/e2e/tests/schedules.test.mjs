// A change and a rollout apply themselves, whichever replica does it.
import assert from 'node:assert/strict';
import { before, test } from 'node:test';
import { FeatureEvents } from '@biatec/feature-events';
import { OFREPProvider } from '@openfeature/ofrep-provider';
import { OpenFeature } from '@openfeature/server-sdk';
import { Session, adminPassword, edge, evaluate, inGroups, unique, until } from '../lib.mjs';

const project = unique('timed');
let admin;
const soon = (seconds) => new Date(Date.now() + seconds * 1000).toISOString();
const configuration = async (flag) => (await admin.call('GET', `/projects/${project}/flags/${flag}`)).environments.development;
const finished = (id) => async () => {
  const list = await admin.call('GET', `/projects/${project}/schedules`);
  const found = list.find((schedule) => schedule.id === id);
  return found.status !== 'waiting' && found;
};

before(async () => {
  admin = await Session.login('admin', adminPassword);
  await admin.call('POST', '/projects', { key: project, name: 'Timed' });
  for (const key of ['launch', 'checkout']) await admin.call('POST', `/projects/${project}/flags`, { key, type: 'boolean' });
});

test('a change is applied at its time, and a version that was passed is refused at once', async () => {
  const change = { kind: 'flag_config', flag: 'launch', environment: 'development', version: 0, config: { enabled: true, fallthrough: { variant: 'on' } } };
  const { id } = await admin.call('POST', `/projects/${project}/schedules`, { title: 'Launch', at: soon(2), changes: [change] });
  assert.equal((await configuration('launch')).version, 0);
  const done = await until('the change', finished(id), 25_000);
  assert.equal(done.status, 'applied');
  assert.equal((await configuration('launch')).config.enabled, true);
  await assert.rejects(admin.call('POST', `/projects/${project}/schedules`, { title: 'Again', at: soon(60), changes: [change] }), /version/);
});

test('a rollout raises the share in steps', async () => {
  await admin.call('PUT', `/projects/${project}/flags/checkout/environments/development?version=0`, { enabled: true, fallthrough: { variant: 'off' } });
  const steps = [{ at: soon(2), percent: 25 }, { at: soon(4), percent: 100 }];
  const made = await admin.call('POST', `/projects/${project}/rollouts`, { title: 'Checkout', flag: 'checkout', environment: 'development', to: 'on', steps });
  assert.equal(made.mode, 'scheduled');
  await until('the last step', async () => {
    const list = (await admin.call('GET', `/projects/${project}/schedules`)).filter((schedule) => schedule.title.startsWith('Checkout'));
    return list.length === 2 && list.every((schedule) => schedule.status === 'applied');
  }, 25_000);
  assert.deepEqual((await configuration('checkout')).config.fallthrough, { variant: 'on' });
});

// Two rollouts of the same kind, from the SDK to the decision: one makes errors, one does not.
test('a rollout that watches metrics turns back on harm, and goes on without it', { timeout: 240_000 }, async () => {
  const guarded = unique('guarded');
  const keys = await admin.project(guarded, ['broken', 'healthy'].map((key) => ({ key, type: 'boolean' })));
  const path = `/projects/${guarded}`;
  const served = async (flag) => (await admin.call('GET', `${path}/flags/${flag}`)).environments.development.config.fallthrough;
  for (const flag of ['broken', 'healthy']) {
    await admin.call('PUT', `${path}/flags/${flag}/environments/development?version=0`, { enabled: true, fallthrough: { variant: 'off' } });
    const steps = [{ at: soon(2), percent: 50 }, { at: soon(45), percent: 100 }];
    const metric = { event: `${flag}-error`, kind: 'conversion', lower_is_better: true };
    await admin.call('POST', `${path}/rollouts`, {
      title: flag, flag, environment: 'development', to: 'on', steps,
      guard: { metrics: [metric], action: 'rollback', min_units: 30 },
    });
  }
  // The edges learn what to record a moment after the first step.
  for (const flag of ['broken', 'healthy']) {
    for (const url of [edge[0], edge[1]]) {
      await until('the measurement on the edge', async () =>
        (await evaluate(url, keys.server, flag, { targetingKey: 'probe' })).body?.metadata?.experiment?.startsWith('rollout-'), 40_000);
    }
  }
  const events = new FeatureEvents({ baseUrl: edge[1], key: keys.client, flushInterval: 200 });
  await OpenFeature.setProviderAndWait('guarded', events.withTracking(new OFREPProvider({
    baseUrl: edge[0], headers: [['Authorization', `Bearer ${keys.server}`]],
  })));
  const client = OpenFeature.getClient('guarded');
  client.addHooks(events.hook);
  await inGroups(200, async (i) => {
    const targetingKey = `person-${i}@example.com`;
    for (const flag of ['broken', 'healthy']) {
      const on = await client.getBooleanValue(flag, false, { targetingKey });
      // The new variant of one of them fails four times out of five, everything else once in ten.
      const failed = flag === 'broken' && on ? i % 5 > 0 : i % 10 === 0;
      if (failed) client.track(`${flag}-error`, { targetingKey });
    }
  });
  await events.close();

  await until('the broken one to be turned back', async () => (await served('broken')).variant === 'off', 150_000);
  await until('the healthy one to be complete', async () => (await served('healthy')).variant === 'on', 150_000);
  const list = await admin.call('GET', `${path}/schedules`);
  assert.match(list.find((s) => s.title === 'broken (2/2)').outcome, /significantly worse: broken-error/);
  assert.equal(list.find((s) => s.title === 'healthy (2/2)').status, 'applied');
});
