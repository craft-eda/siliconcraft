# sc-equiv-aig

## Purpose

Layer 3, see `xtask/layers.toml`. The and-inverter graph: the builder (`aig.rs`), the name tables the miter fills and the search reads (`names.rs`), the AIGER writer, the trace evaluation and check (`check_trace`, which reads the model with `sc_aiger::read`) and the waveform output. It raises no codes: it returns typed results that `sc-equiv` maps to codes.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it, and on external crates that pass `cargo deny`. Outside the group it may use: `sc-api`, `sc-core`, `sc-aiger`, `sc-io`. `sc-alloc-probe` is allowed as a dev-dependency only. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; no other path of them may be named, also not in a macro, and no dependency may rename a workspace crate.
- It may not use `sc-word`, `sc-check`, `sc-sat`, `sc-bit`, `sc-slang`, `sc-worker`, `sc-kernel`, `sc-db`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-aig`
- The builder does no hashing and no folding. Keep it that way: the miter relies on the graph holding the gates that were asked for.
- Design pages: `design/equivalence-check/index.md`, `design/equivalence-check/certificates.md`.
- The writer renumbers into inputs, latches, gates and never optimises. It writes no constraint, justice or fairness section and no time stamp; keep the output a function of the graph.
