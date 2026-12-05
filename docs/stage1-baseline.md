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

- The lexer runs in 1000-byte chunks and flattens per-chunk token lists, so
  large sources no longer require a large Nat literal or one reverse over the
  whole token stream.
- The frontend entry still uses a fixed parser fuel of 2000. That is enough
  for every current Stage 1 source, but it is a ceiling; a stepwise parser is
  needed before the sources grow much larger.
- Nat literals above roughly 2000 still overflow the native elaborator stack.
- Stage 1 self-compiles and the Stage 2/Stage 3 hash fixpoint is gated by
  `tests/stage1_fixpoint.rs` (`scripts/bootstrap.sh` runs it and installs the
  verified Stage 2 component). The corpus differential is a ratchet with a
  recorded `KNOWN_GAPS` list.
