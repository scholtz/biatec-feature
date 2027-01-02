#!/usr/bin/env bash
# deploy.sh <stage> <repository on GitHub> <full commit>
# Installs charts with the images that release.yml built from the commit, then runs smoke tests.
# CHARTS: which releases, all by default. The releases of edges, biatec-feature-edge*, are of the
# chart biatec-feature. One more edge has the name of its environment at the end: an edge serves one environment. NAMESPACE: biatec-feature-<stage> by default.
set -euo pipefail
cd "$(dirname "$0")/.."
stage=$1 repository=$2 commit=$3
registry=ghcr.io/${repository,,}
namespace=${NAMESPACE:-biatec-feature-$stage}
# Control plane first, then edges: see section 3.3 of the specification.
declare -A components=(
  [biatec-feature]="control-plane admin-ui"
  [biatec-feature-edge]="edge"
  [biatec-feature-website]="website"
)
order="biatec-feature biatec-feature-edge biatec-feature-edge-development biatec-feature-edge-staging biatec-feature-edge-production biatec-feature-website"
values() { echo "deploy/environments/$1/$2.yaml"; }
kind_of() { [[ $1 == biatec-feature-edge* ]] && echo biatec-feature-edge || echo "$1"; }
# Versions up to 1.0 have a chart of their own for the edge.
separate_edge() { [ -d projects/helm/biatec-feature-edge ]; }
chart_of() {
  if [[ $1 == biatec-feature-edge* ]] && ! separate_edge; then echo biatec-feature; else kind_of "$1"; fi
}
charts=
for chart in ${CHARTS:-$order}; do
  [[ " $order " == *" $chart "* ]] || { echo "Unknown chart $chart" >&2; exit 1; }
  # The edge of the stage itself has the short name.
  [ "$chart" != "biatec-feature-edge-$stage" ] || chart=biatec-feature-edge
  [ -f "$(values "$stage" "$chart")" ] || { echo "There is no $(values "$stage" "$chart")" >&2; exit 1; }
  [[ " $charts " == *" $chart "* ]] || charts+=" $chart"
done

host() {
  yq '[.ingress.host, .syncIngress.host, .edge.ingress.host] | .[] | select(. != null)' "$(values "$1" "$2")"
}

# Everything that can be wrong is found first, so that it changes nothing.

# Both stages use the same names, so in one namespace they would replace each other.
other=staging
[ "$stage" = production ] || other=production
# One line with "host release" for every host.
# shellcheck disable=SC2016
installed=$(kubectl -n "$namespace" get ingress -o go-template='{{range .items}}{{$release := ""}}{{with .metadata.annotations}}{{with index . "meta.helm.sh/release-name"}}{{$release = .}}{{end}}{{end}}{{range .spec.rules}}{{.host}} {{$release}}{{"\n"}}{{end}}{{end}}')
for host in $(host "$other" biatec-feature) $(host "$other" biatec-feature-website); do
  if grep -q "^$host " <<< "$installed"; then
    echo "The namespace $namespace has the $other installation ($host). Every stage needs its own namespace." >&2
    exit 1
  fi
done

# True if no website uses the address: no DNS record, no server, or an ingress that does not know it.
unused() {
  local code status=0
  code=$(curl -sk -m 10 -o /dev/null -w '%{http_code}' "https://$1/") || status=$?
  case $status in
    0) [ "$code" = 404 ] ;;
    6 | 7 | 35) true ;;
    *) false ;;
  esac
}
# Asks several times, because a live website can have a short problem.
free() {
  local try
  for try in 1 2 3 4; do
    [ "$try" = 1 ] || sleep 5
    unused "$1" || return 1
  done
}
# A second copy with the same address would compete with the one that visitors use.
for chart in $charts; do
  for host in $(host "$stage" "$chart"); do
    owner=$(sed -n "s/^$host //p" <<< "$installed")
    if grep -q "^$host " <<< "$installed"; then
      [ "$owner" = "$chart" ] && continue
      echo "The ingress of $host in $namespace belongs to '${owner:-no Helm release}', not to the release $chart. Remove that installation first." >&2
      exit 1
    fi
    if ! free "$host"; then
      echo "https://$host is in use, but not from the namespace $namespace. Set the variable NAMESPACE to the one of this installation, or remove it first." >&2
      exit 1
    fi
  done
done

# The settings come from main, and an older version refuses the ones that it does not know.
# Without them it does what it always did. CI checks the names with the charts of main.
settings=$(mktemp -d)
trap 'rm -rf "$settings"' EXIT
for chart in $charts; do
  source=$(values "$stage" "$chart")
  # The chart of the edge alone has the settings of the edge at the top.
  if [[ $chart == biatec-feature-edge* ]] && separate_edge; then
    yq '.edge | del(.enabled)' "$source" > "$settings/$chart.source.yaml"
    source=$settings/$chart.source.yaml
  fi
  # Versions up to 0.1.1 have no schema and accept everything.
  if [ ! -f "projects/helm/$(chart_of "$chart")/values.schema.json" ]; then
    cp "$source" "$settings/$chart.yaml"
    continue
  fi
  known=$(jq -c '.properties | keys' "projects/helm/$(chart_of "$chart")/values.schema.json")
  # The settings of the edge are one level deeper, and are refused there just as well.
  edge=$(jq -c '.properties.edge.properties // {} | keys' "projects/helm/$(chart_of "$chart")/values.schema.json")
  yq "pick($known) | with(select(has(\"edge\")); .edge |= pick($edge))" "$source" > "$settings/$chart.yaml"
  ignored=$(known=$known edge=$edge yq '[(keys - (strenv(known) | from_json))[], ((.edge // {} | keys) - (strenv(edge) | from_json) | .[] | "edge." + .)] | join(", ")' "$source")
  [ -z "$ignored" ] || echo "::warning::This version of $chart does not know these settings, so they are left out: $ignored"
done

declare -A images
for chart in $charts; do
  images[$chart]="image.registry=$registry"
  for component in ${components[$(kind_of "$chart")]}; do
    digest=$(docker buildx imagetools inspect "$registry/$component:sha-$commit" --format '{{.Manifest.Digest}}')
    echo "$component $digest"
    gh attestation verify "oci://$registry/$component@$digest" --repo "$repository" --source-digest "$commit" \
      --signer-workflow "$repository/.github/workflows/release.yml" > /dev/null
    images[$chart]+=",image.digests.$component=$digest"
  done
  helm template "$chart" "projects/helm/$(chart_of "$chart")" -n "$namespace" -f "$settings/$chart.yaml" --set "${images[$chart]}" > /dev/null
done

for chart in $order; do
  [ -n "${images[$chart]:-}" ] || continue
  # What the chart expects in the namespace: a database, and secrets. Only what is missing is made.
  case $chart in
    biatec-feature)
      bash scripts/prepare.sh database "$namespace"
      # The instances read the secret when they start. Its version in their settings replaces them
      # when it has changed, also when an earlier deployment stopped in between.
      secret=$(kubectl -n "$namespace" get secret biatec-feature -o jsonpath='{.metadata.resourceVersion}')
      # Added to the list of the stage. With --set it would replace an entry.
      secret=$secret yq -i '.controlPlane.extraEnv += [{"name": "SECRET_VERSION", "value": strenv(secret)}]' "$settings/$chart.yaml"
      ;;
    biatec-feature-edge) bash scripts/prepare.sh edge "$namespace" "$chart" "$stage" ;;
    biatec-feature-edge-*) bash scripts/prepare.sh edge "$namespace" "$chart" "${chart#biatec-feature-edge-}" ;;
  esac
  # --atomic returns to the previous version when the new one does not get ready.
  helm upgrade --install "$chart" "projects/helm/$(chart_of "$chart")" -n "$namespace" \
    -f "$settings/$chart.yaml" --set "${images[$chart]}" --atomic --timeout 5m
  bash scripts/smoke.sh "$chart" "$namespace"
done

# A name that exists only through a wildcard record can be missing while its certificate is
# issued, and resolvers remember that. So nobody asks for the names before the certificates are
# there. Without cert-manager this ends at once, and the checks decide.
sleep 5
kubectl -n "$namespace" wait certificate --all --for=condition=Ready --timeout=10m || true
for chart in $charts; do
  case $chart in
    biatec-feature) bash scripts/smoke.sh public-gui "$namespace" "https://$(host "$stage" "$chart")" ;;
    biatec-feature-edge*) bash scripts/smoke.sh public-edge "$namespace" "https://$(host "$stage" "$chart")" ;;
  esac
done
if [ -n "${images[biatec-feature-website]:-}" ]; then
  bash scripts/smoke.sh public-website "$namespace" "https://$(host "$stage" biatec-feature-website)"
fi
