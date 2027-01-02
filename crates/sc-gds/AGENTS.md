# sc-gds

## Purpose

Layer 1, see `xtask/layers.toml`. The GDSII stream parts that need no database: `rec.rs` the records and the 8-byte real, `layermap.rs` and `constructs.rs` the reader of the KLayout technology file (the layer map), `cells.rs` the scanner of the cell streams (`CellFile`, `CellLib`, `stand_in`), `parse.rs` a reader of elements for tests, the inventory `data/gds-layermap-inventory.tsv` and the codes `GDS0001` to `GDS0007` and `GDS0010` (`codes.rs`). The plan and the chunk encoder of the stream of a design (`gds/write.rs`) are in `sc-io`, which reaches this crate through crate-private aliases and imports `GDS0004`, `GDS0007` and `GDS0010`.

- Depends on `craft-api`, `craft-format` (`ReadResult`, the construct table helpers and coverage) and `roxmltree` (the technology file is XML). No other workspace crate. `craft-testdata` is a dev-dependency (the technology files of the two platforms).
- Codes use the prefix `GDS`, in `CODES`; the numbers above are here and the others are `sc-io`'s (a range rule in `xtask-stack/src/codes.rs` checks it).
- `sc-cmd-io` (`io.write_gds`) and `xtask-stack` use it. Design page: `design/formats-and-io/gds-stream-out.md`, layering `design/platform/crate-layering.md`.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- The layer map inventory cites the two technology files of the ORFS platforms (the KLayout reference is not held, so the meaning of an element comes from those files and the table says what the writer uses). Every element is in the construct table as supported, ignored with a note, or error, and every row has an inventory entry; `tests/it/keywords.rs` and `cargo xtask coverage` check both directions.
- The cell scanner and `parse.rs` never panic on their input.

## Recurring mistakes

- The files of `crates/sc-io/testdata/gds/` stay where the help examples name them; tests take them from `craft-testdata` (`SKY130HD_LYT`, `ASAP7_LYT`).
- Do not add a dependency on `craft-db` or `sc-io` here.
