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
    # And an installation with a database of its own must not get an empty one from here.
    if ! exists secret biatec-feature &&
      { exists pvc data-biatec-feature-database-0 || exists deployment biatec-feature-control-plane; }; then
      echo "Biatec Feature is installed in $namespace, but its secret biatec-feature is gone. Restore the secret first, see docs/OPERATIONS.md." >&2
      exit 1
    fi
    # Another address in the secret of the control plane is a database that is not ours.
    ours=true url=
    if exists secret biatec-feature; then
      url=$(k get secret biatec-feature -o jsonpath='{.data.DATABASE_URL}' | base64 -d)
      if ! [[ $url =~ [^[:space:]] ]]; then
        echo "The secret biatec-feature in $namespace has no DATABASE_URL. Add it, or delete the secret if nothing is installed yet. See docs/OPERATIONS.md, \"Our own deployment\"." >&2
        exit 1
      fi
      [[ $url == *@biatec-feature-database/* ]] || ours=false
    fi
    if [ "$ours" = true ]; then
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
      # The control plane owns its database and is no superuser. The superuser has no password: it
      # signs in only from inside the pod. First the database, then the secrets: when this stops
      # in between, the next deployment does the rest.
      k exec -i statefulset/biatec-feature-database -- psql -q -v ON_ERROR_STOP=1 -U postgres -d feature << SQL
select 'create role feature login' where not exists (select from pg_roles where rolname = 'feature') \gexec
alter role feature password '$DATABASE_PASSWORD';
alter database feature owner to feature;
alter role postgres password null;
SQL
      update_secret biatec-feature-database POSTGRES_PASSWORD
      if [ "$url" != "$DATABASE_URL" ] && [ -n "$url" ]; then
        update_secret biatec-feature DATABASE_URL
        # Now, and not only with the new version: if that one fails, the instances of the
        # previous one stay, and they have to know the new password.
        if exists deployment biatec-feature-control-plane; then
          k rollout restart deployment/biatec-feature-control-plane
          k rollout status deployment/biatec-feature-control-plane --timeout 5m ||
            echo "::warning::The control plane did not get ready with the new password."
        fi
      fi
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
