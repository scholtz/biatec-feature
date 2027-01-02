// The command against a control plane that answers, and what it refuses before it asks one.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, before, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const cli = fileURLToPath(new URL('../dist/cli.js', import.meta.url));
const directory = mkdtempSync(join(tmpdir(), 'importer-'));
const file = (name, content) => {
  const path = join(directory, name);
  writeFileSync(path, typeof content === 'string' ? content : JSON.stringify(content));
  return path;
};

// The control plane: what it has already, what it refuses, and what it was asked.
let has = { flags: [], segments: [] };
let refuse = [];
const asked = [];
const server = createServer((request, response) => {
  const path = request.url.split('?')[0].replace('/api/v1/projects/shop', '').replace('/api/v1', '');
  const call = `${request.method} ${path}`;
  asked.push(call);
  const answer = (status, body) => response.writeHead(status).end(body === undefined ? '' : JSON.stringify(body));
  request.resume().on('end', () => {
    if (refuse.includes(call)) return answer(409, { error: { code: 'conflict', message: 'The limit is used up.' } });
    if (request.method !== 'GET') return answer(200, {});
    if (path === '/environments') return answer(200, [{ key: 'production' }, { key: 'prod' }]);
    if (path === '/flags') return answer(200, has.flags);
    if (path === '/segments') return answer(200, has.segments);
    return answer(200, { environments: { production: { version: 1 }, prod: { version: 1 } } });
  });
});
let address;
before(async () => {
  server.listen(0, '127.0.0.1');
  await once(server, 'listening');
  address = `http://127.0.0.1:${server.address().port}`;
});
after(() => {
  server.close();
  rmSync(directory, { recursive: true, force: true });
});

// Not `spawnSync`: the control plane of the test has to answer while the command runs.
async function run(args) {
  const child = spawn(process.execPath, [cli, ...args], { env: { ...process.env, BIATEC_FEATURE_TOKEN: 'bft_x' } });
  let out = '';
  let err = '';
  child.stdout.on('data', (d) => (out += d));
  child.stderr.on('data', (d) => (err += d));
  const [code] = await once(child, 'close');
  return { code, out, err };
}

const exported = file('u.json', {
  features: [{ name: 'checkout' }, { name: 'search' }],
  featureEnvironments: [
    { featureName: 'checkout', environment: 'production', enabled: true },
    { featureName: 'search', environment: 'production', enabled: true },
  ],
  featureStrategies: [
    { featureName: 'checkout', environment: 'production', name: 'default', segments: [1] },
    { featureName: 'search', environment: 'production', name: 'unknown' },
  ],
  segments: [{ id: 1, name: 'staff', constraints: [{ contextName: 'plan', operator: 'IN', values: ['staff'] }] }],
});
const to = () => ['--url', address, '--project', 'shop'];
const reset = (state = {}) => {
  has = { flags: [], segments: [], ...state };
  refuse = [];
  asked.length = 0;
};

test('without --apply the control plane is only asked', async () => {
  reset();
  const result = await run(['unleash', exported, ...to()]);
  assert.equal(result.code, 0, result.err);
  assert.match(result.out, /REVIEW {2}search \/ production: Switched off/);
  assert.match(result.out, /1 configurations are switched off until somebody has looked at them/);
  assert.match(result.out, /Would create: 1 segments, 2 flags\./);
  assert.match(result.out, /Nothing was changed\. Add --apply/);
  assert.ok(asked.length > 0 && asked.every((c) => c.startsWith('GET')), asked.join());
});

test('--apply creates what is missing, in the environment that --map names', async () => {
  reset();
  const result = await run(['unleash', exported, ...to(), '--apply', '--map', 'production=prod']);
  assert.equal(result.code, 0, result.err);
  assert.match(result.out, /Created: 1 segments, 2 flags\./);
  assert.doesNotMatch(result.out, /Nothing was changed|FAILED/);
  assert.ok(asked.includes('PUT /flags/checkout/environments/prod'), asked.join());
});

test('what exists is listed and left alone', async () => {
  reset();
  const first = JSON.parse((await run(['unleash', exported, '--json'])).out);
  reset({ flags: [{ key: 'checkout' }], segments: [{ key: 'staff', rule: first.plan.segments[0].rule }] });
  const result = await run(['unleash', exported, ...to(), '--apply']);
  assert.equal(result.code, 0, result.err);
  assert.match(result.out, /exists already, not changed: checkout/);
  assert.match(result.out, /exists already, not changed: segment staff/);
  assert.ok(!asked.some((c) => c.includes('checkout') || c === 'PUT /segments/staff'), asked.join());
});

test('a failure is printed, and the command says so with its code', async () => {
  reset();
  refuse = ['PUT /segments/staff', 'PUT /flags/search/environments/production'];
  const result = await run(['unleash', exported, ...to(), '--apply']);
  assert.equal(result.code, 1, result.err);
  assert.match(result.out, /FAILED staff: The limit is used up\./);
  assert.match(result.out, /FAILED checkout: the segment 'staff': it could not be created/);
  assert.match(result.out, /FAILED configuration search \/ production: The limit is used up\./);
  assert.match(result.out, /Archive it, delete it, and run again/);
});

test('--json prints the plan and the outcome only, with the same codes', async () => {
  reset();
  const good = await run(['unleash', exported, ...to(), '--json']);
  assert.equal(good.code, 0, good.err);
  assert.deepEqual(JSON.parse(good.out).outcome.flags.created, ['checkout', 'search']);
  reset();
  refuse = ['POST /flags'];
  const bad = await run(['unleash', exported, ...to(), '--apply', '--json']);
  assert.equal(bad.code, 1, bad.err);
  assert.equal(JSON.parse(bad.out).outcome.flags.failed.length, 2);
});

test('names of the export cannot make lines of their own or reorder the text', async () => {
  const hostile = file('h.json', [{ name: 'a\n  note    fine\u202E', enabled: true }]);
  const report = await run(['flagsmith', hostile]);
  assert.equal(report.code, 0, report.err);
  assert.match(report.out, /SKIPPED a\? {2}note {4}fine\?: The name is not a possible key/);
  const json = await run(['flagsmith', hostile, '--json']);
  assert.doesNotMatch(json.out, /\u202E/);
  assert.equal(JSON.parse(json.out).plan.remarks[0].flag, 'a\n  note    fine\u202E');
});

test('LaunchDarkly segments come in any of the shapes of the API', async () => {
  const flag = {
    key: 'f', variations: [{ value: true }, { value: false }],
    environments: { production: { on: true, offVariation: 1, rules: [{ clauses: [{ op: 'segmentMatch', values: ['staff'] }], variation: 0 }], fallthrough: { variation: 1 } } },
  };
  const staff = { key: 'staff', included: ['u1'] };
  const shapes = [
    [[flag], [staff]],
    [{ items: [flag] }, { items: [staff] }],
    [{ flags: [flag] }, { segments: [staff] }],
    [flag, staff],
  ];
  for (const [i, [flags, segments]] of shapes.entries()) {
    const result = await run(['launchdarkly', file(`f${i}.json`, flags), '--segments', file(`s${i}.json`, segments), '--json']);
    assert.equal(result.code, 0, result.err);
    const { plan } = JSON.parse(result.out);
    assert.deepEqual([plan.flags.map((f) => f.key), plan.segments.map((s) => s.key)], [['f'], ['staff']], `shape ${i}`);
    assert.equal(plan.flags[0].environments.production.enabled, true);
  }
});

test('refused before anything is asked', async () => {
  reset();
  const cases = [
    [['--token', 'bft_x', ...to()], /Unknown option '--token'/],
    [['--map', 'staging=prod'], /no environment 'staging'\. It has: production\./],
    [['--map', '=prod', ...to()], /--map wants from=to/],
    [['--map', 'a=b=c', ...to()], /--map wants from=to/],
    [['--project', 'shop'], /belong together/],
  ];
  for (const [options, message] of cases) {
    const result = await run(['unleash', exported, ...options]);
    assert.equal(result.code, 2, options.join(' '));
    assert.match(result.err, message);
  }
  const empty = await run(['unleash', file('e.json', { features: [] }), '--skip', 'production', ...to()]);
  assert.match(empty.err, /It has: none\./);
  assert.match((await run(['unleash', file('e.json', { features: [] })])).out, /0 flags, 0 segments, environments: none\./);
  const huge = await run(['unleash', file('huge.json', ' '.repeat(8 * 1024 * 1024 + 1)), ...to(), '--apply']);
  assert.equal(huge.code, 2);
  assert.match(huge.err, /larger than 8 MiB/);
  assert.deepEqual(asked, []);
});
