#!/usr/bin/env bash
# Seeded differential fuzzing between the Stage 0 reference compiler and the
# self-hosted compiler.
#
# Usage: scripts/fuzz.sh [cases] [seed]
#
# Expects boot/target/debug/neo and target/neo-selfhosted.wasm to exist; run
# scripts/fixpoint.sh first to build them. Generated programs are compiled by
# both compilers. Their accept/reject verdicts must agree, and accepted
# programs must produce the same exit status when run.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

cases="${1:-32}"
seed="${2:-1}"
stage0="$root/boot/target/debug/neo"
compiler="${COMPILER:-$root/target/neo-selfhosted.wasm}"
work="target/fuzz-$$"

if [[ ! -x "$stage0" ]]; then
  echo "fuzz: Stage 0 compiler not found at $stage0" >&2
  echo "build one with: bash scripts/fixpoint.sh" >&2
  exit 1
fi
if [[ ! -f "$compiler" ]]; then
  echo "fuzz: self-hosted compiler not found at $compiler" >&2
  echo "build one with: bash scripts/fixpoint.sh" >&2
  exit 1
fi

mkdir -p "$work"
keep=0
cleanup() {
  if [[ "$keep" -eq 0 ]]; then
    rm -rf "$root/$work"
  fi
}
trap cleanup EXIT

rng_state="$seed"
next_rand() {
  local bound="$1"
  rng_state=$(( (rng_state * 1103515245 + 12345) & 2147483647 ))
  RVAL=$(( rng_state % bound ))
}

gen_u32_expr() {
  local depth="$1"
  if (( depth <= 0 )); then
    next_rand 10
    EXPR="${RVAL}u32"
  else
    next_rand 8
    local pick="$RVAL"
    if (( pick < 3 )); then
      next_rand 10
      EXPR="${RVAL}u32"
    elif (( pick < 6 )); then
      gen_u32_expr $(( depth - 1 ))
      local left="$EXPR"
      gen_u32_expr $(( depth - 1 ))
      local right="$EXPR"
      next_rand 4
      local op="+"
      if (( RVAL == 1 )); then op="*"; fi
      if (( RVAL == 2 )); then op="-"; fi
      if (( RVAL == 3 )); then op="+"; fi
      EXPR="(${left} ${op} ${right})"
    else
      gen_u32_expr $(( depth - 1 ))
      local a="$EXPR"
      gen_u32_expr $(( depth - 1 ))
      local b="$EXPR"
      next_rand 2
      local op="=="
      if (( RVAL == 1 )); then op="<"; fi
      EXPR="(if ${a} ${op} ${b} { 1u32 } else { 0u32 })"
    fi
  fi
}

gen_enum_program() {
  next_rand 3
  local ctor_count=$(( RVAL + 2 ))
  local ctors=""
  local i=0
  while (( i < ctor_count )); do
    ctors="${ctors}    C${i}\n"
    i=$(( i + 1 ))
  done
  next_rand "$ctor_count"
  local selected="$RVAL"
  local branches=""
  i=0
  while (( i < ctor_count - 1 )); do
    next_rand 100
    branches="${branches}        C${i} { ${RVAL}u32 }\n"
    i=$(( i + 1 ))
  done
  next_rand 100
  branches="${branches}    else { ${RVAL}u32 }\n"
  printf 'enum Color {\n%b}\n\nfn rank(c: Color): U32 {\n    if c is\n%b}\n\nfn main(): IO[U32] {\n    IO::pure(rank(C%d))\n}\n' \
    "$ctors" "$branches" "$selected"
}

gen_let_program() {
  local a b c
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  gen_u32_expr 2
  c="$EXPR"
  printf 'fn calc(x: U32): U32 {\n    let y = x + %du32\n    let z = %du32 * y\n    if z > %du32 { z - %du32 } else { %s }\n}\n\nfn main(): IO[U32] {\n    IO::pure(calc(%du32))\n}\n' \
    "$a" "$b" "$a" "$b" "$c" "$(( a + b ))"
}

gen_nat_program() {
  local a b
  next_rand 5
  a=$(( RVAL + 1 ))
  next_rand 5
  b="$(( RVAL + 1 ))"
  printf 'fn add(a: Nat, b: Nat): Nat {\n    if a is\n        Zero { b }\n        Succ(k) { Succ(add(k, b)) }\n}\n\nfn to_u32(n: Nat): U32 {\n    if n is\n        Zero { 0u32 }\n        Succ(k) { 1u32 + to_u32(k) }\n}\n\nfn main(): IO[U32] {\n    IO::pure(to_u32(add(%d, %d)))\n}\n' \
    "$a" "$b"
}

gen_list_program() {
  local x y z
  next_rand 9
  x=$(( RVAL + 1 ))
  next_rand 9
  y=$(( RVAL + 1 ))
  next_rand 9
  z=$(( RVAL + 1 ))
  printf 'fn sum(xs: List[U32]): U32 {\n    if xs is\n        Nil { 0u32 }\n        Cons(x, rest) { x + sum(rest) }\n}\n\nfn main(): IO[U32] {\n    IO::pure(sum(Cons(%du32, Cons(%du32, Cons(%du32, Nil)))))\n}\n' \
    "$x" "$y" "$z"
}

gen_generic_program() {
  local a b
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  printf 'fn choose[T: Type](x: T, y: T, first: Bool): T {\n    if first { x } else { y }\n}\n\nfn main(): IO[U32] {\n    IO::pure(choose(%du32, %du32, True))\n}\n' \
    "$a" "$b"
}

gen_struct_program() {
  local x y z
  next_rand 9
  x=$(( RVAL + 1 ))
  next_rand 9
  y=$(( RVAL + 1 ))
  next_rand 9
  z=$(( RVAL + 1 ))
  printf 'struct Point { x: U32, y: U32 }\n\nfn sum(p: Point): U32 { p.x + p.y }\n\nfn main(): IO[U32] {\n    let p = Point { x: %du32, y: %du32 }\n    IO::pure(sum(p) + %du32)\n}\n' \
    "$x" "$y" "$z"
}

gen_option_program() {
  local a b c
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  next_rand 9
  c=$(( RVAL + 1 ))
  printf 'fn value(o: Option[U32], fallback: U32): U32 {\n    if o is\n        Some(x) { x }\n        None { fallback }\n}\n\nfn main(): IO[U32] {\n    IO::pure(value(Some(%du32), %du32) + value(None, %du32))\n}\n' \
    "$a" "$b" "$c"
}

gen_indexed_program() {
  local a b
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  printf 'enum IxVec[T: Type, n: Nat] {\n    Vnil: IxVec[T, Zero]\n    Vcons(m: Nat, x: T, xs: IxVec[T, m]): IxVec[T, Succ(m)]\n}\n\nfn length[T: Type, n: Nat](v: IxVec[T, n]): Nat {\n    if v is\n        Vnil { Zero }\n        Vcons(m, x, xs) { Succ(length(xs)) }\n}\n\nfn to_u32(n: Nat): U32 {\n    if n is\n        Zero { 0u32 }\n        Succ(k) { 1u32 + to_u32(k) }\n}\n\nfn main(): IO[U32] {\n    let v: IxVec[U32, 2] = Vcons(1, %du32, Vcons(0, %du32, Vnil))\n    IO::pure(to_u32(length(v)))\n}\n' \
    "$a" "$b"
}

gen_module_program() {
  local a b c
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  next_rand 9
  c=$(( RVAL + 1 ))
  mkdir -p "$work/m"
  printf 'pub fn child_value(): U32 { %du32 }\n' "$a" >"$work/m/child.neo"
  printf 'mod child;\npub fn value(): U32 { child::child_value() + %du32 }\n' "$b" >"$work/m/mod.neo"
  printf 'mod m;\n\nfn main(): IO[U32] {\n    IO::pure(m::value() + %du32)\n}\n' "$c"
}

gen_guard_program() {
  local a b c
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  next_rand 9
  c=$(( RVAL + 1 ))
  printf 'fn guarded(flag: Bool): U32 {\n    if flag and let x = %du32 and x > %du32 { x } else { %du32 }\n}\n\nfn main(): IO[U32] {\n    IO::pure(guarded(True) + guarded(False))\n}\n' \
    "$a" "$b" "$c"
}

gen_proof_program() {
  printf 'fn preserve(x: Nat, y: Nat, p: x = y): y = x {\n    if p is\n        Refl { Refl }\n}\n\nfn main(): IO[U32] { IO::pure(0u32) }\n'
}

gen_stderr_program() {
  next_rand 100
  local n="$RVAL"
  printf 'mod log {\n    pub extern fn write(s: String): IO[Result[Unit, IoError]] = "wasi:cli/stderr@0.2.9#write"\n}\n\nfn done(r: Result[Unit, IoError]): IO[U32] {\n    if r is\n        Ok(_) { IO::pure(0u32) }\n        Err(_) { IO::pure(1u32) }\n}\n\nfn main(): IO[U32] {\n    IO::bind(log::write("fuzz %du32\\n"), done)\n}\n' "$n"
}

gen_io_program() {
  local a b
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  printf 'fn step(x: U32): IO[U32] {\n    IO::bind(IO::pure(x + %du32), fn(y: U32) => IO::pure(y * 2u32))\n}\n\nfn main(): IO[U32] {\n    IO::bind(step(%du32), fn(x: U32) => IO::pure(x + 1u32))\n}\n' \
    "$a" "$b"
}

gen_method_program() {
  local a b c
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  next_rand 9
  c=$(( RVAL + 1 ))
  printf 'enum Box[T: Type] {\n    Empty\n    Full(T)\n}\n\nimpl[T: Type] Box[T] {\n    pub fn get(self: Box[T], fallback: T): T {\n        if self is\n            Full(x) { x }\n            Empty { fallback }\n    }\n}\n\nfn main(): IO[U32] {\n    let full: Box[U32] = Full(%du32)\n    let empty: Box[U32] = Empty\n    IO::pure(full.get(%du32) + empty.get(%du32))\n}\n' \
    "$a" "$b" "$c"
}

gen_pipeline_program() {
  local a b c d
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  next_rand 9
  c=$(( RVAL + 1 ))
  next_rand 9
  d=$(( RVAL + 1 ))
  printf 'fn inc(x: U32): U32 { x + %du32 }\n\nfn twice(x: U32): U32 { x * %du32 }\n\nfn choose(x: U32): U32 {\n    if x > %du32 { inc(x) } else { twice(x) }\n}\n\nfn main(): IO[U32] {\n    IO::pure(choose(%du32))\n}\n' \
    "$a" "$b" "$c" "$d"
}

gen_result_program() {
  local a b c d
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  next_rand 9
  c=$(( RVAL + 1 ))
  next_rand 9
  d=$(( RVAL + 1 ))
  printf 'fn unwrap(r: Result[U32, U32], fallback: U32): U32 {\n    if r is\n        Ok(x) { x }\n        Err(e) { e + fallback }\n}\n\nfn main(): IO[U32] {\n    IO::pure(unwrap(Ok(%du32), %du32) + unwrap(Err(%du32), %du32))\n}\n' \
    "$a" "$b" "$c" "$d"
}

gen_vec_program() {
  local a b c
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  next_rand 9
  c=$(( RVAL + 1 ))
  printf 'fn main(): IO[U32] {\n    let xs: List[U32] = Cons(%du32, Cons(%du32, Nil))\n    let mut v = xs.to_vec()\n    let u0 = v.push(%du32)\n    IO::pure(v.length() * 10u32 + v.get(1))\n}\n' \
    "$a" "$b" "$c"
}

gen_array_program() {
  local a b
  next_rand 9
  a=$(( RVAL + 1 ))
  next_rand 9
  b=$(( RVAL + 1 ))
  printf 'fn main(): IO[U32] {\n    let xs: List[U32] = Cons(%du32, Cons(%du32, Nil))\n    if xs.to_vec().to_array() is\n        APair(n, a) {\n            if a.get(1u32) is\n                Some(x) { IO::pure(n * 10u32 + x) }\n                None { IO::pure(0u32) }\n        }\n}\n' \
    "$a" "$b"
}

gen_reject_program() {
  next_rand 12
  case "$RVAL" in
    0)
      printf 'fn main(): IO[U32] { IO::pure(missing) }\n'
      ;;
    1)
      printf 'fn bad(): Nat {\n    let x: Nat = 1u32\n    x\n}\nfn main(): IO[U32] { IO::pure(0u32) }\n'
      ;;
    2)
      printf 'enum E {\n    A\n    B\n}\nfn pick(x: E): U32 {\n    if x is\n        A { 1u32 }\n}\nfn main(): IO[U32] { IO::pure(0u32) }\n'
      ;;
    3)
      printf 'fn loop(n: Nat): Nat { loop(n) }\nfn main(): IO[U32] { IO::pure(0u32) }\n'
      ;;
    4)
      printf 'enum Bad {\n    Mk(f: fn(Bad) -> Nat)\n}\nfn main(): IO[U32] { IO::pure(0u32) }\n'
      ;;
    5)
      printf 'fn dup(): U32 { 0u32 }\nfn dup(): U32 { 1u32 }\nfn main(): IO[U32] { IO::pure(0u32) }\n'
      ;;
    6)
      printf 'fn id(x: U32): U32 { x }\nfn main(): IO[U32] { IO::pure(id(1u32, 2u32)) }\n'
      ;;
    7)
      printf 'fn main(): IO[Nat] {\n    let x = 42\n    IO::pure(x)\n}\n'
      ;;
    8)
      printf 'fn main(): IO[U32] { IO::pure("a".length(1)) }\n'
      ;;
    9)
      printf 'struct S { x: U32, }\nfn take(s: S): U32 { s.x }\nfn pick(b: Bool, s: S): U32 {\n    let u = if b { take(s) } else { take(s) }\n    take(s)\n}\nfn main(): IO[U32] { IO::pure(0u32) }\n'
      ;;
    10)
      printf 'fn main(): IO[Bool] { IO::pure(1u32 < 2u32 < 3u32) }\n'
      ;;
    11)
      printf 'fn bad( {\n'
      ;;
  esac
}

run_stage0() {
  local file="$1" out="$2" log="$3"
  local status=0
  "$stage0" build "$file" -o "$out" >"$log" 2>&1 || status=$?
  return "$status"
}

run_stage2() {
  local file="$1" out="$2" log="$3"
  local status=0
  wasmtime --dir "$root" "$compiler" build "$file" -o "$out" >"$log" 2>&1 || status=$?
  return "$status"
}

run_wasm() {
  local wasm="$1" log="$2"
  local status=0
  wasmtime "$wasm" >"$log" 2>&1 || status=$?
  return "$status"
}

passed=0
accepted=0
rejected=0
case_index=0
while (( case_index < cases )); do
  next_rand 23
  kind="$RVAL"
  program="$work/case.neo"
  rm -rf "$work/m" "$work/m.neo"
  case "$kind" in
    0|1)
      next_rand 3
      gen_u32_expr $(( RVAL + 2 ))
      printf 'fn main(): IO[U32] {\n    IO::pure(%s)\n}\n' "$EXPR" >"$program"
      ;;
    2)
      gen_enum_program >"$program"
      ;;
    3)
      gen_let_program >"$program"
      ;;
    4)
      gen_nat_program >"$program"
      ;;
    5)
      gen_list_program >"$program"
      ;;
    6)
      gen_generic_program >"$program"
      ;;
    7)
      gen_struct_program >"$program"
      ;;
    8)
      gen_option_program >"$program"
      ;;
    9)
      gen_indexed_program >"$program"
      ;;
    10)
      gen_module_program >"$program"
      ;;
    11)
      gen_result_program >"$program"
      ;;
    12)
      next_rand 2
      if (( RVAL == 0 )); then
        gen_vec_program >"$program"
      else
        gen_array_program >"$program"
      fi
      ;;
    13)
      gen_pipeline_program >"$program"
      ;;
    14)
      gen_method_program >"$program"
      ;;
    15)
      gen_guard_program >"$program"
      ;;
    16)
      gen_proof_program >"$program"
      ;;
    17)
      gen_io_program >"$program"
      ;;
    18|19|20|21)
      gen_reject_program >"$program"
      ;;
    22)
      gen_stderr_program >"$program"
      ;;
  esac

  rm -f "$work/s0.wasm" "$work/s2.wasm"
  s0_status=0
  run_stage0 "$work/case.neo" "$work/s0.wasm" "$work/s0.log" || s0_status=$?
  s2_status=0
  run_stage2 "$work/case.neo" "$work/s2.wasm" "$work/s2.log" || s2_status=$?

  if [[ "$s0_status" -ne 0 && "$s0_status" -ne 1 ]]; then
    echo "fuzz: case $case_index: Stage 0 exited $s0_status" >&2
    keep=1
    exit 1
  fi
  if [[ "$s2_status" -ne 0 && "$s2_status" -ne 1 ]]; then
    echo "fuzz: case $case_index: S2 exited $s2_status" >&2
    keep=1
    exit 1
  fi
  if [[ "$s0_status" -ne "$s2_status" ]]; then
    echo "fuzz: case $case_index (seed $seed): verdict mismatch: Stage 0=$s0_status S2=$s2_status" >&2
    echo "  program: $work/case.neo (preserved)" >&2
    sed 's/^/  s0: /' "$work/s0.log" >&2
    sed 's/^/  s2: /' "$work/s2.log" >&2
    keep=1
    exit 1
  fi
  if grep -n '[[:blank:]]$' "$work/s2.log" >/dev/null; then
    echo "fuzz: case $case_index (seed $seed): S2 output has trailing whitespace" >&2
    echo "  program: $work/case.neo (preserved)" >&2
    sed 's/^/  s2: /' "$work/s2.log" >&2
    keep=1
    exit 1
  fi

  if [[ "$s0_status" -eq 0 ]]; then
    accepted=$(( accepted + 1 ))
    s0_run=0
    run_wasm "$work/s0.wasm" "$work/s0.run.log" || s0_run=$?
    s2_run=0
    run_wasm "$work/s2.wasm" "$work/s2.run.log" || s2_run=$?
    if [[ "$s0_run" -ne "$s2_run" ]]; then
      echo "fuzz: case $case_index (seed $seed): runtime mismatch: Stage 0=$s0_run S2=$s2_run" >&2
      echo "  program: $work/case.neo (preserved)" >&2
      keep=1
      exit 1
    fi
    if ! cmp -s "$work/s0.run.log" "$work/s2.run.log"; then
      echo "fuzz: case $case_index (seed $seed): runtime output mismatch" >&2
      echo "  program: $work/case.neo (preserved)" >&2
      keep=1
      exit 1
    fi
  else
    rejected=$(( rejected + 1 ))
  fi
  passed=$(( passed + 1 ))
  if (( (case_index + 1) % 16 == 0 )); then
    echo "fuzz: $(( case_index + 1 ))/$cases cases passed"
  fi
  case_index=$(( case_index + 1 ))
done

echo "fuzz: $passed cases passed (accepted $accepted, rejected $rejected, seed $seed)"
