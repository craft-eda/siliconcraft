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
- The runs end to end, on recorded ASTs of `sc-equiv-rtl` and with the solver of `FakeRunner::checking`: `run.rs` (frontend mode, hand-written Word IR), `mutation_run.rs` (a seeded fault in the x rules changes the verdict), `net_run.rs` (netlist mode, recorded gold `net_*` against hand-written Sky130 netlists; gold is recorded with `cargo xtask equiv record --case net_comb` and the others in `nix develop .#synth`), `net_wires.rs` (pad wires). The runs on netlists need `SC_SKY130_HD`. The smoke run on ibex-small with the real tools is `ibex_smoke` in `sc-app`.
- `hold_run.rs`: a register that only holds its reset value, replaced by its constant (gold `hold_*`, netlists `tests/hold/*.v`); the real-tool proofs are `hold_real` of `sc-app` (ignored).
- `scan_signoff.rs`: held inputs and left out outputs (`equiv.constants`, `equiv.ignore_outputs`). No synthesis or `sc-dft` code is used.
- `clock_gate_run.rs`: registers behind clock gates as a gate insertion makes them (gold `net_cg_*`).
- `dont_care_cert.rs`: a register that stores an x (gold `dc_reg`, `dc_reg_hold`, netlist `tests/dont_care/dc_reg_comp.v`): what reads the x in two ways is undecided, never different.
- `cells.rs`, `miter.rs`, `hier_e2e.rs`: library clock gates, the miter and the hierarchy mapping with the bounded search.
- `src/cones/`: the check, one claim for each cone and a check of the reset phase (page `design/equivalence-check/cones.md`). `certify::claims` writes what the literals of the step are for the checker and is trusted, and so are the starts of the runs that show that gold defines a bit (`cover::chosen_starts`); everything else only has to find a proof, which `sc_equiv_cert::cones` repeats. A change there needs the random test on many seeds: `SC_CONES_RUNS=100000 nix develop -c cargo nextest run -p sc-equiv cones_random` (`a_proved_bit_has_no_reachable_difference`, and `a_bit_proved_on_a_fact_has_no_reachable_difference` for netlists that need facts); `SC_CONES_SEED` is the first seed. A proof that the exact answer refutes is a wrong `equivalent`. `src/cones/fill.rs` chooses values for undefined bits, for the claims that stay open without; `Fault::OpenForFree` makes a test reach it on a small design. `src/cones/facts.rs` turns the facts of the RTL mapping into facts about flops, for the claims that are not proved for every state; a false one is dropped, and one that no proved claim needs is not in the certificate. `src/cones/wrong.rs` finds wrong lines of the record and wrong names, and the check starts again without them. `src/cones/hunt.rs` looks for a run from reset that shows a difference, with the input values that `values.rs` reads off gold and the gates of `program.rs`; it is not trusted: `cone_difference` in `src/run.rs` replays each run on the miter with the x rail and checks the gold start. `cover.rs` and `vacuous.rs` say whether gold defines a compared bit: "defined" needs a run from reset that `sc_equiv_aig::Model::hits` replays, "never" a proof, and a bit with neither stays open; the random test holds both to the reachable states of the cover model.
- `tests/it/cones.rs`: the check end to end, with seeded errors in the netlist, the register map, the list of claims and the reset phase. `tests/it/cones_random.rs`: small random modules against the exact answer of the miter, by enumeration of the reachable states.
- `tests/it/spoil.rs`: random errors in a certificate; `cones_random.rs` gives them to the checker, and one that it accepts has to be right by the exact answer. `tests/it/cones_oracle.rs`: the register map of an accepted certificate as an invariant of the miter for the split checker, and as fixtures for certifaiger.
- `FakeRunner::checking` has the solver of the certificate checker in the process (`EngineSolver`, our proof engine without a proof for lrat-trim). The run with CaDiCaL and lrat-trim is the corpus flow (`cargo xtask bench corpus pnr --equiv`).
- Feature `testing` holds `FakeRunner` and `FakeMeter` for other tests.
- Design pages: `design/equivalence-check/index.md`, `design/equivalence-check/cones.md`.
