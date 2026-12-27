#!/usr/bin/env bash
# Run tiny proof fixtures through both the Stage 0 Rust checker and the
# self-hosted checker and require matching accept/reject verdicts.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

rust_checker="${RUST_CHECKER:-$root/boot/target/debug/neo}"
compiler="${COMPILER:-$root/target/neo-selfhosted.wasm}"
stack="${NEO_STACK:-536870912}"
memory="${NEO_MEMORY:-4294967296}"

if [[ ! -x "$rust_checker" ]]; then
  echo "Stage 0 checker not found: $rust_checker" >&2
  exit 1
fi
if [[ ! -f "$compiler" ]]; then
  echo "self-hosted compiler not found: $compiler" >&2
  exit 1
fi

work="target/verify-parity-$$"
mkdir -p target
rm -rf "$work"
mkdir -p "$work"
trap 'rm -rf "$root/$work"' EXIT

passed=0
check_case() {
  local path="$1" expected="$2"
  local rust_status=0 sh_status=0
  "$rust_checker" verify "$path" >"$work/rust.log" 2>&1 || rust_status=$?
  wasmtime -W "max-memory-size=$memory" -W "max-wasm-stack=$stack" \
    --dir "$root" "$compiler" verify "$path" >"$work/sh.log" 2>&1 || sh_status=$?
  if [[ "$rust_status" -ne "$expected" || "$sh_status" -ne "$expected" ]]; then
    echo "parity failure: $path (expected $expected, Rust=$rust_status, self-hosted=$sh_status)" >&2
    sed 's/^/  rust: /' "$work/rust.log" >&2
    sed 's/^/  self: /' "$work/sh.log" >&2
    exit 1
  fi
  passed=$((passed + 1))
}

check_case tests/proofs/reflexivity.neo 0
check_case tests/proofs/prop_box.neo 0
check_case tests/proofs/bool_distributivity.neo 0
check_case tests/proofs/succ_refl.neo 0
check_case src/std/mod.neo 0
check_case tests/proofs/bad_refl.neo 1
echo "verify parity: $passed fixtures passed"
