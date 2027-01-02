// Runs the Gherkin suites of the OpenFeature specification against the web provider, through the
// web SDK. The numbers below are what must happen: a scenario that is lost, or skipped without
// anybody deciding it, fails the run as a failed one does. Why a scenario is skipped is said where
// it is skipped, in the step files.
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadConfiguration, runCucumber } from '@cucumber/cucumber/api';

const here = dirname(fileURLToPath(import.meta.url));
const statuses = new Map();
const assets = '../../../.conformance/openfeature/assets';

const suites = [
  { name: 'Appendix B', features: `${assets}/gherkin/*.feature`, steps: 'appendix-b/steps.mjs', expected: { PASSED: 103, SKIPPED: 29 } },
  { name: 'Provider conformance', features: `${assets}/provider-tck/gherkin/*.feature`, steps: 'provider-tck/steps.mjs', expected: { PASSED: 62, SKIPPED: 3 } },
];

process.chdir(join(here, '..'));
let failed = false;
for (const { name, features, steps, expected } of suites) {
  const { runConfiguration } = await loadConfiguration({
    provided: { paths: [join('conformance', features).replaceAll('\\', '/')], import: [`conformance/${steps}`], format: ['progress'] },
  });
  const counts = {};
  const { success } = await runCucumber(runConfiguration, undefined, (envelope) => {
    const results = envelope.testStepFinished;
    if (envelope.testCaseStarted) statuses.set(envelope.testCaseStarted.id, 'PASSED');
    // The first step that did not pass says it: the steps after a failed one are skipped.
    if (results && results.testStepResult.status !== 'PASSED' && statuses.get(results.testCaseStartedId) === 'PASSED') statuses.set(results.testCaseStartedId, results.testStepResult.status);
    if (envelope.testCaseFinished) {
      const status = statuses.get(envelope.testCaseFinished.testCaseStartedId);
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
process.exit(failed ? 1 : 0);
