---
title: sc-check
description: Simulation and SAT-sweeping self-checks of Bit IR for the synthesis passes.
---

Layer 3. It may use any crate of a lower layer, and `sc-sat`, its same-layer exception.

`sc-check` owns the self-checks that the synthesis passes run on their own work. It holds:

- random input patterns (SplitMix64, 64 per word),
- the combinational cut of a Bit IR module and the pairing of two cuts by key,
- bit-parallel simulation of a cut,
- the lazy clause encoding of cones,
- the sweep: simulation classes, then SAT on candidate pairs, then the output pairs,
- the knob set `CheckKnobs` (`check.sim_words`), which no command registers yet,
- the codes (prefix `CHK`).

It depends on `sc-api`, `sc-bit`, `sc-kernel` and `sc-sat`. The check is never the sign-off verdict; that comes from an external tool.

Design page: [Equivalence](/design/frontend-and-synthesis/equivalence/).
