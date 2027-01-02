// The provider conformance suite of the specification (assets/provider-tck), which is experimental
// and newer than version 0.9.0, through the web SDK and the web provider.
import assert from 'node:assert/strict';
import { After, AfterAll, Before, BeforeAll, Given, Then, When, setDefaultTimeout } from '@cucumber/cucumber';
import { OpenFeature, ProviderEvents } from '@openfeature/web-sdk';
import { Edge, downloaded, until } from '../edge.mjs';
import '../schema.mjs';

setDefaultTimeout(20_000);

// The canonical set has one rule, in the language of flagd: the targeting key is the one value.
function canonical() {
  const { flags } = JSON.parse(downloaded('openfeature/assets/provider-tck/flags/canonical-flags.json'));
  for (const [key, flag] of Object.entries(flags)) {
    if (!flag.targeting) continue;
    const [condition, variant] = flag.targeting.if;
    const [{ var: name }, value] = condition['=='];
    assert.equal(name, 'targetingKey', `no translation for the rule of ${key}`);
    flag.targeting = (context) => (context[name] === value ? variant : null);
  }
  return flags;
}

let edge;
let gone;

BeforeAll(async () => {
  edge = await new Edge(canonical()).start();
  // A port on which nothing listens.
  gone = await new Edge().start();
  gone.stop();
});
AfterAll(async () => {
  await OpenFeature.close();
  edge.stop();
});

Before(async function () {
  edge.flags = canonical();
  if (!edge.server) await edge.start();
  this.context = {};
  this.events = {};
  this.thrown = [];
});
After(async () => {
  await OpenFeature.clearProviders();
  await OpenFeature.clearContexts();
});

// Integers and floats are one type in JavaScript, and the SDK has one method for both: a float
// flag cannot be refused as an integer.
Before({ tags: '@numeric-coercion' }, () => 'skipped');

async function use(world, provider) {
  world.provider = provider;
  world.client = OpenFeature.getClient('suite');
  await OpenFeature.setProviderAndWait('suite', provider).catch(() => undefined);
}

Given('a stable provider', async function () {
  await use(this, edge.provider());
});
Given('a unavailable provider', async function () {
  await use(this, gone.provider());
});

// ---- events

const kinds = {
  ready: ProviderEvents.Ready,
  stale: ProviderEvents.Stale,
  error: ProviderEvents.Error,
  change: ProviderEvents.ConfigurationChanged,
};
Given(/^an? (ready|stale|error|change) event handler$/, function (kind) {
  this.client.addHandler(kinds[kind], (details) => { (this.events[kind] ??= []).push(details ?? {}); });
});
Then(/^the (ready|stale|error|change) event handler should have been executed(?: within (\d+)ms)?$/, async function (kind, ms) {
  await until(() => this.events[kind]?.length > 0, Number(ms ?? 15_000));
});
When('a ready event was fired', async function () {
  await until(() => this.events.ready?.length > 0);
  this.events.ready = [];
});
When('the connection is lost', async () => {
  await until(() => edge.streams.size > 0);
  edge.stop();
});
When('the connection is restored', async function () {
  this.events.ready = [];
  await edge.start();
});
Then('the client should be in {word} state', async function (state) {
  await until(() => this.client.providerStatus === state.toUpperCase());
});
When('the flag was modified', async () => {
  await until(() => edge.streams.size > 0);
  const flags = canonical();
  const flag = flags['changing-flag'];
  assert.ok(flag, 'the canonical flags have no changing-flag');
  flag.defaultVariant = Object.keys(flag.variants).find((variant) => variant !== flag.defaultVariant);
  edge.change(flags);
});
Then('the flag should be part of the event payload', function () {
  assert.ok(this.events.change.at(-1).flagsChanged?.includes(this.flag.key));
});

// ---- evaluation

const typed = (type, text) => {
  if (type === 'Boolean') return text === 'true';
  if (type === 'Integer' || type === 'Float') return Number(text);
  return type === 'Object' ? JSON.parse(text) : text;
};
const methods = { Boolean: 'getBooleanDetails', String: 'getStringDetails', Integer: 'getNumberDetails', Float: 'getNumberDetails', Object: 'getObjectDetails' };

Given(/^an? (\w+)-flag with key "(.*)" and a default value "(.*)"$/, function (type, key, fallback) {
  this.flag = { type, key, fallback: typed(type, fallback) };
});
Given('a context containing a targeting key with value {string}', function (value) {
  this.context.targetingKey = value;
});
When('the flag was evaluated with details', async function () {
  const { type, key, fallback } = this.flag;
  try {
    await OpenFeature.setContext(this.context);
    this.details = this.client[methods[type]](key, fallback);
  } catch (error) {
    this.thrown.push(error);
  }
});
When('the resolved value is remembered', function () {
  this.remembered = this.details.value;
});
Then('the resolved details value should have changed', function () {
  assert.notDeepEqual(this.details.value, this.remembered);
});
Then('the resolved details value should be {string}', function (value) {
  assert.deepEqual(this.details.value, typed(this.flag.type, value));
});
Then('the resolved object value should contain', function (table) {
  for (const { key, type, value } of table.hashes()) assert.equal(this.details.value[key], typed(type, value), key);
});
Then('the variant should be {string}', function (variant) {
  assert.equal(this.details.variant, variant);
});
Then('the reason should be {string}', function (reason) {
  assert.equal(this.details.reason, reason);
});
Then('the error-code should be {string}', function (code) {
  assert.equal(this.details.errorCode ?? '', code);
});
Then('the error message should be empty', function () {
  assert.equal(this.details.errorMessage ?? '', '');
});
Then('no exception should have been thrown', function () {
  assert.deepEqual(this.thrown, []);
});

// ---- lifecycle and metadata

When('the provider is shut down', async function () {
  const started = Date.now();
  try {
    await this.provider.onClose();
  } catch (error) {
    this.thrown.push(error);
  }
  this.shutdownMs = Date.now() - started;
});
When('the provider is initialized again', async function () {
  await this.provider.initialize();
});
Then('the shutdown should have completed within {int}ms', function (ms) {
  assert.ok(this.shutdownMs <= ms, `${this.shutdownMs} ms`);
});
Then('the provider metadata name should not be empty', function () {
  assert.ok(this.provider.metadata.name);
});
