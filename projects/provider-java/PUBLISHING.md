# Publishing the Java provider to Maven Central

Package `io.github.scholtz:biatec-feature-provider`, published by [package-java.yml](../../.github/workflows/package-java.yml) when a tag `provider-java-v<version>` is pushed. Maven Central has no trusted publishing (OIDC) in its documentation, checked in January 2027, so the workflow uses a user token and a GPG signature, kept in the GitHub environment `maven-central`.

A release on Maven Central cannot be changed or deleted.

## Once: the account and the namespace

1. Sign in at https://central.sonatype.com with the GitHub account `scholtz`.
2. Open https://central.sonatype.com/publishing/namespaces. The namespace `io.github.scholtz` is usually there already, marked as verified, after a sign-in with GitHub. If it is not: **Add Namespace**, enter `io.github.scholtz`, and copy the verification key. Create a public GitHub repository named exactly as the key (`github.com/scholtz/<verification key>`), press **Verify Namespace**, and delete the repository when the namespace is verified.

## Once: the user token

1. Open https://central.sonatype.com/usertoken and press **Generate User Token**. Give it a name such as `biatec-feature-github` and an expiry date.
2. Copy the username and the password of the token. They are shown once. They are not the ones that you sign in with.

## Once: the signing key

Central checks signatures of a primary key, not of a signing subkey, so make a key that can only sign and has no subkey. On a trusted computer with GnuPG:

```bash
gpg --quick-generate-key "Biatec Feature releases <your address>" rsa4096 sign 2y   # asks for a passphrase
gpg --list-secret-keys --keyid-format long          # the fingerprint of the new key
gpg --keyserver keyserver.ubuntu.com --send-keys <fingerprint>
gpg --armor --export-secret-keys <fingerprint>      # the value of MAVEN_GPG_PRIVATE_KEY
```

The address is public, as a part of the key. Keep a backup of the key and of its revocation certificate (`~/.gnupg/openpgp-revocs.d/`) offline. Before the key expires, extend it (`gpg --quick-set-expire <fingerprint> 2y`), send it to the key server again and replace the secret.

## Once: the GitHub environment and its secrets

In the repository: **Settings > Environments > New environment**, named `maven-central`.

- **Deployment branches and tags**: *Selected branches and tags*, **Add deployment branch or tag rule**, *Ref type: Tag*, pattern `provider-java-v*`.
- Optionally **Required reviewers**, to approve each publication.
- **Environment secrets**:

| Secret | Value |
|---|---|
| `MAVEN_CENTRAL_USERNAME` | username of the user token |
| `MAVEN_CENTRAL_PASSWORD` | password of the user token |
| `MAVEN_GPG_PRIVATE_KEY` | the whole armored export, with the `BEGIN` and `END` lines |
| `MAVEN_GPG_PASSPHRASE` | passphrase of the key |

With the GitHub CLI: `gh secret set MAVEN_GPG_PRIVATE_KEY --env maven-central < key.asc` (delete `key.asc` afterwards); without `< file` the command asks for the value.

## Once: the tag ruleset

**Settings > Rules > Rulesets > New ruleset > New tag ruleset**: name `provider-java releases`, enforcement *Active*, bypass list *Repository admin*, target tags by pattern `provider-java-v*`, rules *Restrict creations*, *Restrict updates* and *Restrict deletions*. Only administrators can then start a publication.

## Each release

1. Set `<version>` in [pom.xml](pom.xml), and the version in [README.md](README.md), in a pull request. Merge it to `main`.
2. Tag the merged commit and push the tag:

   ```bash
   git fetch origin
   git tag provider-java-v1.2.0 origin/main
   git push origin provider-java-v1.2.0
   ```

3. The workflow tests, packs and tries the package, then the job `publish` signs exactly that artifact, uploads it and waits until Central says `PUBLISHED`. The first release is `1.2.0`.
4. Check https://central.sonatype.com/publishing/deployments and, some minutes later, https://repo1.maven.org/maven2/io/github/scholtz/biatec-feature-provider/.

## When it fails

- *a secret of the environment maven-central is missing*: add the secrets above and run the failed job again.
- The tag does not match the version in `pom.xml`, or its commit is not on `main`: delete the tag, correct, tag again.
- `FAILED` from Central: the log of the job has the reasons (signature: the public key is not on a key server yet; namespace not verified; the version exists). A failed deployment can be dropped on the deployments page; after a correction, run the failed job again, or, if something in the repository had to change, make a new tag with a new version.
