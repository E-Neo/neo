#!/usr/bin/env bash
# Check the built static site and its browser compiler ABI.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

for file in target/site/index.html target/site/index.js target/site/neo.wasm; do
  if [[ ! -s "$file" ]]; then
    echo "check-site: missing or empty $file" >&2
    exit 1
  fi
done
if command -v wasm-tools >/dev/null 2>&1; then
  wasm-tools validate target/site/neo.wasm
fi
node scripts/site-smoke.js
