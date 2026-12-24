// The scenarios of ../engine with the JavaScript engine of flagd.
import { readFileSync } from 'node:fs';
import { FlagdCore } from '@openfeature/flagd-core';

const core = new FlagdCore();
core.setConfigurations(readFileSync(new URL('../flags.json', import.meta.url), 'utf8'));
const small = {
  environment: 'production', service: 'checkout', targetingKey: 'user-123',
  tier: 'premium', role: 'admin', region: 'us-east', score: 85,
};
const large = { ...small };
for (let i = 0; i < 100; i++) large[`attr_${i}`] = [`value-${i}`, i * 7, i % 2 === 0, i * 1.5][i % 4];
const logger = { error() {}, warn() {}, info() {}, debug() {} };
const boolean = (flag, context) => () => core.resolveBooleanEvaluation(flag, false, context, logger);
const scenarios = {
  U1: boolean('simple-bool', { environment: 'production', service: 'checkout' }),
  U2: boolean('targeted-access', small),
  U3: boolean('targeted-access', large),
  U4: () => core.resolveStringEvaluation('ab-test', '', small, logger),
  U5: boolean('semver-gate', { ...small, appVersion: '2.4.1' }),
};
let sink;
const sample = (evaluate, count) => {
  const start = process.hrtime.bigint();
  for (let i = 0; i < count; i++) sink = evaluate();
  return Number(process.hrtime.bigint() - start) / count;
};
for (const [scenario, evaluate] of Object.entries(scenarios)) {
  const { value } = evaluate();
  if (value !== true && value !== 'control' && value !== 'treatment') throw new Error(`${scenario}: ${value}`);
  sample(evaluate, 200_000);
  const count = Math.ceil(1e8 / sample(evaluate, 200_000));
  const times = Array.from({ length: 21 }, () => sample(evaluate, count)).sort((a, b) => a - b);
  console.log(JSON.stringify({ scenario, engine: 'flagd-core JavaScript', threads: 1, best_ns: times[0], median_ns: times[10] }));
}
if (!sink) throw new Error('nothing was evaluated');
