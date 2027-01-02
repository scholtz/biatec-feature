#!/usr/bin/env bash
# Builds the engine as a WebAssembly module and copies it to the places that hold it (docs/ENGINE-WASM.md).
# With --check nothing is copied, and a copy that differs from what the source gives is an error.
#
# The build runs in a pinned image, so that the same source gives the same bytes on every machine.
# Needs Docker. OUT=<directory> also writes the module there.
set -euo pipefail
cd "$(dirname "$0")/.."

image=rust:1.99.1-slim@sha256:f6c4a35d21dbb3c89d7a8d056c193e94fc09037f2b58dd858b09c39a47dd02d7
# Every committed copy of the module.
copies=(
  projects/engine-wasm/module/biatec_engine.wasm
  # Go can only embed files of its own module.
  projects/provider-go/biatec_engine.wasm
)

# A module that is not in the list would never be compared with the source.
unlisted=$(git ls-files '*.wasm' | grep -vxF "$(printf '%s\n' "${copies[@]}")" || true)
if [ -n "$unlisted" ]; then
  echo "not in the list of $0: $unlisted" >&2
  exit 1
fi

out=${OUT:-target/engine-wasm}
mkdir -p "$out"
source=$PWD
target=$(cd "$out" && pwd)
# Git Bash would otherwise change the paths inside the container.
if command -v cygpath > /dev/null; then
  export MSYS_NO_PATHCONV=1
  source=$(cygpath -m "$source")
  target=$(cygpath -m "$target")
fi

docker run --rm --platform linux/amd64 \
  -v "$source:/src:ro" -v "$target:/out" -v biatec-engine-wasm-cargo:/usr/local/cargo/registry \
  -e CARGO_TARGET_DIR=/target -e RUSTFLAGS='-C link-arg=-zstack-size=1048576' -w /src "$image" sh -euc '
    rustup target add wasm32-unknown-unknown
    cargo build --locked --profile wasm --target wasm32-unknown-unknown -p biatec-engine-wasm
    cp /target/wasm32-unknown-unknown/wasm/biatec_engine_wasm.wasm /out/biatec_engine.wasm'

status=0
for copy in "${copies[@]}"; do
  if [ "${1:-}" != --check ]; then
    mkdir -p "$(dirname "$copy")"
    cp "$out/biatec_engine.wasm" "$copy"
  elif ! cmp -s "$out/biatec_engine.wasm" "$copy"; then
    echo "$copy does not match the source: run bash scripts/build-engine-wasm.sh" >&2
    status=1
  fi
done
sha256sum "$out/biatec_engine.wasm"
exit $status
