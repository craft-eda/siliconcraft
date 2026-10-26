# sc-frontend

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-kernel` and `sc-worker`, its same-layer exceptions. Owns the RTL frontend: the `rtl` checkpoint extension, the slang exchange, the construct table and the lowering to the Word IR.

- Depends on `sc-api`, `sc-word` (width limit) and `sc-worker` (the exchange trait). The `testing` feature exposes the exchange builder (`exchange::build`) and the fuzz entry point (`fuzz`) to other crates' tests and to `fuzz/`.
- Codes use the prefix `RTL`, in `CODES` (`src/codes.rs`).
- Test: `nix develop -c cargo nextest run -p sc-frontend`.

## Invariants

- The exchange reader never panics on its input.
- Every construct record is classified: supported, ignored with a note, or error.
- Lowering writes nothing to the design when it fails.
- No `HashMap` iteration order reaches an output.
