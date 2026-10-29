# sc-equiv-cert

## Purpose

Layer 3, see `xtask/layers.toml`. The certificate stage: the driver of the pinned certificate checker and the own minimal AIGER reader and trace check. It raises no codes.

## Dependency rule

- This crate depends on **no workspace crate**, dev-dependencies included. `cargo xtask layers` computes its closure and fails on any workspace crate. Only `sc_equiv_cert` may appear as an `sc_` path in its sources.
- Forbidden, directly or through any other crate: `sc-frontend` (and `workers/slang`), `sc-word`, `sc-bit`, `sc-synth`, `sc-check`, `sc-sat`, `sc-kernel`, `sc-worker`, `sc-libbuild`, `sc-timing`, `sc-floorplan`, `sc-place`, `sc-app`, `sc-cli` and the UI crates.
- Two checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the dependency closure of every `sc-equiv*` crate, dev-dependencies of the crate itself included, and a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the allowed set, and for `include!` or `#[path]` that leave the crate.
- Briefs for this crate contain no frontend, Word IR, Bit IR or synthesis code. Do not open `crates/sc-frontend`, `crates/sc-word`, `crates/sc-bit`, `crates/sc-synth`, `crates/sc-check`, `crates/sc-sat` or `workers/`.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-cert`
- Feature `testing` holds `fuzz_one` and fakes.
- Design pages: `design/equivalence-check/index.md`.
