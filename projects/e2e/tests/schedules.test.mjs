// A change and a rollout apply themselves, whichever replica does it.
import assert from 'node:assert/strict';
import { before, test } from 'node:test';
import { Session, adminPassword, unique, until } from '../lib.mjs';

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
