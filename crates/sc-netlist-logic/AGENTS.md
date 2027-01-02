# sc-netlist-logic

## Purpose

Layer 2, see `xtask/layers.toml`. The logic view of a netlist, shared by the scan rule check, the scan insertion and the clock gating report (the netlist view, three-valued constant propagation, the SAT constant check and the backward trace of clocks and controls): `model.rs` (`Model`: modules, nets, instances and the driver of each net, on dense local indices), `value.rs` (`V3`, `eval` of a library function), `propagate.rs` (`Values`, `propagate`: constants spread over the netlist), `cone.rs` (the SAT proof that one net is constant), `function.rs` (the SAT encoding of a library cell function on `craft_sat::Circuit`, shared by the constant proof and the shift proof of `sc-dft`) and `trace.rs` (`Tracer`: a net followed back to a top input, or to the first of a given set of root pins (`Roots`, `Tracer::with_roots`: cell output pins and the pins of module crossings, never flat nets; `Traced::Root`), through buffers, inverters, clock gates and transparent logic, across module boundaries). `sc-dft` (the scan rule check, insertion, shift proof) and `sc-cmd-synth` (`synth.report_clock_gating`, with the roots of the constraints) read it.

- Depends on `craft-api`, `craft-core`, `craft-db`, `craft-kernel` and `craft-sat` only. Never on `sc-dft`, `sc-synth` or a command crate.
- Test: `./dev cargo nextest run -p sc-netlist-logic -p sc-dft`; the code is covered by the rule check, insertion and shift tests of `sc-dft` and by `tests/it/main.rs` (`Kind::Clock` against `Kind::ClockThroughGates` on a gate with a constant 0 enable).

## Invariants

- Per module, dense local indices; SAT only for a net that the three-valued propagation leaves at X, one solver and one job per query, budget by the caller; an undecided query is reported, never silent.
- One `Tracer` belongs to one task; it holds no shared state.
