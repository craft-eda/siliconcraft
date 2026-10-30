# sc-equiv-aig

## Purpose

Layer 3, see `xtask/layers.toml`. The and-inverter graph: the builder (`aig.rs`), the name tables the miter fills and the search reads (`names.rs`), the AIGER writer, the trace evaluation and the waveform output. It raises no codes: it returns typed results that `sc-equiv` maps to codes.

## Dependency rule

- It may depend on the crates of its group: none (it uses no other `sc-equiv-*` crate), on external crates that pass `cargo deny`, and outside the group on `sc-api`, `sc-core`, `sc-aiger` and `sc-io`. `sc-alloc-probe` is allowed as a dev-dependency only. Its list is in `[isolated.equiv.allow]` of `xtask/layers.toml`.
- `sc-io` only for the paths of `[isolated.equiv.paths.<crate>]`: the Verilog and Liberty readers and their parse models, and spans. `sc-db` is reached only through `sc-io` and is never named.
- Forbidden, directly, through any other crate or as a dev-dependency: `sc-synth`, `sc-libbuild`, `sc-frontend`, `sc-floorplan`, `sc-place`, `sc-app` and every crate above it (`sc-cli` and the UI crates). The rule is default deny: any workspace crate that the lists of `xtask/layers.toml` do not name is forbidden too, `sc-timing` among them.
- Three checks enforce it in `cargo xtask layers` (part of `cargo xtask ci`): the edges of every `sc-equiv*` crate (its own normal, build and dev edges against its list, then the edges of each crate outside the group that it reaches against the list of that crate, so a shared crate that gains an edge to a forbidden crate fails), a scan of the sources, tests, benches, examples and `Cargo.toml` of these crates (comments and strings too) for any `sc_` path, `sc-` name or `crates/sc-` path outside the list of the crate, and for `include!` or `#[path]` that leave the crate, and a scan of the Rust sources for the banned paths of the table.
- This crate may not use `sc-word`, `sc-check`, `sc-sat`, `sc-bit`, `sc-slang`, `sc-worker`, `sc-kernel`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- Do not name a forbidden crate in a comment or a string either: the source scan reads those too.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-aig`
- The builder does no hashing and no folding. Keep it that way: the miter relies on the graph holding the gates that were asked for.
- Design pages: `design/equivalence-check/index.md`, `design/equivalence-check/certificates.md`.
- The writer renumbers into inputs, latches, gates and never optimises. It writes no constraint, justice or fairness section and no time stamp; keep the output a function of the graph.
