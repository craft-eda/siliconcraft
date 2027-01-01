---
title: fc-oracle
description: The right answer for small transition systems, for tests.
---

Layer 3. It may use `fc-ts`. Use it as a dev-dependency only.

`fc-oracle` searches all reachable states of a small system (up to 16 registers and 10 inputs; more is an error, never a wrong answer) with no solver and no engine code:

- for each safety property: holds, or fails with the minimal depth and a trace,
- for each justice property: holds, or a lasso through all justice and fairness sets,
- a report of contradictory assumptions and of states without an allowed successor,
- a trace checker written apart from the replay of [fc-ts](/crates/fc-ts/), so that the two check each other,
- a seeded generator of small systems (random logic, counters, shift registers, rings, FIFOs, arbiters, a saturating counter that fails at depth 2^n - 1, liveness), about half of them failing,
- rewrites that must not change a verdict: permute, complement a register, add unused logic, two copies side by side.
