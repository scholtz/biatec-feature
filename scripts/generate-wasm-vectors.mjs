// Writes projects/engine-wasm/tests/vectors.json, which the host in every language runs (docs/ENGINE-WASM.md).
// The cases for reasons and bucketing come from the vectors of the engine. The expected answers of the
// others are written here by hand. With --check nothing is written, and an outdated file is an error.
import { readFileSync, writeFileSync } from 'node:fs';

const root = new URL('../', import.meta.url);
const read = (path) => JSON.parse(readFileSync(new URL(path, root), 'utf8'));

const on = { state: 'ENABLED', variants: { y: 'y', n: 'n' }, defaultVariant: 'n' };
/** A flag that answers "y" when the rule holds, and "n" when not. */
const when = (rule) => ({ ...on, targeting: { if: [rule, 'y', 'n'] } });
const ask = (flag, context, expect, type = 'string') => ({ evaluate: { flag, type, context, now: 1700000000 }, expect });
const answer = (value, variant, reason, flagMetadata = {}) => ({ value, variant, reason, flagMetadata });
const held = (holds) => answer(holds ? 'y' : 'n', holds ? 'y' : 'n', 'TARGETING_MATCH');
const failed = (errorCode) => ({ reason: 'ERROR', errorCode, flagMetadata: {} });
const load = (definition, changed, invalid = [], metadata = {}) => ({ load: definition, expect: { changed, invalid, metadata } });
/** One load, then questions. */
const suite = (name, flags, cases, extra = {}) => ({
  name,
  steps: [load({ ...extra, flags }, Object.keys(flags).sort(), [], extra.metadata ?? {}), ...cases],
});

const suites = [];

const reasons = read('projects/engine/tests/reasons-vectors.json');
suites.push(
  suite(
    'reasons',
    reasons.definition.flags,
    reasons.cases.map(({ flag, context, expect }) => ({
      evaluate: { flag, context, now: 0 },
      // An answer without a value has no member for it.
      expect: { ...Object.fromEntries(Object.entries(expect).filter(([, v]) => v !== null)), flagMetadata: {} },
    })),
    { $evaluators: reasons.definition.$evaluators },
  ),
);

const bucketing = read('projects/engine/tests/bucketing-vectors.json');
suites.push(
  suite(
    'bucketing',
    bucketing.definition.flags,
    bucketing.vectors.map(([flag, unit, variant]) => // "none" is the default variant, no bucket: the rule could not be applied, without a bucketing value for example.
    ask(flag, { targetingKey: unit, unit }, answer(variant, variant, variant === 'none' ? 'DEFAULT' : 'SPLIT'))),
  ),
);

const versions = [
  ['eq', '=', '1.2.3', [['1.2.3', true], ['v1.2.3', true], ['V1.2.3', true], ['1.2.3+build', true], ['1.2.4', false]]],
  ['partial', '=', '1.2', [['1.2.0', true], ['1.2', true], ['v1.2', true], ['1.2.1', false]]],
  ['newer', '>', '1.2.3-alpha', [['1.2.3', true], ['1.2.3-alpha.1', true], ['1.2.3-beta', true], ['1.2.3-alpha', false]]],
  ['caret', '^', '1.0.0', [['1.9.9', true], ['2.0.0', false]]],
  ['tilde', '~', '1.2.0', [['1.2.9', true], ['1.3.0', false]]],
];
for (const [name, operator, target, cases] of versions) {
  suites.push(
    suite(
      `sem_ver ${name}`,
      { f: when({ sem_ver: [{ var: 'v' }, operator, target] }) },
      cases.map(([v, holds]) => ask('f', { v }, held(holds))),
    ),
  );
}
// Something that is no version gives null, and null as the answer of the targeting means the default variant.
suites.push(
  suite(
    'sem_ver without a version',
    { f: { state: 'ENABLED', variants: { true: 'T', false: 'F', d: 'D' }, defaultVariant: 'd', targeting: { sem_ver: [{ var: 'v' }, '=', '1.0.0'] } } },
    [
      ask('f', { v: '1.0.0' }, answer('T', 'true', 'TARGETING_MATCH')),
      ask('f', { v: '2.0.0' }, answer('F', 'false', 'TARGETING_MATCH')),
      ...['abc', '', null, true].map((v) => ask('f', { v }, answer('D', 'd', 'DEFAULT'))),
    ],
  ),
);

const affix = (operator) => ({ state: 'ENABLED', variants: { true: 'T', false: 'F', d: 'D' }, defaultVariant: 'd', targeting: { [operator]: [{ var: 's' }, 'ab'] } });
suites.push(
  suite('starts_with and ends_with', { starts: affix('starts_with'), ends: affix('ends_with') }, [
    ask('starts', { s: 'abc' }, answer('T', 'true', 'TARGETING_MATCH')),
    ask('starts', { s: 'Abc' }, answer('F', 'false', 'TARGETING_MATCH')),
    ask('starts', { s: 'xab' }, answer('F', 'false', 'TARGETING_MATCH')),
    ask('ends', { s: 'xab' }, answer('T', 'true', 'TARGETING_MATCH')),
    ...[1, null, true, ['ab'], { ab: 1 }].map((s) => ask('starts', { s }, answer('D', 'd', 'DEFAULT'))),
    ask('ends', {}, answer('D', 'd', 'DEFAULT')),
  ]),
);

const rules = {
  loose: { '==': [{ var: 'x' }, 1] },
  strict: { '===': [{ var: 'x' }, 1] },
  null: { '==': [{ var: 'x' }, null] },
  zero: { '==': [{ var: 'x' }, 0] },
  less: { '<': [{ var: 'x' }, 2] },
  in: { in: [{ var: 'x' }, [1, 'b', true]] },
  truthy: { '!!': [{ var: 'x' }] },
  cat: { '==': [{ cat: ['v', { var: 'x' }] }, 'v1'] },
};
const coercions = [
  ['loose', 1, true], ['loose', '1', true], ['loose', 1.5, false], ['loose', true, true],
  ['strict', 1, true], ['strict', '1', false], ['strict', true, false],
  ['null', null, true], ['null', 0, false], ['null', '', false],
  ['zero', 0, true], ['zero', '', true], ['zero', false, true], ['zero', null, false],
  ['less', '1', true], ['less', null, true], ['less', 'abc', false],
  ['in', 1, true], ['in', '1', false], ['in', true, true],
  ['truthy', '0', true], ['truthy', '', false], ['truthy', [], false], ['truthy', {}, true], ['truthy', 0, false],
  ['cat', 1, true], ['cat', '1', true], ['cat', true, false],
];
suites.push(
  suite(
    'coercions',
    Object.fromEntries(Object.entries(rules).map(([name, rule]) => [name, when(rule)])),
    coercions.map(([flag, x, holds]) => ask(flag, { x }, held(holds))),
  ),
);

// Where evaluators differ and the specifications say nothing, the engine of the edge is the reference.
suites.push(
  suite(
    'attribute names with dots, and a null weight',
    {
      dotted: when({ '==': [{ var: 'a.b' }, 1] }),
      nullWeight: { state: 'ENABLED', variants: { a: 'A', b: 'B' }, defaultVariant: 'b', targeting: { fractional: [['a', null], ['b', 0]] } },
    },
    [
      ask('dotted', { a: { b: 1 } }, held(true)),
      ask('dotted', { 'a.b': 1 }, held(true)),
      ask('dotted', { 'a.b': 2, a: { b: 1 } }, held(false)),
      // A null weight is a weight of 1, as in flagd.
      ask('nullWeight', { targetingKey: 'u' }, answer('A', 'a', 'SPLIT')),
    ],
  ),
);

const variants = { a: 'A' };
suites.push(
  suite(
    'states',
    {
      disabled: { state: 'DISABLED', variants, defaultVariant: 'a' },
      disabledWithoutDefault: { state: 'DISABLED', variants },
      disabledNullDefault: { state: 'DISABLED', variants, defaultVariant: null, targeting: { if: [true, 'a'] } },
      noDefault: { state: 'ENABLED', variants, defaultVariant: null },
      noDefaultRule: { state: 'ENABLED', variants, targeting: { if: [{ var: 'x' }, 'a', null] } },
      emptyTargeting: { state: 'ENABLED', variants, defaultVariant: 'a', targeting: {} },
      unknownVariant: { state: 'ENABLED', variants, defaultVariant: 'a', targeting: { if: [true, 'z'] } },
    },
    [
      ask('disabled', {}, { reason: 'DISABLED', flagMetadata: {} }),
      ask('disabledWithoutDefault', {}, { reason: 'DISABLED', flagMetadata: {} }),
      ask('disabledNullDefault', {}, { reason: 'DISABLED', flagMetadata: {} }),
      // No value to check the type of.
      ask('disabled', {}, { reason: 'DISABLED', flagMetadata: {} }, 'boolean'),
      ask('noDefault', {}, { reason: 'DEFAULT', flagMetadata: {} }),
      ask('noDefaultRule', { x: false }, { reason: 'DEFAULT', flagMetadata: {} }),
      ask('noDefaultRule', { x: true }, answer('A', 'a', 'TARGETING_MATCH')),
      ask('emptyTargeting', {}, answer('A', 'a', 'STATIC')),
      ask('unknownVariant', {}, failed('GENERAL')),
      ask('missing', {}, failed('FLAG_NOT_FOUND')),
      ask('disabled', 'text', failed('INVALID_CONTEXT')),
      ask('emptyTargeting', null, answer('A', 'a', 'STATIC')),
    ],
  ),
);

const typed = (value) => ({ state: 'ENABLED', variants: { v: value }, defaultVariant: 'v' });
const values = { boolean: true, string: 's', integer: 3, float: 1.5, object: { a: [1] }, list: [1, 'a'] };
const accepts = {
  any: Object.keys(values),
  boolean: ['boolean'],
  string: ['string'],
  number: ['integer', 'float'],
  integer: ['integer'],
  float: ['integer', 'float'],
  object: ['object'],
};
suites.push(
  suite(
    'types',
    Object.fromEntries(Object.entries(values).map(([name, value]) => [name, typed(value)])),
    Object.entries(accepts).flatMap(([type, flags]) =>
      Object.entries(values).map(([flag, value]) => ask(flag, {}, flags.includes(flag) ? answer(value, 'v', 'STATIC') : failed('TYPE_MISMATCH'), type)),
    ),
  ),
);

// A whole number that is written with a point is an integer too. `JSON.stringify` cannot write that.
suites.push({
  name: 'a whole number with a point',
  steps: [
    { loadText: '{"flags":{"f":{"state":"ENABLED","variants":{"v":3.0},"defaultVariant":"v"}}}', expect: { changed: ['f'], invalid: [], metadata: {} } },
    ask('f', {}, answer(3, 'v', 'STATIC'), 'integer'),
    ask('f', {}, answer(3, 'v', 'STATIC'), 'float'),
  ],
});

// Whole numbers of the context are integers, however they are written, as on the edge.
const text = (flag, x, expect) => ({ evaluateText: `{"flag":"${flag}","context":{"x":${x}},"now":0}`, expect });
const named = { state: 'ENABLED', variants: { 1: 'one', 2.5: 'more' }, targeting: { var: 'x' } };
const listed = { state: 'ENABLED', variants: { 1: 'one' }, targeting: { var: 'x.0' } };
suites.push({
  name: 'whole numbers in the context',
  steps: [
    load({ flags: { named, listed } }, ['listed', 'named']),
    text('named', '1', answer('one', '1', 'TARGETING_MATCH')),
    text('named', '1.0', answer('one', '1', 'TARGETING_MATCH')),
    text('named', '1e0', answer('one', '1', 'TARGETING_MATCH')),
    text('named', '2.5', answer('more', '2.5', 'TARGETING_MATCH')),
    text('listed', '[1.0]', answer('one', '1', 'TARGETING_MATCH')),
    { evaluateText: '{"flag":"named","context":{},"now":1.0}', expect: failed('GENERAL') },
  ],
});

// A count beyond 32 bits is not cut off: so many keys are never there, and the missing ones are named.
suites.push(
  suite('a large count of missing_some', { f: when({ missing_some: [4294967297, ['a', 'b']] }) }, [
    ask('f', { a: 1 }, held(true)),
    ask('f', { a: 1, b: 1 }, held(false)),
  ]),
);

// A variant may be null: that is a value, unlike no value at all.
suites.push(
  suite('a null variant', { f: { state: 'ENABLED', variants: { v: null }, defaultVariant: 'v' } }, [
    ask('f', {}, answer(null, 'v', 'STATIC'), 'any'),
    ask('f', {}, failed('TYPE_MISMATCH'), 'object'),
  ]),
);

const time = { state: 'ENABLED', variants: { true: 'T', false: 'F' }, defaultVariant: 'false', targeting: { '>': [{ var: '$flagd.timestamp' }, 1000] } };
const key = when({ '==': [{ var: '$flagd.flagKey' }, 'key'] });
suites.push(
  suite('what flagd adds', { time, key }, [
    { evaluate: { flag: 'time', now: 1001 }, expect: answer('T', 'true', 'TARGETING_MATCH') },
    { evaluate: { flag: 'time', now: 999 }, expect: answer('F', 'false', 'TARGETING_MATCH') },
    ask('key', {}, held(true)),
  ]),
);

// Loads in sequence: what changed, what is kept after an error, and the metadata that in-process providers need.
const marked = { ...on, metadata: { biatecExposure: true, biatecMeasurement: 'rollout-1', team: 'pay' } };
const uses = { ...on, targeting: { $ref: 'rule' } };
const first = { flags: { a: marked, b: uses, c: on }, $evaluators: { rule: { if: [true, 'y'] } }, metadata: { flagSetId: 'p' } };
const second = { ...first, $evaluators: { rule: { if: [true, 'n'] } } };
const third = { ...second, metadata: { flagSetId: 'q' } };
const merged = { flagSetId: 'p', biatecExposure: true, biatecMeasurement: 'rollout-1', team: 'pay' };
suites.push({
  name: 'loading',
  steps: [
    ask('a', {}, failed('PROVIDER_NOT_READY')),
    { loadText: '{', expect: { error: 'PARSE_ERROR' } },
    { loadText: '{"metadata":{}}', expect: { error: 'PARSE_ERROR' } },
    load(first, ['a', 'b', 'c'], [], { flagSetId: 'p' }),
    load(first, [], [], { flagSetId: 'p' }),
    ask('a', {}, answer('n', 'n', 'STATIC', merged)),
    // An evaluator that only b uses.
    load(second, ['b'], [], { flagSetId: 'p' }),
    ask('b', {}, answer('n', 'n', 'TARGETING_MATCH', { flagSetId: 'p' })),
    load(third, ['a', 'b', 'c'], [], { flagSetId: 'q' }),
    { loadText: 'no', expect: { error: 'PARSE_ERROR' } },
    ask('c', {}, answer('n', 'n', 'STATIC', { flagSetId: 'q' })),
    // One flag that cannot be used does not stop the others.
    load({ flags: { c: on, bad: { ...on, targeting: { nope: 1 } } } }, ['a', 'b', 'bad', 'c'], ['bad']),
    ask('bad', {}, failed('PARSE_ERROR')),
    ask('c', {}, answer('n', 'n', 'STATIC')),
  ],
});

const written = `${JSON.stringify({ abi: 1, suites }, null, 1)}\n`;
const target = new URL('projects/engine-wasm/tests/vectors.json', root);
if (process.argv.includes('--check')) {
  if (readFileSync(target, 'utf8') !== written) {
    console.error('vectors.json is outdated: run node scripts/generate-wasm-vectors.mjs');
    process.exit(1);
  }
} else {
  writeFileSync(target, written);
}
