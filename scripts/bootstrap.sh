#!/usr/bin/env bash
# Verify the self-hosted compiler from a released seed, using only wasmtime.
#
# The seed is a self-hosted component (for example, a previously released
# `neo-selfhosted.wasm`). It compiles the Stage 1 source tree directly: the
# self-hosted loader expands `mod name;` declarations from `stage1/`.
# The resulting S2 must reproduce itself byte for byte as S3.
#
# Usage: SEED=/path/to/seed.wasm scripts/bootstrap.sh [output.wasm]
#
# Set EXPECT_SHA256 to the published compiler hash to pin the result.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
seed="${SEED:-$root/target/neo-selfhosted.wasm}"
out="${1:-$root/target/neo-selfhosted.wasm}"
stack="${NEO_STACK:-536870912}"
memory="${NEO_MEMORY:-2147483648}"
expect="${EXPECT_SHA256:-}"

if [[ ! -f "$seed" ]]; then
  echo "seed not found: $seed" >&2
  echo "set SEED to a self-hosted compiler component" >&2
  exit 1
fi

mkdir -p "$root/target"
work="$(mktemp -d "$root/target/neo-bootstrap-XXXXXX")"
trap 'rm -rf "$work"' EXIT
cd "$root"

run() {
  wasmtime -W "max-memory-size=$memory" -W "max-wasm-stack=$stack" --dir "$root" "$@"
}

run "$seed" build stage1/driver.neo -o "$work/s2.wasm"
run "$work/s2.wasm" build stage1/driver.neo -o "$work/s3.wasm"

s2="$(sha256sum "$work/s2.wasm" | cut -d' ' -f1)"
s3="$(sha256sum "$work/s3.wasm" | cut -d' ' -f1)"
if [[ "$s2" != "$s3" ]]; then
  echo "fixpoint failed: S2=$s2 S3=$s3" >&2
  exit 1
fi

if [[ -n "$expect" && "$s3" != "$expect" ]]; then
  echo "unexpected compiler hash: S3=$s3 expected=$expect" >&2
  exit 1
fi

if command -v wasm-tools >/dev/null 2>&1; then
  wasm-tools validate "$work/s2.wasm"
fi

mkdir -p "$(dirname "$out")"
cp "$work/s2.wasm" "$out"
echo "self-hosted compiler: $out"
echo "sha256: $s3"
