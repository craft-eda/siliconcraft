---
title: fc-ic3
description: The IC3 engine of the formal checker, on the SAT solver trait.
---

Layer 3. It may use `fc-ts`, `sc-sat`, `sc-kernel` and `sc-api`; `fc-oracle` in tests.

`fc-ic3` proves or refutes a safety property of a [fc-ts](/crates/fc-ts/) system by property directed reachability [@ic3-vmcai11; @pdr-fmcad11]. It follows the bit-level engine of rIC3 [@ric3-cav25] and runs on any `sc_sat::SatSolver`.

- The answer is a counterexample that `fc_ts::replay` accepted, an inductive invariant that three queries on a fresh solver accepted, or unknown at a limit. A limit counts queries, conflicts or frames, never time.
- Options: counterexamples to generalisation, counterexamples to propagation, dynamic generalisation, the parent lemma, dropping an obligation.
- Assumptions hold in every cycle, and the bad literal and the assumptions may read inputs. An initial value may be free or a literal.
