// Runs the end-to-end test of the provider against a real control plane and edge, from the released images.
// Usage: node projects/provider-dotnet/e2e.mjs [version of the images] (Docker, Node 22 or newer, .NET 10 SDK)
import { execFileSync, spawnSync } from 'node:child_process';
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const version = process.argv[2] ?? readFileSync(join(here, '../../Cargo.toml'), 'utf8').match(/^version = "(.+)"$/m)[1];
const images = 'ghcr.io/scholtz/biatec-feature';
const network = 'bf-dotnet-e2e';
const names = { database: 'bf-dotnet-database', control: 'bf-dotnet-control', edge: 'bf-dotnet-edge' };
const password = 'local-only-password';
const api = 'http://127.0.0.1:26480';
const docker = (...args) => execFileSync('docker', args, { stdio: ['ignore', 'pipe', 'inherit'], encoding: 'utf8' });
const remove = () => {
  for (const name of Object.values(names)) spawnSync('docker', ['rm', '-f', '-v', name], { stdio: 'ignore' });
  spawnSync('docker', ['network', 'rm', network], { stdio: 'ignore' });
};
async function until(what, check) {
  for (const end = Date.now() + 90_000; Date.now() < end; await new Promise((resolve) => setTimeout(resolve, 500))) {
    if (await check().catch(() => false)) return;
  }
  throw new Error(`nothing happened: ${what}`);
}

remove();
let status = 1;
try {
  docker('network', 'create', network);
  docker('run', '-d', '--name', names.database, '--network', network, '-e', 'POSTGRES_PASSWORD=local-only', 'postgres:17-alpine');
  await until('database', async () => spawnSync('docker', ['exec', names.database, 'pg_isready', '-h', '127.0.0.1']).status === 0);
  docker('run', '-d', '--name', names.control, '--network', network, '-p', '127.0.0.1:26480:8080',
    '-e', `DATABASE_URL=postgres://postgres:local-only@${names.database}/postgres`,
    '-e', `BOOTSTRAP_ADMIN_PASSWORD=${password}`, '-e', 'COOKIE_SECURE=false', `${images}/control-plane:${version}`);
  await until('control plane', async () => (await fetch(`${api}/api/v1/auth/methods`)).ok);

  const headers = { 'Content-Type': 'application/json', 'X-Biatec-Client': 'e2e' };
  const login = await fetch(`${api}/api/v1/auth/login`, { method: 'POST', headers, body: JSON.stringify({ username: 'admin', password, method: 'local' }) });
  const cookie = login.headers.get('set-cookie').split(';')[0];
  const created = await fetch(`${api}/api/v1/edge-keys`, { method: 'POST', headers: { ...headers, Cookie: cookie }, body: JSON.stringify({ environment: 'development', name: 'e2e' }) });
  const { key } = await created.json();

  docker('run', '-d', '--name', names.edge, '--network', network, '-p', '127.0.0.1:26481:8080', '-p', '127.0.0.1:26482:8013',
    '-e', `UPSTREAM_URL=http://${names.control}:9090`, '-e', `EDGE_KEY=${key}`, '-e', 'EDGE_ENVIRONMENT=development',
    '-e', 'FLAGD_ADDR=0.0.0.0:8013', '-e', 'CONTEXT_VALUES={"edgeRegion":"local"}', `${images}/edge:${version}`);
  await until('edge', async () => (await fetch('http://127.0.0.1:26481/ofrep/v1/configuration', { headers: { Authorization: 'Bearer none' } })).status > 0);

  status = spawnSync('dotnet', ['test', join(here, 'tests/UnitTests'), '--filter', 'Category=RealEdge', '--logger', 'console;verbosity=normal'], {
    stdio: 'inherit',
    env: { ...process.env, BIATEC_API: api, BIATEC_PASSWORD: password, BIATEC_EDGE_ADDRESS: '127.0.0.1:26482', BIATEC_EDGE_URL: 'http://127.0.0.1:26481' },
  }).status;
  if (status !== 0) console.log(docker('logs', '--tail', '50', names.edge));
} finally {
  remove();
}
process.exit(status);
