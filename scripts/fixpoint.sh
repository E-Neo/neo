#!/usr/bin/env bash
# Verify the self-hosting fixpoint and the corpus differential.
#
# Builds Stage 0 (the Rust bootstrap), uses it to compile Stage 1, asks Stage 1
# to compile the Neo compiler source (S2), and asks S2 to compile the same
# source (S3). S2 and S3 must be byte-identical. The corpus is then compiled by
# Stage 0, S2, and S3: all three must agree on the expected verdict, Stage 0
# must reject for the manifest's stated reason, and S2/S3 must produce
# byte-identical output for accepted programs.
#
# The corpus manifest is `path<TAB>verdict` or `path<TAB>reject<TAB>message`.
# A trailing `ok` line has no message column.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

stack="${NEO_STACK:-536870912}"
memory="${NEO_MEMORY:-4294967296}"
work="target/fixpoint-$$"
mkdir -p target
rm -rf "$work"
mkdir -p "$work"
trap 'rm -rf "$root/$work"' EXIT

failures=0

fail() {
  echo "fixpoint: $*" >&2
  failures=$((failures + 1))
}

run_guest() {
  wasmtime -W "max-memory-size=$memory" -W "max-wasm-stack=$stack" --dir "$root" "$@"
}

# The manifest escapes backslashes (`\\x`) while diagnostics contain one
# backslash (`\x`). Compare after removing backslashes from both sides.
has_message() {
  local expected actual
  expected="$(printf '%s' "$1" | tr -d '\\')"
  actual="$(tr -d '\\' <"$2")"
  [[ "$actual" == *"$expected"* ]]
}

check_clean_log() {
  local label="$1" log="$2"
  if grep -n '[[:blank:]]$' "$log" >/dev/null; then
    fail "$label contains trailing whitespace"
    sed 's/^/  /' "$log" >&2
  fi
}

echo "fixpoint: building Stage 0"
(cd "$root/boot" && cargo build --quiet)
stage0="$root/boot/target/debug/neo"
if [[ ! -x "$stage0" ]]; then
  echo "fixpoint: Stage 0 binary not found at $stage0" >&2
  exit 1
fi

echo "fixpoint: building Stage 1 with the Rust bootstrap"
"$stage0" build src/driver.neo -o target/seed.wasm

echo "fixpoint: Stage 1 -> Stage 2"
if ! run_guest target/seed.wasm build src/driver.neo -o "$work/s2.wasm"; then
  echo "fixpoint: Stage 1 failed to compile the compiler source" >&2
  exit 1
fi

echo "fixpoint: Stage 2 -> Stage 3"
if ! run_guest "$work/s2.wasm" build src/driver.neo -o "$work/s3.wasm"; then
  echo "fixpoint: Stage 2 failed to compile the compiler source" >&2
  exit 1
fi

if ! cmp -s "$work/s2.wasm" "$work/s3.wasm"; then
  echo "fixpoint: S2 and S3 are not byte-identical" >&2
  exit 1
fi

echo "fixpoint: Stage 2 under default wasmtime limits"
if ! wasmtime --dir "$root" "$work/s2.wasm" build src/driver.neo -o "$work/s3.plain.wasm"; then
  echo "fixpoint: Stage 2 does not run under the default limits" >&2
  exit 1
fi
if ! cmp -s "$work/s3.wasm" "$work/s3.plain.wasm"; then
  echo "fixpoint: Stage 2 output differs under the default limits" >&2
  exit 1
fi

if command -v wasm-tools >/dev/null 2>&1; then
  wasm-tools validate "$work/s2.wasm"
  wasm-tools validate "$work/s3.wasm"
fi

echo "fixpoint: CLI diagnostics"
missing_status=0
run_guest "$work/s2.wasm" build "$work/does-not-exist.neo" -o "$work/missing.wasm" \
  >"$work/missing.log" 2>&1 || missing_status=$?
if [[ "$missing_status" -ne 1 ]]; then
  fail "S2 should exit 1 for a missing input, got $missing_status"
fi
if ! has_message "could not read" "$work/missing.log"; then
  fail "S2 did not explain the missing input"
fi

printf 'fn main(): IO[U32] { IO::pure(5u32) }\n' >"$work/hello.neo"
if ! run_guest "$work/s2.wasm" build "$work/hello.neo" -o "$work/hello.wasm" \
  >"$work/hello-build.log" 2>&1; then
  fail "S2 failed to compile the hello program"
  sed 's/^/  /' "$work/hello-build.log" >&2
else
  hello_status=0
  wasmtime "$work/hello.wasm" >"$work/hello-run.log" 2>&1 || hello_status=$?
  if [[ "$hello_status" -ne 5 ]]; then
    fail "hello program exited $hello_status, expected 5"
    sed 's/^/  /' "$work/hello-run.log" >&2
  fi
fi

echo "fixpoint: rich diagnostics"
mkdir -p "$work/diagnostics"
printf 'fn main(): IO[U32] {\n  IO::pure(nope)\n}\n' >"$work/diagnostics/name.neo"
diag_status=0
run_guest "$work/s2.wasm" build "$work/diagnostics/name.neo" -o "$work/diagnostics/name.wasm" \
  >"$work/diagnostics/name.log" 2>&1 || diag_status=$?
if [[ "$diag_status" -ne 1 ]]; then
  fail "S2 rich diagnostic fixture exited $diag_status, expected 1"
fi
if ! has_message 'error: unknown name `nope`' "$work/diagnostics/name.log" \
  || ! has_message "--> $work/diagnostics/name.neo:2:12" "$work/diagnostics/name.log" \
  || ! has_message '2 |   IO::pure(nope)' "$work/diagnostics/name.log" \
  || ! grep -q '^.*| *\^\+$' "$work/diagnostics/name.log"; then
  fail "S2 rich diagnostic output is missing its span rendering"
  sed 's/^/  /' "$work/diagnostics/name.log" >&2
fi
check_clean_log "S2 name diagnostic" "$work/diagnostics/name.log"

printf 'fn dup(): U32 { 0u32 }\nfn dup(): U32 { 1u32 }\nfn main(): IO[U32] { IO::pure(0u32) }\n' \
  >"$work/diagnostics/dup.neo"
diag_status=0
run_guest "$work/s2.wasm" build "$work/diagnostics/dup.neo" -o "$work/diagnostics/dup.wasm" \
  >"$work/diagnostics/dup.log" 2>&1 || diag_status=$?
if [[ "$diag_status" -ne 1 ]] \
  || ! has_message 'error: `dup` is already defined in this module' "$work/diagnostics/dup.log" \
  || ! has_message "--> $work/diagnostics/dup.neo:2:1" "$work/diagnostics/dup.log" \
  || ! has_message '2 | fn dup(): U32 { 1u32 }' "$work/diagnostics/dup.log" \
  || ! has_message '1 | fn dup(): U32 { 0u32 }' "$work/diagnostics/dup.log" \
  || ! has_message 'first defined here' "$work/diagnostics/dup.log" \
  || ! grep -q '^.*| *-* *first defined here$' "$work/diagnostics/dup.log"; then
  fail "S2 duplicate diagnostic is missing its labels"
  sed 's/^/  /' "$work/diagnostics/dup.log" >&2
fi
check_clean_log "S2 duplicate diagnostic" "$work/diagnostics/dup.log"

printf 'fn loop(n: Nat): Nat {\n  loop(\n    n\n  )\n}\nfn main(): IO[U32] { IO::pure(0u32) }\n' \
  >"$work/diagnostics/term.neo"
diag_status=0
run_guest "$work/s2.wasm" build "$work/diagnostics/term.neo" -o "$work/diagnostics/term.wasm" \
  >"$work/diagnostics/term.log" 2>&1 || diag_status=$?
if [[ "$diag_status" -ne 1 ]] \
  || ! has_message 'error: termination check failed in `loop`: recursive call does not decrease' \
    "$work/diagnostics/term.log" \
  || ! has_message "--> $work/diagnostics/term.neo:1:1" "$work/diagnostics/term.log" \
  || ! has_message '1 | fn loop(n: Nat): Nat {' "$work/diagnostics/term.log" \
  || ! has_message '2 |   loop(' "$work/diagnostics/term.log" \
  || ! has_message '3 |     n' "$work/diagnostics/term.log"; then
  fail "S2 termination diagnostic is missing its multiline span"
  sed 's/^/  /' "$work/diagnostics/term.log" >&2
fi
check_clean_log "S2 termination diagnostic" "$work/diagnostics/term.log"

printf 'fn main(): IO[U32] {\n  let x =\n}\n' >"$work/diagnostics/parse.neo"
diag_status=0
run_guest "$work/s2.wasm" build "$work/diagnostics/parse.neo" -o "$work/diagnostics/parse.wasm" \
  >"$work/diagnostics/parse.log" 2>&1 || diag_status=$?
if [[ "$diag_status" -ne 1 ]] \
  || ! has_message 'error: unexpected token' "$work/diagnostics/parse.log" \
  || ! has_message "--> $work/diagnostics/parse.neo:3:1" "$work/diagnostics/parse.log" \
  || ! has_message '3 | }' "$work/diagnostics/parse.log" \
  || ! grep -q '^.*| *\^$' "$work/diagnostics/parse.log"; then
  fail "S2 parse diagnostic is missing its span"
  sed 's/^/  /' "$work/diagnostics/parse.log" >&2
fi
check_clean_log "S2 parse diagnostic" "$work/diagnostics/parse.log"

printf 'fn f(n: Nat): Nat {\n  let x: Nat = 1u32\n  x\n}\nfn main(): IO[U32] { IO::pure(0u32) }\n' \
  >"$work/diagnostics/type.neo"
diag_status=0
run_guest "$work/s2.wasm" build "$work/diagnostics/type.neo" -o "$work/diagnostics/type.wasm" \
  >"$work/diagnostics/type.log" 2>&1 || diag_status=$?
if [[ "$diag_status" -ne 1 ]] \
  || ! has_message 'error: type mismatch' "$work/diagnostics/type.log" \
  || ! has_message "--> $work/diagnostics/type.neo:2:16" "$work/diagnostics/type.log" \
  || ! has_message '2 |   let x: Nat = 1u32' "$work/diagnostics/type.log" \
  || ! has_message 'found `U32`, expected `Nat`' "$work/diagnostics/type.log" \
  || ! grep -q '^.*| *\^\{4\} found `U32`, expected `Nat`$' "$work/diagnostics/type.log"; then
  fail "S2 type diagnostic is missing its span or type labels"
  sed 's/^/  /' "$work/diagnostics/type.log" >&2
fi
check_clean_log "S2 type diagnostic" "$work/diagnostics/type.log"

printf 'struct S { x: U32 }\nfn take(s: S): U32 { s.x }\nfn main(): IO[U32] {\n  let s = S { x: 1u32 }\n  let a = take(s)\n  let b = take(s)\n  IO::pure(a + b)\n}\n' \
  >"$work/diagnostics/own.neo"
diag_status=0
run_guest "$work/s2.wasm" build "$work/diagnostics/own.neo" -o "$work/diagnostics/own.wasm" \
  >"$work/diagnostics/own.log" 2>&1 || diag_status=$?
if [[ "$diag_status" -ne 1 ]] \
  || ! has_message 'error: `s` was moved and cannot be used again' "$work/diagnostics/own.log" \
  || ! has_message "--> $work/diagnostics/own.neo:6:16" "$work/diagnostics/own.log" \
  || ! has_message '6 |   let b = take(s)' "$work/diagnostics/own.log" \
  || ! grep -q '^.*| *\^$' "$work/diagnostics/own.log"; then
  fail "S2 ownership diagnostic is missing its span"
  sed 's/^/  /' "$work/diagnostics/own.log" >&2
fi
check_clean_log "S2 ownership diagnostic" "$work/diagnostics/own.log"

printf 'enum Bad { Mk(f: fn(Bad) -> Nat) }\nfn main(): IO[U32] { IO::pure(0u32) }\n' \
  >"$work/diagnostics/pos.neo"
diag_status=0
run_guest "$work/s2.wasm" build "$work/diagnostics/pos.neo" -o "$work/diagnostics/pos.wasm" \
  >"$work/diagnostics/pos.log" 2>&1 || diag_status=$?
if [[ "$diag_status" -ne 1 ]] \
  || ! has_message "--> $work/diagnostics/pos.neo:1:1" "$work/diagnostics/pos.log" \
  || ! has_message '1 | enum Bad { Mk(f: fn(Bad) -> Nat) }' "$work/diagnostics/pos.log" \
  || ! grep -q '^.*| *\^\{34\}$' "$work/diagnostics/pos.log"; then
  fail "S2 enum diagnostic is missing its declaration span"
  sed 's/^/  /' "$work/diagnostics/pos.log" >&2
fi
check_clean_log "S2 enum diagnostic" "$work/diagnostics/pos.log"

echo "fixpoint: loader diagnostics"
loader_work="$work/loader"
mkdir -p "$loader_work/missing" "$loader_work/ambig/m" "$loader_work/cycle" \
  "$loader_work/childparse" "$loader_work/after" "$loader_work/comments" \
  "$loader_work/crlf" "$loader_work/flat/m" "$loader_work/nested/m"
printf 'mod nope;\nfn main(): IO[U32] { IO::pure(0u32) }\n' \
  >"$loader_work/missing/main.neo"
printf 'mod m;\nfn main(): IO[U32] { IO::pure(0u32) }\n' \
  >"$loader_work/ambig/main.neo"
printf 'pub fn a(): U32 { 1u32 }\n' >"$loader_work/ambig/m.neo"
printf 'pub fn a(): U32 { 2u32 }\n' >"$loader_work/ambig/m/mod.neo"
printf 'mod a;\nfn main(): IO[U32] { IO::pure(0u32) }\n' \
  >"$loader_work/cycle/a.neo"
printf 'mod bad;\nfn main(): IO[U32] { IO::pure(0u32) }\n' \
  >"$loader_work/childparse/main.neo"
printf 'fn bad(): U32 {\n  let x =\n}\n' >"$loader_work/childparse/bad.neo"
printf 'mod child;\nfn main(): IO[U32] {\n  let x = 1u32\n  let y = 2u32\n  )\n}\n' \
  >"$loader_work/after/main.neo"
printf 'pub fn f(): U32 { 1u32 }\n' >"$loader_work/after/child.neo"
printf 'pub mod m; // trailing comment\nfn main(): IO[U32] { IO::pure(m::value()) }\n' \
  >"$loader_work/comments/main.neo"
printf 'pub fn value(): U32 { 3u32 }\n' >"$loader_work/comments/m.neo"
printf 'mod m;\r\nfn main(): IO[U32] { IO::pure(0u32) }\r\n' \
  >"$loader_work/crlf/main.neo"
printf 'pub fn value(): U32 { 4u32 }\n' >"$loader_work/crlf/m.neo"
printf 'mod m;\nfn main(): IO[U32] { IO::pure(m::value()) }\n' \
  >"$loader_work/flat/main.neo"
printf 'mod child;\npub fn value(): U32 { child::v() }\n' >"$loader_work/flat/m.neo"
printf 'pub fn v(): U32 { 9u32 }\n' >"$loader_work/flat/m/child.neo"
printf 'mod m;\nfn main(): IO[U32] { IO::pure(m::value()) }\n' \
  >"$loader_work/nested/main.neo"
printf 'pub fn value(): U32 { 7u32 }\n' >"$loader_work/nested/m/mod.neo"

run_loader_status() {
  local stage="$1" file="$2" log="$3" status=0
  if [[ "$stage" == "s0" ]]; then
    "$stage0" build "$file" -o "$loader_work/out.wasm" >"$log" 2>&1 || status=$?
  else
    run_guest "$work/s2.wasm" build "$file" -o "$loader_work/out.wasm" >"$log" 2>&1 || status=$?
  fi
  return "$status"
}

status=0
run_loader_status s0 "$loader_work/missing/main.neo" "$loader_work/missing.s0.log" || status=$?
if [[ "$status" -ne 1 ]] || ! has_message 'cannot find module `nope`' "$loader_work/missing.s0.log"; then
  fail "Stage 0 missing module diagnostic changed"
  sed 's/^/  /' "$loader_work/missing.s0.log" >&2
fi
status=0
run_loader_status s2 "$loader_work/missing/main.neo" "$loader_work/missing.s2.log" || status=$?
if [[ "$status" -ne 1 ]] \
  || ! has_message 'error: cannot find module `nope`' "$loader_work/missing.s2.log" \
  || ! has_message "--> $loader_work/missing/main.neo:1:1" "$loader_work/missing.s2.log" \
  || ! has_message '1 | mod nope;' "$loader_work/missing.s2.log" \
  || ! grep -q '^.*| *\^\{9\}$' "$loader_work/missing.s2.log"; then
  fail "S2 missing module diagnostic is wrong"
  sed 's/^/  /' "$loader_work/missing.s2.log" >&2
fi
check_clean_log "S2 missing module diagnostic" "$loader_work/missing.s2.log"

status=0
run_loader_status s2 "$loader_work/ambig/main.neo" "$loader_work/ambig.s2.log" || status=$?
if [[ "$status" -ne 1 ]] || ! has_message 'module `m` is ambiguous' "$loader_work/ambig.s2.log" \
  || ! has_message 'm.neo' "$loader_work/ambig.s2.log" \
  || ! has_message 'm/mod.neo' "$loader_work/ambig.s2.log" \
  || ! has_message "--> $loader_work/ambig/main.neo:1:1" "$loader_work/ambig.s2.log" \
  || ! has_message '1 | mod m;' "$loader_work/ambig.s2.log"; then
  fail "S2 ambiguous module diagnostic is wrong"
  sed 's/^/  /' "$loader_work/ambig.s2.log" >&2
fi
check_clean_log "S2 ambiguous module diagnostic" "$loader_work/ambig.s2.log"

status=0
run_loader_status s2 "$loader_work/cycle/a.neo" "$loader_work/cycle.s2.log" || status=$?
if [[ "$status" -ne 1 ]] || ! has_message 'cyclic module files:' "$loader_work/cycle.s2.log" \
  || ! has_message 'a.neo ->' "$loader_work/cycle.s2.log" \
  || ! has_message '1 | mod a;' "$loader_work/cycle.s2.log"; then
  fail "S2 cyclic module diagnostic is wrong"
  sed 's/^/  /' "$loader_work/cycle.s2.log" >&2
fi
check_clean_log "S2 cyclic module diagnostic" "$loader_work/cycle.s2.log"

status=0
run_loader_status s2 "$loader_work/childparse/main.neo" "$loader_work/childparse.s2.log" || status=$?
if [[ "$status" -ne 1 ]] || ! has_message 'bad.neo:3:1' "$loader_work/childparse.s2.log" \
  || ! has_message '3 | }' "$loader_work/childparse.s2.log"; then
  fail "S2 child module parse diagnostic is wrong"
  sed 's/^/  /' "$loader_work/childparse.s2.log" >&2
fi
check_clean_log "S2 child module parse diagnostic" "$loader_work/childparse.s2.log"

status=0
run_loader_status s2 "$loader_work/after/main.neo" "$loader_work/after.s2.log" || status=$?
if [[ "$status" -ne 1 ]] || ! has_message 'main.neo:5:3' "$loader_work/after.s2.log" \
  || ! has_message '5 |   )' "$loader_work/after.s2.log" \
  || has_message 'child.neo' "$loader_work/after.s2.log"; then
  fail "S2 parent file position was not restored after a module"
  sed 's/^/  /' "$loader_work/after.s2.log" >&2
fi
check_clean_log "S2 restored parent diagnostic" "$loader_work/after.s2.log"

for case_name in comments crlf flat nested; do
  for stage in s0 s2; do
    status=0
    run_loader_status "$stage" "$loader_work/$case_name/main.neo" \
      "$loader_work/$case_name.$stage.log" || status=$?
    if [[ "$status" -ne 0 ]]; then
      fail "$stage failed loader fixture '$case_name' (status $status)"
      sed 's/^/  /' "$loader_work/$case_name.$stage.log" >&2
    fi
  done
done

echo "fixpoint: cfg and verification modes"
cfg_work="$work/cfg"
mkdir -p "$cfg_work"
printf '#[cfg(test)]\nmod missing_tests;\n#[cfg(theorem)]\nmod proof;\nfn main(): IO[U32] { IO::pure(1u32) }\n' \
  >"$cfg_work/main.neo"
printf 'fn ident(x: U32): U32 { x }\n#[theorem]\nfn goal(): ident(0u32) = 0u32 { Refl }\n' >"$cfg_work/proof.neo"
run_guest "$work/s2.wasm" build "$cfg_work/main.neo" -o "$cfg_work/out.wasm" \
  >"$cfg_work/build.log" 2>&1 || {
  fail "normal build should skip cfg(test) and cfg(theorem) modules"
  sed 's/^/  /' "$cfg_work/build.log" >&2
}
run_guest "$work/s2.wasm" verify "$cfg_work/main.neo" \
  >"$cfg_work/verify.log" 2>&1 || {
  fail "neo verify failed on a valid theorem module"
  sed 's/^/  /' "$cfg_work/verify.log" >&2
}
run_guest "$work/s2.wasm" verify --summary "$cfg_work/main.neo" \
  >"$cfg_work/verify-summary.log" 2>&1 || {
  fail "neo verify --summary failed on a valid theorem module"
  sed 's/^/  /' "$cfg_work/verify-summary.log" >&2
}
if ! grep -q '^verify summary: 1 theorem module(s), 1 theorem(s), 1 proof helper(s)$' \
  "$cfg_work/verify-summary.log"; then
  fail "neo verify --summary reported wrong counts"
  sed 's/^/  /' "$cfg_work/verify-summary.log" >&2
fi
run_guest "$work/s2.wasm" verify --summary --manifest src/verify_targets.manifest \
  >"$cfg_work/verify-source.log" 2>&1 || {
  fail "neo verify failed on the compiler verification target manifest"
  sed 's/^/  /' "$cfg_work/verify-source.log" >&2
}
if ! grep -q '^verify summary: 5 theorem module(s), 144 theorem(s), 49 proof helper(s)$' \
  "$cfg_work/verify-source.log"; then
  fail "compiler verification manifest reported unexpected summary"
  sed 's/^/  /' "$cfg_work/verify-source.log" >&2
fi
printf 'bogus logic src/logic/mod.neo\n' >"$cfg_work/bad-manifest.manifest"
status=0
run_guest "$work/s2.wasm" verify --manifest "$cfg_work/bad-manifest.manifest" \
  >"$cfg_work/bad-manifest.log" 2>&1 || status=$?
if [[ "$status" -ne 1 ]] \
  || ! has_message 'invalid verification manifest: line 1: expected `module` or `theorem` target' \
    "$cfg_work/bad-manifest.log"; then
  fail "neo verify should reject a malformed manifest line"
  sed 's/^/  /' "$cfg_work/bad-manifest.log" >&2
fi
check_clean_log "malformed manifest diagnostic" "$cfg_work/bad-manifest.log"
printf 'module a one.neo\nmodule a two.neo\n' >"$cfg_work/dup-manifest.manifest"
status=0
run_guest "$work/s2.wasm" verify --manifest "$cfg_work/dup-manifest.manifest" \
  >"$cfg_work/dup-manifest.log" 2>&1 || status=$?
if [[ "$status" -ne 1 ]] \
  || ! has_message 'invalid verification manifest: line 2: duplicate module target `a`' \
    "$cfg_work/dup-manifest.log"; then
  fail "neo verify should reject duplicate manifest module targets"
  sed 's/^/  /' "$cfg_work/dup-manifest.log" >&2
fi
check_clean_log "duplicate manifest diagnostic" "$cfg_work/dup-manifest.log"
printf '# no targets\n' >"$cfg_work/empty-manifest.manifest"
status=0
run_guest "$work/s2.wasm" verify --manifest "$cfg_work/empty-manifest.manifest" \
  >"$cfg_work/empty-manifest.log" 2>&1 || status=$?
if [[ "$status" -ne 1 ]] \
  || ! has_message 'verification manifest has no targets' "$cfg_work/empty-manifest.log"; then
  fail "neo verify should reject an empty verification manifest"
  sed 's/^/  /' "$cfg_work/empty-manifest.log" >&2
fi
check_clean_log "empty manifest diagnostic" "$cfg_work/empty-manifest.log"
rm -f "$cfg_work/proof.neo"
run_guest "$work/s2.wasm" build "$cfg_work/main.neo" -o "$cfg_work/out.wasm" \
  >"$cfg_work/build-missing.log" 2>&1 || {
  fail "normal build should ignore a missing cfg(theorem) module file"
  sed 's/^/  /' "$cfg_work/build-missing.log" >&2
}
verify_missing_status=0
run_guest "$work/s2.wasm" verify "$cfg_work/main.neo" \
  >"$cfg_work/verify-missing.log" 2>&1 || verify_missing_status=$?
if [[ "$verify_missing_status" -ne 1 ]] \
  || ! has_message 'cannot find module `proof`' "$cfg_work/verify-missing.log"; then
  fail "neo verify should reject a missing cfg(theorem) module"
  sed 's/^/  /' "$cfg_work/verify-missing.log" >&2
fi
cat >"$cfg_work/proof-lint.neo" <<'NEO'
#[cfg(theorem)]
mod theorems {
  #[theorem]
  fn goal(x: U32): x = x { Refl }

  #[theorem]
  fn goal_again(y: U32): y = y { Refl }

  fn dead_helper(y: U32): y = y { Refl }

  #[theorem]
  fn unused_arg(x: U32): 0u32 = 0u32 { Refl }
}
NEO
proof_lint_status=0
run_guest "$work/s2.wasm" lint "$cfg_work/proof-lint.neo" \
  >"$cfg_work/proof-lint.out" 2>"$cfg_work/proof-lint.err" || proof_lint_status=$?
if [[ "$proof_lint_status" -ne 1 ]] \
  || ! has_message 'warning: unused-proof:' "$cfg_work/proof-lint.err" \
  || ! has_message 'warning: unused-theorem-parameter:' "$cfg_work/proof-lint.err" \
  || ! has_message 'warning: duplicate-theorem:' "$cfg_work/proof-lint.err" \
  || ! has_message 'warning: trivial-theorem:' "$cfg_work/proof-lint.err"; then
  fail "neo lint did not report dead, duplicate, trivial, or unused proof checks"
  sed 's/^/  /' "$cfg_work/proof-lint.err" >&2
fi
verify_lint_status=0
run_guest "$work/s2.wasm" verify "$cfg_work/proof-lint.neo" \
  >"$cfg_work/verify-proof-lint.out" 2>"$cfg_work/verify-proof-lint.err" \
  || verify_lint_status=$?
if [[ "$verify_lint_status" -ne 0 ]] \
  || grep -q 'warning:' "$cfg_work/verify-proof-lint.err"; then
  fail "neo verify should check proofs without running proof lint"
  sed 's/^/  /' "$cfg_work/verify-proof-lint.err" >&2
fi
mkdir -p "$cfg_work/standalone"
cat >"$cfg_work/standalone/theorems.neo" <<'NEO'
fn dead_helper(y: U32): y = y { Refl }

#[theorem]
fn goal(x: U32): x = x { Refl }
NEO
standalone_status=0
run_guest "$work/s2.wasm" lint "$cfg_work/standalone/theorems.neo" \
  >"$cfg_work/standalone.out" 2>"$cfg_work/standalone.err" || standalone_status=$?
if [[ "$standalone_status" -ne 1 ]] \
  || ! has_message 'warning: unused-proof:' "$cfg_work/standalone.err"; then
  fail "neo lint did not treat a standalone theorems.neo file as proof context"
  sed 's/^/  /' "$cfg_work/standalone.err" >&2
fi

printf '#[cfg(theorem)]\nmod bad {\n  fn broken( {\n}\n' >"$cfg_work/bad.neo"
lint_cfg_status=0
run_guest "$work/s2.wasm" lint "$cfg_work/bad.neo" \
  >"$cfg_work/lint-bad.log" 2>&1 || lint_cfg_status=$?
if [[ "$lint_cfg_status" -ne 1 ]]; then
  fail "neo lint should parse cfg(theorem) modules"
  sed 's/^/  /' "$cfg_work/lint-bad.log" >&2
fi

echo "fixpoint: trait resolution"
trait_work="$work/traits"
mkdir -p "$trait_work"
cat >"$trait_work/ok.neo" <<'NEO'
trait Eq[T: Type] {
    fn eq(a: T, b: T): Bool
}

impl Eq[U32] {
    pub fn eq(a: U32, b: U32): Bool { a == b }
}

fn same[T: Eq](a: T, b: T): Bool { a.eq(b) }

fn main(): IO[U32] {
    if same(3u32, 3u32) { IO::pure(7u32) } else { IO::pure(0u32) }
}
NEO
if ! run_guest "$work/s2.wasm" build "$trait_work/ok.neo" -o "$trait_work/ok.wasm" \
  >"$trait_work/ok-build.log" 2>&1; then
  fail "S2 failed to compile the trait fixture"
  sed 's/^/  /' "$trait_work/ok-build.log" >&2
else
  trait_status=0
  wasmtime "$trait_work/ok.wasm" >"$trait_work/ok-run.log" 2>&1 || trait_status=$?
  if [[ "$trait_status" -ne 7 ]]; then
    fail "trait fixture exited $trait_status, expected 7"
    sed 's/^/  /' "$trait_work/ok-run.log" >&2
  fi
fi
cat >"$trait_work/missing.neo" <<'NEO'
trait Eq[T: Type] {
    fn eq(a: T, b: T): Bool
}

fn same[T: Eq](a: T, b: T): Bool { a.eq(b) }

fn main(): IO[U32] {
    if same(3u32, 3u32) { IO::pure(7u32) } else { IO::pure(0u32) }
}
NEO
trait_status=0
run_guest "$work/s2.wasm" build "$trait_work/missing.neo" -o "$trait_work/missing.wasm" \
  >"$trait_work/missing.log" 2>&1 || trait_status=$?
if [[ "$trait_status" -ne 1 ]] \
  || ! has_message 'no implementation of trait `Eq` for `U32`' "$trait_work/missing.log" \
  || ! has_message "--> $trait_work/missing.neo:8:" "$trait_work/missing.log"; then
  fail "S2 did not report a missing trait implementation"
  sed 's/^/  /' "$trait_work/missing.log" >&2
fi
check_clean_log "S2 trait diagnostic" "$trait_work/missing.log"
cat >"$trait_work/duplicate.neo" <<'NEO'
trait Eq[T: Type] {
    fn eq(a: T, b: T): Bool
}

impl Eq[U32] {
    pub fn eq(a: U32, b: U32): Bool { a == b }
}

impl Eq[U32] {
    pub fn eq(a: U32, b: U32): Bool { True }
}

fn main(): IO[U32] { IO::pure(0u32) }
NEO
trait_status=0
run_guest "$work/s2.wasm" build "$trait_work/duplicate.neo" -o "$trait_work/duplicate.wasm" \
  >"$trait_work/duplicate.log" 2>&1 || trait_status=$?
if [[ "$trait_status" -ne 1 ]] \
  || ! has_message 'duplicate implementation of trait `Eq` for `U32`' "$trait_work/duplicate.log"; then
  fail "S2 did not report a duplicate trait implementation"
  sed 's/^/  /' "$trait_work/duplicate.log" >&2
fi
check_clean_log "S2 duplicate trait diagnostic" "$trait_work/duplicate.log"

echo "fixpoint: formatter and linter"
fmt_root="$work/fmt-root"
mkdir -p "$fmt_root"
cp -a src "$fmt_root/src"
fmt_status=0
run_guest "$work/s2.wasm" fmt "$fmt_root/src" \
  >"$work/fmt-corpus.log" 2>&1 || fmt_status=$?
if [[ "$fmt_status" -ne 0 ]]; then
  fail "S2 failed to format the compiler source"
  sed 's/^/  /' "$work/fmt-corpus.log" >&2
else
  check_status=0
  run_guest "$work/s2.wasm" fmt --check "$fmt_root/src" \
    >"$work/fmt-check.log" 2>&1 || check_status=$?
  if [[ "$check_status" -ne 0 ]]; then
    fail "formatted source is not idempotent"
    sed 's/^/  /' "$work/fmt-check.log" >&2
  fi
  while IFS= read -r file; do
    lines="$(wc -l <"$file")"
    if (( lines > 1000 )); then
      fail "formatted $file has $lines lines (limit 1000)"
    fi
  done < <(find "$fmt_root/src" -type f -name '*.neo' | sort)

  if ! run_guest "$work/s2.wasm" build "$fmt_root/src/driver.neo" \
    -o "$work/fmt-driver.wasm" >"$work/fmt-build.log" 2>&1; then
    fail "S2 failed to compile the formatted compiler source"
    sed 's/^/  /' "$work/fmt-build.log" >&2
  fi
  test_build_status=0
  run_guest "$work/s2.wasm" test "$fmt_root" \
    -o "$work/fmt-tests.wasm" >"$work/fmt-test-build.log" 2>&1 || test_build_status=$?
  if [[ "$test_build_status" -ne 0 ]]; then
    fail "S2 failed to compile the formatted test suite"
    sed 's/^/  /' "$work/fmt-test-build.log" >&2
  else
    test_run_status=0
    wasmtime "$work/fmt-tests.wasm" >"$work/fmt-test-run.log" 2>&1 || test_run_status=$?
    if [[ "$test_run_status" -ne 0 ]]; then
      fail "the formatted test suite failed"
      sed 's/^/  /' "$work/fmt-test-run.log" >&2
    fi
  fi

  before_hash="$(find "$fmt_root/src" -type f -name '*.neo' \
    -exec sha256sum {} + | sort | sha256sum)"
  lint_status=0
  run_guest "$work/s2.wasm" lint "$fmt_root/src" \
    >"$work/lint-corpus.out" 2>"$work/lint-corpus.err" || lint_status=$?
  after_hash="$(find "$fmt_root/src" -type f -name '*.neo' \
    -exec sha256sum {} + | sort | sha256sum)"
  if [[ "$lint_status" -ne 1 ]]; then
    fail "S2 lint exited with status $lint_status on the compiler source, expected 1"
  fi
  if [[ "$before_hash" != "$after_hash" ]]; then
    fail "lint modified files during the whole-source run"
  fi
  while IFS= read -r line; do
    [[ -z "$line" ]] && continue
    if [[ "$line" == warning:\ nested-else-if:* || "$line" == warning:\ redundant-block:* || "$line" == warning:\ unused-proof:* || "$line" == warning:\ unused-theorem-parameter:* ]] \
      || [[ "$line" == error:* ]] \
      || [[ "$line" == *" --> "* ]] \
      || [[ "$line" =~ ^[[:space:]]*[0-9]*[[:space:]]*\| ]] \
      || [[ "$line" =~ ^[[:space:]]*=\ note: ]]; then
      continue
    fi
    fail "unexpected lint output: $line"
    break
  done <"$work/lint-corpus.err"
  if ! grep -q "bytes_literal_non_ascii.neo" "$work/lint-corpus.err" \
    || ! grep -q "invalid escape sequence" "$work/lint-corpus.err"; then
    fail "lint did not report the parse error in a rejected corpus file"
  fi
  check_clean_log "lint corpus output" "$work/lint-corpus.err"

  clean_root="$work/clean-src"
  mkdir -p "$clean_root/src"
  cp -a src/. "$clean_root/src/"
  rm -rf "$clean_root/src/tests/corpus/reject"
  clean_fmt_status=0
  run_guest "$work/s2.wasm" fmt --check "$clean_root/src" \
    >"$work/fmt-clean.out" 2>"$work/fmt-clean.err" || clean_fmt_status=$?
  if [[ "$clean_fmt_status" -ne 0 ]]; then
    fail "source is not fmt-clean"
    sed 's/^/  /' "$work/fmt-clean.err" >&2
  fi
  clean_lint_status=0
  run_guest "$work/s2.wasm" lint "$clean_root/src" \
    >"$work/lint-clean.out" 2>"$work/lint-clean.err" || clean_lint_status=$?
  if [[ "$clean_lint_status" -ne 0 ]]; then
    fail "source is not lint-clean"
    sed 's/^/  /' "$work/lint-clean.err" >&2
  fi
  check_clean_log "clean lint output" "$work/lint-clean.err"
fi

fixture="$work/fmt-fixture"
mkdir -p "$fixture/sub"
printf 'fn f(): U32 {\n\t1u32\n}\n' >"$fixture/a.neo"
printf 'fn g(): U32 {\n  let a = 1u32\n  if a == 1u32 { 1u32 } else { if a == 2u32 { 2u32 } else { 3u32 } }\n}\n' >"$fixture/sub/b.neo"
printf 'keep me\n' >"$fixture/ignored.txt"

dirty_status=0
run_guest "$work/s2.wasm" fmt --check "$fixture" \
  >"$work/dirty.out" 2>"$work/dirty.err" || dirty_status=$?
if [[ "$dirty_status" -ne 1 ]]; then
  fail "fmt --check on an unformatted directory exited $dirty_status, expected 1"
fi
if ! grep -q "needs formatting" "$work/dirty.err"; then
  fail "fmt --check did not report a file that needs formatting"
fi

if ! run_guest "$work/s2.wasm" fmt "$fixture" >"$work/fmt-fixture.log" 2>&1; then
  fail "fmt failed on the directory fixture"
  sed 's/^/  /' "$work/fmt-fixture.log" >&2
fi
clean_status=0
run_guest "$work/s2.wasm" fmt --check "$fixture" \
  >"$work/clean.out" 2>"$work/clean.err" || clean_status=$?
if [[ "$clean_status" -ne 0 ]]; then
  fail "fmt --check failed after formatting the directory fixture"
  sed 's/^/  /' "$work/clean.err" >&2
fi
if [[ "$(cat "$fixture/ignored.txt")" != "keep me" ]]; then
  fail "directory traversal modified a non-.neo file"
fi
if ! grep -q "else if" "$fixture/sub/b.neo"; then
  fail "directory traversal did not format a nested file"
fi
run_guest "$work/s2.wasm" fmt --stdout "$fixture/a.neo" \
  >"$work/stdout.neo" 2>"$work/stdout.err"
if ! cmp -s "$work/stdout.neo" "$fixture/a.neo"; then
  fail "fmt --stdout does not match the formatted file"
fi

if ! run_guest "$work/s2.wasm" lint "$fixture/a.neo" \
  >"$work/lint-clean.out" 2>"$work/lint-clean.err"; then
  fail "lint rejected the clean fixture"
fi

printf 'fn f(a: Bool): U32 {\n  if a { 1u32 } else { if a { 2u32 } else { 3u32 } }\n}\n' \
  >"$work/lint-dirty.neo"
lint_dirty_status=0
run_guest "$work/s2.wasm" lint "$work/lint-dirty.neo" \
  >"$work/lint-dirty.out" 2>"$work/lint-dirty.err" || lint_dirty_status=$?
if [[ "$lint_dirty_status" -ne 1 ]]; then
  fail "lint on a finding exited $lint_dirty_status, expected 1"
fi
if ! has_message 'warning: nested-else-if:' "$work/lint-dirty.err" \
  || ! has_message "--> $work/lint-dirty.neo:2:17" "$work/lint-dirty.err" \
  || ! has_message '2 |   if a { 1u32 } else { if a { 2u32 } else { 3u32 } }' \
    "$work/lint-dirty.err" \
  || ! grep -q '^.*| *\^\{4\}$' "$work/lint-dirty.err"; then
  fail "lint did not report the nested else-if location with its span"
  sed 's/^/  /' "$work/lint-dirty.err" >&2
fi
check_clean_log "lint finding diagnostic" "$work/lint-dirty.err"

printf 'fn bad( {\n' >"$work/lint-bad.neo"
lint_bad_status=0
run_guest "$work/s2.wasm" lint "$work/lint-bad.neo" \
  >"$work/lint-bad.out" 2>"$work/lint-bad.err" || lint_bad_status=$?
if [[ "$lint_bad_status" -ne 1 ]]; then
  fail "lint on a parse error exited $lint_bad_status, expected 1"
fi
if ! has_message 'error: unexpected token' "$work/lint-bad.err" \
  || ! has_message "--> $work/lint-bad.neo:1:" "$work/lint-bad.err" \
  || ! has_message '1 | fn bad( {' "$work/lint-bad.err" \
  || ! grep -q '^.*| *\^$' "$work/lint-bad.err"; then
  fail "lint did not report the parse error location with its span"
  sed 's/^/  /' "$work/lint-bad.err" >&2
fi
check_clean_log "lint parse diagnostic" "$work/lint-bad.err"

printf 'fn bad(): U32 {\n' >"$work/fmt-bad.neo"
fmt_bad_status=0
run_guest "$work/s2.wasm" fmt "$work/fmt-bad.neo" \
  >"$work/fmt-bad.out" 2>"$work/fmt-bad.err" || fmt_bad_status=$?
if [[ "$fmt_bad_status" -ne 1 ]]; then
  fail "fmt on unbalanced input exited $fmt_bad_status, expected 1"
fi

for tool in fmt lint; do
  missing_status=0
  run_guest "$work/s2.wasm" "$tool" "$work/missing.neo" \
    >"$work/missing-$tool.out" 2>"$work/missing-$tool.err" || missing_status=$?
  if [[ "$missing_status" -ne 1 ]]; then
    fail "$tool on a missing path exited $missing_status, expected 1"
  fi
  if ! has_message "could not read" "$work/missing-$tool.err"; then
    fail "$tool did not explain the missing path"
  fi
  usage_status=0
  run_guest "$work/s2.wasm" "$tool" \
    >"$work/usage-$tool.out" 2>"$work/usage-$tool.err" || usage_status=$?
  if [[ "$usage_status" -ne 1 ]]; then
    fail "$tool without paths exited $usage_status, expected 1"
  fi
done

echo "fixpoint: corpus differential"
while IFS=$'\t' read -r path verdict message _; do
  [[ -z "$path" ]] && continue
  rm -f "$work/corpus.s0.wasm" "$work/corpus.s2.wasm" "$work/corpus.s3.wasm"
  expected=1
  if [[ "$verdict" == "ok" ]]; then
    expected=0
  elif [[ "$verdict" != "reject" ]]; then
    fail "$path: unknown corpus verdict '$verdict'"
    continue
  fi

  s0_status=0
  if ! "$stage0" build "$path" -o "$work/corpus.s0.wasm" >"$work/s0.log" 2>&1; then
    s0_status=1
  fi
  s2_status=0
  if ! run_guest "$work/s2.wasm" build "$path" -o "$work/corpus.s2.wasm" \
    >"$work/s2.log" 2>&1; then
    s2_status=1
  fi
  s3_status=0
  if ! run_guest "$work/s3.wasm" build "$path" -o "$work/corpus.s3.wasm" \
    >"$work/s3.log" 2>&1; then
    s3_status=1
  fi

  if [[ "$s0_status" -ne "$expected" ]]; then
    fail "$path: Stage 0 exit status $s0_status (expected $expected)"
    sed 's/^/  /' "$work/s0.log" >&2
    continue
  fi
  if [[ "$expected" -ne 0 && -n "$message" ]] && ! has_message "$message" "$work/s0.log"; then
    fail "$path: Stage 0 rejected without the expected message"
    sed 's/^/  /' "$work/s0.log" >&2
    continue
  fi
  if [[ "$s2_status" -ne "$expected" ]]; then
    fail "$path: S2 exit status $s2_status (expected $expected)"
    sed 's/^/  /' "$work/s2.log" >&2
    continue
  fi
  if [[ "$s3_status" -ne "$expected" ]]; then
    fail "$path: S3 exit status $s3_status (expected $expected)"
    sed 's/^/  /' "$work/s3.log" >&2
    continue
  fi
  if [[ "$expected" -eq 0 ]]; then
    if ! cmp -s "$work/corpus.s2.wasm" "$work/corpus.s3.wasm"; then
      fail "$path: S2 and S3 output differ"
      continue
    fi
    if command -v wasm-tools >/dev/null 2>&1; then
      if ! wasm-tools validate "$work/corpus.s2.wasm"; then
        fail "$path: S2 output is not a valid component"
      fi
    fi
    corpus_run_status=0
    timeout 10 wasmtime "$work/corpus.s2.wasm" \
      >"$work/corpus.run.out" 2>"$work/corpus.run.err" || corpus_run_status=$?
    if [[ "$corpus_run_status" -eq 124 || "$corpus_run_status" -eq 137 ]]; then
      fail "$path: S2 output timed out under default wasmtime limits"
    elif grep -Eiq 'wasm trap|out of bounds memory access|unreachable' "$work/corpus.run.err"; then
      fail "$path: S2 output trapped under default wasmtime limits"
      sed 's/^/  /' "$work/corpus.run.err" >&2
    fi
  fi
done < src/tests/corpus.txt

if [[ "$failures" -ne 0 ]]; then
  echo "fixpoint: $failures corpus failure(s)" >&2
  exit 1
fi

bash scripts/style.sh
bash scripts/verify-boundary.sh

cp "$work/s2.wasm" target/neo-selfhosted.wasm
size="$(wc -c < target/neo-selfhosted.wasm)"
hash="$(sha256sum target/neo-selfhosted.wasm | cut -d' ' -f1)"
echo "fixpoint: S2 == S3"
echo "fixpoint: Stage 0, S2, and S3 agree on every corpus entry"
echo "fixpoint: $size bytes"
echo "fixpoint: sha256 $hash"
