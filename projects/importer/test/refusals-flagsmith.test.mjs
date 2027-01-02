// What Flagsmith can say and this importer cannot: switched off and marked REVIEW, or left out.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { fromFlagsmith } from '../dist/index.js';

const equal = (property_, value = 'x') => ({ operator: 'EQUAL', property_, value });
const all = (conditions, rules = []) => ({ type: 'ALL', conditions, rules });
const feature = (name, extra = {}) => ({ feature: { name }, enabled: true, feature_state_value: null, ...extra });
const override = (name, extra = {}, priority = 0) => ({ ...feature(name, extra), feature_segment: { priority } });
const documentOf = (segments, states, extra = {}) => fromFlagsmith({ project: { segments }, feature_states: states, ...extra }, 'production');
const production = (plan, key = 'f') => plan.flags.find((f) => f.key === key).environments.production;
const DISABLED = { enabled: false, off_variant: 'off', rules: [], fallthrough: { variant: 'off' } };

function segmentSkipped(rules, message) {
  const plan = documentOf([{ id: 1, name: 's', rules, feature_states: ['text', override('f')] }], [feature('f')]);
  assert.deepEqual(plan.segments, [], String(message));
  const skipped = plan.remarks.filter((r) => r.level === 'skipped');
  assert.equal(skipped.length, 1);
  assert.match(skipped[0].message, message);
  assert.deepEqual(production(plan), DISABLED, 'a feature that the segment overrides is not served to everybody');
  assert.ok(plan.remarks.some((r) => r.level === 'review' && r.flag === 'f' && /segment that it depends on/.test(r.message)));
}

test('conditions that have no equivalent skip the segment', () => {
  const cases = [
    ['text', /a condition is not an object/],
    [{ operator: 'PERCENTAGE_SPLIT', value: '10' }, /share of the users/],
    [{ operator: 'REGEX', property_: 'a', value: '.' }, /REGEX has no equivalent/],
    [{ operator: 'MODULO', property_: 'a', value: '2|0' }, /MODULO has no equivalent/],
    [{ operator: 'EQUAL', value: 'x' }, /no property/],
    [equal('v', '1.0.0:semver'), /compared as a version/],
    [{ operator: 'IN', property_: 'v', value: '1.0.0:semver' }, /compared as a version/],
    [{ operator: 'SOUNDS_LIKE', property_: 'a', value: 'x' }, /SOUNDS_LIKE has no equivalent/],
    [{ property_: 'a', value: 'x' }, /\(none\) has no equivalent/],
    [{ operator: 'GREATER_THAN', property_: 'a', value: 'many' }, /'many' is not a number/],
    [{ operator: 'LESS_THAN_INCLUSIVE', property_: 'a', value: null }, /'' is not a number/],
    [{ operator: 'IN', property_: 'a', value: '[x' }, /not readable/],
  ];
  for (const [condition, message] of cases) segmentSkipped([all([condition])], message);
});

test('trees of rules that are no single level skip the segment', () => {
  const any = (...conditions) => ({ type: 'ANY', conditions });
  const cases = [
    [[{ type: 'ANY', conditions: [equal('a')] }], /top rule of type ANY/],
    [[{ conditions: [equal('a')] }], /top rule of type \(none\)/],
    [[all([], ['text'])], /a rule is not an object/],
    [[all([], [{ type: 'ALL', rules: [all([equal('a')])] }])], /nested deeper than two levels/],
    [[all([], [{ type: 'NONE', conditions: [equal('a')] }])], /rule of type NONE/],
    [[all([], [{ conditions: [equal('a')] }])], /rule of type \(none\)/],
    [[all([], [any()])], /empty rule of alternatives/],
    [[all([], [all([])])], /no conditions/],
    [[all([equal('c')], [any(equal('a'), equal('b'))])], /combines alternatives/],
    [[all([], [any({ ...equal('a'), operator: 'NOT_EQUAL' }, equal('b'))])], /alternatives with a negated condition/],
  ];
  for (const [rules, message] of cases) segmentSkipped(rules, message);
});

test('the operators that do carry over', () => {
  const c = (operator, value) => ({ operator, property: 'a', value });
  const plan = documentOf([{ name: 'n', rules: [all([
    c('IN', 'x, y'), c('IN', '[1,"z"]'), c('IS_SET'), c('IS_NOT_SET', null), c('CONTAINS', 'q'), c('GREATER_THAN_INCLUSIVE', 2), c('NOT_CONTAINS', 'w'),
  ])] }], []);
  assert.deepEqual(plan.segments[0].rule.conditions.map((x) => [x.operator, x.values]), [
    ['one_of', ['x', 'y']], ['one_of', ['1', 'z']], ['exists', []], ['not_exists', []], ['contains', ['q']], ['greater_or_equal', [2]], ['not_contains', ['w']],
    // A negated condition holds only for people who have the attribute.
    ['exists', []],
  ]);
});

test('a segment without a name gets one from its id, and what is no segment is ignored', () => {
  const plan = documentOf(['text', { id: 9, rules: [all([equal('a')])] }, { rules: [all([equal('a')])] }], []);
  assert.deepEqual(plan.segments.map((s) => s.key), ['segment-9', 'segment-2']);
  assert.deepEqual(plan.remarks, []);
  assert.deepEqual(fromFlagsmith({ feature_states: [] }, 'p').segments, []);
});

const segment = (id, name, states) => ({ id, name, rules: [all([equal('a')])], feature_states: states });

test('overrides of an on and off feature are rules in the order of their priority', () => {
  const plan = documentOf(
    [segment(1, 'late', [override('f', { enabled: false }, 2)]), segment(2, 'early', [override('f', {}, 1)])],
    [feature('f', { enabled: false })],
  );
  const config = production(plan);
  assert.deepEqual(config.rules.map((r) => [r.conditions[0].values[0], r.serve.variant]), [['early', 'on'], ['late', 'off']]);
  assert.deepEqual([config.enabled, config.fallthrough], [true, { variant: 'off' }]);
});

test('a value per segment is a rule, and a value that is on for one and off for another is review', () => {
  const plan = documentOf([segment(1, 's', [override('f', { feature_state_value: 'gold' }), override('g', { enabled: false, feature_state_value: 'x' }), override('h', { feature_state_value: 'x' })])], [
    feature('f', { feature_state_value: 'plain' }),
    feature('g', { feature_state_value: 'plain' }),
    feature('h', { enabled: false, feature_state_value: 'plain' }),
  ]);
  assert.deepEqual(production(plan).rules[0].serve, { variant: 'gold' });
  for (const [key, message] of [['g', /it is off for the segment 's' and on otherwise/], ['h', /it is on for the segment 's' and off otherwise/]]) {
    assert.deepEqual(production(plan, key), { enabled: false, off_variant: null, rules: [], fallthrough: { variant: null } });
    assert.ok(plan.remarks.some((r) => r.level === 'review' && r.flag === key && r.environment === 'production' && message.test(r.message)), key);
  }
});

test('shares that cannot be kept switch the feature off', () => {
  const option = (percentage_allocation, value = 'b') => ({ percentage_allocation, multivariate_feature_option: value === null ? {} : { value } });
  const cases = [
    [[option(60), option(60, 'c')], /add up to more than 100/],
    [[option('half')], /share of a multivariate feature is not a number/],
    [[option(-1)], /share of a multivariate feature is not a number/],
    [[option(10, null)], /has no value/],
    [[{ percentage_allocation: 10 }], /has no value/],
  ];
  for (const [multivariate_feature_state_values, message] of cases) {
    const plan = documentOf([], [feature('f', { feature_state_value: 'a', multivariate_feature_state_values })]);
    assert.equal(production(plan).enabled, false, String(message));
    assert.match(plan.remarks.find((r) => r.level === 'review').message, message);
  }
  const text = documentOf([], [feature('f', { feature_state_value: 'a', multivariate_feature_state_values: [{ percentage_allocation: 40, multivariate_feature_option: { string_value: 'b' } }] })]);
  assert.deepEqual(production(text).fallthrough.split, [{ variant: 'a', weight: 60_000 }, { variant: 'b', weight: 40_000 }]);
});

test('a feature that identities override is switched off, however the export names it', () => {
  const plan = documentOf([], [feature('f'), feature('g')], {
    identity_overrides: ['text', { identity_features: ['text', { feature_name: 'f' }, {}] }],
  });
  assert.deepEqual(production(plan), DISABLED);
  assert.match(plan.remarks.find((r) => r.level === 'review').message, /identity/);
  assert.equal(production(plan, 'g').enabled, true);
});

test('what cannot be a flag is skipped', () => {
  const plan = documentOf([], ['text', { enabled: true }, feature('bad name')]);
  assert.deepEqual(plan.flags, []);
  assert.deepEqual(plan.remarks.map((r) => [r.level, r.flag]), [['skipped', 'bad name']]);
  const list = fromFlagsmith(['text', { name: 'bad name' }, {}], 'p');
  assert.deepEqual([list.flags.length, list.remarks.map((r) => [r.level, r.flag])], [0, [['skipped', 'bad name'], ['skipped', '']]]);
  for (const input of ['x', null, { feature_states: 'x' }]) assert.throws(() => fromFlagsmith(input, 'p'), /not an export of Flagsmith/);
});

test('the export: values that are not usable switch the feature off and keep its type', () => {
  const cases = [
    [{ type: 'int', value: Infinity }, /'Infinity' is not a number/, 'number'],
    [{ type: 'string', value: 'a', multivariate: [{ percentage_allocation: 10 }] }, /has no value/, 'string'],
    [{ type: 'unicode', value: true, multivariate: [{ value: 'b' }] }, /not a number/, 'string'],
  ];
  for (const [raw, message, type] of cases) {
    const plan = fromFlagsmith([{ name: 'f', enabled: true, ...raw }], 'production');
    assert.equal(plan.flags[0].type, type, String(message));
    assert.equal(production(plan).enabled, false);
    assert.match(plan.remarks.find((r) => r.level === 'review').message, message);
  }
  const number = fromFlagsmith([{ name: 'f', enabled: true, type: 'int', value: 5 }], 'production');
  assert.deepEqual(number.flags[0].variants, { 5: 5 });
});

test('values that would have one name get their own, and numbers stay numbers', () => {
  const text = fromFlagsmith([{ name: 'f', enabled: true, value: 'A', multivariate: [{ value: 'a', percentage_allocation: 50 }] }], 'p');
  assert.deepEqual([Object.keys(text.flags[0].variants).sort(), Object.values(text.flags[0].variants).sort()], [['a', 'a-2'], ['A', 'a']]);
  const numbers = fromFlagsmith([{ name: 'f', enabled: true, type: 'int', value: 1, multivariate: [{ value: '2', percentage_allocation: 25 }] }], 'p');
  assert.deepEqual([numbers.flags[0].type, Object.values(numbers.flags[0].variants)], ['number', [1, 2]]);
});

test('an override that does not name its feature or its priority changes nothing else', () => {
  const plan = documentOf([segment(1, 's', [{ enabled: false }, { ...feature('f'), enabled: false }])], [feature('f')]);
  assert.deepEqual(production(plan).rules.map((r) => r.serve), [{ variant: 'off' }]);
  assert.deepEqual(production(plan).fallthrough, { variant: 'on' });
});

// The type of a flag cannot be changed afterwards. Without a value of its own, the type of a feature is
// in its options.
test('a feature with options and no value keeps its type when it is switched off for review', () => {
  for (const value of [null, 5]) {
    // The option has no share, so the feature is switched off. With one, it is imported as text.
    const plan = fromFlagsmith([{ name: 'f', enabled: true, type: 'string', value, multivariate: [{ value: 'b' }] }], 'production');
    assert.equal(plan.flags[0].type, 'string', String(value));
  }
});

test('a feature switched off for review is typed as when it is imported', () => {
  // Without a value of its own, the empty one is a variant next to the numbers, so it is text.
  const feature = { name: 'f', enabled: true, type: 'unicode', value: null };
  const imported = fromFlagsmith([{ ...feature, multivariate: [{ value: 5, percentage_allocation: 50 }] }], 'production');
  const switchedOff = fromFlagsmith([{ ...feature, multivariate: [{ value: 5 }] }], 'production');
  assert.equal(imported.flags[0].type, 'string');
  assert.equal(switchedOff.flags[0].type, 'string');
});

test('an option that is the empty text keeps a switched-off flag one of texts', () => {
  const plan = fromFlagsmith([{ name: 'f', enabled: true, type: 'unicode', value: 5, multivariate: [{ value: '' }] }], 'production');
  assert.equal(plan.flags[0].type, 'string');
});
