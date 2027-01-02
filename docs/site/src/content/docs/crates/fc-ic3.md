---
title: fc-ic3
description: The IC3 engine of the formal checker, on the SAT solver trait.
---

Layer 3. It may use `fc-ts`, `sc-sat`, `sc-kernel` and `sc-api`; `fc-oracle` in tests.

`fc-ic3` proves or refutes a safety property of a [fc-ts](/crates/fc-ts/) system by property directed reachability [@ic3-vmcai11; @pdr-fmcad11]. It follows the bit-level engine of rIC3 [@ric3-cav25] and runs on any `sc_sat::SatSolver`.

- The answer is a counterexample that `fc_ts::replay` accepted and that `check_trace` accepted (the whole system evaluated cycle by cycle, with no cone), an inductive invariant that three queries on a fresh solver accepted, or unknown at a limit. A limit counts queries, conflicts or frames, never time.
- Memory: a proof obligation is freed when the queue, the lemmas and the successors no longer hold it, and keeps the values of the inputs as bits. The solver of a frame loads the gates of a query when the query first reads them, as the solvers of PDR in ABC do. `Ic3::po_stats` and `Ic3::frame_gates` give the counts.
- Domain: the search of a query decides only on the cone of the query and of the clauses of its frame, as in rIC3 [@ric3-cav25]. The registers and inputs outside are in no clause but those of gates, so any values complete the answer to a model of the whole system. The state that a query finds is a cube over the registers of its cone.
- Options: counterexamples to generalisation, counterexamples to propagation, dynamic generalisation, the parent lemma, dropping an obligation.
- Internal signals (`inn`) [@ic3-internal-signals-fmcad21]: the gates that no input reaches are part of the state, so a lemma may be over them. The invariant then has clauses over gates, under the rule of `check_invariant`: each clause holds in every allowed reachable cycle, and a step may use the assumptions of the second cycle.
- Predicate property (`pred_prop`): the bad literal is an assumption of every frame, and a bad state is one with a successor where it is true, found on the system unrolled by one cycle.
- Local abstraction (`abs_trans`, `abs_cst`): the predecessor of an obligation is lifted over the refined part of the system. A path to an initial state is checked by an unrolling, and the core of a refusal is refined.
- Internal signals do not go with the other two.
- Assumptions hold in every cycle, and the bad literal and the assumptions may read inputs. An initial value may be free or a literal.
