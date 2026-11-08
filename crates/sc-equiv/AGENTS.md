# sc-equiv

## Purpose

Layer 3, see `xtask/layers.toml`. The run API of formal equivalence: inputs, verdict, certificate and trace outputs, budgets, the `Runner` trait and the `EQV` codes (`EQV0001` to `EQV0099`). `ALL_CODES` lists its code tables and those of `sc-equiv-rtl`, `sc-equiv-word` and `sc-equiv-model`; `sc_app::codes::registered()` registers them. `sc-app` depends on this crate only.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it, and on external crates that pass `cargo deny`. Outside the group it may use: `sc-api`, `sc-io`, `sc-worker`, `sc-kernel`. `sc-alloc-probe` is allowed as a dev-dependency only. `sc-io` is used for the Liberty reader. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; no other path of them may be named, also not in a macro, and no dependency may rename a workspace crate.
- It may not use `sc-word`, `sc-check`, `sc-sat`, `sc-bit`, `sc-slang`, `sc-db`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/sc-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv`
- Tests that need both `sc-equiv-model` and `sc-equiv-search` live in `tests/` of this crate, never in `sc-equiv-model`.
- `tests/it/run.rs`, `tests/it/mutation_run.rs`: the run end to end on recorded ASTs (`sc-equiv-rtl/tests/ast/run_*.json`) with a fake certifaiger.
- `tests/it/obligations.rs`: the verdict and difference rules for the two-state obligation bads (`hier_xr_div`); the rIC3 case is in `ric3_run.rs`, the gold start rule and the kind lookups are unit tests in `src/run.rs`.
- `tests/it/xprove.rs`: the obligation stage end to end (`run_x_guard`, `run_x_open`): proof by an invariant, the partial certificate that keeps a proved obligation bad, a trace `cex/x<k>.witness`, the budget shares and the thread count.
- `tests/it/ric3_run.rs`: the engines `ric3` and `both` with a fake rIC3 and a fake certifaiger. The runs with the real rIC3 are in `cert_real` of `sc-app` (ignored, `nix develop .#synth`).
- `tests/it/net_run.rs`: the netlist run on recorded gold ASTs (`net_*`, recorded with `cargo xtask equiv record --case net_comb` and the others in `nix develop .#synth`) and hand-written Sky130 netlists (needs `SC_SKY130_HD`). The smoke run on ibex-small with the real certifaiger is `ibex_smoke` in `sc-app` (it needs `ProcessRunner`).
- Feature `testing` holds `FakeRunner` (answers from a table, panics on a call not in it), `CountingMeter` and the other fakes and `fuzz_one` entry points for other tests.
- Design pages: `design/equivalence-check/index.md`.
