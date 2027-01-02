#!/usr/bin/env bash
# Lints the charts and renders them with the values of both stages.
set -euo pipefail
cd "$(dirname "$0")/.."
for file in deploy/environments/*/biatec-feature-edge*.yaml; do
  helm lint --strict projects/helm/biatec-feature -f "$file"
  helm template test projects/helm/biatec-feature -f "$file" > /dev/null
done
# Installations of the chart biatec-feature-edge upgrade in place: what cannot be changed of
# their StatefulSet stays as it was.
edge=$(helm template biatec-feature-edge projects/helm/biatec-feature \
  -f deploy/environments/staging/biatec-feature-edge.yaml)
for line in '^  name: biatec-feature-edge$' '^  serviceName: biatec-feature-edge-peers$' \
  '^  selector: { matchLabels: .*"app.kubernetes.io/name":"biatec-feature-edge"'; do
  grep -q "$line" <<< "$edge" || { echo "The edge no longer has: $line" >&2; exit 1; }
done
if helm template test projects/helm/biatec-feature -f deploy/environments/staging/biatec-feature-edge.yaml \
  --set edge.ingress.hots=x > /dev/null 2>&1; then
  echo "biatec-feature accepts an unknown value of the edge" >&2
  exit 1
fi
# Both in one release, with the edge connected to the control plane by itself.
both=$(helm template test projects/helm/biatec-feature --set existingSecret=a,edge.enabled=true,edge.existingSecret=b)
grep -q 'value: "http://test-biatec-feature-control-plane:9090"' <<< "$both"
# Values of an earlier version, as --reuse-values gives them, keep the control plane.
reused=$(helm template test projects/helm/biatec-feature --set existingSecret=a,controlPlane.enabled=null,edge=null)
grep -q '^kind: Deployment$' <<< "$reused"
# Settings of an edge left at the top are not dropped silently.
if helm template test projects/helm/biatec-feature -f deploy/environments/staging/biatec-feature-edge.yaml \
  --set ingress.enabled=true > /dev/null 2>&1; then
  echo "biatec-feature ignores settings that are at the wrong place" >&2
  exit 1
fi
# Redis is off unless a secret with its address is named.
if grep -q REDIS_ <<< "$edge"; then
  echo "The edge uses Redis without being told to" >&2
  exit 1
fi
redis=$(helm template test projects/helm/biatec-feature -f deploy/environments/staging/biatec-feature-edge.yaml \
  --set edge.redis.existingSecret=r,edge.redis.caConfigMap=c,edge.redis.prefix=p)
for line in 'secretKeyRef: { name: r, key: REDIS_URL }' 'name: REDIS_PREFIX, value: "p"' \
  'value: /etc/redis-ca/ca.crt' 'mountPath: /etc/redis-ca' 'configMap: { name: c }'; do
  grep -q "$line" <<< "$redis" || { echo "The edge with Redis lacks: $line" >&2; exit 1; }
done
# Nothing to install is a mistake.
if helm template test projects/helm/biatec-feature --set controlPlane.enabled=false > /dev/null 2>&1; then
  echo "biatec-feature installs nothing without an error" >&2
  exit 1
fi
# The files of two private authorities in one pod.
helm template test projects/helm/biatec-feature -f deploy/environments/staging/biatec-feature.yaml \
  --set ldap.caConfigMap=a,database.caConfigMap=b |
  grep -c -e 'mountPath: /etc/ldap-ca' -e 'mountPath: /etc/database-ca' -e 'configMap: { name: [ab] }' | grep -qx 4
for chart in biatec-feature biatec-feature-website; do
  for stage in staging production; do
    helm lint --strict "projects/helm/$chart" -f "deploy/environments/$stage/$chart.yaml"
    helm template test "projects/helm/$chart" -f "deploy/environments/$stage/$chart.yaml" > /dev/null
  done
  # values.schema.json has to refuse a misspelled value.
  if helm template test "projects/helm/$chart" -f "deploy/environments/staging/$chart.yaml" --set ingress.hots=x > /dev/null 2>&1; then
    echo "$chart accepts an unknown value" >&2
    exit 1
  fi
done
