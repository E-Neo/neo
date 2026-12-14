#!/usr/bin/env bash
# Run the self-hosted Neo test suite.
#
# Expects target/neo-selfhosted.wasm to exist (scripts/fixpoint.sh builds it).
# The suite is compiled with the self-hosted compiler under an explicit stack
# and memory envelope, then the generated test program runs under wasmtime's
# defaults so a test binary that only works with raised limits is caught.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

compiler="${COMPILER:-$root/target/neo-selfhosted.wasm}"
stack="${NEO_STACK:-536870912}"
memory="${NEO_MEMORY:-2147483648}"

if [[ ! -f "$compiler" ]]; then
  echo "compiler not found: $compiler" >&2
  echo "build one with: bash scripts/fixpoint.sh" >&2
  exit 1
fi

wasmtime -W "max-memory-size=$memory" -W "max-wasm-stack=$stack" --dir "$root" \
  "$compiler" test -o target/neo-test.wasm
wasmtime target/neo-test.wasm
