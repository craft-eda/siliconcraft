# sc-equiv-aig

## Purpose

Layer 3, see `xtask/layers.toml`. The and-inverter graph: the builder (`aig.rs`), the name tables the miter fills and the search reads (`names.rs`), the AIGER writer, the trace evaluation and the waveform output. It raises no codes: it returns typed results that `sc-equiv` maps to codes.

## Dependency rule

- It may depend on the crates of its group: none (it uses no other `sc-equiv-*` crate). It may also depend on external crates that pass `cargo deny`, and on `sc-api`, `sc-core`, `sc-io`, `sc-db` and `sc-alloc-probe` (tests only) (`sc-mmap` only through `sc-db`, never directly).
- Forbidden, directly or through any other crate: `sc-frontend` (and `workers/slang`), `sc-word`, `sc-bit`, `sc-synth`, `sc-check`, `sc-sat`, `sc-kernel`, `sc-worker`, `sc-libbuild`, `sc-timing`, `sc-floorplan`, `sc-place`, `sc-app`, `sc-cli` and the UI crates.
- Two checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the dependency closure of every `sc-equiv*` crate, dev-dependencies of the crate itself included, and a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the allowed set, and for `include!` or `#[path]` that leave the crate.
- Briefs for this crate contain no frontend, Word IR, Bit IR or synthesis code. Do not open `crates/sc-frontend`, `crates/sc-word`, `crates/sc-bit`, `crates/sc-synth`, `crates/sc-check`, `crates/sc-sat` or `workers/`.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-aig`
- The builder does no hashing and no folding. Keep it that way: the miter relies on the graph holding the gates that were asked for.
- Design pages: `design/equivalence-check/index.md`, `design/equivalence-check/certificates.md`.
- The writer renumbers into inputs, latches, gates and never optimises. It writes no constraint, justice or fairness section and no time stamp; keep the output a function of the graph.
