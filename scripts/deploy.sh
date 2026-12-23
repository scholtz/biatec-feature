#!/usr/bin/env bash
# deploy.sh <stage> <registry> <tag>
# Installs all charts with the digests behind the tag, then runs smoke tests.
set -euo pipefail
cd "$(dirname "$0")/.."
stage=$1 registry=$2 tag=$3
management="biatec-feature-$stage"

digest() {
  docker buildx imagetools inspect "$registry/$1:$tag" --format '{{.Manifest.Digest}}'
}
install() { # chart component...
  local chart=$1 set="image.registry=$registry" component value
  shift
  for component in "$@"; do
    value=$(digest "$component")
    echo "$component $value"
    set+=",image.digests.$component=$value"
  done
  # --atomic returns to the previous version when the new one does not get ready.
  helm upgrade --install "$chart" "projects/helm/$chart" -n "$management" \
    -f "deploy/environments/$stage/$chart.yaml" --set "$set" --atomic --timeout 5m
}
# Control plane first, then edges: see section 3.3 of the specification.
install biatec-feature control-plane admin-ui
install biatec-feature-edge edge
install biatec-feature-website website

bash scripts/smoke.sh "$management" "$management"
