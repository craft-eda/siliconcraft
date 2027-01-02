# fc-ic3

## Purpose

Layer 3, see `xtask/layers.toml`. The IC3 / PDR engine for the safety properties of a `fc_ts::Ts`, a port of the bit-level IC3 of rIC3 [@ric3-cav25] (Yuheng Su, BSD-3-Clause, commit `2c23284` only; the licence text is `LICENSE-RIC3`) on `sc_sat::SatSolver`. The algorithm is that of [@ic3-vmcai11] and [@pdr-fmcad11]. One crate per engine.

- `lib.rs` declares the modules and the public names. The answer is `fc_ts::Outcome`. `check` runs one property and gives the outcome and a `Report` of counts.
- One file per file of `src/ic3/` of rIC3, with the same names: `ic3.rs` (`mod.rs`), `block.rs` (with `solver.rs` of rIC3: bad state, predecessor), `frame.rs` (the one place that adds a lemma: `add_lemma`; the one place that takes a lemma from outside: `import_lemma`, which asks for relative induction as for any lemma), `mic.rs`, `propagate.rs`, `proofoblig.rs`, `activity.rs`, `utils.rs`. `unroll.rs` (`src/transys/unroll.rs`: cycles of the cone, simple path, optional connection and constraints, internal signals), `predprop.rs`, `localabs.rs`. From `src/gipsat/ts.rs`: `solver.rs` (temporary clauses by an activation literal, cores). From `src/gipsat/domain.rs`: `domain.rs` (the domain of a query, and why a limited search gives the right answer). From `src/transys`: `ctx.rs` (`TranSysCtx`, with the cone of `fc_ts`), `lift.rs`, and `certify.rs` (the check of an invariant, written apart from the engine). Each file names its source in its header.
- Generic over `SatSolver`; the caller gives a factory. The tests use `BatSolver`. No binding to another solver, no process started by the library or by the tests.
- Limits (`Limits`) count queries, conflicts and frames. No limit reads a clock. Same input and same `Config` (with `seed`) give the same result.

## Not ported

- `mab.rs` and its hooks in `block.rs` and `mod.rs` (commit 4a97bec31 of rIC3): written by outside contributors while the project was GPL. Left out.
- The time limit and the end bound in `mod.rs`, `block.rs`, `ui.rs`, the tests in `tests.rs` and `tests/ic3_bounds.rs` (commit 2b84da725): same reason. Our limits and tests are our own.
- `branch_act` (a function of `mab.rs`) is written anew: the dynamic generalisation reads the activity of the successor obligation only.
- Not yet: array abstraction, the auxiliary variables of `auxv.rs` (nothing calls them in rIC3), `full_bad` and `local_proof`, the tracer and the user interface.
- The SAT solver of rIC3 (`src/gipsat`).

## Invariants

- Internal signals, the predicate property and local abstraction are `Config::inn`, `pred_prop`, `abs_trans` and `abs_cst`, all off, as in rIC3. `inn` does not go with the others (`BadInput`). An internal signal is a gate that no input reaches; it is a state variable `Ctx::regs` without `system_reg`, and its next-state literal is a copy over the next-state functions (`Unroll::internal_signals`). A cube with one needs a query for the initial states (`has_lit_init`).
- An invariant may have clauses over any node (`check_invariant` has the rule). With `pred_prop` it has the clause that the bad literal is false.
- A path of a local abstraction that reaches an initial state is a counterexample only when `check_cex_by_bmc` finds a model; its trace comes from that model. The bad literal of that check is at the depth of the obligation (rIC3 takes the deepest unrolled cycle).

- A `Fails` has gone through `fc_ts::replay` and then `check_trace` (`certify.rs`: `Trace::extend` and `Ts::eval` over the whole system in every cycle, no `Cone`, no `Ctx`; keep it so, `ConeMissesGate` is the fault); a `Holds` has gone through `check_invariant` (three queries on fresh solvers). A refusal is an `Ic3Error`, an error of the engine, never an outcome.
- `check_invariant` makes its clauses from the arrays of `Ts` with an encoder of its own, over the whole system: no `Ctx`, no `Cone`, no `sc_sat::gates`, no map of literals of the engine. Keep it so. The clauses of an invariant may be over any node; the rule is in the header of `certify.rs`. Only the answer "unsatisfiable" passes.
- The solver of that check keeps the cycles of longer paths. The assumptions of a cycle hold only under its guard (`Unroll::enable_guards`), and the check assumes the guard of the depth of the obligation: a counterexample may end in a state with no allowed cycle after it.
- A stop in the middle of a generalisation leaves the frames inductive: the lemmas that blocked counterexamples to generalisation need the clause of the cube in hand, so `mic_by_drop_var` and `generalize` add that cube as a lemma before they give the stop back. `check` may be called again after `Unknown`.
- A proof obligation is in an arena with a count of holders (`proofoblig.rs`). The queue holds one of each obligation in it, a lemma of a frame one of its obligation, a successor one of its `next`. `alloc` and `pop` give the caller a hold that it releases (`Ic3::block` does for each obligation it pops); code that copies lemmas with obligations (`propagate`, `propagate_to_inf`) holds them while it works. The queue breaks ties by the serial of the allocation, not by the slot, so the order does not depend on which slots were freed. The values of the inputs are bits (`InputBits`, in the order of `Ctx::inputs`).
- A frame solver loads the gates of a query when it first reads them (`FrameSolver::ensure`, `Gates::load_cone`); the assumptions, the initial literals and the lemmas are loaded at once. The lift loads the cone of its target in the same way. A variable is still made for every node: only the clauses are lazy.
- Every query of a frame solver, of the lift and of the predicate property has a domain (`Domain`): the cones of its own literals and, as the fixed part, those of every clause that is not a gate. A new kind of clause goes through `FrameSolver::fix` (or `Domain::fix`), else a model may falsify it. The state that a query gives is a cube over the registers of its cone, never a full state: no code may read a register outside (`FrameSolver::reads`), and the test for the initial states sees only the literals that are there. The queries of `certify.rs` and the check by unrolling of the local abstraction have no domain.
- Every solver of a run comes from `Shared::solver`, which empties it and refuses one that is not empty or that the factory gave before. `certify.rs` does the same by itself.
- A call that ends without an answer is `Stop::Limit`, in one place (`Shared::solve`). It is never a lemma, a push or a pass.
- The bound of `Unknown` is the count of frames whose blocking phase is done, less one.
- A lemma is a cube with no initial state. The test is `Ic3::intersects_init`: a look at the fixed initial values, and a query when an initial value is a literal (`Init::Lit`). Do not call `Ctx::cube_subsume_init` alone.
- Every lift keeps the assumptions in its target. `Config::self_check` checks each lift by a fresh query; the tests run with it on.
- A `Fault` is a planted mistake for the tests in `tests/it/faults.rs`: each one must make a test fail. The eight of the toy engine in `fc-oracle/tests/it/ic3.rs` are here (`NoInitCheckInMic`, `GeneraliseWithoutRelativeCheck`, `GeneraliseAtWrongFrame`, `LiftIgnoresAssumptions`, `TransitionWithoutAssumptions`, `BadWithoutAssumptions`, `PushWithoutCheck`, `EarlyConvergence`), and `LemmaInFrameAbove`, `WrongGate` (the encoder of the engine), `ExhaustedIsUnsat` `DomainMissesRegisters`, `PartialStateIsFull` and `DomainCoreWithoutAssumptions` (the domain of a query, `domain.rs`), and `ConeMissesGate` (the gate of the bad literal is missing from the system that the engine and its replay read). A new rule of the algorithm gets a fault and a test. Every test run has a bound on its work (`common::bounds`); no answer on a small system is a failure, except for a fault.
- A trace lists the registers and inputs of the cone of the property (`Trace::extend` fills in the rest).
- `witness` makes the system of a certificate for certifaiger, as rIC3 does; the tests check it with the oracle. `examples/compare.rs` (rIC3 on one model), `examples/solve_aiger.rs` (the engine on an AIGER file with its counts; records the calls to the solvers and replays them), `examples/certificates.rs` (certifaiger on the proofs of many systems) and `examples/memory.rs` (resident memory of the frame solvers over a cone of chosen size) are for hand use; CI does not run them.
- The frames of the lemmas are delta frames. Frame 0 holds only the cubes that the initial values exclude, and no solver above 0 has a clause of it.

- Faults of the options: `InnNextIsCurrent`, `InnInitFlipped`, `PredPropNoBase`, `PredPropBadLemmasIgnored`, `PredPropSecondCycleFree`, `LocalAbsTrustsCex`, `LocalAbsAssumesNothing`, `LocalAbsNoRefine`. `WrongGate` and `ExhaustedIsUnsat` also run with each option on (`tests/it/option_faults.rs`); `tests/it/big.rs` runs systems of more than 100 registers with each option.

## Recurring mistakes

- Do not copy from rIC3 anything but commit 2c23284, and not the parts listed above. The Nix store copy of rIC3 is older and GPL.
- A solver literal is positive when the node is true; `fc_ts::Lit` has a complement bit. Use `ctx::sat_lit` and `ctx::ts_lit`.
- `Model` gives false for a variable that the search did not reach. Read only what was in the domain of the call.
- Do not walk all registers, inputs or variables for a query: the work outside the search is in proportion to the domain.
- `src/gipsat/propagate.rs` of rIC3 has parts by an outside contributor: nothing is ported from it, so neither its limit on propagation nor `flip_to_none`.
