// Runs the checks against each product, one after the other:
//   (cd ../e2e && npm ci && npm run up) && npm ci && node run.mjs [product …]
// Writes ../website/src/comparison.json. A product whose setup fails is not
// a finding about the product: the program ends with an error.
import { spawnSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';

const all = ['biatec', 'flagd', 'goff', 'flipt', 'unleash', 'flagsmith', 'growthbook', 'featbit'];
const target = new URL('../website/src/comparison.json', import.meta.url);
const chosen = process.argv.length > 2 ? process.argv.slice(2) : all;
/** Results are saved one by one, so an interrupted run loses only one product. */
function save(id, result) {
  let saved = {};
  try { saved = JSON.parse(readFileSync(target, 'utf8')).products; } catch { /* the first run */ }
  saved[id] = result;
  const products = Object.fromEntries(all.filter((name) => saved[name]).map((name) => [name, saved[name]]));
  writeFileSync(target, `${JSON.stringify({ products }, null, 2)}\n`);
}

const failed = [];
for (const id of chosen) {
  if (!all.includes(id)) throw new Error(`unknown product: ${id}`);
  console.error(`== ${id}`);
  const { status, stdout } = spawnSync(process.execPath, ['product.mjs', id], {
    cwd: new URL('.', import.meta.url), encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], timeout: 40 * 60_000, maxBuffer: 1 << 26,
  });
  const line = stdout.split('\n').find((text) => text.startsWith('RESULT '));
  if (status !== 0 || !line) failed.push(id);
  else save(id, JSON.parse(line.slice(7)));
}
if (failed.length) {
  console.error(`setup or test failed: ${failed.join(', ')}`);
  process.exit(1);
}
