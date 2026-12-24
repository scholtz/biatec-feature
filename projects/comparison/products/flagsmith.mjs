import { FlagsmithOpenFeatureProvider } from '@openfeature/flagsmith-provider';
import { Flagsmith } from 'flagsmith-nodejs';
import { send, until } from '../docker.mjs';

const segments = {
  plan: { operator: 'IN', property: 'plan', value: 'pro,team' },
  age: { operator: 'GREATER_THAN', property: 'age', value: '17' },
  version: { operator: 'GREATER_THAN_INCLUSIVE', property: 'version', value: '2.3.0:semver' },
};
const flags = {
  on: { default_enabled: true },
  text: { default_enabled: true, initial_value: 'hello' },
  integer: { default_enabled: true, initial_value: '42' },
  decimal: { default_enabled: true, initial_value: '0.5' },
  object: { default_enabled: true, initial_value: '{"list":[1,"x"]}' },
  plan: { default_enabled: false },
  age: { default_enabled: false },
  version: { default_enabled: false },
  split: {
    default_enabled: true, initial_value: 'a', type: 'MULTIVARIATE',
    multivariate_options: [{ type: 'unicode', string_value: 'b', default_percentage_allocation: 50 }],
  },
  off: { default_enabled: false, initial_value: 'hello' },
  offSwitch: { default_enabled: false },
  live: { default_enabled: true, initial_value: 'one' },
};

export default {
  name: 'Flagsmith',
  version: '2.301.2',
  images: ['flagsmith/flagsmith:2.301.2', 'postgres:17-alpine'],
  packages: ['@openfeature/flagsmith-provider', 'flagsmith-nodejs'],
  unsupported: {
    // The provider returns no metadata.
    metadata: 'https://github.com/open-feature/js-sdk-contrib/blob/flagsmith-provider-v0.1.2/libs/providers/flagsmith/src/lib/flagsmith-provider.ts',
  },

  async start(containers) {
    await containers.postgres({ image: this.images[1], env: { POSTGRES_DB: 'flagsmith' } });
    const ports = containers.run('api', {
      image: this.images[0], ports: [8000],
      env: {
        DATABASE_URL: 'postgresql://postgres:local-only@db:5432/flagsmith', DJANGO_SECRET_KEY: 'local-only', DJANGO_ALLOWED_HOSTS: '*',
        // Without a task processor, tasks run in the process of the API.
        TASK_RUN_METHOD: 'SYNCHRONOUSLY', ENABLE_TELEMETRY: 'false',
      },
    });
    const url = `http://127.0.0.1:${ports[8000]}`;
    // The first start changes the database several hundred times.
    await until('Flagsmith', async () => (await fetch(`${url}/health/liveness`)).ok, 600_000, 1000);

    const password = 'Local-only-1!';
    const user = await send('POST', `${url}/api/v1/auth/users/`, {
      email: 'compare@example.com', password, re_password: password, first_name: 'Compare', last_name: 'Test', superuser: true,
    });
    const call = (method, path, body) => send(method, `${url}/api/v1/${path}`, body, { Authorization: `Token ${user.key}` });
    const organisation = await call('POST', 'organisations/', { name: 'Compare' });
    const project = await call('POST', 'projects/', { name: 'Compare', organisation: organisation.id });
    const environment = await call('POST', 'environments/', { name: 'Development', project: project.id });
    const { key } = await call('POST', `environments/${environment.api_key}/api-keys/`, { name: 'compare' });

    const ids = {};
    for (const [name, flag] of Object.entries(flags)) {
      ids[name] = (await call('POST', `projects/${project.id}/features/`, { name, ...flag })).id;
    }
    for (const [name, condition] of Object.entries(segments)) {
      const segment = await call('POST', `projects/${project.id}/segments/`, {
        name, project: project.id, rules: [{ type: 'ALL', conditions: [], rules: [{ type: 'ANY', rules: [], conditions: [condition] }] }],
      });
      await call('POST', `environments/${environment.api_key}/features/${ids[name]}/create-segment-override/`, {
        feature_segment: { segment: segment.id }, enabled: true, feature_state_value: { type: 'unicode', string_value: '' },
      });
    }
    return {
      target: { environmentKey: key, apiUrl: `${url}/api/v1/` },
      change: async () => {
        const { results } = await call('GET', `environments/${environment.api_key}/featurestates/?feature=${ids.live}`);
        await call('PUT', `environments/${environment.api_key}/featurestates/${results[0].id}/`, { ...results[0], feature_state_value: 'two' });
      },
    };
  },

  // Local evaluation, with the interval of the SDK.
  connect: (target) => new FlagsmithOpenFeatureProvider(new Flagsmith({ ...target, enableLocalEvaluation: true })),
  context: (traits, targetingKey) => ({ targetingKey, traits }),
};
