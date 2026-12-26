// Runs the acceptance tests of the Terraform provider against the environment of `npm run up`.
// Needs Go. Terraform is downloaded by the tests, or taken from TF_ACC_TERRAFORM_PATH.
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { Session, adminPassword, api, unique } from './lib.mjs';

const admin = await Session.login('admin', adminPassword);
const { token, id } = await admin.call('POST', '/tokens', { name: unique('terraform'), role: 'admin' });
let status = 1;
try {
  const run = spawnSync('go', ['test', '-count=1', ...process.argv.slice(2), './...'], {
    cwd: fileURLToPath(new URL('../terraform-provider/', import.meta.url)),
    env: { ...process.env, TF_ACC: '1', BIATEC_FEATURE_ALLOW_HTTP: 'true', BIATEC_FEATURE_URL: api[0], BIATEC_FEATURE_TOKEN: token },
    stdio: 'inherit',
  });
  if (run.error) console.error(`Go could not be started: ${run.error.message}`);
  status = run.status ?? 1;
} finally {
  await admin.call('DELETE', `/tokens/${id}`);
}
process.exit(status);
