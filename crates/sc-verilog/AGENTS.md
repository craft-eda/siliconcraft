# sc-verilog

## Purpose

Layer 1, see `xtask/layers.toml`. The structural Verilog reader: a scanner (`scan.rs`), the parse model (`model.rs`), the reader (`read.rs`), the construct table (`constructs.rs`), the inventory of IEEE Std 1800-2023 (`data/verilog-inventory.tsv`) and the reader codes `VLG0001` to `VLG0007` (`codes.rs`). It has no database: the loader that joins nets and ties constants, and the writer, are in `sc-io` (`verilog/load.rs`, `verilog/write.rs`), which maps this parse model.

- Depends on `sc-api` and `sc-format` (spans, `ReadResult`, `check_len`, `MAX_DEPTH`, the construct table helpers). No other workspace crate, and no external crate.
- Codes use the prefix `VLG`, in `CODES`; numbers `VLG0001` to `VLG0007` are here and the others are `sc-io`'s (a range rule in `xtask-stack/src/codes.rs` checks it). `VLG0005` and `VLG0006` are also raised by the loader, which imports them from here.
- The `testing` feature exposes `fuzz` (the entry point and the seeds, for the `fuzz/` crate).
- The checker crates (`sc-equiv-*`) may use this crate and never `sc-io`. Design page: `design/platform/crate-layering.md`.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure; the first error ends the read.
- Every construct of the inventory is in the construct table as supported, ignored with a note, or error, and every row has an inventory entry. The inventory cites IEEE Std 1800-2023 by clause and printed page and lists all 248 reserved keywords of Annex B and the compiler directives of clause 22. Rows the reference does not list are `extra` entries with a reason. `tests/it/keywords.rs` and `cargo xtask coverage` check both directions.
- Recursion is bounded by `MAX_DEPTH`, no declared count is used to preallocate, and the reader never panics on file content. Input over `u32::MAX` bytes gives `IO0001`. Spans are `u32` offsets into the file.
- Ignored and unknown constructs give folded diagnostics, one per construct with a count (`VLG0003`).

## Recurring mistakes

- Anything the reader cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite.
- If the published reference is not available locally, write nothing from memory. Open an issue for the gap.
- Do not add a dependency on `sc-db` or `sc-io` here: the equivalence checker reads this crate.
- Design page: `design/formats-and-io/verilog-netlists.mdx`.
