#!/usr/bin/env bash
# Build the static GitHub Pages site into target/site.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

compiler="${COMPILER:-$root/target/neo-selfhosted.wasm}"
stack="${NEO_STACK:-536870912}"
memory="${NEO_MEMORY:-4294967296}"

if [[ ! -f "$compiler" ]]; then
  echo "build-site: compiler not found: $compiler" >&2
  exit 1
fi

rm -rf target/site
mkdir -p target/site/examples
cp site/index.html site/index.js target/site/
cp site/examples/*.neo target/site/examples/

wasmtime -W "max-memory-size=$memory" -W "max-wasm-stack=$stack" \
  --dir "$root" "$compiler" build src/web_main.neo --target web \
  -o target/site/neo.wasm

if command -v wasm-tools >/dev/null 2>&1; then
  wasm-tools validate target/site/neo.wasm
fi

echo "build-site: wrote target/site"
