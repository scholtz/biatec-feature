import { UnleashProvider } from '@unleash/openfeature-node-provider';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { send, until } from '../docker.mjs';

const token = 'default:development.compare-local-only-000000000000';
const adminToken = '*:*.compare-local-only-admin-000000000000';

const variants = (type, ...values) => values.map(([name, value]) => ({
  name, weight: 1000 / values.length, weightType: 'variable', stickiness: 'default', payload: { type, value },
}));
const constraint = (contextName, operator, value) => ({ contextName, operator, ...(Array.isArray(value) ? { values: value } : { value, values: [] }), inverted: false, caseInsensitive: false });
const strategy = (flag, more) => ({ name: 'flexibleRollout', parameters: { rollout: '100', stickiness: 'default', groupId: flag }, constraints: [], ...more });
const flags = {
  on: {},
  text: { variants: variants('string', ['hello', 'hello']) },
  integer: { variants: variants('number', ['v', '42']) },
  decimal: { variants: variants('number', ['v', '0.5']) },
  object: { variants: variants('json', ['v', '{"list":[1,"x"]}']) },
  plan: { constraints: [constraint('plan', 'IN', ['pro', 'team'])] },
  age: { constraints: [constraint('age', 'NUM_GT', '17')] },
  version: { constraints: [constraint('version', 'SEMVER_GTE', '2.3.0')] },
  split: { variants: variants('string', ['a', 'a'], ['b', 'b']) },
  off: { variants: variants('string', ['hello', 'hello']) },
  offSwitch: {},
  live: { variants: variants('string', ['one', 'one']) },
};

export default {
  name: 'Unleash Open Source',
  version: '8.4.0',
  images: ['unleashorg/unleash-server:8.4.0', 'postgres:17-alpine'],
  packages: ['@unleash/openfeature-node-provider', 'unleash-client'],
  unsupported: {
    // The metadata of an answer are the state of the flag and the type of the value.
    metadata: 'https://github.com/Unleash/unleash-openfeature-node-provider/blob/v1.0.1/src/variant-resolver.ts',
  },

  async start(containers) {
    await containers.postgres({ image: this.images[1], env: { POSTGRES_DB: 'unleash' } });
    const ports = containers.run('server', {
      image: this.images[0], ports: [4242],
      env: {
        DATABASE_URL: 'postgres://postgres:local-only@db/unleash', DATABASE_SSL: 'false',
        INIT_BACKEND_API_TOKENS: token, INIT_ADMIN_API_TOKENS: adminToken, CHECK_VERSION: 'false', SEND_TELEMETRY: 'false',
      },
    });
    const url = `http://127.0.0.1:${ports[4242]}`;
    await until('Unleash', async () => (await fetch(`${url}/health`)).ok);
    // Then changes could be pushed, and this test would have to turn it on.
    const stream = await fetch(`${url}/api/client/streaming`, { headers: { Authorization: token } });
    if (stream.status !== 404) throw new Error(`the server can stream changes now: status ${stream.status}`);
    const call = (method, path, body) => send(method, `${url}/api/admin/${path}`, body, { Authorization: adminToken });
    const features = 'projects/default/features';
    let live;
    for (const [name, more] of Object.entries(flags)) {
      await call('POST', features, { name, type: 'release' });
      const created = await call('POST', `${features}/${name}/environments/development/strategies`, strategy(name, more));
      if (name === 'live') live = created.id;
      if (!name.startsWith('off')) await call('POST', `${features}/${name}/environments/development/on`);
    }
    return {
      // The SDK saves a copy of the flags. In a new directory, because the default is shared by all runs.
      target: { url: `${url}/api`, backupPath: mkdtempSync(join(tmpdir(), 'bf-compare-unleash-')) },
      change: () => call('PUT', `${features}/live/environments/development/strategies/${live}`, strategy('live', { variants: variants('string', ['two', 'two']) })),
    };
  },

  connect: (target) => new UnleashProvider({ ...target, appName: 'compare', customHeaders: { Authorization: token } }),
};
