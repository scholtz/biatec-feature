# <img src="projects/website/public/brand/feature-v2-color.svg" alt="Biatec Feature" height="64" />

Self-hosted feature flags and A/B tests for [OpenFeature](https://openfeature.dev). MIT licence, one edition, no limits.

<p>
  <a href="https://openfeature.dev"><picture><source media="(prefers-color-scheme: dark)" srcset="projects/website/public/brand/openfeature-horizontal-white.svg"><img src="projects/website/public/brand/openfeature-horizontal-black.svg" alt="OpenFeature" height="40"></picture></a>
  &nbsp;&nbsp;&nbsp;&nbsp;
  <a href="https://www.cncf.io"><picture><source media="(prefers-color-scheme: dark)" srcset="projects/website/public/brand/cncf-white.svg"><img src="projects/website/public/brand/cncf-color.svg" alt="Cloud Native Computing Foundation" height="40"></picture></a>
</p>

[OpenFeature](https://openfeature.dev) is a [Cloud Native Computing Foundation (CNCF)](https://www.cncf.io) project: a vendor-neutral standard for feature flags.

**Biatec Feature is open source and free on your own servers. If you like it, please [sponsor its development on GitHub](https://github.com/sponsors/scholtz).**

- **Works without the management server.** Every environment runs its own edges with a complete copy of its flags. New edges start from their peers when the control plane and the database are down.
- **No SDK of its own.** Applications use the unmodified OpenFeature providers for OFREP or flagd.
- **Made for companies.** Active Directory, OpenID Connect, roles by project and environment, approval by a second person, audit log.
- **From other products.** An importer reads exports of Unleash, LaunchDarkly and Flagsmith, shows a plan, and creates flags and segments. [How to use it](projects/importer/README.md)
- **As code.** A provider for Terraform and OpenTofu manages projects, flags, segments, keys, roles and webhooks. [How to use it](projects/terraform-provider/README.md)
- **Follows your identity provider.** With SCIM 2.0, it creates accounts and manages groups. When somebody leaves, it disables the account, which ends the sessions at once. [How to connect](https://feature.biatec.io/docs/scim)
- **Open to AI assistants.** They can read, try out, change and propose over the Model Context Protocol (MCP), with the permissions of an API token. [How to connect](https://feature.biatec.io/docs/assistants)
- **Changes at the right time.** Schedule a change, or raise the share of a variant in steps. Approval in protected environments still applies. [How it works](https://feature.biatec.io/docs/schedules)
- **Tells your other systems.** Webhooks send each change as a signed message. [How it works](https://feature.biatec.io/docs/webhooks)

[![Coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg)](https://codecov.io/gh/scholtz/biatec-feature)

[![Engine coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=engine)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=engine) [![Edge coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=edge)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=edge) [![Control plane coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=control-plane)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=control-plane) [![Protocol coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=proto)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=proto) [![Signing coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=signing)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=signing) [![Events for JavaScript coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=events-js)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=events-js) [![Terraform provider coverage](https://codecov.io/gh/scholtz/biatec-feature/graph/badge.svg?component=terraform-provider)](https://codecov.io/gh/scholtz/biatec-feature?components%5B0%5D=terraform-provider)

[Specification](docs/SPECIFICATION.md) · [Operations](docs/OPERATIONS.md) · [Website](https://feature.biatec.io)

## AI agents (MCP)

The control plane has a [Model Context Protocol](https://modelcontextprotocol.io) server at `/api/v1/mcp`. With the role of its own API token, an agent reads flags and tries out which variant a user gets, and with the role for it creates and changes them. Where an environment requires approval, it can only propose a change; starting or stopping an experiment never needs approval, and neither does switching a flag off with the role *Approver* or *Admin*. The MCP server offers no way to see keys, give access, approve changes or delete anything; what the token can do over the API depends on its role. Before you give an agent more than the role *Viewer*, protect production and switch the approval on under *Organization*. Create a token under *API tokens* and set it in the variable `BIATEC_FEATURE_MCP_TOKEN`. Claude Code then reads this `.mcp.json` in your project, with the address of your installation. Other assistants can name the file and write variables differently:

```json
{
  "mcpServers": {
    "biatec-feature": {
      "type": "http",
      "url": "https://feature.example.com/api/v1/mcp",
      "headers": { "Authorization": "Bearer ${BIATEC_FEATURE_MCP_TOKEN}" }
    }
  }
}
```

Each page of the [documentation](https://feature.biatec.io/docs) has a prompt that you can copy into your agent. [How to connect](https://feature.biatec.io/docs/assistants)

## One container

For a small installation: the GUI, the control plane, one edge and PostgreSQL in one image, with one volume.

```sh
docker run -d --name biatec-feature --restart unless-stopped -p 8080:8080 -p 8016:8016 \
  -v feature-data:/data ghcr.io/scholtz/biatec-feature/all-in-one:<version>
docker logs biatec-feature    # the password of the user admin, printed once
```

Sign in at <http://localhost:8080>. OFREP is at `http://localhost:8016`, for the environment development. It is one instance without high availability, and you have to back up the volume: read [the details](docs/OPERATIONS.md#one-container) before you depend on it.

## Try it

```sh
docker compose up -d --build database control-plane-1 control-plane-2 admin-ui
```

Open <http://localhost:8080> and sign in as `admin` with the password `local-only-password`. To evaluate flags, create an edge key for development under *Environments* and start the edges:

```sh
EDGE_KEY=bfe_… docker compose up -d --build edge-1 edge-2
```

Then create an SDK key under *Connect*. OFREP is at `http://localhost:18091`.

For Kubernetes, follow [docs/OPERATIONS.md](docs/OPERATIONS.md).

## Repository

| Path | Content |
|---|---|
| [projects/control-plane](projects/control-plane) | Management API and distribution of flags (Rust) |
| [projects/edge](projects/edge) | Evaluation in each environment (Rust) |
| [projects/engine](projects/engine) | Evaluation engine for flagd definitions (Rust) |
| [projects/engine-wasm](projects/engine-wasm) | The engine as WebAssembly for in-process providers, see [docs/ENGINE-WASM.md](docs/ENGINE-WASM.md) |
| [projects/proto](projects/proto) | Versioned gRPC protocols |
| [projects/signing](projects/signing) | Falcon signatures of flag data (Rust) |
| [projects/admin-ui](projects/admin-ui) | GUI (Vue 3) |
| [projects/website](projects/website) | feature.biatec.io (Vue 3) |
| [projects/events-js](projects/events-js) | Optional: experiment data from JavaScript |
| [projects/provider-js](projects/provider-js) | OpenFeature provider for Node.js that keeps a copy of the flags on disk |
| [projects/provider-web](projects/provider-web) | OpenFeature provider for browsers that keeps the values in the browser |
| [projects/provider-php](projects/provider-php) | OpenFeature provider for PHP, evaluation at the edge over OFREP |
| [projects/importer](projects/importer) | Imports exports of Unleash, LaunchDarkly and Flagsmith |
| [projects/helm](projects/helm) | Helm charts |
| [projects/e2e](projects/e2e) | Tests of the whole system |
| [projects/benchmarks](projects/benchmarks) | Speed compared with other OpenFeature engines |
| [projects/comparison](projects/comparison) | The same OpenFeature checks against seven other products |

## Languages

| Texts | Files |
|---|---|
| GUI | [projects/admin-ui/src/locales](projects/admin-ui/src/locales) |
| Error messages of the API | [projects/control-plane/locales](projects/control-plane/locales) |
| Website and guides | [projects/website/src/locales](projects/website/src/locales) |

`en.json` is the source. After a change, run `node scripts/check-locales.mjs`: it lists missing texts, wrong placeholders, and guides that call a button other than the GUI does. For a new language, add the three files and its code in `i18n.ts` of the GUI and the website, `messages.rs` and `deploy/nginx/website.conf.template`.

The translations were made by a language model. Corrections by native speakers are welcome.

## Development

You need Rust 1.99, Node.js 24 and Docker.

```sh
node scripts/fetch-conformance.mjs            # flagd and OpenFeature conformance suites
DATABASE_URL=postgres://… MYSQL_URL=mysql://… MSSQL_URL=mssql://… bash scripts/test-rust.sh

docker compose build
(cd projects/events-js && npm ci)
(cd projects/provider-js && npm ci)
(cd projects/provider-web && npm ci)
(cd projects/importer && npm ci)
cd projects/e2e && npm ci
npm run up            # starts everything, with Active Directory and OpenID Connect
npm test              # OpenFeature providers, sign-in, experiments, GUI in Chrome
npm run test:outage   # stops the control planes and the database
npm run down
```

The pictures on the website come from `npm run screenshots`, directly after `npm run up` in a fresh environment.

`npm run test:kubernetes` installs the charts in a kind cluster (`kind create cluster --name biatec-feature-test --config kind.yaml`). It needs `biatec-feature/website:dev` as well:

```sh
docker build -f deploy/web.Dockerfile --build-arg APP=website -t biatec-feature/website:dev .
```

## Support the project

There is no paid edition. The development is paid by [GitHub sponsorships](https://github.com/sponsors/scholtz), and every amount helps. A star, a [bug report](https://github.com/scholtz/biatec-feature/issues) or a corrected translation helps too.

The software comes without any warranty, as the [MIT licence](LICENSE) says ([parts by others](NOTICE.md)): check whether it fits your purpose before you use it. The website has terms of use of its own, for the website and the hosted service.
