---
title: fc-oracle
description: The right answer for small transition systems, for tests.
---

Layer 3. It may use `fc-ts`. Use it as a dev-dependency only.

`fc-oracle` searches all reachable states of a small system (up to 16 registers and 10 inputs; more is an error, never a wrong answer; hard caps of 24 registers and 20 inputs hold whatever the limits say) with no solver and no engine code:

- for each safety property: holds, or fails with the minimal depth and a trace,
- for each justice property: holds, or a lasso through all justice and fairness sets,
- a report of contradictory assumptions and of states without an allowed successor,
- the same search on a parsed AIGER model with a reading of its own, to check the import,
- a trace checker (a loop closes on the registers of the cone of the property) written apart from the replay of [fc-ts](/crates/fc-ts/), so that the two check each other,
- a seeded generator of small systems (random logic, counters, shift registers, rings, FIFOs, arbiters, a saturating counter that fails at depth 2^n - 1, liveness, counters that assumptions cut, registers that only an assumption reads, free and literal initial values, chains with dense assumptions), about half of them failing,
- wrong readings of a system (assumptions dropped or negated, initial values misread) to count what the generator tells apart,
- rewrites that must not change a verdict: permute, complement a register, add unused logic, two copies side by side.
