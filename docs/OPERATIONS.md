# Operations

You need Kubernetes 1.30 or later, Helm 3 and PostgreSQL 15 or later. Run PostgreSQL itself in a highly available form: the control plane keeps everything there.

## Install

Create the secret, then install the control plane. All values are described in [values.yaml](../projects/helm/biatec-feature/values.yaml).

```sh
kubectl create namespace feature
kubectl -n feature create secret generic biatec-feature \
  --from-literal=DATABASE_URL='postgres://user:password@host/feature?sslmode=verify-full' \
  --from-literal=BOOTSTRAP_ADMIN_PASSWORD="$(openssl rand -base64 24)"
helm install biatec-feature projects/helm/biatec-feature -n feature -f my-values.yaml
```

The first start creates the user `admin` and the environments development, staging and production. Production is protected, so the first change there needs two people.

Then install one edge for each environment. Create the edge key in the GUI under *Environments*; the key decides which environment the edge serves.

```sh
kubectl -n production create secret generic biatec-feature-edge --from-literal=EDGE_KEY='bfe_…'
helm install biatec-feature-edge projects/helm/biatec-feature-edge -n production \
  --set existingSecret=biatec-feature-edge \
  --set upstream.url=http://biatec-feature-control-plane.feature:9090
```

For an edge in another cluster, enable `syncIngress` in the first chart. The ingress controller must support gRPC and long connections. The edge then uses an `https://` address. If many clusters are far away, an edge can use another edge as its upstream; allow it with `networkPolicy.syncFrom`.

### Sign-in

| | Values | Key in the secret |
|---|---|---|
| Active Directory | `ldap.url`, `ldap.bindDN`, `ldap.baseDN`, `ldap.caConfigMap` for a private CA | `LDAP_BIND_PASSWORD` |
| Entra ID, Keycloak and others | `oidc.issuer`, `oidc.clientId`; redirect address `https://<host>/api/v1/auth/oidc/callback` | `OIDC_CLIENT_SECRET` |

Members of `controlPlane.adminGroup` are administrators. Assign other groups under *Access*. For Entra ID, the name is what the token contains: usually an object ID, or a role when `oidc.groupsClaim` is `roles`. Groups are read at sign-in, so a removed member keeps access until the session ends. Disable the user under *Access* to end it at once.

### Access to flagd ports

The flagd protocol has no authentication, so the listener is off by default. Before you set `flagd.enabled=true`, limit `networkPolicy.flagdFrom` to the applications that use it. Everyone who reaches the port can read all flags of the environment.

## Upgrade

Upgrade the control plane first, then the edges. Both charts replace one instance at a time. Neighbouring minor versions work together. Database migrations run at the start and are protected by a lock. Take a database backup before an upgrade: migrations are not reversed by `helm rollback`.

## Backup

Back up PostgreSQL. The disks of the edges are caches and need no backup.

When you restore an older database, all edges take over its state as soon as they connect, so flags return to the values of the backup. Compare the flags with the audit log of the lost period before you restore, if the old database is still readable. An empty database does not delete the flags of the edges.

## What happens during an outage

See [section 3.4 of the specification](SPECIFICATION.md#34-failure-behaviour). In short: flags keep working and cannot be changed. An edge without contact also does not learn about revoked keys or an emergency switch-off.

## Monitoring

Both services write JSON logs and serve `/livez`, `/readyz` and `/metrics` on port 9100. Set `serviceMonitor.enabled=true` to create a PodMonitor for the Prometheus operator.

| Metric | Alert when |
|---|---|
| `biatec_edge_upstream_connected` | 0 for 10 minutes: this edge gets no changes |
| `biatec_edge_snapshot_error` | 1: the edge refused a new state and serves the previous one |
| `biatec_edge_snapshot_revision` | replicas of one environment differ for 5 minutes |
| `biatec_edge_events_dropped_total` | increases: experiment data is lost |
| `biatec_control_plane_database_up` | 0 for 2 minutes |
| `biatec_control_plane_edges{state="behind"}` | above 0 for 10 minutes |
| `biatec_control_plane_edges{state="current"}` | below the number of replicas that you run |

## Change a key

Create the new key, update the applications or the secret of the edge, restart them, then revoke the old key. Several keys can be active at the same time.

## Our own deployment

`.github/workflows/release.yml` publishes images to GHCR, deploys them to staging, tests them, and deploys the same digests to production after approval. To activate it:

1. Create the GitHub environments `staging` and `production`. Add required reviewers to `production`; without them it deploys without asking.
2. Add the secret `KUBECONFIG_BASE64` to each. Use a service account that is limited to the namespace `biatec-feature-<stage>`.
3. Create the namespaces with the secrets `biatec-feature` and `biatec-feature-edge`. The edge key comes from the GUI, so install the chart `biatec-feature` once by hand, create a key for the environment named after the stage, and store it.
4. Check the host names in `deploy/environments`, and make the GHCR packages public or add `image.pullSecrets`.
5. Set the repository variable `DEPLOY_ENABLED` to `true`.

A tag such as `v0.2.0` also publishes images and charts with that version. The charts are signed: the repository secret `HELM_GPG_PRIVATE_KEY` holds the armored private key (and `HELM_GPG_PASSPHRASE` its passphrase, if it has one). Without it the charts are not published. To check a chart:

```sh
curl -fsSL https://raw.githubusercontent.com/scholtz/biatec-feature/main/projects/helm/pubkey.asc | gpg --dearmor > biatec.gpg
gpg --show-keys biatec.gpg   # must show C94E26E2D7378862D9E51229A2DA44A160966693
helm pull oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature --version <version> --verify --keyring biatec.gpg
```
