#!/usr/bin/env bash
# Run the seeded differential fuzzer over multiple seeds.
# Usage: scripts/fuzz-sweep.sh [cases-per-seed] [seed ...]
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

cases="${1:-32}"
if (( $# > 0 )); then
  shift
fi
if (( $# == 0 )); then
  seeds=(1 7 23 41)
else
  seeds=("$@")
fi

for seed in "${seeds[@]}"; do
  bash "$root/scripts/fuzz.sh" "$cases" "$seed"
done
