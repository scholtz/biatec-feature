import { FlagdProvider } from '@openfeature/flagd-provider';

const flag = (variants, defaultVariant, more = {}) => ({ state: 'ENABLED', variants, defaultVariant, ...more });
const bool = { on: true, off: false };
const when = (condition) => flag(bool, 'off', { targeting: { if: [condition, 'on', null] } });
const flags = {
  on: flag(bool, 'on'),
  text: flag({ hello: 'hello' }, 'hello', { metadata: { team: 'pay' } }),
  integer: flag({ v: 42 }, 'v'),
  decimal: flag({ v: 0.5 }, 'v'),
  object: flag({ v: { list: [1, 'x'] } }, 'v'),
  plan: when({ in: [{ var: 'plan' }, ['pro', 'team']] }),
  age: when({ '>': [{ var: 'age' }, 17] }),
  version: when({ sem_ver: [{ var: 'version' }, '>=', '2.3.0'] }),
  split: flag({ a: 'a', b: 'b' }, 'a', { targeting: { fractional: [['a', 50], ['b', 50]] } }),
  off: { ...flag({ hello: 'hello' }, 'hello'), state: 'DISABLED' },
  offSwitch: { ...flag(bool, 'off'), state: 'DISABLED' },
  live: flag({ one: 'one', two: 'two' }, 'one'),
};
const file = () => JSON.stringify({ flags });

export default {
  name: 'flagd',
  version: '0.19.0',
  images: ['ghcr.io/open-feature/flagd:v0.19.0'],
  packages: ['@openfeature/flagd-provider'],

  async start(containers) {
    const ports = containers.run('flagd', {
      image: this.images[0], ports: [8013, 8015, 8016], files: { '/flags.json': file() }, args: ['start', '--uri', 'file:/flags.json'],
    });
    return {
      ofrep: { url: `http://127.0.0.1:${ports[8016]}` },
      target: { port: ports[8015] },
      change: () => {
        flags.live.defaultVariant = 'two';
        containers.write('flagd', '/flags.json', file());
      },
    };
  },

  connect: ({ port }) => new FlagdProvider({ host: '127.0.0.1', port, syncPort: port, resolverType: 'in-process' }),
};
