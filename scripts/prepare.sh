#!/usr/bin/env bash
# prepare.sh database <namespace>                        the database and the secret of the control plane
# prepare.sh edge <namespace> <release> <environment>    the secret of an edge, with a new key
# Makes what our own deployment needs and does not have yet. The password of the database and the
# secret of the OAuth app follow DATABASE_PASSWORD and GITHUB_CLIENT_SECRET, which come from the
# GitHub environment. Nothing else is replaced.
set -euo pipefail
cd "$(dirname "$0")/.."
action=$1 namespace=$2
k() { kubectl -n "$namespace" "$@"; }
# Stops when the cluster does not answer: that must not count as "missing".
exists() {
  local found
  found=$(k get "$1" "$2" --ignore-not-found -o name) || exit 1
  [ -n "$found" ]
}
# The values come from the environment, not from the command line, and are not printed.
create_secret() { # name, then the names of variables
  local name=$1
  shift
  jq -n --arg name "$name" '{apiVersion: "v1", kind: "Secret", metadata: {name: $name},
    stringData: ($ARGS.positional | map({(.): env[.]}) | add)}' --args "$@" | k create -f - > /dev/null
  echo "Created the secret $name"
}
update_secret() { # name, then the name of one variable, only if the value differs
  local current
  current=$(k get secret "$1" -o jsonpath="{.data.$2}" | base64 -d)
  [ "$current" != "${!2}" ] || return 0
  jq -n --arg key "$2" '{stringData: {($key): env[$key]}}' | k patch secret "$1" --patch-file /dev/stdin > /dev/null
  echo "Updated $2 in the secret $1"
}

case $action in
  database)
    # A new password of admin would not fit to old data: it counts only on the first start.
    if exists pvc data-biatec-feature-database-0 && ! exists secret biatec-feature; then
      echo "The database in $namespace has data, but the secret biatec-feature is gone. Restore the secret first, see docs/OPERATIONS.md." >&2
      exit 1
    fi
    # With the secret of the control plane alone, somebody uses a database of their own.
    if ! exists secret biatec-feature || exists secret biatec-feature-database || exists pvc data-biatec-feature-database-0; then
      # Letters and digits only, because it becomes part of an address and of a statement.
      if ! [[ ${DATABASE_PASSWORD:-} =~ ^[A-Za-z0-9]{24,}$ ]]; then
        echo "The secret DATABASE_PASSWORD of the GitHub environment is missing, or not at least 24 letters and digits. Create it with: openssl rand -hex 32" >&2
        exit 1
      fi
      export POSTGRES_PASSWORD=$DATABASE_PASSWORD
      export DATABASE_URL="postgres://feature:$DATABASE_PASSWORD@biatec-feature-database/feature"
      exists secret biatec-feature-database || create_secret biatec-feature-database POSTGRES_PASSWORD
      if ! exists secret biatec-feature; then
        BOOTSTRAP_ADMIN_PASSWORD=$(openssl rand -hex 24)
        export BOOTSTRAP_ADMIN_PASSWORD
        create_secret biatec-feature DATABASE_URL BOOTSTRAP_ADMIN_PASSWORD
      fi
      k apply -f deploy/database.yaml
      k rollout status statefulset/biatec-feature-database --timeout 5m
      # The image sets the password only for an empty volume. First the database, then the
      # secrets: when this stops in between, the next deployment does the rest.
      echo "alter user feature password '$DATABASE_PASSWORD'" |
        k exec -i statefulset/biatec-feature-database -- psql -q -v ON_ERROR_STOP=1 -U feature -d feature
      update_secret biatec-feature-database POSTGRES_PASSWORD
      update_secret biatec-feature DATABASE_URL
    fi
    [ -z "${GITHUB_CLIENT_SECRET:-}" ] || update_secret biatec-feature GITHUB_CLIENT_SECRET
    ;;
  edge)
    release=$3 environment=$4
    if exists secret "$release"; then exit 0; fi
    password=$(k get secret biatec-feature -o jsonpath='{.data.BOOTSTRAP_ADMIN_PASSWORD}' | base64 -d)
    # Not with k: then the signal below would only reach the shell of the function.
    kubectl -n "$namespace" port-forward svc/biatec-feature-admin-ui 18306:80 > /dev/null &
    forward=$!
    trap 'kill "$forward" 2> /dev/null || true' EXIT
    api=http://127.0.0.1:18306/api/v1
    curl -fsS -m 10 --retry 10 --retry-delay 1 --retry-all-errors "$api/auth/methods" > /dev/null
    # The cookie is for HTTPS only, so curl would not send it back by itself.
    cookie=$(password=$password jq -n '{username: "admin", password: env.password, method: "local"}' |
      curl -sS -m 20 -D - -o /dev/null -H 'Content-Type: application/json' -H 'X-Biatec-Client: deploy' -d @- "$api/auth/login" |
      tr -d '\r' | sed -n 's/^[Ss]et-[Cc]ookie: \([^;]*\).*/\1/p' | head -n 1)
    if [ -z "$cookie" ]; then
      echo "Cannot sign in as admin with BOOTSTRAP_ADMIN_PASSWORD. Create an edge key for $environment in the GUI and store it as EDGE_KEY in the secret $release." >&2
      exit 1
    fi
    call() { curl -fsS -m 20 -X POST -H 'Content-Type: application/json' -H 'X-Biatec-Client: deploy' -H @<(echo "Cookie: $cookie") "$@"; }
    trap 'call "$api/auth/logout" > /dev/null || true; kill "$forward" 2> /dev/null || true' EXIT
    EDGE_KEY=$(environment=$environment release=$release jq -n '{environment: env.environment, name: env.release}' |
      call -d @- "$api/edge-keys" |
      jq -er .key)
    export EDGE_KEY
    create_secret "$release" EDGE_KEY
    ;;
  *) echo "Unknown action $action" >&2; exit 1 ;;
esac
