# sc-equiv-search

## Purpose

Layer 3, see `xtask/layers.toml`. The untrusted search: engines, candidate lemmas, the witness and bounded model checking. It raises no codes: it returns typed results that `sc-equiv` maps to codes. The certificate, not the search, decides.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it, and on external crates that pass `cargo deny`. Outside the group it may use: `sc-api`, `sc-core`, `sc-aiger`, `sc-sat`, `sc-check`, `sc-kernel`, `sc-sim`. `sc-alloc-probe` is allowed as a dev-dependency only. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- `regpair` reads register names with the one rule of the tool, `sc_core::reg_name`. This is an exception to "shares only plumbing" (the other is `is_instance` in `sc-equiv-model`, for the names of library flops): the rule only proposes pairs (a wrong pair is dropped by simulation or induction, a missing pair costs a lemma), so no verdict depends on it.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; no other path of them may be named, also not in a macro, and no dependency may rename a workspace crate.
- It reuses `sc_sat::{SatSolver, BatSolver, Budget}`, `sc_check::patterns` and `sc_kernel::{Job, Rng}`. Its random simulation of the miter AIG (`simulate.rs`: one `SimModel` per AIG, kept in a `SimCache` that the signature search, the excused search, the cover rows and the lanes of the induction of that AIG share; the x rate has the model of the cover AIG; `xsim.rs` runs the x-source simulation of the profile of `sc-equiv-model`) runs on the kernel `sc-sim`; the semantics of the model (reset values, free values, x rails) are made here when the `Seq` is built. It keeps its own Tseitin encoding and name pairs. It never uses the equivalence of `sc_check` (`OutStatus`, `check_comb`): it is two-valued, so the search may only suggest lemmas from it and never rewrite the model AIG.
- It may not use `sc-word`, `sc-bit`, `sc-slang`, `sc-worker`, `sc-db`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-search`
- `rtl` turns a fact of the RTL mapping into its implicates of at most three literals (`template`, once per module fact) and puts them on the literals of an instance (`instantiate`); `seeds_with` adds them to the paired loop. They are candidates like any other.
- `record` reads the record file `equiv-record` (std only, untrusted, never panics, no allocation by a count of the file, every construct classified in `RecordNotes`); `regpair::seeds_with_record` puts its candidates after the register pairs and before the simulation candidates. A wrong entry is refuted by the induction like any candidate.
- Design pages: `design/equivalence-check/index.md`.
