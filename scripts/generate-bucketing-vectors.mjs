// Regenerates projects/engine/tests/bucketing-vectors.json from the published
// flagd evaluation core, which the Rust engine must agree with.
//   cd projects/e2e && npm ci && node ../../scripts/generate-bucketing-vectors.mjs
import { createRequire } from 'node:module';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';

const require = createRequire(join(process.cwd(), 'package.json'));
const { FlagdCore } = require('@openfeature/flagd-core');
const quiet = { debug() {}, info() {}, warn() {}, error() {} };

const split = [['a', 10], ['b', 25], ['c', 0], ['d', 65]];
const fine = [['a', 12345], ['b', 87655]];
const variants = { a: 'a', b: 'b', c: 'c', d: 'd', none: 'none' };
const flag = (targeting) => ({ state: 'ENABLED', variants, defaultVariant: 'none', targeting });
const definition = {
  flags: {
    'shorthand': flag({ fractional: split }),
    'shorthand-fine': flag({ fractional: fine }),
    'explicit': flag({ fractional: [{ var: 'unit' }, ...split] }),
    'seeded': flag({ fractional: [{ cat: ['seed:', { var: 'unit' }] }, ...fine] }),
    'příznak-ünicode': flag({ fractional: split }),
  },
};

const units = [
  ...Array.from({ length: 40 }, (_, i) => `user-${i}`),
  ...Array.from({ length: 12 }, (_, i) => `${i}@example.com`.repeat(i + 1)),
  'žluťoučký kůň', '日本語', '😀', ' ', '3', 0, 1, 23, 24, 255, 256, 65535, 65536, 4294967296,
  9007199254740991, -1, -24, -25, -500, 1.5, 0.1, -4.1, 100000.5, 3.4028234663852886e38, 1e300,
  5.960464477539063e-8, true, false, { plan: 'x', id: 5 }, { bb: 1, a: [1, 2.5, null] }, null, '',
];

const core = new FlagdCore();
core.setConfigurations(JSON.stringify(definition));
const vectors = [];
for (const key of Object.keys(definition.flags)) {
  for (const unit of units) {
    // Turning an object into text is implementation defined.
    if (key === 'seeded' && unit !== null && typeof unit === 'object') continue;
    const context = { targetingKey: unit, unit };
    const { value } = core.resolveStringEvaluation(key, 'error', context, quiet);
    vectors.push([key, unit, value]);
  }
}
const { version } = require('@openfeature/flagd-core/package.json');
const target = new URL('../projects/engine/tests/bucketing-vectors.json', import.meta.url);
writeFileSync(target, JSON.stringify({ generator: `@openfeature/flagd-core ${version}`, definition,
  vectors }, null, 0).replaceAll('],[', '],\n[') + '\n');
console.log(`${vectors.length} vectors`);
