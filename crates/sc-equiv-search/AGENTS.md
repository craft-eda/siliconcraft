# sc-equiv-search

## Purpose

Layer 3, see `xtask/layers.toml`. The untrusted search: engines, candidate lemmas, the witness and bounded model checking. It raises no codes: it returns typed results that `sc-equiv` maps to codes. The certificate, not the search, decides.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it, and on external crates that pass `cargo deny`. Outside the group it may use: `sc-api`, `sc-core`, `sc-aiger`, `sc-io`, `sc-sat`, `sc-check`, `sc-kernel`. `sc-alloc-probe` is allowed as a dev-dependency only. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; no other path of them may be named, also not in a macro, and no dependency may rename a workspace crate.
- It reuses `sc_sat::{SatSolver, BatSolver, Budget}`, `sc_check::patterns` and `sc_kernel::{Job, Rng}`. It keeps its own sequential AIG simulation, Tseitin encoding and name pairs. It never uses the equivalence of `sc_check` (`OutStatus`, `check_comb`): it is two-valued, so the search may only suggest lemmas from it and never rewrite the model AIG.
- It may not use `sc-word`, `sc-bit`, `sc-slang`, `sc-worker`, `sc-db`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-search`
- `rtl` turns a fact of the RTL mapping into its implicates of at most three literals (`template`, once per module fact) and puts them on the literals of an instance (`instantiate`); `seeds_with` adds them to the paired loop. They are candidates like any other.
- `xprove` is the obligation stage (comb check, units, per-unit houdini loop, traces); its tests are `src/xprove_tests.rs`, and the run end to end is `tests/it/xprove.rs` of `sc-equiv`.
- Design pages: `design/equivalence-check/index.md`.
