# sc-equiv-model

## Purpose

Layer 3, see `xtask/layers.toml`. The equivalence model: the IR, the x rules, bit-blasting, the sequential rules, clock gate recognition, the miter and the cover model, and library cell models. Codes `EQV0300` to `EQV0399`.

## Dependency rule

- It may depend on the crates of its group: `sc-equiv-aig`. It may also depend on external crates that pass `cargo deny`, and on `sc-api`, `sc-core`, `sc-io` and `sc-db` (`sc-mmap` only through `sc-db`, never directly).
- Forbidden, directly or through any other crate: `sc-frontend` (and `workers/slang`), `sc-word`, `sc-bit`, `sc-synth`, `sc-check`, `sc-sat`, `sc-kernel`, `sc-worker`, `sc-libbuild`, `sc-timing`, `sc-floorplan`, `sc-place`, `sc-app`, `sc-cli` and the UI crates.
- Two checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the dependency closure of every `sc-equiv*` crate, dev-dependencies of the crate itself included, and a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the allowed set, and for `include!` or `#[path]` that leave the crate.
- Briefs for this crate contain no frontend, Word IR, Bit IR or synthesis code. Do not open `crates/sc-frontend`, `crates/sc-word`, `crates/sc-bit`, `crates/sc-synth`, `crates/sc-check`, `crates/sc-sat` or `workers/`.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-model`
- It never uses `sc-equiv-search`. Feature `mutation-controls` turns on the seeded rule mutations, for the mutation control tests only.
- Design pages: `design/equivalence-check/index.md`.
