#!/usr/bin/env bash
# Build and verify the self-hosted compiler: S1 -> S2 -> S3.
#
# Stage 1 is built by the native compiler, Stage 1 builds Stage 2, and Stage 2
# builds Stage 3. The fixpoint test requires `sha256(S2) == sha256(S3)` and runs
# the corpus differential. The verified Stage 2 component is installed at the
# path given as the first argument (default: target/neo-selfhosted.wasm).
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
out="${1:-$root/target/neo-selfhosted.wasm}"
artifacts="$(mktemp -d)"
trap 'rm -rf "$artifacts"' EXIT

cd "$root"
NEO_FIXPOINT_OUT="$artifacts" \
  cargo test --offline --test stage1_fixpoint -- --ignored --nocapture

mkdir -p "$(dirname "$out")"
cp "$artifacts/s2.component.wasm" "$out"
echo "self-hosted compiler: $out"
if command -v sha256sum >/dev/null 2>&1; then
  sha256sum "$out"
fi
