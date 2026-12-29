#!/usr/bin/env bash
# Enforce the independent verifier boundary.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

fail=0
if grep -R -n -E 'kernel::core|kernel::verify' src/kernel/independent src/elab/recheck_independent.neo; then
  echo "verify-boundary: independent checker references the main kernel" >&2
  fail=1
fi
if (( fail != 0 )); then
  exit 1
fi
echo "verify-boundary: independent checker has no core kernel references"
