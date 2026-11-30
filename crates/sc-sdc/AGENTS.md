# sc-sdc

## Purpose

Layer 1, see `xtask/layers.toml`. The SDC reader and writer: parse model (`model.rs`), scanner (`scan.rs`), Tcl-subset evaluator (`eval.rs`), command parsers (`cmds.rs`), reader (`read.rs`), writer (`write.rs`), port-count helper (`ports.rs`), scope/separator helpers (`scope.rs`), construct table (`constructs.rs`), inventory of the SDC 2.2 application note (`data/sdc-inventory.tsv`), and codes (`codes.rs`). It has no database: `sc-io::sdc` maps between this parse model and `sc_db::constraints` and builds `PortNames` from a `sc_db::Design`.

- Depends on `sc-api`, `sc-core` (`hier_name`, `port_bit_names`), `sc-format` (spans, `ReadResult`, `check_len`, `MAX_DEPTH`, construct table helpers), `sc-text` (`glob`, `num`) and `serde_json`. No `sc-db` or `sc-io` dependency.
- Codes use the prefix `SDC`, in `CODES`.
- The `testing` feature exposes `fuzz` (the entry point and the seeds, for the `fuzz/` crate).
- Listed under `[readers] crates` in `xtask/layers.toml`. Design pages: `design/platform/crate-layering.md`, `design/formats-and-io/sdc-reader.mdx`, `design/timing/constraint-model.md`.
- Test: `nix develop -c cargo nextest run -p sc-sdc`.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- Every construct of `data/sdc-inventory.tsv` is in `CONSTRUCTS` as supported, ignored with a note (`SDC0003`), warned (`SDC0015`, `Support::Warned`), or error, and every row has an inventory entry. `tests/it/keywords.rs` and `cargo xtask coverage` check both directions.
- The constraint model holds no current instance and no hierarchy separator: the reader rewrites names to flat `/` paths and refuses ambiguous cases with `SDC0016` and `SDC0017`.
- Input over `u32::MAX` bytes gives `IO0001`. Spans are `u32` offsets. The reader never panics on file content.

## Recurring mistakes

- Anything outside the supported Tcl subset or that could leave timing optimistic is an error or a tracked `SDC0015` warning, never silently evaluated to a nearby value.
- Do not add a dependency on `sc-db` or `sc-io` here.
