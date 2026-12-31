#!/usr/bin/env bash
# Starts PostgreSQL, the control plane, an edge and nginx of the all-in-one image, under tini.
# When one of them ends, all of them stop and the container ends with an error.
# /data holds the database (db), the cache of the edge (edge) and the generated secrets.
set -euo pipefail
umask 077
data=/data db=/data/db secrets=/data/secrets socket=/var/run/postgresql
api=http://127.0.0.1:8081/api/v1
declare -A names=()
postgres_pid='' control_pid='' edge_pid='' nginx_pid=''

log() { echo "all-in-one: $*"; }

alive() { [ -n "$1" ] && kill -0 "$1" 2> /dev/null; }

# Sends the signal and waits. A program that takes longer than the seconds is killed.
stop_process() { # pid signal seconds
  local i
  alive "$1" || return 0
  kill "-$2" "$1" 2> /dev/null || return 0
  for ((i = 0; i < $3 * 10; i++)); do
    alive "$1" || return 0
    sleep 0.1
  done
  log "${names[$1]} did not stop in $3 seconds, killing it"
  kill -KILL "$1" 2> /dev/null || true
  # Quietly: the shell would print the whole command of the program.
  wait "$1" 2> /dev/null || true
}

# The edge first, because it sends its last events to the control plane, the database last.
# `docker stop` kills everything after its timeout, so the programs before the database get about
# 3 seconds. An edge with open event streams would take 8 seconds or more and is killed.
shutdown() { # exit code
  trap '' TERM INT
  stop_process "$nginx_pid" TERM 1
  stop_process "$edge_pid" TERM 1
  stop_process "$control_pid" TERM 1
  # Fast shutdown: ends the connections and writes everything.
  stop_process "$postgres_pid" INT 60
  log "stopped"
  exit "$1"
}
fail() {
  log "$*" >&2
  shutdown 1
}
trap 'shutdown 0' TERM INT

# Waits until the command succeeds. Stops when a program has ended.
wait_for() { # what command...
  local what=$1 pid i
  shift
  for ((i = 0; i < 600; i++)); do
    for pid in "${!names[@]}"; do
      alive "$pid" || fail "${names[$pid]} has ended"
    done
    if "$@" > /dev/null 2>&1; then return 0; fi
    sleep 0.2
  done
  fail "$what is not ready after 2 minutes"
}

[ -w "$data" ] || fail "$data is not writable for the user $(id -u). Use a named volume, or give the directory to this user: chown -R 999:999 <directory>"
# Two containers on one volume would destroy the database.
exec 9> "$data/lock"
flock -n 9 || fail "another container uses this volume"
mkdir -p "$secrets" "$data/edge"
# Left over when the container was killed. The lock above says that nobody else runs.
rm -f "$db/postmaster.pid" "$socket"/.s.PGSQL.*

# The password of the user admin is only needed for the first start, and only the control plane
# may see it.
given_password=${BOOTSTRAP_ADMIN_PASSWORD:-}
unset BOOTSTRAP_ADMIN_PASSWORD

if [ ! -f "$db/PG_VERSION" ]; then
  [ ! -e "$db" ] || fail "$db exists, but is not a database"
  log "first start, creating the database"
  # Under another name until it is complete, so that an interrupted start begins again.
  rm -rf "$db.new"
  # The sorting of PostgreSQL itself: that of the system can change with a newer image.
  initdb -D "$db.new" -U postgres --auth=peer --encoding=UTF8 --locale-provider=builtin --locale=C.UTF-8 > /dev/null
  for statement in 'create role feature login' 'create database feature owner feature'; do
    echo "$statement" | postgres --single -D "$db.new" -c exit_on_error=true postgres > /dev/null
  done
  mv "$db.new" "$db"
fi
[ "$(cat "$db/PG_VERSION")" = "$PG_MAJOR" ] ||
  fail "the database is of PostgreSQL $(cat "$db/PG_VERSION"), this image has $PG_MAJOR. See docs/OPERATIONS.md."

postgres -D "$db" -c listen_addresses= -c unix_socket_directories="$socket" -c unix_socket_permissions=0700 \
  -c hba_file=/etc/all-in-one/pg_hba.conf &
postgres_pid=$! names[$!]=PostgreSQL
# As pg_ctl does. pg_isready would write an error into the log while the database starts.
wait_for "the database" grep -q '^ready' "$db/postmaster.pid"

first=false password=$given_password generated=false
if [ ! -f "$secrets/initialised" ]; then
  first=true
  # A generated password stays in the volume until it has been printed, also when this start
  # does not get that far.
  if [ -f "$secrets/admin-password" ]; then
    password=$(cat "$secrets/admin-password") generated=true
  elif [ -z "$password" ]; then
    password=$(head -c 24 /dev/urandom | od -An -v -tx1 | tr -d ' \n') generated=true
    echo "$password" > "$secrets/admin-password.new"
    mv "$secrets/admin-password.new" "$secrets/admin-password"
  fi
fi

# The control plane creates admin with this password only while there is no local user.
BOOTSTRAP_ADMIN_PASSWORD=$password \
  DATABASE_URL="postgres://feature@localhost/feature?host=$socket" \
  HTTP_ADDR=127.0.0.1:8081 GRPC_ADDR=127.0.0.1:9090 INTERNAL_ADDR=127.0.0.1:9100 \
  COOKIE_SECURE="${COOKIE_SECURE:-false}" \
  PUBLIC_EDGE_URL="${PUBLIC_EDGE_URL:-http://localhost:8016}" \
  biatec-control-plane &
control_pid=$! names[$!]="the control plane"
wait_for "the control plane" curl -fsS -m 5 http://127.0.0.1:9100/readyz
wait_for "the API" curl -fsS -m 5 "$api/auth/methods"

# Creates the key of the edge, as scripts/prepare.sh does for a cluster.
create_edge_key() { # environment
  local cookie key help="Start once with BOOTSTRAP_ADMIN_PASSWORD set to the password of admin, or with EDGE_KEY set to a key from the GUI (Environments)."
  # A sign-in that cannot work would count towards the lock of the account at every restart.
  [ -n "$password" ] || fail "there is no key of the edge yet, and no password to create one. $help"
  # One attempt only: wrong passwords lock the account.
  cookie=$(password=$password jq -n '{username: "admin", password: env.password, method: "local"}' |
    curl -sS -m 20 -D - -o /dev/null -H 'Content-Type: application/json' -H 'X-Biatec-Client: all-in-one' -d @- "$api/auth/login" |
    tr -d '\r' | sed -n 's/^[Ss]et-[Cc]ookie: \([^;]*\).*/\1/p' | head -n 1)
  [ -n "$cookie" ] || fail "cannot sign in as admin to create the key of the edge. $help"
  call() { curl -fsS -m 20 -X POST -H 'Content-Type: application/json' -H 'X-Biatec-Client: all-in-one' -H @<(echo "Cookie: $cookie") "$@"; }
  key=$(environment=$1 jq -n '{environment: env.environment, name: "all-in-one"}' |
    call -d @- "$api/edge-keys" | jq -er .key) || fail "cannot create an edge key for the environment $1"
  call "$api/auth/logout" > /dev/null || true
  echo "$1" > "$secrets/edge-environment"
  echo "$key" > "$secrets/edge-key.new"
  mv "$secrets/edge-key.new" "$secrets/edge-key"
  log "created the key of the edge for the environment $1"
}

edge_key=${EDGE_KEY:-} environment=${EDGE_ENVIRONMENT:-}
if [ -z "$edge_key" ]; then
  if [ ! -f "$secrets/edge-key" ]; then
    create_edge_key "${environment:-development}"
  fi
  stored=$(cat "$secrets/edge-environment")
  [ "${environment:-$stored}" = "$stored" ] ||
    fail "the stored key of the edge is for $stored. For $environment, create a key in the GUI (Environments) and set EDGE_KEY."
  environment=$stored edge_key=$(cat "$secrets/edge-key")
fi

if [ "$first" = true ]; then
  if [ "$generated" = true ]; then
    printf '\n  Sign in as admin with this password. It is shown only now:\n\n      %s\n\n' "$password"
    rm "$secrets/admin-password"
  fi
  touch "$secrets/initialised"
fi
unset password given_password

# PEERS stays empty: there is one edge.
EDGE_KEY=$edge_key EDGE_ENVIRONMENT=$environment PEERS='' \
  UPSTREAM_URL=http://127.0.0.1:9090 DATA_DIR="$data/edge" \
  HTTP_ADDR=0.0.0.0:8016 INTERNAL_ADDR=127.0.0.1:9101 SYNC_ADDR=127.0.0.1:9191 \
  biatec-edge &
edge_pid=$! names[$!]="the edge"
nginx -c /etc/all-in-one/nginx.conf -g 'daemon off;' &
nginx_pid=$! names[$!]=nginx
wait_for "the edge" curl -fsS -m 5 http://127.0.0.1:9101/readyz
wait_for "nginx" curl -fsS -m 5 http://127.0.0.1:8080/healthz
log "ready: the GUI is on port 8080, OFREP on port 8016 (environment ${environment:-of EDGE_KEY})"

ended='' code=0
wait -n -p ended "${!names[@]}" || code=$?
log "${names[${ended:-0}]:-a program} has ended with status $code"
shutdown 1
