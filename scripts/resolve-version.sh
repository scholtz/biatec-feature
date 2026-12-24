#!/usr/bin/env bash
# resolve-version.sh [version or commit]
# Prints the full commit of a version (0.2.0, v0.2.0) or of a commit of main (abc1234,
# sha-<commit>). Without an argument: the commit of the last successful deployment to staging.
set -euo pipefail
fail() { echo "$1" >&2; exit 1; }
version=${1:-}
if [ -z "$version" ]; then
  deployments=$(gh api 'repos/{owner}/{repo}/deployments?environment=Stage&per_page=50' --jq '.[] | "\(.id) \(.sha)"')
  while read -r id sha; do
    [ -n "$id" ] || continue
    # The newest status comes first. Replaced deployments are "inactive".
    state=$(gh api "repos/{owner}/{repo}/deployments/$id/statuses" --jq '.[0].state // ""' < /dev/null)
    if [ "$state" = success ]; then version=$sha; break; fi
  done <<< "$deployments"
  [ -n "$version" ] || fail "There is no successful deployment to staging"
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
