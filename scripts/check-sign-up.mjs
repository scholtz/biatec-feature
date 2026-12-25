// The sign-in page links the terms and the privacy notice. The website has them only
// when it knows the operator of the service.
import { readFileSync, readdirSync } from 'node:fs';

const site = readFileSync('projects/website/src/site.ts', 'utf8');
const named = !/operator: null\b/.test(site);
let failed = false;
for (const stage of readdirSync('deploy/environments')) {
  const settings = readFileSync(`deploy/environments/${stage}/biatec-feature.yaml`, 'utf8');
  if (/^signUp:\r?\n  enabled: true/m.test(settings) && !named) {
    console.error(`${stage}: signUp is enabled, but site.ts does not name the operator`);
    failed = true;
  }
}
process.exit(failed ? 1 : 0);
