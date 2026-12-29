# Biatec Feature: control plane

Self-hosted feature flags and A/B tests for [OpenFeature](https://openfeature.dev). MIT licence, one edition, no limits.

This chart installs the management part: the control plane (API and distribution of flags) and the admin GUI. Applications do not talk to it. They talk to an edge, which you install in each environment with the chart `biatec-feature-edge`. Edges keep working when the control plane and its database are down.

## Requirements

- Kubernetes 1.30 or later
- PostgreSQL 15 or later, MySQL 8.4, or SQL Server 2022. The chart does not install it. What differs is in [Operations](https://github.com/scholtz/biatec-feature/blob/main/docs/OPERATIONS.md#mysql).

## Install

```sh
kubectl create namespace feature
kubectl -n feature create secret generic biatec-feature \
  --from-literal=DATABASE_URL='postgres://user:password@host/feature?sslmode=verify-full' \
  --from-literal=BOOTSTRAP_ADMIN_PASSWORD="$(openssl rand -base64 24)"

helm install biatec-feature oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature -n feature \
  --set existingSecret=biatec-feature \
  --set ingress.enabled=true,ingress.host=feature.example.com,ingress.tlsSecret=feature-tls
```

The first start creates the user `admin` with the password from the secret, and the environments development, staging and production. Production is protected: changes there need a second person.

Then create an edge key in the GUI under *Environments* and install an edge.

## Main values

| Value | Default | Meaning |
|---|---|---|
| `existingSecret` | | Required. Secret with `DATABASE_URL` and, as needed, `BOOTSTRAP_ADMIN_PASSWORD`, `LDAP_BIND_PASSWORD`, `OIDC_CLIENT_SECRET`, `GITHUB_CLIENT_SECRET`, `SIGNING_KEY`, `SMTP_URL` (for `mail.provider=smtp`), `SENDGRID_API_KEY` (for `sendgrid`) |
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

All values are described in `values.yaml`. Upgrades, backup and alerts: [Operations](https://github.com/scholtz/biatec-feature/blob/main/docs/OPERATIONS.md).

Biatec Feature is open source and free on your own servers. If you like it, please [sponsor it on GitHub](https://github.com/sponsors/scholtz).
