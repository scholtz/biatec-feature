#!/bin/sh
# Prints the results of scim2-tester as JSON lines. The caller reads which checks have failed.
# To renew requirements.txt: `uv pip compile --generate-hashes`, for scim2-cli and scim2-tester.
set -e
pip install --quiet --disable-pip-version-check --root-user-action=ignore --require-hashes \
  -r /scim/requirements.txt >&2
scim2 --url "$SCIM_CLI_URL" test --strict --format jsonl || true
