import { FliptProvider } from '@openfeature/flipt-provider';
import { send, until } from '../docker.mjs';

const variants = (...list) => ({ type: 'VARIANT_FLAG_TYPE', enabled: true, variants: list.map(([key, attachment]) => ({ key, name: key, ...(attachment && { attachment }) })) });
const fixed = (key, attachment) => ({ ...variants([key, attachment]), defaultVariant: key });
const segment = (type, property, operator, value) => ({ matchType: 'ALL_MATCH_TYPE', constraints: [{ type: `${type}_COMPARISON_TYPE`, property, operator, value }] });
const when = (key) => ({ type: 'BOOLEAN_FLAG_TYPE', enabled: false, rollouts: [{ type: 'SEGMENT_ROLLOUT_TYPE', segment: { segments: [key], value: true } }] });

export default {
  name: 'Flipt',
  version: '2.14.3',
  images: ['docker.flipt.io/flipt/flipt:v2.14.3'],
  packages: ['@openfeature/flipt-provider', '@flipt-io/flipt'],
  unsupported: {
    // Comparison types: string, number, boolean, date and entity.
    ruleVersion: 'https://docs.flipt.io/v2/concepts#constraints',
  },

  async start(containers) {
    const ports = containers.run('flipt', { image: this.images[0], ports: [8080], env: { FLIPT_META_TELEMETRY_ENABLED: 'false' } });
    const url = `http://127.0.0.1:${ports[8080]}`;
    await until('Flipt', async () => (await fetch(`${url}/health`)).ok);
    const path = `${url}/api/v2/environments/default/namespaces/default/resources`;
    const save = (method, type, key, payload) => send(method, path, { key, payload: { '@type': `flipt.core.${type}`, key, name: key, ...payload } });
    await save('POST', 'Segment', 'plan', segment('STRING', 'plan', 'isoneof', '["pro","team"]'));
    await save('POST', 'Segment', 'age', segment('NUMBER', 'age', 'gt', '17'));
    await save('POST', 'Segment', 'everyone', { matchType: 'ALL_MATCH_TYPE' });
    const live = (key) => ({ ...variants(['one'], ['two']), defaultVariant: key });
    const flags = {
      on: { type: 'BOOLEAN_FLAG_TYPE', enabled: true },
      text: { ...fixed('hello'), metadata: { team: 'pay' } },
      integer: fixed('42'),
      decimal: fixed('0.5'),
      object: fixed('object', { list: [1, 'x'] }),
      plan: when('plan'),
      age: when('age'),
      split: { ...variants(['a'], ['b']), rules: [{ segments: ['everyone'], distributions: [{ variant: 'a', rollout: 50 }, { variant: 'b', rollout: 50 }] }] },
      off: { ...fixed('hello'), enabled: false },
      offSwitch: { type: 'BOOLEAN_FLAG_TYPE', enabled: false },
      live: live('one'),
    };
    for (const [key, flag] of Object.entries(flags)) await save('POST', 'Flag', key, flag);
    return {
      ofrep: { url },
      target: { url },
      change: () => save('PUT', 'Flag', 'live', live('two')),
    };
  },

  connect: ({ url }) => new FliptProvider('default', { url }),
};
