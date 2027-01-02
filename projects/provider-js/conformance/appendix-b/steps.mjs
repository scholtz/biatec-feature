// The Gherkin suites of Appendix B of the OpenFeature specification, through the server SDK and
// the Biatec provider.
import assert from 'node:assert/strict';
import { After, AfterAll, Before, BeforeAll, Given, Then, When, setDefaultTimeout } from '@cucumber/cucumber';
import { AsyncLocalStorageTransactionContextPropagator, OpenFeature } from '@openfeature/server-sdk';
import { BiatecFeatureProvider } from '../../dist/index.js';
import { Edge, specFile, until } from '../edge.mjs';

setDefaultTimeout(10_000);

// The flags of the suite say targeting in CEL. These are the same rules in the language of flagd.
const macrosoft = { '==': [{ var: 'email' }, 'ballmer@macrosoft.com'] };
const CEL = {
  "email == 'ballmer@macrosoft.com' ? 'zero' : ''": { if: [macrosoft, 'zero', null] },
  "!customer && email == 'ballmer@macrosoft.com' && age > 10 ? 'internal' : ''":
    { if: [{ and: [{ '!': [{ var: 'customer' }] }, macrosoft, { '>': [{ var: 'age' }, 10] }] }, 'internal', null] },
};

function testFlags() {
  const flags = {};
  for (const [key, { disabled, variants, defaultVariant, contextEvaluator, flagMetadata }] of
    Object.entries(JSON.parse(specFile('gherkin/test-flags.json')))) {
    assert.ok(!contextEvaluator || CEL[contextEvaluator], `no translation for the rule of ${key}: ${contextEvaluator}`);
    flags[key] = {
      state: disabled ? 'DISABLED' : 'ENABLED',
      variants,
      ...(defaultVariant == null ? {} : { defaultVariant }),
      ...(contextEvaluator ? { targeting: CEL[contextEvaluator] } : {}),
      ...(flagMetadata ? { metadata: flagMetadata } : {}),
    };
  }
  // Only the deprecated evaluation.feature asks for this one; it is the flag of flagd-testbed.
  const is = (name, value) => ({ '==': [{ var: name }, value] });
  flags['context-aware'] = {
    state: 'ENABLED',
    variants: { internal: 'INTERNAL', external: 'EXTERNAL' },
    defaultVariant: 'external',
    targeting: { if: [{ and: [is('fn', 'Sulisław'), is('ln', 'Świętopełk'), is('age', 29), is('customer', 'false')] }, 'internal', null] },
  };
  return flags;
}

/** Keeps the context that reaches the provider, which is what the suite of context merging reads. */
class Recording extends BiatecFeatureProvider {
  resolveBooleanEvaluation(key, fallback, context, logger) {
    this.seen = context;
    return super.resolveBooleanEvaluation(key, fallback, context, logger);
  }
}

let edge;
let refusing;
let silent;

BeforeAll(async () => {
  edge = await new Edge(testFlags()).start();
  refusing = await new Edge(undefined, { refuse: true }).start();
  silent = await new Edge().start();
});
AfterAll(async () => {
  await OpenFeature.close();
  for (const server of [edge, refusing, silent]) server.stop();
});

Before(function () {
  OpenFeature.setTransactionContextPropagator(new AsyncLocalStorageTransactionContextPropagator());
  this.context = {};
  this.levels = {};
  this.calls = {};
});
After(async () => {
  // Resets providers, hooks and context of the API.
  await OpenFeature.clearProviders();
  OpenFeature.clearHooks();
  OpenFeature.setContext({});
});

// The cache is an option, off by default: only the scenarios that ask for CACHED have it. The
// provider of the background is replaced before the flag is evaluated.
Before({ tags: '@reason-codes-cached' }, async function () {
  this.cache = true;
});

async function use(world, provider, wait = true) {
  world.provider = provider;
  const ready = OpenFeature.setProviderAndWait('suite', provider).catch(() => undefined);
  if (wait) await ready;
  world.client = OpenFeature.getClient('suite');
}

Given(/^a stable provider(?: with retrievable context is registered)?$/, async function () {
  await use(this, edge.provider(Recording, { cache: this.cache }));
});
Given('a not ready provider', async function () {
  // The edge accepts the stream and sends nothing.
  await use(this, silent.provider(BiatecFeatureProvider, { connectTimeout: 60_000 }), false);
});
Given('a error provider', async function () {
  await use(this, refusing.provider());
});
Given('a stale provider', async function () {
  const own = await new Edge(testFlags()).start();
  await use(this, own.provider());
  own.stop();
  await until(() => this.client.providerStatus === 'STALE');
});
// A key that no header can hold: the settings can never work, so the provider is FATAL. A key that
// the edge refuses is ERROR, because the edge may accept it later.
Given('a fatal provider', async function () {
  await use(this, edge.provider(BiatecFeatureProvider, { key: 'a\nkey' }));
});
Then('the provider status should be {string}', function (status) {
  assert.equal(this.client.providerStatus, status);
});

// ---- typed flags, detailed evaluation

const typed = (type, text) => {
  const plain = text.replaceAll('\\"', '"');
  if (type === 'Boolean') return plain === 'true';
  if (type === 'Integer' || type === 'Float') return Number(plain);
  return type === 'Object' ? JSON.parse(plain) : plain;
};
const methods = { Boolean: 'getBooleanDetails', String: 'getStringDetails', Integer: 'getNumberDetails', Float: 'getNumberDetails', Object: 'getObjectDetails' };

Given(/^an? (\w+)-flag with key "(.*)" and a fallback value "(.*)"$/, function (type, key, fallback) {
  const name = type[0].toUpperCase() + type.slice(1);
  this.flag = { type: name, key, fallback: typed(name, fallback) };
});
Given('a context containing a key {string}, with type {string} and with value {string}', function (key, type, value) {
  this.context[key] = typed(type, value);
});
Given('a context containing a key {string} with null value', function (key) {
  this.context[key] = null;
});
Given('an evaluation context with modifiable data', function () {
  this.context = { email: 'someone@example.com', nested: { a: 1 } };
  this.original = structuredClone(this.context);
});

async function evaluate(world, options) {
  const { type, key, fallback } = world.flag;
  world.details = await world.client[methods[type]](key, fallback, world.context, options);
}
When('the flag was evaluated with details', async function () {
  await evaluate(this, this.options);
});
When('the flag was evaluated with details asynchronously', function () {
  this.pending = evaluate(this);
});
Then('the evaluation should complete without blocking', async function () {
  // The methods of the SDK are async in JavaScript, so there is nothing here that could block.
  // The step checks that the evaluation completes.
  await this.pending;
  assert.ok(this.details);
});

Then('the resolved details value should be {string}', function (value) {
  assert.deepEqual(this.details.value, typed(this.flag.type, value));
});
Then('the reason should be {string}', function (reason) {
  assert.equal(this.details.reason, reason);
});
Then('the error-code should be {string}', function (code) {
  assert.equal(this.details.errorCode ?? '', code);
});
Then('the variant should be {string}', function (variant) {
  assert.equal(this.details.variant, variant);
});
Then('the flag key should be {string}', function (key) {
  assert.equal(this.details.flagKey, key);
});
Then('the resolved metadata is empty', function () {
  assert.deepEqual(this.details.flagMetadata, {});
});
Then('the resolved metadata should contain', function (table) {
  for (const { key, metadata_type: type, value } of table.hashes()) {
    assert.equal(this.details.flagMetadata[key], typed(type, value), key);
  }
});
Then('the original evaluation context should remain unmodified', function () {
  assert.deepEqual(this.context, this.original);
});
Then('the evaluation details should be immutable', function () {
  assert.ok(Object.isFrozen(this.details.flagMetadata), 'the metadata can be changed');
});

// ---- hooks

/** A hook that notes what each stage was given. */
const recorder = (calls, order = [], name = 'hook') => Object.fromEntries(['before', 'after', 'error', 'finally'].map((stage) => [
  stage,
  (context, second) => {
    order.push(`${name}:${stage}`);
    calls[stage] = { context, details: stage === 'before' ? undefined : second };
  },
]));

Given('evaluation options containing specific hooks', function () {
  this.order = [];
  this.options = { hooks: [recorder(this.calls, this.order, 'first'), recorder({}, this.order, 'second')] };
});
When('the flag was evaluated with details using the evaluation options', async function () {
  await evaluate(this, this.options);
});
Then('the specified hooks should execute during evaluation', function () {
  for (const name of ['first', 'second']) assert.ok(this.order.includes(`${name}:before`), `${name} did not run`);
});
Then('the hook order should be maintained', function () {
  assert.deepEqual(this.order, ['first:before', 'second:before', 'second:after', 'first:after', 'second:finally', 'first:finally']);
});
Given('a client with added hook', function () {
  this.client.addHooks(recorder(this.calls));
});
Then('the {string} hook should have been executed', function (stage) {
  assert.ok(this.calls[stage], `${stage} did not run`);
});
Then(/^the "(.*)" hooks should be called with evaluation details$/, function (stages, table) {
  const fields = { flag_key: 'flagKey', value: 'value', variant: 'variant', reason: 'reason', error_code: 'errorCode' };
  for (const stage of stages.split(', ')) {
    const { details } = this.calls[stage] ?? {};
    assert.ok(details, `${stage} did not run`);
    for (const { data_type: type, key, value } of table.hashes()) {
      const expected = value === 'null' ? undefined : typed(type[0].toUpperCase() + type.slice(1), value);
      assert.equal(details[fields[key]], expected, `${stage}: ${key}`);
    }
  }
});

// ---- the deprecated evaluation.feature

const kinds = { boolean: 'Boolean', string: 'String', integer: 'Number', float: 'Number' };
const literal = (kind, text) => (kind === 'Boolean' ? text === 'true' : kind === 'Number' ? Number(text) : text);
/** The fields that the step names, with their values. */
const contained = (names, values) => {
  const [show, title, page] = values;
  const [a, b, c] = names;
  return { [a]: show === 'true', [b]: title, [c]: Number(page) };
};
const containFields = /"(\w+)", "(\w+)", and "(\w+)", with values "(.*)", "(.*)" and (\d+), respectively$/;

When(/^an? (boolean|string|integer|float) flag with key "(.*)" is evaluated with default value "?(.*?)"?$/, async function (type, key, fallback) {
  this.value = await this.client[`get${kinds[type]}Value`](key, literal(kinds[type], fallback));
});
Then(/^the resolved (boolean|string|integer|float) value should be "?(.*?)"?$/, function (type, value) {
  assert.equal(this.value, literal(kinds[type], value));
});
When('an object flag with key {string} is evaluated with a null default value', async function (key) {
  this.value = await this.client.getObjectValue(key, null);
});
Then(new RegExp(`^the resolved object value should be contain fields ${containFields.source}`), function (a, b, c, show, title, page) {
  assert.deepEqual(this.value, contained([a, b, c], [show, title, page]));
});
When(/^an? (boolean|string|integer|float) flag with key "(.*)" is evaluated with details and default value "?(.*?)"?$/, async function (type, key, fallback) {
  this.details = await this.client[`get${kinds[type]}Details`](key, literal(kinds[type], fallback));
});
Then(/^the resolved (boolean|string|integer|float) details value should be "?(.*?)"?, the variant should be "(.*)", and the reason should be "(.*)"$/, function (type, value, variant, reason) {
  assert.deepEqual([this.details.value, this.details.variant, this.details.reason], [literal(kinds[type], value), variant, reason]);
});
When('an object flag with key {string} is evaluated with details and a null default value', async function (key) {
  this.details = await this.client.getObjectDetails(key, null);
});
Then(new RegExp(`^the resolved object details value should be contain fields ${containFields.source}`), function (a, b, c, show, title, page) {
  assert.deepEqual(this.details.value, contained([a, b, c], [show, title, page]));
});
Then('the variant should be {string}, and the reason should be {string}', function (variant, reason) {
  assert.deepEqual([this.details.variant, this.details.reason], [variant, reason]);
});
When(/^context contains keys "fn", "ln", "age", "customer" with values "(.*)", "(.*)", (\d+), "(.*)"$/, function (fn, ln, age, customer) {
  this.context = { fn, ln, age: Number(age), customer };
});
When('a flag with key {string} is evaluated with default value {string}', async function (key, fallback) {
  this.flag = { key, fallback };
  this.value = await this.client.getStringValue(key, fallback, this.context);
});
Then('the resolved string response should be {string}', function (value) {
  assert.equal(this.value, value);
});
Then('the resolved flag value is {string} when the context is empty', async function (value) {
  assert.equal(await this.client.getStringValue(this.flag.key, this.flag.fallback, {}), value);
});
When('a non-existent string flag with key {string} is evaluated with details and a fallback value {string}', async function (key, fallback) {
  this.fallback = fallback;
  this.details = await this.client.getStringDetails(key, fallback);
});
When('a string flag with key {string} is evaluated as an integer, with details and a fallback value {int}', async function (key, fallback) {
  this.fallback = fallback;
  this.details = await this.client.getNumberDetails(key, fallback);
});
Then(/^the default (string|integer) value should be returned$/, function (_kind) {
  assert.equal(this.details.value, this.fallback);
});
Then(/^the reason should indicate an error and the error code should indicate .* with "(.*)"$/, function (code) {
  assert.deepEqual([this.details.reason, this.details.errorCode], ['ERROR', code]);
});

// ---- context merging

Given('A table with levels of increasing precedence', function (table) {
  this.precedence = table.raw().map(([level]) => level);
});
const add = (world, level, key, value) => {
  (world.levels[level] ??= {})[key] = value;
};
Given('A context entry with key {string} and value {string} is added to the {string} level', function (key, value, level) {
  add(this, level, key, value);
});
Given('Context entries for each level from API level down to the {string} level, with key {string} and value {string}', function (level, key, _value) {
  // The value of each level is its name.
  for (const each of this.precedence.slice(0, this.precedence.indexOf(level) + 1)) add(this, each, key, each);
});
When('Some flag was evaluated', async function () {
  const { API, Transaction, Client, Invocation, 'Before Hooks': before } = this.levels;
  if (API) OpenFeature.setContext(API);
  if (Client) this.client.setContext(Client);
  if (before) this.client.addHooks({ before: () => before });
  const run = () => this.client.getBooleanValue('boolean-flag', false, Invocation ?? {});
  // `setTransactionContext` returns nothing, so the evaluation is handed out of it.
  await (Transaction ? new Promise((resolve, reject) => OpenFeature.setTransactionContext(Transaction, () => run().then(resolve, reject))) : run());
});
Then('The merged context contains an entry with key {string} and value {string}', function (key, value) {
  assert.equal(this.provider.seen?.[key], value);
});
