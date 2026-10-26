# sc-io

## Purpose

Layer 2, see `xtask/layers.toml`. Owns the readers for external formats: the Liberty reader (`liberty/`), the LEF reader (`lef/`), spans (`span.rs`), number parsing (`num.rs`), the construct tables and coverage report (`coverage.rs`) and the codes (`codes.rs`).

- Depends on `sc-api`, `serde_json` and `winnow`.
- Codes use the prefixes `IO`, `LEF` and `LIB`, in `CODES`.
- The `testing` feature exposes `testdata` and `fuzz` to other crates' tests.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- Every construct of the published reference is in the construct table (`lef/constructs.rs`, `liberty/constructs.rs`) as supported, ignored with a note, or error. Inventories are `data/lef-inventory.tsv` and `data/liberty-inventory.tsv`.
- `tests/keywords.rs` and `cargo xtask coverage` check that inventory entries and construct rows match in both directions.
- Ignored and unknown constructs give folded diagnostics, one per construct with a count (`LEF0003`, `LEF0004`, `LIB0005`, `LIB0006`).
- Input over `u32::MAX` bytes gives `IO0001`. Spans are `u32` offsets.
- Nesting is capped at `MAX_DEPTH`; deeper input gives `LIB0002`.

## Recurring mistakes

- Anything the reader cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite. A value not given is stored as `None`, or as a published default with a note.
- If the published reference is not available locally, write nothing from memory. Open an issue for the gap.
- Diagnostics carry codes and spans, and notes are folded.
