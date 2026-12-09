# Stage 1

The self-hosted Neo compiler, written in Neo. Stage 0 (Rust) builds it; once it
runs as a WASI 0.2 component it compiles its own source tree, and the fixpoint
is `sha256(Stage 2) == sha256(Stage 3)`.

## Layout

- `kernel/`: the trusted kernel. Terms and values, evaluation, quoting,
  conversion, inference and checking, match refinement, positivity,
  termination, primitive operations, equality, and `IO`.
- `frontend/`: lexer, parser, surface AST, resolver, and the file-module
  loader. `loader.neo` expands `mod name;` from `name.neo` or
  `name/mod.neo`, relative to the declaring file.
- `elab/`: the elaborator, prelude tables, implicit-argument inference, and
  lowering of surface terms to kernel terms.
- `codegen/`: LEB128 and wasm sections, instruction lowering, the generated
  runtime, and splicing the frozen component shell.
- `driver.neo`: the CLI. `neo build <source> [-o <output>]` compiles a program;
  `neo <source>` writes `<source>.wasm`. Diagnostics go to stderr and exit
  with status 1.
- `tests/` and `tests_main.neo`: test-only Neo checks. They are not part of the
  compiler and must stay under `stage1/tests`.

Compiler modules use only the standard library and the prelude. Every file
stays at or below 1000 lines (`tests/stage1_style.rs`).

## Build and run

From the repository root, build the seed with the native compiler:

```sh
cargo run -- build stage1/driver.neo -o target/seed.wasm
```

Then run it as a component. The seed comes from the native backend, which does
not emit tail calls, so give it a larger stack for the first build:

```sh
wasmtime -W max-wasm-stack=536870912 \
  --dir . target/seed.wasm build stage1/driver.neo -o target/s2.wasm
```

The resulting self-hosted compiler runs under wasmtime's default limits:

```sh
wasmtime --dir . target/s2.wasm build stage1/driver.neo -o target/s3.wasm
```

`scripts/neo.sh` is a thin wrapper that supplies the preopened directory. To
reproduce a release from a downloaded seed and verify the published hash, use
`scripts/bootstrap.sh` (see [`docs/bootstrap.md`](../docs/bootstrap.md)).

## Language coverage

Stage 1 currently supports the original language plus:

- `struct` declarations in record (`{ x: T }`) and tuple (`(x: T)`) form;
- record literals with fields in any order;
- positional and named field reads (`p.0`, `p.x`), including nested reads;
- positional patterns for structs;
- parameterised structs and generic field reads.

A struct lowers to a one-constructor enum. Record literals are reordered before
resolution, and field reads lower to generated per-field accessor functions, so
the kernel and code generator need no struct-specific term forms.

Still unsupported in Stage 1 (Stage 0 has them):

- `type` aliases;
- n-ary tuples;
- mutation: `let mut`, `&mut` parameters and receivers, assignment,
  `field_set`, and `array_set`;
- `.clone()` and strict move/borrow checking;
- record patterns such as `Point { x, y }` (Stage 0 also lacks these).

## Gates

- `cargo test`: frontend, elaboration, codegen, loader, and style checks.
- `cargo test --test stage1_fixpoint -- --ignored`: builds S1, requires S2 and
  S3 to be byte-identical, checks that file-module and expanded-source
  compilation agree, and runs the corpus differential with no known gaps.
- `scripts/bootstrap.sh`: the same fixpoint from a released seed with only
  `wasmtime`.
