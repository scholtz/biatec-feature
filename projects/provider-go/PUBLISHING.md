# Releasing the Go provider

A Go module is published by a tag in Git. There is no registry account, no namespace, no token
and no secret: the [Go module proxy](https://proxy.golang.org) fetches the tag of this public
repository when somebody asks for it, and [pkg.go.dev](https://pkg.go.dev) shows it.

| | |
|---|---|
| Module path | `github.com/scholtz/biatec-feature/projects/provider-go` |
| Tag | `projects/provider-go/vX.Y.Z`: the directory of the module, then the version |
| Version | the constant `Version` in [doc.go](doc.go) |
| Workflow | [package-go.yml](../../.github/workflows/package-go.yml) |
| Secrets | none for the release. `CODECOV_TOKEN`, which the repository has, for coverage only |
| GitHub environment | none |

## Set up once

Protect the tags, because pushing one is the release and it cannot be taken back.

1. Open **Settings** → **Rules** → **Rulesets** → **New ruleset** → **New tag ruleset**.
2. Name: `provider-go releases`. Enforcement status: **Active**.
3. **Bypass list**: add the role or team that releases (for example **Repository admin**).
4. **Target tags** → **Add target** → **Include by pattern**:
   `projects/provider-go/v*` (the name of the tag, without `refs/tags/`).
5. Tag rules: **Restrict creations**, **Restrict updates** and **Restrict deletions**.
6. **Create**.

## Release

1. In a pull request, set `Version` in `doc.go` (and the version in the `go get` line of the
   README). Merge it when the workflow is green.
2. Tag the commit on `main` and push only that tag:

   ```sh
   git switch main && git pull
   git tag projects/provider-go/v1.2.0
   git push origin projects/provider-go/v1.2.0
   ```

3. The workflow tests the tagged commit, checks that the tag is the version and that the commit
   is on `main`, then asks the proxy for the version.
4. Check `https://pkg.go.dev/github.com/scholtz/biatec-feature/projects/provider-go@v1.2.0`. If
   the page offers **Request**, press it.

**The tag is public as soon as it is pushed**, whatever the workflow says afterwards. The
workflow reports a bad release; it cannot stop one. So tag only a commit whose checks are green.

## A bad release

A version that the proxy or the checksum database has seen cannot be changed or removed. Never
move or reuse a tag: applications would get a checksum error. Release a higher version, and
retract the bad one in `go.mod` of that version:

```
retract v1.2.0 // why it should not be used
```

## Major versions

Versions `v0` and `v1` use the module path as it is. A `v2` needs the suffix `/v2` at the end of
the module path in `go.mod` and in every import
(`github.com/scholtz/biatec-feature/projects/provider-go/v2`); the directory can stay, and the
tags stay `projects/provider-go/v2.Y.Z`. See [Go Modules Reference](https://go.dev/ref/mod).

## License

`LICENSE` in this directory is a copy of the one of the repository, so that the proxy and
pkg.go.dev find it in the module.
