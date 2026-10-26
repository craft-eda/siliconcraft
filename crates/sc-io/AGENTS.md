# sc-io

## Purpose

Layer 2. Owns the readers for external formats: the Liberty reader (`liberty/`), the LEF reader (`lef/`), spans (`span.rs`), number parsing (`num.rs`), the construct tables and their coverage report (`coverage.rs`) and the shared codes (`codes.rs`).

- May depend on `sc-api` and `winnow`. It does not use `sc-db` or `sc-core`.
- May not depend on `sc-kernel`, `sc-libbuild`, `sc-app` or `sc-cli`.
- Its codes use the prefixes `IO`, `LEF` and `LIB` and are in `CODES`.
- The `testing` feature exposes `testdata` and `fuzz` to other crates' tests.

## Invariants

- A reader returns `ReadResult`: warnings and notes on success, at least one error on failure.
- Every construct of the published reference is in the construct table (`lef/constructs.rs`, `liberty/constructs.rs`) as supported, ignored with a note, or error. The inventories are `data/lef-inventory.tsv` and `data/liberty-inventory.tsv`. `cargo xtask coverage` fails when an inventory entry has no row or a row has no entry.
- Ignored and unknown constructs give folded diagnostics, one per construct with a count (`LEF0003`, `LEF0004`, `LIB0005`, `LIB0006`).
- Input over `u32::MAX` bytes gives `IO0001`. Spans are `u32` offsets.
- Nesting is capped at `MAX_DEPTH`; deeper input gives `LIB0002`.
- `tests/keywords.rs` checks the keyword tables.

## Recurring mistakes

- Readers never panic on file content and never allocate by a count read from the file.
- No silent defaults or silent changes. A value not given is stored as `None`, or as a published default with a note. Anything the reader cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite.
- If the published reference is not available locally, write nothing from memory. Open an issue for the gap.
- One meaning per diagnostic code. Add a code instead of widening an explanation.
- Notes are folded, and diagnostics carry codes and spans.
- Determinism: no `HashMap` iteration order in any output; floats exact.
- Tests must be able to fail. Assert codes and message details; a test that only counts diagnostics is not a test.
- No vendor names in code, messages or docs; use `GLOSSARY.md`.

## Commands

- Tests: `nix develop -c cargo nextest run -p sc-io`
- Full gate: `nix develop -c cargo xtask ci`
