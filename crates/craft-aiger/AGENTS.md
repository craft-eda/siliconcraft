# craft-aiger

## Purpose

Layer 1, see `xtask/layers.toml`. Reads and writes AIGER 1.9 (ASCII and binary): the model (`model.rs`: `Aig`, `AigAnd`, `AigLatch`, `Reset`, `Symbol`, `Format`), the strict reader (`read.rs`), the deterministic writer (`write.rs`) and the construct table (`constructs.rs`). It knows no Bit IR and no database: `craft-bit` converts between an `Aig` and its modules, and the equivalence checker reads and writes `Aig`s directly.

- Depends on `craft-api` only; `proptest` is a dev-dependency.
- Codes use the prefix `BIT` (`BIT0201` to `BIT0214` for the reader, `BIT0301`, `BIT0304` and `BIT0305` for the writer), in `CODES` (`src/codes.rs`). `BIT0302` and `BIT0303` belong to the conversions in `craft-bit`.
- The AIGER inventory is `data/aiger-inventory.tsv`; `cargo xtask coverage` checks it against `src/constructs.rs`.
- Design page: `design/frontend-and-synthesis/bit-ir.mdx`.
- Test: `./dev cargo nextest run -p craft-aiger`.

## Invariants

- The reader is strict and allocates by input size, never by header counts (`craft-bit/tests/alloc.rs` asserts this with `craft-alloc-probe`). It never panics on file content.
- The writer is deterministic.

## Recurring mistakes

- An AIGER construct that is not read gets a row in the construct table and the inventory, never a quiet drop.
- Do not add a dependency on a workspace crate other than `craft-api`: the equivalence checker (the equivalence crates, see `xtask/AGENTS.md`) uses this crate, for its trace check among others.
