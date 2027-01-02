// The answers of the server of the tests are held against the published description of OFREP, as
// the answers of the real edge are by projects/e2e/tests/ofrep.test.mjs.
import assert from 'node:assert/strict';
import Ajv from 'ajv/dist/2020.js';
import formats from 'ajv-formats';
import { parse } from 'yaml';
import { Edge, downloaded } from './edge.mjs';

const description = parse(downloaded('ofrep.yaml'));
// The published schema refuses every answer: a flag must match exactly one of the value types, but
// `codeDefaultFlag` matches all of them and an integer is also a float.
const schemas = description.components.schemas;
schemas.codeDefaultFlag = { not: { required: ['value'] } };
schemas.floatFlag = { type: 'object', required: ['value'], properties: { value: { type: 'number', not: { type: 'integer' } } } };
const ajv = formats(new Ajv({ strict: false, allErrors: true }));
ajv.addSchema({ $id: 'ofrep', ...description });
const answer = description.paths['/ofrep/v1/evaluate/flags'].post.responses[200].content['application/json'].schema.$ref.split('/').at(-1);
const check = ajv.getSchema(`ofrep#/components/schemas/${answer}`);

Edge.check = (body) => assert.ok(check(body), `not an OFREP answer: ${ajv.errorsText(check.errors)}\n${JSON.stringify(body)}`);
