# Publishing the .NET packages

The workflow [package-dotnet.yml](../../.github/workflows/package-dotnet.yml) tests and packs on every pull request that touches the provider. A tag `provider-dotnet-v<version>` publishes `Biatec.Feature.Provider` and `Biatec.Feature.Provider.Redis` to [nuget.org](https://www.nuget.org). The version has to be the one of `Directory.Build.props`, and the tagged commit has to be on `main`. The job that tests packs the files, and the job that publishes only downloads and pushes them.

It uses [trusted publishing](https://learn.microsoft.com/en-us/nuget/nuget-org/trusted-publishing): no API key is stored anywhere. The publishing job exchanges the identity token of GitHub for a key that is valid for one hour. Do the steps below once, before the first release.

## 1. The account on nuget.org

1. Sign in to [nuget.org](https://www.nuget.org) (with a Microsoft account) and choose a profile name if you are new. Turn on two-factor authentication for the account.
2. Decide who owns the packages: your account, or an organization (your profile menu, *Manage Organizations*, *Add new*), for example `Biatec`.

Nothing has to be created for the package names: the first push creates them. Neither name existed on nuget.org when this was written. To keep others from publishing under `Biatec.`, you can ask for the [ID prefix reservation](https://learn.microsoft.com/en-us/nuget/nuget-org/id-prefix-reservation) (optional).

## 2. The trusted publishing policy

On nuget.org: your user name (top right), *Trusted Publishing*, add a policy:

| Field | Value |
|---|---|
| Policy name | `biatec-feature dotnet` (any name) |
| Policy owner | your account or the organization of step 1 |
| Repository Owner | `scholtz` |
| Repository | `biatec-feature` |
| Workflow File | `package-dotnet.yml` (the file name only, without `.github/workflows/`) |
| Environment | `nuget` |

Under *Select Scopes* allow publishing **new packages** and **new versions of existing packages**, with the glob pattern `Biatec.Feature.Provider*`. The owner of the policy owns the packages that it creates.

## 3. The GitHub environment and its secret

1. In the repository: *Settings, Environments, New environment*, name `nuget`.
2. Under *Deployment branches and tags* choose *Selected branches and tags* and add the **tag** rule `provider-dotnet-v*`. Add required reviewers if a release should wait for a person.
3. *Add environment secret*: name `NUGET_USER`, value the **profile name** on nuget.org of the account that created the policy, not the email address. Or:

   ```bash
   gh secret set NUGET_USER --env nuget --repo scholtz/biatec-feature
   ```

Without the secret the publishing job fails and says so. Without a matching policy the login step fails.

## 4. The tag ruleset

So that only you can create release tags: *Settings, Rules, Rulesets, New ruleset, New tag ruleset*.

- Name: `package releases`, enforcement *Active*.
- Target tags: *Include by pattern* `provider-dotnet-v*`.
- Rules: *Restrict creations*, *Restrict updates*, *Restrict deletions*.
- Bypass list: the repository admin role, or the people who release.

## 5. A release

1. Set `<Version>` in [Directory.Build.props](Directory.Build.props) in a pull request and merge it. The first version is 1.2.0.
2. Tag the commit on `main`:

   ```bash
   git fetch origin
   git tag provider-dotnet-v1.2.0 origin/main
   git push origin provider-dotnet-v1.2.0
   ```

3. Watch the run of *Package provider-dotnet*. nuget.org validates and indexes a new package for some minutes before it can be installed.

A published version cannot be replaced or deleted, only unlisted. A run that failed after pushing one of the two packages can be run again: what exists is skipped.

Coverage is uploaded to Codecov with the flag `provider-dotnet`, with the repository secret `CODECOV_TOKEN` that the other workflows already use.
