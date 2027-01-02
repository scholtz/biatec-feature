# Operations

You need Kubernetes 1.30 or later, Helm 3, and one of PostgreSQL 15 or later, MySQL 8.4, or SQL Server 2022. Run the database itself in a highly available form: the control plane keeps everything there. A small installation can instead run as [one container](#one-container).

## One container

The image `ghcr.io/scholtz/biatec-feature/all-in-one` has the GUI, the control plane, one edge and PostgreSQL 17 in it. It is for small installations: **one instance, no high availability**. While it restarts or is upgraded, applications get no answers from its edge, and OpenFeature providers use the values that they have cached, or the defaults in your code. **Back up the volume**: it holds everything. For anything that has to stay up, install the charts below.

```sh
docker run -d --name biatec-feature --restart unless-stopped -p 8080:8080 -p 8016:8016 \
  -v feature-data:/data ghcr.io/scholtz/biatec-feature/all-in-one:<version>
docker logs biatec-feature
```

`<version>` is a released version, without the `v` of its tag; there is no tag `latest`. The first start creates the database, the user `admin` and a key for the edge. Without `BOOTSTRAP_ADMIN_PASSWORD`, it generates the password and prints it once into the log, so change it after you have signed in, or remove the log with the container. With the variable (`-e BOOTSTRAP_ADMIN_PASSWORD=…`), nothing is printed; it counts only while there is no user yet.

| Port | |
|---|---|
| 8080 | GUI and API |
| 8016 | OFREP of the edge |

**HTTPS.** The container speaks plain HTTP. Do not open it to a network that you do not trust without a proxy that adds TLS in front of both ports. Behind HTTPS, set `COOKIE_SECURE=true`: it is `false` here, so that the sign-in works over HTTP. Set `PUBLIC_EDGE_URL` to the address at which applications reach port 8016, which the examples in the GUI show.

**Environment.** One edge serves one environment, `development` unless you set `EDGE_ENVIRONMENT` at the first start, for example to `production` or `staging`; only these three exist at the first start. Production is protected: a change there needs the approval of a second person, or you turn the protection off under *Environments*. Later, the edge changes its environment only with a key that you create under *Environments* and pass as `EDGE_KEY`, together with `EDGE_ENVIRONMENT`.

The variables of the control plane work as in the chart, for example for [sign-in](#sign-in), [e-mail](#e-mail), `SIGNING_KEY` and `PUBLIC_URL`; `DATABASE_URL` is set by the image. `FLAGD_ADDR=0.0.0.0:8013` with `-p 8013:8013` adds the flagd protocol, [which has no authentication](#access-to-flagd-ports).

**Data.** Everything is in `/data`: the database, the last flags of the edge and the key of the edge. All programs run as the user 999. A named volume works as it is; a directory of the host has to belong to this user (`chown -R 999:999 <directory>`). Only one container can use a volume.

**Stopping.** `docker stop` closes the database properly, in a few seconds. When applications keep event streams open, the edge is ended before it has sent its last evaluation events, so a few of them can be missing from experiments. When one of the programs ends by itself, the container stops with an error, and `--restart` starts it again.

**Backup.** Stop the container and copy the whole volume, which takes a short downtime:

```sh
docker stop biatec-feature
docker run --rm -v feature-data:/data -v "$PWD":/backup postgres:17-bookworm tar czf /backup/feature-data.tar.gz -C /data .
docker start biatec-feature
```

The file contains the secrets of the installation: protect it. To restore it, unpack it into a new, empty volume and start a container with that one:

```sh
docker run --rm -v feature-restored:/data -v "$PWD":/backup postgres:17-bookworm tar xzpf /backup/feature-data.tar.gz -C /data
```

To move to a database of your own for the charts, take a dump while the container runs, and restore it into an empty database with `pg_restore --no-owner`:

```sh
docker exec biatec-feature pg_dump -h /var/run/postgresql -U postgres -Fc -f /tmp/feature.dump feature
docker cp biatec-feature:/tmp/feature.dump .
```

**Upgrade.** Back up, then replace the container with one of the new version on the same volume (`docker stop`, `docker rm`, `docker run`). The database migrations run at the start. As with the charts, they only add things. A version with another major version of PostgreSQL does not start on the old data, and says so.

**Build it yourself:** `docker build -f deploy/all-in-one.Dockerfile -t biatec-feature/all-in-one .`, and test it with `bash scripts/smoke-all-in-one.sh biatec-feature/all-in-one`.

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

Then install one edge for each environment, with the same chart. One can be part of the release of the control plane (`edge.enabled=true`), see the [chart](../projects/helm/biatec-feature/README.md). Create the edge key in the GUI under *Environments*; the key decides which environment the edge serves.

```sh
kubectl -n production create secret generic biatec-feature-edge --from-literal=EDGE_KEY='bfe_…'
helm install biatec-feature-edge projects/helm/biatec-feature -n production \
  --set controlPlane.enabled=false,edge.enabled=true \
  --set edge.existingSecret=biatec-feature-edge \
  --set edge.upstream.url=http://biatec-feature-control-plane.feature:9090
```

For an edge in another cluster, enable `syncIngress` on the control plane. The ingress controller must support gRPC and long connections, and `networkPolicy.syncFrom`, if you set it, has to allow the controller too. The edge then uses an `https://` address. If many clusters are far away, an edge can use another edge as its upstream; allow it with `networkPolicy.syncFrom`.

### MySQL

The scheme of `DATABASE_URL` decides about the engine: `mysql://user:password@host/feature?ssl-mode=VERIFY_IDENTITY`. Everything works as with PostgreSQL, and the tests of the API run on all engines. What differs:

- Create the database first (`create database feature`). Its user needs all privileges on it.
- The server has to offer TLS, as MySQL 8.4 does without any settings. The password is never sent without it, so do not use `ssl-mode=DISABLED`.
- Two triggers keep the audit log append-only. With binary logging, MySQL lets only administrators create triggers, so set `log_bin_trust_function_creators=1` for the first start. MySQL runs triggers with the rights of the account that created them, so this account has to stay. If the start failed with error 1419, create the empty database again.
- MySQL cannot notify the replicas about changes. Each one asks twice a second, so a change reaches edges at other replicas up to half a second later.
- Texts have a limited length, for example 700 characters for a directory group or the identifier of an account, and JSON values at most 100 levels. The API answers longer ones with 422.
- The limit of 10 MiB of audit entries a day counts the length of the texts. PostgreSQL counts them compressed, so an organization with large flags reaches the limit earlier on MySQL.
- After the primary server was changed, the first requests may fail with 503. The control plane then drops its connections to the old one and connects again.
- API tokens expire at the latest at the end of the year 9999.
- MySQL cannot undo a migration that stops halfway. Restore the backup before you try again.

### SQL Server

`mssql://user:password@host:1433/feature`. Characters with a meaning in URLs have to be written as `%40` and so on. Everything works as with PostgreSQL. What differs:

- Create the database first, with this option. Without it, readers and writers would wait for each other, and the control plane does not start.

  ```sql
  create database feature;
  alter database feature set read_committed_snapshot on;
  ```

- The user needs the role `db_owner` in the database, or `db_ddladmin`, `db_datareader` and `db_datawriter`. Only accounts of SQL Server itself can sign in, not those of Windows or Entra ID.
- The connection is always encrypted, and the certificate of the server is checked. For one of a private authority, see [below](#a-private-authority). `?trustServerCertificate=true` turns the check off, which is only for tests. `encrypt=strict` uses TDS 8.
- The tests use the Developer edition of SQL Server 2022. Older versions do not work, because they lack functions for JSON. Azure SQL Database should work, but is not tested.
- SQL Server cannot notify the replicas about changes. Each one asks twice a second, so a change reaches edges at other replicas up to half a second later.
- Names of directory groups and identifiers of accounts can have 700 characters, and JSON values about 125 levels. The API answers longer ones with 422.
- The limit of 10 MiB of audit entries a day counts the length of the texts, as with MySQL. API tokens expire at the latest at the end of the year 9999.
- After a failover, the first requests may fail with 503. The control plane then drops its connections to the old server and connects again.

### A private authority

When the certificate of the database comes from an authority of your own, put its certificate into a ConfigMap with the key `ca.crt` and set `database.caConfigMap` in the chart. `DATABASE_URL` then needs:

| Engine | |
|---|---|
| PostgreSQL | `?sslmode=verify-full&sslrootcert=/etc/database-ca/ca.crt` |
| MySQL | `?ssl-mode=VERIFY_IDENTITY&ssl-ca=/etc/database-ca/ca.crt` |
| SQL Server | nothing, but the variable `SSL_CERT_FILE=/etc/database-ca/ca.crt` in `controlPlane.extraEnv` |

`SSL_CERT_FILE` replaces the public authorities. With GitHub or OpenID Connect, the file also has to contain those that signed their certificates. Or give SQL Server a certificate of its own and pin it: `?serverCertificate=/etc/database-ca/ca.crt` accepts exactly the one in the file, so the file has to change together with it.

There is no tool that moves an installation from one engine to another.

### Sign-in

| | Values | Key in the secret |
|---|---|---|
| Active Directory | `ldap.url`, `ldap.bindDN`, `ldap.baseDN`, `ldap.caConfigMap` for a private CA | `LDAP_BIND_PASSWORD` |
| Entra ID, Keycloak and others | `oidc.issuer`, `oidc.clientId`; redirect address `https://<host>/api/v1/auth/oidc/callback` | `OIDC_CLIENT_SECRET` |
| GitHub | `github.clientId` of an OAuth app; callback address `https://<host>/api/v1/auth/github/callback` | `GITHUB_CLIENT_SECRET` |

**Directory accounts** follow the `objectGUID` (Active Directory) or `entryUUID` of the entry, so a rename does not make a second account. A directory with neither identifies them by short name (`sAMAccountName` or `uid`) and `createTimestamp`: there a rename, or entries that are created again, such as by importing the directory anew, make new accounts without roles. The service account has to be allowed to read these attributes, otherwise accounts follow the name; if it loses that right later, people get new accounts without roles. Versions up to 0.1.2 identify all directory accounts by name, so going back to one makes new accounts without roles too. Accounts from before this change are moved to it at their next sign-in, found by the short name. Until then, whoever later gets the short name of somebody who has not signed in since the upgrade would take over that account, with its roles: after the upgrade, ask everybody to sign in once, or remove roles of people who have left. At most 8 sign-ins ask the directory at the same moment.

**Roles of the organization** (*Access*, permission `organization_manage`) are stored in the table of roles as `c:` and the name. A version before this change cannot read them: during a rollback, people who have one cannot sign in until the version is current again (it fails closed), so remove the assignments first if you go back.

Members of `controlPlane.adminGroup` are administrators. Assign other groups under *Access*. For Entra ID, the name is what the token contains: usually an object ID, or a role when `oidc.groupsClaim` is `roles`. Groups are read at sign-in, so a removed member keeps access until the session ends. Disable the user under *Access* to end it at once.

### Terraform and OpenTofu

The provider in `projects/terraform-provider` manages projects, environments, flags, segments, SDK keys, roles and webhooks. It needs only the address of the installation and an API token, and it is built from the source until it is published in a registry: see [its README](../projects/terraform-provider/README.md). Give its token the smallest role that does the work, and protect the state of Terraform, which contains the secrets of SDK keys and webhooks.

### Accounts from the identity provider (SCIM)

With SCIM 2.0, an identity provider creates accounts before the first sign-in, and disables them when somebody leaves, which ends their sessions at once. It works for accounts of OpenID Connect in your own organization, `default`, and there is nothing to switch on.

1. Create an API token with the role Admin for the whole organization, as a local administrator that the identity provider does not manage, because a token ends with the rights of its owner. Nothing else should use it. The form suggests 90 days: clear the field, or replace the token in the identity provider before it expires. Without a valid token, nobody is disabled any more.
2. In the identity provider, enter the address `https://<host>/api/v1/scim/v2` and the token as a bearer token.
3. Map `externalId` to the claim that signs people in, `oidc.idClaim`. This connects an account with a person. User names and email addresses never do, because people may be able to change them.

| | `oidc.idClaim` | Source of `externalId` |
|---|---|---|
| Entra ID | `oid`, because `sub` is another one in each application | `objectId`. The default, `mailNickname`, has to be replaced |
| Others | `sub` | What the provider writes into `sub`. Compare it with a token before you turn on provisioning |

If people have already signed in to an installation with `sub`, their accounts follow to the new claim at their next sign-in, also those that SCIM manages. Until the provider has sent the new value, SCIM shows such an account without `externalId`. This works only from `sub` to another claim: after a change back, or from one to another, everybody gets a new account, also those whose account is disabled. So choose the claim once, and keep the value in your deployment.

Make the change in this order:

1. Stop all replicas (`kubectl scale --replicas=0`). One that still uses the old claim would give new accounts to people who have already followed.
2. Change the mapping of `externalId` in the identity provider. An old value that arrives after the change counts as one of the new claim. The person would then get a new account, also when theirs is disabled.
3. Set `oidc.idClaim`, and start the replicas again. This ends the sessions of OpenID Connect, so that everybody signs in with the new claim.

Let people sign in once before the provider creates accounts: otherwise they get a new one, and roles that were given to the person, not to a group, stay with the old one.

#### Groups

The provider can also manage who is in which group. Give roles to groups under *Access*, by their name or by their `externalId`, in upper or lower case. With Entra ID, roles that were given to the object ID of a group keep working, because this is what it sends as `externalId`.

- The groups in the ID token count for a person until the provider puts them into a group here for the first time. From then on only the groups of SCIM count for this person, also when they are removed from the last one, or are deleted and created again. So provision every group that has roles. If you stop using SCIM for groups, first turn off provisioning. Then an administrator of the database runs `delete from provisioned_members`, `delete from provisioned_groups` and `update users set grouped = false` (`0` on SQL Server) in one transaction. The groups of the token count again from the next sign-in; until then people keep the groups that they had.
- Changes apply at once, also to open sessions.
- Two groups cannot have the same name, and no name can be the `externalId` of another group, because both would get its roles.
- Members are users that the provider has created here. Groups in groups are refused.
- After a group is deleted, its roles stay under *Access*. A new group with the same name gets them, so remove them if you do not want that.
- During an update from a version without groups, a replica of the old version still takes the groups from the token at a sign-in. Start to provision groups when all replicas are new.

#### Good to know

- The identity provider has the last word. With `active: true`, it enables an account again that you have disabled under *Access*.
- After `DELETE`, the account is disabled and stays in the list, because the audit log refers to it. The same `externalId` with `active: true` brings it back.
- Accounts that are local, or come from LDAP or GitHub, are never changed. Keep a local administrator as the way back in.
- API tokens that somebody created keep working after their account is disabled. Revoke them under *Access*.
- Somebody whom the identity provider lets sign in, but does not provision, still gets an account at the first sign-in, with the roles of their groups. Limit who is assigned to the application.
- If `externalId` was mapped to the wrong attribute, correct the mapping and provision again. Somebody who has signed in meanwhile keeps the account that they work with, and the one that nobody can use is disabled.

### Several organizations

An installation has one organization. With `signUp.enabled=true`, everybody who can sign in may create more, each with its own projects, members, tokens and audit log. Set `signUp.termsUrl` and `signUp.privacyUrl` when you offer this to the public, and `publicEdgeUrl`, so that the examples in the GUI work.

You, the operator, are an administrator of the first organization (`default`). Only you manage environments, edges and accounts. You do not see the projects of others in the GUI. The other organizations have the limits of [limits.rs](../projects/control-plane/src/limits.rs); limit the requests to the edges with `edge.rateLimitPerSecond` and the open browser tabs with `edge.streamsPerProject`. Sign-up closes at `signUp.maxOrganizations`; give every edge 10 MiB of memory for each organization, 2 GiB for the default of 200, and every replica of the control plane 5 MiB. After 10 wrong passwords an account is locked for 15 minutes, and everybody knows the name `admin`. Before you open the sign-in page to the public, create a second local administrator with a name that nobody can guess, or sign in with OIDC. To stop abuse, block an organization with an administrator token of `default`: `GET /api/v1/all-organizations` lists them, and `PATCH /api/v1/all-organizations/{key}` with `{"blocked": true}` blocks one. Its tokens and SDK keys stop working too, and nothing is deleted. `DELETE` with the same address deletes a blocked organization with everything in it, also the block: disable the accounts of people who should not open a new one (`PATCH /api/v1/users/{id}` with `{"disabled": true}`). The tokens of a person end with their rights: when you disable an account, or it loses all roles, its tokens stop working at once, and when it loses a role they get smaller. The specification describes [how organizations are kept apart](SPECIFICATION.md#49-organizations-and-the-hosted-service).

### Redis or Valkey for the edge

Each edge keeps the last state of its flags, so that it starts when nobody else can give it one: on its disk (`DATA_DIR`), or, if you set it, in Redis or Valkey. The replicas then share one copy, and an edge needs no volume of its own. It is off by default. The edge does not depend on it: evaluations never ask Redis, and with Redis down or slow the edge starts from the control plane or a peer and serves.

| Setting of the edge | Meaning |
|---|---|
| `REDIS_URL` | `redis://user:password@host:6379/0`, or `rediss://` for TLS. Percent-encode `@`, `:`, `/`, `#` and `%` in the password. With it, `DATA_DIR` is not used |
| `REDIS_CA_FILE` | PEM file of a private certificate authority. It is then trusted instead of those of the system |
| `REDIS_PREFIX` | Start of the names in Redis, `biatec-feature` if empty |

With the chart:

```sh
kubectl -n production create secret generic biatec-feature-redis --from-literal=REDIS_URL='rediss://edge:password@redis.example.com:6379'
helm upgrade biatec-feature-edge oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature -n production \
  --reset-then-reuse-values --set edge.redis.existingSecret=biatec-feature-redis
```

`edge.redis.caConfigMap` and `edge.redis.prefix` set the other two. The chart installs no Redis. You can switch `edge.persistence.enabled` off too, in a new release: Kubernetes does not let an existing one change its volumes.

- **Protect Redis like the database.** It holds the flags, their rules and the hashes of the SDK keys. Whoever can write there can give flags to an edge that starts without the control plane. Use a password and TLS, and [sign the flag data](#signed-flag-data): an edge with `TRUSTED_KEYS` refuses everything else, also from Redis.
- Switching from the disk to Redis starts with an empty cache: nothing is copied over. Redis is filled by the first replica that has all flags from the control plane, so do not switch during an outage of it.
- One hash holds the flags of one edge key, `REDIS_PREFIX:<hash of the key>`, so installations and environments that share a Redis do not see each other. Give the user of the edge only `~biatec-feature:*` and the commands `+auth +hello +select +client|setinfo +hget +hset +hkeys +hdel`.
- **Only a current replica writes.** It has to be connected to its upstream, which has told it which projects exist. It then makes the hash equal to what it has: at each change, and once a minute for everything, reading and comparing each entry, so that a Redis that lost or damaged data is filled again. Of a project that it has refused, it leaves the entry as it is, and says so in the log. A replica that is behind or cut off leaves the hash alone. Nothing is queued: after an outage of Redis, what a replica has then is written, not what it had before.
- Writing happens in the background and is repeated until it works. The log says when Redis cannot be written and when it can again.

What this does not cover:

- A **refused project** keeps in Redis what was there. If Redis loses it while every edge refuses the new state, it is not written again.
- A removed project or SDK key leaves Redis only when a replica writes. If Redis is unreachable at that time, and the control plane is gone before it is back, an edge that starts then serves what Redis still has.
- A replica learns that its upstream is gone within 45 seconds at the latest, and replicas do not get a change at the same instant. In that time one can write the previous state, until the next comparison of a current one. A command that a hung Redis carries out late does the same.
- A hung Redis delays the start of an edge by up to 5 seconds, and its stop by a few: a call is given up after 3 seconds, and the latest flags have 3 seconds to be written at the end. A Redis that answers very slowly can delay the stop until Kubernetes kills the pod.

- After a new edge key the hash has a new name. Delete the old one, it does not expire.
- Redis Cluster and Sentinel are not supported: give the address of one server, or of a service that leads to the primary.

### Signed flag data

The control plane can sign all flag data with Falcon-1024. An edge that knows the public key then uses nothing else, so nobody between the control plane and the evaluation can invent flags or change their rules: not on a parent edge, not in the network and not on a disk.

A signature does not say that data is the newest. Somebody who controls that way can still hold back changes, send an older state that was signed once, or report a project as deleted. Use `https://` with edges in other clusters, and watch `biatec_edge_snapshot_revision`.

1. Create a key: `openssl rand -base64 32`. Store it as `SIGNING_KEY` in the secret of the control plane, and keep a copy in a safe place.
2. Get the public key, where the private one is: `docker run --rm -e SIGNING_KEY ghcr.io/scholtz/biatec-feature/control-plane:<version> public-key`. `GET /api/v1/signing-key` shows it too, but whoever controls the control plane could exchange it there.
3. Upgrade all edges, parents before their children, because an older edge does not pass signatures on. Then set `edge.trustedKeys` and `edge.environment` in the edge releases. An edge that gets no signed flags does not become ready, and Kubernetes keeps the old replicas.

To change the key, first give the edges both public keys, then change `SIGNING_KEY`. Wait until `biatec_edge_snapshot_signed` names the new key for every project on every edge: what an edge has on its disk is refused without the old public key. Then remove it. An edge that restarts without contact to the control plane serves the projects whose files it accepts, and answers requests for the others with status 503. An error of a signature appears in the GUI under *Environments*, and flags stay at the last good state.

### AI assistants

Assistants connect to `/api/v1/mcp` with an API token. Nothing has to be switched on, and a proxy needs no sticky sessions. Give each assistant a token of its own, with the smallest role that does its work: the audit log then shows its name, and revoking the token ends its access.

### E-mail

Invitations can be sent by e-mail. Set `MAIL_PROVIDER` to `smtp` or `sendgrid` (default: `none`), and `MAIL_FROM` (address of the sender), optionally `MAIL_FROM_NAME`. `PUBLIC_URL` is required, the links in the messages point to it. An organization that others created sends no mail before it is 24 hours old (`MAIL_NEW_ORGANIZATION_HOURS`), so that deleting and creating one again gives no new daily allowance; the organization of the operator is not limited.

| Provider | Setting |
|----------|---------|
| `smtp` | `SMTP_URL`, for example `smtps://user:password@mail.example.com:465` or `smtp://user:password@mail.example.com:587?tls=required`. Percent-encode special characters in the password. |
| `sendgrid` | `SENDGRID_API_KEY` with the permission "Mail Send" only. `SENDGRID_URL` changes the address of the API, for example for the EU region. |

Keep the URL or the key in the secret, in the Helm chart in `existingSecret`. Texts of the messages are changed by administrators of each organization, in the GUI under "E-mail messages".

### Alerts

The control plane checks every ten minutes for what the operator should look at, and lists it under "Oversight" in the GUI (see [section 4.16 of the specification](SPECIFICATION.md#416-oversight-and-alerts)). Set `ALERT_EMAIL` (Helm: `mail.alertsTo`) to also get new alerts by e-mail, in `ALERT_LANGUAGE` (`mail.alertsLanguage`, default `en`). A webhook of the organization `default` that receives the changes of kind `alert` gets them too. A message that cannot be sent is not tried again; the list in the GUI has it.

### Billing

Only for who runs the hosted service. A self-hosted installation is free and needs none of this: without `BILLING_IBAN` nobody is billed and the API offers no billing. Your own organization, `default`, never pays. See [section 4.15 of the specification](SPECIFICATION.md#415-billing).

| Setting | Meaning |
|---------|---------|
| `BILLING_IBAN`, `BILLING_SWIFT` | Account that customers pay to. The IBAN turns billing on. |
| `BILLING_SELLER_NAME`, `BILLING_SELLER_ADDRESS`, `BILLING_SELLER_ID` | Name, address and company number (IČO) on the invoices. Required. |
| `BILLING_SELLER_TAX_ID`, `BILLING_SELLER_REGISTER` | Tax number (DIČ) and the register that the company is in. |
| `BILLING_VAT`, `BILLING_SELLER_VAT_ID` | `none` (default): not registered for VAT. `7a`: registered under §7a, with its number. A payer of VAT is not supported, as no VAT is added. |
| `BILLING_COUNTRIES` | Where customers can be, for example `SK,CZ`. Default `SK`. Other countries need `7a`. |
| `BILLING_FREE_REQUESTS`, `BILLING_PRICES` | Free requests of a month (10000) and the graduated prices: the last request of each tier and the cents for a million (`10000000:500,50000000:300,:100`). |
| `BILLING_MINIMUM_CENTS` | A smaller amount is not invoiced (100). |
| `BILLING_DUE_DAYS`, `BILLING_NOTE` | Days to pay (14), and a text on every invoice. |
| `TERMS_URL`, `PRIVACY_URL`, `PUBLIC_URL` | Required with billing. |

In the Helm chart set the `BILLING_` settings in `controlPlane.extraEnv`, the terms and the privacy statement in `signUp.termsUrl` and `signUp.privacyUrl`; `PUBLIC_URL` follows `ingress.host`.

A change of prices applies from the month after the one in which the control plane runs with it; do not roll it out across the end of a month. The terms promise 30 days of notice in the GUI before a higher price or fewer free requests, and the website and the terms state the figures: announce first, and change the texts together with these settings. Invoices are not sent by the program: send them to the e-mail address of the customer, above all to a customer whose organization is deleted and who cannot see them any more. Invoices and accounts are never deleted by time: remove them when accounting law no longer requires them.

**Before the first invoice**, have an accountant confirm the content of the invoices, the numbering (year and five digits, also the variable symbol), the VAT status and the countries. Tax rules differ and change; nothing here is advice.

Invoices are issued from the third day of the next month (UTC). The operator sees all of them in `GET /api/v1/all-invoices`, marks payments with `POST /api/v1/all-invoices/{id}/paid` and corrects a wrong one with a credit note, `POST /api/v1/all-invoices/{id}/credit`; a corrected month is not invoiced again. Payments are not read from the bank. Keep backups of the database for as long as the law requires you to keep invoices.

### Webhooks

The administrators of an organization create webhooks, see [section 4.11 of the specification](SPECIFICATION.md#411-webhooks). The control plane needs a way out to the receivers: DNS, and HTTPS to the internet.

It sends only to public addresses and only with TLS, so that nobody can use it to reach your network. For receivers in your own network set `webhooks.privateNetwork=true`. This also allows `http://`, and the proxy in `HTTPS_PROXY` and `HTTP_PROXY`. It applies only to your own organization, `default`: others who sign up still reach only public addresses.

If your cluster or cloud has services on public addresses that trust the control plane because of its address, block them in a network policy.

The secrets of webhooks are readable in the database and its backups, because they sign each message. Whoever has one can imitate Biatec Feature towards that receiver, and nothing else.

### Flags from a Git repository

An environment can follow one flag file in flagd JSON format (**Git** in a project; specification 4.18). Give the `https` address of the file itself, for example:

| Where | Address | Token |
|---|---|---|
| GitHub, public | `https://raw.githubusercontent.com/<owner>/<repository>/<branch>/flags.json` | none |
| GitHub, private | `https://api.github.com/repos/<owner>/<repository>/contents/flags.json?ref=<branch>` | a fine-grained token that may only read the contents of this repository |
| GitLab | `https://gitlab.com/api/v4/projects/<id>/repository/files/flags.json/raw?ref=<branch>` | a project access token with `read_repository` |

```json
{"flags": {"new-checkout": {"state": "ENABLED", "variants": {"on": true, "off": false}, "defaultVariant": "on"}}}
```

The control plane reads the file about every minute over the network, without a proxy for public addresses, so it needs outgoing HTTPS to the server. A server in your own network is reached only by the organization of the operator, with `WEBHOOK_PRIVATE_NETWORK`. The token is stored in the database as it is, so give it no more than read access. GitHub allows only 60 requests an hour without a token and from one address to its API (`api.github.com`), so use a token there.

The status of each environment shows when the file was last read and applied, why it could not be read, and which flags did not follow it.

### Scheduled changes

Every replica applies what is due, every 10 seconds, and takes a project's lock for each change, so that no change is applied twice. Nothing has to be switched on. The times come from the database. A change that cannot be applied, because the flag was changed meanwhile or a limit was reached, is marked as failed and shown in the list with its reason. When all replicas are down, what is due is applied when the first one starts again. A rollout does not catch up at once: its first late step is applied, and the later ones move by as much, so the time between them stays. A delay of up to a minute moves nothing: the time between two steps can be that much shorter, and steps that are less than a minute apart may follow each other at once. A change that cannot be applied because of a fault of the server or the database is tried again for about a day, with a growing pause, and the log of the server has the reason. A change or a rollout can be paused in the GUI. It stays paused also when you go back to an older version, which does not apply it, and shows it as done with the status `paused` or leaves it out of the list. A rollout that watches metrics needs the events of your applications at the edges, as experiments do. Every replica looks at its metrics about every minute. Upgrade all replicas of the control plane and all edges before you plan one: a replica of an earlier version cannot apply its steps, and leaves them for the new ones, and an edge of an earlier version shows the key of the measurement in the flag metadata. Cancel guarded rollouts before you go back to an earlier version: it shows their measurements as draft experiments named `rollout-…`, which count to the limit of experiments and should not be started. See [section 4.12 of the specification](SPECIFICATION.md#412-scheduled-changes-and-rollouts).

### Access to flagd ports

The flagd protocol has no authentication, so the listener is off by default. Before you set `edge.flagd.enabled=true`, limit `edge.networkPolicy.flagdFrom` to the applications that use it. Everyone who reaches the port can read all flags of the environment.

### HTTPS only

The GUI and the website send `Strict-Transport-Security` for one year, without subdomains. A browser that has seen it over HTTPS refuses plain HTTP on that host name for that time, also on other ports.

## Upgrade

Upgrade the control plane first, then the edges. The chart replaces one instance at a time. Neighbouring minor versions work together. Database migrations run at the start and are protected by a lock. Take a database backup before an upgrade: migrations are not reversed by `helm rollback`. They only add things, so the previous version keeps working with the newer schema. A version without organizations sees only the roles and tokens of the operator then, so members of other organizations cannot use the GUI until you upgrade again. Their applications keep their flags. It does not know who owns a project either, so members and tokens of `default` whose role is not limited to a project can open the projects of all organizations. With other organizations on the installation, prefer a newer version with a fix to a rollback. Versions up to 0.1.2 are an exception: they do not start after a migration that they do not know.

Versions up to 0.1.2 did not store who created an API token, so such a token can neither propose nor approve changes in protected environments any more, and nobody can approve what it has proposed. Create these tokens again after the upgrade, signed in as a person: such a token cannot create new ones either. Everything else works with them as before.

## Backup

Back up the database. The disks of the edges and Redis are caches and need no backup.

When you restore an older database, all edges take over its state as soon as they connect, so flags return to the values of the backup. Compare the flags with the audit log of the lost period before you restore, if the old database is still readable. An empty database does not delete the flags of the edges.

## What happens during an outage

See [section 3.4 of the specification](SPECIFICATION.md#34-failure-behaviour). In short: flags keep working and cannot be changed. An edge without contact also does not learn about revoked keys or an emergency switch-off.

## Monitoring

Both services write JSON logs and serve `/livez`, `/readyz` and `/metrics` on port 9100. Set `serviceMonitor.enabled=true`, and `edge.serviceMonitor.enabled=true` for edges, to create PodMonitors for the Prometheus operator.

| Metric | Alert when |
|---|---|
| `biatec_edge_upstream_connected` | 0 for 10 minutes: this edge gets no changes |
| `biatec_edge_snapshot_error` | 1: the edge refused a new state and serves the previous one |
| `biatec_edge_snapshot_signed` | 0, if you sign flag data: this edge does not check signatures. The label `key` names the key |
| `biatec_edge_snapshot_revision` | replicas of one environment differ for 5 minutes |
| `biatec_edge_events_dropped_total` | increases: experiment data is lost |
| `biatec_control_plane_database_up` | 0 for 2 minutes |
| `biatec_control_plane_edges{state="behind"}` | above 0 for 10 minutes |
| `biatec_control_plane_edges{state="current"}` | below the number of replicas that you run |

## Change a key

Create the new key, update the applications or the secret of the edge, restart them, then revoke the old key. Several keys can be active at the same time.

## Our own deployment

| Workflow | Starts | Does |
|---|---|---|
| `release.yml` | with every push to `main` | tests, publishes images to GHCR, deploys them to staging |
| `production.yml` | by hand: *Actions, Production, Run workflow* | deploys published images to production |

The production workflow has one field. Leave it empty for the last commit that was deployed to staging without an error, or enter a version (`0.2.0`) or a commit. An older version is also a way back. The exception is the control plane after a release with a new file in `projects/control-plane/migrations`: versions up to 0.1.2 do not start then, unless you also restore the backup of the database. Later versions ignore migrations that they do not know. Therefore a migration may only add things. The charts come from the deployed commit, and the settings in `deploy/environments` always from `main`. Settings that an older chart does not know are left out, and the run shows a warning. Both workflows fail if the public address of the website does not serve the new version.

Everybody with write access can start the production workflow. To ask a second person, add required reviewers to the environment `Production`, and protect `main`: the cluster gives every workflow of this repository the same rights to both stages.

The GitHub environments `Stage` and `Production` have these settings:

| Setting | Value |
|---|---|
| Secret `KUBE_CONFIG` (required) | base64 of a kubeconfig (`base64 -w0 kubeconfig`). Ours holds no credential: it fetches the OIDC token of the running job, which the cluster accepts for this repository only. For a cluster without OIDC, use a service account that is limited to the namespace; it also needs `pods/portforward` for the tests |
| Variable `NAMESPACE` | default: `biatec-feature-staging` or `biatec-feature-production`. Ours: `biatec-feature-website` for `Production`. The namespace has to exist, and each stage needs its own |
| Variable `DEPLOY_CHARTS` | default: all charts. To deploy only some of them, for example `biatec-feature-website`, set it for the repository, so that staging tests everything that production gets. Before a chart is deployed for the first time, set it for `Production` without this chart until staging has it. Ours is `biatec-feature-website` there until the app is released to production |
| Secret `DATABASE_PASSWORD` (required for the control plane, unless you use a database of your own) | the password of the database of this stage, at least 24 letters and digits: `openssl rand -hex 32`. To change it, change this secret and deploy: the deployment changes it in the database and restarts the control plane, which cannot open new connections for a moment. The control plane is the owner of its database, not a superuser |
| Secret `OAUTH_CLIENT_SECRET` | the client secret of the OAuth app at GitHub of this stage. Every deployment writes it as `GITHUB_CLIENT_SECRET` into the secret `biatec-feature` |

The Helm releases are named `biatec-feature`, `biatec-feature-edge` and `biatec-feature-website`; the first two come from the chart `biatec-feature`. If the website is already installed, set `NAMESPACE` to the namespace of that installation (the deployment refuses to install a second copy) and check with `helm list -A` that the release is named `biatec-feature-website`. Whatever managed that installation before has to stop: otherwise its next run brings the old version back.

`DEPLOY_CHARTS` can also name `biatec-feature-edge-development`, `biatec-feature-edge-staging` and `biatec-feature-edge-production`: an edge serves one environment, so an installation for everybody needs one release for each. The release `biatec-feature-edge` serves the environment with the name of the stage, and the long name for it means the same.

**Hostnames** are set in `deploy/environments` and nowhere else. Our cluster accepts every name at or below `feature.biatec.io` from this repository, and a wildcard DNS record covers them, so a new one needs only a change of these files. While a certificate is issued or renewed, a record `_acme-challenge.<host>` exists, and by the rules of DNS a wildcard then counts neither for `<host>` nor for other names below the same parent. Therefore: use flat names (`production-flags.feature.biatec.io`, not `production.flags.feature.biatec.io`), and give every production host a DNS record of its own before applications depend on it. The certificate comes by itself. A name outside of this domain needs a DNS record and an entry in `platform/tenants.yml` of the repository `scholtz-infra/infra`; without the entry the deployment fails with `denied request: an Ingress of this namespace may only name the hosts`.

**What the deployment prepares.** `scripts/prepare.sh` makes what is missing in the namespace. It replaces only the two values that come from the GitHub environment:

- PostgreSQL from `deploy/database.yaml` with the password `DATABASE_PASSWORD`, and a dump every night on a second volume (the last 14 stay). Both volumes are in the cluster: copy the dumps elsewhere before you depend on the data. The image is pinned by version and digest: for a security release of PostgreSQL, change both in `deploy/database.yaml`.
- The secret `biatec-feature` with `DATABASE_URL` and the password of the user `admin`. Read it with `kubectl -n <namespace> get secret biatec-feature -o jsonpath='{.data.BOOTSTRAP_ADMIN_PASSWORD}' | base64 -d`. To use a database of your own, put its address into `DATABASE_URL`, before the first deployment or later: the deployment then leaves the database alone, and does not remove one that it has installed.
- A key for every edge, in a secret with the name of the release. It signs in as `admin` for that, so once you have changed that password in the GUI, create the key of a new edge there.

To restore a dump, stop the control plane (`kubectl scale deployment biatec-feature-control-plane --replicas 0`). Copy the dump out of the volume `biatec-feature-database-dumps` with a pod that mounts it, and into `/tmp` of the pod `biatec-feature-database-0` (`kubectl cp`). There run `dropdb -U postgres --force feature && createdb -U postgres -O feature feature && pg_restore -U postgres --role feature --no-owner --exit-on-error -d feature /tmp/<file>`, then start the control plane again. Restore into an empty database only: tables that are newer than the dump would stay, and the next start would fail when it creates them again.

If the secret `biatec-feature` is lost, the deployment stops, because a new password of `admin` would not fit to the data. Create the secret again with `DATABASE_URL` (`postgres://feature:<DATABASE_PASSWORD>@biatec-feature-database/feature`), your password of `admin`, and every other key that you had stored there. The secret `biatec-feature-database` comes back by itself.

Before you open the service to everybody:

1. Create a second administrator, see [Several organizations](#several-organizations).
2. For the hosted service, register an OAuth app at GitHub (*Settings, Developer settings, OAuth Apps*) with the callback address `https://<host of the GUI>/api/v1/auth/github/callback`. Write its client ID into `github.clientId` in `deploy/environments`, and store its secret as `OAUTH_CLIENT_SECRET` in the GitHub environment of the stage. Each stage needs its own app: the callback addresses are `https://app.feature.biatec.io/api/v1/auth/github/callback` and `https://stage.app.feature.biatec.io/api/v1/auth/github/callback`, and they change when the host changes. Then set `service.live` in `projects/website/src/site.ts`: the guide for the service appears on the website only then. Read the terms and the privacy notice in `LegalPage.vue` before. If you run a service of your own, they are not yours: write your own and set `signUp.termsUrl` and `signUp.privacyUrl`.
3. To charge for the service, configure the `BILLING_` settings of section "Billing" before you set `service.live`: the website and the terms name prices and a stop after the free requests.
4. Harden what anybody can sign up for: create a `SIGNING_KEY` and give every edge release `edge.environment` and `edge.trustedKeys` (section "Signed flag data"), and set `networkPolicy.metricsFrom` to the namespace of your monitoring for the control plane and `edge.networkPolicy.metricsFrom` in the values of every edge release, because the metrics of the edges name the projects of all organizations.
5. Decide where the dumps of the database go outside of the cluster.

A tag such as `v0.2.0` also publishes images and charts with that version. The charts are signed: the repository secret `HELM_GPG_PRIVATE_KEY` holds the armored private key (and `HELM_GPG_PASSPHRASE` its passphrase, if it has one). Without it the charts are not published. To check a chart:

```sh
curl -fsSL https://raw.githubusercontent.com/scholtz/biatec-feature/main/projects/helm/pubkey.asc | gpg --dearmor > biatec.gpg
gpg --show-keys biatec.gpg   # must show C94E26E2D7378862D9E51229A2DA44A160966693
helm pull oci://ghcr.io/scholtz/biatec-feature/charts/biatec-feature --version <version> --verify --keyring biatec.gpg
```

### Coverage

CI uploads the test coverage to [Codecov](https://about.codecov.io) with `codecov.yml`: Rust (all crates), `events-js`, `provider-js` and the Terraform provider, each with its own flag and component. To turn it on, install the Codecov GitHub app for the repository and store its upload token as the repository secret `CODECOV_TOKEN` (*Settings, Secrets and variables, Actions*). Without the secret, the uploads fail without failing CI. Pull requests from forks have no secret and are not uploaded; Dependabot needs the same value as a Dependabot secret. The limits that fail CI stay in the jobs (80 % of lines in Rust, 95 % in `events-js` and `provider-js`); Codecov reports and comments; only the statuses of the engine and the edge can fail a check (add them as required checks to make them block the merge).
