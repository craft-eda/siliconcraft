# sc-equiv-cert

## Purpose

Layer 3, see `xtask/layers.toml`. The certificate stage: the driver of the pinned certificate checker and the own minimal AIGER reader and trace check. It raises no codes.

## Dependency rule

- This crate uses no workspace crate, dev-dependencies included (`closed` in `xtask/layers.toml`). `cargo xtask layers` fails on any workspace crate in its dependencies, and on any mention of another workspace crate in its code. Only `sc_equiv_cert` may appear as a workspace crate name in its sources.
- Do not open `crates/sc-frontend`, `crates/sc-synth`, `crates/sc-word`, `crates/sc-bit`, `crates/sc-check`, `crates/sc-sat` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-cert`
- Feature `testing` holds `fuzz_one` and fakes.
- Design pages: `design/equivalence-check/index.md`.
