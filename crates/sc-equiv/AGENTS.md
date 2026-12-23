# sc-equiv

## Purpose

Layer 3, see `xtask/layers.toml`. The run API of formal equivalence: inputs, verdict, certificate and trace outputs, budgets, the `Runner` trait and the `EQV` codes (`EQV0001` to `EQV0099`). `ALL_CODES` lists its code tables and those of `sc-equiv-rtl`, `sc-equiv-word` and `sc-equiv-model`; `sc_app::codes::registered()` registers them. `sc-app` depends on this crate only.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it, and on external crates that pass `cargo deny`. Outside the group it may use: `sc-api`, `sc-liberty`, `sc-verilog`, `sc-worker`, `sc-kernel`, `sc-prove`. `sc-alloc-probe` is allowed as a dev-dependency only. `sc-verilog` is the Verilog reader and `sc-liberty` the Liberty reader; `sc-io` is banned. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; no other path of them may be named, also not in a macro, and no dependency may rename a workspace crate.
- It may not use `sc-word`, `sc-check`, `sc-sat`, `sc-bit`, `sc-slang`, `sc-db`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv`
- Tests that need both `sc-equiv-model` and `sc-equiv-search` live in `tests/` of this crate, never in `sc-equiv-model`.
- `tests/it/run.rs`, `tests/it/mutation_run.rs`: the run end to end on recorded ASTs (`sc-equiv-rtl/tests/ast/run_*.json`) with a fake certifaiger.
- The side-condition rules (verdict and difference rules for the side-condition bads) have no end-to-end test: no mapping makes a side condition yet, so the rules run on no model; the gold start rule, the kind lookups and the position lookups of the side-condition bads are unit tests in `src/run.rs`, the lowering is tested in `sc-equiv-model` (`tests/it/miter.rs`).
- `tests/it/ric3_run.rs`: the engines `ric3` and `both` with a fake rIC3 and a fake certifaiger. The runs with the real rIC3 are in `cert_real` of `sc-app` (ignored, `nix develop .#synth`).
- `tests/it/hold_run.rs`: sign-off of a register that only holds its reset value, replaced by its constant: recorded gold `hold_*` against hand-written netlists in `tests/hold/*.v`; the positives write the certificates `hold-*.{model,witness}.aig` of `sc-equiv-cert` (`SC_UPDATE_FIXTURES=1` rewrites them), the real-tool proofs are `hold_real` of `sc-app` (ignored).
- `tests/it/scan_signoff.rs`: sign-off with held inputs (`equiv.constants`, `equiv.ignore_outputs`): a hand-written Sky130 scan flop and a shared held port against the recorded gold `net_ff` and `net_comb`, a fake certifaiger; the certificates are the fixtures `scan-*.{model,witness}.aig` of `sc-equiv-cert` (`SC_UPDATE_FIXTURES=1` rewrites them). No synthesis or `sc-dft` code is used.
- `tests/it/dont_care_cert.rs`: a register that stores an x (recorded gold `dc_reg`, `dc_reg_hold`) against the hand-written netlist `tests/dont_care/dc_reg_comp.v` that resolves the x otherwise than the value rail of gold; the certificates are the fixtures `dc-reg*.{model,witness}.aig` of `sc-equiv-cert` (`SC_UPDATE_FIXTURES=1` rewrites them; `dc-reg-unguarded.witness.aig` is the witness of a run with the guard of the lemma dropped in `Reduced::back_rails`, recorded once and never rewritten).
- `tests/it/clock_gate_run.rs`: sign-off of registers behind clock gates as a gate insertion makes them (recorded gold `net_cg_*`, hand-written Sky130 netlists, a fake certifaiger; needs `SC_SKY130_HD`).
- `tests/it/net_run.rs`: the netlist run on recorded gold ASTs (`net_*`, recorded with `cargo xtask equiv record --case net_comb` and the others in `nix develop .#synth`) and hand-written Sky130 netlists (needs `SC_SKY130_HD`). The smoke run on ibex-small with the real certifaiger is `ibex_smoke` in `sc-app` (it needs `ProcessRunner`).
- `src/cones/`: the engine `cones`, one claim for each cone and a check of the reset phase (page `design/equivalence-check/cones.md`). `certify::claims` writes what the literals of the step are for the checker and is trusted; everything else only has to find a proof, which `sc_equiv_cert::cones` repeats. A change there needs the random test on many seeds: `SC_CONES_RUNS=100000 nix develop -c cargo nextest run -p sc-equiv cones_random`; `SC_CONES_SEED` is the first seed. A proof that the exact answer refutes is a wrong `equivalent`.
- `tests/it/cones.rs`: the engine `cones` end to end, with seeded errors in the netlist, the register map, the list of claims and the reset phase. `tests/it/cones_random.rs`: small random modules against the exact answer of the miter, by enumeration of the reachable states. The helpers of `net_run`, `hold_run` and `clock_gate_run` run each case with `cones` too (`common::cones_agree`).
- `tests/it/spoil.rs`: random errors in a certificate; `cones_random.rs` gives them to the checker, and one that it accepts has to be right by the exact answer. `tests/it/cones_oracle.rs`: the register map of an accepted certificate as an invariant of the miter for the split checker, and as fixtures for certifaiger.
- `FakeRunner::checking` has the tools of the checker of the engine `cones` in the process (`EngineSolver`, our proof engine without a proof for lrat-trim). The run with CaDiCaL and lrat-trim is the corpus flow (`cargo xtask bench corpus synth --equiv --equiv-engine cones`).
- Feature `testing` holds `FakeRunner` (answers from a table, panics on a call not in it), `CountingMeter` and the other fakes and `fuzz_one` entry points for other tests.
- Design pages: `design/equivalence-check/index.md`, `design/equivalence-check/cones.md`.
