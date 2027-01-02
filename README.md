# Neo

Neo is a dependently typed, total programming language with a small trusted
proof kernel. It compiles to WebAssembly components that run on WASI 0.2.

The repository has two compilers:

- `boot/` — Stage 0, the Rust bootstrap compiler. It builds Stage 1 and stays
  frozen as the reference implementation.
- `src/` — Stage 1, the self-hosted compiler written in Neo. Stage 1 compiles
  itself to Stage 2, and Stage 2 reproduces itself byte-for-byte as Stage 3.

Language and compiler tests live under `src/tests/`, `src/kernel_checks/`,
and the top-level `src/test_*_wrappers.neo` modules, and run through the
self-hosted `neo test` harness. The cross-compiler fixpoint and the corpus
differential are checked by `scripts/fixpoint.sh`.

## Layout

```text
boot/                     Stage 0 Rust compiler
  src/                    CLI and library entry points
  crates/                 kernel, frontend, codegen, host, common
src/                      Stage 1 Neo compiler
  driver.neo              CLI
  kernel/                 trusted kernel
  frontend/               lexer, parser, resolver, module loader
  elab/                   elaborator and prelude tables
  codegen/                WebAssembly component emitter
  tests/                  diagnostics, cfg, runtime, trait tests and corpus
  kernel_checks/          kernel boundary/eval/check/fuzz test helpers
  test_*_wrappers.neo     subsystem test wrappers
  tests_main.neo          full `neo test` entry point
  tests_{std,frontend,elab,kernel,codegen}.neo
                          targeted unit-test roots
scripts/                  bootstrap, fixpoint, test, style, and runtime helpers
```

The Rust workspace root is `boot/`; run Cargo commands from that directory.

## Building the bootstrap compiler

```sh
cd boot
cargo build --release
```

## Building Stage 1

Build the seed with the Rust compiler:

```sh
mkdir -p target
(cd boot && cargo run -- build ../src/driver.neo -o ../target/seed.wasm)
```

The seed is a WASI 0.2 component. Compile the Neo compiler source with it:

```sh
wasmtime -W max-wasm-stack=536870912 \
  --dir . target/seed.wasm build src/driver.neo -o target/neo-selfhosted.wasm
```

The self-hosted compiler then runs under wasmtime's default limits:

```sh
wasmtime --dir . target/neo-selfhosted.wasm build src/driver.neo -o target/s3.wasm
```

`scripts/neo.sh` is a thin wrapper around the self-hosted component.

## Tests

```sh
bash scripts/fixpoint.sh
```

This builds Stage 0 and Stage 1, requires S2 and S3 to be byte-identical, runs
the whole corpus through Stage 0, S2, and S3, requires all three to agree on
the expected verdict, checks Stage 0's rejection message, validates accepted
output, executes accepted corpus programs under default wasmtime limits,
exercises `neo fmt` and `neo lint` over the whole compiler source and
directory fixtures, recompiles and runs the formatted test suite, and enforces
the 1000-line limit on every Neo source file. The corpus manifest is
`path<TAB>verdict` or `path<TAB>reject<TAB>message`.

Run the Neo test suite:

```sh
bash scripts/test.sh
```

The script compiles `src/tests_main.neo` with the self-hosted compiler under
an explicit stack and memory envelope, then runs the generated test component
under wasmtime's defaults. For faster iteration, pass a targeted entry:

```sh
bash scripts/test.sh src/tests_kernel.neo
```

The targeted roots compile only the subsystem dependency prefix needed for
their tests, while the default suite remains the full integration gate.

`assert_eq` reports the failing test and source location, and every test still
runs. A `U32` or `Ok(U32)` result from `main` becomes the process exit status;
the value itself is never printed.

Run seeded differential fuzzing between Stage 0 and the self-hosted compiler:

```sh
bash scripts/fuzz.sh [cases] [seed]
```

The fuzzer generates deterministic programs from a seed, requires Stage 0 and
S2 to agree on accept/reject verdicts, and compares both the exit status and
combined stdout/stderr bytes of accepted programs. It uses the Stage 0 binary and self-hosted component produced by
`scripts/fixpoint.sh`. Run a multi-seed sweep with:

```sh
bash scripts/fuzz-sweep.sh [cases-per-seed] [seed ...]
```

Run the full independent verification gate:

```sh
bash scripts/verify-goal.sh
```

This runs the independent kernel checker boundary and acceptance/rejection
tests, the full fixpoint and corpus differential, the browser compiler site
build, and the site checks. The site checks validate the generated Wasm and
browser ABI, compile and execute every playground example, and drive the built
playground in headless Chrome or Chromium. Set `CHROME_BIN` when the browser
is not on a default path.

## Language server

The self-hosted toolchain includes a stdio Language Server Protocol server:

```sh
bash scripts/neo.sh lsp --stdio
```

It supports the initialize/shutdown lifecycle, full-text document
synchronization, parse/elaboration diagnostics, formatting, full semantic
tokens, completion, and hover. The browser playground uses the same LSP
engine through a WebAssembly ABI instead of a separate JavaScript
implementation. `scripts/check-lsp.sh` drives the CLI server over JSON-RPC,
and the site checks exercise the same engine through the browser ABI and
playground UI.

## Browser playground

The static playground source lives in `site/` and compiles pure Neo programs
in the browser with the self-hosted compiler built for the `web` target:

```sh
bash scripts/build-site.sh
bash scripts/check-site.sh
```

The first command writes the generated site to the ignored `target/site/`
directory. The deployed site contains only `index.html`, `index.js`, the Neo
examples, and the generated `neo.wasm`; it has no runtime npm or framework
dependencies. The browser compiler emits import-free Wasm modules, exports
`neo_run` for command programs, exposes the shared LSP session ABI, and runs
programs in a worker with a timeout. The Node site smoke test checks the LSP
lifecycle and language features, token-table losslessness, category bounds,
source coverage, and malformed-input handling across the corpus and seeded
random bytes. The browser smoke test covers LSP diagnostics, formatting,
completion, hover, semantic highlighting, example loading and execution, Wasm
download, the worker timeout path, responsive layout, and dark mode.

## Testing and verification configuration

Unit tests and proofs can live beside the code they check using Rust-style
conditional configuration:

```neo
#[cfg(test)]
mod tests;

#[cfg(theorem)]
mod theorems;
```

`#[cfg(test)]` items are loaded for `neo test`; `#[cfg(theorem)]` modules are
loaded and checked by `neo verify`, which runs elaboration and kernel
checking without producing a runtime component. A verification manifest can
mount only the module dependency closure needed for a verification target,
for example `neo verify --summary --manifest src/verify_targets.manifest` for
the compiler's logic and lexer theorems. Malformed target lines, duplicate
module or source paths, and manifests without targets are rejected. `#[test]` marks test entries
and `#[theorem]` marks intentional theorem goals, without acting as cfg gates
themselves. Normal `neo build` skips disabled test/theorem modules before
loading their files. `neo lint` parses every cfg-enabled item so test and proof
modules are checked for syntax and lint findings too. Standalone files
named `theorems.neo` are parsed in proof-module context by `neo lint`, so
their private proof helpers are analyzed directly. The internal
`#[cfg(build)]` gate keeps the trait-expansion engine in the native compiler
build while excluding it from the generated test program's self-compile
footprint.

`neo lint` analyzes proof declarations and reports unreachable private proof
helpers (`unused-proof`), duplicate theorem statements
(`duplicate-theorem`), trivial theorem statements (`trivial-theorem`), and
unused theorem parameters (`unused-theorem-parameter`). `neo verify` checks
only elaboration and kernel proof terms; it does not run lint.
`neo verify --summary` prints the number of theorem modules, theorems, and
proof helpers. For the compiler verification targets use
`neo verify --summary --manifest src/verify_targets.manifest`.

Static traits are expanded before ordinary name resolution. Trait
declarations list method signatures, `impl Trait[Type]` blocks provide static
implementations, and bounded generic parameters such as `[T: Eq]` receive
implicit dictionary parameters filled from the concrete type argument at each
call site. Inherent methods take precedence over trait aliases, duplicate
impls and missing impls are rejected, and trait-qualified calls can select an
implementation explicitly. Trait declarations are not runtime values, and no
trait objects or associated types are part of this layer. The runtime std
trait module in `src/std/traits.neo` defines `Eq` and `Ord` plus concrete
instances for `U32`, `Bool`, and `Nat`, with bounded generic helpers exercised
by the co-located std tests.

Runtime standard-library helpers live under `src/std` and expose surface
modules for Boolean selectors, U32 comparison wrappers (U64 is not currently a
primitive type), Nat, List, Option,
Result, Bytes, and String operations used by compiler modules and tests. Shared verification lemmas live in `src/logic/mod.neo` and are loaded
only in theorem configuration. The lexer's co-located `theorems.neo` checks ASCII
character-class boundaries, equality transport, symbolic universal
specification lemmas over all U32 values, concrete byte-literal suffix and
marker-bound checks, extended abstract scanner transition invariants over
arbitrary symbol streams, universal consumed-length invariants for
whitespace and identifier scanning, scanner start-symbol rejection, and
skip-space and identifier-tail idempotence. The manifest target checks 170
theorems across the std, logic, lexer, and lossless token-map theorem modules
without loading unrelated compiler modules. The token-map proofs pin the
nineteen browser category codes, prove the token accessors, and check
list-level span coverage, category range, reconstruction, and twelve-byte
record encoding. Executable frontend and browser ABI tests check the actual
scanner over valid source, malformed fallback input, corpus files, and seeded
random bytes. These proofs cover the listed properties; they are not a
mechanized correctness proof of the entire compiler implementation. Theorem-only standard-library trait laws in
`src/logic/trait_laws.neo` prove reflexivity, symmetry, and transitivity of the
Bool and Nat equality instances, plus reflexivity, transitivity, and
antisymmetry of Nat ordering, without coupling proof obligations to runtime
modules. The logic theorem module in `src/logic/theorems.neo` proves
commutativity, associativity, and distributivity laws for conjunction and
disjunction. The std theorem module in `src/std/theorems.neo` proves symbolic
Boolean selector identities and Boolean algebra laws, Nat addition
identities, associativity, and commutativity, Nat multiplication zero and
one laws, and concrete Bytes length, indexing, slicing, and concatenation
refinements.

## Formatting and linting

The self-hosted compiler includes a canonical formatter and a parse-based
linter. Both accept `.neo` files and directories (directories are traversed
recursively; only `.neo` files are processed by directory walks):

```sh
neo fmt [--check] [--stdout] <path>...
neo lint <path>...
```

`neo fmt` prints the formatted program to stdout with `--stdout`, checks
whether inputs are already canonical with `--check`, and otherwise rewrites
files in place. `neo lint` never writes files; it reports findings and parse
errors on stderr. Proof-aware findings use the same source diagnostics as
other lint warnings. Diagnostics and findings go to stderr, and a nonzero
status is returned when a file needs formatting under `--check`, when lint
reports a finding or parse error, or when an input cannot be processed.

Compiler diagnostics include source locations and span labels; type mismatch
diagnostics include expected and found type names where available, and code
generation failures point to the enclosing function declaration.


## Requirements

- Rust stable with the `wasm32-wasip2` target, `rustfmt`, and `clippy`.
- wasmtime 49 or newer with WASI 0.2 component support.
- wasm-tools (optional; the fixpoint script validates output when present).
- Node.js 22 or newer and Chrome or Chromium for the browser site smoke test.
