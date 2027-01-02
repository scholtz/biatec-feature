import { repository } from './site';

const chart = 'oci://ghcr.io/scholtz/biatec-feature/charts';

export const samples: Record<string, string> = {
  provider: `OpenFeature.setProvider(new OFREPProvider({
  baseUrl: 'http://biatec-feature-edge',
  headers: [['Authorization', \`Bearer \${key}\`]],
}));

// The rest of your code stays as it is.
await client.getBooleanValue('new-checkout', false, user);`,
  local: `git clone ${repository}.git
cd biatec-feature
docker compose up -d --build database control-plane-1 control-plane-2 admin-ui`,
  install: `kubectl create namespace feature
kubectl -n feature create secret generic biatec-feature \\
  --from-literal=DATABASE_URL='postgres://user:password@host/feature?sslmode=verify-full' \\
  --from-literal=BOOTSTRAP_ADMIN_PASSWORD="$(openssl rand -base64 24)"

helm install biatec-feature ${chart}/biatec-feature -n feature \\
  --set existingSecret=biatec-feature \\
  --set ingress.enabled=true,ingress.host=feature.example.com,ingress.tlsSecret=feature-tls`,
  edge: `kubectl -n production create secret generic biatec-feature-edge \\
  --from-literal=EDGE_KEY='bfe_…'

# Chart 1.1 or later.
helm install biatec-feature-edge ${chart}/biatec-feature -n production \\
  --set controlPlane.enabled=false,edge.enabled=true \\
  --set edge.existingSecret=biatec-feature-edge \\
  --set edge.upstream.url=http://biatec-feature-control-plane.feature:9090`,
  node: `import { OpenFeature } from '@openfeature/server-sdk';
import { OFREPProvider } from '@openfeature/ofrep-provider';

await OpenFeature.setProviderAndWait(new OFREPProvider({
  baseUrl: 'http://biatec-feature-edge.production',
  headers: [['Authorization', \`Bearer \${process.env.FEATURE_KEY}\`]],
}));
const client = OpenFeature.getClient();
await client.getBooleanValue('new-checkout', false, { targetingKey: user.id });`,
  directory: `controlPlane:
  adminGroup: Feature-Admins
ldap:
  url: ldaps://dc.example.com
  bindDN: CN=svc-feature,OU=Service Accounts,DC=example,DC=com
  baseDN: DC=example,DC=com
  caConfigMap: company-ca   # key ca.crt, only for a private CA`,
  curl: `curl -X POST "http://biatec-feature-edge.production/ofrep/v1/evaluate/flags/new-checkout" \\
  -H "Authorization: Bearer $FEATURE_KEY" -H 'Content-Type: application/json' \\
  -d '{"context": {"targetingKey": "user-1", "email": "eva@example.com"}}'`,
  logic: `{ "if": [ { "==": [ { "var": "plan" }, "beta" ] }, "on", null ] }`,
  events: `import { FeatureEvents } from '@biatec/feature-events';

const events = new FeatureEvents({ baseUrl: 'http://biatec-feature-edge.production', key });
OpenFeature.addHooks(events.hook);

// Something that the experiment measures.
events.track('purchase', user.id);`,
  token: `curl -X PATCH "https://feature.example.com/api/v1/projects/shop/flags/new-checkout?version=1" \\
  -H "Authorization: Bearer bft_…" -H 'Content-Type: application/json' \\
  -d '{"owner": "Team shop"}'`,
  mcp: `claude mcp add --transport http biatec-feature https://feature.example.com/api/v1/mcp \\
  --header "Authorization: Bearer bft_…"`,
  mcpfile: `{
  "mcpServers": {
    "biatec-feature": {
      "type": "http",
      "url": "https://feature.example.com/api/v1/mcp",
      "headers": { "Authorization": "Bearer \${BIATEC_FEATURE_MCP_TOKEN}" }
    }
  }
}`,
  webhook: `{
  "type": "flag.configure",
  "timestamp": "2026-12-26T08:15:30+00:00",
  "data": {
    "organization": "default",
    "project": "shop",
    "environment": "production",
    "target": "new-checkout",
    "actor": "eva (local)"
  }
}`,
  verify: `import { Webhook } from 'standardwebhooks';

const webhook = new Webhook(process.env.WEBHOOK_SECRET); // whsec_…

// Throws when the signature is wrong or the message is too old.
const { type, data } = webhook.verify(body, request.headers);`,
};
