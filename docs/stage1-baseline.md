# Stage 1 baseline

Recorded at the start of the Phase 0 harness work.

## Commands

```sh
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo clippy --target wasm32-wasip2 --all-targets -- -D warnings
cargo test
cargo build --target wasm32-wasip2
cargo run --quiet -- stage1/kernel/run.neo   # 43
cargo run --quiet -- stage1/frontend/run.neo # 6
```

## Harness

- `tests/stage1_kernel.rs`: kernel slices, refinement differential, component run.
- `tests/stage1_frontend.rs`: arithmetic probe, codegen, driver, shell splice,
  full lexer differential, full parser acceptance differential.
- `tests/stage1_self.rs`: source chunking and the frontend entry point.

## Known limits

- The frontend entry uses a fixed fuel of 2000. Nat literals above roughly
  2000 overflow the native elaborator stack, and the wasm stack is smaller.
- A flat `List[U32]` traversal over a full Stage 1 source recurses once per
  byte and overflows. Source conversion must become a stepwise/chunked state
  machine before Stage 1 can parse its own sources.
- Stage 1 self-compilation and the Stage 2/Stage 3 fixpoint harness are not
  available yet.
