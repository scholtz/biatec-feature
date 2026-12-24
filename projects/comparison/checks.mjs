// The same checks for every product. They only use the OpenFeature SDK.
// Each adapter creates these flags in the way its product is made for:
//   on       boolean  true
//   text     string   "hello", with the metadata team = "pay" where the product has metadata
//   integer  number   42
//   decimal  number   0.5
//   object   object   {"list":[1,"x"]}
//   plan     boolean  true if plan is "pro" or "team", otherwise false
//   age      boolean  true if age is greater than 17, otherwise false
//   version  boolean  true if version is 2.3.0 or later, otherwise false
//   split    string   "a" for 50 % and "b" for 50 % of the users
//   off      string   "hello", but the flag is disabled
//   live     string   "one"; `change()` makes it "two"
import { isDeepStrictEqual } from 'node:util';
import { OpenFeature, ProviderEvents } from '@openfeature/server-sdk';
import { until } from './docker.mjs';

const user = 'user-1';
class Differs extends Error {}
/** A difference is an observation, not a failure of the test: the value is kept, next to the expected one. */
const same = (actual, expected) => {
  if (!isDeepStrictEqual(actual, expected)) throw new Differs(`${JSON.stringify(actual)} ≠ ${JSON.stringify(expected)}`);
};
const outcome = ({ value, reason, errorCode }) => ({ value, ...(reason && { reason }), ...(errorCode && { errorCode }) });

const checks = {
  boolean: async (c, at) => same(await c.getBooleanValue('on', false, at()), true),
  string: async (c, at) => same(await c.getStringValue('text', 'code', at()), 'hello'),
  number: async (c, at) => same([await c.getNumberValue('integer', 1, at()), await c.getNumberValue('decimal', 1, at())], [42, 0.5]),
  object: async (c, at) => same(await c.getObjectValue('object', {}, at()), { list: [1, 'x'] }),
  noKey: async (c) => same(await c.getStringValue('text', 'code', {}), 'hello'),

  ruleText: async (c, at) => same(await Promise.all(['pro', 'team', 'free'].map((plan) => c.getBooleanValue('plan', plan === 'free', at({ plan })))), [true, true, false]),
  ruleNumber: async (c, at) => same(await Promise.all([9, 17, 18, 100].map((age) => c.getBooleanValue('age', age < 18, at({ age })))), [false, false, true, true]),
  ruleVersion: async (c, at) => same(await Promise.all(['2.2.9', '2.3.0', '2.10.0'].map((version) => c.getBooleanValue('version', version === '2.2.9', at({ version })))), [false, true, true]),
  splitSticky: async (c, at) => {
    const first = await c.getStringValue('split', 'code', at());
    if (!['a', 'b'].includes(first)) throw new Differs(JSON.stringify(first));
    for (let i = 0; i < 20; i++) same(await c.getStringValue('split', 'code', at()), first);
  },
  splitShare: async (c, at) => {
    let a = 0, b = 0;
    for (let i = 0; i < 2000; i++) {
      const value = await c.getStringValue('split', 'code', at({}, `user-${i}`));
      a += value === 'a'; b += value === 'b';
    }
    // Five standard deviations: a correct split is outside once in a million runs.
    if (a + b !== 2000 || Math.abs(a - 1000) > 112) throw new Differs(JSON.stringify({ a, b, other: 2000 - a - b }));
  },
  disabled: async (c, at) => {
    same(await c.getStringValue('off', 'code', at()), 'code');
    if (await c.getBooleanValue('offSwitch', true, at()) !== true) throw new Differs('text: the default, true/false: always false');
  },

  // A reason says something only if the other answers have another one.
  reasonTarget: async (c, at) => {
    same((await c.getBooleanDetails('plan', false, at({ plan: 'pro' }))).reason, 'TARGETING_MATCH');
    if ((await c.getBooleanDetails('plan', false, at({ plan: 'free' }))).reason === 'TARGETING_MATCH') throw new Differs('"TARGETING_MATCH", also when no rule matches');
    if ((await c.getStringDetails('text', 'code', at())).reason === 'TARGETING_MATCH') throw new Differs('"TARGETING_MATCH", also for a flag without rules');
  },
  reasonSplit: async (c, at) => {
    same((await c.getStringDetails('split', 'code', at())).reason, 'SPLIT');
    if ((await c.getStringDetails('text', 'code', at())).reason === 'SPLIT') throw new Differs('"SPLIT", also without a split');
  },
  reasonDisabled: async (c, at) => {
    same((await c.getStringDetails('off', 'code', at())).reason, 'DISABLED');
    if ((await c.getStringDetails('missing', 'code', at())).reason === 'DISABLED') throw new Differs('"DISABLED", also for a flag that does not exist');
  },
  variant: async (c, at) => {
    const { variant } = await c.getStringDetails('split', 'code', at());
    if (!variant) throw new Differs(String(variant));
  },
  metadata: async (c, at) => same((await c.getStringDetails('text', 'code', at())).flagMetadata?.team, 'pay'),
  notFound: async (c, at) => same(outcome(await c.getStringDetails('missing', 'code', at())), { value: 'code', reason: 'ERROR', errorCode: 'FLAG_NOT_FOUND' }),
  typeMismatch: async (c, at) => same(outcome(await c.getNumberDetails('text', 7, at())), { value: 7, reason: 'ERROR', errorCode: 'TYPE_MISMATCH' }),
};

async function attempt(check) {
  try {
    const detail = await check();
    return { result: 'pass', ...detail };
  } catch (error) {
    if (error instanceof Differs) return { result: 'differs', observed: error.message };
    throw error;
  }
}

/** The context in the form that the provider documents. */
const contexts = ({ context }) => (attributes = {}, key = user) =>
  context ? context(attributes, key) : { targetingKey: key, ...attributes };

const works = async (client, at) => same([
  await client.getStringValue('text', 'code', at()),
  await client.getBooleanValue('plan', false, at({ plan: 'pro' })),
  await client.getBooleanValue('plan', true, at({ plan: 'free' })),
], ['hello', true, false]);

/**
 * `product.unsupported`: check → link to the documentation or code that says so.
 * `outage()` stops the servers, `again()` runs `runAgain` in a new process.
 */
export async function runChecks(product, { target, change, outage, again }) {
  const { unsupported = {} } = product;
  const results = {};
  const at = contexts(product);
  const provider = await product.connect(target);
  await OpenFeature.setProviderAndWait('main', provider);
  const client = OpenFeature.getClient('main');
  await until('the flags reach the provider', async () => (await client.getStringValue('live', 'code', at())) === 'one', 60_000);

  for (const [id, check] of Object.entries(checks)) {
    results[id] = unsupported[id] ? { result: 'unsupported', source: unsupported[id] } : await attempt(() => check(client, at));
  }
  results.tracking = await attempt(async () => {
    if (typeof provider.track !== 'function') throw new Differs('the provider has no track function');
  });

  // Pushed changes are turned on where the product has them. Intervals are the ones of the provider.
  let events = 0;
  client.addHandler(ProviderEvents.ConfigurationChanged, () => { events++; });
  await change();
  const start = Date.now();
  results.liveChange = await attempt(async () => {
    try {
      await until('change', async () => (await client.getStringValue('live', 'code', at())) === 'two', 300_000, 100);
    } catch {
      throw new Differs('no change within 5 minutes');
    }
    return { seconds: Math.ceil((Date.now() - start) / 1000) };
  });
  await until('event', () => events > 0, 5_000).catch(() => {});
  results.liveEvent = await attempt(async () => { if (!events) throw new Differs('no event'); });

  // While the servers run, the new process has to work. Otherwise its result below would say nothing.
  const control = await again();
  if (control.result !== 'pass') throw new Error(`a new process does not work with running servers: ${control.observed}`);

  // All servers of the product stop. The application runs on, and then another one starts.
  await outage();
  // Longer than the slowest provider takes to look for changes (GO Feature Flag, two minutes).
  results.outageRunning = await attempt(async () => {
    for (const end = Date.now() + 150_000; Date.now() < end;) {
      await works(client, at);
      await new Promise((resolve) => setTimeout(resolve, 1000));
    }
  });
  results.outageStart = await again();
  return results;
}

/** An application starts, also while no server answers. A new process, because some libraries remember flags in memory. */
export async function runAgain(product, target) {
  const timeout = new Promise((_, reject) => setTimeout(() => reject(new Error('timeout')), 30_000));
  const provider = await product.connect(target);
  try {
    await Promise.race([OpenFeature.setProviderAndWait('main', provider), timeout]);
  } catch {
    // Some providers report an error and answer from a saved copy, so the values decide.
  }
  return attempt(() => works(OpenFeature.getClient('main'), contexts(product)));
}
