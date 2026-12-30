#!/usr/bin/env bash
# Enforce the independent verifier boundary.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

fail=0
if ! find src/kernel/independent -type f -name '*.neo' | grep -q .; then
  echo "verify-boundary: independent checker source tree is missing" >&2
  exit 1
fi
while IFS= read -r file; do
  if [[ ! -s "$file" ]]; then
    echo "verify-boundary: empty independent checker module $file" >&2
    fail=1
  fi
done < <(find src/kernel/independent -type f -name '*.neo' | sort)
if grep -R -n -E 'kernel::core|kernel::verify' src/kernel/independent src/elab/recheck_independent.neo; then
  echo "verify-boundary: independent checker references the main kernel" >&2
  fail=1
fi
if grep -n -E 'kernel::core::(apply|check|cases|enums|eval|eval_global|infer|positivity|refine|termination|verify)' \
  src/kernel/bridge.neo src/elab/independent_program.neo >/dev/null; then
  echo "verify-boundary: translator invokes main kernel operations" >&2
  fail=1
fi
if (( fail != 0 )); then
  exit 1
fi
echo "verify-boundary: independent checker has no core kernel references"
