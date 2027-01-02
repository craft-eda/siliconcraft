---
title: sc-check
description: Simulation and SAT-sweeping self-checks of Bit IR for the synthesis passes.
---

Layer 3. It may use any crate of a lower layer.

`sc-check` owns the self-checks that the synthesis passes run on their own work. It holds:

- the combinational cut of a Bit IR module and the pairing of two cuts by key,
- bit-parallel simulation of a cut,
- the check of two circuits: their cones copied into one graph for the proof engine [`craft-prove`](/crates/craft-prove/), its answer by cut point, and the replay of every difference,
- the knob set `CheckKnobs` (`check.*`),
- the codes (prefix `CHK`).

It depends on `craft-api`, `craft-bit`, `craft-kernel`, `craft-prove`, `craft-sat` and `craft-sim`. The check is never the sign-off verdict; that comes from an external tool.

Design page: [Equivalence](/design/frontend-and-synthesis/equivalence/).
