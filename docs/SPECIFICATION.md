# Biatec Feature: product specification

Version 1.0 (phase 1). Licence: MIT. Website: https://feature.biatec.io

## 1. Purpose

Biatec Feature is a free, self-hosted feature management platform for enterprises. It provides feature flags, targeting, progressive rollout and A/B testing. There is one edition: no paid tier, no seat, project, environment or request limits, and no licence key.

Applications integrate through **OpenFeature** and unmodified community providers. We do not require a proprietary SDK, so moving to or away from Biatec Feature is a provider configuration change.

### Goals

| # | Goal | Measured by |
|---|------|-------------|
| G1 | Applications keep evaluating flags when the control plane is down | Automated outage test: control plane stopped, *new* edge replica started, evaluations succeed |
| G2 | Drop-in for OpenFeature users | Unmodified `@openfeature/ofrep-provider`, `ofrep-web-provider`, `flagd-provider` (RPC and in-process) pass end-to-end tests |
| G3 | No single point of failure in our own components | Every component runs with two or more replicas; no component keeps unique state in memory |
| G4 | A bad configuration cannot break the data plane | Same engine validates at publish and at load; edge keeps last known good |
| G5 | Everything in the GUI is possible through the API | GUI only uses the public REST API, described by OpenAPI |

### Non-goals in phase 1

Hosted SaaS, proprietary SDKs, session replay, product analytics, warehouse-native experiment analysis.

## 2. What we learned from existing products

| Observation | Source | Design response |
|---|---|---|
| Unleash OSS allows 1 project and 2 environments. SSO, change requests and custom roles are Enterprise. | [Unleash OSS comparison](https://docs.getunleash.io/support/oss-comparison) | All of these are in the single MIT edition |
| Open-source Unleash Edge is deprecated, end of life 31 December 2026, in favour of Enterprise Edge | [Unleash availability](https://docs.getunleash.io/support/availability) | The edge is a core component, not an add-on |
| Flagsmith keeps some governance features, such as change requests, outside its open-source version. We did not verify the exact list for each plan. | [Flagsmith FAQ](https://docs.flagsmith.com/support/faq/open-source-self-hosted) | Same as above |
| GrowthBook: MIT core with a commercial `enterprise` directory | [GrowthBook](https://github.com/growthbook/growthbook) | No commercial directory in this repository |
| LaunchDarkly, 20 Oct 2025: a cloud-region failure was extended by cold caches and SDK reconnect storms; about 99% of server-side streaming connections failed in phase 2. They since decoupled delivery from management. | [LaunchDarkly post-mortem](https://launchdarkly.com/blog/what-happened-what-we-learned-and-how-were-improving/) | Delivery is a separate component inside the customer's environment; persisted snapshots; peer bootstrap; jittered backoff; polling works without streaming |
| Cloudflare, 18 Nov 2025: a generated file exceeded a size limit and the consumer panicked | [Cloudflare post-mortem](https://blog.cloudflare.com/18-november-2025-outage/) | Limits enforced at publish *and* load; invalid snapshot is rejected, never fatal |
| Google Cloud, 12 Jun 2025: blank policy fields replicated globally in seconds, crash loop, herd effect on restart | [Google incident report](https://status.cloud.google.com/incidents/ow5i3PPK96RduMcb1SsW) | Environments are published independently; evaluation errors fall back to the caller's default; randomised backoff |

What works well elsewhere and is kept: local evaluation (Unleash, LaunchDarkly), a relay near the application (Unleash Edge, LD Relay), a standard rule language (flagd), and sample-ratio checks with sequential testing (GrowthBook).

## 3. Architecture

```
            management zone                         │        each environment (dev, staging, prod, region…)
                                                    │
 browser ─▶ admin-ui ─REST─▶ control-plane ×N       │   edge ×N  (StatefulSet, snapshot on disk)
 CI/IaC ───────────REST────▶    │       ▲           │    ▲  ▲ └─ peer bootstrap (gRPC)
                                ▼       │           │    │  └── flagd gRPC (in-process and RPC providers)
                           PostgreSQL   └─ gRPC biatec.sync.v1 ── edge dials out
                                                    │    └───── OFREP HTTP (server, web and mobile providers)
```

### 3.1 Components

| Component | Path | Technology | State |
|---|---|---|---|
| Evaluation engine | `projects/engine` | Rust library | none |
| Protocol | `projects/proto` | Protobuf, tonic | none |
| Control plane | `projects/control-plane` | Rust, axum, tonic, sqlx | PostgreSQL only |
| Edge | `projects/edge` | Rust, axum, tonic | snapshot cache on disk, rebuildable |
| Admin GUI | `projects/admin-ui` | Vue 3, TypeScript | none |
| Website | `projects/website` | Vue 3, prerendered | none |
| Helm charts | `projects/helm` | Helm 3 | none |
| End-to-end tests | `projects/e2e` | Node, real OpenFeature providers | none |

### 3.2 Decisions

**D1. The flagd definition format is the compiled representation.** The GUI edits structured rules; the control plane compiles them to flagd JSON (JsonLogic with `fractional`, `sem_ver`, `starts_with`, `ends_with`). Any flagd in-process provider can therefore evaluate our flags, and our engine is tested against the public flagd conformance suite.

**D2. Environments belong to the installation, not to a project.** One edge deployment serves one environment for all projects. A company with 50 projects and 3 environments runs 3 edge deployments, not 150.

**D3. Snapshots are immutable and complete.** Each publish creates a snapshot per (project, environment) with a revision and SHA-256 checksum. No deltas: a consumer is either on revision N or it is not.

**D4. Edges dial out.** The control plane never connects into an environment. Only outbound 443 or 9090 is required from production.

**D5. The edge is its own upstream.** The edge serves the same `biatec.sync.v1` service it consumes. A new replica gets state from, in order: its disk, the control plane, a peer.

**D6. One write path.** Every mutation that can alter evaluation is a `Change` value. Direct edits, imports and approved change requests all execute the same code, so four-eyes protection cannot be bypassed through a less obvious endpoint such as editing a shared segment.

**D7. REST for people and automation, gRPC between components.** Browsers, `curl` and Terraform get JSON and OpenAPI. Component traffic is Protobuf over HTTP/2.

### 3.3 Protocol versioning

- Packages carry a major version (`biatec.sync.v1`). A breaking change means `v2` served next to `v1` for at least two minor releases.
- Within a major version only additive changes are allowed. CI runs `buf breaking` against the main branch.
- `Snapshot.schema_version` versions the *content*. Edges announce `max_schema_version`; the control plane must not send newer content. An edge that receives an unsupported version keeps its current snapshot and reports the error.
- Upgrade order is control plane first, then edges. An edge may be older or newer than the control plane by one minor release.

### 3.4 Failure behaviour

| Failure | Effect on applications | Effect on operators |
|---|---|---|
| All control planes down | None. Edges serve the last snapshot indefinitely, including new and restarted replicas | No changes possible |
| PostgreSQL down | None | API returns 503, readiness fails |
| One edge replica down | Kubernetes routes to others | Visible in Connected edges |
| All edges down | OpenFeature provider uses its cache or in-code defaults | Alert |
| Invalid snapshot | None, previous revision stays active | Error shown for that edge |
| Event ingestion down | None. Edge buffers up to a bound, then drops and counts | Gaps in experiment data |

SDK key revocation and kill switches do not reach an edge that is disconnected from the control plane. This is inherent to serving while disconnected.

## 4. Functional specification

### 4.1 Model

- **Project**: owns flags, segments and experiments.
- **Environment**: installation-wide; can be *protected*.
- **Flag**: key, type (`boolean`, `string`, `number`, `object`), kind (`release`, `experiment`, `ops`, `permission`), variants, owner, tags, `client_visible`.
- **Flag configuration**, one per environment: enabled, off variant, targeting rules, fallthrough, or custom JsonLogic. Has a version for optimistic locking.
- **Segment**: reusable named conditions.
- **Experiment**: flag and environment, control variant, metrics, status.

### 4.2 Evaluation

1. Flag not found gives `FLAG_NOT_FOUND`; the caller's default applies.
2. Disabled with an off variant serves that variant (`STATIC`). Disabled without one returns `DISABLED` and the caller's default.
3. Rules are checked in order; the first match serves a variant or a weighted split.
4. Otherwise the fallthrough applies: a variant or a split.

Splits hash `[flagKey, targetingKey]`, or another attribute with *bucket by*. Weights have a resolution of 0.001%. Raising a percentage only moves users in one direction. If the bucketing attribute is missing, the default variant is served.

Limits: 2 MiB per snapshot source, 64 levels of rule nesting, 5,000 flags per project.

### 4.3 Keys

| Key | Prefix | Grants |
|---|---|---|
| Server SDK key | `bfs_` | Evaluate all flags in one project and environment |
| Client SDK key | `bfc_` | Evaluate only `client_visible` flags. Safe to ship in browsers |
| Edge key | `bfe_` | Synchronise one environment. Secret |
| API token | `bft_` | REST API with a role. Secret |

Keys are 256-bit random values. Only SHA-256 hashes are stored. Hashes of SDK keys travel in snapshots, so an edge authenticates clients without the control plane.

### 4.4 Identity

- **Active Directory over LDAP(S)**: service bind, user search, user bind. Nested groups resolve through `LDAP_MATCHING_RULE_IN_CHAIN`.
- **Entra ID and any OpenID Connect provider**: authorization code flow with PKCE.
- **Local accounts** (Argon2id) for bootstrap and emergencies.

Roles are bound to a user or directory group, optionally limited to a project and an environment.

| Role | May |
|---|---|
| viewer | read |
| editor | change flags, segments, experiments; propose change requests |
| approver | editor, plus approve change requests and use the kill switch in protected environments |
| admin | everything, including environments, keys and access |

### 4.5 Governance

- In a *protected* environment changes need a change request approved by a different person with the approver role. This covers flag configuration, variants, client visibility and segments that are used there.
- **Kill switch**: an approver may switch a flag off immediately in a protected environment. It is audited.
- **Audit log**: append-only record of every change with before and after values.

### 4.6 Experiments

- The fallthrough split of a flag defines the allocation. Starting an experiment freezes that split.
- Exposure is recorded when the edge evaluates one flag for a unit that reaches the fallthrough split. Bulk evaluation does not count as exposure; web applications report exposure through the OpenFeature hook in `projects/events-js`.
- Unit keys are hashed in the edge. Raw user identifiers do not reach the control plane.
- Metrics: conversion rate or mean value per unit, optionally as a guardrail.
- Results show lift, 95% confidence interval, p-value, an always-valid sequential p-value (mSPRT) that is safe to check continuously, and a sample-ratio-mismatch test. Units seen in more than one variant are excluded and counted.

### 4.7 OpenFeature interfaces

| Interface | Port | Use |
|---|---|---|
| `POST /ofrep/v1/evaluate/flags/{key}` | 8080 | Server-side OFREP providers |
| `POST /ofrep/v1/evaluate/flags` | 8080 | Web and mobile OFREP providers, `ETag` and `304` |
| `GET /ofrep/v1/stream` | 8080 | Server-sent change events (OFREP 0.4), advertised to client keys |
| `flagd.sync.v1` | 8013 / 8015 | flagd in-process providers |
| `flagd.evaluation.v1` and `v2` | 8013 / 8015 | flagd RPC providers |

The bulk `ETag` is derived from the evaluated response, so it changes when flags, context or time-based rules change the result.

**flagd provider versions.** flagd changed the hash input of `fractional` in 2026. Biatec Feature implements the current algorithm, the one in `@openfeature/flagd-core` 5. In-process providers with an older core put users into other groups than the edge does. Use a current core, or OFREP or RPC, where evaluation always happens in the edge.

**Usage and exposure.** The edge counts single evaluations. It cannot see evaluations of in-process providers, and it does not count bulk requests, because those evaluate every flag whether the application uses it or not.

The flagd protocol does not define authentication. The listener is off by default. When enabled, restrict it with a NetworkPolicy or require a server key in metadata. A selector (`flagSetId=<project>`) picks the project.

`DEFAULT` is returned as evaluation reason when no rule matches, as flagd does. It is an OpenFeature reason although it is absent from the OFREP `reason` enumeration.

### 4.8 Dogfooding

The product controls its own features with a seeded `biatec-feature` project. The GUI reads them through the OpenFeature web SDK and OFREP. Defaults are compiled in, so the control plane starts and works without any edge.

## 5. Non-functional requirements

- **High availability**: control plane 2+ replicas behind a service, coordinated only through PostgreSQL (`LISTEN/NOTIFY` with polling as fallback). Edge 3 replicas. All components spread over nodes and zones and have a disruption budget.
- **Security**: non-root distroless images, read-only root filesystem, no plaintext secrets stored, parameterised SQL, session cookies `HttpOnly` and `SameSite`, failed-login throttling.
- **Observability**: `/livez`, `/readyz`, Prometheus `/metrics`, structured JSON logs.
- **Languages**: the GUI, the website and the error messages of the management API exist in 17 languages: Arabic, Chinese (simplified), Czech, English, French, German, Hindi, Indonesian, Italian, Japanese, Korean, Polish, Portuguese (Brazil), Russian, Slovak, Spanish and Turkish. The API follows `Accept-Language`; error codes do not change. Logs, the actions in the audit log, the API description and messages of the edge stay English. The suggested title of a change request is in the language of the person who proposes it. The person can change it, and it is stored as written, also in the audit log.
- **Compatibility**: PostgreSQL 15+, Kubernetes 1.30+.

## 6. Delivery

Every push builds and tests. Main and version tags publish multi-arch images to GHCR. Main also deploys to **staging** and runs smoke tests. A separate workflow, started by hand, deploys the *same image digests* to production: the latest ones from staging, or a chosen version.

### 6.1 Defaults chosen without confirmation

| Default | Where to change it |
|---|---|
| Images and charts under `ghcr.io/scholtz/biatec-feature`, repository `github.com/scholtz/biatec-feature` | `image.registry` in the charts, `src/site.ts` and `src/code.ts` of the website; the pipeline uses the real repository name |
| Hosts `feature.biatec.io` and `feature-stage.biatec.io` (website), `app.features.biatec.io` and `staging.app.features.biatec.io` (GUI) | `deploy/environments` |
| NGINX ingress and a cert-manager issuer named `letsencrypt` | `deploy/environments` |
| Only the website is deployed until the variable `DEPLOY_CHARTS` has more charts | [Operations](OPERATIONS.md#our-own-deployment) |

## 7. Phase matrix

This table is the source of truth for claims on the website.

| Capability | Phase 1 | Later |
|---|:---:|:---:|
| Projects, environments, flags, variants, rules, segments, splits | ✔ | |
| Custom JsonLogic, flagd import | ✔ | |
| OFREP including SSE; flagd sync and RPC | ✔ | |
| Edge with disk cache, peer bootstrap, chaining | ✔ | |
| Local, LDAP/AD and OIDC sign-in; scoped roles; API tokens | ✔ | |
| Protected environments, change requests, kill switch, audit | ✔ | |
| Experiments with sequential testing and SRM | ✔ | |
| Evaluation counts and last-seen per flag | ✔ | |
| Helm, GitHub Actions, two deployment stages | ✔ | |
| GUI, website and API messages in 17 languages | ✔ | |
| Importers for Unleash, LaunchDarkly and Flagsmith exports | | ✔ |
| Scheduled changes, automatic progressive rollout, webhooks | | ✔ |
| Signed snapshots (Ed25519) | | ✔ |
| Terraform provider, SCIM | | ✔ |
| CUPED, warehouse-native analysis | | ✔ |
| Automatic exposure for in-process providers | | ✔ |

The website compares each part of the OpenFeature standard with the implementation. The data is in `projects/website/src/status.ts`, with a link to the test or the code for each line. Change it together with the code.
