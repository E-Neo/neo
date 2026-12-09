#!/usr/bin/env bash
# Verify the self-hosted compiler from a released seed, using only wasmtime.
#
# The seed is a self-hosted component (for example, a previously released
# `neo-selfhosted.wasm`). It compiles the Stage 1 source tree directly: the
# self-hosted loader expands `mod name;` declarations from `stage1/`.
#
# The compiler is iterated until it reproduces itself byte for byte. One round
# is enough when the seed was built from the same source. Extra rounds are
# needed after a codegen change, because the seed still emits the previous
# instruction selection for the new compiler's own body; only the next
# generation contains the new code.
#
# The seed and intermediate compilers run with NEO_STACK / NEO_MEMORY (default
# 512 MiB stack, 2 GiB memory) so an older seed can still build the new
# source. The converged compiler is then re-run with no `-W` flags, which is
# the property a release must keep.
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
max_steps="${NEO_BOOTSTRAP_STEPS:-8}"

if [[ ! -f "$seed" ]]; then
  echo "seed not found: $seed" >&2
  echo "set SEED to a self-hosted compiler component" >&2
  exit 1
fi

cd "$root"
mkdir -p target

# Guest paths must be relative to the preopened directory: the self-hosted
# `file.write` lowers to `descriptor.open-at`, which wasmtime resolves beneath
# the preopen and rejects an absolute path as an escape attempt.
work="$(mktemp -d target/neo-bootstrap-XXXXXX)"
trap 'rm -rf "$work"' EXIT

run() {
  wasmtime -W "max-memory-size=$memory" -W "max-wasm-stack=$stack" --dir "$root" "$@"
}

prev="$seed"
prev_sha="$(sha256sum "$prev" | cut -d' ' -f1)"
stable=""
step=0
while (( step < max_steps )); do
  step=$((step + 1))
  cur="$work/step-$step.wasm"
  echo "bootstrap: step $step"
  run "$prev" build stage1/driver.neo -o "$cur"
  cur_sha="$(sha256sum "$cur" | cut -d' ' -f1)"
  if [[ "$cur_sha" == "$prev_sha" ]]; then
    stable="$cur"
    break
  fi
  prev="$cur"
  prev_sha="$cur_sha"
done

if [[ -z "$stable" ]]; then
  echo "self-hosted compiler did not converge after $max_steps steps" >&2
  echo "last hash: $prev_sha" >&2
  exit 1
fi

if [[ -n "$expect" && "$prev_sha" != "$expect" ]]; then
  echo "unexpected compiler hash: $prev_sha expected=$expect" >&2
  exit 1
fi

if command -v wasm-tools >/dev/null 2>&1; then
  wasm-tools validate "$stable"
fi

# The seed may be an older component that needs a larger stack. The compiler
# it converges to must run under the runtime defaults, so re-run it with no
# `-W` flags and require the same bytes back.
if ! wasmtime --dir "$root" "$stable" build stage1/driver.neo -o "$work/plain.wasm"; then
  echo "the compiler does not run under the default wasmtime limits" >&2
  exit 1
fi
if ! cmp -s "$stable" "$work/plain.wasm"; then
  echo "the compiler does not reproduce itself under the default limits" >&2
  exit 1
fi

mkdir -p "$(dirname "$out")"
cp "$stable" "$out"
echo "self-hosted compiler: $out"
echo "steps: $step"
echo "sha256: $prev_sha"
