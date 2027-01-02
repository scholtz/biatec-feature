// Runs the Gherkin suites of the OpenFeature specification against the Biatec provider for .NET, in Reqnroll.
// The numbers below are what must pass: a scenario that is lost or skipped fails the run as a failed one does.
// Usage: node projects/provider-dotnet/conformance.mjs (Node 22 or newer, the .NET 10 SDK)
import { execFileSync, spawnSync } from 'node:child_process';
import { cpSync, mkdirSync, readFileSync, readdirSync, rmSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, '../..');
const assets = join(root, '.conformance/openfeature/assets');
execFileSync(process.execPath, ['scripts/fetch-conformance.mjs'], { cwd: root, stdio: 'inherit' });

const suites = [
  { name: 'Appendix B', project: 'AppendixB', features: 'gherkin', passed: 132 },
  { name: 'Provider conformance', project: 'ProviderTck', features: 'provider-tck/gherkin', passed: 64, skipped: 1 },
];

let failed = false;
for (const { name, project, features, passed, skipped = 0 } of suites) {
  const directory = join(here, 'tests', `Conformance.${project}`);
  const target = join(directory, 'Features');
  rmSync(target, { recursive: true, force: true });
  mkdirSync(target);
  for (const file of readdirSync(join(assets, features))) {
    if (file.endsWith('.feature')) cpSync(join(assets, features, file), join(target, file));
  }
  const results = join(directory, 'TestResults');
  rmSync(results, { recursive: true, force: true });
  const run = spawnSync('dotnet', ['test', directory, '--logger', 'trx;LogFileName=results.trx', '--results-directory', results], { stdio: 'inherit' });
  let counters = '';
  try {
    counters = /<Counters [^>]*>/.exec(readFileSync(join(results, 'results.trx'), 'utf8'))[0];
  } catch {
    // The build or the run failed before there were results.
  }
  const count = (what) => Number(new RegExp(` ${what}="(\\d+)"`).exec(counters)?.[1] ?? -1);
  console.log(`\n${name}: ${count('passed')} of ${count('total')} passed, expected ${passed} and ${skipped} skipped`);
  if (run.status !== 0 || count('passed') !== passed || count('total') !== passed + skipped) failed = true;
}
process.exit(failed ? 1 : 0);
