// Installs the charts in the cluster of $KUBECONFIG and tests high availability:
//   kind create cluster && node kubernetes.mjs
// Needs the images biatec-feature/*:dev and postgres:17-alpine.
import assert from 'node:assert/strict';
import { execFile, execFileSync, spawn } from 'node:child_process';
import { mkdirSync, rmSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { promisify } from 'node:util';
import { setTimeout as sleep } from 'node:timers/promises';
import { until, variant } from './lib.mjs';

const cluster = process.env.KIND_CLUSTER ?? 'biatec-feature-test';
const charts = fileURLToPath(new URL('../helm', import.meta.url));
const temporary = fileURLToPath(new URL('.tmp', import.meta.url));
const step = (text) => console.log(`${new Date().toISOString().slice(11, 19)} ${text}`);
const run = (command, args, input, env = {}) => execFileSync(command, args, { encoding: 'utf8', input, env: { ...process.env, ...env }, stdio: ['pipe', 'pipe', 'pipe'] });
const kubectl = (...args) => run('kubectl', args);
const apply = (...items) => run('kubectl', ['apply', '-f', '-'], JSON.stringify({ apiVersion: 'v1', kind: 'List', items }));

let hasHelm = true;
try { run('helm', ['version']); } catch { hasHelm = false; }
/** Without Helm on this machine, runs it in a container in the network of kind. */
function helm(...args) {
  if (hasHelm) return run('helm', args);
  const kubeconfig = Buffer.from(run('kind', ['get', 'kubeconfig', '--internal', '--name', cluster])).toString('base64');
  return run('docker', ['run', '--rm', '--network', 'kind', '-v', `${charts}:/charts:ro`, '-w', '/charts',
    '-e', 'CONFIG', '--entrypoint', 'sh', 'alpine/helm:3.19.0', '-c',
    'umask 077; echo "$CONFIG" | base64 -d > /tmp/k; KUBECONFIG=/tmp/k helm "$@"', 'helm', ...args], undefined, { CONFIG: kubeconfig });
}
const chart = (name) => (hasHelm ? `${charts}/${name}` : `./${name}`);
const images = ['--set', 'image.registry=biatec-feature,image.tag=dev,image.pullPolicy=Never'];

// This test deletes namespaces and stops the database: never run it elsewhere.
assert.equal(kubectl('config', 'current-context').trim(), `kind-${cluster}`);
const cleaned = promisify(execFile)('kubectl', ['delete', 'namespace', 'management', 'production', '--ignore-not-found']);

step('loading images');
const components = ['control-plane', 'edge', 'admin-ui', 'website'];
// `kind load docker-image` fails for multi-platform images in the containerd store of Docker.
mkdirSync(temporary, { recursive: true });
const platform = `linux/${run('docker', ['version', '-f', '{{.Server.Arch}}']).trim()}`;
run('docker', ['save', '--platform', platform, '-o', `${temporary}/images.tar`, 'postgres:17-alpine', ...components.map((c) => `biatec-feature/${c}:dev`)]);
run('kind', ['load', 'image-archive', '--name', cluster, `${temporary}/images.tar`]);
rmSync(`${temporary}/images.tar`);

await cleaned;
step('installing');
const labels = { app: 'postgres' };
apply(
  ...['management', 'production'].map((name) => ({ apiVersion: 'v1', kind: 'Namespace', metadata: { name } })),
  { apiVersion: 'v1', kind: 'Service', metadata: { name: 'postgres', namespace: 'management' }, spec: { selector: labels, ports: [{ port: 5432 }] } },
  { apiVersion: 'apps/v1', kind: 'StatefulSet', metadata: { name: 'postgres', namespace: 'management' }, spec: {
    serviceName: 'postgres', selector: { matchLabels: labels },
    template: { metadata: { labels }, spec: { containers: [{ name: 'postgres', image: 'postgres:17-alpine', imagePullPolicy: 'Never',
      env: [{ name: 'POSTGRES_PASSWORD', value: 'test-only' }, { name: 'PGDATA', value: '/data/db' }], volumeMounts: [{ name: 'data', mountPath: '/data' }] }] } },
    volumeClaimTemplates: [{ metadata: { name: 'data' }, spec: { accessModes: ['ReadWriteOnce'], resources: { requests: { storage: '1Gi' } } } }] } },
  { apiVersion: 'v1', kind: 'Secret', metadata: { name: 'feature', namespace: 'management' }, stringData: {
    DATABASE_URL: 'postgres://postgres:test-only@postgres/postgres', BOOTSTRAP_ADMIN_PASSWORD: 'test-only-password' } },
);
helm('upgrade', '--install', 'biatec-feature', chart('biatec-feature'), '-n', 'management', ...images,
  '--set', 'existingSecret=feature,controlPlane.cookieSecure=false', '--wait', '--timeout', '3m');
helm('upgrade', '--install', 'biatec-feature-website', chart('biatec-feature-website'), '-n', 'management', ...images, '--wait', '--timeout', '2m');
step('control plane, GUI and website are ready');

// Through the GUI's proxy, like a person.
const forward = spawn('kubectl', ['-n', 'management', 'port-forward', 'svc/biatec-feature-admin-ui', '18180:80'], { stdio: 'ignore' });
process.on('exit', () => forward.kill());
const base = 'http://127.0.0.1:18180/api/v1';
let cookie;
async function api(method, path, body) {
  const response = await fetch(base + path, {
    method, headers: { 'Content-Type': 'application/json', 'X-Biatec-Client': 'e2e', ...(cookie && { Cookie: cookie }) },
    body: body && JSON.stringify(body),
  });
  if (!response.ok) throw new Error(`${method} ${path}: ${response.status} ${await response.text()}`);
  cookie ??= response.headers.get('set-cookie')?.split(';')[0];
  const text = await response.text();
  return text && JSON.parse(text);
}
await until('GUI', async () => (await fetch(`${base}/auth/methods`)).ok);
await api('POST', '/auth/login', { username: 'admin', password: 'test-only-password', method: 'local' });
await api('PATCH', '/environments/production', { protected: false });
const project = `k8s-${Date.now().toString(36)}`;
await api('POST', '/projects', { key: project, name: project });
await api('POST', `/projects/${project}/flags`, { key: 'critical', type: 'boolean' });
await api('PUT', `/projects/${project}/flags/critical/environments/production?version=0`, variant('on'));
const { key } = await api('POST', `/projects/${project}/sdk-keys`, { environment: 'production', kind: 'server', name: 'e2e' });
const edgeKey = (await api('POST', '/edge-keys', { environment: 'production', name: 'e2e' })).key;

apply({ apiVersion: 'v1', kind: 'Secret', metadata: { name: 'edge', namespace: 'production' }, stringData: { EDGE_KEY: edgeKey } });
helm('upgrade', '--install', 'biatec-feature-edge', chart('biatec-feature'), '-n', 'production', ...images,
  '--set', 'controlPlane.enabled=false,edge.enabled=true,edge.existingSecret=edge,edge.upstream.url=http://biatec-feature-control-plane.management:9090', '--wait', '--timeout', '3m');
step('edges are ready');
const nodes = kubectl('-n', 'production', 'get', 'pods', '-o', 'jsonpath={.items[*].spec.nodeName}').trim().split(' ');
assert.ok(new Set(nodes).size > 1, `edges run on different nodes: ${nodes}`);

// An application that evaluates ten times a second through the service.
const loop = `while true; do
  r=$(curl -s -m 2 -X POST -H "Authorization: Bearer ${key}" -H 'Content-Type: application/json' -d '{}' \
    http://biatec-feature-edge/ofrep/v1/evaluate/flags/critical)
  case "$r" in *'"value":true'*) echo ok;; *) echo "FAILED $(date) $r";; esac; sleep 0.1; done`;
kubectl('-n', 'production', 'delete', 'pod', 'application', '--ignore-not-found', '--now');
apply({ apiVersion: 'v1', kind: 'Pod', metadata: { name: 'application', namespace: 'production' }, spec: {
  terminationGracePeriodSeconds: 1, containers: [{ name: 'application', image: 'biatec-feature/admin-ui:dev', imagePullPolicy: 'Never', command: ['sh', '-c', loop] }] } });
kubectl('-n', 'production', 'wait', '--for=condition=Ready', 'pod/application', '--timeout=30s');
const results = () => {
  const lines = kubectl('-n', 'production', 'logs', 'application').trim().split('\n').filter(Boolean);
  return { total: lines.length, failed: lines.filter((l) => l !== 'ok') };
};
await until('first evaluations', () => results().total > 5);
assert.deepEqual(results().failed, []);

step('the control plane does not accept other clients on its API port');
const probe = (url) => { try { return kubectl('-n', 'production', 'exec', 'application', '--', 'curl', '-s', '-m', '3', '-o', '/dev/null', '-w', '%{http_code}', url); } catch { return 'blocked'; } };
assert.equal(probe('http://biatec-feature-control-plane.management:8080/api/v1/auth/methods'), 'blocked');
assert.equal(probe('http://biatec-feature-website.management/'), '200');
assert.equal(probe('http://biatec-feature-website.management/sk/docs/first-flag'), '200');
assert.equal(probe('http://biatec-feature-website.management/sk/missing'), '404');
assert.equal(probe('http://biatec-feature-website.management/sk/docs/'), '301');

step('rolling update of all edges');
kubectl('-n', 'production', 'rollout', 'restart', 'statefulset/biatec-feature-edge');
kubectl('-n', 'production', 'rollout', 'status', 'statefulset/biatec-feature-edge', '--timeout=150s');

step('management zone is lost: control planes and database');
kubectl('-n', 'management', 'scale', 'deployment/biatec-feature-control-plane', 'statefulset/postgres', '--replicas=0');
await until('no control plane', () => kubectl('-n', 'management', 'get', 'pods', '-o', 'name').split('\n').every((n) => !/control-plane|postgres/.test(n)), 60_000);

step('an edge loses its pod and its disk');
kubectl('-n', 'production', 'delete', 'pvc/data-biatec-feature-edge-1', 'pod/biatec-feature-edge-1', '--wait=true');
kubectl('-n', 'production', 'rollout', 'status', 'statefulset/biatec-feature-edge', '--timeout=90s');
kubectl('-n', 'production', 'scale', 'statefulset/biatec-feature-edge', '--replicas=5');
kubectl('-n', 'production', 'rollout', 'status', 'statefulset/biatec-feature-edge', '--timeout=90s');
step('replaced the edge and scaled to 5 without a control plane');
await sleep(3000);

const { total, failed } = results();
console.log(`${total} evaluations, ${failed.length} failed`);
assert.deepEqual(failed, []);

kubectl('-n', 'management', 'scale', 'statefulset/postgres', '--replicas=1');
kubectl('-n', 'management', 'scale', 'deployment/biatec-feature-control-plane', '--replicas=2');
kubectl('-n', 'management', 'rollout', 'status', 'deployment/biatec-feature-control-plane', '--timeout=120s');
await until('edges report again', async () => (await api('GET', '/edges')).filter((e) => e.online && e.environment === 'production').length === 5, 60_000);
step('management zone is back, all edges are connected');
process.exit(0);
