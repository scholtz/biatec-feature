#!/usr/bin/env bash
# Runs the end-to-end test of the provider against the published images of the control plane and
# the edge: starts them with PostgreSQL in containers of their own, and removes what it started.
# Needs Docker, curl, jq and Go. BIATEC_VERSION chooses the images (default 1.1.0).
set -euo pipefail
cd "$(dirname "$0")/.."

version=${BIATEC_VERSION:-1.1.0}
images=ghcr.io/scholtz/biatec-feature
name=biatec-go-e2e-$$
password=local-only-password

cleanup() {
  status=$?
  if [ "$status" != 0 ]; then
    docker logs --tail 50 "$name-control-plane" || true
    docker logs --tail 50 "$name-edge" || true
  fi
  docker rm -f -v "$name-edge" "$name-control-plane" "$name-database" > /dev/null 2>&1 || true
  docker network rm "$name" > /dev/null 2>&1 || true
}
trap cleanup EXIT

wait_for() {
  for _ in $(seq 1 120); do
    if "$@" > /dev/null 2>&1; then return 0; fi
    sleep 1
  done
  echo "not ready: $*" >&2
  return 1
}
port() { docker port "$1" "$2" | head -n 1 | sed 's/.*://'; }

docker network create "$name" > /dev/null
docker run -d --name "$name-database" --network "$name" --network-alias database \
  -e POSTGRES_PASSWORD=local-only -e POSTGRES_DB=feature postgres:17-alpine > /dev/null
wait_for docker exec "$name-database" pg_isready -U postgres -h 127.0.0.1
docker run -d --name "$name-control-plane" --network "$name" --network-alias control-plane -p 127.0.0.1::8080 \
  -e DATABASE_URL=postgres://postgres:local-only@database/feature \
  -e BOOTSTRAP_ADMIN_PASSWORD=$password -e COOKIE_SECURE=false \
  "$images/control-plane:$version" > /dev/null
api=http://127.0.0.1:$(port "$name-control-plane" 8080)
wait_for curl --noproxy '*' -fsS "$api/api/v1/auth/methods"

cookies=$(mktemp)
call() { curl --noproxy '*' -fsS -b "$cookies" -c "$cookies" -H 'Content-Type: application/json' -H 'X-Biatec-Client: e2e' "$@"; }
call -d "{\"username\":\"admin\",\"password\":\"$password\",\"method\":\"local\"}" "$api/api/v1/auth/login" > /dev/null
edge_key=$(call -d '{"environment":"development","name":"go-e2e"}' "$api/api/v1/edge-keys" | jq -r .key)
rm -f "$cookies"

docker run -d --name "$name-edge" --network "$name" -p 127.0.0.1::8080 -p 127.0.0.1::8013 -p 127.0.0.1::9100 \
  -e UPSTREAM_URL=http://control-plane:9090 -e EDGE_KEY="$edge_key" -e FLAGD_ADDR=0.0.0.0:8013 \
  -e 'CONTEXT_VALUES={"edgeRegion":"local"}' "$images/edge:$version" > /dev/null

export BIATEC_E2E_API=$api
export BIATEC_E2E_PASSWORD=$password
export BIATEC_E2E_HTTP=http://127.0.0.1:$(port "$name-edge" 8080)
export BIATEC_E2E_SYNC=127.0.0.1:$(port "$name-edge" 8013)
wait_for curl --noproxy "*" -fsS "http://127.0.0.1:$(port "$name-edge" 9100)/readyz"
go test -count=1 -v ./e2e
