// Real answers of the edge against the published OFREP description.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { before, test } from 'node:test';
import Ajv from 'ajv/dist/2020.js';
import formats from 'ajv-formats';
import { parse } from 'yaml';
import { Session, adminPassword, edge, evaluate, unique, until, variant } from '../lib.mjs';

const description = parse(readFileSync(new URL('../../../.conformance/ofrep.yaml', import.meta.url), 'utf8'));
// The published schema refuses every answer: a flag must match exactly one of
// the value types, but `codeDefaultFlag` matches all of them and an integer is
// also a float. This keeps the meaning: at most one value, of a known type.
const schemas = description.components.schemas;
schemas.codeDefaultFlag = { not: { required: ['value'] } };
schemas.floatFlag = { type: 'object', required: ['value'], properties: { value: { type: 'number', not: { type: 'integer' } } } };

const ajv = formats(new Ajv({ strict: false, allErrors: true }));
ajv.addSchema({ $id: 'ofrep', ...description });
function valid(schema, value) {
  const check = ajv.getSchema(`ofrep#/components/schemas/${schema}`);
  assert.ok(check(value), `${schema}: ${ajv.errorsText(check.errors)}\n${JSON.stringify(value, null, 2)}`);
}
/** The schema of a status in the description of the address. */
function answer(path, status, body) {
  const { responses } = description.paths[path].post;
  assert.ok(responses[status], `${path} does not know ${status}`);
  const schema = responses[status].content?.['application/json'].schema.$ref.split('/').at(-1);
  if (schema) valid(schema, body);
}
const ONE = '/ofrep/v1/evaluate/flags/{key}';
const ALL = '/ofrep/v1/evaluate/flags';
const project = unique('ofrep');
let admin, keys;

function post(path, key, body) {
  return fetch(edge[0] + path, {
    method: 'POST',
    headers: { 'Content-Type': 'application/json', ...(key && { Authorization: `Bearer ${key}` }) },
    body: typeof body === 'string' ? body : JSON.stringify(body),
  });
}

before(async () => {
  admin = await Session.login('admin', adminPassword);
  const metadata = { team: 'pay', tier: 2, critical: true };
  const seen = { client_visible: true };
  keys = await admin.project(project, [
    { key: 'bool', type: 'boolean', metadata, ...seen },
    { key: 'text', type: 'string', variants: { empty: '' }, ...seen },
    { key: 'int', type: 'number', variants: { a: 42 }, ...seen },
    { key: 'float', type: 'number', variants: { a: 0.5 }, ...seen },
    { key: 'object', type: 'object', variants: { a: { deep: [1, null] } }, ...seen },
    { key: 'split', type: 'boolean', ...seen },
    { key: 'off', type: 'boolean', ...seen },
    { key: 'open', type: 'boolean', ...seen },
    { key: 'broken', type: 'boolean', ...seen },
  ]);
  await admin.configure(project, 'bool', {
    enabled: true, fallthrough: { variant: 'off' },
    rules: [{ conditions: [{ attribute: 'plan', operator: 'one_of', values: ['pro'] }], serve: { variant: 'on' } }],
  });
  await admin.configure(project, 'text', variant('empty'));
  for (const flag of ['int', 'float', 'object']) await admin.configure(project, flag, variant('a'));
  await admin.configure(project, 'split', {
    enabled: true, fallthrough: { split: [{ variant: 'on', weight: 50_000 }, { variant: 'off', weight: 50_000 }] },
  });
  await admin.configure(project, 'open', variant(null));
  await admin.configure(project, 'broken', { ...variant('on'), custom: { cat: ['nobody'] } });
  await until('flags on the edge', async () => (await evaluate(edge[0], keys.server, 'broken')).body?.errorCode === 'GENERAL');
});

test('every kind of flag has a valid answer', async () => {
  const context = { targetingKey: 'u' };
  const reasons = {};
  for (const flag of ['bool', 'text', 'int', 'float', 'object', 'split', 'off', 'open', 'broken', 'missing']) {
    const response = await post(`${ALL}/${flag}`, keys.server, { context });
    const body = await response.json();
    answer(ONE, response.status, body);
    assert.equal(body.key, flag);
    reasons[flag] = body.reason ?? body.errorCode;
  }
  assert.deepEqual(reasons, {
    bool: 'UNKNOWN', text: 'STATIC', int: 'STATIC', float: 'STATIC', object: 'STATIC', split: 'SPLIT',
    off: 'DISABLED', open: 'UNKNOWN', broken: 'GENERAL', missing: 'FLAG_NOT_FOUND',
  });

  const response = await post(ALL, keys.client, { context });
  const body = await response.json();
  answer(ALL, response.status, body);
  assert.equal(body.flags.length, 9);
  const match = body.flags.find((f) => f.key === 'bool');
  assert.deepEqual([match.metadata.team, match.metadata.tier, match.metadata.critical], ['pay', 2, true]);
});

test('errors and unchanged results', async () => {
  for (const path of [ONE, ALL]) {
    const address = path.replace('{key}', 'bool');
    for (const [body, code] of [['{', 'PARSE_ERROR'], [{ context: { targetingKey: 1 } }, 'INVALID_CONTEXT']]) {
      const response = await post(address, keys.server, body);
      assert.equal(response.status, 400);
      const error = await response.json();
      answer(path, 400, error);
      assert.equal(error.errorCode, code);
    }
    for (const key of [undefined, 'bfs_wrong']) {
      const { status } = await post(address, key, { context: {} });
      assert.equal(status, 401);
      answer(path, status);
    }
  }
});

test('the event stream says what to fetch, and a refetch gets it from every replica', async () => {
  const { eventStreams } = await (await post(ALL, keys.client, { context: {} })).json();
  const stream = await fetch(edge[0] + eventStreams[0].endpoint.requestUri);
  assert.match(stream.headers.get('content-type'), /^text\/event-stream/);
  const reader = stream.body.pipeThrough(new TextDecoderStream()).getReader();
  const event = (async () => {
    for (let text = ''; ;) {
      const { value, done } = await reader.read();
      assert.ok(!done, 'the stream ended');
      text += value;
      // The first event only says that the stream is open.
      const data = [...text.matchAll(/^data: ?(.+)\n/gm)].map((m) => JSON.parse(m[1]))
        .find((d) => d.type !== 'connected');
      if (data) return data;
    }
  })();
  await admin.configure(project, 'text', { ...variant('empty'), enabled: false, off_variant: null });
  const data = await event;
  valid('sseEventData', data);
  assert.equal(data.type, 'refetchEvaluation');
  assert.ok(Math.abs(data.lastModified - Date.now() / 1000) < 60, String(data.lastModified));
  await reader.cancel();

  const query = new URLSearchParams({ flagConfigEtag: data.etag, flagConfigLastModified: data.lastModified });
  for (const base of edge.slice(0, 2)) {
    const response = await fetch(`${base}${ALL}?${query}`, {
      method: 'POST', headers: { 'X-API-Key': keys.client, 'Content-Type': 'application/json' }, body: '{"context":{}}',
    });
    const { metadata, flags } = await response.json();
    assert.ok(metadata.revision >= Number(data.etag));
    assert.equal(flags.find((f) => f.key === 'text').reason, 'DISABLED');
  }
});
