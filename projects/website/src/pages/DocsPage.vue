<script setup lang="ts">
import { repository } from '../pages';

const chart = 'oci://ghcr.io/scholtz/biatec-feature/charts';
const local = `git clone ${repository}.git
cd biatec-feature
docker compose up -d --build postgres control-plane-1 control-plane-2 admin-ui`;
const install = `kubectl create namespace feature
kubectl -n feature create secret generic biatec-feature \\
  --from-literal=DATABASE_URL='postgres://user:password@host/feature?sslmode=verify-full' \\
  --from-literal=BOOTSTRAP_ADMIN_PASSWORD="$(openssl rand -base64 24)"

helm install biatec-feature ${chart}/biatec-feature -n feature \\
  --set existingSecret=biatec-feature \\
  --set ingress.enabled=true,ingress.host=feature.example.com,ingress.tlsSecret=feature-tls`;
const edge = `kubectl -n production create secret generic biatec-feature-edge \\
  --from-literal=EDGE_KEY='bfe_…'

helm install biatec-feature-edge ${chart}/biatec-feature-edge -n production \\
  --set existingSecret=biatec-feature-edge \\
  --set upstream.url=http://biatec-feature-control-plane.feature:9090`;
const node = `import { OpenFeature } from '@openfeature/server-sdk';
import { OFREPProvider } from '@openfeature/ofrep-provider';

await OpenFeature.setProviderAndWait(new OFREPProvider({
  baseUrl: 'http://biatec-feature-edge.production',
  headers: [['Authorization', \`Bearer \${process.env.FEATURE_KEY}\`]],
}));
const client = OpenFeature.getClient();
await client.getBooleanValue('new-checkout', false, { targetingKey: user.id });`;
const directory = `controlPlane:
  adminGroup: Feature-Admins
ldap:
  url: ldaps://dc.example.com
  bindDN: CN=svc-feature,OU=Service Accounts,DC=example,DC=com
  baseDN: DC=example,DC=com
  caConfigMap: company-ca   # key ca.crt, only for a private CA`;
const contents = [['try', 'Try it on your computer'], ['install', 'Install the control plane'], ['edge', 'Install an edge'], ['connect', 'Connect an application'], ['directory', 'Active Directory'], ['more', 'Further reading']];
</script>

<template>
  <div class="wrap page">
    <nav aria-label="Contents"><a v-for="[id, title] in contents" :key="id" :href="`#${id}`">{{ title }}</a></nav>
    <article>
      <h1>Get started</h1>
      <p class="lead">You need Kubernetes 1.30 or later, Helm 3 and PostgreSQL 15 or later.</p>

      <h2 id="try">Try it on your computer</h2>
      <p>With Docker, this builds and starts two control planes, a database and the GUI.</p>
      <pre><code>{{ local }}</code></pre>
      <p>Open <code>http://localhost:8080</code> and sign in as <code>admin</code> with the password <code>local-only-password</code>.</p>

      <h2 id="install">Install the control plane</h2>
      <p>The control plane has the GUI, the API and the database. You need one for the whole company.</p>
      <pre><code>{{ install }}</code></pre>
      <p>The first start creates the environments development, staging and production. Production is protected: changes there need a second person.</p>

      <h2 id="edge">Install an edge</h2>
      <p>Applications talk to an edge. Install one in each environment. In the GUI, open <b>Environments</b>, create an edge key, and store it in the environment.</p>
      <pre><code>{{ edge }}</code></pre>
      <p>The edge opens the connection, so production needs no incoming access. For another cluster, enable <code>syncIngress</code> in the first chart and use an <code>https://</code> address.</p>

      <h2 id="connect">Connect an application</h2>
      <p>Create a flag, then an SDK key under <b>Connect</b>. Any OpenFeature SDK with an OFREP provider works. In Node.js:</p>
      <pre><code>{{ node }}</code></pre>
      <p>Use a client key in browsers. It only sees flags that you made available there.</p>
      <p>To evaluate inside your process, use a flagd provider in in-process mode. It needs <code>flagd.enabled=true</code> in the edge chart. The flagd protocol has no authentication, so limit <code>networkPolicy.flagdFrom</code> to your applications. For percentage splits, use a provider with a current flagd core (<code>@openfeature/flagd-core</code> 5 for JavaScript), because older ones put users into other groups.</p>

      <h2 id="directory">Active Directory</h2>
      <p>Add the key <code>LDAP_BIND_PASSWORD</code> to the secret of the control plane, and these values to the chart.</p>
      <pre><code>{{ directory }}</code></pre>
      <p>Members of <code>adminGroup</code> are administrators, also through nested groups. Give other groups a role under <b>Access</b>. For Entra ID, set <code>oidc.issuer</code> and <code>oidc.clientId</code>, and add <code>OIDC_CLIENT_SECRET</code> to the secret.</p>

      <h2 id="more">Further reading</h2>
      <ul>
        <li><a :href="`${repository}/blob/main/docs/SPECIFICATION.md`">Specification</a>: architecture, protocols and behaviour during failures</li>
        <li><a :href="`${repository}/blob/main/docs/OPERATIONS.md`">Operations</a>: upgrades, backup, metrics and alerts</li>
        <li>API description: <code>/api/v1/openapi.json</code> in your installation</li>
      </ul>
    </article>
  </div>
</template>

<style scoped>
.page { display: grid; grid-template-columns: 210px minmax(0, 1fr); gap: 56px; padding-block: 56px 88px; }
nav { position: sticky; top: 28px; align-self: start; display: grid; gap: 9px; font-size: 0.95rem; }
nav a { color: var(--muted); text-decoration: none; }
nav a:hover { color: var(--green); text-decoration: underline; }
article { display: grid; gap: 18px; min-width: 0; }
article > * { min-width: 0; }
article h1 { font-size: clamp(2.1rem, 4.5vw, 3rem); }
article h2 { font-size: 1.5rem; margin-top: 34px; scroll-margin-top: 24px; }
article p { max-width: 70ch; }
ul { margin: 0; padding-left: 1.2em; }
@media (max-width: 860px) { .page { grid-template-columns: minmax(0, 1fr); gap: 32px; } nav { position: static; } }
</style>
