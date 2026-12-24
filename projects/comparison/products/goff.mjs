import { GoFeatureFlagProvider } from '@openfeature/go-feature-flag-provider';
import { until } from '../docker.mjs';

const fixed = (value, more = {}) => ({ variations: { v: value }, defaultRule: { variation: 'v' }, ...more });
const when = (query) => ({
  variations: { on: true, off: false }, targeting: [{ query, variation: 'on' }], defaultRule: { variation: 'off' },
});
const flags = {
  on: fixed(true),
  text: fixed('hello', { metadata: { team: 'pay' } }),
  integer: fixed(42),
  decimal: fixed(0.5),
  object: fixed({ list: [1, 'x'] }),
  plan: when('plan in ["pro", "team"]'),
  age: when('age gt 17'),
  version: when('version ge 2.3.0'),
  split: { variations: { a: 'a', b: 'b' }, defaultRule: { percentage: { a: 50, b: 50 } } },
  off: fixed('hello', { disable: true }),
  offSwitch: fixed(false, { disable: true }),
  live: { variations: { one: 'one', two: 'two' }, defaultRule: { variation: 'one' } },
};
// JSON is also YAML.
const file = () => JSON.stringify(flags);
const config = JSON.stringify({ server: { mode: 'http', port: 1031 }, retrievers: [{ kind: 'file', path: '/flags.yaml' }] });

export default {
  name: 'GO Feature Flag',
  version: '1.60.0',
  images: ['gofeatureflag/go-feature-flag:v1.60.0'],
  packages: ['@openfeature/go-feature-flag-provider', '@openfeature/ofrep-provider'],

  async start(containers) {
    const ports = containers.run('proxy', {
      image: this.images[0], ports: [1031], files: { '/flags.yaml': file(), '/proxy.yaml': config }, args: ['/go-feature-flag', '--config=/proxy.yaml'],
    });
    const url = `http://127.0.0.1:${ports[1031]}`;
    await until('GO Feature Flag', async () => (await fetch(`${url}/health`)).ok);
    return {
      ofrep: { url },
      target: { url },
      change: () => {
        flags.live.defaultRule.variation = 'two';
        containers.write('proxy', '/flags.yaml', file());
      },
    };
  },

  // In-process evaluation is the default.
  connect: ({ url }) => new GoFeatureFlagProvider({ endpoint: url }),
};
