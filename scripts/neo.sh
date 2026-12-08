#!/usr/bin/env bash
# Run the self-hosted Neo compiler component under wasmtime.
#
# Usage: scripts/neo.sh [build] <source> [-o <output>]
#
# The compiler defaults to target/neo-selfhosted.wasm; set COMPILER to use a
# downloaded release artifact. The released component runs under wasmtime's
# defaults, so only the preopened directory is passed. Older artifacts can
# still be run by setting NEO_STACK / NEO_MEMORY, which add the matching `-W`
# flags.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
compiler="${COMPILER:-$root/target/neo-selfhosted.wasm}"
dir="${NEO_DIR:-.}"

if [[ ! -f "$compiler" ]]; then
  echo "compiler not found: $compiler" >&2
  echo "build one with: SEED=<seed.wasm> scripts/bootstrap.sh" >&2
  exit 1
fi

extra=()
if [[ -n "${NEO_STACK:-}" ]]; then
  extra+=(-W "max-wasm-stack=$NEO_STACK")
fi
if [[ -n "${NEO_MEMORY:-}" ]]; then
  extra+=(-W "max-memory-size=$NEO_MEMORY")
fi

if [[ ${#extra[@]} -eq 0 ]]; then
  exec wasmtime --dir "$dir" "$compiler" "$@"
else
  exec wasmtime "${extra[@]}" --dir "$dir" "$compiler" "$@"
fi
