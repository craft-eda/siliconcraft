---
title: sc-prove
description: The shared proof engine, SAT sweeping over small AND/XOR graphs.
---

Layer 2. It may use any crate of a lower layer, and `sc-kernel`, `sc-sat` and `sc-sim`, its same-layer exceptions.

`sc-prove` decides claims about a small graph. It holds:

- `Cone`, an AND/XOR graph of two sides over shared free leaves, with its own numbering,
- `Task` (a cone, goals, hints and an effort) and `Outcome` (for each goal proved, refuted with an assignment, or open with a cause; and the proved equalities in order),
- `prove`: simulation classes, structural hashing, matching by truth tables, SAT on candidate pairs, then the goals, with an escalation for the open ones,
- `prove_shared`: the same sweep in parallel tasks that share what they prove, the same at any thread count,
- `simulate`: random patterns only,
- random patterns (SplitMix64, 64 per word).

The engine knows no circuit type, name, clock, unknown value or diagnostic code. It is not trusted: a caller replays an assignment on its own circuit, and the steps let a checker repeat a proof.

It depends on `sc-api`, `sc-kernel`, `sc-sat` and `sc-sim`. Its user is [`sc-check`](/crates/sc-check/).

Design page: [Equivalence](/design/frontend-and-synthesis/equivalence/).
