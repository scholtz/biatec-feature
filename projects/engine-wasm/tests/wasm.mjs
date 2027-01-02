// Runs the built module as a host does: the shared vectors, and what only the module can show.
// This is also the reference for hosts in other languages. Needs Node.js 22 or newer.
// Usage: node projects/engine-wasm/tests/wasm.mjs [path of the module]
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const file = process.argv[2] ?? new URL('../module/biatec_engine.wasm', import.meta.url);
const module = new WebAssembly.Module(readFileSync(file));
const vectors = JSON.parse(readFileSync(new URL('vectors.json', import.meta.url), 'utf8'));

assert.deepEqual(WebAssembly.Module.imports(module), [], 'the module imports nothing');

function instance() {
  const { exports } = new WebAssembly.Instance(module, {});
  const call = (name, text) => {
    const input = new TextEncoder().encode(text);
    const pointer = input.length === 0 ? 0 : exports.biatec_alloc(input.length) >>> 0;
    assert.ok(pointer !== 0 || input.length === 0, 'no memory');
    // The memory may have grown, and with it the buffer may be a new one.
    new Uint8Array(exports.memory.buffer, pointer, input.length).set(input);
    // The result is a u64, which JavaScript hands over as a signed number.
    const packed = BigInt.asUintN(64, exports[name](pointer, input.length));
    exports.biatec_free(pointer, input.length);
    const bytes = new Uint8Array(exports.memory.buffer, Number(packed >> 32n), Number(packed & 0xffffffffn));
    return JSON.parse(new TextDecoder().decode(bytes));
  };
  return { exports, load: (text) => call('biatec_load', text), evaluate: (request) => call('biatec_evaluate', JSON.stringify(request)), evaluateText: (text) => call('biatec_evaluate', text) };
}

function comparable({ errorMessage, ...answer }) {
  if (answer.error) return { error: answer.error.code };
  if (answer.invalid) answer.invalid = Object.keys(answer.invalid).sort();
  return answer;
}

let cases = 0;
assert.equal(instance().exports.biatec_abi_version(), vectors.abi);
for (const suite of vectors.suites) {
  const engine = instance();
  for (const [index, step] of suite.steps.entries()) {
    const answer =
      step.load !== undefined ? engine.load(JSON.stringify(step.load))
      : step.loadText !== undefined ? engine.load(step.loadText)
      : step.evaluateText !== undefined ? engine.evaluateText(step.evaluateText)
      : engine.evaluate(step.evaluate);
    assert.deepEqual(comparable(answer), step.expect, `${suite.name} #${index}`);
    cases++;
  }
}

// Limits of the input.
const engine = instance();
assert.equal(engine.exports.biatec_alloc(0), 0);
assert.equal(engine.exports.biatec_alloc(4 * 1024 * 1024 + 1), 0);
assert.equal(engine.exports.biatec_alloc(-1), 0);
engine.exports.biatec_free(0, 0);
assert.equal(engine.load('').error.code, 'PARSE_ERROR');
assert.equal(engine.load(' '.repeat(3 * 1024 * 1024)).error.code, 'PARSE_ERROR');

// Each evaluator uses the next one twice. The flags that are too large are errors, the others work, also
// when the same is loaded again while the first one is still held.
const evaluators = { e40: true };
for (let i = 0; i < 40; i++) evaluators[`e${i}`] = { or: [{ $ref: `e${i + 1}` }, { $ref: `e${i + 1}` }] };
const flag = (targeting) => ({ state: 'ENABLED', variants: { true: 1, false: 2 }, defaultVariant: 'false', targeting });
const hostile = (first) =>
  JSON.stringify({ $evaluators: evaluators, flags: { fine: flag({ '==': [first, first] }), grown: flag({ $ref: 'e24' }), large: flag({ $ref: 'e23' }) } });
for (const first of [1, 2, 3]) {
  const answer = engine.load(hostile(first));
  // `grown` takes most of the memory that is allowed, `large` more than that.
  assert.deepEqual(Object.keys(answer.invalid), ['large']);
  assert.ok(engine.evaluate({ flag: 'grown', now: 0 }).reason);
  assert.equal(engine.evaluate({ flag: 'large', now: 0 }).errorCode, 'PARSE_ERROR');
  assert.equal(engine.evaluate({ flag: 'fine', now: 0 }).value, 1);
}

// Long names that every flag would hold a copy of: of nested metadata, of an operator, of an evaluator.
const long = 'x'.repeat(900_000);
const many = (targeting) => Object.fromEntries(Array.from({ length: 5000 }, (_, i) => [`f${i}`, flag(targeting)]));
for (const [name, document, least] of [
  ['metadata', { flags: many(undefined), metadata: { nested: { deeper: [{ [long]: 1 }] } } }, 4800],
  ['operator', { flags: many({ $ref: 'bad' }), $evaluators: { bad: { [long]: 1 } } }, 5000],
  ['evaluator', { flags: many({ $ref: 'bad' }), $evaluators: { bad: { $ref: long } } }, 5000],
]) {
  const hostileEngine = instance();
  for (let round = 0; round < 2; round++) {
    const answer = hostileEngine.load(JSON.stringify({ ...document, $comment: round }));
    assert.ok(Object.keys(answer.invalid).length >= least, name);
    assert.ok(JSON.stringify(answer.invalid).length < 5000 * 400, `${name}: the answer is bounded`);
    assert.equal(hostileEngine.evaluate({ flag: 'f1', now: 0 }).reason === undefined, false);
  }
}

// A length above the limit is refused, whatever the pointer.
{
  const { exports } = instance();
  const packed = BigInt.asUintN(64, exports.biatec_load(8, 4 * 1024 * 1024 + 1));
  const bytes = new Uint8Array(exports.memory.buffer, Number(packed >> 32n), Number(packed & 0xffffffffn));
  assert.equal(JSON.parse(new TextDecoder().decode(bytes)).error.code, 'PARSE_ERROR');
}

// The deepest rule, and the deepest value that a loop may build: neither overflows the stack.
let deep = true;
for (let i = 0; i < 63; i++) deep = { '!': deep };
const nest = { reduce: [Array(2000).fill(1), [{ var: 'accumulator' }], 0] };
engine.load(JSON.stringify({ flags: { deep: flag(deep), nest: flag(nest) } }));
assert.ok(engine.evaluate({ flag: 'deep', now: 0 }).reason);
assert.equal(engine.evaluate({ flag: 'nest', now: 0 }).reason, 'ERROR');
let context = 1;
for (let i = 0; i < 100; i++) context = [context];
assert.ok(engine.evaluate({ flag: 'deep', context: { context }, now: 0 }).reason);

// Loops in loops end with an error.
let loops = 1;
for (let i = 0; i < 20; i++) loops = { map: [Array(100).fill(1), loops] };
engine.load(JSON.stringify({ flags: { loops: flag(loops) } }));
assert.equal(engine.evaluate({ flag: 'loops', now: 0 }).errorCode, 'GENERAL');

// What the documentation says a cap of 1 GiB holds: documents near the limits, loaded again and
// again, then the context that takes the most memory for its size.
const full = instance();
const referring = Object.fromEntries(Array.from({ length: 5000 }, (_, i) => [`f${i}`, flag({ $ref: 's' })]));
for (let round = 0; round < 3; round++) {
  const answer = full.load(JSON.stringify({ flags: referring, $evaluators: { s: { in: [{ var: 'x' }, Array(300_000).fill(1)] } }, metadata: { m: 'z'.repeat(500_000), round } }));
  assert.ok(Object.keys(answer.invalid).length > 0, 'near the limit');
}
const objects = Array(Math.floor((4 * 1024 * 1024 - 100) / 8)).fill('{"a":1}');
assert.ok(full.evaluateText(`{"flag":"f1","now":0,"context":{"c":[${objects}]}}`).reason !== 'ERROR');
const peak = full.exports.memory.buffer.byteLength >> 20;
assert.ok(peak < 1024, `${peak} MiB`);

console.log(`peak ${peak} MiB; ${cases} steps of the vectors and the limits passed; memory ${engine.exports.memory.buffer.byteLength >> 20} MiB`);
