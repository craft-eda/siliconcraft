# fc-search

## Purpose

Layer 3, see `xtask/layers.toml`. What finds an answer for `fc-equiv` and is not trusted: the pairs of registers by name (`names`, `regpair`), the record of synthesis (`record`), the random simulation (`simulate`) and the bounded search for traces (`bmc`, with the encoder `sat`). It raises no codes: it returns typed results that `fc-equiv` maps to codes. The certificate and the replay of a trace decide, not this crate.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it, and on external crates that pass `cargo deny`. Outside the group it may use: `craft-api`, `craft-core`, `craft-aiger`, `craft-sat`, `craft-kernel`, `craft-sim`. `craft-alloc-probe` is allowed as a dev-dependency only. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- `regpair` reads register names with the one rule of the tool, `craft_core::reg_name`. This is an exception to "shares only plumbing" (the other is `is_instance` in `craft-model`, for the names of library flops): the rule only proposes pairs (a wrong pair gives a claim that does not hold, a missing pair is left to the record and the samples), so no verdict depends on it.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; no other path of them may be named, also not in a macro, and no dependency may rename a workspace crate.
- It reuses `craft_sat::{SatSolver, BatSolver, Budget}` and `craft_kernel::{Job, Rng}`. The random simulation of an AIG runs on the kernel `craft-sim` (`simulate.rs`): one `SimModel` per AIG, and `sample_run` with the reset inputs drawn at random in every step (`RunKind::Random`) or active for the reset phase and inactive after it (`RunKind::Held`). The semantics of the model (reset values, free values, x rails) are made here when the `Seq` is built. It keeps its own Tseitin encoding.
- It may not use `craft-word`, `sc-check`, `craft-bit`, `craft-slang`, `craft-worker`, `craft-db`, `craft-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/craft-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Tests

- `./dev cargo nextest run -p fc-search`
- `record` reads the record file `equiv-record` (std only, untrusted, never panics, no allocation by a count of the file, every construct classified in `RecordNotes`); `seeds_of` pairs its names with the gold registers.
- Design pages: `design/equivalence-check/index.md`, `design/equivalence-check/search.md`.
