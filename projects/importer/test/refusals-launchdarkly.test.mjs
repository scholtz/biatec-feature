// What LaunchDarkly can say and this importer cannot: switched off and marked REVIEW, or left out.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fromLaunchDarkly } from '../dist/index.js';

const OFF = { enabled: false, off_variant: 'off', rules: [], fallthrough: { variant: 'off' } };
const booleans = [{ value: true }, { value: false }];
const on = (extra = {}) => ({ on: true, offVariation: 1, fallthrough: { variation: 1 }, ...extra });
const flagWith = (config, extra = {}) => ({ key: 'f', variations: booleans, environments: { production: config }, ...extra });
const convert = (config) => fromLaunchDarkly([flagWith(config)]);
const ruled = (clause, serve = { variation: 0 }) => on({ rules: [{ clauses: [clause], ...serve }] });
const email = { attribute: 'email', op: 'in', values: ['a@x.com'] };
const rollout = (variations, extra = {}) => ({ rollout: { variations, ...extra } });
const half = [{ variation: 0, weight: 50_000 }, { variation: 1, weight: 50_000 }];

function switchedOff(config, message, expected = OFF) {
  const plan = convert(config);
  assert.deepEqual(plan.flags[0].environments.production, expected, String(message));
  const review = plan.remarks.filter((r) => r.level === 'review');
  assert.equal(review.length, 1, String(message));
  assert.deepEqual([review[0].flag, review[0].environment], ['f', 'production']);
  assert.match(review[0].message, /^Switched off: /);
  assert.match(review[0].message, message);
}

test('clauses that have no equivalent switch the environment off', () => {
  const cases = [
    ['text', /a clause is not an object/],
    [{ ...email, contextKind: 'device' }, /context kind 'device'/],
    [{ ...email, op: 'matches' }, /operator 'matches' has no equivalent/],
    [{ ...email, values: [] }, /a clause has no values/],
    [{ op: 'segmentMatch', values: ['nowhere'] }, /segment that is not in the files/],
    [{ op: 'in', values: ['x'] }, /a clause has no attribute/],
    [{ attribute: 'age', op: 'greaterThan', values: ['18'] }, /'age' compares with something that is not a number/],
    [{ attribute: 'email', op: 'endsWith', values: [5] }, /'email' has values that are not text/],
    [{ attribute: 'when', op: 'before', values: ['soon'] }, /is not a date/],
    [{ ...email, op: 'endsWith', negate: true }, /a negated 'endsWith' has no equivalent/],
    [{ ...email, op: 'startsWith', negate: true }, /a negated 'startsWith' has no equivalent/],
    [{ attribute: 'age', op: 'before', values: [0], negate: true }, /a negated 'before' has no equivalent/],
    [{ attribute: 'age', op: 'lessThan', values: [1, 2], negate: true }, /has several values/],
  ];
  for (const [clause, message] of cases) switchedOff(ruled(clause), message);
});

test('rules, rollouts and targets that cannot be read switch the environment off', () => {
  const cases = [
    [on({ rules: ['text'] }), /a rule is not an object/],
    [on({ rules: [{ clauses: [], variation: 0 }] }), /a rule has no clauses/],
    [on({ fallthrough: undefined }), /does not say what to serve/],
    [on({ fallthrough: {} }), /neither a variation nor a rollout/],
    [on({ fallthrough: { variation: 7 } }), /variation 7 does not exist/],
    [on({ fallthrough: rollout(half, { contextKind: 'org' }) }), /rollout is by the context kind 'org'/],
    [on({ fallthrough: rollout([{ variation: 0 }]) }), /a rollout is not readable/],
    [on({ fallthrough: rollout([{ variation: 9, weight: 1 }]) }), /variation 9 does not exist/],
    [on({ fallthrough: rollout([{ variation: 0, weight: -1 }]) }), /not a whole number/],
    [on({ fallthrough: rollout([]) }), /weights of a rollout are not usable/],
    [on({ fallthrough: rollout([{ variation: 0, weight: 0 }]) }), /weights of a rollout are not usable/],
    [on({ fallthrough: rollout([{ variation: 0, weight: 100_001 }]) }), /weights of a rollout are not usable/],
    [on({ fallthrough: rollout(half, { bucketBy: 'org' }) }), /default rule rolls out by the attribute 'org'/],
    [on({ targets: [{ contextKind: 'device', values: ['d1'], variation: 0 }] }), /individual targets of the context kind 'device'/],
    [on({ contextTargets: [{ contextKind: 'org', values: ['o1'], variation: 0 }] }), /individual targets of the context kind 'org'/],
    [on({ targets: [{ values: ['u1'] }] }), /individual target has no variation/],
  ];
  for (const [config, message] of cases) switchedOff(config, message);
});

test('an off variation that does not exist leaves applications with their own default', () => {
  switchedOff(on({ offVariation: 5, prerequisites: [{ key: 'p' }] }), /prerequisites/, { enabled: false, off_variant: null, rules: [], fallthrough: { variant: null } });
});

test('operators, dates and negations that do carry over', () => {
  const conditions = (clause) => convert(ruled(clause)).flags[0].environments.production.rules[0].conditions;
  assert.deepEqual(conditions({ attribute: 'key', op: 'in', values: ['u'] }), [{ attribute: 'targetingKey', operator: 'one_of', values: ['u'] }]);
  assert.deepEqual(conditions({ attribute: 'when', op: 'after', values: [0] })[0].values, ['1970-01-01T00:00:00.000Z']);
  assert.deepEqual(conditions({ attribute: 'v', op: 'semVerEqual', values: ['1.0.0'] })[0].operator, 'semver_equal');
  const negated = {
    greaterThan: ['less_or_equal', 1], greaterThanOrEqual: ['less_than', 1], lessThan: ['greater_or_equal', 1], lessThanOrEqual: ['greater_than', 1],
    semVerLessThan: ['semver_greater_or_equal', '1.0.0'], semVerGreaterThan: ['semver_less_or_equal', '1.0.0'],
  };
  for (const [op, [operator, value]] of Object.entries(negated)) {
    assert.deepEqual(conditions({ attribute: 'a', op, values: [value], negate: true }), [{ attribute: 'a', operator, values: [value] }], op);
  }
  // None of several, and the attribute has to be there.
  assert.deepEqual(conditions({ attribute: 'a', op: 'contains', values: ['x', 'y'], negate: true }).map((c) => c.operator), ['not_contains', 'exists']);
});

test('a rollout gives what is missing to the last variation, and an experiment is a warning', () => {
  const short = [{ variation: 0, weight: 10_000 }, { variation: 1, weight: 20_000 }];
  const plan = convert(on({ fallthrough: rollout(short, { kind: 'experiment', bucketBy: 'key' }) }));
  assert.deepEqual(plan.flags[0].environments.production.fallthrough, { split: [{ variant: 'on', weight: 10_000 }, { variant: 'off', weight: 90_000 }] });
  const warning = plan.remarks.find((r) => r.level === 'warning');
  assert.deepEqual([warning.flag, warning.environment], ['f', 'production']);
  assert.match(warning.message, /experiment/);
});

test('people without the attribute of a rollout get the first variation that has a weight', () => {
  const weights = [{ variation: 0, weight: 0 }, { variation: 1, weight: 100_000 }];
  const rules = convert(ruled(email, rollout(weights, { bucketBy: 'org' }))).flags[0].environments.production.rules;
  assert.deepEqual(rules.map((r) => [r.name, r.serve.variant ?? 'split']), [['rule 1 (without org)', 'off'], ['rule 1', 'split']]);
});

test('targets without members are no rules, and what an off environment has is noted', () => {
  const plan = convert(on({ targets: ['text', { values: [], variation: 0 }] }));
  assert.deepEqual(plan.flags[0].environments.production.rules, []);
  const off = convert({ on: false, offVariation: 1, targets: [{ values: ['u'], variation: 0 }] });
  assert.deepEqual(off.flags[0].environments.production, OFF);
  assert.ok(off.remarks.some((r) => r.level === 'info' && r.environment === 'production' && /targets and rules are not imported/.test(r.message)));
});

test('what cannot be a flag is skipped, with the reason', () => {
  const plan = fromLaunchDarkly([
    'text',
    flagWith(on(), { key: 'bad key' }),
    flagWith(on(), { key: 'gone', archived: true }),
    { key: 'empty', variations: [] },
    { key: 'nulls', variations: [{ value: null }] },
    { key: 'odd', variations: ['x'] },
    { key: 'bare', variations: booleans },
    flagWith('text', { key: 'noconfig' }),
  ]);
  assert.deepEqual(plan.flags.map((f) => f.key), ['bare', 'noconfig']);
  assert.deepEqual(plan.remarks.filter((r) => r.level === 'skipped').map((r) => r.flag), ['bad key', 'gone', 'empty', 'nulls', 'odd']);
  assert.match(plan.remarks.find((r) => r.flag === 'empty').message, /no variations/);
  assert.match(plan.remarks.find((r) => r.flag === 'bare' && r.level === 'review').message, /no environments/);
  assert.deepEqual(plan.flags[1].environments, {});
});

test('the description, the kind, the tags and the names of variations', () => {
  const tags = [1, ...Array.from({ length: 25 }, (_, i) => `t${i}`)];
  const [flag] = fromLaunchDarkly({
    key: 'single', name: 'Only a name', temporary: true, tags,
    variations: [{ value: 'a', name: 'Same' }, { value: 'b', name: 'Same' }, { value: 'c', name: 'on' }],
  }).flags;
  assert.deepEqual([flag.description, flag.kind, flag.tags.length, flag.tags[0]], ['Only a name', 'release', 20, 't0']);
  assert.deepEqual(flag.variants, { same: 'a', 'same-2': 'b', 'on-2': 'c' });
});

test('what is not flags is refused', () => {
  for (const input of ['x', null, { key: 'f' }, {}]) assert.throws(() => fromLaunchDarkly(input), /not flags of LaunchDarkly/);
});

test('segments that cannot mean the same are skipped, and flags that use them are switched off', () => {
  const clause = { attribute: 'plan', op: 'in', values: ['pro'] };
  const negated = { ...clause, negate: true };
  const cases = [
    [{ key: '___' }, /key is not possible/],
    [{ key: 's', excludedContexts: [{ values: ['x'] }] }, /excludes members/],
    [{ key: 's', includedContexts: [{ contextKind: 'org', values: ['o'] }] }, /other context kinds/],
    [{ key: 's', rules: [{ clauses: [clause], weight: 50_000 }] }, /only a share/],
    [{ key: 's', included: ['u'], rules: [{ clauses: [clause, clause] }] }, /several clauses/],
    [{ key: 's' }, /no members and no rules/],
    [{ key: 's', included: ['u'], rules: [{ clauses: [negated] }] }, /alternatives with a negated condition/],
  ];
  for (const [segment, message] of cases) {
    const plan = fromLaunchDarkly({ flags: [flagWith(ruled({ op: 'segmentMatch', values: [segment.key] }))], segments: ['text', segment] });
    assert.deepEqual(plan.segments, [], String(message));
    const skipped = plan.remarks.filter((r) => r.level === 'skipped');
    assert.equal(skipped.length, 1);
    assert.match(skipped[0].message, message);
    assert.deepEqual(plan.flags[0].environments.production, OFF);
  }
});

test('members and rules of a segment', () => {
  const clause = (attribute) => ({ attribute, op: 'in', values: ['x'] });
  const plan = fromLaunchDarkly({
    flags: [],
    segments: [
      { key: 'members', includedContexts: [{ contextKind: 'user', values: ['u2'] }, { contextKind: 'org', values: [] }, 'text'], included: ['u1'], rules: [{ clauses: [clause('a')], weight: 100_000 }] },
      { key: 'both', rules: [{ clauses: [clause('a'), clause('b')] }] },
    ],
  });
  assert.deepEqual(plan.segments.map((s) => [s.key, s.rule.match]), [['members', 'any'], ['both', 'all']]);
  assert.deepEqual(plan.segments[0].rule.conditions[0], { attribute: 'targetingKey', operator: 'one_of', values: ['u1', 'u2'] });
  assert.deepEqual(plan.remarks, []);
});
