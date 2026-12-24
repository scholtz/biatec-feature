// Tests one product in a process of its own, so that no provider influences the next one.
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { runAgain, runChecks } from './checks.mjs';
import { Containers } from './docker.mjs';
import { checkOfrep } from './ofrep.mjs';
import { download } from './sizes.mjs';

const [id, target] = process.argv.slice(2);
const { default: product } = await import(`./products/${id}.mjs`);
// Libraries write to the console, so the result has a prefix.
const write = (result) => new Promise((resolve) => process.stdout.write(`\nRESULT ${JSON.stringify(result)}\n`, resolve));
const read = (output) => JSON.parse(output.split('\n').findLast((line) => line.startsWith('RESULT ')).slice(7));

if (target) {
  await write(await runAgain(product, JSON.parse(target)));
  process.exit(0);
}

const packages = {};
for (const name of product.packages) {
  packages[name] = JSON.parse(readFileSync(new URL(`node_modules/${name}/package.json`, import.meta.url), 'utf8')).version;
}
const containers = new Containers(id, product.network);
let code = 0;
try {
  const started = await product.start(containers);
  const ofrep = started.ofrep && await checkOfrep(started.ofrep);
  const checks = await runChecks(product, {
    ...started,
    outage: () => containers.stop(),
    again: () => read(execFileSync(process.execPath, ['product.mjs', id, JSON.stringify(started.target)], {
      cwd: new URL('.', import.meta.url), encoding: 'utf8', stdio: ['ignore', 'pipe', 'inherit'], timeout: 120_000,
    })),
  });
  const { name, version, images } = product;
  await write({ name, version, date: new Date().toISOString().slice(0, 10), images, packages, download: download(images), checks, ...(ofrep && { ofrep }) });
} catch (error) {
  console.error(error);
  try { console.error(containers.logs()); } catch { /* no container */ }
  code = 1;
} finally {
  if (!process.env.KEEP) containers.remove();
}
process.exit(code);
