# Releasing the PHP provider

The package is `biatec/feature-provider` on [Packagist](https://packagist.org). Packagist reads a
`composer.json` at the root of a Git repository and takes the versions from its tags, so this
directory is published to a repository of its own with `git subtree split`. That repository is a
read-only copy: changes are made here.

| | |
|---|---|
| Package | `biatec/feature-provider` |
| Split repository | `scholtz/biatec-feature-php` |
| Tag here | `provider-php-vX.Y.Z`; the split repository gets `vX.Y.Z` |
| Version | `Version::VERSION` in [src/Version.php](src/Version.php). `composer.json` has no `version` |
| Workflow | [package-php.yml](../../.github/workflows/package-php.yml) |
| GitHub environment | `packagist` |
| Secret of the environment | `PHP_SPLIT_DEPLOY_KEY` |
| Repository variable | `PHP_SPLIT_REPOSITORY`, only when the split repository has another name |

## Set up once

Do all of it before the first tag.

### 1. The split repository

1. On GitHub, **New repository**: owner `scholtz`, name `biatec-feature-php`, **Public**. Add no
   README, license or `.gitignore`: it has to be empty.
2. In its *Settings, General* turn off *Issues*, *Wikis* and *Projects*.

### 2. The deploy key

A key that can write to this one repository and nothing else.

```sh
ssh-keygen -t ed25519 -N "" -C "biatec-feature-php publish" -f php-split
```

1. In `biatec-feature-php`: *Settings, Deploy keys, Add deploy key*, title `publish`, the content of
   `php-split.pub`, tick **Allow write access**, *Add key*.
2. In `biatec-feature` (this repository): *Settings, Environments, New environment*, name
   `packagist`. Under *Deployment branches and tags* choose *Selected branches and tags* and add the
   **tag** rule `provider-php-v*`. Add yourself as a required reviewer if a release should wait.
3. Store the private key in the environment, then delete both files:

   ```sh
   gh secret set PHP_SPLIT_DEPLOY_KEY --env packagist < php-split
   rm php-split php-split.pub
   ```

### 3. Tag ruleset

In this repository: *Settings, Rules, Rulesets, New ruleset, New tag ruleset*, name
`provider-php releases`, enforcement *Active*, target tags by the pattern `provider-php-v*`, turn on
*Restrict creations*, *Restrict updates* and *Restrict deletions*, bypass list *Repository admin*.

### 4. Packagist

After the first release has filled the split repository:

1. Sign in on [packagist.org](https://packagist.org) with your GitHub account, and turn on
   two-factor authentication.
2. *Submit*, repository URL `https://github.com/scholtz/biatec-feature-php`, *Check*, *Submit*. The
   first package of the vendor `biatec` protects that name for you; if somebody else has published
   under it, the name in `composer.json` has to change.
3. Make new tags show at once. Either allow the Packagist application for the repository on GitHub
   (Packagist offers it after the sign-in), or add a webhook in `biatec-feature-php`: *Settings,
   Webhooks, Add webhook*, payload URL `https://packagist.org/api/github?username=YOUR_PACKAGIST_NAME`,
   content type `application/json`, secret: your API token from your Packagist profile, event *push*.
4. The package page must not warn that it is not auto-updated.

No Packagist token is stored in GitHub.

## Release

1. In a pull request set `Version::VERSION`, merge it when the checks are green.
2. Tag the commit on `main` and push only that tag:

   ```sh
   git switch main && git pull
   git tag provider-php-v1.2.0
   git push origin provider-php-v1.2.0
   ```

3. The workflow tests the tagged commit, checks that the tag is the version and that the commit is on
   `main`, splits the directory, installs the split into an empty application, and the publish job
   pushes the split commit to `main` of the split repository and the tag `v1.2.0`. It never forces:
   a version that exists is not changed.
4. Check `https://packagist.org/packages/biatec/feature-provider`.

A bad release is not removed or moved (Composer locks remember the commit): release a higher version.
