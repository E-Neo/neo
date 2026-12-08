# Release notes

## Self-hosted compiler

First self-hosted release of the Neo compiler. The artifact is a WASI 0.2
component that compiles the `stage1/` source tree without the Rust compiler.

### Artifact

| | |
| --- | --- |
| File | `neo-selfhosted.wasm` |
| Size | 2,779,256 bytes |
| `sha256` | `248b1f98cb9372bfeee6c1cc633d1cda85f02d85db00c1c16acf3160c6b95567` |
| Runtime | wasmtime 49.0.4 (any WASI 0.2 runtime with component support) |

The hash is both Stage 2 and Stage 3: the released component reproduces itself
byte for byte.

### Running it

The component needs a 512 MiB wasm stack and a preopened directory:

```sh
wasmtime -W max-memory-size=2147483648 -W max-wasm-stack=536870912 \
  --dir . neo-selfhosted.wasm build examples/nat.neo -o nat.wasm
wasmtime nat.wasm
```

`scripts/neo.sh` supplies these flags. Without the stack size the component
traps while elaborating.

The CLI is `neo build <source> [-o <output>]` (the output defaults to the input
name with `.wasm`). `neo <source>` is shorthand when no output is needed.
Failures print `error: ...` or `usage: ...` to stderr and exit 1. A `U32` or
`Ok(U32)` result from `main` becomes the exit status; the result is never
printed.

### Verification

From this repository, with the released component as the seed:

```sh
SEED=neo-selfhosted.wasm \
EXPECT_SHA256=248b1f98cb9372bfeee6c1cc633d1cda85f02d85db00c1c16acf3160c6b95567 \
  scripts/bootstrap.sh target/neo-selfhosted.wasm
```

`scripts/bootstrap.sh` uses only `wasmtime`. It compiles `stage1/driver.neo`
twice and requires the two components to be byte-identical. The native gates
are `cargo test`, `cargo test --test stage1_fixpoint -- --ignored`, and the
WASI clippy/build targets.

### Notes

- Self-compilation peaks at about 1.33 GiB of resident memory; the enforced
  limit is 1536 MiB.
- The corpus differential has no known gaps.
- Diagnostic wording is not part of the language contract and may differ from
  Stage 0.
- Language limitations are listed in
  [`docs/reference.md`](reference.md#17-limitations-and-not-yet-supported).
