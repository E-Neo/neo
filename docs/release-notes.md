# Release notes

## Self-hosted compiler

First self-hosted release of the Neo compiler. The artifact is a WASI 0.2
component that compiles the `stage1/` source tree without the Rust compiler.

### Artifact

| | |
| --- | --- |
| File | `neo-selfhosted.wasm` |
| Size | 597,051 bytes |
| `sha256` | `db5aaf61c6443ad26e57b35dd301e9adbb7b0f5f859cf16fee46ec449e8ffde2` |
| Runtime | wasmtime 49.0.4 (any WASI 0.2 runtime with component support) |

The hash is both Stage 2 and Stage 3: the released component reproduces itself
byte for byte.

### Running it

The component runs under wasmtime's default limits and needs only a preopened
directory:

```sh
wasmtime --dir . neo-selfhosted.wasm build examples/nat.neo -o nat.wasm
wasmtime nat.wasm
```

`scripts/neo.sh` is a thin wrapper that supplies the preopened directory.

The CLI is `neo build <source> [-o <output>]` (the output defaults to the input
name with `.wasm`). `neo <source>` is shorthand when no output is needed.
Failures print `error: ...` or `usage: ...` to stderr and exit 1. A `U32` or
`Ok(U32)` result from `main` becomes the exit status; the result is never
printed.

### Verification

From this repository, with the released component as the seed:

```sh
SEED=neo-selfhosted.wasm \
EXPECT_SHA256=db5aaf61c6443ad26e57b35dd301e9adbb7b0f5f859cf16fee46ec449e8ffde2 \
  scripts/bootstrap.sh target/neo-selfhosted.wasm
```

`scripts/bootstrap.sh` uses only `wasmtime`. It compiles `stage1/driver.neo`
until the compiler reproduces itself byte for byte, then re-runs the result
under wasmtime's default limits. The native gates are `cargo test`,
`cargo test --test stage1_fixpoint -- --ignored`, and the WASI clippy/build
targets.

### Notes

- Self-compilation peaks at about 420 MiB of resident memory and stays within
  wasmtime's default stack and memory limits.
- The corpus differential has no known gaps.
- Diagnostic wording is not part of the language contract and may differ from
  Stage 0.
- Language limitations are listed in
  [`docs/reference.md`](reference.md#17-limitations-and-not-yet-supported).
