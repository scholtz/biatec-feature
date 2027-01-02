// What is sent to the control plane, and what happens when it refuses.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { apply } from '../dist/index.js';

const target = { baseUrl: 'https://feature.example.com/', token: 'secret', project: 'my project' };
const config = { enabled: true, off_variant: null, rules: [], fallthrough: { variant: 'a' } };
const flag = (key, extra = {}) => ({ key, type: 'boolean', kind: 'release', description: '', tags: [], environments: { production: config }, ...extra });
const segment = (key) => ({ key, name: key, description: '', rule: { match: 'all', conditions: [{ attribute: 'a', operator: 'exists', values: [] }] } });
const plan = (flags, segments = []) => ({ source: 'unleash', flags, segments, remarks: [] });
const json = (body, status = 200) => new Response(JSON.stringify(body), { status });

/** `refuse` answers instead of the control plane, for the requests that it has an answer for. */
function server(refuse = () => undefined, environments = [{ key: 'production' }]) {
  const requests = [];
  const send = async (url, init) => {
    requests.push({ url, ...init });
    const path = new URL(url).pathname.replace('/api/v1/projects/my%20project', '').replace('/api/v1', '');
    const other = refuse(init.method, path);
    if (other) return other;
    if (init.method !== 'GET') return new Response('', { status: 200 });
    if (path === '/environments') return json(environments);
    if (path === '/flags' || path === '/segments') return json([]);
    return json({ environments: { production: { version: 4 }, live: { version: 7 } } });
  };
  return { send, requests };
}

test('the token is sent in the header, configurations with the version of the flag, and nothing follows a redirect', async () => {
  const { send, requests } = server(undefined, [{ key: 'live' }]);
  const long = '\u{1F600}'.repeat(1001);
  const outcome = await apply(plan([flag('a.b', { description: long, variants: { a: 'a' } })], [segment('s')]), target, { fetch: send, environments: { production: 'live' } });
  assert.deepEqual(outcome.configurations, []);
  const root = 'https://feature.example.com/api/v1';
  const project = `${root}/projects/my%20project`;
  assert.deepEqual(requests.map((r) => `${r.method} ${r.url}`), [
    `GET ${project}/flags`,
    `GET ${root}/environments`,
    `GET ${project}/segments`,
    `PUT ${project}/segments/s?version=0`,
    `POST ${project}/flags`,
    `GET ${project}/flags/a.b`,
    `PUT ${project}/flags/a.b/environments/live?version=7`,
  ]);
  for (const r of requests) {
    assert.equal(r.headers.Authorization, 'Bearer secret');
    assert.equal(r.redirect, 'error');
    assert.ok(!r.url.includes('secret'));
  }
  const created = JSON.parse(requests[4].body);
  assert.deepEqual(Object.keys(created), ['key', 'type', 'kind', 'description', 'tags', 'variants']);
  assert.equal(created.description, '\u{1F600}'.repeat(1000), 'cut between characters, not inside one');
});

test('a dry run writes nothing, and says what would be created', async () => {
  const { send, requests } = server();
  const outcome = await apply(plan([flag('f')], [segment('s')]), target, { fetch: send, dryRun: true });
  assert.deepEqual([outcome.segments.created, outcome.flags.created], [['s'], ['f']]);
  assert.ok(requests.every((r) => r.method === 'GET'));
});

test('two segments with one key: the second is refused, and no flag is made on a guess', async () => {
  const uses = { ...config, rules: [{ name: 'r', match: 'all', conditions: [{ attribute: '', operator: 'in_segment', values: ['s'] }], serve: { variant: 'on' } }] };
  const { send, requests } = server();
  const outcome = await apply(plan([flag('f', { environments: { production: uses } })], [segment('s'), segment('s')]), target, { fetch: send });
  assert.deepEqual(outcome.segments.created, ['s']);
  assert.match(outcome.segments.failed[0], /two segments/);
  assert.match(outcome.flags.failed[0], /f: the segment 's': two segments/);
  assert.ok(!requests.some((r) => r.method === 'POST'));
});

test('what cannot be set is listed with the reason, and the rest goes on', async () => {
  const refused = json({ error: { code: 'forbidden', message: 'Not for this token.' } }, 403);
  const answers = {
    'GET /flags/unread': new Response('<html>', { status: 500 }),
    'PUT /flags/unset/environments/production': refused,
    'POST /flags': undefined,
  };
  const { send } = server((method, path) => answers[`${method} ${path}`]);
  const two = { production: config, staging: config };
  const outcome = await apply(plan([flag('unread'), flag('unset'), flag('partly', { environments: two })]), target, {
    fetch: send,
    environments: {},
  }).catch((error) => error);
  // `staging` is not in the project, so nothing at all is created.
  assert.match(outcome.message, /no environment 'staging'\. It has: production\./);

  const other = server((method, path) => answers[`${method} ${path}`], [{ key: 'production' }, { key: 'staging' }]);
  const done = await apply(plan([flag('unread'), flag('unset'), flag('partly', { environments: two })]), target, { fetch: other.send });
  assert.deepEqual(done.flags.created, ['unread', 'unset', 'partly']);
  assert.deepEqual(done.configurations, [
    { flag: 'unread', environment: '*', problem: 'HTTP 500' },
    { flag: 'unset', environment: 'production', problem: 'Not for this token.' },
    // The flag that was made does not have this environment.
    { flag: 'partly', environment: 'staging', problem: 'the project has no such environment' },
  ]);
});

test('a project without environments is named as such, and a mapping is shown with its source', async () => {
  const { send } = server(undefined, []);
  await assert.rejects(apply(plan([flag('f')]), target, { fetch: send, environments: { production: 'prod' } }), /no environment 'prod' \(for 'production'\)\. It has: none\./);
});

test('an answer that is not JSON stops the run', async () => {
  for (const body of ['<html>sign in</html>', 'null']) {
    const { send, requests } = server(() => new Response(body, { status: 200 }));
    await assert.rejects(apply(plan([flag('f')]), target, { fetch: send }), /does not look like the API/);
    assert.equal(requests.length, 1);
  }
});

test('an address that is neither https nor on this computer is not called', async () => {
  const { send, requests } = server();
  for (const baseUrl of ['ftp://localhost', 'http://localhost.example.com', 'feature.example.com']) {
    await assert.rejects(apply(plan([]), { ...target, baseUrl }, { fetch: send }));
  }
  assert.equal(requests.length, 0);
  for (const baseUrl of ['http://localhost:1', 'http://[::1]:1']) await apply(plan([]), { ...target, baseUrl }, { fetch: send });
});
