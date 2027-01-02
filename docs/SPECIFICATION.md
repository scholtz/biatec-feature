# Biatec Feature: product specification

Version 1.0 (phase 1). Licence: MIT. Website: https://feature.biatec.io

## 1. Purpose

Biatec Feature is a feature management platform for enterprises, free to host yourself. It provides feature flags, targeting, progressive rollout and A/B testing. There is one edition: self-hosted it has no paid tier, no seat, project, environment or request limits, and no licence key. The hosted service is paid by API requests (4.15) and limits what an organization can create (4.9).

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

Proprietary SDKs, session replay, product analytics, analysis that runs inside a customer's data warehouse (a warehouse can read exposures and add events through the API, see section 4.6).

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
                            Database    └─ gRPC biatec.sync.v1 ── edge dials out
                                                    │    └───── OFREP HTTP (server, web and mobile providers)
```

### 3.1 Components

| Component | Path | Technology | State |
|---|---|---|---|
| Evaluation engine | `projects/engine` | Rust library | none |
| Protocol | `projects/proto` | Protobuf, tonic | none |
| Control plane | `projects/control-plane` | Rust, axum, tonic, sqlx, mssql-rs | PostgreSQL, MySQL or SQL Server |
| Edge | `projects/edge` | Rust, axum, tonic | snapshot cache on disk or in Redis, rebuildable |
| Admin GUI | `projects/admin-ui` | Vue 3, TypeScript | none |
| Website | `projects/website` | Vue 3, prerendered | none |
| Helm charts | `projects/helm` | Helm 3 | none |
| End-to-end tests | `projects/e2e` | Node, real OpenFeature providers | none |

### 3.2 Decisions

**D1. The flagd definition format is the compiled representation.** The GUI edits structured rules; the control plane compiles them to flagd JSON (JsonLogic with `fractional`, `sem_ver`, `starts_with`, `ends_with`). Any flagd in-process provider can therefore evaluate our flags, and our engine is tested against the public flagd conformance suite.

**D2. Environments belong to the installation, not to a project.** One edge deployment serves one environment for all projects. A company with 50 projects and 3 environments runs 3 edge deployments, not 150.

**D3. Snapshots are immutable and complete.** Each publish creates a snapshot per (project, environment) with a revision and SHA-256 checksum. No deltas: a consumer is either on revision N or it is not.

**D4. Edges dial out.** The control plane never connects into an environment. Only outbound 443 or 9090 is required from production.

**D5. The edge is its own upstream.** The edge serves the same `biatec.sync.v1` service it consumes. A new replica gets state from, in order: its cache, the control plane, a peer. The cache is its disk or, if set up, Redis or Valkey shared by the replicas. It is never needed: the edge writes to it in the background, waits for it only for a few seconds at its start, reads it again while it has no complete state, and asks its peers until it has one. Only a replica with the whole current state writes to Redis, and makes it equal to that state.

**D6. One write path.** Every mutation that can alter evaluation is a `Change` value. Direct edits, imports and approved change requests all execute the same code, so four-eyes protection cannot be bypassed through a less obvious endpoint such as editing a shared segment.

**D7. REST for people and automation, gRPC between components.** Browsers, `curl` and Terraform get JSON and OpenAPI. Component traffic is Protobuf over HTTP/2.

**D8. Snapshots are signed with Falcon-1024.** Falcon also resists attacks with quantum computers. We use the deterministic variant of Algorand (`projects/signing`): replicas sign the same snapshot with the same result, and nothing about signatures is stored. The signature covers the project, the environment, the revision, the version of the schema, the hash of the content, and the hash of the flag definition alone, so that a provider which receives only the definition can check it too. Edges with `TRUSTED_KEYS` refuse everything else, from the control plane, a parent edge, a peer or their own cache, and keep the last good state. This protects the content on the way from the control plane to the evaluation, not its age: an old snapshot with a valid signature stays valid, because a restored backup has older revisions too, and neither the list of existing projects nor the time of publishing, which clients see as `lastModified`, is signed. It does not protect against somebody who controls the control plane or its database.

**D9. The control plane knows its storage only through interfaces.** `src/db` in `projects/control-plane` defines them by purpose, for example what the hub reads or what an edge report changes. `main` chooses the implementation and passes it to each part as the narrowest interface that part needs. A database engine is one module in `src/db` with all of its statements; an operation that it does not have is a compile error. Rules such as limits, approvals and which events count stay outside, so they cannot differ between engines, and are tested with replacements in memory. `tests/storage.rs` describes what every engine has to do, and `scripts/check-storage.sh` refuses database code anywhere else.

### 3.3 Protocol versioning

- Packages carry a major version (`biatec.sync.v1`). A breaking change means `v2` served next to `v1` for at least two minor releases.
- Within a major version only additive changes are allowed. CI runs `buf breaking` against the main branch.
- `Snapshot.schema_version` versions the *content*. Edges announce `max_schema_version`; the control plane must not send newer content. An edge that receives an unsupported version keeps its current snapshot and reports the error.
- Upgrade order is control plane first, then edges. An edge may be older or newer than the control plane by one minor release.

### 3.4 Failure behaviour

| Failure | Effect on applications | Effect on operators |
|---|---|---|
| All control planes down | None. Edges serve the last snapshot indefinitely, including new and restarted replicas | No changes possible |
| Database down | None | API returns 503, readiness fails |
| Redis of the edges down or slow | None. Edges start from the control plane or a peer | A warning in the log of the edge |
| One edge replica down | Kubernetes routes to others | Visible in Connected edges |
| All edges down | OpenFeature provider uses its cache or in-code defaults | Alert |
| Invalid snapshot, or one without a trusted signature | None, previous revision stays active | Error shown for that edge |
| Event ingestion down | None. Edge buffers up to a bound, then drops and counts | Gaps in experiment data |

SDK key revocation and kill switches do not reach an edge that is disconnected from the control plane. This is inherent to serving while disconnected.

## 4. Functional specification

### 4.1 Model

- **Project**: owns flags, segments and experiments.
- **Environment**: installation-wide; can be *protected*.
- **Flag**: key, type (`boolean`, `string`, `number`, `object`), kind (`release`, `experiment`, `ops`, `permission`), variants, owner, tags, metadata, `client_visible`. Metadata are up to 50 names with text of up to 1000 characters, numbers or booleans, and applications receive them with each value. The names `flagSetId`, `revision`, `experiment` and `reason` belong to the edge.
- **Flag configuration**, one per environment: enabled, off variant, targeting rules, fallthrough, or custom JsonLogic. Has a version for optimistic locking.
- **Segment**: reusable named conditions.
- **Experiment**: flag and environment, control variant, metrics, status.

### 4.2 Evaluation

1. Flag not found gives `FLAG_NOT_FOUND`; the caller's default applies.
2. Disabled with an off variant serves that variant (`STATIC`). Disabled without one returns `DISABLED` and the caller's default.
3. Rules are checked in order; the first match serves a variant or a weighted split.
4. Otherwise the fallthrough applies: a variant or a split.

Splits hash `[flagKey, targetingKey]`, or another attribute with *bucket by*. Weights have a resolution of 0.001%. Raising a percentage only moves users in one direction. If the bucketing attribute is missing, the default variant is served.

The operators *before* and *after* compare points in time. The attribute is ISO 8601 text in UTC, `2027-01-31` or `2027-01-31T12:00:00Z`; the condition does not hold for another offset, or without seconds. Applications send dates as text, in JavaScript with `date.toISOString()`: the OFREP provider and the provider for Node.js (4.14) convert a `Date`, but the flagd providers do not, and the condition does not hold then. They compile to standard JsonLogic that compares numbers, because the JsonLogic libraries of some languages do not compare text. In-process providers therefore understand them too. Fractions of a second are ignored. *Greater than* and *less than* need a number: in-process providers of some languages report an error for other text.

Limits: 2 MiB per snapshot source, 1 GiB of memory for its rules with all segments and evaluators written out, 64 levels of rule nesting, 5,000 flags per project, and 500,000 steps for one evaluation. A flag that needs more steps answers `GENERAL`, and the application uses its default. All flags of one request have 10,000,000 steps together.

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
  An account follows `objectGUID` (Active Directory) or `entryUUID`, so it survives a rename; accounts created before this move to it at their next sign-in. A directory with neither gives the account the short name together with the `createTimestamp` of the entry, so that a new person with the name of a deleted one gets an account of their own. Without that too, it follows the short name. At most 8 sign-ins ask the directory at the same moment. A password that the directory does not answer in time counts as nothing, so an outage locks nobody out.
- **Entra ID and any OpenID Connect provider**: authorization code flow with PKCE.
- **Local accounts** (Argon2id) for bootstrap and emergencies.
- **SCIM 2.0** (RFC 7643 and 7644): the identity provider creates, changes and disables the accounts for OpenID Connect at `/api/v1/scim/v2`, with an administrator's token of the operator's organization. `externalId` has to be the claim that identifies the person at sign-in; names and email addresses never connect an account. Groups are lists of these users, and roles are given to their name or their `externalId`. From the first group that a person is put into, only these groups count for them, and no longer those of the token. Filters, pages, `PUT` and `PATCH` are supported; bulk requests, sorting, ETags and passwords are not, and `ServiceProviderConfig` says so. There is one deviation from the standard: `active` cannot be removed, because both answers to whether the person may sign in would be a guess.

Roles are bound to a user or directory group, optionally limited to a project and an environment.

| Role | May |
|---|---|
| viewer | read |
| editor | change flags, segments, experiments; propose change requests |
| approver | editor, plus approve change requests and use the kill switch in protected environments |
| admin | everything, including environments, keys and access |

### 4.5 Governance

- In a *protected* environment changes need a change request approved by a different person with the approver role. This covers flag configuration, variants, metadata, client visibility and segments that are used there.
- **Kill switch**: an approver may switch a flag off immediately in a protected environment. It is audited.
- **Audit log**: append-only record of every change with before and after values.
- An API token counts as the person who created it, also after it was revoked. Nobody can approve their own change with a token, or approve what their token or assistant proposed. This holds only while tokens stay with the person who created them: do not hand a token to somebody who may approve.
- **Permissions**: the four roles (viewer, editor, approver, administrator) are sets of permissions, and every check asks for a permission: `flags_write`, `changes_approve`, `project_manage`, `members_manage`, `tokens_manage`, `webhooks_manage`, `audit_read` and `organization_manage`. A role is given for the whole organization, one project or one environment, so each product has its own people: an administrator of one project manages the roles, invitations and tokens of this project and nothing else, and sees only those.
- **Reading**: any role in a project reads what belongs to the whole project: flag definitions with their variants, segments with their rules, and the counts in the list of projects. What belongs to one environment needs a role that covers it: the configuration and state of flags, evaluations, a trial evaluation, SDK keys, experiments with their results, change requests and schedules (only when every environment that they change is covered), and the audit log of the project, where the values of a proposal or schedule that reaches further, and why a scheduled change failed, are left out. The histories of change requests and schedules hold the newest of the project, of which the reader sees those within reach. To approve, reject or cancel a proposal or schedule that reaches further, or to revoke a key of another environment, is answered as if there were no such item; authors can still withdraw their own proposals. An API token reads what its scope covers. Who may do what (roles, members, invitations and tokens) is in the audit log only for those who manage the members of what is asked for: the organization, or a project.
- **Delegation without escalation**: nobody gives, invites or creates more than they have in the same scope: roles, invitations and tokens are checked against the permissions of the caller there, and each change is audited. Whoever holds less than the role of a binding or of an open invitation cannot remove or revoke it. A token can be made with fewer permissions than its role (`permissions` in `POST /tokens`) and is cut to its owner as described below. The role that is stored with such a token is the largest one without more, so a version that does not know the list gives less, never more.
- **Roles of the organization**: with `organization_manage`, an administrator defines roles from the permissions (`PUT /custom-roles/{name}`: up to 20, a name of up to 18 lowercase letters, digits and dashes, a description, at least one permission; with `new` it only creates, and with `replaces`, the description and permissions as they were read, it only changes a role that is still like this) and gives them like the built-in ones (`custom_role` in `POST /role-bindings`, for a person or directory group, in any scope). The assignment has the role `c:` and the name, so membership, scopes and deletion work as for the others. Whoever defines or changes a role needs every permission of it in the whole organization, and whoever gives it needs them in the scope, so a role cannot lead beyond one's own rights. A change applies to everybody who has the role at the next request, a role that is given cannot be deleted, and a custom role is never counted as an administrator, so the last administrator rule is not changed by it. Invitations and tokens use the built-in roles, and a token of a person with a custom role chooses its permissions from those of the person.
- **Tokens of people**: everybody with a role creates tokens for themselves, with at most their own role in the scope that they have (`POST /tokens`), and sees and revokes only their own (`GET /tokens`, `DELETE /tokens/{id}`); administrators see and revoke all of the organization. A token never has more than its owner has now: at each request its role is cut to the roles that the owner holds in the scope of the token, so it gets smaller when the owner loses a role and stops when the owner loses all of them, is disabled or is deleted. A token that comes back with a new role of the same person works again only if it is still in its time; creating one checks the rights of the owner under the lock of the organization, and so does every other change by an administrator token. Changes of flags, experiments and schedules, changes of environments, the removal of edge keys, the creation of local users and the blocking of an organization check the rights when the request is read. A token creates tokens only if it is one of an administrator, and a person who does not administer the organization has at most 10.

### 4.6 Experiments

- The fallthrough split of a flag defines the allocation. Starting an experiment freezes that split.
- Exposure is recorded when the edge evaluates one flag for a unit that reaches the fallthrough split. Bulk evaluation does not count as exposure; applications report exposure through the OpenFeature hook in `projects/events-js`. For in-process providers the definition of a flag with a running experiment has the metadata `biatecExposure`, which no answer of the edge contains. The hook then sends the context with the exposure to `/v1/events`, and the edge checks it against the eligibility of the experiment, as for single evaluations. Starting an experiment does not need an approval for this marker.
- Unit keys are hashed in the edge. Raw user identifiers do not reach the control plane.
- Metrics: conversion rate or mean value per unit, optionally as a guardrail.
- Results show lift, 95% confidence interval, p-value, an always-valid sequential p-value (mSPRT) that is safe to check continuously, and a sample-ratio-mismatch test. Units seen in more than one variant are excluded and counted.
- **CUPED.** The covariate of a unit is the same metric in the 14 days before its first exposure (zero if there is nothing). The weight is the regression coefficient within the two groups, and the adjusted outcome is the outcome minus the weight times the covariate. The difference of the groups keeps its expected value because the units were assigned by chance, and its variance shrinks by the square of the correlation. The result shows both, and the conclusion uses the adjusted one when it exists (`verdict_basis` says `cuped` or `plain`), which needs a covariate that is not the same for everybody. So that there is data from before the start, metric events are collected from the creation of a draft experiment on, and the environment of an experiment republishes at its creation. Events older than the retention of metrics are gone.
- **Data warehouse.** The analysis always runs in Biatec Feature. `GET /projects/{project}/experiments/{experiment}/exposures?after=&limit=` pages through the units with variant, time of the first exposure and whether the unit saw more than one variant, in the order of the unit. The unit is the first 16 bytes of the SHA-256 of the project name, a NUL character and the targeting key, as lowercase hexadecimal text, so a warehouse computes it for its own identifiers and joins the tables. `POST .../experiments/{experiment}/metrics` adds up to 1,000 events (`event`, `targeting_key` or `unit`, `value`, RFC 3339 `at`) to a draft or running experiment, also from before the start. They are stored like events from the SDKs, within the limit of events per day, and need the role editor, as does reading the units, because hashes of known identifiers can be guessed.

### 4.7 OpenFeature interfaces

| Interface | Port | Use |
|---|---|---|
| `POST /ofrep/v1/evaluate/flags/{key}` | 8080 | Server-side OFREP providers |
| `POST /ofrep/v1/evaluate/flags` | 8080 | Web and mobile OFREP providers, `ETag` and `304` |
| `GET /ofrep/v1/stream` | 8080 | Server-sent change events (OFREP 0.4), advertised to client keys. A client that connects again with `Last-Event-ID` hears at once of a change that it missed |
| `flagd.sync.v1` | 8013 / 8015 | flagd in-process providers |
| `flagd.evaluation.v1` and `v2` | 8013 / 8015 | flagd RPC providers |

**Reasons.** `STATIC`, `TARGETING_MATCH`, `SPLIT` when a percentage split took part, `DISABLED`, and `DEFAULT` when no rule matches. The OFREP list of reasons has no `DEFAULT`. The edge therefore answers `UNKNOWN` over OFREP and adds `"reason": "DEFAULT"` to the metadata. Over flagd RPC the reason is `DEFAULT`, as in flagd. In-process providers determine the reason in their own code; `@openfeature/flagd-core` says `TARGETING_MATCH` where a split decided, the provider for Node.js (4.14) says `SPLIT`.

**Error codes.** `PARSE_ERROR` for a request or flag that cannot be read, `INVALID_CONTEXT`, `FLAG_NOT_FOUND`, `TYPE_MISMATCH` (flagd) and `GENERAL`. `TARGETING_KEY_MISSING` is never sent, because a missing key is not an error here (4.2). An unknown key gets `401` only while the edge is connected and has the flags of all projects. Otherwise the key may be new, and the answer is `503`: providers give up for good after a `401`.

**Re-fetch after a change.** A change event carries the revision as `etag` and the time as `lastModified`. When a client sends them back as `flagConfigEtag` and `flagConfigLastModified`, a replica that is still behind waits up to two seconds for that state, and then answers with the newest one it has.

**Rate limit.** `RATE_LIMIT_PER_SECOND` limits OFREP and event requests per SDK key in each replica, with bursts of twice the rate. More are answered with `429` and `Retry-After` in seconds. A request with expensive rules counts as several, one for each 5,000 steps. Bulk requests that answer a change event (they carry its revision, and it is newer than the edge or the edge changed within the last minute) and new connections to the event stream have a separate limit, 100 times as high for a burst and 10 times after that: all browsers share one key and ask at the same moment, and their provider does not try again after a `429`. A page that loads, or a tab that was hidden for long, sends the same request without a revision. It counts for the ordinary limit, and after a `429` it keeps the state that it has until the next change. `STREAMS_PER_PROJECT` limits the open event streams of a project in each replica, without a limit by default. The limit therefore protects against abuse and has to be well above the highest expected load. The default is no limit.

**Context values of the edge.** `CONTEXT_VALUES`, a JSON object, is added to the context of every evaluation, for example the region. As in flagd, it wins over values with the same name from the application. `targetingKey` is not allowed, because all users would be the same one. In-process providers receive it as the sync context.

**Tracking.** The community providers do not implement `track`. `withTracking` of `@biatec/feature-events` adds it in JavaScript; the provider for Node.js (4.14) has it. Other languages send `POST /v1/events`. Metric values are between -1e15 and 1e15.

**Custom fields.** A metric of `POST /v1/events` can have `fields`, an object with what else the application knows about the event: booleans, strings, numbers, structures and lists (OpenFeature 6.2.2). `@biatec/feature-events` and the provider for Node.js send all of the tracking details except `value`.

- **Limits**: at most 20 fields, names of at most 100 bytes at every level, 5 levels of structures and lists counting the fields themselves, 2048 bytes as JSON, and no NUL characters. The packages send an event beyond them without its fields and count it in `droppedFields`; the edge and the control plane leave out such fields too and keep the event, so that the other events of a request are not lost. An edge holds up to 16 MiB of fields that wait to be sent, at all times, not only while the control plane cannot be reached. Projects share them: when they are full, events of the project that holds the most lose their fields for those of the others. `biatec_edge_events_dropped_total` counts every event that an edge keeps without its fields.
- **Where they go**: they travel as `MetricEvent.fields_json`, are stored with the event, and are sent to data warehouses. The results of experiments do not use them, and the GUI and the management API do not show them. Like the event itself they are stored only while a running or draft experiment measures an event of this name.
- **Personal data**: unlike the targeting key they are not hashed. Whoever calls `track` decides what is in them, so leave out what must not be stored. They are deleted together with their event: after 90 days for organizations; those of the operator's own organization stay until their project or environment is deleted. Copies in a data warehouse are the customer's to delete.
- **Versions**: an edge, relay edge or control plane from before leaves the fields out and counts the event, and an SDK from before sends none.

The published OFREP description is part of the tests: every kind of answer of a real edge is validated against it.

The bulk `ETag` is derived from the evaluated response, so it changes when flags, context or time-based rules change the result.

**flagd provider versions.** flagd changed the hash input of `fractional` in 2026. Biatec Feature implements the current algorithm, the one in `@openfeature/flagd-core` 5. In-process providers with an older core put users into other groups than the edge does. Use a current core, or OFREP or RPC, where evaluation always happens in the edge. flagd 0.20 added the operator `resolve`, which is not supported yet.

**Usage and exposure.** The edge counts single evaluations. It cannot see evaluations of in-process providers, which report exposure through the hook (the usage of flags stays unknown), and it does not count bulk requests, because those evaluate every flag whether the application uses it or not.

**API requests.** The edges also count the requests that they answer, by project. The hosted service bills them. One request is one OFREP evaluation of one flag or of all flags (also when the answer is "not modified"), one flagd resolve call or `ResolveAll`, one fetch of all flags, and each flag configuration sent on a flagd sync stream. Collected events, change event streams, metadata, the management API and refused requests do not count. The counts travel with the event reports, so a repeated report counts once, if it comes again within 14 days. A request is counted on the day (UTC) on which its report arrives. The control plane keeps one sum per organization, project and day for 400 days, also when the project or the organization is deleted, and shows an administrator the last 30 days in `GET /api/v1/usage`. An edge that stops before it could report loses its counts, and requests of a project that is deleted before their report arrives are not counted; both are in favour of the customer.

The flagd protocol does not define authentication. The listener is off by default. When enabled, restrict it with a NetworkPolicy or require a server key in metadata. A selector (`flagSetId=<project>`) picks the project.

### 4.8 Dogfooding

The product controls its own features with a seeded `biatec-feature` project. The GUI reads them through the OpenFeature web SDK and OFREP. Defaults are compiled in, so the control plane starts and works without any edge.

### 4.9 Organizations and the hosted service

One installation can serve many organizations. A self-hosted installation has one, `default`, and behaves as before.

- **Organization**: owns projects, members, API tokens, invitations and its part of the audit log. Environments, edges and edge keys belong to the installation and are run by its operator.
- **Operator**: an administrator of the organization `default`. Only the operator changes environments and edge keys, sees the edges with the projects of everybody, and disables accounts.
- **Boundary**: every request acts in one organization: the one of the token, or the one that the session has chosen. The GUI names the organization that it shows in the header `X-Biatec-Organization`, so two tabs can work in two organizations; the server refuses a request for an organization without membership. Permissions are loaded for this organization only, and a project outside of it does not exist for the request (`404`). An administrator without a project scope is therefore an administrator of one organization, never of the installation.
- **Project keys** are unique in the installation, because edges use them. Outside `default` the server puts the key of the organization in front, `acme.web`. Organization keys contain no dot, so nobody can take the key of somebody else.
- **Accounts** belong to a person, not to an organization. Membership is a role binding. Directory groups give roles only in `default`.
- **Sign-up** (`SIGN_UP=true`): sign-in with GitHub, then the person creates an organization or follows an invitation. The server asks GitHub only for the public profile. Invitations are links with a secret, valid once, for seven days, and only as long as their author is an administrator. No mail is sent.
- **Approval by a second person** is a setting of each organization, off for a new one: a person alone could otherwise never change production.
- **Limits** per organization outside `default`: 5 projects, 25 members, 20 API tokens, 5 webhooks and 25 open invitations; per project 200 flags, 50 segments, 20 SDK keys, 20 experiments, 50 open change requests and 200 waiting schedules; 256 KiB of compiled flags per project and environment, or 1 MiB of memory with all segments written out, disabled flags included; 128 KiB per request, 120 KiB for the configuration of a flag in one environment, 4 requests at a time in each replica (others wait), and besides them the results of one experiment, which may take 20 seconds, 1,000 changes and 10 MiB of audit entries in 24 hours, 20 metrics per experiment, and 20,000 stored exposures and metrics per project and day. Turning a flag off is never refused because of a limit, and proposals to do so have 200 changes and 10 MiB of their own, and up to 200 requests can be open with them. One person can create 3 organizations, and at most 5 in a calendar month, deleted ones included, so that deleting and creating again does not give the free requests without end, and an installation closes the sign-up at 200 (`MAX_ORGANIZATIONS`). Edges limit requests per key, and share their buffer for events fairly between projects.
- **Oversight**: the operator sees every organization in the GUI and the API (`/operator/overview`, `/operator/activity`, `GET /all-organizations/{organization}` and its `/audit`), read only: per month the requests that were free, billable and not billed, computed as invoices are, the invoiced, paid, outstanding and overdue amounts, the members, roles, tokens (never their secrets), invitations and audit log of each organization, and the latest changes everywhere without their values. An organization that another administrator creates or deletes is also entered in the audit log of the operator, which outlives it. Administrators of other organizations see only their own.
- **Blocking**: the operator can block an organization with `PATCH /all-organizations/{organization}`. Nobody can work in it then, its tokens and SDK keys do not work, and its administrators cannot create another one.
- **Leaving**: an administrator can delete the organization with everything in it, including its audit entries. Events of experiments are deleted in the background right after that.

Every route of the management API is tested with a member of another organization. The list comes from the route table, so a new route without a case fails the test.

### 4.10 AI assistants

`POST /api/v1/mcp` serves the Model Context Protocol, both the version of 2026-07-28 and the older ones that begin with `initialize`. There are no sessions, so every replica answers every request.

- A tool is a name for a route of the REST API and runs through it with the caller's API token. Permissions, approvals, limits and audit log are therefore those of the API.
- Only API tokens are accepted, never the cookie of a browser, and requests with an `Origin` header are refused.
- The GUI has a page *AI assistants* for everybody with a role: how to create a token, the address of the installation, and the settings to copy for Claude Code, Claude Desktop, Cursor, VS Code and other clients, in all 17 languages.
- No tool shows or creates a key or token, manages members, approves a change or deletes something. An assistant can propose to delete a segment, and a person decides.

### 4.11 Webhooks

An administrator of an organization can have its changes sent to an address, with a POST request for each entry of the audit log. The format is that of [Standard Webhooks](https://www.standardwebhooks.com), so receivers can check the signature with its libraries.

- **Choice**: all changes, or only some kinds and projects. A kind is the part of the action before the dot, such as `flag`. A webhook for certain projects does not hear about changes that belong to no project.
- **Content**: `type` is the action, such as `flag.update`, `timestamp` the time of the change, and `data` has the organization, project, environment, target and actor, whose names are cut after 200 characters. The values before and after the change are not sent. Whoever may see them can ask the API.
- **Delivery**: a change and its messages are stored in one transaction. A message can arrive more than once, always with the same `webhook-id`, and in another order. Each replica sends two messages of an organization at a time, and each webhook gets one. It has 15 seconds to answer with a status from 200 to 299. Redirects are not followed.
- **Failures**: a message is sent again after 5 seconds, 1, 5 and 30 minutes, 2 and 5 hours, and then every 10 hours, or later if the receiver asks for it with `Retry-After`. After three days it is given up. A webhook for which nothing has worked for three days and ten attempts is turned off, and so is one that answers with 410. The audit log says so. Changes are not kept for a webhook that is turned off. After each change of its settings, what still waits is sent at once.
- **Secret**: the server creates it and shows it once. It signs with HMAC-SHA256, so it is stored readable. To replace it, create a second webhook and delete the first one.
- **Addresses**: only `https://` and only public addresses, checked again for each connection, unless the operator allows private ones for their own organization (`WEBHOOK_PRIVATE_NETWORK`). Only administrators see the address, because it can contain a secret. The audit log has its host, and says whether the address was changed.
- The newest 50 messages of the last seven days can be read with their results, and a test message can be sent at any time.

### 4.12 Scheduled changes and rollouts

A change can wait for its time. A rollout raises the share of a variant in steps. Both are applied by the same code as a change by hand (4.5): the version check, the audit log, webhooks, publication and limits are the same, and the audit log shows the actor as `<name> (scheduled)`.

- **Scheduling**: an editor gives changes and a time, `POST /projects/{project}/schedules`. The change is tried once when it is scheduled, so mistakes show at once. The time is within a year, and the database decides when it is due, so replicas with different clocks agree.
- **Protected environments**: nothing is skipped. A change request has an optional `apply_at`. When a second person approves it, it is put in the queue instead of being applied, and it is applied as approved. Scheduling directly in an environment that needs approval is refused. If an environment becomes protected after an editor has scheduled a change, the change fails at its time.
- **Conflicts**: a change carries the version that it is based on. If the flag was changed after the schedule was made, the change fails with the usual conflict, and nothing is overwritten. The same happens when the daily limit of changes is reached, or an experiment has locked the split. A schedule that failed stays in the list with the reason in English.
- **Rollout**: `POST /projects/{project}/rollouts` gives a flag, an environment, the variant to roll out and 1 to 20 steps, each with a time and a share of more than 0 and at most 100 percent with up to three decimals. The flag has to serve one variant in the environment, without a split. Each step serves the new variant to its share and the old one to the rest, with the new variant first, so units that have it keep it when the share grows. A step runs only if the flag is as the step before left it. If somebody changed it by hand, or an experiment locks the split, the step fails and the later steps are cancelled. Without a guard a rollout goes by time only.
- **Guarded rollout**: a rollout can have a `guard`: 1 to 5 metrics (`event`, `kind` of `conversion` or `mean`, `lower_is_better`), an `action` of `pause` (default) or `rollback`, and `min_units`, 30 to 1,000,000 with 100 by default. The last step has to be 100 percent, so that every share below it is followed by a step that can be held back. Applications report who saw which variant and what they did as for experiments (4.6): bulk evaluations and in-process providers need the hook of `@biatec/feature-events`.
  - **Measurement**: while a step runs, the units that have the new variant are compared with those that have the old one. Every step is measured afresh, because units move to the new variant when its share grows, and a measurement over several steps would compare groups that were not formed by chance. The measurement is stored like an experiment and is not listed as one. Its key, `rollout-` with the series and the measurement, is in the metadata `experiment` of single evaluations, and for in-process providers the flag has it as `biatecMeasurement`, so that the hook reports units again for each step: build `@biatec/feature-events` from the same release as the control plane (it is not published to npm): an earlier build reports each unit only once.
  - **Harm**: a metric is worse significantly when the always-valid sequential p-value is below 0.01 in the harmful direction, with at least 30 units per variant. The control plane looks about every minute, and again before a step. It then pauses the rollout, or turns it back where that was chosen, and the audit log and the webhooks say so, with `metric guard` as the actor. In an environment that needs approval, turning back by itself is part of what the second person approves. Where it cannot turn back, for example at the daily limit of changes, it pauses; switching the flag off is possible then too. A rollout that a person has paused is left as it is, and the harm is noted on it. Resuming starts a new measurement.
  - **Waiting**: a step waits until each variant has `min_units` units since the step before, while the flag is switched off, archived or has custom targeting (what was measured is discarded, and measuring starts anew when it is switched on), while another rollout of the same flag and environment is measured, and while the two groups do not have the sizes that the share gives them. The later steps move with it, and the step says in its outcome how far it is. A step whose metrics cannot be read does not run, and is tried again as under *Failures that pass*. A metric that nobody sends shows no difference, so check that events arrive before you rely on it. Units that did not evaluate the flag since the step are not measured. When the daily limit of events is reached, what was measured is looked at a last time and discarded, and measuring starts anew the next day. A rollout that cannot be measured, because the definitions with it would be too large, is paused. A paused rollout goes on measuring, so that its numbers can be looked at, and those events count to the daily limit: cancel a rollout that will not go on.
- **Approval of a rollout**: in an environment that needs approval, each step is a change request, and approving or rejecting one decides all of them. A step whose time has passed by then is applied at once, and the later steps follow as under *Late steps*.
- **Late steps**: a step that is applied more than a minute after its time, because the server was down, the approval came late or the organization was blocked, moves the later steps of its rollout by as much. The time between the steps stays, so there is time to see what each one does, and the audit log says so. A delay of up to a minute moves nothing: the time between two steps can be that much shorter, and steps that are closer than that may follow each other at once. A token that scheduled the rollout has to be valid at the new times as well, so give it room beyond the last planned step.
- **Failures that pass**: when a change cannot be applied because of a fault of the server or the database, it is tried again after a pause that grows from 10 seconds to 15 minutes, and the later steps of its rollout wait for it. Other changes do not. After about a day it fails like any other. A deletion of a segment that is tried again deletes the segment as it is then, as one that was edited before the planned time.
- **Cancelling**: an editor cancels a step that waits, and the rest of its rollout goes with it. A person cannot change a schedule in another way than with pause and resume.
- **Pause and resume**: whoever may cancel a change may pause it (`POST /projects/{project}/schedules/{id}/pause`) and resume it (`.../resume`). Resuming an approved change needs what approving it does, an approver who is not its author, so that a pause does not let one person choose when it goes live. A step of a rollout pauses all steps that wait. Nothing of it is applied while it is paused, also not by a replica of the previous version during an upgrade. After resuming, a step whose time has passed is applied at once, and the later ones follow as under *Late steps*. Pausing is never refused by the daily limit of audit entries, resuming can be. A paused change counts to the limit of waiting schedules, stays in the list until it is resumed or cancelled, and starts its attempts anew. The author needs the right to make the change when it is applied, not when it is resumed.
- **Turning back**: `POST /projects/{project}/schedules/{id}/rollback` with any step of a rollout that has not run stops all of them for good and serves the old variant again (targeting rules stay as they are), with the rights needed to cancel. It is refused, and nothing changes, unless the flag is as the last step left it. Before the first step has run there is nothing to turn back: the steps are only cancelled, and the flag stays as it is. Where the environment needs approval, turning back is a change request, which only a person, or a token of one, can make. The steps are paused first, so that none runs meanwhile, and then cancelled together with the change or the request. When that does not work, for example at a daily limit or at the limit of open change requests, they stay paused, and the answer has the mode `paused` and the reason: turning back can be tried again, and the rollout cancelled or resumed, an approved one as under *Pause and resume*. When the old variant is served already, the steps are only cancelled. When the proposal is rejected or goes stale, the flag is changed by hand.
- **Actor**: a schedule uses the authority of the approval or, where none is needed, of the environment as it is at its time. Its author still needs the right to make the change then: after losing the role, being disabled or removed, or after the token is revoked or has expired, the change fails and the later steps are cancelled. Changes of a blocked organization wait until it is allowed again.
- **Limits**: 200 waiting schedules per project. The 50 newest finished ones are listed, and they are deleted after 90 days. A rollout of 20 steps needs 20 change requests where approval is needed.
- The tools `list_scheduled_changes`, `schedule_change` and `plan_rollout` are available to AI assistants. They cannot cancel.

### 4.13 Importers

`projects/importer` (`@biatec/feature-import`, TypeScript, MIT) reads an export of Unleash, LaunchDarkly or Flagsmith and creates flags and segments through the public API. It has no access to the database and no rights of its own: it uses an API token with the role editor, given in the variable `BIATEC_FEATURE_TOKEN` and never on the command line.

- **Plan first**: without `--apply` nothing is changed, and the tool prints the plan with a remark for each thing that does not carry over (levels info, warning, review, skipped). `--json` prints the plan itself.
- **Nothing is widened**: what cannot be mapped faithfully (a prerequisite, a context kind other than the user, an unknown operator, a segment without its rules, several strategies of Unleash that each take only a share of the users) is imported switched off in that environment and marked REVIEW. A flag never reaches more people than in the source.
- **Existing is left alone**: flags and segments are created, and what exists is not changed, also not when a run stopped halfway: a flag that is only partly set up has to be archived and deleted before the next run. A segment that exists with other rules than the export is not used: the flags that refer to it are not created. The plan lists what exists already.
- **Missing attributes**: in the other products a negated condition never holds for a person without the attribute. Here an `exists` condition is added for it, and among alternatives a negated condition is not imported (REVIEW).
- **Connection**: the token goes only to `https://` addresses, and to `http://` only on this computer. Configurations are set with the version of the flag, so a change by another person is not overwritten.
- **Environments**: `--map source=target` names the environments. A Flagsmith export is one environment, given with `--environment`. Before anything is created the tool checks that every target environment exists and that two source environments do not go to one, and otherwise stops. A conflict from the server (for example the daily limit) is a failure, never "exists".
- **Segments of LaunchDarkly** are per environment. `--segments-environment` names the environment of the file (it is assumed when all flags have only one), and flags of other environments that use segments are imported switched off. A segment that refers to another segment is not imported.
- **Formats**: LaunchDarkly (flags, segments, with the weights of 100000), Unleash (the export of features, strategies and segments, where segments carry no constraints), Flagsmith (the document of an environment, or the export of features). The input is limited to 8 MiB.
- **Known differences**: percentages are decided by the hash of Biatec Feature, so some people are in another group than in the source. Unleash variants are not imported. Some operator and parameter names of the formats are inferred from documentation and are not verified against every version.

### 4.14 Provider for Node.js

`projects/provider-js`, the package `@biatec/feature-provider`, is an OpenFeature provider for the server SDK of Node.js. It reads the flags from the flagd sync stream of the edge (4.7) and evaluates them in the process with `@openfeature/flagd-core`, as the in-process provider of flagd does. It is not published to npm yet.

**Start without an edge.** The application names a directory (`copy.directory`), and the provider keeps the last flags there. When the edge cannot be reached at the start, the provider starts from that copy and reports `STALE`; it goes on connecting and becomes `READY` again, and reports the changes, when the edge answers. Without a copy, or when the copy cannot be used, the start fails as with any provider, and the provider recovers when the edge answers later.

- **When it is used.** Only when the edge cannot be reached: at once when the connection fails, otherwise after `connectTimeout` (2 seconds). A refusal of the edge (key not valid, revoked, or the project unknown) is never answered from the copy; it removes the copy, and a running provider that gets one drops its flags and reports an error.
- **What is saved.** The flags in the format of flagd and the context values of the edge, written to a temporary file and renamed, readable only by the owner. The key of the SDK is not in the file. The name and the content tell the edge, the project and a hash of the key, so a copy of another edge, project or key is not used. A file that is missing, damaged, of another version or owned by another user counts as no copy.
- **Age.** `copy.maxAge` leaves out older copies. The age is the time since the edge was last reachable, because the copy is written again every five minutes while it is (`copy.refresh`). Without `maxAge` a copy never expires: flags that were switched off after the copy was made are still on in it.
- **Scope.** Node.js on a server. The sync stream is not signed, so neither is the copy; whoever can write to the directory can change the flags of that application. Browsers and other languages are not covered.

**Lifecycle.** The provider emits `PROVIDER_READY` and `PROVIDER_ERROR` of its initialization itself, and carries the marker `emitsLifecycleEvents` as proposed for the SDK. Server SDK 1.23.0 emits them too, so handlers run twice. Settings that can never work make it `FATAL`; a refusal of the edge does not, because a blocked organization gets its keys back.

**Redis.** `copy.redis` keeps the same copy in Redis, for containers without a disk: signed with the SDK key, which is not stored, with a time limit for every command, so that an outage of Redis never stops the provider.

**Also.** An evaluation cache (opt-in, reason `CACHED`), domain scope (opt-in), and helpers for what the server SDK leaves open: logging, telemetry and type check hooks, a full shutdown, isolated API instances and immutable metadata. What providers in every language do is in [PROVIDERS.md](PROVIDERS.md).

**Reason `SPLIT`.** `@openfeature/flagd-core` does not tell that `fractional` ran. For flags that use it (also through `$evaluators` and `$ref`), the provider evaluates a hidden copy of the definition in which every `fractional` is replaced by a marker, and reports `SPLIT` when the copy answers with the marker: when the variant is chosen by the split, in the fallthrough or inside a rule. A rule that matches and serves a variant is `TARGETING_MATCH`, also in a flag that has a split elsewhere. Where `fractional` only takes part in a condition, for example compared with a value, or where another operator changes its result, for example `cat` with text before it, the edge says `SPLIT` and the provider `TARGETING_MATCH`. Flags that the GUI makes never do that. The cases in `projects/engine/tests/reasons-vectors.json` are run by the Rust tests of the engine and by the tests of the provider, so that both say the same. Flags without `fractional` are evaluated once.

**Exposure and tracking.** With `url`, the address of the HTTP port of the edge, the provider contains what `@biatec/feature-events` does for other providers: its hook reports the exposure of experiments for in-process evaluation (4.6), `client.track()` of OpenFeature reaches `POST /v1/events`, and closing the provider delivers what is left. The same key is used. Without `url` nothing is sent. Metrics are delivered only after the exposures that were recorded before them, because the edge counts what a person does after their exposure. `@biatec/feature-events` stays for the providers for OFREP and flagd; it must not be added to this provider as well, because every event would be sent twice.

The source of the flags, the place of the copy and the collector of events are injected (`FlagSource`, `CopyStore`), and the unit tests use neither network nor disk. The comparison checks `outageStart`, `reasonSplit` and `tracking`, and the end-to-end test `provider.test.mjs`, run the real thing.

### 4.15 Provider for browsers

`projects/provider-web`, the package `@biatec/feature-provider-web`, is an OpenFeature provider for `@openfeature/web-sdk` (static context). It fetches all values of the context over OFREP with a client key, and again after a change of the context or an event of `/ofrep/v1/stream` (4.7), with `If-None-Match`. The change stream is read with `fetch`, so that `429` and `Retry-After` are honoured, which `EventSource` would hide. It starts the stream with the revision of the values as `Last-Event-ID`, and polls, with a random pause, while the stream is lost or refused; without polling, values fetched meanwhile turn `STALE` after `staleAfter`. It is not published to npm yet.

- **Cache.** The values of the last five users (the targeting key, or without one the whole context; stored as SHA-256; all contexts without a key share one of the five places) are kept in `localStorage` or a store of the application, for 30 days from the last confirmation by the edge. A page starts from them without the edge: reason `CACHED`, status `STALE`. A refused key (`401`, `403`) is `FATAL` and removes them.
- **Context changes.** The provider is `RECONCILING` while it fetches. Values of another user are dropped at once. Of several changes only the last is applied. Without the edge, values of the same user stay as `STALE`; for another user only its own values from the cache are used, and without them the change fails.
- **Lifecycle events.** The provider emits them itself (OpenFeature 2.8), those of a context change after `onContextChange` has returned, so that handlers find the new status. `@openfeature/web-sdk` 1.10.0 emits them too, so handlers of `READY`, `ERROR`, `RECONCILING` and `CONTEXT_CHANGED` run twice; the option `lifecycleEvents: false` leaves them to the SDK.
- **Exposure and tracking.** Bulk evaluation is no exposure (4.6), so the provider contains `@biatec/feature-events` (bundled into the package): it reports the exposure when a flag with a running experiment is evaluated, and `client.track()` reaches `POST /v1/events`. Nothing is counted twice.

### 4.13 Messages by e-mail

The control plane sends messages by e-mail, for now invitations: an administrator enters the address of the invitee and the language, and the message with the link is sent. Providers are behind one interface (`Mailer`): **SMTP** (also with STARTTLS or TLS) and **SendGrid**; with none, nothing is sent and the invitation link is shown as before. The address is used for sending only and is not stored.

- Each message has a text for each of the 17 languages. An administrator of the organization (permission `organization_manage`) changes the subject and the text per language in the GUI, sees a preview, and restores the original. Placeholders in `{}` (`organization`, `inviter`, `role`, `days`, `link`) are filled in as plain text: values are escaped in the HTML part, nothing is evaluated, and `{link}` is required in an invitation. Outside the operator's organization, whose administrators are strangers to the operator, a text has at most 1,000 characters and holds no web or e-mail address or host name; addresses in the names that are filled in are broken apart, and a saved text that does not pass gives way to the text of the program. This lowers the risk of phishing from the sender address of the service and does not remove it: words alone can still mislead.
- The link points to `PUBLIC_URL` and carries the secret after `#`, so it is in no server log.
- Every message ends with a line that the organization cannot change: who sent it, and that the text is the organization's. A new organization sends no mail in its first 24 hours. An organization sends at most 20 messages a day (the operator's own organization has no limit), counted in the audit log as `mail`.

### 4.16 Oversight and alerts

Every ten minutes each replica looks for these, and each is noted only once for its subject and period, for 400 days:

| Alert | When | Once per |
|---|---|---|
| Many organizations | a person created 3 or more in the month | person and month |
| Request spike | yesterday more than 10,000 requests and more than 5 times the average of the 7 days before | organization and day |
| Free requests passed | billing is on and there are no billing details | organization and month |
| Evaluations refused | an organization is stopped | organization and month |
| Invoice overdue | unpaid after the due day, without a credit note | invoice |
| Edge error | an online edge reports an error | edge and day |
| Edges offline | an environment has edges and none is online at two checks in a row | environment and day |
| Webhook turned off | after failures | webhook and day |
| Sign-up nearly full | sign-up is on and 80% of `MAX_ORGANIZATIONS` exist | month |
| Accounts locked | sign-in names are refused for a while after too many wrong passwords; the names are not told | day, and again from 10 and 100 names |
| E-mail not delivered | 3 messages in a row did not leave within an hour of each other, as the replica saw it; refused receivers do not count | day |

A new alert is listed under **Oversight** until and after somebody acknowledges it, is an entry `alert.raise` in the audit log of the operator, so webhooks of the operator hear of it, and, with `ALERT_EMAIL`, is sent by e-mail, several in one message.

Where others sign up (`SIGN_UP=true`), signed-in people send **feedback** from the GUI: up to 2,000 characters and 5 messages in 24 hours. The operator reads it under Oversight, as plain text, and marks it done; it is deleted after 400 days.

### 4.17 Data warehouses

An administrator of an organization (`organization_manage`) can have its data sent to a warehouse, under **Data export** or `/warehouses`. **ClickHouse**, over its HTTP interface, and **Google BigQuery**, over its REST interface; the customer creates the three tables first ([ClickHouse](warehouses/clickhouse.sql), [BigQuery](warehouses/bigquery.sql)).

- **What and when**: for each finished UTC day, from one hour after midnight: experiment exposures, metric events, and evaluation counts, in batches of 500. Metric events with custom fields (4.6) have them as a JSON object in the column `fields`, which is optional: a table that was created without it receives the events without them until it is added, as the SQL in [warehouses](warehouses) does. A new destination starts with the last finished day, also when the address, database, project or dataset of one that is up to date is changed; while days wait to be sent, a change keeps them. Events that arrive later than that are not sent. An exposure is sent for the day when the unit first saw the experiment, and again for the day on which it saw a second variant, then with `multiple`. The views `biatec_exposures_once` show one row for each unit, so that a query can leave out those with `multiple`, as the results here do. At most 30 missed days are sent at once; exposures and events are kept for 90 days.
- **Delivery**: a day that fails is noted and sent again three hours later, or in the next round, within 10 minutes, after the settings are saved or **Test connection** succeeds. Nothing is sent while a table is missing or lacks a column; for ClickHouse the right to insert is checked too, without writing a row, and for BigQuery it shows only when rows are sent. The types of the columns are not checked. A batch has the same token each time, which ClickHouse uses to leave out what it has; without new data in between, nothing arrives twice. BigQuery does that for about a minute only, so there each row has a `row_id` from what it is about, and the views of the tables show the latest of each. Metric events have nothing but their content, so equal ones are numbered within a batch. The unit is the hashed targeting key, as stored.
- **Limits**: two equal metric events on either side of a batch of 500 show as one in the BigQuery view. When a day of ClickHouse is sent again after its data changed, batches that arrived before can be inserted a second time. A test of a slow server takes one of the organization's places for requests until it ends.
- **Safety**: the address is checked like that of a webhook: `https://` and public addresses, except for the operator's own organization with `WEBHOOK_PRIVATE_NETWORK`. The password or key is stored, as it signs in, and is never returned; the password of ClickHouse has to be entered again when the address or user changes. BigQuery is signed in to with the key file of a service account, of which only the e-mail address, the key and the project are used: the hosts are always those of Google. The program is tested against a stand-in that follows the documentation of Google, not against the service itself. Blocked organizations send nothing.

### 4.18 Flags from a Git repository

An environment of a project can follow **one flag file in flagd JSON format** at an `https` address, such as the raw file of GitHub or GitLab. It is not a repository layout: the control plane reads exactly this file and clones nothing. In the GUI it is under **Git** in a project; in the API under `/projects/{project}/git-sources`.

- **Reading**: about every minute, with one replica at a time for each source (a lease, as for warehouses). The optional token is sent as `Authorization: Bearer`, the request has `Accept: application/vnd.github.raw+json, application/json, */*`. The address is checked like that of a webhook: `https://` and public addresses, except for the operator's own organization with `WEBHOOK_PRIVATE_NETWORK`. Redirects are not followed, the answer may take 15 seconds and have 1 MiB, and nothing that the other side writes is repeated, apart from the keys of flags, which have a limited form. The token is never returned, and a new address needs it again.
- **Applying**: only when the content of the file has changed, so a change by hand, such as a kill switch, stays until the file changes. Saving the settings with another address reads the file anew; with the same one, such as for a new token, it does not. **Apply now** (`POST .../sync`) applies it again. One transaction, by the same code as a change by hand (4.5): missing flags are created, switched off in the other environments; state, default variant and targeting of existing flags in this environment follow the file, replacing rules that were set here; flags that the source applied before and that have left the file are switched off here. Nothing else about an existing flag changes: not its variants, metadata or description, and nothing in other environments.
- **What is skipped** is listed with the source: a key that is not a flag key, a definition that is not valid (also a `state` other than `ENABLED` or `DISABLED`), variants that differ from those of the flag, an archived flag, a flag whose split a running experiment fixes (the file can still switch it off), a flag that is too large, and a new flag when the author may not create flags in the project. The other flags follow the file. A skipped flag is tried again when the file changes or with **Apply now**. A file that is not a flagd definition, or that would exceed a limit of the organization, changes nothing, and is tried again.
- **Rights**: setting up and removing a source needs the right to manage the project and to change flags in the environment. Like a scheduled change, each reading applies only while the person or token that set it up still has both; creating flags also needs the right to change flags in the whole project. The audit log shows the actor as `<name> (git source)`. Limits of the organization, the daily number of changes, and running experiments apply; a blocked organization is not read. An organization that is stopped for its free requests can still change flags, as by hand.
- **Protected environments** cannot have a source. A source of an environment that becomes protected, through the environment or the approvals of the organization, stops applying.
- **Removing** a source leaves the flags as they are. It goes with its project, environment and organization.

### 4.15 Billing

The hosted service is paid as you go; self-hosting is free. Billing is off unless the operator configures it, and the operator's own organization never pays.

**Price.** Per calendar month in UTC and organization, from the sums of API requests (4.7). Graduated: the first 10,000 are free, then EUR 5 for a million up to 10 million, EUR 3 up to 50 million and EUR 1 above. Each tier is rounded down to a cent. An amount below EUR 1 is not invoiced. All of this is configuration. A month that is over is settled once, with an invoice or without, so that a later change of prices does not reach it.

**Customers** are businesses. A person with the right to manage the organization enters the company, its address, country and numbers and accepts the terms; API tokens cannot. Only requests from that day on are billed.

A month is priced as it was configured when it began, so a change of prices applies from the next month. The account of a deleted organization is removed when nothing is left to bill and it has no invoice.

**Without billing details** an organization has the free requests of a month. The GUI warns at 80% and 100% of them. Three full days after the day on which they are used up, the control plane marks the organization in the snapshots of its projects, and edges answer evaluations with 429, or `RESOURCE_EXHAUSTED` in flagd. In-process providers go on with their copy. The OpenFeature web provider keeps the values that it has, also when the user of the page changes, and a page that is first loaded during a stop gets the defaults in its code. flagd RPC providers keep the values that they have cached. Everything else, also server applications that use OFREP, gets the defaults in its code. Billing details lift it at once, though a provider may wait a minute before it asks again. The mark ends with the month, also for an edge that cannot reach the control plane.

**Invoices** are issued once for each finished month, from the third day of the next one, also for up to six months that were missed. A lock makes replicas issue them one after the other, so that the numbers of a year have no gaps. An invoice keeps seller, buyer and prices as they were and never changes; only its payment is noted. A mistake is corrected with a credit note for the whole of it. Invoices are never deleted. When an organization is deleted, its account and request counts are kept under a name that no organization can have, so that the last month is still billed and a new organization with the same key starts anew.

### 4.19 Known limits

- A change between the first bulk evaluation of a browser and the first connection of its change stream is announced only by the next change.
- The flagd operator `resolve` is not supported.
- A webhook receives every change of its organization, for anyone who may manage webhooks. Administrators who are configured only by the environment do not see the history of project access.
- The figures of organizations under **Oversight** do not count people whose role comes only from a directory group.
- Every replica reads all invoices when it looks for alerts. Failing e-mail is noticed by the replica that sends it.

## 5. Non-functional requirements

- **High availability**: control plane 2+ replicas behind a service, coordinated only through the database (`LISTEN/NOTIFY` of PostgreSQL, or a question twice a second with the others, with polling as fallback). Edge 3 replicas. All components spread over nodes and zones and have a disruption budget.
- **Security**: non-root distroless images, read-only root filesystem, no plaintext secrets stored except for those that sign webhooks, the passwords of data warehouses and the tokens of flag files, parameterised SQL, session cookies `HttpOnly` and `SameSite`, failed-login throttling.
- **Observability**: `/livez`, `/readyz`, Prometheus `/metrics`, structured JSON logs.
- **Languages**: the GUI, the website and the error messages of the management API exist in 17 languages: Arabic, Chinese (simplified), Czech, English, French, German, Hindi, Indonesian, Italian, Japanese, Korean, Polish, Portuguese (Brazil), Russian, Slovak, Spanish and Turkish. The API follows `Accept-Language`; error codes do not change. Logs, the actions in the audit log, the API description and messages of the edge stay English. The suggested title of a change request is in the language of the person who proposes it. The person can change it, and it is stored as written, also in the audit log.
- **Compatibility**: PostgreSQL 15+, MySQL 8.4 or SQL Server 2022, Kubernetes 1.30+.

## 6. Delivery

Every push builds and tests. Main and version tags publish multi-arch images to GHCR. Main also deploys to **staging** and runs smoke tests. A separate workflow, started by hand, deploys the *same image digests* to production: the latest ones from staging, or a chosen version.

### 6.1 Defaults chosen without confirmation

| Default | Where to change it |
|---|---|
| Images and charts under `ghcr.io/scholtz/biatec-feature`, repository `github.com/scholtz/biatec-feature` | `image.registry` in the charts, `src/site.ts` and `src/code.ts` of the website; the pipeline uses the real repository name |
| Hosts `feature.biatec.io` and `stage.feature.biatec.io` (website), `app.feature.biatec.io` and `stage.app.feature.biatec.io` (GUI), `<environment>-flags.feature.biatec.io` and `<environment>-flags-stage.feature.biatec.io` (edges) | `deploy/environments` |
| NGINX ingress and a cert-manager issuer named `letsencrypt` | `deploy/environments` |
| Website, control plane, GUI and edges are deployed; the variable `DEPLOY_CHARTS` limits it to some charts. PostgreSQL runs in the same namespace | [Operations](OPERATIONS.md#our-own-deployment) |

## 7. Phase matrix

This table is the source of truth for claims on the website.

| Capability | Phase 1 | Later |
|---|:---:|:---:|
| Projects, environments, flags, variants, rules, segments, splits | ✔ | |
| Custom JsonLogic, flagd import | ✔ | |
| Flags that follow a flagd file in Git | ✔ | |
| OFREP including SSE; flagd sync and RPC | ✔ | |
| Edge with cache on disk or in Redis, peer bootstrap, chaining | ✔ | |
| Local, LDAP/AD and OIDC sign-in; scoped roles; API tokens | ✔ | |
| Protected environments, change requests, kill switch, audit | ✔ | |
| Experiments with sequential testing and SRM | ✔ | |
| Evaluation counts and last-seen per flag | ✔ | |
| Helm, GitHub Actions, two deployment stages | ✔ | |
| GUI, website and API messages in 17 languages | ✔ | |
| Organizations, sign-up with GitHub, invitations, limits | ✔ | |
| Signed snapshots (Falcon-1024) | ✔ | |
| MCP endpoint for AI assistants | ✔ | |
| Webhooks | ✔ | |
| Accounts and groups through SCIM 2.0 | ✔ | |
| Terraform and OpenTofu provider, built from the source, not yet in a registry | ✔ | |
| Scheduled changes, rollouts in steps by time, guarded by metrics | ✔ | |
| Importers for Unleash, LaunchDarkly and Flagsmith exports | ✔ | |
| CUPED, exposures and events for a data warehouse | ✔ | |
| Automatic exposure for in-process providers | ✔ | |
| Provider for Node.js that starts from a copy of the flags on disk | ✔ | |

[OPENFEATURE.md](OPENFEATURE.md) has every numbered requirement of the OpenFeature specification, with its status and the Gherkin suites that check it. Change it together with the code.

The website compares each part of the OpenFeature standard with the implementation. The data is in `projects/website/src/status.ts`, with a link to the test or the code for each line. Change it together with the code. The comparison with other products comes from the tests in `projects/comparison`, which write `projects/website/src/comparison.json`.
