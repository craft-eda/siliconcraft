---
title: craft-prove
description: The shared proof engine, SAT sweeping over small AND/XOR graphs.
---

Layer 2. It may use any crate of a lower layer, and `craft-kernel`, `craft-sat` and `craft-sim`, its same-layer exceptions.

`craft-prove` decides claims about a small graph. It holds:

- `Cone`, an AND/XOR graph of two sides over shared free leaves, with its own numbering,
- `Task` (a cone, goals, hints and an effort) and `Outcome` (for each goal proved, refuted with an assignment, or open with a cause; and the `Proof`: the equalities in order, with what proves each),
- `prove`: simulation classes, structural hashing, matching by truth tables, SAT on candidate pairs, then the goals, with an escalation for the open ones,
- `prove_shared`: the same sweep in parallel tasks that share what they prove, the same at any thread count,
- parities: two literals that are the XOR of the same terms, by equations over GF(2) (`parity`),
- words: two words that are one integer modulo a power of 2, by the adders that the engine finds and proves in both sides (`word`, in `prove_shared`),
- `simulate`: random patterns only,
- integers modulo a power of 2 and linear forms over them (`linear`),
- random patterns (SplitMix64, 64 per word).

The engine knows no circuit type, name, clock, unknown value or diagnostic code. It is not trusted: a caller replays an assignment on its own circuit, and the steps let a checker repeat a proof.

It depends on `craft-api`, `craft-kernel`, `craft-sat` and `craft-sim`. Its users are [`sc-check`](/crates/sc-check/) and [`sc-synth`](/crates/sc-synth/) (the linear forms).

Design page: [Equivalence](/design/frontend-and-synthesis/equivalence/).
