#!/usr/bin/env bash
# Lints the charts and renders them with the values of both stages.
set -euo pipefail
cd "$(dirname "$0")/.."
for chart in biatec-feature biatec-feature-edge biatec-feature-website; do
  for stage in staging production; do
    helm lint --strict "projects/helm/$chart" -f "deploy/environments/$stage/$chart.yaml"
    helm template test "projects/helm/$chart" -f "deploy/environments/$stage/$chart.yaml" > /dev/null
  done
done
