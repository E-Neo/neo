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
memory="${NEO_MEMORY:-2147483648}"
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
  fi
done < src/tests/corpus.txt

if [[ "$failures" -ne 0 ]]; then
  echo "fixpoint: $failures corpus failure(s)" >&2
  exit 1
fi

bash scripts/style.sh

cp "$work/s2.wasm" target/neo-selfhosted.wasm
size="$(wc -c < target/neo-selfhosted.wasm)"
hash="$(sha256sum target/neo-selfhosted.wasm | cut -d' ' -f1)"
echo "fixpoint: S2 == S3"
echo "fixpoint: Stage 0, S2, and S3 agree on every corpus entry"
echo "fixpoint: $size bytes"
echo "fixpoint: sha256 $hash"

if [[ -n "${EXPECT_SHA256:-}" && "$hash" != "$EXPECT_SHA256" ]]; then
  echo "fixpoint: unexpected compiler hash" >&2
  echo "  expected: $EXPECT_SHA256" >&2
  echo "  actual:   $hash" >&2
  exit 1
fi
