# Publishing the Rust provider

The workflow [package-rust.yml](../../.github/workflows/package-rust.yml) publishes two crates to [crates.io](https://crates.io):

| Crate | Directory | Version |
|---|---|---|
| `biatec-engine` | `projects/engine` | 1.0.0 |
| `biatec-feature-provider` | `projects/provider-rust` | 1.2.0 and up |

crates.io accepts a crate only when what it depends on is already there, so the engine goes first; `cargo publish` with both does that by itself. The provider has its own copy of the flagd schema and does not need `biatec-proto`.

The engine is published only when its version is not on crates.io yet. Its version is part of the committed WebAssembly module ([ENGINE-WASM.md](../../docs/ENGINE-WASM.md)), so it does not change by itself: when `projects/engine` differs from the published crate, the release fails and asks for a new version. A new version is set in `projects/engine/Cargo.toml` and in the dependency `biatec-engine` of the root `Cargo.toml`, and the module is built again.

## Once

### 1. Account

1. Sign in at https://crates.io with the GitHub account that shall own the crates ("Log in with GitHub").
2. At https://crates.io/settings/profile add an email address and confirm it. Without it crates.io refuses to publish.

There is no namespace to create: the first publish takes the crate name. The names `biatec-engine` and `biatec-feature-provider` were free on 2027-01-02.

### 2. GitHub environment

Repository **Settings > Environments > New environment**, name `crates-io`.

- **Deployment branches and tags**: "Selected branches and tags", add a **tag** rule `provider-rust-v*`.
- Optional: **Required reviewers**, so that every release waits for a click.

### 3. Token for the first release

Trusted publishing can only be set up for a crate that exists, so the first release needs a token.

1. https://crates.io/settings/tokens > **New Token**.
2. Name `biatec-feature first release`, a short expiry, scopes **publish-new** and **publish-update**, crates `biatec-*`.
3. In the environment `crates-io`: **Add environment secret**, name `CARGO_REGISTRY_TOKEN`, the token as value.

### 4. Tag ruleset

Repository **Settings > Rules > Rulesets > New tag ruleset**: name `provider-rust releases`, enforcement **Active**, target tags matching `provider-rust-v*`, rules **Restrict creations**, **Restrict updates** and **Restrict deletions**, and only the people who may release in the bypass list.

## A release

1. Set `version` in `projects/provider-rust/Cargo.toml`, run `cargo check -p biatec-feature-provider` to update `Cargo.lock`, and merge that to `main`.
2. Tag the commit of `main` and push the tag:

```sh
git tag provider-rust-v1.2.0 origin/main
git push origin provider-rust-v1.2.0
```

The workflow tests, runs the test against a real edge, packs, and publishes. It refuses a tag that is not the version of `Cargo.toml` or a commit that is not on `main`. A published version cannot be replaced, only [yanked](https://doc.rust-lang.org/cargo/commands/cargo-yank.html); release a higher one instead.

## After the first release: trusted publishing

No stored token is needed then: GitHub proves the identity of the job to crates.io ([documentation](https://crates.io/docs/trusted-publishing)).

1. For **each** of the two crates: the crate page > **Settings** > **Trusted Publishing** > **Add**:
   - Repository owner `scholtz`
   - Repository name `biatec-feature`
   - Workflow filename `package-rust.yml`
   - Environment `crates-io`
2. In the environment `crates-io`: **Add environment variable**, name `CRATES_IO_TRUSTED_PUBLISHING`, value `true`.
3. Delete the secret `CARGO_REGISTRY_TOKEN` and revoke the token at https://crates.io/settings/tokens.

## Other secrets

`CODECOV_TOKEN` (repository secret, already used by the other workflows) uploads the coverage with the flag `provider-rust`. Without it only the upload is missing.
