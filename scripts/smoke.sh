#!/usr/bin/env bash
# smoke.sh <namespace of the control plane> <namespace of the edge>
# Checks an installation through its Kubernetes services.
set -euo pipefail
management=$1 edges=$2
forwards=()
trap 'kill "${forwards[@]}" 2>/dev/null || true' EXIT
check() { # service port path
  kubectl -n "$management" port-forward "svc/$1" "$2:80" > /dev/null &
  forwards+=($!)
  curl -fsS --retry 10 --retry-delay 1 --retry-all-errors -o /dev/null "http://127.0.0.1:$2$3"
  echo "$1$3 answers"
}
check biatec-feature-admin-ui 18301 /
check biatec-feature-admin-ui 18302 /api/v1/auth/methods
check biatec-feature-website 18303 /docs
# An unknown key is refused by an edge that has flags.
kubectl -n "$edges" port-forward svc/biatec-feature-edge 18304:80 > /dev/null &
forwards+=($!)
status=$(curl -sS --retry 10 --retry-delay 1 --retry-connrefused -o /dev/null -w '%{http_code}' \
  -X POST -H 'Authorization: Bearer invalid' -H 'Content-Type: application/json' -d '{}' \
  http://127.0.0.1:18304/ofrep/v1/evaluate/flags)
[ "$status" = 401 ] || { echo "edge answered $status" >&2; exit 1; }
echo "biatec-feature-edge answers"
