import { GrowthbookProvider } from '@openfeature/growthbook-provider';
import { EventSource } from 'eventsource';
import { createRequire } from 'node:module';
import { send, until } from '../docker.mjs';

// Node has no EventSource, and the library asks for one to receive changes.
// The provider loads the CommonJS copy of the library, so this one is changed.
createRequire(import.meta.url)('@growthbook/growthbook').setPolyfills({ EventSource });

const secret = 'secret_compare_local_only';
const fixed = (valueType, defaultValue) => ({ valueType, defaultValue, rules: [] });
const when = (condition) => ({ valueType: 'boolean', defaultValue: 'false', rules: [{ type: 'force', enabled: true, value: 'true', condition: JSON.stringify(condition) }] });
const flags = {
  on: fixed('boolean', 'true'),
  text: fixed('string', 'hello'),
  integer: fixed('number', '42'),
  decimal: fixed('number', '0.5'),
  object: fixed('json', '{"list":[1,"x"]}'),
  plan: when({ plan: { $in: ['pro', 'team'] } }),
  age: when({ age: { $gt: 17 } }),
  version: when({ version: { $vgte: '2.3.0' } }),
  off: fixed('string', 'hello'),
  offSwitch: fixed('boolean', 'false'),
  live: fixed('string', 'one'),
};

export default {
  name: 'GrowthBook',
  version: '5.2.2',
  // Without the proxy, a self-hosted GrowthBook sends no changes to running applications.
  images: ['growthbook/growthbook:5.2.2', 'growthbook/proxy:v1.8.1', 'mongo:7'],
  packages: ['@openfeature/growthbook-provider', '@growthbook/growthbook', 'eventsource'],
  unsupported: {
    // The metadata of an answer are its source and its rule, in the released provider there are none.
    metadata: 'https://github.com/open-feature/js-sdk-contrib/blob/growthbook-provider-v0.1.2/libs/providers/growthbook/src/lib/translate-result.ts',
  },

  async start(containers) {
    containers.run('db', { image: this.images[2] });
    const ports = containers.run('app', {
      image: this.images[0], ports: [3100],
      env: {
        MONGODB_URI: 'mongodb://db:27017/growthbook', JWT_SECRET: 'local-only', ENCRYPTION_KEY: 'local-only',
        SECRET_API_KEY: secret, SECRET_API_KEY_ROLE: 'admin', DISABLE_TELEMETRY: 'true',
        PROXY_ENABLED: '1', PROXY_HOST_PUBLIC: 'http://proxy:3300',
      },
    });
    const url = `http://127.0.0.1:${ports[3100]}`;
    await until('GrowthBook', async () => (await fetch(`${url}/healthcheck`)).ok);
    await send('POST', `${url}/auth/firsttime`, { email: 'compare@example.com', name: 'Compare', password: 'Local-only-1!', companyname: 'Compare' });
    const call = (path, body) => send('POST', `${url}/api/v1/${path}`, body, { Authorization: `Bearer ${secret}` });

    // Only an experiment reports the variant, so the split is one.
    const { experiment } = await call('experiments', {
      trackingKey: 'split', name: 'split', assignmentQueryId: 'id', hashAttribute: 'id', status: 'running',
      variations: ['a', 'b'].map((key) => ({ key, name: key })),
      phases: [{ name: 'Main', dateStarted: '2026-01-01T00:00:00Z', coverage: 1, variationWeights: [0.5, 0.5] }],
    });
    const variations = experiment.variations.map(({ variationId, key }) => ({ variationId, value: key }));
    const all = { ...flags, split: { ...fixed('string', 'a'), rules: [{ type: 'experiment-ref', enabled: true, experimentId: experiment.id, variations }] } };
    for (const [id, { rules, ...flag }] of Object.entries(all)) {
      await call('features', { id, owner: 'compare', ...flag, environments: { production: { enabled: !id.startsWith('off'), rules } } });
    }
    const { sdkConnection } = await call('sdk-connections', { name: 'compare', language: 'nodejs', environment: 'production' });
    // Started last, because the proxy looks for new connections only once a minute.
    const proxy = containers.run('proxy', { image: this.images[1], ports: [3300], env: { GROWTHBOOK_API_HOST: 'http://app:3100', SECRET_API_KEY: secret } });
    const apiHost = `http://127.0.0.1:${proxy[3300]}`;
    await until('the proxy', async () => (await fetch(`${apiHost}/api/features/${sdkConnection.key}`)).ok);
    return {
      target: { apiHost, clientKey: sdkConnection.key },
      change: () => call('features/live', { defaultValue: 'two' }),
    };
  },

  connect: (target) => new GrowthbookProvider(target, { timeout: 2000, streaming: true }),
  // GrowthBook uses the attribute `id` for the user.
  context: (attributes, key) => ({ targetingKey: key, id: key, ...attributes }),
};
