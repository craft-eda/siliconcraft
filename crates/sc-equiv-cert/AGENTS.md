# sc-equiv-cert

## Purpose

Layer 3, see `xtask/layers.toml`. The certificate stage: the driver of the pinned certificate checker and the own minimal AIGER reader and trace check. It raises no codes.

## Dependency rule

- This crate depends on **no workspace crate**, dev-dependencies included, and no list gives it one (`closed` in `xtask/layers.toml`). `cargo xtask layers` computes its edges and fails on any workspace crate. Only `sc_equiv_cert` may appear as an `sc_` path in its sources.
- Forbidden, directly, through any other crate or as a dev-dependency: `sc-synth`, `sc-libbuild`, `sc-frontend`, `sc-floorplan`, `sc-place`, `sc-app` and every crate above it (`sc-cli` and the UI crates). The rule is default deny: any workspace crate that the lists of `xtask/layers.toml` do not name is forbidden too, `sc-timing` among them.
- Three checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the edges of every `sc-equiv*` crate (its own normal, build and dev edges against its list, then the edges of each crate outside the group that it reaches against the list of that crate, so a shared crate that gains an edge to a forbidden crate fails), a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the list of the crate, and for `include!` or `#[path]` that leave the crate, and a scan of the Rust sources for the banned paths of the table.
- This crate may not use `sc-word`, `sc-check`, `sc-sat`, `sc-bit`, `sc-slang`, `sc-worker`, `sc-kernel`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-cert`
- Feature `testing` holds `fuzz_one` and fakes.
- Design pages: `design/equivalence-check/index.md`.
