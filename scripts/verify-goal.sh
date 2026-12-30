#!/usr/bin/env bash
# Completion gate for the independent verification goal.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

bash scripts/style.sh
bash scripts/verify-boundary.sh

for file in \
  src/kernel/independent/types.neo \
  src/kernel/independent/mod.neo \
  src/kernel/independent/eval.neo \
  src/kernel/independent/eval_global.neo \
  src/kernel/independent/apply.neo \
  src/kernel/independent/env.neo \
  src/kernel/independent/primitives.neo \
  src/kernel/independent/check.neo \
  src/kernel/independent/cases.neo \
  src/kernel/independent/refine.neo \
  src/kernel/independent/enums.neo \
  src/kernel/independent/positivity.neo \
  src/kernel/independent/termination.neo \
  src/kernel/independent/infer/mod.neo \
  src/kernel/independent/infer/convert.neo \
  src/kernel/independent/infer/sort.neo \
  src/kernel/independent/infer/j.neo \
  src/kernel/independent/verify.neo \
  src/elab/recheck_independent.neo \
  src/elab/independent_program.neo \
  src/kernel/bridge.neo
do
  if [[ ! -f "$file" ]]; then
    echo "verify-goal: missing $file" >&2
    exit 1
  fi
done

if ! grep -q "recheck_independent::recheck_with_theorems" src/cli_verify.neo; then
  echo "verify-goal: verify does not invoke independent recheck" >&2
  exit 1
fi
if ! grep -q "recheck::recheck_with_theorems" src/cli_verify.neo; then
  echo "verify-goal: verify does not run differential primary recheck" >&2
  exit 1
fi
if ! grep -q "verify-boundary.sh" scripts/fixpoint.sh; then
  echo "verify-goal: fixpoint does not run boundary guard" >&2
  exit 1
fi

log="$(mktemp)"
trap 'rm -f "$log"' EXIT
bash scripts/test.sh src/tests_main.neo >"$log" 2>&1
for test in \
  check_independent_recheck_accepts_valid_theorem \
  check_independent_recheck_rejects_corrupted_proof \
  check_kernel_fuzz_diff_tm \
  check_kernel_fuzz_diff_val \
  check_kernel_fuzz_prim_u32_diff \
  check_kernel_fuzz_prim_bytes_diff
do
  if ! grep -q "$test ... ok" "$log"; then
    echo "verify-goal: missing passing test $test" >&2
    cat "$log" >&2
    exit 1
  fi
done

echo "verify-goal: running full fixpoint gate"
bash scripts/fixpoint.sh

echo "verify-goal: independent verification gate passed"
