#!/usr/bin/env bash
# Measure compiler build, test compilation, test execution, and verification.
#
# Uses the self-hosted compiler seed by default so optimization work can be
# timed without first running a full fixpoint. Override with COMPILER=...
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

compiler="${COMPILER:-$root/target/seed.wasm}"
stack="${NEO_STACK:-536870912}"
memory="${NEO_MEMORY:-4294967296}"

if [[ ! -f "$compiler" ]]; then
  echo "compiler not found: $compiler" >&2
  exit 1
fi

work="target/perf-$$"
mkdir -p target
rm -rf "$work"
mkdir -p "$work"
trap 'rm -rf "$root/$work"' EXIT

now_ms() { date +%s%3N; }

run_timed() {
  local label="$1"
  shift
  local start end status ms
  start="$(now_ms)"
  if "$@" >"$work/perf.log" 2>&1; then
    status=0
  else
    status=$?
  fi
  end="$(now_ms)"
  ms=$((end - start))
  printf '%-24s %d.%03ds\n' "$label" "$((ms / 1000))" "$((ms % 1000))"
  if (( status != 0 )); then
    cat "$work/perf.log" >&2
    return "$status"
  fi
}

run_timed "verify manifest" \
  wasmtime -W "max-memory-size=$memory" -W "max-wasm-stack=$stack" \
  --dir "$root" "$compiler" verify --summary --manifest src/verify_targets.manifest
run_timed "build driver" \
  wasmtime -W "max-memory-size=$memory" -W "max-wasm-stack=$stack" \
  --dir "$root" "$compiler" build src/driver.neo -o "$work/driver.wasm"
run_timed "compile tests" \
  wasmtime -W "max-memory-size=$memory" -W "max-wasm-stack=$stack" \
  --dir "$root" "$compiler" test -o "$work/tests.wasm"
run_timed "run tests" \
  wasmtime "$work/tests.wasm"