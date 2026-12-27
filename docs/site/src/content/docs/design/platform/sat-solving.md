---
title: SAT solving
---

## Decision

Equivalence checks and sweeping call a SAT solver through the `SatSolver` trait in `sc-sat` (layer 2, above `sc-kernel`, below the passes). The in-process engine is BatSat.

One call of `solve` goes like this:

```mermaid
flowchart TD
  call["solve(assumptions, budget, job)"] --> pre{"Job cancelled?"}
  pre -- yes --> c1["KRN0003, no search"]
  pre -- no --> lim["Limits: budget, units left in the job"]
  lim --> search["Search with two hooks:<br/>on_new_clause counts learnt clauses<br/>stop is checked once per step"]
  search --> stop{"What ended the search?"}
  stop -- "answer" --> ans["Sat(model) or Unsat(core)"]
  stop -- "budget reached" --> ex["Exhausted"]
  stop -- "job units reached or cancelled" --> chg
  ans --> chg["Charge the job conflicts + 1 units"]
  ex --> chg
  chg --> over{"Job over limit or cancelled?"}
  over -- "limit" --> k2["KRN0002"]
  over -- "cancelled" --> k3["KRN0003"]
  over -- no --> ret["Return the result"]
```

Two deviations from the M2 spec, which names `sc-synth` as the home of `SatSolver` and `rustsat-batsat` as the BatSat binding:
- **A separate crate.** `sc-sat` is its own crate at layer 2, because the solver has no dependency on the passes. The proof engine `sc-prove` is on it in the same layer, and the passes of layer 3 use both.
- **BatSat directly.** The engine uses the `batsat` crate, not `rustsat-batsat`. The reason is in the crate survey below.

- **Trait.** Clauses are added once. Each `solve(assumptions, budget, job)` returns `Sat(model)`, `Unsat(core)` or `Exhausted`. A model is total (unassigned variables are `false`). `stats` counts the calls, conflicts, propagations and decisions, kept across a `reset`. A core is the sorted subset of the assumptions that is already unsatisfiable with the clauses; it is empty when the clauses alone are unsatisfiable. A literal over a new variable creates the variables up to it. The trait holds the clauses and takes the whole assumption list at each call, so an engine that runs one job per call can implement it. `reset` drops every variable and clause (the work counts keep counting), for a caller that loads only the cones it asks about and starts again when the clauses have grown.
- **Engine.** BatSat 0.6.0 (MIT), a Rust port of MiniSat, used directly with its default options: Luby restarts [@luby93], phase saving, deep conflict-clause minimisation, no random decisions. It has assumptions and final-conflict cores. BatSat is used directly. The crate choice is in the table under Evidence.
- **Budgets count conflicts.** `Budget { conflicts }` limits one call. BatSat has no conflict limit that can be set, so a callback counts learnt clauses (one per conflict) and asks the search to stop. The search checks the callback once per step, so the call stops at the first step after the limit and can use a few more conflicts than the limit. The stop depends only on the search state. The result is `Exhausted`, a result and not an error; callers that report it use `SAT0001` (a warning). A budget of 0 stops the search at its first step: a formula that is already unsatisfiable at the root (an empty clause, or a conflict by unit propagation) still gives `Unsat`, and any other call is exhausted. After an exhausted call the solver is sound and can solve again.
- **Work units and the job.** A call charges its `Job` `conflicts + 1` work units once, after the search, at a serial point: exactly what was spent. The same hook that counts the per-call budget also stops the search when the conflicts reach the job's remaining units (`Job::remaining`, read when the call starts), so `Budget::UNLIMITED` is still bounded by the job, and the call then fails with `KRN0002`. The stop point depends only on the search and the units left at the start.
- **Shared jobs.** The result is the same at any thread count only when each task has its own `Job`. With a job shared by parallel tasks the units left at the start of a call depend on timing, so which task is stopped does too. Callers give each task `parent.child(budget)` (`Job::child`): the child has its own budget and counters, so the work charged to a task depends only on that task, and it shares the parent's cancellation, so cancelling the parent stops every task. Sum the children's progress at a serial point if a total is needed, and pass `KRN0002` up without branching on it per task.
- **A worker engine.** An engine in a worker process is one process per job (a whole sweep or equivalence job, never one query) that keeps its state across the calls of that job. Its budget is the job (a `Job::child`), not the per-call `Budget`.
- **Cancellation.** The same callback also stops the search when the job is cancelled; the call then returns `KRN0003`. A job that is cancelled before the call never starts a search.
- **Determinism.** A solver is single-threaded and is not shared. Parallel callers use one solver per task, with tasks cut by data, and place results by task key. The same clauses, calls and budgets give the same models, cores and exhaustion points at 1, 2 and 8 threads (`results_are_identical_at_any_thread_count` runs the generated set under `determinism_check`).
- **Circuit builder.** `Circuit<S>` (`circuit.rs`) is the one builder of circuits on solver literals for passes. The constant is variable 0 with a unit clause, so a fold compares literals and costs no clause. `and` gives false for a false input or a complement pair, the other input for a true or equal input, else a gate shared by its sorted pair. `xor` folds constants and equal or complement inputs, else shares the gate by the positive variables and puts the polarity on the result. `mux` folds a constant select, equal arms and constant arms into `and` and `xor`, else one fresh variable with 4 clauses. `and_many`, `maj`, `full_add` and `add` fold the same way; `differ` does not fold (a fresh variable and 2 clauses, one-sided: it only says that the inputs differ when it is true). `table` (up to 6 inputs) reduces constant and repeated inputs first; `aig` builds node by node. A table over more than 6 inputs (`Wide`) or an AIG literal that names a node not built yet (`BadNode`) is an error, never a guess. Variables are made in call order, so the clause stream is reproducible. The sign-off checkers do not use it: a shared folding bug must not be able to hide in both a pass and its check. For `sc-equiv-search` the layers check enforces that (the equivalence group may not depend on the gate builder); `sc-prove` keeps its own encoder by rule (`cnf.rs` and `miter.rs`: lazy, hashed graph, with the proof log). The passes that prove a fact of their own do use it, including those whose proof decides a result (register correspondence, clock gating, resource sharing, flop extraction, the lowering proof of counter trees); the row and DFT checks use it too.

Encoders that stay apart, each for its own reason: the `sc-prove` encoder and miter (lazy and proof-logging); the sweep and `dc_resub` of `sc-logic` (Plaisted-Greenbaum and cover clauses, other problems); `sat.rs` of `sc-equiv-search` (multi-frame, untrusted by rule); `access/sat.rs` of `sc-route` and `exact/encode.rs` of `sc-logic` (selection and placement problems, not circuits of gates); the generated query sets of `benchset.rs` (built without folds, so the measured budget keeps its clauses).

Crate check for a circuit builder (the survey above, `rustsat` 0.7.5, MIT, released 2026-01-30, maintained): its encodings are for cardinality and pseudo-Boolean constraints on a common solver interface; it has no builder of gates that folds constants and shares equal gates and returns a literal. Using it would add its dependency tree for what is about 400 lines here. Our own builder gives the clause streams the existing users had (same variable order and clause order, so the same searches and budgets) and needs no new dependency.
- **Default.** `SatKnobs::inproc_conflicts` = 1000 (semantic, `proposed`, experimental). No command reads it yet, so the app does not register it. The rule and the data are below.

## Evidence

Sources:
- BatSat 0.6.0 (<https://github.com/c-cube/batsat>, MIT, checked with `cargo deny`) follows MiniSat [@minisat03]: conflict-clause learning, assumptions and the final conflict analysis that gives the core.
- Luby restarts: Luby, Sinclair and Zuckerman [@luby93].
- Clause encoding of the generated circuits: Tseitin [@tseitin68].

Crate survey (crates.io and GitHub, fetched 2026-10-27; the SAT conflict budget and cancellation need a callback in the search, which decides the fit):

| Crate | Licence | Last release | Last push | Assumptions and cores | Notes |
|---|---|---|---|---|---|
| `batsat` 0.6.0 | MIT | 2025-01-20 | 2026-05-05 | yes (`unsat_core`, "subset of assumptions", README) | Pure Rust, MiniSat port. Search has a `stop` callback; the conflict limit field is private. Chosen. |
| `splr` 0.19.0 | MPL-2.0 | 2026-08-22 | 2026-10-24 | no: README says "As of version 0.18.0, Splr no longer supports incremental mode" | Pure Rust, active, but no assumptions. MPL-2.0 is not in `deny.toml`. |
| `varisat` 0.2.2 | MIT or Apache-2.0 | 2020-09-09 | 2022-11-02 | yes (`assume`, `failed_core`, docs.rs) | Pure Rust, unmaintained for four years. |
| `rustsat` 0.7.5 | MIT | 2026-01-30 | 2026-10-26 | yes (`SolveIncremental::solve_assumps`, `core`, docs.rs) | Common interface and encodings; a toolkit more than a solver. |
| `rustsat-batsat` 0.7.5 | MIT | 2026-01-30 | 2026-10-26 | yes, same trait | Wraps BatSat 0.6.0. See below. |
| `rustsat-cadical` 0.7.5 and `cadical` 0.1.16 | MIT | 2026-01-30 and 2025-04-24 | 2026-10-26 and 2025-05-08 | yes (`solve_assumps`; `solve_with`, docs.rs) | Bindings to a C++ solver, built with a C++ compiler. Fit for a worker process, not for this crate. |

Why BatSat directly and not through `rustsat-batsat`: the wrapper pins the same BatSat version (0.6.0, its own docs) and adds a RustSAT dependency tree and a clock read per solve (for statistics only). Its trait has no conflict limit or stop hook, so reaching the budget needs `batsat_mut()` and the same callbacks anyway, on a solver that the wrapper also wraps in its own state machine. Using BatSat directly gives the same engine with fewer dependencies and one place where the stop is decided. The worker engine can still use RustSAT in its own binary.

Why a patched copy of BatSat. The equivalence self-check restricts the decisions of the search to the variables of the cones of the two nodes of a query [@mishchenko06c, section 3.3]; `SatSolver::restrict_decisions` asks for that. BatSat has the flag per variable (`set_decision_var`, the `dvar` argument of `new_var`) but keeps the setter private, so a variable made as a decision variable cannot be taken out of the set later (upstream pull request 18 is not merged). The choices were a copy of the crate with the setter made public, a fork, another solver, or restarting the solver to drop the clauses. The copy is `third-party/batsat`: the 0.6.0 release archive with one public method added (`Solver::set_decision_var`, a call of the private one) and a lint table that allows three lints of the pinned compiler; `UPSTREAM.md` there records the archive hash, the upstream commit and the whole delta. The workspace patches crates.io `batsat` to that path (`[patch.crates-io]`), as it does for `rayon-core`, so `sc-sat` still names `batsat = "=0.6.0"` and `cargo deny` reads its MIT licence from the manifest of the copy, on the one lock file. The copy is kept in step by hand: when upstream exports a setter, the directory and the patch entry go; when a newer release is adopted, its archive is copied again and the one method re-applied. A fork was not needed for one method and would add a second source to the policy; another solver would change every search the self-checks and the provers make; restarting the solver is what the restart bound does and costs a reload of the cones.

Measurement (reproduce with `nix develop -c cargo xtask sat-budget`, which writes `queries.csv`, `grid.csv`, `families.csv` and `summary.txt` to `.scratch/experiments/sat-budget/` in the workspace root; the numbers below are the full result):
- Inputs: the generated set `sc_sat::benchset::budget_set()`, 234 queries on 54 formulas, no files. Equivalence checks of ripple-carry against prefix adders of 4, 8, 16, 32 bits [@sklansky60], one query per output bit, for the equal pair (64 queries, all unsatisfiable) and for a ripple-carry adder against a ripple-carry adder with one wrong sum gate (64 queries, 4 of them satisfiable; the wrong gate only shows in the output bits it reaches). They have the shape of sweeping candidates; `a*b` against `b*a` array multipliers of 3 to 8 bits (66 queries); random 3-SAT at 4.26 clauses per variable with 50 to 175 variables (Mitchell, Selman and Levesque [@msl92]; 36 queries); pigeonhole 5 to 8 (Haken [@haken85]; 4 queries). Each formula runs on one incremental solver, queries in order.
- Method: part A runs every query with a cap of 1 000 000 conflicts (all 234 are answered; median 22 conflicts, p90 1 960, max 143 564). Part B runs the set at each budget of a grid and counts answered queries and conflicts.
- Result (conflicts are counts, so they do not depend on the machine):

| budget | answered | exhausted | conflicts used | conflicts of exhausted calls | extra answers per 1000 extra conflicts |
|---|---|---|---|---|---|
| 30 | 139 | 95 | 5 141 | 2 912 | |
| 100 | 164 | 70 | 10 568 | 7 051 | 4.61 |
| 300 | 180 | 54 | 22 678 | 16 240 | 1.32 |
| 1 000 | 194 | 40 | 53 605 | 40 032 | 0.45 |
| 3 000 | 210 | 24 | 110 942 | 72 015 | 0.28 |
| 10 000 | 220 | 14 | 228 082 | 140 004 | 0.09 |
| 30 000 | 227 | 7 | 397 854 | 210 004 | 0.04 |
| 100 000 | 232 | 2 | 567 123 | 200 003 | 0.03 |
| 300 000 | 234 | 0 | 580 281 | 0 | 0.15 |

- Rule: the default is the largest grid budget whose step still answers at least 0.3 more queries per 1000 conflicts. The threshold is a convention, not a measured constant, and the choice depends on it. The returns are 0.45 at 1 000, 0.28 at 3 000, 0.09, 0.04 and 0.03 after that, and 0.15 at 300 000. A threshold from 0.29 to 0.45 selects 1 000 (0.3 is one of them); 0.16 to 0.28 selects 3 000; 0.15 or lower selects 300 000, where every query is answered. The firm facts are the table and the 26-fold margin over the structural queries; 1 000 stays a proposal until a hard-job engine's rerun cost is measured.
- All 128 adder queries are answered at 100 conflicts; the largest needs 38 (equal) and 31 (wrong gate). A budget of 1 000 leaves a margin of 26 over the largest structural query. The multipliers, random 3-SAT near the threshold and pigeonhole are the hard tail and are the queries a small budget leaves undecided; Answered of total per family, at budgets 100, 1 000 and 10 000: adder-eq 64 of 64 at each; adder-neq 64 of 64 at each; mult-comm 27, 39 and 56 of 66; 3sat 9, 26 and 34 of 36; php 0, 1 and 2 of 4.
- The set is a proxy. Real sweeping candidates are cones of a synthesised netlist and are not in the set.

Tests in `sc-sat` (`tests/it/solver.rs`): `sat_gives_a_model_that_satisfies_the_clauses`, `assumptions_are_honoured_in_the_model`, `unsat_core_names_the_failing_assumptions`, `unsat_without_assumptions_has_an_empty_core`, `assumption_over_a_new_variable_creates_it`, `budget_exhaustion_is_a_result_with_its_own_code`, `exhaustion_happens_at_the_same_point_every_time`, `the_job_is_charged_conflicts_plus_one_per_call`, `a_cancelled_job_does_not_start_a_search`, `an_unlimited_call_is_bounded_by_the_job`, `a_job_with_room_does_not_change_the_answer`, `cancelling_during_the_search_gives_krn0003`, `cancelling_the_parent_stops_a_child_job_search` and `the_stop_hook_ends_a_search_when_the_job_is_cancelled` (unit tests in the engine), `an_empty_clause_makes_every_call_unsat`, `a_limit_of_zero_is_exhausted_unless_the_root_already_decides`, `a_model_can_be_built_outside_the_crate`, `results_are_identical_at_any_thread_count`, `the_adder_miters_decide_as_designed` and `small_cnfs_agree_with_brute_force` (a proptest with a deterministic generator, 400 cases of two clause batches of 1 to 3 literal clauses and assumptions over 7 variables, against a brute-force reference, checking models, strictly sorted cores and incremental use; the 800 calls give 205 sat, 595 unsat, 73 unsat with a non-empty core).

## Revisit when

- The synthesis passes send real sweeping queries: measure the conflict distribution on cones of the benchmark designs and repeat `cargo xtask sat-budget` with them in the set.
- A hard-job engine exists: its rerun cost can replace the threshold of the rule above.
- A BatSat release adds a settable conflict budget: the callback count can then go.
