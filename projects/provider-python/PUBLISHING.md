# Publishing biatec-feature-provider

The workflow [package-python.yml](../../.github/workflows/package-python.yml) publishes to [PyPI](https://pypi.org/project/biatec-feature-provider/) with [trusted publishing](https://docs.pypi.org/trusted-publishers/): PyPI trusts the identity of the GitHub job. **There is no token and no secret to create.** Do the following once.

## 1. PyPI account

1. Create an account at <https://pypi.org/account/register/> and verify the email address.
2. Set up two-factor authentication (PyPI requires it), and keep the recovery codes.

## 2. Pending publisher

The project does not exist yet, so register a *pending* publisher: account menu → **Publishing** (<https://pypi.org/manage/account/publishing/>) → **Add a new pending publisher** → tab **GitHub**:

| Field | Value |
|---|---|
| PyPI Project Name | `biatec-feature-provider` |
| Owner | `scholtz` |
| Repository name | `biatec-feature` |
| Workflow name | `package-python.yml` |
| Environment name | `pypi` |

A pending publisher does **not** reserve the name: if someone else registers `biatec-feature-provider` before the first release, it is void. Release soon after. The first publication creates the project and turns the publisher into a normal one.

## 3. GitHub environment

Repository → **Settings** → **Environments** → **New environment** → name `pypi`.

- **Deployment branches and tags** → *Selected branches and tags* → **Add deployment branch or tag rule** → ref type **Tag**, pattern `provider-python-v*`.
- Recommended: **Required reviewers** → yourself, so that each publication waits for a click.
- No environment secrets or variables.

## 4. Tag ruleset

Repository → **Settings** → **Rules** → **Rulesets** → **New ruleset** → **New tag ruleset**:

- Name `provider-python release tags`, enforcement **Active**.
- Bypass list: **Repository admin**.
- Target tags → **Include by pattern** `provider-python-v*`.
- Rules: **Restrict creations**, **Restrict updates**, **Restrict deletions**.

## 5. Release

1. Set `version` in [pyproject.toml](pyproject.toml) in a pull request and merge it. A version can be published once only.
2. Tag that commit of `main`:

```sh
git switch main && git pull
git tag provider-python-v1.2.0
git push origin provider-python-v1.2.0
```

The workflow fails unless the tag is `provider-python-v<version of pyproject.toml>` and the commit is on `main`. It tests, builds, and publishes in a job that only downloads the built files and uploads them, with attestations.

## When it fails

- `invalid-publisher` or `Publisher with matching claims was not found`: a field of step 2 differs from the workflow file name, the environment or the repository. Correct it on PyPI and run the failed job again.
- `File already exists`: the version is published. Raise the version.
- A faulty release: **Yank** it on PyPI (project → **Manage** → **Releases**) and publish a new version.

Codecov uses the repository secret `CODECOV_TOKEN` that the other workflows use already; without it the upload is skipped with a message and nothing fails.
