#!/usr/bin/env bash
# package-charts.sh <version> <directory>
# Packages all charts and signs them. HELM_GPG_PRIVATE_KEY holds the armored
# private key, HELM_GPG_PASSPHRASE its passphrase if it has one. The key has to
# be the one that the charts name in artifacthub.io/signKey.
set -euo pipefail
version=$1
mkdir -p "$2"
target=$(cd "$2" && pwd)
cd "$(dirname "$0")/.."
[ -n "${HELM_GPG_PRIVATE_KEY:-}" ] || { echo "HELM_GPG_PRIVATE_KEY is not set, charts have to be signed" >&2; exit 1; }

temporary=$(mktemp -d)
export GNUPGHOME="$temporary/gnupg"
trap 'gpgconf --kill all 2> /dev/null || true; rm -rf "$temporary"' EXIT
mkdir -m 700 "$GNUPGHOME"
printf '%s\n' "$HELM_GPG_PRIVATE_KEY" | gpg --batch --quiet --import
field() { gpg --batch --list-secret-keys --with-colons | awk -F: -v type="$1" '$1 == type && !found { print $10; found = 1 }'; }
fingerprint=$(field fpr) user=$(field uid)
[ -n "$fingerprint" ] || { echo "HELM_GPG_PRIVATE_KEY has no private key" >&2; exit 1; }
# Helm reads the old keyring format.
(umask 077 && printf '%s' "${HELM_GPG_PASSPHRASE:-}" > "$temporary/passphrase")
gpg --batch --quiet --pinentry-mode loopback --passphrase-file "$temporary/passphrase" --export-secret-keys "$fingerprint" > "$temporary/secret.gpg"
gpg --batch --quiet --export "$fingerprint" > "$temporary/public.gpg"
sign=(--sign --key "$user" --keyring "$temporary/secret.gpg")
if [ -n "${HELM_GPG_PASSPHRASE:-}" ]; then sign+=(--passphrase-file "$temporary/passphrase"); fi

for chart in projects/helm/*/; do
  name=$(basename "$chart")
  grep -q "fingerprint: $fingerprint\$" "$chart/Chart.yaml" || { echo "$name names another signing key than $fingerprint" >&2; exit 1; }
  helm package "$chart" --version "$version" --app-version "$version" -d "$target" "${sign[@]}"
  helm verify "$target/$name-$version.tgz" --keyring "$temporary/public.gpg"
done
