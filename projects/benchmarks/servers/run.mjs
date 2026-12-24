// Compares servers that speak OFREP: the same flag, request and load, two CPU
// cores for each server and other cores for the load generator.
//   (cd ../../e2e && npm ci && npm run up) && node run.mjs
// Prints one JSON line for each server.
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { Session, adminPassword, savedEnv, until } from '../../e2e/lib.mjs';

const serverCores = '0,2';
const loadCores = '4-15';
const rounds = 10;
const file = (name) => fileURLToPath(new URL(name, import.meta.url));
const docker = (...args) => execFileSync('docker', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
const mount = (source, target) => ['-v', `${file(source)}:${target}:ro`];

// The edge gets the flag from a control plane, as in production.
const admin = await Session.login('admin', adminPassword);
const project = `benchmark-${Date.now().toString(36)}`;
await admin.call('POST', '/projects', { key: project, name: 'Benchmark' });
await admin.call('POST', `/projects/${project}/flags`, { key: 'targeted-access', type: 'boolean', variants: { granted: true, denied: false } });
const conditions = [
  { attribute: 'role', operator: 'one_of', values: ['admin'] },
  { attribute: 'tier', operator: 'one_of', values: ['premium', 'enterprise'] },
];
await admin.configure(project, 'targeted-access', { enabled: true, rules: [{ match: 'all', conditions, serve: { variant: 'granted' } }], fallthrough: { variant: 'denied' } });
const { key } = await admin.call('POST', `/projects/${project}/sdk-keys`, { environment: 'development', kind: 'server', name: 'benchmark' });

// Flipt 2 keeps its flags in a Git repository, by default in memory.
async function prepareFlipt(address) {
  const create = async (type, key, payload) => {
    const response = await fetch(`http://${address}/api/v2/environments/default/namespaces/default/resources`, {
      method: 'POST', headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ key, payload: { '@type': `flipt.core.${type}`, key, name: key, ...payload } }),
    });
    if (!response.ok) throw new Error(`Flipt: ${response.status} ${await response.text()}`);
  };
  await until('Flipt', async () => (await fetch(`http://${address}/health`)).ok);
  const text = { type: 'STRING_COMPARISON_TYPE' };
  await create('Segment', 'customers', {
    matchType: 'ALL_MATCH_TYPE',
    constraints: [
      { ...text, property: 'role', operator: 'eq', value: 'admin' },
      { ...text, property: 'tier', operator: 'isoneof', value: '["premium","enterprise"]' },
    ],
  });
  await create('Flag', 'targeted-access', {
    type: 'BOOLEAN_FLAG_TYPE', enabled: false,
    rollouts: [{ type: 'SEGMENT_ROLLOUT_TYPE', segment: { segments: ['customers'], value: true } }],
  });
}

const servers = {
  'Biatec Feature edge': {
    port: 8080, headers: { Authorization: `Bearer ${key}` },
    run: ['-e', 'UPSTREAM_URL=http://control-plane:9090', '-e', `EDGE_KEY=${savedEnv().EDGE_KEY}`, 'biatec-feature/edge:dev'],
  },
  'flagd 0.19.0': {
    port: 8016, run: [...mount('../flags.json', '/flags.json'), 'ghcr.io/open-feature/flagd:v0.19.0', 'start', '--uri', 'file:/flags.json'],
  },
  'GO Feature Flag 1.60.0': {
    port: 1031, run: [...mount('goff.yaml', '/goff.yaml'), ...mount('goff-proxy.yaml', '/goff-proxy.yaml'), 'gofeatureflag/go-feature-flag:v1.60.0', '/go-feature-flag', '--config=/goff-proxy.yaml'],
  },
  'Flipt 2.14.3': {
    port: 8080, prepare: prepareFlipt,
    run: ['-e', 'FLIPT_LOG_LEVEL=ERROR', '-e', 'FLIPT_META_TELEMETRY_ENABLED=false', 'docker.flipt.io/flipt/flipt:v2.14.3'],
  },
};
// Text only, because Flipt accepts no other attributes.
const body = JSON.stringify({ context: { targetingKey: 'user-123', environment: 'production', service: 'checkout', tier: 'premium', role: 'admin', region: 'us-east' } });
const median = (values) => values.toSorted((a, b) => a - b)[Math.floor(values.length / 2)];

const names = [];
try {
  for (const [name, server] of Object.entries(servers)) {
    server.container = `benchmark-${names.length}`;
    names.push(server.container);
    docker('run', '-d', '--name', server.container, '--network', 'biatec-feature_default', '--cpuset-cpus', serverCores, '-p', `127.0.0.1::${server.port}`, ...server.run);
    const address = docker('port', server.container, String(server.port)).split('\n')[0].trim();
    await server.prepare?.(address);
    server.headers = { 'Content-Type': 'application/json', ...server.headers };
    const answer = await until(name, async () => {
      const response = await fetch(`http://${address}/ofrep/v1/evaluate/flags/targeted-access`, { method: 'POST', headers: server.headers, body });
      const text = await response.text();
      if (!response.ok) throw new Error(`${response.status} ${text}`);
      return JSON.parse(text);
    });
    if (answer.value !== true) throw new Error(`${name}: ${JSON.stringify(answer)}`);
    server.samples = [];
  }
  const load = (server, ...args) => {
    const headers = Object.entries(server.headers).flatMap(([k, v]) => ['-H', `${k}: ${v}`]);
    const result = JSON.parse(docker('run', '--rm', '--network', 'biatec-feature_default', '--cpuset-cpus', loadCores, 'ghcr.io/hatoo/oha:latest',
      '--no-tui', '--output-format', 'json', '-m', 'POST', ...headers, '-d', body, ...args, `http://${server.container}:${server.port}/ofrep/v1/evaluate/flags/targeted-access`));
    const codes = Object.keys(result.statusCodeDistribution);
    // Requests that are cut off at the end of the time are not failures.
    if (String(codes) !== '200') throw new Error(`${server.container}: ${JSON.stringify(result.statusCodeDistribution)}`);
    return result;
  };
  for (const server of Object.values(servers)) load(server, '-z', '2s', '-c', '64');
  for (let round = 0; round < rounds; round++) {
    for (const server of Object.values(servers)) {
      server.samples.push(load(server, '-z', '2s', '-c', '64').summary.requestsPerSec);
    }
  }
  for (const [name, server] of Object.entries(servers)) {
    // Other programs on the computer only make a sample slower, so the best one says most.
    console.log(JSON.stringify({ server: name, best: Math.round(Math.max(...server.samples)), median: Math.round(median(server.samples)) }));
  }
} finally {
  if (process.env.KEEP) console.error(names.map((n) => `${n}\n${docker('logs', '--tail', '15', n)}`).join('\n'));
  if (names.length) docker('rm', '-f', ...names);
}
