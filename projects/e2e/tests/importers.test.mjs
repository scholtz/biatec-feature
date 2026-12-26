// Exports of other products become flags that evaluate in the edge.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { test } from 'node:test';
import { apply, fromFlagsmith, fromLaunchDarkly, fromUnleash } from '../../importer/dist/index.js';
import { Session, adminPassword, api, edge, evaluate, unique, until } from '../lib.mjs';

const run = promisify(execFile);

async function setup(prefix) {
  const admin = await Session.login('admin', adminPassword);
  const project = unique(prefix);
  const keys = await admin.project(project);
  const { token } = await admin.call('POST', '/tokens', { name: `${project}-importer`, role: 'editor', project });
  return { admin, project, keys, target: { baseUrl: api[0], token, project } };
}

const value = async (keys, flag, context) => (await evaluate(edge[0], keys.server, flag, context)).body;

test('an export of Unleash is imported, and what is imported again is left alone', async () => {
  const { admin, project, keys, target } = await setup('unleash');
  const plan = fromUnleash({
    features: [{ name: 'checkout', type: 'release' }, { name: 'segmented' }, { name: 'switch', type: 'kill-switch' }, { name: 'everyone' }],
    featureEnvironments: [
      { featureName: 'checkout', environment: 'production', enabled: true },
      { featureName: 'segmented', environment: 'production', enabled: true },
      { featureName: 'switch', environment: 'production', enabled: false },
      { featureName: 'everyone', environment: 'production', enabled: true },
    ],
    featureStrategies: [
      { featureName: 'checkout', environment: 'production', name: 'userWithId', parameters: { userIds: 'vip' } },
      { featureName: 'checkout', environment: 'production', name: 'flexibleRollout', parameters: { rollout: '50', stickiness: 'default' },
        constraints: [{ contextName: 'country', operator: 'IN', values: ['SK'] }] },
      { featureName: 'segmented', environment: 'production', name: 'default', segments: [1] },
      { featureName: 'everyone', environment: 'production', name: 'default' },
    ],
    segments: [{ id: 1, name: 'Beta' }],
  });
  const outcome = await apply(plan, target, { environments: { production: 'development' } });
  assert.deepEqual(outcome.flags.created.sort(), ['checkout', 'everyone', 'segmented', 'switch']);
  assert.deepEqual(outcome.configurations, []);
  for (const [flag, context, expected] of [
    ['checkout', { targetingKey: 'vip', country: 'DE' }, true],
    ['checkout', { targetingKey: 'someone', country: 'DE' }, false],
    // The segment of the export has no rules, so the flag is switched off and nobody gets it.
    ['segmented', { targetingKey: 'vip' }, false],
    ['switch', { targetingKey: 'vip' }, false],
    ['everyone', { targetingKey: 'anybody' }, true],
  ]) {
    await until(`${flag} on the edge`, async () => (await value(keys, flag, context))?.value === expected);
  }
  // 50% of people in Slovakia, and they are the same every time.
  let on = 0;
  for (let i = 0; i < 200; i++) {
    const first = (await value(keys, 'checkout', { targetingKey: `person-${i}`, country: 'SK' })).value;
    const again = (await value(keys, 'checkout', { targetingKey: `person-${i}`, country: 'SK' })).value;
    assert.equal(first, again);
    on += first ? 1 : 0;
  }
  assert.ok(on > 60 && on < 140, `${on} of 200`);

  // The second time nothing changes.
  const second = await apply(plan, target, { environments: { production: 'development' } });
  assert.deepEqual([second.flags.created, second.flags.existing.sort()], [[], ['checkout', 'everyone', 'segmented', 'switch']]);
  const flag = await admin.call('GET', `/projects/${project}/flags/checkout`);
  assert.equal(flag.environments.development.config.rules.length, 2);
});

test('flags of LaunchDarkly and Flagsmith are imported with their segments', async () => {
  const { keys, target } = await setup('others');
  const launchdarkly = fromLaunchDarkly({
    flags: [{ key: 'new-nav', kind: 'boolean', variations: [{ value: true }, { value: false }],
      environments: { production: { on: true, offVariation: 1, targets: [{ values: ['vip'], variation: 0 }],
        rules: [{ clauses: [{ attribute: '', op: 'segmentMatch', values: ['staff'] }], variation: 0 }],
        fallthrough: { variation: 1 } } } }],
    segments: [{ key: 'staff', name: 'Staff', rules: [{ clauses: [{ attribute: 'email', op: 'endsWith', values: ['@example.com'] }] }] }],
  });
  assert.deepEqual(launchdarkly.remarks.filter((r) => r.level === 'review'), []);
  const flagsmith = fromFlagsmith([{ name: 'limit', enabled: true, type: 'int', value: '10', multivariate: [] }], 'production');
  const environments = { production: 'development' };
  const first = await apply(launchdarkly, target, { environments });
  assert.deepEqual([first.configurations, first.segments.failed], [[], []]);
  // A second run finds the segment as it was made, and leaves everything.
  const again = await apply(launchdarkly, target, { environments });
  assert.deepEqual([again.segments.failed, again.flags.failed, again.flags.created, again.flags.existing], [[], [], [], ['new-nav']]);
  assert.deepEqual((await apply(flagsmith, target, { environments })).configurations, []);
  for (const [flag, context, expected] of [
    ['new-nav', { targetingKey: 'vip' }, true],
    ['new-nav', { targetingKey: 'a', email: 'a@example.com' }, true],
    ['new-nav', { targetingKey: 'a', email: 'a@other.com' }, false],
    ['limit', { targetingKey: 'a' }, 10],
  ]) {
    await until(`${flag} on the edge`, async () => (await value(keys, flag, context))?.value === expected);
  }
});

test('the command line tool shows a plan, and changes nothing without --apply', async () => {
  const { admin, project, target } = await setup('cli');
  const { writeFile, mkdtemp } = await import('node:fs/promises');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const directory = await mkdtemp(join(tmpdir(), 'import-'));
  const file = join(directory, 'flagsmith.json');
  await writeFile(file, JSON.stringify([{ name: 'cli-flag', enabled: true, type: 'bool', multivariate: [] }]));
  const cli = fileURLToPath(new URL('../../importer/dist/cli.js', import.meta.url));
  const args = [cli, 'flagsmith', file, '--environment', 'production', '--map', 'production=development', '--url', target.baseUrl, '--project', project];
  const env = { ...process.env, BIATEC_FEATURE_TOKEN: target.token };
  const dry = await run(process.execPath, args, { env });
  assert.match(dry.stdout, /Would create: 0 segments, 1 flags/);
  assert.equal((await admin.call('GET', `/projects/${project}/flags`)).length, 0);
  const done = await run(process.execPath, [...args, '--apply'], { env });
  assert.match(done.stdout, /Created: 0 segments, 1 flags/);
  assert.equal((await admin.call('GET', `/projects/${project}/flags`)).length, 1);
  // Not JSON, or too much, does nothing.
  await writeFile(file, 'not json');
  await assert.rejects(run(process.execPath, [cli, 'unleash', file]), /not JSON/);
});
