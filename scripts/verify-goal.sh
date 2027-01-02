#!/usr/bin/env bash
# Completion gate for the independent verification goal.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

bash scripts/style.sh
bash scripts/verify-boundary.sh

while IFS= read -r file; do
  if [[ ! -s "$file" ]]; then
    echo "verify-goal: missing or empty $file" >&2
    exit 1
  fi
done < <(find src/kernel/independent -type f -name '*.neo' | sort)
for file in \
  src/elab/recheck_independent.neo \
  src/elab/independent_program.neo \
  src/kernel/bridge.neo \
  src/kernel_checks/parity.neo \
  src/kernel_checks/adversarial.neo
do
  if [[ ! -s "$file" ]]; then
    echo "verify-goal: missing or empty $file" >&2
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
  check_independent_recheck_missing_root_rejects \
  check_independent_recheck_metadata_corruption_matrix \
  check_independent_recheck_non_prop_root_rejects \
  check_independent_recheck_hidden_negative_enum_rejects \
  check_independent_recheck_nonterminating_def_rejects \
  check_generic_constructor_variable_equality \
  check_generic_function_variable_equality \
  check_kernel_fuzz_diff_tm \
  check_kernel_fuzz_diff_val \
  check_kernel_fuzz_prim_u32_diff \
  check_kernel_fuzz_prim_bytes_diff \
  check_kernel_parity_dependent \
  check_kernel_parity_metadata \
  check_kernel_parity_refinement_termination \
  check_kernel_parity_primitives \
  check_kernel_parity_fuzz_sweep \
  check_kernel_adversarial_metadata_parity \
  check_kernel_adversarial_type_family_parity \
  check_kernel_adversarial_prop_elimination_parity
do
  if ! grep -q "$test ... ok" "$log"; then
    echo "verify-goal: missing passing test $test" >&2
    cat "$log" >&2
    exit 1
  fi
done

echo "verify-goal: running full fixpoint gate"
bash scripts/fixpoint.sh

echo "verify-goal: checking the LSP server"
bash scripts/check-lsp.sh

echo "verify-goal: building and checking the browser site"
bash scripts/build-site.sh
bash scripts/check-site.sh

echo "verify-goal: independent verification gate passed"
