#!/usr/bin/env bash
# deploy.sh <stage> <registry> <tag>
# Installs charts with the digests behind the tag, then runs smoke tests.
# CHARTS: which ones, all by default. NAMESPACE: biatec-feature-<stage> by default.
set -euo pipefail
cd "$(dirname "$0")/.."
stage=$1 registry=$2 tag=$3
namespace=${NAMESPACE:-biatec-feature-$stage}
# Control plane first, then edges: see section 3.3 of the specification.
declare -A components=(
  [biatec-feature]="control-plane admin-ui"
  [biatec-feature-edge]="edge"
  [biatec-feature-website]="website"
)
order="biatec-feature biatec-feature-edge biatec-feature-website"
charts=${CHARTS:-$order}
for chart in $charts; do
  [ -n "${components[$chart]:-}" ] || { echo "Unknown chart $chart" >&2; exit 1; }
done

# The host name in the values of a chart, read from the standard input.
host() { sed -n 's/^  host: *//p'; }
values() { echo "deploy/environments/$1/$2.yaml"; }
other=staging
[ "$stage" = production ] || other=production

# Everything that can be wrong is found first, so that it changes nothing.
declare -A images
for chart in $charts; do
  images[$chart]="image.registry=$registry"
  for component in ${components[$chart]}; do
    digest=$(docker buildx imagetools inspect "$registry/$component:$tag" --format '{{.Manifest.Digest}}')
    echo "$component $digest"
    images[$chart]+=",image.digests.$component=$digest"
  done
  helm template "$chart" "projects/helm/$chart" -n "$namespace" -f "$(values "$stage" "$chart")" --set "${images[$chart]}" > /dev/null
  # Both stages use the same names, so in one namespace they would replace each other.
  if [ -n "$(helm list -n "$namespace" -a -q --filter "^$chart\$")" ]; then
    installed=$(helm get values "$chart" -n "$namespace" -a -o yaml | host)
    if [ -n "$installed" ] && [ "$installed" = "$(host < "$(values "$other" "$chart")")" ]; then
      echo "The namespace $namespace has the $other installation of $chart ($installed). Every stage needs its own namespace." >&2
      exit 1
    fi
  fi
done

for chart in $order; do
  [ -n "${images[$chart]:-}" ] || continue
  # --atomic returns to the previous version when the new one does not get ready.
  helm upgrade --install "$chart" "projects/helm/$chart" -n "$namespace" \
    -f "$(values "$stage" "$chart")" --set "${images[$chart]}" --atomic --timeout 5m
  bash scripts/smoke.sh "$chart" "$namespace"
done

if [ -n "${images[biatec-feature-website]:-}" ]; then
  bash scripts/smoke.sh public-website "$namespace" "https://$(host < "$(values "$stage" biatec-feature-website)")"
fi
