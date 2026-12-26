import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fromFlagsmith, fromLaunchDarkly, fromUnleash } from '../dist/index.js';

const remarks = (plan, level) => plan.remarks.filter((r) => r.level === level);
const flag = (plan, key) => plan.flags.find((f) => f.key === key);

test('unleash: strategies become rules, and the share of users comes last', () => {
  const plan = fromUnleash({
    features: [
      { name: 'checkout', type: 'release', description: 'New checkout', project: 'default' },
      { name: 'two-rollouts' },
      { name: 'segmented' },
      { name: 'nothing' },
      { name: 'off-flag' },
      { name: 'regexy' },
      { name: 'bad name' },
      { name: 'old', archived: true },
    ],
    featureEnvironments: [
      { name: 'checkout', featureName: 'checkout', environment: 'production', enabled: true },
      { name: 'checkout', featureName: 'checkout', environment: 'development', enabled: false },
      { name: 'two-rollouts', environment: 'production', enabled: true },
      { name: 'segmented', environment: 'production', enabled: true },
      { name: 'nothing', environment: 'production', enabled: true },
      { name: 'off-flag', environment: 'production', enabled: false },
      { name: 'regexy', environment: 'production', enabled: true },
    ],
    featureStrategies: [
      { featureName: 'checkout', environment: 'production', name: 'flexibleRollout', sortOrder: 0, parameters: { rollout: '25', stickiness: 'userId', groupId: 'checkout' },
        constraints: [{ contextName: 'country', operator: 'IN', values: ['SK', 'CZ'] }] },
      { featureName: 'checkout', environment: 'production', name: 'userWithId', sortOrder: 1, parameters: { userIds: 'a, b' }, constraints: [] },
      { featureName: 'two-rollouts', environment: 'production', name: 'flexibleRollout', parameters: { rollout: '10' } },
      { featureName: 'two-rollouts', environment: 'production', name: 'flexibleRollout', parameters: { rollout: '20' } },
      { featureName: 'segmented', environment: 'production', name: 'default', segments: [7] },
      { featureName: 'regexy', environment: 'production', name: 'default', constraints: [{ contextName: 'email', operator: 'REGEX', value: '.*' }] },
    ],
    segments: [{ id: 7, name: 'Beta testers' }],
  });
  const checkout = flag(plan, 'checkout');
  assert.equal(checkout.kind, 'release');
  const production = checkout.environments.production;
  assert.equal(production.enabled, true);
  assert.deepEqual(production.rules.map((r) => r.name), ['userWithId', 'flexibleRollout']);
  assert.deepEqual(production.rules[0].conditions, [{ attribute: 'targetingKey', operator: 'one_of', values: ['a', 'b'] }]);
  const rollout = production.rules[1];
  assert.deepEqual(rollout.serve, { split: [{ variant: 'on', weight: 25_000 }, { variant: 'off', weight: 75_000 }], bucket_by: 'targetingKey' });
  assert.deepEqual(rollout.conditions, [{ attribute: 'country', operator: 'one_of', values: ['SK', 'CZ'] }, { attribute: 'targetingKey', operator: 'exists', values: [] }]);
  assert.deepEqual(production.fallthrough, { variant: 'off' });
  assert.equal(checkout.environments.development.enabled, false);

  // Nothing that cannot be mapped is approximated: it is switched off and listed.
  for (const key of ['two-rollouts', 'segmented', 'regexy']) {
    assert.equal(flag(plan, key).environments.production.enabled, false, key);
    assert.ok(remarks(plan, 'review').some((r) => r.flag === key), key);
  }
  assert.deepEqual(flag(plan, 'nothing').environments.production.fallthrough, { variant: 'on' });
  assert.equal(flag(plan, 'off-flag').environments.production.enabled, false);
  assert.deepEqual(remarks(plan, 'skipped').map((r) => r.flag), ['bad name', 'old']);
});

test('unleash: segments with constraints, inverted operators and variants', () => {
  const plan = fromUnleash({
    features: [{ name: 'f', type: 'kill-switch' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true, variants: [{ name: 'a', weight: 1000 }] }],
    featureStrategies: [
      { featureName: 'f', name: 'default', segments: [1],
        constraints: [
          { contextName: 'plan', operator: 'IN', values: ['free'], inverted: true },
          { contextName: 'age', operator: 'NUM_GT', value: '17' },
          { contextName: 'version', operator: 'SEMVER_GTE', value: '2.0.0' },
          { contextName: 'when', operator: 'DATE_AFTER', value: '2027-01-01' },
        ] },
    ],
    segments: [{ id: 1, name: 'Staff members', constraints: [{ contextName: 'email', operator: 'STR_ENDS_WITH', values: ['@example.com'] }] }],
  });
  assert.deepEqual(plan.segments.map((s) => [s.key, s.rule.conditions[0].operator]), [['staff-members', 'ends_with']]);
  const rule = flag(plan, 'f').environments.production.rules[0];
  assert.equal(flag(plan, 'f').kind, 'ops');
  assert.deepEqual(rule.conditions.map((c) => [c.attribute, c.operator, c.values]), [
    ['plan', 'not_one_of', ['free']], ['age', 'greater_than', [17]], ['version', 'semver_greater_or_equal', ['2.0.0']],
    ['when', 'after', ['2027-01-01T00:00:00.000Z']], ['', 'in_segment', ['staff-members']],
  ]);
  assert.ok(remarks(plan, 'warning').some((r) => r.message.includes('variants')));
});

test('unleash: what is not an export is refused', () => {
  assert.throws(() => fromUnleash({ nothing: true }), /not an export of Unleash/);
  assert.throws(() => fromUnleash('x'), /not an export of Unleash/);
});

test('launchdarkly: targets, rules, rollouts and the off variation', () => {
  const plan = fromLaunchDarkly({
    items: [
      { key: 'new-nav', kind: 'boolean', temporary: false, tags: ['ui'], description: 'Navigation',
        variations: [{ value: true }, { value: false }], defaults: { onVariation: 0, offVariation: 1 },
        environments: {
          production: { on: true, offVariation: 1,
            targets: [{ values: ['u1', 'u2'], variation: 0, contextKind: 'user' }],
            rules: [
              { clauses: [{ attribute: 'email', op: 'endsWith', values: ['@example.com'], negate: false }], variation: 0 },
              { clauses: [{ attribute: 'country', op: 'in', values: ['SK'], negate: true }, { attribute: 'key', op: 'in', values: ['x'] }],
                rollout: { variations: [{ variation: 0, weight: 30000 }, { variation: 1, weight: 70000 }], bucketBy: 'org' } },
            ],
            fallthrough: { variation: 1 } },
          staging: { on: false, offVariation: 1, fallthrough: { variation: 0 } },
        } },
      { key: 'theme', kind: 'multivariate', variations: [{ value: 'light', name: 'Light mode' }, { value: 'dark' }],
        environments: { production: { on: true, offVariation: 0, fallthrough: { variation: 1 } } } },
      { key: 'gated', kind: 'boolean', variations: [{ value: true }, { value: false }],
        environments: { production: { on: true, offVariation: 1, prerequisites: [{ key: 'new-nav', variation: 0 }], fallthrough: { variation: 0 } } } },
      { key: 'mixed', kind: 'multivariate', variations: [{ value: 1 }, { value: 'a' }], environments: {} },
    ],
  });
  const nav = flag(plan, 'new-nav');
  assert.equal(nav.kind, 'ops');
  assert.equal(nav.variants, undefined, 'a boolean flag has on and off');
  const production = nav.environments.production;
  assert.deepEqual(production.rules[0], { name: 'individual targets', match: 'all', conditions: [{ attribute: 'targetingKey', operator: 'one_of', values: ['u1', 'u2'] }], serve: { variant: 'on' } });
  assert.deepEqual(production.rules[2].conditions, [{ attribute: 'country', operator: 'not_one_of', values: ['SK'] }, { attribute: 'targetingKey', operator: 'one_of', values: ['x'] }, { attribute: 'country', operator: 'exists', values: [] }, { attribute: 'org', operator: 'exists', values: [] }]);
  assert.deepEqual(production.rules[2].serve, { split: [{ variant: 'on', weight: 30_000 }, { variant: 'off', weight: 70_000 }], bucket_by: 'org' });
  assert.deepEqual(production.fallthrough, { variant: 'off' });
  assert.deepEqual(nav.environments.staging, { enabled: false, off_variant: 'off', rules: [], fallthrough: { variant: 'off' } });

  const theme = flag(plan, 'theme');
  assert.deepEqual(theme.variants, { 'light-mode': 'light', 'variation-1': 'dark' });
  assert.equal(theme.type, 'string');
  assert.deepEqual(theme.environments.production.fallthrough, { variant: 'variation-1' });

  assert.equal(flag(plan, 'gated').environments.production.enabled, false);
  assert.ok(remarks(plan, 'review').some((r) => r.flag === 'gated' && r.message.includes('prerequisites')));
  assert.ok(remarks(plan, 'skipped').some((r) => r.flag === 'mixed'));
});

test('launchdarkly: segments, and clauses that refer to them', () => {
  const plan = fromLaunchDarkly({
    flags: [{ key: 'f', kind: 'boolean', variations: [{ value: true }, { value: false }],
      environments: { production: { on: true, offVariation: 1, fallthrough: { variation: 1 },
        rules: [{ clauses: [{ attribute: '', op: 'segmentMatch', values: ['beta', 'big', 'excl'] }], variation: 0 }] } } }],
    segments: [
      { key: 'beta', name: 'Beta', included: ['u1'], rules: [{ clauses: [{ attribute: 'plan', op: 'in', values: ['pro'] }] }] },
      { key: 'big', unbounded: true },
      { key: 'excl', excluded: ['u9'], included: ['u1'] },
    ],
  });
  assert.deepEqual(plan.segments.map((s) => [s.key, s.rule.match, s.rule.conditions.length]), [['beta', 'any', 2]]);
  assert.equal(remarks(plan, 'skipped').length, 2);
  // Two of the three segments are missing, so the rule is not guessed.
  assert.equal(flag(plan, 'f').environments.production.enabled, false);
});

test('flagsmith: the environment document, with overrides and multivariate values', () => {
  const plan = fromFlagsmith({
    project: { segments: [
      { id: 5, name: 'Pro users', rules: [{ type: 'ALL', rules: [{ type: 'ANY', rules: [], conditions: [
        { operator: 'EQUAL', property_: 'plan', value: 'pro' }, { operator: 'GREATER_THAN', property_: 'seats', value: '5' }] }], conditions: [] }],
        feature_states: [{ feature: { name: 'banner' }, enabled: true, feature_state_value: 'pro', feature_segment: { priority: 1 }, multivariate_feature_state_values: [] }] },
      { id: 6, name: 'Hard', rules: [{ type: 'ALL', rules: [{ type: 'ANY', conditions: [{ operator: 'EQUAL', property_: 'a', value: '1' }] }, { type: 'ANY', conditions: [{ operator: 'EQUAL', property_: 'b', value: '1' }, { operator: 'EQUAL', property_: 'c', value: '1' }] }] }],
        feature_states: [{ feature: { name: 'dark' }, enabled: true, feature_state_value: null }] },
    ] },
    feature_states: [
      { feature: { name: 'banner', type: 'MULTIVARIATE' }, enabled: true, feature_state_value: 'hello', multivariate_feature_state_values: [
        { percentage_allocation: 20, multivariate_feature_option: { value: 'hi' } }, { percentage_allocation: 10, multivariate_feature_option: { value: 'hey' } }] },
      { feature: { name: 'dark', type: 'STANDARD' }, enabled: true, feature_state_value: null },
      { feature: { name: 'plain', type: 'STANDARD' }, enabled: false, feature_state_value: null },
    ],
  }, 'production');
  assert.deepEqual(plan.segments.map((s) => [s.key, s.rule.match, s.rule.conditions.map((c) => [c.attribute, c.operator, c.values])]), [
    ['pro-users', 'any', [['plan', 'one_of', ['pro']], ['seats', 'greater_than', [5]]]],
  ]);
  const banner = flag(plan, 'banner').environments.production;
  assert.equal(flag(plan, 'banner').type, 'string');
  assert.deepEqual(banner.rules[0].conditions, [{ attribute: '', operator: 'in_segment', values: ['pro-users'] }]);
  assert.deepEqual(banner.fallthrough.split.map((s) => [s.variant, s.weight]), [['hello', 70_000], ['hi', 20_000], ['hey', 10_000]]);
  // A segment that cannot be imported switches the feature off, so that it is not served to everybody.
  assert.equal(flag(plan, 'dark').environments.production.enabled, false);
  assert.ok(remarks(plan, 'skipped').some((r) => r.message.includes('Hard')));
  assert.deepEqual(flag(plan, 'plain').environments.production, { enabled: true, off_variant: 'off', rules: [], fallthrough: { variant: 'off' } });
});

test('flagsmith: the export of the user interface', () => {
  const plan = fromFlagsmith([
    { name: 'checkout', enabled: true, type: 'bool', initial_value: null, multivariate: [] },
    { name: 'limit', enabled: true, type: 'int', value: '10', multivariate: [] },
    { name: 'exp', enabled: false, type: 'unicode', value: 'a', multivariate: [{ percentage_allocation: 50, value: 'b' }] },
  ], 'staging');
  assert.equal(flag(plan, 'checkout').type, 'boolean');
  assert.deepEqual(flag(plan, 'checkout').environments.staging.fallthrough, { variant: 'on' });
  assert.equal(flag(plan, 'limit').type, 'number');
  assert.deepEqual(flag(plan, 'limit').variants, { 10: 10 });
  assert.equal(flag(plan, 'exp').environments.staging.enabled, false);
  assert.throws(() => fromFlagsmith({ x: 1 }, 'p'), /not an export of Flagsmith/);
});
