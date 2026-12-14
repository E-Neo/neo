#!/usr/bin/env bash
# Verify the self-hosting fixpoint and the corpus differential.
#
# Builds Stage 1 with the Rust bootstrap, asks Stage 1 to compile the Neo
# compiler source (S2), asks S2 to compile the same source (S3), and requires
# S2 and S3 to be byte-identical. It then compiles every corpus program with
# both compilers, checks the expected verdict, requires byte-identical output
# for accepted programs, and re-runs S2 under wasmtime's default limits.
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

echo "fixpoint: building Stage 1 with the Rust bootstrap"
(cd "$root/boot" \
  && cargo run --quiet -- build "$root/src/driver.neo" -o "$root/target/seed.wasm")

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

echo "fixpoint: corpus differential"
while IFS=$'\t' read -r path verdict _; do
  [[ -z "$path" ]] && continue
  rm -f "$work/corpus.s2.wasm" "$work/corpus.s3.wasm"
  expected=1
  if [[ "$verdict" == "ok" ]]; then
    expected=0
  elif [[ "$verdict" != "reject" ]]; then
    fail "$path: unknown corpus verdict '$verdict'"
    continue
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
  if [[ "$expected" -eq 0 ]] && ! cmp -s "$work/corpus.s2.wasm" "$work/corpus.s3.wasm"; then
    fail "$path: S2 and S3 output differ"
    continue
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
echo "fixpoint: $size bytes"
echo "fixpoint: sha256 $hash"
