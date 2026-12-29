// The command itself: what it answers, and that it changes nothing unless asked.
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createServer } from 'node:net';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, test } from 'node:test';
import { fileURLToPath } from 'node:url';

const cli = fileURLToPath(new URL('../dist/cli.js', import.meta.url));
const directory = mkdtempSync(join(tmpdir(), 'importer-'));
after(() => rmSync(directory, { recursive: true, force: true }));

function file(name, content, encoding = 'utf8') {
  const path = join(directory, name);
  writeFileSync(path, content, encoding);
  return path;
}

const unleash = {
  features: [{ name: 'checkout' }, { name: 'bad name' }],
  featureEnvironments: [{ name: 'checkout', featureName: 'checkout', environment: 'production', enabled: true }],
  featureStrategies: [],
};
const exported = file('unleash.json', JSON.stringify(unleash));

function run(args, env = {}) {
  const result = spawnSync(process.execPath, [cli, ...args], {
    encoding: 'utf8', env: { ...process.env, BIATEC_FEATURE_TOKEN: '', ...env },
  });
  return { code: result.status, out: result.stdout, err: result.stderr };
}

test('help, and what is missing or unknown', () => {
  assert.equal(run(['--help']).code, 0);
  for (const args of [[], ['unleash'], ['other', exported]]) assert.equal(run(args).code, 2, args.join(' '));
  assert.match(run(['other\u001b[31m', exported]).err, /Unknown source 'other\?\[31m'/);
  assert.match(run(['unleash', join(directory, 'absent.json')]).err, /ENOENT/);
  assert.match(run(['unleash', file('broken.json', '{')]).err, /is not JSON/);
});

test('without an address it only shows the plan', () => {
  const report = run(['unleash', exported]);
  assert.equal(report.code, 0, report.err);
  assert.match(report.out, /From Unleash: 1 flags, 0 segments, environments: production/i);
  assert.match(report.out, /SKIPPED/);
  const json = JSON.parse(run(['unleash', exported, '--json']).out);
  assert.equal(json.plan.flags[0].key, 'checkout');
  // Windows PowerShell 5 writes UTF-16.
  const wide = file('wide.json', `\ufeff${JSON.stringify(unleash)}`, 'utf16le');
  assert.equal(run(['unleash', wide]).code, 0);
});

test('the other sources', () => {
  const flags = file('flags.json', JSON.stringify({ items: [{ key: 'a', kind: 'boolean', variations: [{ value: true }, { value: false }], environments: {} }] }));
  const segments = file('segments.json', JSON.stringify({ items: [] }));
  assert.equal(run(['launchdarkly', flags]).code, 0);
  assert.equal(run(['launchdarkly', flags, '--segments', segments, '--segments-environment', 'production']).code, 0);
  assert.equal(run(['flagsmith', file('flagsmith.json', '[]'), '--environment', 'prod']).code, 0);
});

test('options that do not fit are refused', () => {
  const refused = [
    [['--map', 'production'], /--map wants from=to/],
    [['--map', 'production=a', '--map', 'production=b'], /twice/],
    [['--skip', 'absent'], /no environment 'absent'/],
    [['--url', 'http://127.0.0.1:1'], /belong together/],
    [['--apply'], /--apply needs/],
    [['--url', 'http://127.0.0.1:1', '--project', 'shop'], /BIATEC_FEATURE_TOKEN/],
  ];
  for (const [options, message] of refused) {
    const result = run(['unleash', exported, ...options]);
    assert.equal(result.code, 2, options.join(' '));
    assert.match(result.err, message);
  }
  assert.equal(run(['unleash', exported, '--skip', 'production']).code, 0);
});

test('a control plane that does not answer', async () => {
  // A port that was free a moment ago. fetch refuses low ports before it tries them.
  const server = createServer().listen(0, '127.0.0.1');
  await once(server, 'listening');
  const { port } = server.address();
  await new Promise((done) => server.close(done));
  const result = run(['unleash', exported, '--url', `http://127.0.0.1:${port}`, '--project', 'shop', '--apply'], { BIATEC_FEATURE_TOKEN: 'bft_x' });
  assert.ok(result.code === 1 || result.code === 2, String(result.code));
  assert.doesNotMatch(result.out + result.err, /bad port/);
  assert.match(result.out + result.err, /fetch failed|ECONNREFUSED|reach|FAILED/i);
});
