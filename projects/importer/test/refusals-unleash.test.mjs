// What Unleash can say and this importer cannot: switched off and marked REVIEW, or left out.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fromUnleash } from '../dist/index.js';

const OFF = { enabled: false, off_variant: 'off', rules: [], fallthrough: { variant: 'off' } };
const enabled = { featureName: 'f', environment: 'production', enabled: true };
const strategy = (name, extra = {}) => ({ featureName: 'f', environment: 'production', name, ...extra });
const convert = (strategies, extra = {}) =>
  fromUnleash({ features: [{ name: 'f' }], featureEnvironments: [enabled], featureStrategies: strategies, ...extra });
const production = (plan) => plan.flags[0].environments.production;
const constrained = (constraint) => convert([strategy('default', { constraints: [constraint] })]);

function switchedOff(plan, message) {
  assert.deepEqual(production(plan), OFF, String(message));
  const review = plan.remarks.filter((r) => r.level === 'review');
  assert.equal(review.length, 1, String(message));
  assert.deepEqual([review[0].flag, review[0].environment], ['f', 'production']);
  assert.match(review[0].message, message);
}

test('constraints that have no equivalent switch the environment off', () => {
  const plan = { contextName: 'plan', operator: 'IN', values: ['pro'] };
  const cases = [
    ['text', /a constraint is not an object/],
    [{ ...plan, contextName: 'appName' }, /'appName' is filled in by Unleash/],
    [{ ...plan, contextName: 'environment' }, /'environment' is filled in by Unleash/],
    [{ ...plan, contextName: '' }, /IN has no equivalent/],
    [{ ...plan, operator: 'REGEX' }, /REGEX has no equivalent/],
    [{ contextName: 'when', operator: 'DATE_AFTER', value: '2027-13-01' }, /'2027-13-01' is not a time/],
    [{ contextName: 'plan' }, /\(none\) has no equivalent/],
    [{ ...plan, caseInsensitive: true }, /without regard to case/],
    [{ contextName: 'plan', operator: 'IN' }, /'plan' has no values/],
    [{ contextName: 'age', operator: 'NUM_LT', value: 'ten' }, /not a number/],
    [{ ...plan, operator: 'STR_ENDS_WITH', inverted: true }, /inverted operator STR_ENDS_WITH on 'plan'/],
    [{ ...plan, operator: 'STR_STARTS_WITH', inverted: true }, /inverted operator STR_STARTS_WITH/],
    [{ contextName: 'v', operator: 'SEMVER_LT', value: '1.0.0', inverted: true }, /inverted operator SEMVER_LT/],
  ];
  for (const [constraint, message] of cases) switchedOff(constrained(constraint), message);
});

test('constraints that do carry over', () => {
  const condition = (c) => production(constrained(c)).rules[0].conditions[0];
  assert.deepEqual(condition({ contextName: 'userId', operator: 'NOT_IN', values: ['a'], inverted: true }), { attribute: 'targetingKey', operator: 'one_of', values: ['a'] });
  assert.deepEqual(condition({ contextName: 'email', operator: 'STR_CONTAINS', values: ['@'], inverted: true }).operator, 'not_contains');
  // Case means nothing for numbers, dates and versions.
  assert.equal(condition({ contextName: 'age', operator: 'NUM_LTE', value: '3', caseInsensitive: true }).operator, 'less_or_equal');
  assert.equal(condition({ contextName: 'v', operator: 'SEMVER_EQ', value: '1.0.0', caseInsensitive: true }).operator, 'semver_equal');
});

test('strategies that have no equivalent switch the environment off', () => {
  const cases = [
    [[strategy('flexibleRollout', { parameters: { rollout: '101' } })], /not a number from 0 to 100/],
    [[strategy('flexibleRollout')], /not a number from 0 to 100/],
    [[strategy('remoteAddress', { parameters: { IPs: '10.0.0.0/8' } })], /ranges of addresses/],
    [[strategy('remoteAddress', { parameters: { IPs: '10.0.0.1-10.0.0.9' } })], /ranges of addresses/],
    [[strategy('gradualRolloutRandom')], /strategy 'gradualRolloutRandom' has no equivalent/],
    [[strategy('default', { segments: [42] })], /segment whose rules are not in the export \(id 42\)/],
    [[strategy('default', { segments: ['beta'] })], /segment whose rules are not in the export \(id beta\)/],
  ];
  for (const [strategies, message] of cases) switchedOff(convert(strategies), message);
});

test('strategies that take nobody are not imported, and say so', () => {
  const nobody = [
    strategy('flexibleRollout', { parameters: { rollout: '0' } }),
    strategy('userWithId', { parameters: { userIds: ' , ' } }),
    strategy('applicationHostname'),
    strategy('remoteAddress', { parameters: { IPs: '' } }),
  ];
  const plan = convert(nobody);
  assert.deepEqual(production(plan), { enabled: true, off_variant: 'off', rules: [], fallthrough: { variant: 'off' } });
  assert.equal(plan.remarks.filter((r) => r.level === 'warning' && /takes nobody/.test(r.message)).length, 4);
});

test('addresses, random stickiness and a full rollout', () => {
  const address = production(convert([strategy('remoteAddress', { title: 'office', parameters: { IPs: '10.0.0.1, 10.0.0.2' } })]));
  assert.deepEqual(address.rules, [{ name: 'office', match: 'all', conditions: [{ attribute: 'remoteAddress', operator: 'one_of', values: ['10.0.0.1', '10.0.0.2'] }], serve: { variant: 'on' } }]);
  const random = convert([strategy('flexibleRollout', { parameters: { rollout: '40', stickiness: 'random' } })]);
  // Kept together by the targeting key, and everybody has one: no condition, so it is what the flag serves by default.
  assert.deepEqual(production(random), { enabled: true, off_variant: 'off', rules: [], fallthrough: { split: [{ variant: 'on', weight: 40_000 }, { variant: 'off', weight: 60_000 }] } });
  assert.ok(random.remarks.some((r) => r.level === 'warning' && r.environment === 'production' && /'random' stickiness/.test(r.message)));
  assert.deepEqual(production(convert([strategy('flexibleRollout', { parameters: { rollout: '100' } })])).fallthrough, { variant: 'on' });
});

test('strategies are in their order, and the disabled ones are left out', () => {
  const ids = (userIds, sortOrder, extra = {}) => strategy('userWithId', { parameters: { userIds }, sortOrder, title: userIds, ...extra });
  const config = production(convert([ids('second', 2), ids('never', 0, { disabled: true }), ids('first', 1)]));
  assert.deepEqual(config.rules.map((r) => r.name), ['first', 'second']);
});

test('a flag that is off says that its strategies are left out', () => {
  const plan = convert([strategy('default')], { featureEnvironments: [{ ...enabled, enabled: false }] });
  assert.deepEqual(production(plan), OFF);
  assert.match(plan.remarks.find((r) => r.level === 'info' && r.flag === 'f').message, /its 1 strategies are not imported/);
});

test('strategies may be in the environment itself', () => {
  const plan = fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ ...enabled, strategies: ['text', { name: 'userWithId', parameters: { userIds: 'a' } }] }],
  });
  assert.deepEqual(production(plan).rules[0].conditions[0].values, ['a']);
});

test('strategies without an environment cannot be told apart when there are several', () => {
  const plan = fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [enabled, { ...enabled, environment: 'test' }],
    featureStrategies: [{ featureName: 'f', name: 'default' }],
  });
  for (const env of ['production', 'test']) assert.deepEqual(plan.flags[0].environments[env], OFF, env);
  assert.deepEqual(plan.remarks.filter((r) => r.level === 'review').map((r) => r.environment), ['production', 'test']);
  assert.match(plan.remarks.find((r) => r.level === 'review').message, /which environment/);
});

test('dependencies are found however the export names them', () => {
  const one = [strategy('default')];
  for (const dependencies of [
    { dependencies: ['text', { feature: 'f' }, {}] },
    { featureDependencies: [{ childFeature: 'f' }] },
    { features: [{ name: 'f', dependencies: [{ feature: 'parent' }] }] },
  ]) {
    switchedOff(convert(one, dependencies), /depends on a parent flag/);
  }
});

test('what is not a flag, and flags that say little', () => {
  const plan = fromUnleash({
    features: ['text', { name: 'f', type: 'custom' }, { name: 'k', type: 'permission' }],
    featureEnvironments: ['text', {}, { featureName: 'f', enabled: true }],
    featureStrategies: ['text'],
    featureStrategySegments: ['text', { segmentId: 'x' }],
    featureTags: ['text', { featureName: 'f', tagValue: 'a' }, { featureName: 'f', tagValue: 'b' }, { featureName: 'f' }],
    segments: ['text', { name: 'no id' }],
  });
  assert.deepEqual(plan.flags.map((f) => [f.key, f.kind, f.tags, f.environments]), [['f', 'release', ['a', 'b'], {}], ['k', 'permission', [], {}]]);
  const remarks = plan.remarks.map((r) => `${r.level} ${r.flag ?? ''} ${r.message}`).join('\n');
  assert.match(remarks, /info f The type 'custom' is imported as a release flag/);
  assert.match(remarks, /review f An environment of the flag has no name/);
  assert.match(remarks, /review k The export says nothing about its environments/);
});

test('segments that are not usable are named, and what uses them is switched off', () => {
  const cases = [
    [{ id: 1, name: 'n' }, 'warning', /only a name in this export/],
    [{ id: 1, name: 'n', constraints: [] }, 'skipped', /it has no constraints/],
    [{ id: 1, constraints: [{ contextName: 'a', operator: 'REGEX', value: '.' }] }, 'skipped', /'segment 1' is not imported: the operator REGEX/],
  ];
  for (const [segment, level, message] of cases) {
    const plan = convert([strategy('default', { segments: [1] })], { segments: [segment] });
    assert.deepEqual(plan.segments, []);
    assert.ok(plan.remarks.some((r) => r.level === level && message.test(r.message)), String(message));
    assert.deepEqual(production(plan), OFF);
  }
});
