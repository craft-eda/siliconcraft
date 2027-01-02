# craft-model-aig

## Purpose

Layer 3, see `xtask/layers.toml`. The and-inverter graph: the builder (`aig.rs`), the name tables the miter fills and the search reads (`names.rs`), the AIGER writer, the trace evaluation and check (`check_trace`, which reads the model with `craft_aiger::read`) and the waveform output. It raises no codes: it returns typed results that `fc-equiv` maps to codes.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it, and on external crates that pass `cargo deny`. Outside the group it may use: `craft-api`, `craft-core`, `craft-aiger`. `craft-alloc-probe` is allowed as a dev-dependency only. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; no other path of them may be named, also not in a macro, and no dependency may rename a workspace crate.
- It may not use `craft-word`, `sc-check`, `craft-sat`, `craft-bit`, `craft-slang`, `craft-worker`, `craft-kernel`, `craft-db`, `craft-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/craft-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Tests

- `./dev cargo nextest run -p craft-model-aig`
- The builder does no hashing and no folding. Keep it that way: the miter relies on the graph holding the gates that were asked for.
- Design pages: `design/equivalence-check/index.md`, `design/equivalence-check/certificates.md`.
- The writer renumbers into inputs, latches, gates and never optimises. It writes no constraint, justice or fairness section and no time stamp; keep the output a function of the graph.
