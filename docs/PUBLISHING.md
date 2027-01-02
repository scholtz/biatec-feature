# Publishing the packages

What the owner of the repository has to set up once, and how a release is made. npm is described here; every other registry has its own page, see [other registries](#other-registries).

## npm

| Package | Directory | Tag | Workflow |
|---|---|---|---|
| `@biatec/feature-events` | [events-js](../projects/events-js) | `events-js-v<version>` | [package-events-js.yml](../.github/workflows/package-events-js.yml) |
| `@biatec/feature-provider` | [provider-js](../projects/provider-js) | `provider-js-v<version>` | [package-provider-js.yml](../.github/workflows/package-provider-js.yml) |
| `@biatec/feature-provider-web` | [provider-web](../projects/provider-web) | `provider-web-v<version>` | [package-provider-web.yml](../.github/workflows/package-provider-web.yml) |
| `@biatec/feature-import` | [importer](../projects/importer) | `importer-v<version>` | [package-importer.yml](../.github/workflows/package-importer.yml) |

Each workflow tests and packs on a pull request that touches the package. A tag publishes: its version has to be the one of `package.json`, and the tagged commit has to be on `main`. The job that tests packs the file, and the job that publishes only downloads and publishes it, so no script of the repository or of a dependency runs where the token is. Without a token or trusted publishing the publishing job fails.

### 1. Account and scope

1. Create an account on [npmjs.com](https://www.npmjs.com/) and turn on two-factor authentication (2FA).
2. Create the organization `biatec`: profile picture, *Add an Organization*, the free plan for public packages. Its name is the scope `@biatec` of the packages. If somebody else has it, nothing can be published under these names.

### 2. GitHub environment and tag ruleset

Do this before the first tag: GitHub creates a missing environment by itself, without any protection.

1. *Settings, Environments, New environment*, name `npm`. Under *Deployment branches and tags* choose *Selected branches and tags* and add the **tag** rules `events-js-v*`, `provider-js-v*`, `provider-web-v*` and `importer-v*`. Add yourself as a required reviewer if a release should wait for a click.
2. *Settings, Rules, Rulesets, New ruleset, New tag ruleset*: name `releases`, enforcement *Active*, target tags by the same four patterns (and `v*` for the releases of the product), turn on *Restrict creations*, *Restrict updates* and *Restrict deletions*, and put *Repository admin* on the bypass list. Then only an administrator can release.

### 3. Credential for the first release: a token

Trusted publishing needs a package that already exists, so the first release of each package needs a token.

1. On npmjs.com: *Access Tokens, Generate New Token* (granular). Permission *Read and write* for packages, limited to the scope `@biatec`; a short expiry; check *Bypass 2FA*, because a workflow cannot type a code.
2. Store it in the environment, not as a repository secret:

   ```bash
   gh secret set NPM_TOKEN --env npm
   ```

npm is ending direct publishing with such tokens: its changelog of 14 December 2026 names 28 February 2027, and its page about tokens said January 2027. If npm refuses the token, publish the first version [by hand](#if-npm-refuses-the-token).

### 4. Releases and their order

`@biatec/feature-provider` depends on the published `@biatec/feature-events` of the version that `projects/events-js/package.json` has at the tagged commit. So **events first**; its workflow fails otherwise. The other two packages do not depend on anything of this repository on npm.

1. Events, then wait until the workflow has finished:

   ```bash
   git fetch origin && git tag events-js-v1.2.0 origin/main && git push origin events-js-v1.2.0
   ```

2. The Node.js provider:

   ```bash
   git tag provider-js-v1.2.0 origin/main && git push origin provider-js-v1.2.0
   ```

3. In any order, with the version of their `package.json`:

   ```bash
   git tag importer-v1.2.0 origin/main && git push origin importer-v1.2.0
   git tag provider-web-v1.2.0 origin/main && git push origin provider-web-v1.2.0
   ```

Later releases: raise `version` in `package.json` (`npm version <version> --no-git-tag-version`) in a pull request, merge, then tag. A version can be published only once. When the events package changes, release it under a new version before the provider, or the provider is tested against, and depends on, the old one.

### If npm refuses the token

The publishing job fails, and the run keeps the tested file. From an empty directory, with the number of the run (`gh run list --workflow package-events-js.yml`):

```bash
gh run download <run> --repo scholtz/biatec-feature -n package
npm login
npm publish ./*.tgz --access public
```

npm asks for the 2FA code. A version published this way has no provenance, and the run stays failed. Do this for `events-js` before you push the tag of `provider-js`.

### 5. Trusted publishing, after the first release

No secret to keep, and nothing to expire. For **each** package, on npmjs.com under *Settings, Trusted publishing*, choose *GitHub Actions*:

| Field | Value |
|---|---|
| Organization or user | `scholtz` |
| Repository | `biatec-feature` |
| Workflow filename | the workflow of the package, for example `package-events-js.yml` |
| Environment name | `npm` |
| Allowed actions | check `npm publish`; without it npm only allows staged publishing |

Then:

```bash
gh variable set NPM_TRUSTED_PUBLISHING --body true
gh secret delete NPM_TOKEN --env npm
```

The variable counts for all four workflows, so configure all four packages. npm does not check a configuration when it is saved, and drops one that has not published successfully within two days: set it up shortly before a release of that package. Afterwards, in the settings of each package under *Publishing access*, choose *Require two-factor authentication and disallow tokens*, and revoke the token.

## Other secrets of the repository

Both exist already. *Settings, Secrets and variables, Actions*, or `gh secret set <name>`.

| Secret | Used by | What it is |
|---|---|---|
| `CODECOV_TOKEN` | [ci.yml](../.github/workflows/ci.yml) | Upload token of the repository on [Codecov](https://about.codecov.io). Without it the uploads fail without failing CI. For pull requests of Dependabot, store it as a Dependabot secret too. See [operations](OPERATIONS.md) |
| `HELM_GPG_PRIVATE_KEY` | [release.yml](../.github/workflows/release.yml) | The armored private key that signs the Helm charts: `gpg --armor --export-secret-keys <fingerprint> \| gh secret set HELM_GPG_PRIVATE_KEY`. Its fingerprint is the one in the `Chart.yaml` of the charts. Without it a version tag publishes no charts |

`HELM_GPG_PASSPHRASE` is needed only when the key has a passphrase.

## Other registries

| Language | Page |
|---|---|
| Rust | [projects/provider-rust/PUBLISHING.md](../projects/provider-rust/PUBLISHING.md) |
| Python | [projects/provider-python/PUBLISHING.md](../projects/provider-python/PUBLISHING.md) |
| Go | [projects/provider-go/PUBLISHING.md](../projects/provider-go/PUBLISHING.md) |
| .NET | [projects/provider-dotnet/PUBLISHING.md](../projects/provider-dotnet/PUBLISHING.md) |
| Java | [projects/provider-java/PUBLISHING.md](../projects/provider-java/PUBLISHING.md) |
| PHP | [projects/provider-php/PUBLISHING.md](../projects/provider-php/PUBLISHING.md) |
| Ruby | [projects/provider-ruby/PUBLISHING.md](../projects/provider-ruby/PUBLISHING.md) |
| Swift | [projects/provider-swift/PUBLISHING.md](../projects/provider-swift/PUBLISHING.md) |
| Kotlin | [projects/provider-kotlin/PUBLISHING.md](../projects/provider-kotlin/PUBLISHING.md) |

A page appears with its provider; until that is merged, its link leads nowhere.
