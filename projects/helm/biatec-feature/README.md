# Biatec Feature

Self-hosted feature flags and A/B tests for [OpenFeature](https://openfeature.dev). MIT licence, one edition, no limits.

This one chart installs all of it, or a part:

| Part | What it does | Switched on with |
|---|---|---|
| Control plane and admin GUI | API, GUI and distribution of flags. Keeps its data in your database | `controlPlane.enabled` (default `true`) |
| Edge | Evaluates the flags of **one environment** for your applications, over OFREP and, if enabled, the flagd protocol | `edge.enabled` (default `false`) |

Applications talk only to edges. An edge holds a complete copy of the flags of its environment: it keeps answering when the control plane or its database is down, and new replicas start from their peers.

## Requirements

- Kubernetes 1.30 or later
- PostgreSQL 15 or later, MySQL 8.4, or SQL Server 2022, with TLS. The chart does not install it. What differs between them is in [Operations](https://github.com/scholtz/biatec-feature/blob/main/docs/OPERATIONS.md#mysql).

To try the product on one computer, without Kubernetes, see [Getting started](https://feature.biatec.io/docs).

## Install

The chart is an OCI package, so there is no `helm repo add`. This describes version 1.1 and later; versions 1.0.x have the edge in a chart of its own, `biatec-feature-edge`.

### 1. Control plane and GUI

```sh
kubectl create namespace feature
kubectl -n feature create secret generic biatec-feature \
  --from-literal=DATABASE_URL='postgres://user:password@host/feature?sslmode=verify-full' \
  --from-literal=BOOTSTRAP_ADMIN_PASSWORD="$(openssl rand -base64 24)"

helm install biatec-feature oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature -n feature \
  --set existingSecret=biatec-feature \
  --set ingress.enabled=true,ingress.host=feature.example.com,ingress.tlsSecret=feature-tls
```

`DATABASE_URL` for the other engines: `mysql://user:password@host/feature?ssl-mode=VERIFY_IDENTITY` or `mssql://user:password@host:1433/feature`.

The first start creates the user `admin` with the password from the secret, and the environments development, staging and production. Production is protected: changes there need a second person.

### 2. An edge

Create an edge key in the GUI under *Environments*. The key decides which environment the edge serves, and it exists only once the control plane runs, which is why this is a second step.

**In the same release**, next to the control plane:

```sh
kubectl -n feature create secret generic biatec-feature-edge --from-literal=EDGE_KEY='bfe_…'

helm upgrade biatec-feature oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature -n feature \
  --reset-then-reuse-values --set edge.enabled=true --set edge.existingSecret=biatec-feature-edge
```

Applications use `http://biatec-feature-edge.feature`. The release must not share its namespace with an edge release named `biatec-feature-edge`: both would use that name. `--reset-then-reuse-values` needs Helm 3.14 or later; with an older one, give all your values again with `-f`.

**In a release of its own**, for each further environment, namespace or cluster:

```sh
kubectl -n production create secret generic biatec-feature-edge --from-literal=EDGE_KEY='bfe_…'

helm install biatec-feature-edge oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature -n production \
  --set controlPlane.enabled=false \
  --set edge.enabled=true \
  --set edge.existingSecret=biatec-feature-edge \
  --set edge.upstream.url=http://biatec-feature-control-plane.feature:9090
```

Applications use `http://biatec-feature-edge.production` as the address of the OFREP provider, with an SDK key from the GUI.

The name of the edge depends on whether the release has a control plane. Before you switch the control plane of a release with both off, set `edge.fullnameOverride` to the present name of the edge (`biatec-feature-edge` above), or applications lose its address.

For an edge in another cluster, enable `syncIngress` on the control plane. The ingress controller must support gRPC and long connections, and the edge then uses an `https://` address.

## Upgrade

```sh
helm upgrade biatec-feature oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature -n feature -f my-values.yaml
```

Upgrade the control plane first, then the edges in releases of their own. An edge in the release of the control plane is upgraded with it, which works too. Keep your settings in a file, and give it with `-f`. Put into it also what you added later with `--set`, such as `edge.enabled`: an upgrade with `-f` alone forgets it.

### From the chart biatec-feature-edge

Up to version 1.0 the edge had a chart of its own. Its installations upgrade in place to this chart: the StatefulSet, its services and volumes keep their names. Put the values you had under `edge:`, and switch the control plane off:

```yaml
controlPlane:
  enabled: false
edge:
  enabled: true
  existingSecret: biatec-feature-edge
  upstream:
    url: http://biatec-feature-control-plane.feature:9090
  # … the other values you had, here
```

`image` stays at the top. Then:

```sh
helm upgrade biatec-feature-edge oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature -n production -f edge.yaml
```

## Control plane values

| Value | Default | Meaning |
|---|---|---|
| `existingSecret` | | Required with the control plane. Secret with `DATABASE_URL` and, as needed, `BOOTSTRAP_ADMIN_PASSWORD`, `LDAP_BIND_PASSWORD`, `OIDC_CLIENT_SECRET`, `GITHUB_CLIENT_SECRET`, `SIGNING_KEY`, `SMTP_URL` (for `mail.provider=smtp`), `SENDGRID_API_KEY` (for `sendgrid`) |
| `ingress.*` | disabled | GUI and REST API |
| `syncIngress.*` | disabled | gRPC for edges in other clusters; the ingress controller must support gRPC |
| `database.caConfigMap` | | ConfigMap with `ca.crt`, for a database with a private CA. The file is `/etc/database-ca/ca.crt` |
| `ldap.*` | | Sign-in with Active Directory |
| `oidc.*` | | Sign-in with Entra ID, Keycloak or another OpenID Connect provider. `oidc.idClaim` identifies the person: `sub`, or `oid` for SCIM with Entra ID |
| `github.clientId` | | Sign-in with an OAuth app of GitHub |
| `signUp.enabled` | `false` | Everybody who can sign in may create an organization of their own |
| `signUp.maxOrganizations` | `200` | Sign-up closes at this number. Give every edge 10 MiB of memory for each organization, and every replica of the control plane 5 MiB |
| `publicEdgeUrl` | | Address of the edges for applications, shown in the examples of the GUI. `{environment}` is replaced |
| `mail.provider`, `mail.from`, `mail.fromName` | `none` | Sends invitations by e-mail: `smtp` or `sendgrid`, the credentials are in the secret |
| `webhooks.privateNetwork` | `false` | Webhooks of your own organization (`default`) may reach private addresses, and addresses without TLS |
| `controlPlane.adminGroup` | | Directory group whose members are administrators |
| `controlPlane.cookieSecure` | `true` | Set to `false` only when the GUI is used without TLS |
| `networkPolicy.syncFrom` | every source | Who may reach the gRPC port |
| `serviceMonitor.enabled` | `false` | PodMonitor for the Prometheus operator |
| `controlPlane.enabled` | `true` | `false` for a release that is only an edge |

## Edge values

| Value | Default | Meaning |
|---|---|---|
| `edge.enabled` | `false` | Install an edge |
| `edge.existingSecret` | | Required. Secret with the key `EDGE_KEY` |
| `edge.upstream.url` | control plane of the release | Control plane or another edge; `https://` across clusters |
| `edge.upstream.caConfigMap` | | ConfigMap with `ca.crt`, for a private CA |
| `edge.environment` | | Key of the environment. The edge then refuses flags of any other one |
| `edge.trustedKeys` | `[]` | Public keys of the control plane. The edge then only uses [signed flags](https://github.com/scholtz/biatec-feature/blob/main/docs/OPERATIONS.md#signed-flag-data) |
| `edge.replicas` | `3` | |
| `edge.persistence.*` | 1Gi | Cache of the last state, so that the edge starts without any other component |
| `edge.redis.existingSecret` | | Secret with the key `REDIS_URL`: keeps the last state in [Redis or Valkey](https://github.com/scholtz/biatec-feature/blob/main/docs/OPERATIONS.md#redis-or-valkey-for-the-edge) instead of on the disk |
| `edge.redis.caConfigMap`, `edge.redis.prefix` | | Private CA of Redis, and start of the names there |
| `edge.ingress.*` | disabled | OFREP for browsers and mobile apps |
| `edge.corsOrigins` | `["*"]` | Origins from which browsers may call the edge |
| `edge.flagd.enabled` | `false` | gRPC for flagd providers |
| `edge.networkPolicy.*` | enabled | Who may reach each port |
| `edge.fullnameOverride` | | Name of the resources of the edge |

The flagd protocol has no authentication. Before you enable it, limit `edge.networkPolicy.flagdFrom` to the applications that need it.

## Images

`image.registry`, `image.tag` (default: the version of the chart), `image.digests`, `image.pullPolicy` and `image.pullSecrets` apply to all parts.

## Verify the chart

The charts are signed. With the [public key](https://raw.githubusercontent.com/scholtz/biatec-feature/main/projects/helm/pubkey.asc), fingerprint `C94E26E2D7378862D9E51229A2DA44A160966693`:

```sh
curl -fsSL https://raw.githubusercontent.com/scholtz/biatec-feature/main/projects/helm/pubkey.asc | gpg --dearmor > biatec.gpg
helm pull oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature --version <version> --verify --keyring biatec.gpg
```

All values are described in `values.yaml`. Upgrades, backup and alerts: [Operations](https://github.com/scholtz/biatec-feature/blob/main/docs/OPERATIONS.md).

Biatec Feature is open source and free on your own servers. If you like it, please [sponsor it on GitHub](https://github.com/sponsors/scholtz).
