// The OpenFeature Remote Evaluation Protocol, checked with plain requests and
// the published description of the protocol.
import { readFileSync } from 'node:fs';
import { isDeepStrictEqual } from 'node:util';
import Ajv from 'ajv/dist/2020.js';
import formats from 'ajv-formats';
import { parse } from 'yaml';
import { until } from './docker.mjs';

const ONE = '/ofrep/v1/evaluate/flags/{key}';
const ALL = '/ofrep/v1/evaluate/flags';
const description = parse(readFileSync(new URL('../../.conformance/ofrep.yaml', import.meta.url), 'utf8'));
// The published schema refuses every answer, see ../e2e/tests/ofrep.test.mjs.
const { schemas } = description.components;
schemas.codeDefaultFlag = { not: { required: ['value'] } };
schemas.floatFlag = { type: 'object', required: ['value'], properties: { value: { type: 'number', not: { type: 'integer' } } } };
const ajv = formats(new Ajv({ strict: false, allErrors: true }));
ajv.addSchema({ $id: 'ofrep', ...description });

/** What is wrong with an answer, or undefined. */
function problem(path, status, body) {
  const response = description.paths[path].post.responses[status];
  if (!response) return `status ${status} is not in the description`;
  const reference = response.content?.['application/json']?.schema.$ref;
  if (!reference) return undefined;
  const check = ajv.getSchema(`ofrep${reference}`);
  return check(body) ? undefined : ajv.errorsText(check.errors.slice(0, 3));
}

export async function checkOfrep({ url, headers = {}, context = { targetingKey: 'user-1' } }) {
  const post = async (path, body, more = {}) => {
    const response = await fetch(url + path, {
      method: 'POST', headers: { 'Content-Type': 'application/json', ...headers, ...more },
      body: typeof body === 'string' ? body : JSON.stringify(body),
    });
    const text = await response.text();
    let json;
    try { json = JSON.parse(text); } catch { json = text; }
    if (process.env.RAW) console.error(`${path} ${JSON.stringify(body)}\n  ${response.status} ${text}`);
    return { status: response.status, body: json, headers: response.headers };
  };
  const one = (key, attributes = {}) => post(ONE.replace('{key}', key), { context: { ...context, ...attributes } });
  await until('OFREP', async () => (await one('live')).body?.value === 'one', 60_000);

  const results = {};
  const record = (id, observed) => { results[id] = observed === undefined ? { result: 'pass' } : { result: 'differs', observed: String(observed).slice(0, 400) }; };

  const values = { on: true, text: 'hello', integer: 42, decimal: 0.5, object: { list: [1, 'x'] } };
  const wrong = [], invalid = [];
  for (const [key, value] of Object.entries(values)) {
    const answer = await one(key);
    if (!isDeepStrictEqual(answer.body?.value, value)) wrong.push(`${key}: ${JSON.stringify(answer.body?.value)}`);
  }
  record('values', wrong.length ? wrong.join('; ') : undefined);

  // `plan` has a rule for "pro", so the second round asks for an answer without a matching rule.
  for (const plan of ['pro', 'free']) {
    for (const key of plan === 'pro' ? [...Object.keys(values), 'plan', 'split', 'off'] : ['plan']) {
      const answer = await one(key, { plan });
      const found = answer.status === 200 ? problem(ONE, 200, answer.body) : `status ${answer.status}`;
      if (found) invalid.push(`${key}${plan === 'free' ? ' without a matching rule' : ''}: ${found}`);
    }
  }
  record('single', invalid.length ? invalid.join('; ') : undefined);

  const all = await post(ALL, { context });
  record('bulk', all.status === 200 ? problem(ALL, 200, all.body) : `status ${all.status}`);

  const tag = all.headers.get('etag');
  if (!tag) record('unchanged', 'no ETag');
  else {
    const again = await post(ALL, { context }, { 'If-None-Match': tag });
    record('unchanged', again.status === 304 ? undefined : `status ${again.status}`);
  }

  const missing = await one('missing');
  record('missing', missing.status === 404 && missing.body?.errorCode === 'FLAG_NOT_FOUND'
    ? problem(ONE, 404, missing.body) : `status ${missing.status}, ${JSON.stringify(missing.body)}`);
  const broken = await post(ONE.replace('{key}', 'text'), '{');
  record('broken', broken.status === 400 ? problem(ONE, 400, broken.body) : `status ${broken.status}, ${JSON.stringify(broken.body)}`);
  record('stream', all.body?.eventStreams?.length ? undefined : 'no event stream in the answer');
  return results;
}
