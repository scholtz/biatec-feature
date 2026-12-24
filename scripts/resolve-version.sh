#!/usr/bin/env bash
# resolve-version.sh [version or commit]
# Prints the full commit of a version (0.2.0, v0.2.0) or of a commit of main (abc1234,
# sha-<commit>). Without an argument: the commit of the last successful deployment to
# staging, or exit code 3 if there is none.
# resolve-version.sh --on-staging <commit>    fails if staging never had this commit
set -euo pipefail
fail() { echo "$1" >&2; exit "${2:-1}"; }

# Prints the commit of the last successful deployment to staging. $1: more query parameters.
staging() {
  local deployments id sha states
  deployments=$(gh api "repos/{owner}/{repo}/deployments?environment=Stage&per_page=50${1:-}" --jq '.[] | "\(.id) \(.sha)"') || return 1
  while read -r id sha; do
    [ -n "$id" ] || continue
    # A replaced deployment is "inactive", but still has its older status.
    states=$(gh api "repos/{owner}/{repo}/deployments/$id/statuses" --jq '.[].state' < /dev/null) || return 1
    if grep -qx success <<< "$states"; then echo "$sha"; return; fi
  done <<< "$deployments"
}

if [ "${1:-}" = --on-staging ]; then
  [ -n "$(staging "&sha=$2")" ]
  exit
fi
version=${1:-}
if [ -z "$version" ]; then
  version=$(staging) || fail "The deployments cannot be read"
  [ -n "$version" ] || fail "There is no successful deployment to staging" 3
fi
if [[ $version =~ ^v?([0-9]+\.[0-9]+\.[0-9]+([.-][0-9A-Za-z.-]+)?)$ ]]; then
  name="refs/tags/v${BASH_REMATCH[1]}"
elif [[ $version =~ ^(sha-)?([0-9a-f]{7,40})$ ]]; then
  name=${BASH_REMATCH[2]}
else
  fail "'$version' is not a version such as 0.2.0 or a commit"
fi
commit=$(git rev-parse --verify --quiet "$name^{commit}") || fail "'$version' does not exist"
git merge-base --is-ancestor "$commit" origin/main || fail "'$version' is not on main"
echo "$commit"
