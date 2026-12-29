// An experiment from the SDK to the statistical result.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { FeatureEvents } from '@biatec/feature-events';
import { FlagdProvider } from '@openfeature/flagd-provider';
import { OFREPProvider } from '@openfeature/ofrep-provider';
import { OpenFeature } from '@openfeature/server-sdk';
import { Session, adminPassword, edge, evaluate, inGroups, unique, until } from '../lib.mjs';

test('exposures and metrics become a result', async () => {
  const admin = await Session.login('admin', adminPassword);
  const project = unique('experiment');
  const keys = await admin.project(project, [{ key: 'button', type: 'boolean', client_visible: true }]);
  await admin.configure(project, 'button', {
    enabled: true,
    rules: [{ conditions: [{ attribute: 'staff', operator: 'one_of', values: [true] }], serve: { variant: 'on' } }],
    fallthrough: { split: [{ variant: 'on', weight: 50_000 }, { variant: 'off', weight: 50_000 }] },
  });
  await admin.call('POST', `/projects/${project}/experiments`, {
    key: 'button', name: 'Button', environment: 'development', flag: 'button', control_variant: 'off',
    metrics: [{ event: 'click', kind: 'conversion' }],
  });
  await admin.call('POST', `/projects/${project}/experiments/button/start`);
  // Both, as one evaluates and the other one gets the clicks. It would leave them out before.
  for (const url of [edge[0], edge[1]]) {
    await until('experiment on the edge', async () =>
      (await evaluate(url, keys.server, 'button', { targetingKey: 'probe', staff: false })).body?.metadata?.experiment);
  }

  const events = new FeatureEvents({ baseUrl: edge[1], key: keys.client, flushInterval: 200 });
  await OpenFeature.setProviderAndWait('experiment', events.withTracking(new OFREPProvider({
    baseUrl: edge[0], headers: [['Authorization', `Bearer ${keys.server}`]],
  })));
  const client = OpenFeature.getClient('experiment');
  client.addHooks(events.hook);
  const clicks = { on: 0, off: 0 };
  await inGroups(400, async (i) => {
    const targetingKey = `person-${i}@example.com`;
    const answer = await client.getBooleanDetails('button', false, { targetingKey, staff: i >= 380 });
    assert.ok(!answer.errorCode, `${answer.errorCode}: ${answer.errorMessage}`);
    const on = answer.value;
    if (i % 10 < (on ? 6 : 2)) {
      client.track('click', { targetingKey });
      // Staff got a fixed variant and does not count.
      if (i < 380) clicks[on ? 'on' : 'off'] += 1;
    }
  });
  await events.close();

  const results = await until('results', async () => {
    const r = await admin.call('GET', `/projects/${project}/experiments/button/results`);
    const total = (r.units.on ?? 0) + (r.units.off ?? 0);
    // Exposures and clicks can come in different batches.
    const complete = r.metrics[0].variants.every((v) =>
      Math.round(v.mean * r.units[v.variant]) === clicks[v.variant]);
    return total >= 381 && complete && r;
  }, 40_000);
  // 380 people and the probe.
  assert.equal(results.units.on + results.units.off, 381);
  assert.equal(results.excluded_units, 0);
  assert.equal(results.sample_ratio.mismatch, false);
  const on = results.metrics[0].variants.find((v) => v.variant === 'on');
  assert.equal(on.verdict, 'better');
  // A data warehouse reads the units, and adds what it knows.
  const page = await admin.call('GET', `/projects/${project}/experiments/button/exposures?limit=5`);
  assert.equal(page.units.length, 5);
  assert.match(page.units[0].unit, /^[0-9a-f]{32}$/);
  assert.ok(page.next);
  await admin.call('POST', `/projects/${project}/experiments/button/metrics`, {
    events: [{ event: 'click', targeting_key: 'warehouse-person', at: new Date(Date.now() - 86_400_000).toISOString() }],
  });
  const usage = await until('usage', async () => {
    const rows = await admin.call('GET', `/projects/${project}/flags/button/usage`);
    return rows.reduce((sum, r) => sum + r.count, 0) >= 400 && rows;
  });
  assert.ok(usage.length >= 2);
});

test('an in-process provider exposes people without a request for each evaluation', async () => {
  const admin = await Session.login('admin', adminPassword);
  const project = unique('inprocess');
  const keys = await admin.project(project, [{ key: 'button', type: 'boolean', client_visible: true }]);
  await admin.configure(project, 'button', {
    enabled: true,
    rules: [{ conditions: [{ attribute: 'staff', operator: 'one_of', values: [true] }], serve: { variant: 'on' } }],
    fallthrough: { split: [{ variant: 'on', weight: 50_000 }, { variant: 'off', weight: 50_000 }] },
  });
  await admin.call('POST', `/projects/${project}/experiments`, {
    key: 'button', name: 'Button', environment: 'development', flag: 'button', control_variant: 'off',
    metrics: [{ event: 'click', kind: 'conversion' }],
  });
  await admin.call('POST', `/projects/${project}/experiments/button/start`);
  await until('experiment on the edge', async () =>
    (await evaluate(edge[1], keys.server, 'button', { targetingKey: 'probe', staff: false })).body?.metadata?.experiment);

  const events = new FeatureEvents({ baseUrl: edge[1], key: keys.client, flushInterval: 200 });
  const provider = events.withTracking(new FlagdProvider({
    host: '127.0.0.1', port: 18013, syncPort: 18013, resolverType: 'in-process', selector: `flagSetId=${project}`,
  }));
  await OpenFeature.setProviderAndWait('in-process-experiment', provider);
  const client = OpenFeature.getClient('in-process-experiment');
  client.addHooks(events.hook);
  // The provider has the definition with the experiment once it answers like this.
  await until('definition', async () => (await client.getBooleanDetails('button', false, { targetingKey: 'x' })).flagMetadata?.biatecExposure === true);
  assert.equal((await client.getBooleanDetails('button', false, { targetingKey: 'x' })).flagMetadata.experiment, undefined);
  await inGroups(200, async (i) => {
    const answer = await client.getBooleanDetails('button', false, { targetingKey: `person-${i}`, staff: i >= 180 });
    assert.ok(!answer.errorCode, `${answer.errorCode}: ${answer.errorMessage}`);
  });
  // The tracking of OpenFeature, with a flagd provider.
  for (let i = 0; i < 20; i += 1) client.track('click', { targetingKey: `person-${i}` });
  await events.close();
  // 180 people, `x` and the probe of the edge. Staff got a fixed variant and does not count.
  const results = await until('results', async () => {
    const r = await admin.call('GET', `/projects/${project}/experiments/button/results`);
    const clicked = r.metrics[0].variants.reduce((sum, v) => sum + Math.round(v.mean * (r.units[v.variant] ?? 0)), 0);
    return (r.units.on ?? 0) + (r.units.off ?? 0) >= 182 && clicked >= 20 && r;
  }, 40_000);
  assert.equal(results.units.on + results.units.off, 182);
});
