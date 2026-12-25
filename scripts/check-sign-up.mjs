// The website says whether the service for everybody is open. Sign-up must not be open
// while the website says that it is not.
import { readFileSync, readdirSync } from 'node:fs';

const site = readFileSync('projects/website/src/site.ts', 'utf8');
const live = /live: true\b/.test(site);
let failed = false;
for (const stage of readdirSync('deploy/environments')) {
  const settings = readFileSync(`deploy/environments/${stage}/biatec-feature.yaml`, 'utf8');
  if (/^signUp:\r?\n  enabled: true/m.test(settings) && !live) {
    console.error(`${stage}: signUp is enabled, but service.live in site.ts is false`);
    failed = true;
  }
}
process.exit(failed ? 1 : 0);
