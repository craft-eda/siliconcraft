# sc-bookshelf

## Purpose

Layer 1, see `xtask/layers.toml`. The Bookshelf reader: a line scanner (`scan.rs`), the parse model (`model.rs`), typed readers per file kind (`read.rs`), the masters of a design (`masters.rs`: nodes grouped by size and pin offsets), `scale_advice` (`advice.rs`: the hint for a length that is not whole DBU), the construct table (`constructs.rs`), the inventory of the Limbo grammar and the DAC 2012 route fields (`data/bookshelf-inventory.tsv`) and the reader codes `BKS0001` to `BKS0007`, `BKS0110` to `BKS0112` and `BKS0118` (`codes.rs`). It has no database: the loader that stores a design (`bookshelf/load.rs`) and the writer (`bookshelf/write.rs`) are in `sc-io`, which maps this parse model.

- Depends on `sc-api`, `sc-format` (spans, `ReadResult`, `check_len`, the construct table helpers), `sc-core` (the unit types for `scale_advice`) and `sc-text` (`Num`). No other workspace crate, and no external crate.
- Codes use the prefix `BKS`, in `CODES`; the numbers above are here and the others are `sc-io`'s (a range rule in `xtask-stack/src/codes.rs` checks it).
- The `testing` feature exposes `fuzz` (the entry point and the seeds, for the `fuzz/` crate).
- Algorithm crates use this crate in tests only (`sc-place`, `sc-steiner`); `sc-libbuild`, `sc-cmd-io` and `xtask-stack` use it as readers, and the `fuzz/` crate runs its entry point. Design page: `design/platform/crate-layering.md`.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- Every construct of the inventory is in the construct table as supported, ignored with a note, or error, and every row has an inventory entry. Rows the references do not list are `extra` entries with a reason. `tests/it/keywords.rs` and `cargo xtask coverage` check both directions.
- Recursion and counts: no declared count is used to preallocate, and the reader never panics on file content. Input over `u32::MAX` bytes gives `IO0001`. Spans are `u32` offsets.
- Ignored and unknown constructs give folded diagnostics, one per construct and file kind with a count (`BKS0003`, `BKS0004`).

## Recurring mistakes

- Anything the reader cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite. A value not given is stored as `None`, or as a published default with a note.
- Do not add a dependency on `sc-db` or `sc-io` here. The masters (`masters.rs`) are plain data; the library set built from them is in `sc-libbuild`.
- Design page: `design/formats-and-io/bookshelf-masters.mdx`.
