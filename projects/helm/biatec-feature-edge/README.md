# Biatec Feature: edge

Evaluates the feature flags of one environment for your applications, over OFREP and, if enabled, the flagd protocol. Applications use the unmodified [OpenFeature](https://openfeature.dev) providers. MIT licence.

Every edge holds a complete copy of the flags of its environment. It keeps answering when the control plane is down, and new replicas start from their peers.

## Requirements

- Kubernetes 1.30 or later
- A control plane, installed with the chart `biatec-feature`
- An edge key, created in its GUI under *Environments*. The key decides which environment the edge serves.

## Install

Install one edge in each environment:

```sh
kubectl -n production create secret generic biatec-feature-edge --from-literal=EDGE_KEY='bfe_…'

helm install biatec-feature-edge oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature-edge -n production \
  --set existingSecret=biatec-feature-edge \
  --set upstream.url=http://biatec-feature-control-plane.feature:9090
```

The replicas become ready when they have received their flags. Applications then use `http://biatec-feature-edge.production` as the address of the OFREP provider, with an SDK key from the GUI.

## Main values

| Value | Default | Meaning |
|---|---|---|
| `existingSecret` | | Required. Secret with the key `EDGE_KEY` |
| `upstream.url` | | Required. Control plane or another edge; `https://` across clusters |
| `upstream.caConfigMap` | | ConfigMap with `ca.crt`, for a private CA |
| `environment` | | Key of the environment. The edge then refuses flags of any other one |
| `trustedKeys` | `[]` | Public keys of the control plane. The edge then only uses [signed flags](https://github.com/scholtz/biatec-feature/blob/main/docs/OPERATIONS.md#signed-flag-data) |
| `replicas` | `3` | |
| `persistence.*` | 1Gi | Cache of the last state, so that the edge starts without any other component |
| `ingress.*` | disabled | OFREP for browsers and mobile apps |
| `corsOrigins` | `["*"]` | Origins from which browsers may call the edge |
| `flagd.enabled` | `false` | gRPC for flagd providers |
| `networkPolicy.*` | enabled | Who may reach each port |

The flagd protocol has no authentication. Before you enable it, limit `networkPolicy.flagdFrom` to the applications that need it.

All values are described in `values.yaml`. Upgrades and alerts: [Operations](https://github.com/scholtz/biatec-feature/blob/main/docs/OPERATIONS.md).

Biatec Feature is open source and free on your own servers. If you like it, please [sponsor it on GitHub](https://github.com/sponsors/scholtz).
