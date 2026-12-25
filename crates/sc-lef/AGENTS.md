# sc-lef

## Purpose

Layer 1, see `xtask/layers.toml`. The LEF reader: scanner (`scan.rs`), parse model (`model.rs`, `route_model.rs`, `rules_model.rs`), routing rules (`rules.rs`), `LEF58_*` property rules (`lef58.rs`, the routing layer spacing tables in `lef58_spacing.rs`), antenna rules (`antenna.rs`), reader (`read.rs`), construct table (`constructs.rs`), inventory of the LEF/DEF 5.8 and 6.0 references (`data/lef-inventory.tsv`), and reader codes `LEF0001` to `LEF0016` (`codes.rs`). It has no database: `sc-libbuild` maps this parse model into the compiled library.

- Depends on `sc-api`, `sc-format` (spans, `ReadResult`, `check_len`, `Folds`, `lefdef`, construct table helpers), `sc-text` (`num`) and `serde_json`. No `sc-db` or `sc-io` dependency.
- Codes use the prefix `LEF`, in `CODES` (`LEF0001` to `LEF0016`).
- The `testing` feature exposes `fuzz` (the entry point and the seeds, for the `fuzz/` crate).
- Listed under `[readers] crates` in `xtask/layers.toml`. Design pages: `design/platform/crate-layering.md`, `design/routing/rule-data.md`.
- Test: `nix develop -c cargo nextest run -p sc-lef`.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- Every construct of the inventory is in the construct table as supported, ignored with a note, or error, and every row has an inventory entry. `tests/it/keywords.rs` and `cargo xtask coverage` check both directions and verify `INTRODUCED` against `new in 5.8`, `new in 6.0` and `removed in 6.0` notes.
- Accepts `VERSION` 5.7, 5.8 and 6.0. A construct outside the range `INTRODUCED` gives for the declared version is a folded warning (`LEF0007`); missing or other versions give one note only when a ranged construct is met (`LEF0008`, `LEF0009`).
- No declared count is used to preallocate, and the reader never panics on file content. Input over `u32::MAX` bytes gives `IO0001`. Spans are `u32` offsets into the file.
- Ignored and unknown constructs give folded diagnostics, one per construct with a count (`LEF0003`, `LEF0004`).

## Recurring mistakes

- Anything the reader cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite.
- Do not add a dependency on `sc-db` or `sc-io` here.
