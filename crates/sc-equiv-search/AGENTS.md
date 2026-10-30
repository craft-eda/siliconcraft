# sc-equiv-search

## Purpose

Layer 3, see `xtask/layers.toml`. The untrusted search: engines, candidate lemmas, the witness and bounded model checking. It raises no codes: it returns typed results that `sc-equiv` maps to codes. The certificate, not the search, decides.

## Dependency rule

- It may depend on the crates of its group: `sc-equiv-aig`, on external crates that pass `cargo deny`, and outside the group on `sc-api`, `sc-core`, `sc-aiger`, `sc-io`, `sc-sat`, `sc-check` and `sc-kernel`. `sc-alloc-probe` is allowed as a dev-dependency only. Its list is in `[isolated.equiv.allow]` of `xtask/layers.toml`.
- `sc-check` only for `patterns` (`sc_check::patterns`, `sc_check::Patterns`): its two-valued comparison (`check_comb`, `OutStatus`, `sweep`), simulation and encoder are not on the list. `sc-bit` is on no list and `sc_bit` is a banned path: the search reaches the Bit IR through `sc-check` only.
- Forbidden, directly, through any other crate or as a dev-dependency: `sc-synth`, `sc-libbuild`, `sc-frontend`, `sc-floorplan`, `sc-place`, `sc-app` and every crate above it (`sc-cli` and the UI crates). The rule is default deny: any workspace crate that the lists of `xtask/layers.toml` do not name is forbidden too, `sc-timing` among them.
- Three checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the edges of every `sc-equiv*` crate (its own normal, build and dev edges against its list, then the edges of each crate outside the group that it reaches against the list of that crate, so a shared crate that gains an edge to a forbidden crate fails), a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the list of the crate, and for `include!` or `#[path]` that leave the crate, and a scan of the Rust sources for the banned paths of the table.
- This crate may not use `sc-word`, `sc-bit`, `sc-slang`, `sc-worker`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- It may use `sc-sat`, `sc-check` and `sc-kernel` only as `xtask/layers.toml` lists, and for the paths of that file only.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-search`
- Design pages: `design/equivalence-check/index.md`.
