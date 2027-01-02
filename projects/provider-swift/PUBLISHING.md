# Publishing the Swift package

The Swift Package Manager has no registry to upload to: an application names a git repository and a version, which is a tag of it, and `Package.swift` has to be at the root of that repository. So the directory `projects/provider-swift` is published to a repository of its own, [scholtz/biatec-feature-provider-swift](https://github.com/scholtz/biatec-feature-provider-swift). Nothing is developed there; the pipeline writes it.

A tag `provider-swift-v<version>` on `main` of this repository runs [package-swift.yml](https://github.com/scholtz/biatec-feature/blob/main/.github/workflows/package-swift.yml). It tests on macOS, builds for iOS, splits the directory out with its history (`git subtree split`), builds an application against that split, and then pushes the split to `main` of the mirror with the tag `<version>`. Until the setup below is done, the publishing job fails and nothing is published.

## Setup, once

Do it before the first tag: GitHub creates a missing environment by itself, without any protection.

1. **The mirror repository.** Create `scholtz/biatec-feature-provider-swift`, public and **empty** (no README, no licence, no `.gitignore`: the first push has to be able to create `main`).

   ```bash
   gh repo create scholtz/biatec-feature-provider-swift --public \
     --description "Biatec Feature provider for the OpenFeature Swift SDK (written by the pipeline of scholtz/biatec-feature)" \
     --disable-issues --disable-wiki
   ```

2. **A deploy key.** A key pair that can write to the mirror and to nothing else:

   ```bash
   ssh-keygen -t ed25519 -N "" -C "biatec-feature release" -f swift-deploy-key
   gh repo deploy-key add swift-deploy-key.pub --repo scholtz/biatec-feature-provider-swift --title release --allow-write
   ```

3. **The environment**, in `scholtz/biatec-feature`: *Settings, Environments, New environment*, name `swiftpm`. Under *Deployment branches and tags* choose *Selected branches and tags* and add the **tag** rule `provider-swift-v*`. Add yourself as a required reviewer if a release should wait for a click.
4. **The secret** of the environment, then delete both files:

   ```bash
   gh secret set SWIFT_MIRROR_DEPLOY_KEY --repo scholtz/biatec-feature --env swiftpm < swift-deploy-key
   rm swift-deploy-key swift-deploy-key.pub
   ```

   Another mirror is named with the variable `SWIFT_MIRROR_REPOSITORY` (`owner/name`) of the repository or of the environment.
5. **The tag ruleset**, in `scholtz/biatec-feature`: *Settings, Rules, Rulesets*. Add the pattern `provider-swift-v*` to the tag ruleset `releases` (see [docs/PUBLISHING.md](https://github.com/scholtz/biatec-feature/blob/main/docs/PUBLISHING.md)), with *Restrict creations*, *Restrict updates* and *Restrict deletions*, and *Repository admin* on the bypass list.
6. **Protect the tags of the mirror** too: in the mirror, a tag ruleset for `*` that restricts updates and deletions. A version that an application has resolved must never change; SwiftPM refuses one that did.

## A release

The version is `biatecFeatureProviderVersion` in [Version.swift](Sources/BiatecFeatureProvider/Version.swift). Change it in a pull request, then from `main`:

```bash
git fetch origin && git tag provider-swift-v1.2.0 origin/main && git push origin provider-swift-v1.2.0
```

Check the result: the mirror has the tag `1.2.0`, and in a scratch package `.package(url: "https://github.com/scholtz/biatec-feature-provider-swift", from: "1.2.0")` resolves.

The push is never forced. If it is rejected, somebody changed the mirror by hand, or the released commit is older than the last release: find out which before you do anything to the mirror.

## The Swift Package Index

To be found by search, [add the mirror to the Swift Package Index](https://swiftpackageindex.com/add-a-package) once, after the first release. It reads the tags by itself and needs no credential.
