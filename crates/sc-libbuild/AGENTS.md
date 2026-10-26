# sc-libbuild

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-io`, its same-layer exception. Owns the lib build: it turns Liberty and LEF files (or a synthetic source) into a compiled library. `synthetic.rs` builds the library of a Bookshelf design from its masters (`bookshelf.rs`): one routing layer, one core site and a unit delay, with one Bookshelf unit as one micron. It covers merge, units, electrical data, cell families, functions, physical data, the delay fit and the `.sclib` encoding through `sc-db`.

- Codes use the prefix `LB`, in `codes::CODES` (`src/codes.rs`).
- Design pages: `library-identity.md`, `delay-model.md`, `bookshelf-masters.md`.

## Invariants

- The input hash is the build cache key. It covers the input files, the fit knobs and the tool version. The body digest is the library identity and does not depend on the tool version or the input paths.
- Cell LEF files are taken in order of the blake3 of their bytes, so file order changes nothing.
- The fit uses `libm`, so fits are the same bits on every host.
- `codes.rs` tests that every `LB` code is registered once, and `explanations_name_the_severity` checks that each explanation ends with the severity of its code.
- `tests/sky130.rs` builds a real library and needs `SC_SKY130_HD`, which `nix develop` sets.

## Recurring mistakes

- A new fit knob goes in `FitKnobs` (`fit.rs`) and its `canonical_bytes`, so `hash` in `build.rs` covers it. It gets a registry knob in `knobs.rs` as a semantic knob with a provenance, and a test like `knobs_change_input_hash` shows that it changes the hash.
- Anything the build cannot express gives an error or a folded note with its own code, never a quiet drop or rewrite.
