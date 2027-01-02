# Importer

Reads an export of **Unleash**, **LaunchDarkly** or **Flagsmith** and creates flags and segments in Biatec Feature through its API. See [section 4.13 of the specification](../../docs/SPECIFICATION.md#413-importers).

Once it is on npm, `npx @biatec/feature-import launchdarkly flags.json ...` runs it without this repository ([publishing](../../docs/PUBLISHING.md)). From the repository:

```
npm ci && npm run build
export BIATEC_FEATURE_TOKEN=...            # an API token with the role editor
node dist/cli.js launchdarkly flags.json --segments segments.json     # plan only, nothing is changed
node dist/cli.js launchdarkly flags.json --apply --url https://feature.example.com --project my-project --map production=development
```

Sources: `unleash`, `launchdarkly`, `flagsmith` (give its environment with `--environment`). `--json` prints the plan.

- Nothing is changed without `--apply`.
- What cannot be mapped faithfully is imported **switched off** and marked REVIEW. A flag never reaches more people than in the source.
- Flags and segments that exist are not changed. A segment that exists with other rules is not used.
- The environments of the project are checked before anything is created, so a wrong `--map` stops the run.
- Environments of the export that the project does not have are left out with `--skip staging`.
- A flag costs three requests or more, and the control plane publishes after each, so a thousand flags take a while and count against the daily limit of changes.
- LaunchDarkly segments are per environment: name the one of the file with `--segments-environment`.
- Percentages use the hash of Biatec Feature, so some people are in another group than before.
- The token is read only from `BIATEC_FEATURE_TOKEN`.

As a library: `fromUnleash`, `fromLaunchDarkly`, `fromFlagsmith` return a plan, and `apply(plan, { baseUrl, token, project }, { environments })` creates it.
