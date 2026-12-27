import assert from 'node:assert/strict';
import { test } from 'node:test';
import { apply, fromFlagsmith, fromLaunchDarkly, fromUnleash } from '../dist/index.js';

const target = { baseUrl: 'https://feature.example.com', token: 'secret', project: 'p' };

/** A control plane that remembers what it is given. */
function server({ segments = [], flags = [], environments = ['production'], conflict = false, approval = [] } = {}) {
  const calls = [];
  const send = async (url, init) => {
    const path = new URL(url).pathname.replace('/api/v1/projects/p', '').replace('/api/v1', '');
    calls.push(`${init.method} ${path}`);
    const answer = (status, body) => new Response(body === undefined ? '' : JSON.stringify(body), { status });
    if (init.method === 'GET' && path === '/environments') return answer(200, environments.map((key) => ({ key, needs_approval: approval.includes(key) })));
    if (conflict && init.method !== 'GET') return answer(409, { error: { code: 'conflict', message: 'The daily limit is used up.' } });
    if (init.method === 'GET' && path === '/segments') return answer(200, segments);
    if (init.method === 'GET' && path === '/flags') return answer(200, flags);
    if (init.method === 'GET') return answer(200, { environments: { production: { version: 1 } } });
    return answer(200, {});
  };
  return { send, calls };
}

const plan = () =>
  fromLaunchDarkly({
    flags: [{ key: 'nav', variations: [{ value: true }, { value: false }], environments: { production: { on: true, offVariation: 1, rules: [{ clauses: [{ attribute: '', op: 'segmentMatch', values: ['staff'] }], variation: 0 }], fallthrough: { variation: 1 } } } }],
    segments: [{ key: 'staff', rules: [{ clauses: [{ attribute: 'email', op: 'endsWith', values: ['@x.com'] }] }] }],
  });

test('a dry run asks only, and says what exists', async () => {
  const { send, calls } = server({ flags: [{ key: 'nav' }] });
  const outcome = await apply(plan(), target, { fetch: send, dryRun: true });
  assert.deepEqual(outcome.flags.existing, ['nav']);
  assert.deepEqual(outcome.segments.created, ['staff']);
  assert.ok(calls.every((c) => c.startsWith('GET')), calls.join());
});

test('a segment that exists with other rules is not used by flags', async () => {
  const { send, calls } = server({ segments: [{ key: 'staff', rule: { match: 'all', conditions: [{ attribute: 'x', operator: 'exists', values: [] }] } }] });
  const outcome = await apply(plan(), target, { fetch: send });
  assert.equal(outcome.segments.failed.length, 1);
  assert.match(outcome.flags.failed[0], /other rules/);
  assert.ok(!calls.some((c) => c.startsWith('POST')));
});

test('the same segment is accepted, whatever the order of keys', async () => {
  const p = plan();
  const rule = p.segments[0].rule;
  const shuffled = { conditions: rule.conditions.map((c) => ({ values: c.values, operator: c.operator, attribute: c.attribute })), match: rule.match };
  const { send } = server({ segments: [{ key: 'staff', rule: shuffled }] });
  const outcome = await apply(p, target, { fetch: send });
  assert.deepEqual(outcome.segments.failed, []);
  assert.deepEqual(outcome.flags.created, ['nav']);
});

test('the token is not sent to an address without TLS', async () => {
  const { send } = server();
  await assert.rejects(apply(plan(), { ...target, baseUrl: 'http://feature.example.com' }, { fetch: send }), /https/);
  await apply(plan(), { ...target, baseUrl: 'http://127.0.0.1:1' }, { fetch: send });
});

test('negated clauses also need the attribute, as in the source products', () => {
  const p = fromLaunchDarkly({
    flags: [{ key: 'f', variations: [{ value: true }, { value: false }], environments: { production: { on: true, offVariation: 1, rules: [{ clauses: [{ attribute: 'email', op: 'in', values: ['a@x.com'], negate: true }], variation: 0 }], fallthrough: { variation: 1 } } } }],
  });
  const rule = p.flags[0].environments.production.rules[0];
  assert.deepEqual(rule.conditions.map((c) => c.operator), ['not_one_of', 'exists']);
});

test('flagsmith: a list that is not JSON is a remark, not a crash', () => {
  const p = fromFlagsmith({
    project: { segments: [{ id: 1, name: 'eu', rules: [{ type: 'ALL', conditions: [], rules: [{ type: 'ANY', conditions: [{ property_: 'country', operator: 'IN', value: '[SK, CZ' }] }] }], feature_states: [] }] },
    feature_states: [{ feature: { name: 'f', type: 'STANDARD' }, enabled: true, feature_state_value: null, multivariate_feature_state_values: [] }],
  }, 'production');
  assert.equal(p.segments.length, 0);
  assert.ok(p.remarks.some((r) => r.level === 'skipped'));
});

test('unleash: strategies that are all switched off give a flag that is off', () => {
  const p = fromUnleash({
    features: [{ name: 'paused' }],
    featureEnvironments: [{ featureName: 'paused', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'paused', environment: 'production', name: 'flexibleRollout', disabled: true, parameters: { rollout: '10' } }],
  });
  const config = p.flags[0].environments.production;
  assert.equal(config.enabled, false);
});

test('an environment that is not in the project stops everything before a flag is made', async () => {
  const { send, calls } = server({ environments: ['prod'] });
  await assert.rejects(apply(plan(), target, { fetch: send }), /no environment 'production'/);
  assert.ok(calls.every((c) => c.startsWith('GET')));
  await apply(plan(), target, { fetch: send, environments: { production: 'prod' } });
});

test('two environments of the export may not go to one', async () => {
  const p = plan();
  p.flags[0].environments.development = p.flags[0].environments.production;
  const { send } = server({ environments: ['development', 'production'] });
  await assert.rejects(apply(p, target, { fetch: send, environments: { production: 'development' } }), /both be written/);
});

test('a conflict is a failure, not a flag that exists', async () => {
  const { send } = server({ conflict: true });
  const outcome = await apply(plan(), target, { fetch: send });
  assert.equal(outcome.segments.failed.length, 1);
  assert.deepEqual(outcome.flags.existing, []);
  assert.equal(outcome.flags.failed.length, 1);
});

test('launchdarkly: segments of another environment switch the flag off there', () => {
  const input = {
    flags: [{ key: 'nav', variations: [{ value: true }, { value: false }], environments: {
      test: { on: true, offVariation: 1, rules: [{ clauses: [{ attribute: '', op: 'segmentMatch', values: ['staff'] }], variation: 0 }], fallthrough: { variation: 1 } },
      production: { on: true, offVariation: 1, rules: [{ clauses: [{ attribute: '', op: 'segmentMatch', values: ['staff'] }], variation: 0 }], fallthrough: { variation: 1 } },
    } }],
    segments: [{ key: 'staff', rules: [{ clauses: [{ attribute: 'email', op: 'endsWith', values: ['@x.com'] }] }] }],
  };
  assert.ok(fromLaunchDarkly(input).remarks.some((r) => r.level === 'review' && r.message.includes('--segments-environment')));
  const p = fromLaunchDarkly(input, 'test');
  assert.equal(p.flags[0].environments.test.enabled, true);
  assert.equal(p.flags[0].environments.production.enabled, false);
  assert.ok(p.remarks.some((r) => r.level === 'review' && r.environment === 'production'));
});

test('unleash: an inverted number comparison has no equivalent', () => {
  const p = fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', environment: 'production', name: 'default', constraints: [{ contextName: 'age', operator: 'NUM_GT', value: '18', inverted: true }] }],
  });
  assert.equal(p.flags[0].environments.production.enabled, false);
  assert.ok(p.remarks.some((r) => r.level === 'review'));
});

test('unleash: a rollout by another attribute needs that attribute, and a list is no flag type', () => {
  const p = fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', environment: 'production', name: 'flexibleRollout', parameters: { rollout: '50', stickiness: 'customerId' } }],
  });
  assert.deepEqual(p.flags[0].environments.production.rules[0].conditions.map((c) => c.operator), ['exists']);
  const ld = fromLaunchDarkly([{ key: 'lists', variations: [{ value: [1] }, { value: [2] }], environments: {} }]);
  assert.equal(ld.flags.length, 0);
  assert.ok(ld.remarks.some((r) => r.level === 'skipped'));
});

test('flagsmith: a share that is not a number is a remark', () => {
  const p = fromFlagsmith([{ name: 'x', enabled: true, type: 'multivariate', value: 'a', multivariate: [{ value: 'b' }] }], 'production');
  assert.equal(p.flags[0].environments.production.enabled, false);
});

test('skipped environments leave the plan', async () => {
  const { without } = await import('../dist/plan.js');
  const p = plan();
  p.flags[0].environments.staging = p.flags[0].environments.production;
  assert.deepEqual(Object.keys(without(p, ['staging']).flags[0].environments), ['production']);
});

test('a protected environment stops the import before a flag is made', async () => {
  const { send, calls } = server({ approval: ['production'] });
  await assert.rejects(apply(plan(), target, { fetch: send }), /needs approval/);
  assert.ok(calls.every((c) => c.startsWith('GET')));
});

test('unleash: an export without strategies does not turn flags on for everybody', () => {
  const p = fromUnleash({ features: [{ name: 'f' }], featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }] });
  assert.equal(p.flags[0].environments.production.enabled, false);
  const empty = fromUnleash({ features: [{ name: 'f' }], featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }], featureStrategies: [] });
  assert.equal(empty.flags[0].environments.production.fallthrough.variant, 'on');
});

test('launchdarkly: names on and off are for true and false only, and a rollout by an attribute needs it', () => {
  const inverted = fromLaunchDarkly([{ key: 'f', variations: [{ name: 'on', value: false }, { name: 'off', value: true }], environments: { production: { on: true, offVariation: 1, fallthrough: { variation: 0 } } } }]);
  assert.deepEqual(Object.keys(inverted.flags[0].variants), ['on-0', 'off-1']);
  const rolled = fromLaunchDarkly([{ key: 'g', variations: [{ value: true }, { value: false }], environments: { production: { on: true, offVariation: 1,
    rules: [{ clauses: [{ attribute: 'plan', op: 'in', values: ['pro'] }], rollout: { variations: [{ variation: 0, weight: 30000 }, { variation: 1, weight: 70000 }], bucketBy: 'org' } }],
    fallthrough: { variation: 1 } } } }]);
  const [without, rule] = rolled.flags[0].environments.production.rules;
  assert.deepEqual(without.conditions.map((c) => c.operator), ['one_of', 'not_exists']);
  assert.deepEqual(without.serve, { variant: 'on' }, 'without the attribute people are in the first variation');
  assert.deepEqual(rule.conditions.map((c) => c.operator), ['one_of', 'exists']);
});

test('unleash: a strategy without conditions is the default of the flag, not a rule', () => {
  const on = fromUnleash({
    features: [{ name: 'f' }, { name: 'half' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }, { featureName: 'half', environment: 'production', enabled: true }],
    featureStrategies: [
      { featureName: 'f', environment: 'production', name: 'default' },
      { featureName: 'half', environment: 'production', name: 'userWithId', parameters: { userIds: 'a' } },
      { featureName: 'half', environment: 'production', name: 'flexibleRollout', parameters: { rollout: '50', stickiness: 'default' } },
    ],
  });
  const [f, half] = on.flags.map((x) => x.environments.production);
  assert.deepEqual([f.rules.length, f.fallthrough], [0, { variant: 'on' }]);
  assert.equal(half.rules.length, 1);
  assert.ok(half.fallthrough.split);
});

test('unleash: a date is a time, or the environment is switched off', () => {
  const make = (value) => fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', environment: 'production', name: 'default', constraints: [{ contextName: 'now', operator: 'DATE_AFTER', value }] }],
  }).flags[0].environments.production;
  assert.match(make('2026-12-31T10:00:00Z').rules[0].conditions[0].values[0], /^2026-12-31T10:00:00/);
  assert.equal(make('tomorrow-ish').enabled, false);
});

test('launchdarkly: a segment of segments is not imported, and segments of an unknown environment switch the flag off', () => {
  const flag = (env) => ({ rules: [{ clauses: [{ attribute: '', op: 'segmentMatch', values: ['staff'] }], variation: 0 }], on: true, offVariation: 1, fallthrough: { variation: 1 }, ...env });
  const input = {
    flags: [{ key: 'nav', variations: [{ value: true }, { value: false }], environments: { test: flag(), production: flag() } }],
    segments: [
      { key: 'staff', rules: [{ clauses: [{ attribute: 'email', op: 'endsWith', values: ['@x.com'] }] }] },
      { key: 'vip', rules: [{ clauses: [{ attribute: '', op: 'segmentMatch', values: ['staff'] }] }] },
    ],
  };
  const p = fromLaunchDarkly(input);
  assert.deepEqual(p.segments.map((s) => s.key), ['staff']);
  assert.deepEqual([p.flags[0].environments.test.enabled, p.flags[0].environments.production.enabled], [false, false]);
  assert.equal(fromLaunchDarkly(input, 'test').flags[0].environments.test.enabled, true);
});

test('unleash: a full rollout by an attribute is for people who have it', () => {
  const p = fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', environment: 'production', name: 'flexibleRollout', parameters: { rollout: '100', stickiness: 'customerId' } }],
  });
  const config = p.flags[0].environments.production;
  assert.deepEqual(config.rules.map((r) => r.conditions.map((c) => c.operator)), [['exists']]);
  assert.deepEqual(config.fallthrough, { variant: 'off' });
});

test('flagsmith: a condition on versions is not imported as text', () => {
  const p = fromFlagsmith({
    project: { segments: [{ id: 1, name: 'v', rules: [{ type: 'ALL', conditions: [{ property_: 'version', operator: 'NOT_EQUAL', value: '1.0.0:semver' }], rules: [] }], feature_states: [] }] },
    feature_states: [],
  }, 'production');
  assert.equal(p.segments.length, 0);
});

test('unleash: fields that Unleash fills in are not attributes here, and an empty integer is no 0', () => {
  const p = fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', environment: 'production', name: 'default', constraints: [{ contextName: 'currentTime', operator: 'DATE_AFTER', value: '2027-01-01' }] }],
  });
  assert.equal(p.flags[0].environments.production.enabled, false);
  const f = fromFlagsmith([{ name: 'a', enabled: true, type: 'int', value: '', multivariate: [] }], 'p');
  assert.equal(f.flags[0].environments.p.enabled, false);
});

test('values that would be wrong are refused, not guessed', () => {
  const unleash = (constraint) => fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', environment: 'production', name: 'default', constraints: [constraint] }],
  }).flags[0].environments.production.enabled;
  assert.equal(unleash({ contextName: 'age', operator: 'NUM_GT', value: '' }), false);
  assert.equal(unleash({ contextName: 'now', operator: 'DATE_AFTER', value: '5' }), false);
  assert.equal(unleash({ contextName: 'now', operator: 'DATE_AFTER', value: '2027-01-01T10:00:00' }), false);
  assert.equal(unleash({ contextName: 'now', operator: 'DATE_AFTER', value: '2027-01-01T10:00:00+01:00' }), true);
  const p = fromFlagsmith({
    project: { segments: [{ id: 1, name: 's', rules: [{ type: 'ALL', conditions: [], rules: [{ type: 'ALL', conditions: [{ property_: 'c', operator: 'EQUAL', value: 'SK' }] }, { type: 'ANY', conditions: [] }] }], feature_states: [] }] },
    feature_states: [],
  }, 'production');
  assert.equal(p.segments.length, 0);
});

test('flagsmith: a feature that is switched off for review keeps its type', () => {
  const p = fromFlagsmith({
    project: { segments: [{ id: 1, name: 'beta', rules: [{ type: 'ALL', conditions: [{ property_: 'plan', operator: 'EQUAL', value: 'pro' }], rules: [] }],
      feature_states: [{ feature: { name: 'limit' }, enabled: true, feature_state_value: '10', multivariate_feature_state_values: [], feature_segment: { priority: 0 } }] }] },
    feature_states: [{ feature: { name: 'limit' }, enabled: false, feature_state_value: 10, multivariate_feature_state_values: [] }],
  }, 'production');
  const flag = p.flags[0];
  assert.equal(flag.type, 'number');
  assert.equal(flag.environments.production.enabled, false);
  assert.ok(p.remarks.some((r) => r.level === 'review'));
  const exported = fromFlagsmith([{ name: 'n', enabled: true, type: 'int', value: '7', multivariate: [{ value: 'x' }] }], 'production');
  assert.equal(exported.flags[0].type, 'number');
});

test('a calendar day that does not exist is refused', () => {
  const make = (value) => fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', environment: 'production', name: 'default', constraints: [{ contextName: 'x', operator: 'DATE_BEFORE', value }] }],
  }).flags[0].environments.production.enabled;
  assert.equal(make('2024-02-30'), false);
  assert.equal(make('2024-02-29'), true);
});

test('the same flag twice in a plan is made once', async () => {
  const p = plan();
  p.flags.push(p.flags[0]);
  const { send } = server();
  const outcome = await apply(p, target, { fetch: send });
  assert.deepEqual([outcome.flags.created, outcome.flags.existing, outcome.flags.failed], [['nav'], ['nav'], []]);
});

test('what is switched off for review serves nothing, and keeps no value for people', () => {
  const ld = fromLaunchDarkly([{ key: 'f', variations: [{ value: true }, { value: false }], environments: { production: { on: true, offVariation: null,
    rules: [{ clauses: [{ attribute: 'x', op: 'matches', values: ['.*'] }], variation: 0 }], fallthrough: { variation: 0 } } } }]);
  assert.deepEqual(ld.flags[0].environments.production, { enabled: false, off_variant: null, rules: [], fallthrough: { variant: null } });
  const fs = fromFlagsmith({
    project: { segments: [{ id: 1, name: 'b', rules: [{ type: 'ALL', conditions: [{ property_: 'x', operator: 'REGEX', value: '.*' }], rules: [] }],
      feature_states: [{ feature: { name: 'ui' }, enabled: true, feature_state_value: 'beta', multivariate_feature_state_values: [], feature_segment: { priority: 0 } }] }] },
    feature_states: [{ feature: { name: 'ui' }, enabled: false, feature_state_value: 'beta', multivariate_feature_state_values: [] }],
  }, 'production');
  assert.deepEqual(fs.flags[0].environments.production.fallthrough, { variant: null });
  assert.equal(fs.flags[0].type, 'string');
});

test('days with a zone that do not exist are refused, and numbers are plain decimals', () => {
  const make = (operator, value) => fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', environment: 'production', name: 'default', constraints: [{ contextName: 'x', operator, value, values: [value] }] }],
  }).flags[0].environments.production;
  assert.equal(make('DATE_BEFORE', '2021-02-30T10:00:00+01:00').enabled, false);
  assert.deepEqual(make('NOT_IN', '123').rules[0].conditions[0].values, ['123']);
  assert.deepEqual(make('IN', '0x10').rules[0].conditions[0].values, ['0x10']);
});

test('flagsmith: integers stay numbers, also with options and when they are not usable', () => {
  const p = fromFlagsmith([
    { name: 'multi', enabled: true, type: 'int', value: '10', multivariate: [{ value: '5', percentage_allocation: 10 }] },
    { name: 'broken', enabled: true, type: 'int', value: 'abc', multivariate: [] },
    { name: 'empty', enabled: true, type: 'int', value: '', multivariate: [] },
  ], 'production');
  assert.deepEqual(p.flags.map((f) => f.type), ['number', 'number', 'number']);
  assert.deepEqual(Object.values(p.flags[0].variants).sort(), [10, 5].sort());
  assert.equal(p.flags[1].environments.production.enabled, false);
});

test('whole weights only, and plain decimals', () => {
  const ld = fromLaunchDarkly([{ key: 'f', variations: [{ value: true }, { value: false }], environments: { production: { on: true, offVariation: 1,
    fallthrough: { rollout: { variations: [{ variation: 0, weight: 33333.5 }, { variation: 1, weight: 66666 }] } } } } }]);
  assert.equal(ld.flags[0].environments.production.enabled, false);
  const unleash = fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', environment: 'production', name: 'default', constraints: [{ contextName: 'age', operator: 'NUM_GT', value: '0x10' }] }],
  });
  assert.equal(unleash.flags[0].environments.production.enabled, false);
});

test('flagsmith: an integer without a value stays a number, and shares are added in thousandths', () => {
  const p = fromFlagsmith([
    { name: 'limit', enabled: true, type: 'int', value: null, multivariate: [] },
    { name: 'split', enabled: true, type: 'string', value: 'a', multivariate: [{ value: 'b', percentage_allocation: 33.3 }, { value: 'c', percentage_allocation: 33.3 }, { value: 'd', percentage_allocation: 33.4 }] },
  ], 'production');
  assert.equal(p.flags[0].type, 'number');
  assert.equal(p.flags[1].environments.production.enabled, true);
});

test('unleash: the real export names the strategy strategyName and links segments in a list of its own', () => {
  const p = fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ id: 'abc', featureName: 'f', environment: 'production', strategyName: 'default', parameters: {}, constraints: [] }],
    featureStrategySegments: [{ featureStrategyId: 'abc', segmentId: 3 }],
    segments: [{ id: 3, name: 'Beta', constraints: [{ contextName: 'plan', operator: 'IN', values: ['pro'] }] }],
  });
  const config = p.flags[0].environments.production;
  assert.deepEqual(config.rules[0].conditions, [{ attribute: '', operator: 'in_segment', values: ['beta'] }]);
  assert.deepEqual(config.fallthrough, { variant: 'off' });
});

test('skipped environments take the segments that only they used', async () => {
  const { without } = await import('../dist/plan.js');
  const p = plan();
  p.flags[0].environments.staging = { enabled: true, off_variant: null, rules: [], fallthrough: { variant: null } };
  assert.equal(without(p, ['production']).segments.length, 0);
  assert.equal(without(p, ['staging']).segments.length, 1);
});

test('unleash: hosts are not in the context, and a disabled environment needs no attribution', () => {
  const p = fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'development', enabled: false }, { featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', name: 'applicationHostname', parameters: { hostNames: 'web-1' } }],
  });
  assert.equal(p.flags[0].environments.development.enabled, false);
  assert.deepEqual(p.remarks.filter((r) => r.level === 'review').map((r) => r.environment), ['production']);
  const host = fromUnleash({
    features: [{ name: 'h' }],
    featureEnvironments: [{ featureName: 'h', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'h', environment: 'production', name: 'applicationHostname', parameters: { hostNames: 'web-1' } }],
  });
  assert.equal(host.flags[0].environments.production.enabled, false);
});

test('an environment that nothing is written to is not checked', async () => {
  const { send } = server({ flags: [{ key: 'nav' }], environments: [], approval: [] });
  const outcome = await apply(plan(), target, { fetch: send });
  assert.deepEqual(outcome.flags.existing, ['nav']);
});

test('launchdarkly: an environment that is off without an off variation serves nothing', () => {
  const p = fromLaunchDarkly([{ key: 'f', variations: [{ value: true }, { value: false }], environments: { production: { on: false, offVariation: null } } }]);
  assert.deepEqual(p.flags[0].environments.production.fallthrough, { variant: null });
});

test('flagsmith: the control may be one of the options', () => {
  const p = fromFlagsmith([{ name: 's', enabled: true, type: 'string', value: 'a', multivariate: [{ value: 'a', percentage_allocation: 30 }, { value: 'b', percentage_allocation: 70 }] }], 'production');
  const split = p.flags[0].environments.production.fallthrough.split;
  assert.deepEqual(split.map((s) => s.variant).sort(), ['a', 'b']);
});

test('unleash dependencies and flagsmith identities are not lost without a word', () => {
  const u = fromUnleash({
    features: [{ name: 'child' }],
    featureEnvironments: [{ featureName: 'child', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'child', environment: 'production', name: 'default' }],
    dependencies: [{ parent: 'parent', child: 'child' }],
  });
  assert.equal(u.flags[0].environments.production.enabled, false);
  const f = fromFlagsmith({
    feature_states: [{ feature: { name: 'beta-ui' }, enabled: true, feature_state_value: null, multivariate_feature_state_values: [] }],
    identity_overrides: [{ identifier: 'vip', identity_features: [{ feature: { name: 'beta-ui' }, enabled: false }] }],
  }, 'production');
  assert.equal(f.flags[0].environments.production.enabled, false);
});

test('launchdarkly: a negated comparison with several values has no equivalent, and fractions of a percent round', () => {
  const make = (negate, values) => fromLaunchDarkly([{ key: 'f', variations: [{ value: true }, { value: false }], environments: { production: { on: true, offVariation: 1,
    rules: [{ clauses: [{ attribute: 'age', op: 'greaterThan', values, negate }], variation: 0 }], fallthrough: { variation: 1 } } } }]).flags[0].environments.production;
  assert.equal(make(true, [5, 10]).enabled, false);
  assert.equal(make(true, [5]).enabled, true);
  assert.equal(make(false, [5, 10]).enabled, true);
  const u = fromUnleash({
    features: [{ name: 'f' }],
    featureEnvironments: [{ featureName: 'f', environment: 'production', enabled: true }],
    featureStrategies: [{ featureName: 'f', environment: 'production', name: 'flexibleRollout', parameters: { rollout: '33.3335', stickiness: 'default' } }],
  });
  assert.equal(u.flags[0].environments.production.enabled, true);
  const total = u.flags[0].environments.production.fallthrough.split ?? u.flags[0].environments.production.rules[0].serve.split;
  assert.equal(total.reduce((s, p) => s + p.weight, 0), 100000);
});
