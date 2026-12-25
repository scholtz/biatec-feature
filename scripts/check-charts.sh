#!/usr/bin/env bash
# Lints the charts and renders them with the values of both stages.
set -euo pipefail
cd "$(dirname "$0")/.."
for file in deploy/environments/*/biatec-feature-edge-*.yaml; do
  helm lint --strict projects/helm/biatec-feature-edge -f "$file"
  helm template test projects/helm/biatec-feature-edge -f "$file" > /dev/null
done
# The files of two private authorities in one pod.
helm template test projects/helm/biatec-feature -f deploy/environments/staging/biatec-feature.yaml \
  --set ldap.caConfigMap=a,database.caConfigMap=b |
  grep -c -e 'mountPath: /etc/ldap-ca' -e 'mountPath: /etc/database-ca' -e 'configMap: { name: [ab] }' | grep -qx 4
for chart in biatec-feature biatec-feature-edge biatec-feature-website; do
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
