# fc-ic3

## Purpose

Layer 3, see `xtask/layers.toml`. The IC3 / PDR engine for the safety properties of a `fc_ts::Ts`, a port of the bit-level IC3 of rIC3 [@ric3-cav25] (Yuheng Su, BSD-3-Clause, commit `2c23284` only; the licence text is `LICENSE-RIC3`) on `sc_sat::SatSolver`. The algorithm is that of [@ic3-vmcai11] and [@pdr-fmcad11]. One crate per engine.

- `lib.rs` declares the modules and the public names. The answer is `fc_ts::Outcome`. `check` runs one property and gives the outcome and a `Report` of counts.
- One file per file of `src/ic3/` of rIC3, with the same names: `ic3.rs` (`mod.rs`), `block.rs` (with `solver.rs` of rIC3: bad state, predecessor), `frame.rs` (the one place that adds a lemma: `add_lemma`; the one place that takes a lemma from outside: `import_lemma`, which asks for relative induction as for any lemma), `mic.rs`, `propagate.rs`, `proofoblig.rs`, `activity.rs`, `utils.rs`. From `src/gipsat/ts.rs`: `solver.rs` (temporary clauses by an activation literal, cores, decisions limited to a cone). From `src/transys`: `ctx.rs` (`TranSysCtx`, with the cone of `fc_ts`), `lift.rs`, and `certify.rs` (the check of an invariant, written apart from the engine). Each file names its source in its header.
- Generic over `SatSolver`; the caller gives a factory. The tests use `BatSolver`. No binding to another solver, no process started by the library or by the tests.
- Limits (`Limits`) count queries, conflicts and frames. No limit reads a clock. Same input and same `Config` (with `seed`) give the same result.

## Not ported

- `mab.rs` and its hooks in `block.rs` and `mod.rs` (commit 4a97bec31 of rIC3): written by outside contributors while the project was GPL. Left out.
- The time limit and the end bound in `mod.rs`, `block.rs`, `ui.rs`, the tests in `tests.rs` and `tests/ic3_bounds.rs` (commit 2b84da725): same reason. Our limits and tests are our own.
- `branch_act` (a function of `mab.rs`) is written anew: the dynamic generalisation reads the activity of the successor obligation only.
- Not yet: internal signals (`inn`), predicate property, local abstraction (`localabs.rs`), abstract trans and constraints, array abstraction, the tracer and the user interface.
- The SAT solver of rIC3 (`src/gipsat`).

## Invariants

- A `Fails` has gone through `fc_ts::replay`; a `Holds` has gone through `check_invariant` (three queries on fresh solvers). A refusal is an `Ic3Error`, an error of the engine, never an outcome.
- `check_invariant` makes its clauses from the arrays of `Ts` with an encoder of its own, over the whole system: no `Ctx`, no `Cone`, no `sc_sat::gates`, no map of literals of the engine. Keep it so. The clauses of an invariant may be over any node; the rule is in the header of `certify.rs`. Only the answer "unsatisfiable" passes.
- Every solver of a run comes from `Shared::solver`, which empties it and refuses one that is not empty or that the factory gave before. `certify.rs` does the same by itself.
- A call that ends without an answer is `Stop::Limit`, in one place (`Shared::solve`). It is never a lemma, a push or a pass.
- The bound of `Unknown` is the count of frames whose blocking phase is done, less one.
- A lemma is a cube with no initial state. The test is `Ic3::intersects_init`: a look at the fixed initial values, and a query when an initial value is a literal (`Init::Lit`). Do not call `Ctx::cube_subsume_init` alone.
- Every lift keeps the assumptions in its target. `Config::self_check` checks each lift by a fresh query; the tests run with it on.
- A `Fault` is a planted mistake for the tests in `tests/it/faults.rs`: each one must make a test fail. The eight of the toy engine in `fc-oracle/tests/it/ic3.rs` are here (`NoInitCheckInMic`, `GeneraliseWithoutRelativeCheck`, `GeneraliseAtWrongFrame`, `LiftIgnoresAssumptions`, `TransitionWithoutAssumptions`, `BadWithoutAssumptions`, `PushWithoutCheck`, `EarlyConvergence`), and `LemmaInFrameAbove`, `WrongGate` (the encoder of the engine) and `ExhaustedIsUnsat`. A new rule of the algorithm gets a fault and a test. Every test run has a bound on its work (`common::bounds`); no answer on a small system is a failure, except for a fault.
- A trace lists the registers and inputs of the cone of the property (`Trace::extend` fills in the rest).
- `witness` makes the system of a certificate for certifaiger, as rIC3 does; the tests check it with the oracle. `examples/compare.rs` (rIC3 on one model) and `examples/certificates.rs` (certifaiger on the proofs of many systems) are for hand use; CI does not run them.
- The frames of the lemmas are delta frames. Frame 0 holds only the cubes that the initial values exclude, and no solver above 0 has a clause of it.

## Recurring mistakes

- Do not copy from rIC3 anything but commit 2c23284, and not the parts listed above. The Nix store copy of rIC3 is older and GPL.
- A solver literal is positive when the node is true; `fc_ts::Lit` has a complement bit. Use `ctx::sat_lit` and `ctx::ts_lit`.
- A model of `SatSolver` is total: a variable that the search did not reach reads false. A restricted search (`set_domain`) must have every register, the cone of the assumptions and the cone of what is read from the model in its set.
