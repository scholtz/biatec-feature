// Replaces the services with newly built images and keeps all data.
import { api, compose, until } from './lib.mjs';

compose(['up', '-d', '--no-build', '--no-deps', 'control-plane-1', 'control-plane-2', 'edge-1', 'edge-2', 'admin-ui']);
for (const base of api) await until(base, async () => (await fetch(`${base}/api/v1/auth/methods`)).ok);
for (const port of [19101, 19102]) {
  await until(`edge ${port}`, async () => (await fetch(`http://127.0.0.1:${port}/readyz`)).ok);
}
