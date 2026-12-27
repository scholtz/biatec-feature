import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { BiatecFeatureProvider } from '../dist/index.js';
import { FakeSource, flags, start } from './helpers.mjs';

// The cases that the engine of the edge is tested with (projects/engine/tests/reasons.rs).
const vectors = JSON.parse(readFileSync(new URL('../../engine/tests/reasons-vectors.json', import.meta.url), 'utf8'));

async function connected(definition) {
  const source = new FakeSource();
  const provider = new BiatecFeatureProvider({ address: 'edge:8013', key: 'k', connectTimeout: 50 }, { source });
  const { client, ready } = await start(provider);
  source.snapshot(JSON.stringify(definition));
  await ready;
  return client;
}

test('the reasons are those of the engine of the edge', async () => {
  const client = await connected(vectors.definition);
  // Every flag of the definition has a case, or a new pattern would pass unchecked.
  for (const key of Object.keys(vectors.definition.flags)) assert.ok(vectors.cases.some((c) => c.flag === key), `no case for ${key}`);
  const wrong = [];
  for (const { flag, context, expect } of vectors.cases) {
    const details = await client.getStringDetails(flag, 'code', context);
    const actual = {
      // A flag that gives no value leaves the decision to the application, which gets its own default.
      value: expect.value === null ? null : details.value,
      variant: details.variant ?? null,
      reason: details.reason,
    };
    if (JSON.stringify(actual) !== JSON.stringify(expect)) wrong.push(`${flag} ${JSON.stringify(context)}: expected ${JSON.stringify(expect)}, got ${JSON.stringify(actual)}`);
  }
  assert.deepEqual(wrong, []);
});

test('flags without a split, and a definition with something unusual, work as before', async () => {
  const unusual = {
    $evaluators: { loop: { $ref: 'loop' }, missing: { $ref: 'nowhere' }, deep: { $ref: 'plain' }, plain: { '==': [1, 1] } },
    flags: {
      circle: { state: 'ENABLED', variants: { a: 'A' }, defaultVariant: 'a', targeting: { if: [{ $ref: 'loop' }, 'a', 'a'] } },
      lost: { state: 'ENABLED', variants: { a: 'A' }, defaultVariant: 'a', targeting: { if: [{ $ref: 'missing' }, 'a', 'a'] } },
      chain: { state: 'ENABLED', variants: { a: 'A' }, defaultVariant: 'a', targeting: { if: [{ $ref: 'deep' }, 'a', 'a'] } },
      // The result of another operator is not the marker: documented, and the answer is still right.
      prefixed: { state: 'ENABLED', variants: { 'v-a': 'A' }, defaultVariant: 'v-a', targeting: { cat: ['v-', { fractional: [['a', 100]] }] } },
    },
  };
  const source = new FakeSource();
  const messages = [];
  const provider = new BiatecFeatureProvider({ address: 'edge:8013', key: 'k', connectTimeout: 50, logger: { error() {}, warn: (m) => messages.push(m), info() {}, debug() {} } }, { source });
  const { client, ready } = await start(provider);
  source.snapshot(flags());
  await ready;
  source.snapshot(JSON.stringify(unusual));
  // A reference in a circle, or to nothing, is an error of the flag, as in flagd-core. The others work.
  const answers = {};
  for (const key of ['circle', 'lost', 'chain']) {
    const { reason, errorCode } = await client.getStringDetails(key, 'code', { targetingKey: 'u' });
    answers[key] = [reason, errorCode ?? null];
  }
  assert.deepEqual(answers, { circle: ['ERROR', 'PARSE_ERROR'], lost: ['ERROR', 'PARSE_ERROR'], chain: ['TARGETING_MATCH', null] });
  assert.equal(await client.getStringValue('prefixed', 'code', { targetingKey: 'u' }), 'A');
  assert.ok(!messages.some((message) => message.includes('SPLIT is not available')), messages.join('\n'));
});

test('a text that is not a set of flags does not empty the ones in use', async () => {
  const source = new FakeSource();
  const { client, ready } = await start(new BiatecFeatureProvider({ address: 'edge:8013', key: 'k', connectTimeout: 50 }, { source }));
  source.snapshot(flags());
  await ready;
  source.snapshot('[]');
  source.snapshot('null');
  source.snapshot('{ nope');
  assert.equal(await client.getStringValue('text', 'code'), 'hello');
});

test('the reason is the same for every type of value', async () => {
  const split = { fractional: [['a', 100], ['b', 0]] };
  const client = await connected({ flags: {
    flag: { state: 'ENABLED', variants: { a: true, b: false }, defaultVariant: 'b', targeting: split },
    count: { state: 'ENABLED', variants: { a: 1, b: 2 }, defaultVariant: 'b', targeting: split },
    shape: { state: 'ENABLED', variants: { a: { x: 1 }, b: {} }, defaultVariant: 'b', targeting: split },
  } });
  assert.deepEqual(
    [(await client.getBooleanDetails('flag', false, { targetingKey: 'u' })).reason, (await client.getNumberDetails('count', 0, { targetingKey: 'u' })).reason, (await client.getObjectDetails('shape', {}, { targetingKey: 'u' })).reason],
    ['SPLIT', 'SPLIT', 'SPLIT'],
  );
  assert.equal(await client.getNumberValue('count', 0, { targetingKey: 'u' }), 1);
});
