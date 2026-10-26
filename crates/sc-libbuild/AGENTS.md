# sc-libbuild

## Purpose

Layer 2. Owns the lib build: it turns Liberty and LEF files (or a synthetic Bookshelf source) into a compiled library. It covers merge, units, electrical data, cell families, functions, physical data, the delay fit and the `.sclib` encoding through `sc-db`.

- May depend on `sc-api`, `sc-core`, `sc-db`, `sc-io` (same layer, listed in `xtask/layers.toml`), `blake3` and `libm`.
- May not depend on `sc-kernel`, `sc-app` or `sc-cli`.
- Its codes use the prefix `LB` and are in `codes::CODES` (`src/codes.rs`).

## Invariants

- The input hash is the build cache key. It covers the input files, the build knobs and the tool version. The body digest is the library identity and does not depend on the tool version or the input paths.
- LEF file order does not change the input hash or the library: files are taken in order of the blake3 of their bytes.
- The fit uses `libm` (pure-Rust `ln` and `pow`), so fits are the same bits on every host.
- `codes.rs` tests that every `LB` code is registered once and the table has no gaps.
- `tests/sky130.rs` builds a real library end to end.

## Recurring mistakes

- No silent defaults or silent changes. A value not given is stored as `None`, or as a published default with a note. Anything the build cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite.
- One meaning per diagnostic code. Add a code instead of widening an explanation.
- Algorithms and defaults cite a publication or our own measurement (`literature:`, `measured:`, `proposed`). No vendor names.
- Determinism: no `HashMap` iteration order in any output, IDs in creation order, floats written exactly, `-0.0` normalised, canonical encodings only.
- A new knob changes the input hash. Declare it, so the cache key covers it.
- Tests must be able to fail. Write them first and see them fail, or prove them with a mutation. Assert codes and message details.

## Commands

- Tests: `nix develop -c cargo nextest run -p sc-libbuild`
- Full gate: `nix develop -c cargo xtask ci`
