# Neo

Neo is a dependently typed, total programming language with a small trusted
proof kernel. It uses an ASCII, math-like syntax and compiles to WebAssembly
components that run on WASI 0.2.

This repository contains **Stage 0**: a Rust interpreter and WASI 0.2 backend.
The Neo compiler in `stage1/` now self-hosts: Stage 1 compiles itself to
Stage 2, and Stage 2 reproduces itself byte-for-byte as Stage 3. Stage 0
remains the reference oracle and builds Stage 1. The bootstrap scope,
decisions, and milestones are in [`docs/bootstrap.md`](docs/bootstrap.md).

## Status

Implemented:

- a self-hosted compiler in `stage1/` that closes the S1 → S2 → S3 hash
  fixpoint with no known corpus differential gaps; `scripts/bootstrap.sh`
  verifies it and installs Stage 2 (see [`docs/release-notes.md`](docs/release-notes.md));
- `enum`, `fn`, `impl`, `mod`, and `use` items, `match`, equality, and `Refl`;
- immutable `let` bindings with optional annotations;
- expected-type-directed numerals and `(e : T)` ascription;
- infix arithmetic, bitwise, shift, comparison, and boolean equality over
  `Nat` and `U32`;
- dependent function types and implicit parameters in `[]`;
- implicit type and index parameters inferred at call sites;
- closures and first-class functions;
- total recursive functions with a structural termination checker;
- strict positivity checking;
- a small prelude (`Nat`, `Bool`, `Unit`, `List`, `True`, `False`, `And`,
  `Or`, `Exists`);
- a primitive 32-bit word type `U32` with total arithmetic, bitwise, and
  comparison operations, compiled to unboxed WebAssembly `i32`s;
- direct calls to saturated known functions, `return_call` for tail
  recursion, and a benchmark harness (`neo-internal bench`);
- a frozen component shell that splices the generated core module, so
  code generation no longer parses WIT;
- modules with nested items, file modules (`mod name;`), `use` paths, aliases,
  constructor globs, and `pub use` re-exports; private-by-default visibility
  with `pub`;
- `impl` blocks and receiver-keyed methods: `impl Type { ... }` declarations,
  `x.name(args)` calls with static dispatch, generic receivers, and `pub`
  methods;
- primitive `String` (UTF-8) and `Bytes` with O(1) length and slicing,
  concatenation, equality, and printing, exposed as methods;
- prelude `Option`, `Result`, `Ordering`, and `Map` types, list helpers,
  growable `Vec[T]`, fixed-length `Array[T, n]` with bounds-checked access,
  and checked `Bytes.to_str` with a `Utf8Error` that reports the first
  invalid byte;
- host capabilities for standard output and error, arguments, environment
  variables, standard input, files, and directories (`stdout::write`,
  `stderr::write`, `env::argv`, `env::args`, `env::get`, `stdin::read_all`,
  `file::read`, `file::write`, `dir::create`, `dir::list`);
- `neo` REPL, `neo FILE` interpretation, `neo build FILE` to a WASI 0.2
  component, and `neo test` for Neo-native `#[test]` functions; a `U32` result
  from `main` becomes the process exit status.

Not implemented yet: references/ownership (`&T`, `&mut T`, `own T`), proof
carrying `Array` indexing (`get_refine`), package management, module search
paths, networking, and I/O beyond arguments, stdin, and regular files. See the
[language reference](docs/reference.md#17-limitations-and-not-yet-supported)
for the complete list.

## Build

```sh
cargo build --release
cargo test
```

The binary is `target/release/neo`; the commands below assume it is on your
`PATH` (or use `cargo run -- ...`).

To build the compiler itself for WASI:

```sh
cargo build --target wasm32-wasip2
# target/wasm32-wasip2/debug/neo.wasm
```

The codegen tests execute generated components with `wasmtime` when it is
available and skip the execution assertion otherwise.

## Self-hosting

The compiler in `stage1/` is itself a Neo program. A release ships the
self-hosted component, and the fixpoint is `sha256(Stage 2) == sha256(Stage 3)`:
the seed compiles the source tree, and the result reproduces itself.

`scripts/bootstrap.sh` performs the whole check with `wasmtime` as the only
tool. It iterates the compiler until it reproduces itself, then re-runs the
result under wasmtime's default limits. Point `SEED` at a released component
and pin the published hash:

```sh
SEED=neo-selfhosted.wasm \
EXPECT_SHA256=6d73a2004c36e4b632b79b5aa32afef7b96fedcd98efc91b9a1862f50db370d8 \
  scripts/bootstrap.sh target/neo-selfhosted.wasm
```

The component runs under wasmtime's defaults, so only a preopened directory is
needed:

```sh
wasmtime --dir . target/neo-selfhosted.wasm build examples/nat.neo -o nat.wasm
wasmtime nat.wasm
```

`scripts/neo.sh` is a thin wrapper that supplies the preopened directory.

## Use

```sh
neo                                  # interactive REPL
neo examples/nat.neo                 # interpret a file
neo build examples/nat.neo -o nat.wasm
wasmtime nat.wasm                    # run the WASI 0.2 component
```

The smallest program:

```neo
fn main(): IO[Nat] {
  IO::pure(5)
}
```

`main` produces an `IO` action. `IO::pure(v)` produces `v`; `IO::bind(m, k)`
runs `m` and passes its result to `k`. Host I/O arrives through `extern`
capabilities inside modules; the prelude provides `stdout::write` and
`stderr::write`. The runtime runs `main`'s action once and uses its result as
the exit status when it is `U32` (or `Ok(U32)`); other results exit `0`. The
result is never printed, so output appears only where the program writes
explicitly:

```neo
fn main(): IO[Result[Unit, IoError]] {
  stdout::write("hello, world\n")
}
```

More examples live in [`examples/`](examples). Unless a program writes
explicitly, it produces no output; `U32` and `Ok(U32)` results set the exit
status. The table lists the value the REPL shows.

| File | Demonstrates | Result |
| --- | --- | --- |
| `hello.neo` | minimal program | `5` |
| `io.neo` | `IO` actions and `IO::bind` | exit status `42` |
| `stderr.neo` | `extern` host capability | writes to stderr |
| `nat.neo` | structural recursion | `42` |
| `bool.neo` | booleans, `match` | `True` |
| `list.neo` | generics, lists | `Cons(2, Cons(1, Cons(0, Cons(1, Cons(0, Nil)))))` |
| `closures.neo` | closures, first-class functions | `7` |
| `enums.neo` | user enums and patterns | `12` |
| `proofs.neo` | equality proofs, proof erasure | `7` |
| `indexed_vec.neo` | indexed families, length, append | `3` |
| `indexed_match.neo` | branch-field index refinement | `4` |
| `indexed_append.neo` | context index refinement in `append` | `3` |
| `pattern_matching.neo` | nested patterns, tree recursion | `4` |
| `argument_elision.neo` | inferred implicit arguments | `3` |
| `strings.neo` | string literals and methods | `hello, world!` |

## Documentation

- [Language reference](docs/reference.md) — syntax, types, matching, proofs,
  termination, positivity, CLI, grammar, and limitations.
- [Core specification](docs/core-spec.md) — the trusted kernel calculus,
  typing and conversion rules, index refinement, and the trust boundary.
- [`crates/neo-codegen/wit/README.md`](crates/neo-codegen/wit/README.md) —
  provenance of the vendored WASI WIT files.

## Repository layout

```
crates/neo-common/    spans and diagnostics, shared by every crate
crates/neo-kernel/    the trusted proof kernel
crates/neo-frontend/  lexer, parser, surface syntax, elaborator, prelude
crates/neo-codegen/   WASI 0.2 component backend and its WIT files
src/                  the `neo` facade library and the `neo` CLI
tests/                kernel tests, codegen integration tests, example checks
examples/             runnable .neo programs used by the documentation
docs/                 language reference and trusted-core specification
```

Dependencies point one way:

```
neo-common <- neo-kernel <- neo-frontend
                  ^            ^
                  |            |
               neo-codegen ----+
                  ^
                  |
                 neo (facade + CLI)
```

`neo-kernel` never depends on the frontend, the code generator, or the syntax
crates. `neo-frontend` and `neo-codegen` never depend on each other.

## How it works

The implementation is split into:

- `neo-kernel`, the trusted proof kernel: a pure, total **logic core** with
  de Bruijn indices, normalization by evaluation, conversion, typing and
  checking, positivity, and termination;
- `neo-frontend`, the untrusted lexer, parser, surface syntax, and elaborator;
- `neo-codegen`, the untrusted **runtime core** that erases proofs and
  generates a WASI 0.2 component;
- `neo-common`, the shared spans and diagnostics;
- `neo`, the facade library and the `neo` command-line program.

Types and equality proofs are erased during code generation; proposition-enum
values remain ordinary values. Values are represented as heap blocks; closures
use a uniform unary calling convention. The generated component imports only
the WASI output streams needed for explicit `stdout::write` and
`stderr::write` calls.

## License

No license has been chosen for this project yet.
