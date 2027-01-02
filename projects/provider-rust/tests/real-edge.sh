#!/usr/bin/env bash
# real-edge.sh [image]
# Starts the all-in-one image of Biatec Feature with the flagd port, creates a flag and a server
# key, and runs the test against that edge. Needs docker, curl, jq and cargo. Removes the
# container and volume that it creates.
set -euo pipefail
cd "$(dirname "$0")/../../.."
image=${1:-ghcr.io/scholtz/biatec-feature/all-in-one:1.1.0}
name=bf-rust-provider-$$
# Git Bash on Windows would otherwise change the path in volume:/data.
export MSYS_NO_PATHCONV=1
cleanup() {
  status=$?
  [ "$status" = 0 ] || docker logs --tail 60 "$name" 2>&1 | grep -vE '^ +[0-9a-f]{48}$' || true
  docker rm -f "$name" > /dev/null 2>&1 || true
  docker volume rm "$name" > /dev/null 2>&1 || true
}
trap cleanup EXIT
password=rust-provider-test-password
docker run -d --name "$name" -p 127.0.0.1::8080 -p 127.0.0.1::8013 -p 127.0.0.1::8016 -v "$name:/data" \
  -e BOOTSTRAP_ADMIN_PASSWORD="$password" -e FLAGD_ADDR=0.0.0.0:8013 -e FLAGD_REQUIRE_KEY=true \
  "$image" > /dev/null
for _ in $(seq 180); do
  log=$(docker logs "$name" 2>&1)
  if grep -q '^all-in-one: ready' <<< "$log"; then break; fi
  sleep 1
done
port() { docker port "$name" "$1/tcp" | head -n 1; }
gui=http://$(port 8080)
cookie=$(curl -sS -m 20 -D - -H 'Content-Type: application/json' -H 'X-Biatec-Client: smoke' \
  -d "{\"username\":\"admin\",\"password\":\"$password\",\"method\":\"local\"}" "$gui/api/v1/auth/login" |
  tr -d '\r' | sed -n 's/^[Ss]et-[Cc]ookie: \([^;]*\).*/\1/p' | head -n 1)
api() { # method path body
  curl -fsS -m 20 -X "$1" -H 'Content-Type: application/json' -H 'X-Biatec-Client: smoke' -H "Cookie: $cookie" \
    -d "$3" "$gui/api/v1$2"
}
api POST /projects '{"key":"smoke","name":"Smoke"}' > /dev/null
api POST /projects/smoke/flags '{"key":"smoke","type":"boolean"}' > /dev/null
version=$(curl -fsS -m 20 -H 'X-Biatec-Client: smoke' -H "Cookie: $cookie" "$gui/api/v1/projects/smoke/flags/smoke" |
  jq '.environments.development.version')
api PUT "/projects/smoke/flags/smoke/environments/development?version=$version" \
  '{"enabled":true,"fallthrough":{"variant":"on"}}' > /dev/null
key=$(api POST /projects/smoke/sdk-keys '{"environment":"development","kind":"server","name":"smoke"}' | jq -r .key)
# The flag reaches the edge after a moment.
edge=http://$(port 8016)
for _ in $(seq 60); do
  answer=$(curl -sS -m 5 -H "Authorization: Bearer $key" -H 'Content-Type: application/json' \
    -d '{"context":{"targetingKey":"user-1"}}' "$edge/ofrep/v1/evaluate/flags/smoke" || true)
  if [ "$(jq -r .value <<< "$answer" 2> /dev/null)" = true ]; then break; fi
  sleep 1
done
BIATEC_EDGE_ADDRESS=$(port 8013) BIATEC_EDGE_URL=$edge BIATEC_EDGE_KEY=$key \
  cargo test --locked -p biatec-feature-provider --test real_edge -- --ignored
