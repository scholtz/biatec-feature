// Faults that a review of a port found in the reference too.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync } from 'node:fs';
import { mkdtemp, readdir, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test } from 'node:test';
import { ErrorCode, OpenFeature } from '@openfeature/server-sdk';
import { DiskCopy } from '../dist/copy.js';
import { Flags } from '../dist/flags.js';
import { BiatecFeatureProvider } from '../dist/index.js';
import { FakeSource, FakeStore, flags, start, tick, until } from './helpers.mjs';

const make = (source, options = {}, parts = {}) =>
  new BiatecFeatureProvider({ address: 'edge:8013', key: 'k', connectTimeout: 20, ...options }, { source, ...parts });

/** Each evaluator uses the next one twice, the last one is `leaf`: 2^depth of it when written out. */
function nested(depth, leaf) {
  const $evaluators = {};
  // The deepest first: flagd-core then writes out only what the flags name.
  $evaluators[`e${depth}`] = leaf;
  for (let i = depth - 1; i >= 0; i--) $evaluators[`e${i}`] = { and: [{ $ref: `e${i + 1}` }, { $ref: `e${i + 1}` }] };
  const flag = (targeting) => ({ state: 'ENABLED', variants: { on: true }, defaultVariant: 'on', targeting });
  return JSON.stringify({ $evaluators, flags: { deep: flag({ if: [{ $ref: 'e0' }, 'on', 'on'] }), plain: flag({ if: [true, 'on'] }) } });
}

test('the walk for the cache looks at each evaluator once', { timeout: 10_000 }, () => {
  for (const [leaf, cacheable] of [[{ '==': [1, 1] }, true], [{ '>': [{ var: '$flagd.timestamp' }, 0] }, false]]) {
    const loaded = new Flags(undefined, true);
    loaded.load(nested(200, leaf));
    assert.deepEqual([loaded.cacheable('deep'), loaded.cacheable('plain')], [cacheable, true]);
  }
});

test('what is timed spreads through evaluators that refer to each other', () => {
  const flag = (name) => ({ state: 'ENABLED', variants: { on: true }, defaultVariant: 'on', targeting: { if: [{ $ref: name }, 'on'] } });
  const loaded = new Flags(undefined, true);
  loaded.load(JSON.stringify({
    $evaluators: {
      late: { '>': [{ var: '$flagd.timestamp' }, 0] },
      b: { or: [{ $ref: 'a' }, { $ref: 'late' }] },
      a: { or: [{ $ref: 'b' }, true] },
      alone: { or: [{ $ref: 'alone' }, true] },
    },
    flags: { a: flag('a'), b: flag('b'), alone: flag('alone'), nothing: flag('constructor') },
  }));
  assert.deepEqual(['a', 'b', 'alone', 'nothing'].map((key) => loaded.cacheable(key)), [false, false, true, true]);
});

/** A store whose deletion takes a while. */
class SlowClear extends FakeStore {
  async clear() {
    await new Promise((resolve) => setTimeout(resolve, 60));
    await super.clear();
  }
}

test('a refused start does not fail before the copy is deleted', async () => {
  const source = new FakeSource();
  const store = new SlowClear({ flags: flags(), savedAt: 1 });
  const provider = make(source, { connectTimeout: 5000 }, { store });
  const started = provider.initialize();
  source.refused();
  await assert.rejects(started, /refuses this key/);
  assert.deepEqual([store.cleared, store.saved], [1, undefined]);
  await provider.onClose();
});

test('the same with the directory on disk', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'biatec-copy-'));
  const options = { copy: { directory }, connectTimeout: 5000 };
  const first = new FakeSource();
  const provider = make(first, options);
  const started = provider.initialize();
  first.snapshot(flags());
  await started;
  await provider.onClose();
  const [file] = await readdir(directory);
  const second = new FakeSource();
  const again = make(second, options);
  const refused = again.initialize();
  second.refused();
  await assert.rejects(refused);
  assert.equal(existsSync(join(directory, file)), false);
  await again.onClose();
});

test('a store that never deletes holds a refused start no longer than closing waits', async () => {
  const source = new FakeSource();
  const store = new FakeStore();
  store.clear = () => new Promise(() => {});
  const provider = make(source, { connectTimeout: 5000, closeTimeout: 30 }, { store });
  const started = provider.initialize();
  source.refused();
  await assert.rejects(started, /refuses this key/);
  await provider.onClose();
});

test('a start that the edge accepts after all, while the copy is deleted, succeeds', async () => {
  const source = new FakeSource();
  const provider = make(source, { connectTimeout: 5000 }, { store: new SlowClear() });
  const started = provider.initialize();
  source.refused();
  source.snapshot(flags());
  await started;
  await provider.onClose();
});

test('a copy with an absurd savedAt is no copy', async () => {
  const directory = await mkdtemp(join(tmpdir(), 'biatec-copy-'));
  const store = new DiskCopy(directory, 'source');
  await store.write({ flags: flags() });
  const [file] = await readdir(directory);
  const id = createHash('sha256').update('source').digest('hex');
  for (const savedAt of ['1e999', '-1e999', '1e300', '-1', '1.5', '253402300800000', '"1"', 'null']) {
    await writeFile(join(directory, file), `{"version":1,"id":"${id}","flags":"{}","savedAt":${savedAt}}`);
    assert.equal(await store.read(), undefined, savedAt);
  }
  for (const savedAt of [0, 253402300799999]) {
    await writeFile(join(directory, file), JSON.stringify({ version: 1, id, flags: '{}', savedAt }));
    assert.equal((await store.read()).savedAt, savedAt);
  }
});

test('initialize again after a failed start succeeds once flags have arrived', async () => {
  const source = new FakeSource();
  const provider = make(source);
  await assert.rejects(provider.initialize(), /cannot be reached/);
  source.snapshot(flags());
  await provider.initialize();
  assert.equal((await provider.resolveBooleanEvaluation('on', false, {}, console)).value, true);
  assert.equal(source.watching, 1);
  await provider.onClose();
});

test('initialize again without flags is a new attempt', async () => {
  const source = new FakeSource();
  const provider = make(source);
  await assert.rejects(provider.initialize(), /cannot be reached/);
  const again = provider.initialize();
  const shared = provider.initialize();
  assert.equal(source.watching, 1);
  source.snapshot(flags());
  await Promise.all([again, shared]);
  await provider.onClose();

  // Also after a refusal while it was running.
  const running = provider.initialize();
  source.snapshot(flags());
  await running;
  source.refused();
  const retried = provider.initialize();
  await tick();
  source.snapshot(flags());
  await retried;
  assert.equal((await provider.resolveBooleanEvaluation('on', false, {}, console)).value, true);
  await provider.onClose();
});

test('a fatal start stays fatal', async () => {
  const source = new FakeSource();
  const provider = make(source, { connectTimeout: 5000 });
  const started = provider.initialize();
  source.listener.failure({ refused: true, fatal: true, message: 'no' });
  await assert.rejects(started, { code: ErrorCode.PROVIDER_FATAL });
  await assert.rejects(provider.initialize(), { code: ErrorCode.PROVIDER_FATAL });
  await provider.onClose();
});
