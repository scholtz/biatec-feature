#!/usr/bin/env bash
# smoke.sh <chart> <namespace>                 checks an installed chart through its services
# smoke.sh public-website <namespace> <url>    checks that the address serves this installation
set -euo pipefail
chart=$1 namespace=$2 url=${3:-}
forwards=()
trap 'kill "${forwards[@]}" 2>/dev/null || true' EXIT
forward() { # service port
  kubectl -n "$namespace" port-forward "svc/$1" "$2:80" > /dev/null &
  forwards+=($!)
}
get() { curl -fsSL -m 10 --retry 10 --retry-delay 1 --retry-all-errors "$1"; }
check() { # service port path
  forward "$1" "$2"
  get "http://127.0.0.1:$2$3" > /dev/null
  echo "$1$3 answers"
}
case $chart in
  biatec-feature)
    check biatec-feature-admin-ui 18301 /
    check biatec-feature-admin-ui 18302 /api/v1/auth/methods
    ;;
  biatec-feature-website)
    check biatec-feature-website 18303 /docs
    ;;
  biatec-feature-edge)
    # An unknown key is refused by an edge that has flags.
    forward biatec-feature-edge 18304
    status=$(curl -sS --retry 10 --retry-delay 1 --retry-connrefused -o /dev/null -w '%{http_code}' \
      -X POST -H 'Authorization: Bearer invalid' -H 'Content-Type: application/json' -d '{}' \
      http://127.0.0.1:18304/ofrep/v1/evaluate/flags)
    [ "$status" = 401 ] || { echo "edge answered $status" >&2; exit 1; }
    echo "biatec-feature-edge answers"
    ;;
  public-website)
    # Another installation can own the address. Then this one is ready, but nobody sees it.
    forward biatec-feature-website 18305
    expected=$(get http://127.0.0.1:18305/)
    # A new address first needs its certificate, which takes some minutes.
    end=$((SECONDS + ${PUBLIC_TIMEOUT:-300}))
    while [ "$SECONDS" -lt "$end" ]; do
      if public=$(curl -fsSL -m 10 "$url/" 2>&1); then
        if [ "$public" = "$expected" ]; then
          echo "$url serves this version"
          exit 0
        fi
        problem="it serves another version. Is the website also installed in another namespace or with another name?"
      else
        problem=$public
      fi
      sleep 5
    done
    echo "$url does not serve the version that was just installed in the namespace $namespace: $problem" >&2
    exit 1
    ;;
  *) echo "Unknown chart $chart" >&2; exit 1 ;;
esac
