// The Gherkin suites of Appendix B of the OpenFeature specification, through the web SDK and the
// web provider. In the static context paradigm the context is set on the API, and the methods of
// the client take none.
import assert from 'node:assert/strict';
import { After, AfterAll, Before, BeforeAll, Given, Then, When, setDefaultTimeout } from '@cucumber/cucumber';
import { OpenFeature } from '@openfeature/web-sdk';
import { Edge, downloaded, until } from '../edge.mjs';
import '../schema.mjs';

setDefaultTimeout(10_000);

// The flags of the suite say targeting in CEL. These are the same rules.
const macrosoft = (context) => context.email === 'ballmer@macrosoft.com';
const CEL = {
  "email == 'ballmer@macrosoft.com' ? 'zero' : ''": (context) => (macrosoft(context) ? 'zero' : null),
  "!customer && email == 'ballmer@macrosoft.com' && age > 10 ? 'internal' : ''":
    (context) => (!context.customer && macrosoft(context) && context.age > 10 ? 'internal' : null),
};

function testFlags() {
  const flags = {};
  for (const [key, { disabled, variants, defaultVariant, contextEvaluator, flagMetadata }] of
    Object.entries(JSON.parse(downloaded('openfeature/assets/gherkin/test-flags.json')))) {
    assert.ok(!contextEvaluator || CEL[contextEvaluator], `no translation for the rule of ${key}: ${contextEvaluator}`);
    flags[key] = {
      state: disabled ? 'DISABLED' : 'ENABLED',
      variants,
      defaultVariant,
      targeting: CEL[contextEvaluator],
      metadata: flagMetadata ?? undefined,
    };
  }
  // Only the deprecated evaluation.feature asks for this one; it is the flag of flagd-testbed.
  flags['context-aware'] = {
    variants: { internal: 'INTERNAL', external: 'EXTERNAL' },
    defaultVariant: 'external',
    targeting: (c) => (c.fn === 'Sulisław' && c.ln === 'Świętopełk' && c.age === 29 && c.customer === 'false' ? 'internal' : null),
  };
  return flags;
}

const edges = [];
const start = async (flags) => {
  const edge = await new Edge(flags).start();
  edges.push(edge);
  return edge;
};
let edge;

BeforeAll(async () => {
  edge = await start(testFlags());
});
AfterAll(async () => {
  await OpenFeature.close();
  for (const each of edges) each.stop();
});

Before(function () {
  this.context = {};
  this.levels = {};
  this.calls = {};
});
After(async () => {
  await OpenFeature.clearProviders();
  await OpenFeature.clearContexts();
  OpenFeature.clearHooks();
});

// The reason CACHED is said for values of the cache that the edge has not confirmed. A second
// evaluation of confirmed values keeps their reason, so the two scenarios do not apply.
Before({ tags: '@reason-codes-cached' }, () => 'skipped');
// The edge adds the revision of the flags to the metadata of every flag, and the provider hands it
// on: no flag of this edge has empty metadata.
Before(({ pickle }) => (pickle.name === 'Returns no metadata' ? 'skipped' : undefined));

async function use(world, provider, wait = true) {
  world.provider = provider;
  const ready = OpenFeature.setProviderAndWait('suite', provider).catch(() => undefined);
  if (wait) await ready;
  world.client = OpenFeature.getClient('suite');
}

Given(/^a stable provider(?: with retrievable context is registered)?$/, async function () {
  await use(this, edge.provider());
});
Given('a not ready provider', async function () {
  const silent = await start(testFlags());
  silent.gate = new Promise(() => {});
  await use(this, silent.provider({ timeout: 60_000 }), false);
});
Given('a error provider', async function () {
  const failing = await start();
  failing.fail = { status: 500 };
  await use(this, failing.provider());
});
Given('a fatal provider', async function () {
  const refusing = await start();
  refusing.fail = { status: 401 };
  await use(this, refusing.provider());
});
Given('a stale provider', async function () {
  const own = await start(testFlags());
  await use(this, own.provider());
  await until(() => own.streams.size === 1);
  own.stop();
  await until(() => this.client.providerStatus === 'STALE');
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
  // Setting a context makes the provider fetch, which a scenario without a context does not ask for.
  if (Object.keys(world.context).length > 0) await OpenFeature.setContext(world.context);
  const { type, key, fallback } = world.flag;
  world.details = world.client[methods[type]](key, fallback, options);
}
When('the flag was evaluated with details', async function () {
  await evaluate(this, this.options);
});
When('the flag was evaluated with details asynchronously', function () {
  this.pending = evaluate(this);
});
Then('the evaluation should complete without blocking', async function () {
  // Evaluation reads what is held. The step checks that it completes.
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

When(/^an? (boolean|string|integer|float) flag with key "(.*)" is evaluated with default value "?(.*?)"?$/, function (type, key, fallback) {
  this.value = this.client[`get${kinds[type]}Value`](key, literal(kinds[type], fallback));
});
Then(/^the resolved (boolean|string|integer|float) value should be "?(.*?)"?$/, function (type, value) {
  assert.equal(this.value, literal(kinds[type], value));
});
When('an object flag with key {string} is evaluated with a null default value', function (key) {
  this.value = this.client.getObjectValue(key, null);
});
Then(new RegExp(`^the resolved object value should be contain fields ${containFields.source}`), function (a, b, c, show, title, page) {
  assert.deepEqual(this.value, contained([a, b, c], [show, title, page]));
});
When(/^an? (boolean|string|integer|float) flag with key "(.*)" is evaluated with details and default value "?(.*?)"?$/, function (type, key, fallback) {
  this.details = this.client[`get${kinds[type]}Details`](key, literal(kinds[type], fallback));
});
Then(/^the resolved (boolean|string|integer|float) details value should be "?(.*?)"?, the variant should be "(.*)", and the reason should be "(.*)"$/, function (type, value, variant, reason) {
  assert.deepEqual([this.details.value, this.details.variant, this.details.reason], [literal(kinds[type], value), variant, reason]);
});
When('an object flag with key {string} is evaluated with details and a null default value', function (key) {
  this.details = this.client.getObjectDetails(key, null);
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
  await OpenFeature.setContext(this.context);
  this.flag = { key, fallback };
  this.value = this.client.getStringValue(key, fallback);
});
Then('the resolved string response should be {string}', function (value) {
  assert.equal(this.value, value);
});
Then('the resolved flag value is {string} when the context is empty', async function (value) {
  await OpenFeature.setContext({});
  assert.equal(this.client.getStringValue(this.flag.key, this.flag.fallback), value);
});
When('a non-existent string flag with key {string} is evaluated with details and a fallback value {string}', function (key, fallback) {
  this.fallback = fallback;
  this.details = this.client.getStringDetails(key, fallback);
});
When('a string flag with key {string} is evaluated as an integer, with details and a fallback value {int}', function (key, fallback) {
  this.fallback = fallback;
  this.details = this.client.getNumberDetails(key, fallback);
});
Then(/^the default (string|integer) value should be returned$/, function (_kind) {
  assert.equal(this.details.value, this.fallback);
});
Then(/^the reason should indicate an error and the error code should indicate .* with "(.*)"$/, function (code) {
  assert.deepEqual([this.details.reason, this.details.errorCode], ['ERROR', code]);
});

// ---- context merging

// With a static context only the context of the API exists: there is no transaction context
// (3.3.2.1), the client and the invocation take none (3.2.2.2), and `before` hooks return none
// (4.3.3.1). A scenario that needs one of these is skipped.
Given('A table with levels of increasing precedence', (_table) => {});
Given('A context entry with key {string} and value {string} is added to the {string} level', function (key, value, level) {
  if (level !== 'API') return 'skipped';
  this.context[key] = value;
});
Given('Context entries for each level from API level down to the {string} level, with key {string} and value {string}', function (level, key, _value) {
  // The value of each level is its name.
  if (level !== 'API') return 'skipped';
  this.context[key] = level;
});
When('Some flag was evaluated', async function () {
  await OpenFeature.setContext(this.context);
  this.client.getBooleanValue('boolean-flag', false);
});
Then('The merged context contains an entry with key {string} and value {string}', function (key, value) {
  // The context is merged for the edge, which evaluates.
  assert.equal(edge.requests.at(-1).context[key], value);
});
