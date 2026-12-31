#!/usr/bin/env bash
# smoke-all-in-one.sh <image>
# Starts the all-in-one image, signs in, creates a flag, evaluates it over OFREP, and checks that
# a new container on the same volume still has everything. Needs docker, curl and jq. Removes the
# containers and volumes that it creates, their names start with bf-aio-.
set -euo pipefail
image=$1
# Git Bash on Windows would otherwise change the path in volume:/data.
export MSYS_NO_PATHCONV=1
name=bf-aio-smoke-$$
containers=("$name-1" "$name-2" "$name-3") volumes=("$name" "$name-own")
cleanup() {
  status=$?
  if [ "$status" != 0 ]; then
    for c in "${containers[@]}"; do
      echo "--- $c"
      # Without the line of the generated password.
      docker logs --tail 60 "$c" 2>&1 | grep -vE '^ +[0-9a-f]{48}$' || true
    done
  fi
  docker rm -f "${containers[@]}" > /dev/null 2>&1 || true
  docker volume rm "${volumes[@]}" > /dev/null 2>&1 || true
}
trap cleanup EXIT
die() { echo "FAILED: $*" >&2; exit 1; }

# Not through a pipe: grep stops at the first match, and the other side would fail then.
logged() { # container pattern
  local log
  log=$(docker logs "$1" 2>&1)
  grep -qE "$2" <<< "$log"
}

# On any free ports of this computer.
start() { # container volume [options of docker run...]
  local c=$1 volume=$2
  shift 2
  docker run -d --name "$c" -p 127.0.0.1::8080 -p 127.0.0.1::8016 -v "$volume:/data" "$@" "$image" > /dev/null
  for _ in $(seq 180); do
    [ "$(docker inspect -f '{{.State.Running}}' "$c")" = true ] || die "$c has stopped"
    if logged "$c" '^all-in-one: ready'; then break; fi
    sleep 1
  done
  logged "$c" '^all-in-one: ready' || die "$c is not ready"
  gui=http://$(docker port "$c" 8080/tcp | head -n 1)
  ofrep=http://$(docker port "$c" 8016/tcp | head -n 1)
}
sign_in() { # password
  cookie=$(password=$1 jq -n '{username: "admin", password: env.password, method: "local"}' |
    curl -sS -m 20 -D - -H 'Content-Type: application/json' -H 'X-Biatec-Client: smoke' -d @- "$gui/api/v1/auth/login" |
    tr -d '\r' | sed -n 's/^[Ss]et-[Cc]ookie: \([^;]*\).*/\1/p' | head -n 1)
  [ -n "$cookie" ] || die "cannot sign in"
}
api() { # method path [body]
  curl -fsS -m 20 -X "$1" -H 'Content-Type: application/json' -H 'X-Biatec-Client: smoke' -H "Cookie: $cookie" \
    ${3:+-d "$3"} "$gui/api/v1$2"
}
expect() { # value of the flag, waits for the edge to have it
  local answer=
  for _ in $(seq 50); do
    answer=$(curl -sS -m 10 -X POST -H "Authorization: Bearer $sdk_key" -H 'Content-Type: application/json' \
      -d '{"context":{}}' "$ofrep/ofrep/v1/evaluate/flags/smoke" || true)
    if [ "$(jq -r '.value' <<< "$answer" 2> /dev/null)" = "$1" ]; then
      echo "OFREP answers $1"
      return
    fi
    sleep 0.2
  done
  die "OFREP does not answer $1: $answer"
}
serve() { # variant
  local path=/projects/smoke/flags/smoke version
  version=$(api GET "$path" | jq '.environments.development.version')
  api PUT "$path/environments/development?version=$version" "{\"enabled\":true,\"fallthrough\":{\"variant\":\"$1\"}}" > /dev/null
}
stop_cleanly() { # container
  local started=$SECONDS code log
  docker stop "$1" > /dev/null
  code=$(docker inspect -f '{{.State.ExitCode}}' "$1")
  [ "$code" = 0 ] || die "$1 stopped with status $code"
  log=$(docker logs "$1" 2>&1)
  grep -q 'database system is shut down' <<< "$log" || die "the database of $1 was not shut down"
  echo "$1 stopped cleanly in $((SECONDS - started)) s"
}

echo "First start, with a generated password"
start "${containers[0]}" "${volumes[0]}"
password=$(docker logs "${containers[0]}" 2>&1 | grep -E '^ +[0-9a-f]{48}$' | tr -d ' ') || die "no password was printed"
[ "$(wc -l <<< "$password")" = 1 ] || die "the password was printed more than once"
page=$(curl -fsS -m 10 "$gui/")
grep -q '<div id="app"' <<< "$page" || die "no GUI"
sign_in "$password"
api POST /projects '{"key":"smoke","name":"Smoke"}' > /dev/null
api POST /projects/smoke/flags '{"key":"smoke","type":"boolean"}' > /dev/null
serve on
sdk_key=$(api POST /projects/smoke/sdk-keys '{"environment":"development","kind":"server","name":"smoke"}' | jq -r .key)
expect true
users=$(docker exec "${containers[0]}" sh -c 'for p in /proc/[0-9]*; do awk "/^Uid:/ { print \$2 }" $p/status 2>/dev/null; done' | sort -u)
[ "$users" = 999 ] || die "programs run as other users than 999: $users"
for _ in $(seq 60); do
  [ "$(docker inspect -f '{{.State.Health.Status}}' "${containers[0]}")" != healthy ] || break
  sleep 1
done
[ "$(docker inspect -f '{{.State.Health.Status}}' "${containers[0]}")" = healthy ] || die "not healthy"

echo "Restart"
docker restart "${containers[0]}" > /dev/null
# The ports on this computer can be others now.
gui=http://$(docker port "${containers[0]}" 8080/tcp | head -n 1)
ofrep=http://$(docker port "${containers[0]}" 8016/tcp | head -n 1)
for _ in $(seq 120); do
  [ "$(docker logs "${containers[0]}" 2>&1 | grep -c '^all-in-one: ready')" -lt 2 ] || break
  sleep 1
done
sign_in "$password"
expect true
# With an application that keeps an event stream open, as OpenFeature providers in browsers do.
client_key=$(api POST /projects/smoke/sdk-keys '{"environment":"development","kind":"client","name":"smoke"}' | jq -r .key)
stream=$(mktemp)
for _ in $(seq 50); do
  curl -sN -m 60 "$ofrep/ofrep/v1/stream?key=$client_key" > "$stream" &
  sleep 0.5
  if grep -q connected "$stream"; then break; fi
done
grep -q connected "$stream" || die "no event stream"
stop_cleanly "${containers[0]}"
wait
rm -f "$stream"

echo "A new container on the same volume, as after an upgrade of the image"
docker rm "${containers[0]}" > /dev/null
start "${containers[1]}" "${volumes[0]}"
logs=$(docker logs "${containers[1]}" 2>&1)
if grep -qE '^ +[0-9a-f]{48}$|first start|created the key' <<< "$logs"; then die "it was initialised again"; fi
if grep -q 'was not properly shut down' <<< "$logs"; then die "the database had to recover"; fi
sign_in "$password"
[ "$(api GET /projects/smoke/flags/smoke | jq -r .environments.development.config.enabled)" = true ] || die "the flag is gone"
expect true
# A change now reaches the edge, so it does not only serve what it has on disk.
serve off
expect false

echo "A part that ends stops the container"
# By its command line: under emulation, the process has the name of the emulator.
docker exec "${containers[1]}" sh -c 'for p in /proc/[0-9]*; do
  case $(tr "\0" " " 2>/dev/null < $p/cmdline) in *[b]iatec-edge*) kill -KILL ${p#/proc/} ;; esac; done'
code=$(timeout 30 docker wait "${containers[1]}") || die "the container still runs"
[ "$code" = 1 ] || die "status $code instead of 1"
logged "${containers[1]}" 'database system is shut down' || die "the database was not shut down"
echo "the container ended with status 1"

echo "A password from the environment"
start "${containers[2]}" "${volumes[1]}" -e "BOOTSTRAP_ADMIN_PASSWORD= smoke-test-own-password " \
  -e http_proxy=http://127.0.0.1:1 -e HTTPS_PROXY=http://127.0.0.1:1
logs=$(docker logs "${containers[2]}" 2>&1)
if grep -qE 'smoke-test-own-password|shown only now' <<< "$logs"; then die "the password was printed"; fi
sign_in smoke-test-own-password
stop_cleanly "${containers[2]}"
echo "All checks passed"
