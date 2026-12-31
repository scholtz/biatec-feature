#!/usr/bin/env bash
# prepare.sh database <namespace>                        the database and the secret of the control plane
# prepare.sh edge <namespace> <release> <environment>    the secret of an edge, with a new key
# Makes what our own deployment needs and does not have yet. What exists is never replaced, so a
# secret that somebody made by hand, for example for another database, stays.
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

case $action in
  database)
    # New passwords would not fit to old data: neither the one of the database nor the one of admin,
    # which counts only on the first start.
    for secret in biatec-feature biatec-feature-database; do
      if exists pvc data-biatec-feature-database-0 && ! exists secret "$secret"; then
        echo "The database in $namespace has data, but the secret $secret is gone. Restore the secret first, see docs/OPERATIONS.md." >&2
        exit 1
      fi
    done
    if ! exists secret biatec-feature; then
      if ! exists secret biatec-feature-database; then
        POSTGRES_PASSWORD=$(openssl rand -hex 32)
        export POSTGRES_PASSWORD
        create_secret biatec-feature-database POSTGRES_PASSWORD
      fi
      POSTGRES_PASSWORD=$(k get secret biatec-feature-database -o jsonpath='{.data.POSTGRES_PASSWORD}' | base64 -d)
      export DATABASE_URL="postgres://feature:$POSTGRES_PASSWORD@biatec-feature-database/feature"
      BOOTSTRAP_ADMIN_PASSWORD=$(openssl rand -hex 24)
      export BOOTSTRAP_ADMIN_PASSWORD
      create_secret biatec-feature DATABASE_URL BOOTSTRAP_ADMIN_PASSWORD
    fi
    # Without this secret, the control plane uses a database that is not ours to install.
    if exists secret biatec-feature-database; then
      k apply -f deploy/database.yaml
      k rollout status statefulset/biatec-feature-database --timeout 5m
    fi
    current=$(k get secret biatec-feature -o jsonpath='{.data.GITHUB_CLIENT_SECRET}' | base64 -d)
    if [ -n "${GITHUB_CLIENT_SECRET:-}" ] && [ "$GITHUB_CLIENT_SECRET" != "$current" ]; then
      jq -n '{stringData: {GITHUB_CLIENT_SECRET: env.GITHUB_CLIENT_SECRET}}' |
        k patch secret biatec-feature --patch-file /dev/stdin > /dev/null
      echo "Updated GITHUB_CLIENT_SECRET"
      # Running instances have read the old one.
      if exists deployment biatec-feature-control-plane; then
        k rollout restart deployment/biatec-feature-control-plane
      fi
    fi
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
    EDGE_KEY=$(environment=$environment release=$release jq -n '{environment: env.environment, name: env.release}' |
      curl -fsS -m 20 -H 'Content-Type: application/json' -H 'X-Biatec-Client: deploy' -H @<(echo "Cookie: $cookie") -d @- "$api/edge-keys" |
      jq -er .key)
    export EDGE_KEY
    create_secret "$release" EDGE_KEY
    ;;
  *) echo "Unknown action $action" >&2; exit 1 ;;
esac
