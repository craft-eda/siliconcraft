# sc-def

## Purpose

Layer 1, see `xtask/layers.toml`. The DEF reader: scanner (`scan.rs`), parse model (`model.rs`), wiring reader (`wiring.rs`), scan-chain reader (`scanchains.rs`), reader (`read.rs`), construct table (`constructs.rs`), inventory of the LEF/DEF 5.8 and 6.0 references (`data/def-inventory.tsv`), and reader codes `DEF0001` to `DEF0019` (`codes.rs`). It has no database: the loader, annotator, route loader and writer are in `sc-io` (`def/`), which maps this parse model.

- Depends on `craft-api`, `craft-format` (spans, `ReadResult`, `Folds`, `lefdef`, construct table helpers) and `craft-text` (`num`). No other workspace crate, and no external crate.
- Codes use the prefix `DEF`, in `CODES`; numbers `DEF0001` to `DEF0019` are here and the others (`DEF0101` and up) are `sc-io`'s (a range rule in `xtask-stack/src/codes.rs` checks it). `DEF0002`, `DEF0005`, `DEF0006`, `DEF0010` and `DEF0013` are also raised by the loader in `sc-io`, which imports them from here.
- The `testing` feature exposes `fuzz` (the entry point and the seeds, for the `fuzz/` crate).
- Listed under `[readers] crates` in `xtask/layers.toml`. Design page: `design/platform/crate-layering.md`, `design/formats-and-io/def-import.mdx`.
- Test: `./dev cargo nextest run -p sc-def`.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- Every construct of the inventory is in the construct table as supported, ignored with a note, or error, and every row has an inventory entry. `tests/it/keywords.rs` and `cargo xtask coverage` check both directions and verify `INTRODUCED` against `new in 5.8`, `new in 6.0` and `removed in 6.0` notes.
- Accepts `VERSION` 5.7, 5.8 and 6.0. A construct outside the range `INTRODUCED` gives for the declared version is a folded warning (`DEF0008`).
- No declared section count is used to preallocate, and the reader never panics on file content. A text may be longer than 4 GiB: the reader and the model keep no 32-bit offset or count of it (`tests/it/large.rs`). A net of `SPECIALNETS` is read one path at a time (`Reader::piece`), never as one list of tokens, and the names of the wiring share their text (`model::Name`), because the wiring of one supply net can be most of a file.
- Ignored and unknown constructs give folded diagnostics, one per construct with a count (`DEF0003`, `DEF0004`).

## Recurring mistakes

- Anything the reader cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite.
- Do not add a dependency on `craft-db` or `sc-io` here.
