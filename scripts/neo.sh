#!/usr/bin/env bash
# Run the self-hosted Neo compiler component under wasmtime.
#
# Usage: scripts/neo.sh [build] <source> [-o <output>]
#
# The compiler defaults to target/neo-selfhosted.wasm; set COMPILER to use a
# downloaded release artifact. The component needs a large wasm stack and a
# preopened directory, so running wasmtime by hand requires the same flags.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
compiler="${COMPILER:-$root/target/neo-selfhosted.wasm}"
stack="${NEO_STACK:-536870912}"
memory="${NEO_MEMORY:-2147483648}"
dir="${NEO_DIR:-.}"

if [[ ! -f "$compiler" ]]; then
  echo "compiler not found: $compiler" >&2
  echo "build one with: SEED=<seed.wasm> scripts/bootstrap.sh" >&2
  exit 1
fi

exec wasmtime \
  -W "max-memory-size=$memory" \
  -W "max-wasm-stack=$stack" \
  --dir "$dir" \
  "$compiler" "$@"
