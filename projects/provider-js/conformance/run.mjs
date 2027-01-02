// Runs the Gherkin suites of the OpenFeature specification against the Biatec provider. The
// numbers below are what must happen: a scenario that is lost, or skipped without anybody
// deciding it, fails the run as a failed one does.
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadConfiguration, runCucumber } from '@cucumber/cucumber/api';

const here = dirname(fileURLToPath(import.meta.url));
const results_ = new Map();
const assets = '../../../.conformance/openfeature/assets';

const suites = [
  { name: 'Appendix B', features: `${assets}/gherkin/*.feature`, steps: 'appendix-b/steps.mjs', expected: { PASSED: 124, SKIPPED: 8 } },
  { name: 'Provider conformance', features: `${assets}/provider-tck/gherkin/*.feature`, steps: 'provider-tck/steps.mjs', expected: { PASSED: 62, SKIPPED: 3 } },
];

process.chdir(join(here, '..'));
let failed = false;
for (const { name, features, steps, expected } of suites) {
  const { runConfiguration } = await loadConfiguration({
    provided: {
      paths: [join('conformance', features).replaceAll('\\', '/')],
      import: [`conformance/${steps}`],
      format: ['progress'],
    },
  });
  const counts = {};
  const { success } = await runCucumber(runConfiguration, undefined, (envelope) => {
    const results = envelope.testStepFinished;
    if (envelope.testCaseStarted) results_.set(envelope.testCaseStarted.id, 'PASSED');
    // The first step that did not pass says it: the steps after a failed one are skipped.
    if (results && results.testStepResult.status !== 'PASSED' && results_.get(results.testCaseStartedId) === 'PASSED') results_.set(results.testCaseStartedId, results.testStepResult.status);
    if (envelope.testCaseFinished) {
      const status = results_.get(envelope.testCaseFinished.testCaseStartedId);
      counts[status] = (counts[status] ?? 0) + 1;
    }
  });
  console.log(`\n${name}: ${JSON.stringify(counts)}`);
  const asExpected = Object.keys({ ...counts, ...expected }).every((status) => (counts[status] ?? 0) === (expected[status] ?? 0));
  if (!success || !asExpected) {
    console.error(`${name}: expected ${JSON.stringify(expected)}`);
    failed = true;
  }
}
// docs/OPENFEATURE.md has a line for every numbered requirement and condition of the specification.
const document = readFileSync('../../docs/OPENFEATURE.md', 'utf8');
const numbers = (text, pattern) => [...text.matchAll(pattern)].map((match) => match[1]).sort();
const listed = numbers(document, /^\| (\d+(?:\.\d+)+) \|/gm);
const asked = ['01-flag-evaluation', '02-providers', '03-evaluation-context', '04-hooks', '05-events', '06-tracking']
  .flatMap((name) => numbers(readFileSync(`../../.conformance/openfeature/sections/${name}.md`, 'utf8'),
    /^#{3,6} (?:Conditional )?(?:Requirement|Condition) (\d+(?:\.\d+)+)/gm))
  .sort();
console.log(`\ndocs/OPENFEATURE.md: ${listed.length} of ${asked.length} numbers`);
if (JSON.stringify(listed) !== JSON.stringify(asked)) {
  console.error('docs/OPENFEATURE.md and the specification do not have the same numbers');
  failed = true;
}
process.exit(failed ? 1 : 0);
