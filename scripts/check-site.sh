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

expected="$(
  {
    printf '%s\n' index.html index.js neo.wasm
    (cd site && find examples -type f -name '*.neo')
  } | sort
)"
actual="$(cd target/site && find . -type f | sed 's|^\./||' | sort)"
if [[ "$actual" != "$expected" ]]; then
  echo "check-site: built site file list differs from expected" >&2
  diff -u <(printf '%s\n' "$expected") <(printf '%s\n' "$actual") >&2 || true
  exit 1
fi

if command -v wasm-tools >/dev/null 2>&1; then
  wasm-tools validate target/site/neo.wasm
fi
node scripts/site-smoke.js
node scripts/site-browser-smoke.js
