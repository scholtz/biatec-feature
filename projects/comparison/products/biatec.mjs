import { FeatureEvents } from '@biatec/feature-events';
import { BiatecFeatureProvider } from '@biatec/feature-provider';
import { mkdtempSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { Session, adminPassword, savedEnv, unique, variant } from '../../e2e/lib.mjs';
import { until } from '../docker.mjs';

const project = unique('compare');
const rule = (attribute, operator, ...values) => ({
  enabled: true, fallthrough: { variant: 'off' },
  rules: [{ conditions: [{ attribute, operator, values }], serve: { variant: 'on' } }],
});

export default {
  name: 'Biatec Feature',
  version: 'main',
  // What an installation needs at least.
  images: [...['control-plane', 'edge', 'admin-ui'].map((name) => `ghcr.io/scholtz/biatec-feature/${name}:0.1.0`), 'postgres:17-alpine'],
  packages: ['@biatec/feature-provider', '@biatec/feature-events'],
  network: 'biatec-feature_default',

  // The control plane is the one of ../e2e, the edge is started here.
  async start(containers) {
    const admin = await Session.login('admin', adminPassword);
    const texts = { variants: { hello: 'hello' } };
    const keys = await admin.project(project, [
      { key: 'on', type: 'boolean' },
      { key: 'text', type: 'string', ...texts, metadata: { team: 'pay' } },
      { key: 'integer', type: 'number', variants: { v: 42 } },
      { key: 'decimal', type: 'number', variants: { v: 0.5 } },
      { key: 'object', type: 'object', variants: { v: { list: [1, 'x'] } } },
      ...['plan', 'age', 'version', 'offSwitch'].map((key) => ({ key, type: 'boolean' })),
      { key: 'split', type: 'string', variants: { a: 'a', b: 'b' } },
      { key: 'off', type: 'string', ...texts },
      { key: 'live', type: 'string', variants: { one: 'one', two: 'two' } },
    ].map((flag) => ({ ...flag, client_visible: true })));
    const configs = {
      on: variant('on'), text: variant('hello'), integer: variant('v'), decimal: variant('v'), object: variant('v'),
      plan: rule('plan', 'one_of', 'pro', 'team'),
      age: rule('age', 'greater_than', 17),
      version: rule('version', 'semver_greater_or_equal', '2.3.0'),
      split: { enabled: true, fallthrough: { split: [{ variant: 'a', weight: 50_000 }, { variant: 'b', weight: 50_000 }] } },
      live: variant('one'),
    };
    for (const [key, config] of Object.entries(configs)) await admin.configure(project, key, config);

    const ports = containers.run('edge', {
      image: 'biatec-feature/edge:dev', ports: [8080, 8013, 9100],
      env: { UPSTREAM_URL: 'http://control-plane:9090', EDGE_KEY: savedEnv().EDGE_KEY, FLAGD_ADDR: '0.0.0.0:8013' },
    });
    await until('edge', async () => (await fetch(`http://127.0.0.1:${ports[9100]}/readyz`)).ok);
    const url = `http://127.0.0.1:${ports[8080]}`;
    return {
      // The key of a browser: only these get an address for the event stream.
      ofrep: { url, headers: { Authorization: `Bearer ${keys.client}` } },
      // The provider keeps a copy of the flags. A new directory for each run, so that no earlier run leaves one.
      target: { url, key: keys.server, port: ports[8013], project, directory: mkdtempSync(join(tmpdir(), 'bf-compare-biatec-')) },
      change: () => admin.configure(project, 'live', variant('two')),
    };
  },

  connect: ({ url, key, port, project: selected, directory }) => new FeatureEvents({ baseUrl: url, key }).withTracking(new BiatecFeatureProvider({
    address: `127.0.0.1:${port}`, key, project: selected, copy: { directory },
  })),
};
