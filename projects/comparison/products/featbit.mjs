import { FbProvider } from '@featbit/openfeature-provider-node-server';
import { randomUUID } from 'node:crypto';
import { send, until } from '../docker.mjs';

// The database is prepared with the scripts of the repository, in this order.
const scripts = 'https://raw.githubusercontent.com/featbit/featbit/6.1.5/infra/postgresql/docker-entrypoint-initdb.d';
const versions = ['0.0.0', '5.0.4', '5.0.5', '5.1.0', '5.2.0', '5.2.1', '5.3.0', '5.3.2', '5.4.0', '5.4.1', '6.0.0', '6.1.0'];

const condition = (property, op, value) => ({ id: randomUUID(), property, op, value });
const flags = {
  on: { type: 'boolean', values: ['true'] },
  text: { type: 'string', values: ['hello'] },
  integer: { type: 'number', values: ['42'] },
  decimal: { type: 'number', values: ['0.5'] },
  object: { type: 'json', values: ['{"list":[1,"x"]}'] },
  plan: { type: 'boolean', values: ['false', 'true'], rule: condition('plan', 'IsOneOf', '["pro","team"]') },
  age: { type: 'boolean', values: ['false', 'true'], rule: condition('age', 'BiggerThan', '17') },
  version: { type: 'boolean', values: ['false', 'true'], rule: condition('version', 'SemVerBiggerEqualThan', '2.3.0') },
  split: { type: 'string', values: ['a', 'b'], split: true },
  off: { type: 'string', values: ['hello'], off: true },
  offSwitch: { type: 'boolean', values: ['false'], off: true },
  live: { type: 'string', values: ['one', 'two'] },
};

export default {
  name: 'FeatBit',
  version: '6.1.5',
  images: ['featbit/featbit-api-server:6.1.5', 'featbit/featbit-evaluation-server:6.1.5', 'featbit/featbit-ui:6.1.5', 'postgres:17-alpine'],
  packages: ['@featbit/openfeature-provider-node-server', '@featbit/node-server-sdk'],
  unsupported: {
    // The provider returns no metadata.
    metadata: 'https://github.com/featbit/openfeature-provider-node-server/blob/v1.5.0/src/translateResult.ts',
  },

  async start(containers) {
    const files = {};
    for (const version of versions) {
      const response = await fetch(`${scripts}/v${version}.sql`);
      if (!response.ok) throw new Error(`FeatBit script ${version}: ${response.status}`);
      files[`/docker-entrypoint-initdb.d/v${version}.sql`] = await response.text();
    }
    await containers.postgres({ image: this.images[3], files });
    const env = {
      DbProvider: 'Postgres', MqProvider: 'Postgres', CacheProvider: 'None',
      Postgres__ConnectionString: 'Host=db;Port=5432;Username=postgres;Password=local-only;Database=featbit',
      Jwt__Algorithm: 'HS256', Jwt__Key: 'local-only-local-only-local-only-local-only',
    };
    const api = containers.run('api', { image: this.images[0], ports: [5000], env });
    const evaluation = containers.run('evaluation', { image: this.images[1], ports: [5100], env });
    const url = `http://127.0.0.1:${api[5000]}/api/v1`;

    // The first user is in the scripts.
    const login = () => send('POST', `${url}/identity/login-by-email`, { email: 'test@featbit.com', password: '123456' });
    const { data: { token } } = await until('FeatBit', login);
    const headers = { Authorization: `Bearer ${token}` };
    const call = async (method, path, body) => {
      const answer = await send(method, `${url}/${path}`, body, headers);
      if (!answer.success) throw new Error(`${path}: ${JSON.stringify(answer.errors)}`);
      return answer.data;
    };
    headers.Workspace = (await call('GET', 'user/workspaces'))[0].id;
    headers.Organization = (await call('GET', 'organizations'))[0].id;
    await call('POST', 'organizations/onboarding', {
      organizationId: headers.Organization, organizationName: 'Compare', organizationKey: 'compare', projectName: 'Compare', projectKey: 'compare', environments: ['Dev'],
    });
    const [{ environments: [environment] }] = await call('GET', 'projects');

    const serve = (...ids) => ids.map((id, i) => ({ id, rollout: [i / ids.length, (i + 1) / ids.length], exptRollout: 1 }));
    const save = async (key, flag, first = 0) => {
      const { revision, variations } = await call('GET', `envs/${environment.id}/feature-flags/${key}`);
      const ids = variations.map(({ id }) => id);
      await call('PUT', `envs/${environment.id}/feature-flags/${key}/targeting`, {
        revision, comment: '',
        targeting: {
          disabledVariationId: ids[0], targetUsers: [], exptIncludeAllTargets: true,
          rules: flag.rule ? [{ id: randomUUID(), name: 'rule', dispatchKey: '', includedInExpt: false, conditions: [flag.rule], variations: serve(ids[1]) }] : [],
          fallthrough: { dispatchKey: '', includedInExpt: false, variations: flag.split ? serve(...ids) : serve(ids[first]) },
        },
      });
    };
    for (const [key, flag] of Object.entries(flags)) {
      const variations = flag.values.map((value) => ({ id: randomUUID(), name: value.slice(0, 20), value }));
      await call('POST', `envs/${environment.id}/feature-flags`, {
        name: key, key, description: '', isEnabled: !flag.off, variationType: flag.type, variations, tags: [],
        enabledVariationId: variations[0].id, disabledVariationId: variations[0].id,
      });
      if (flag.rule || flag.split) await save(key, flag);
    }
    return {
      target: { sdkKey: environment.secrets.find(({ type }) => type === 'server').value, port: evaluation[5100] },
      change: () => save('live', flags.live, 1),
    };
  },

  connect: ({ sdkKey, port }) => new FbProvider({ sdkKey, streamingUri: `ws://127.0.0.1:${port}`, eventsUri: `http://127.0.0.1:${port}` }),
};
