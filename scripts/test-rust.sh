#!/usr/bin/env bash
# Builds all Rust tests once and runs the test binaries at the same time.
# With MYSQL_URL or MSSQL_URL, the tests that use a database run again with MySQL or SQL Server.
# Needs DATABASE_URL and the conformance suite (scripts/fetch-conformance.mjs).
set -euo pipefail
cd "$(dirname "$0")/.."
: "${DATABASE_URL:?must point to a PostgreSQL server for tests}"
logs=$(mktemp -d)
cargo test --workspace --no-run --message-format=json-render-diagnostics "$@" > "$logs/build.json"
binaries=$(grep '"profile":{[^}]*"test":true}' "$logs/build.json" |
  sed -n 's/.*"manifest_path":"\([^"]*\)\/Cargo.toml".*"executable":"\([^"]*\)".*/\1\t\2/p')
[ -n "$binaries" ] || { echo "no test binaries found" >&2; exit 1; }
status=0

# Runs these binaries at the same time.
run() {
  local pids=() names=() dir binary name i
  while IFS=$'\t' read -r dir binary; do
    name=$1$(basename "$binary")
    (cd "$dir" && CARGO_MANIFEST_DIR="$dir" timeout 300 "$binary" > "$logs/$name.log" 2>&1) &
    pids+=($!); names+=("$name")
  done
  for i in "${!pids[@]}"; do
    if wait "${pids[$i]}"; then grep '^test result' "$logs/${names[$i]}.log" | sed "s/^/${names[$i]%-*}: /"
    else status=1; echo "--- ${names[$i]} FAILED"; cat "$logs/${names[$i]}.log"; fi
  done
}
run "" <<< "$binaries"
for engine in mysql mssql; do
  url=${engine^^}_URL
  [ -n "${!url:-}" ] || continue
  export DATABASE_URL=${!url}
  run "$engine " <<< "$(grep -E "/(api|storage|$engine)-[0-9a-f]+$" <<< "$binaries")"
done
exit $status
