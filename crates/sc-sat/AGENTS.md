# sc-sat

## Purpose

Layer 2 (same-layer exception: `sc-kernel`), see `xtask/layers.toml`. Owns SAT solving behind the `SatSolver` trait (`solver.rs`): the in-process engine `BatSolver` (`batsat_backend.rs`), the types (`types.rs`), the budget default `SatKnobs` (`knobs.rs`, not registered: no command reads it yet), the clauses of an AND and an XOR gate for any circuit type (`gates.rs`: `add_and`, `add_xor`; the one place that says how a gate becomes clauses, so a caller keeps only its own map from nodes to variables; they write to a `Clauses` sink, which every solver is and a view that renames variables can be), the circuit builder (`circuit.rs`: `Circuit<S>`, folds and shared AND/XOR gates on solver literals, `maj`, `full_add`, `add`, `differ`, `table` and `aig` for plain-data cell functions; for the passes that prove a fact of their own (register correspondence, clock gating, resource sharing, flop extraction, lowering, row and DFT checks), never for the sign-off checkers; variable allocation order and the `and`, `xor` and `mux` rules are those of the scorr encoder and are a contract), the escalation ladder (`ladder.rs`: `Ladder`, the one rule of the doubling budget within an allowance, used by the sweep of `sc-prove`, the tree proof of `sc-synth` and the register correspondence), the codes (`codes.rs`) and the generated query sets that measure the budget default (`benchset.rs`).

- Depends on `sc-api`, `sc-core` (`SortedMap`), `sc-kernel` and `batsat` (MIT). It does not depend on `sc-worker`.
- `batsat` is the patched copy `third-party/batsat` (one public method, `set_decision_var`; see its `UPSTREAM.md`), through the workspace `[patch.crates-io]`. `SatSolver::restrict_decisions` restricts the search to a set of variables: `BatSolver` turns the flag off for the variables of the last set and those made since, then on for the new set, so a call costs the two sets; variables made while restricted are not decision variables; `reset` and `lift_decisions` lift the restriction. The caller keeps the contract on the trait: every variable a call can reach is in the set or fixed by propagation from it. An engine that does not restrict ignores the call. `decision_vars` counts the variables that may be decided on.
- Codes use the prefix `SAT`, in `CODES`.
- Design page: `design/platform/sat-solving.md`.
- Test: `./dev cargo nextest run -p sc-sat`.

## Invariants

- Budgets count conflicts, never time. A per-call budget stop is `SatResult::Exhausted` (code `SAT0001` for reports), a result and not an error.
- A call charges its job `conflicts + 1` work units after the search, at one serial point, and the search stops when the job's remaining units (`Job::remaining`, read at the start of the call) are used, so an unlimited per-call budget is still bounded by the job. Cancellation is `KRN0003`, a job overrun is `KRN0002`; both are errors.
- Results are the same at any thread count only with one `Job` per task. A job shared by parallel tasks makes the stop point (and so which task gets `KRN0002`) depend on timing. Give each task `parent.child(budget)` (`Job::child`): its own counters, the parent's cancellation. Sum the children at a serial point, and pass `KRN0002` up.
- A worker engine is one process per job that keeps its state across the calls of that job; its budget is the job, not the per-call `Budget`.
- A solver is single-threaded and not shared. Parallel callers use one solver per task, with tasks cut by data. Results do not depend on the thread count.
- A model is total (unassigned variables are `false`). A core is a sorted subset of the assumptions. `reset` drops every variable and clause; the stats keep counting.
- The conflict count that stops a search is the number of learnt clauses, one per conflict; the stop is checked once per search step.

## Recurring mistakes

- Do not use `Instant` or any clock for a limit. The hang guard of a worker is the only wall-clock limit, and it lives in `sc-worker`.
- Do not widen `SAT0001`. A new case gets a new code.
- A new default for `sat.inproc_conflicts` needs a new measurement on a query set and an updated design page.
