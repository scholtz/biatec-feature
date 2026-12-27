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
  assert.ok(vectors.cases.length >= 15);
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
      empty: { state: 'ENABLED', variants: {}, defaultVariant: undefined },
    },
  };
  const source = new FakeSource();
  const messages = [];
  const provider = new BiatecFeatureProvider({ address: 'edge:8013', key: 'k', connectTimeout: 50, logger: { error() {}, warn: (m) => messages.push(m), info() {}, debug() {} } }, { source });
  const { client, ready } = await start(provider);
  source.snapshot(flags());
  await ready;
  source.snapshot(JSON.stringify(unusual));
  for (const key of ['circle', 'lost', 'chain']) {
    const details = await client.getStringDetails(key, 'code');
    assert.ok(['TARGETING_MATCH', 'ERROR'].includes(details.reason), `${key}: ${details.reason}`);
    assert.notEqual(details.reason, 'SPLIT');
  }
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
