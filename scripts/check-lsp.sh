#!/usr/bin/env bash
# Check the stdio `neo lsp` server through its JSON-RPC LSP interface.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

compiler="${COMPILER:-$root/target/neo-selfhosted.wasm}"
if [[ ! -f "$compiler" ]]; then
  echo "check-lsp: compiler not found: $compiler" >&2
  echo "build one with: bash scripts/fixpoint.sh" >&2
  exit 1
fi

node scripts/lsp-smoke.js
