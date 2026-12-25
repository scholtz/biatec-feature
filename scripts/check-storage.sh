#!/usr/bin/env bash
# The control plane knows the database only through the interfaces in `src/db`. Statements,
# drivers and names of engines belong into the module of the engine.
set -euo pipefail
cd "$(dirname "$0")/../projects/control-plane/src"
engines='postgres'
statements='"\s*(select|insert into|delete from|update [a-z_]+ set|with [a-z_]+ as|lock table)\b'
status=0
found=$(grep -rnE "\bsqlx\b|(^|[^#])$statements" --include='*.rs' . | grep -vE "^\./db/($engines)/" || true)
found+=$(grep -rniE "\b($engines|mysql|mssql|tiberius)" --include='*.rs' . |
  grep -vE "^\./db/(($engines)/|mod\.rs:)|\.rs:[0-9]+:\s*//" || true)
if [ -n "$found" ]; then
  echo "Database code outside of an engine in src/db:" >&2
  echo "$found" >&2
  status=1
fi
exit $status
