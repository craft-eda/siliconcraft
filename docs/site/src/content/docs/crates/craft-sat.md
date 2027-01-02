---
title: craft-sat
description: SAT solving behind one trait, with conflict budgets and cancellation.
---

Layer 2. It may use any crate of a lower layer, and `craft-kernel`, its same-layer exception.

`craft-sat` owns SAT solving. It holds:

- the `SatSolver` trait: clauses added once, many solves under assumptions, a result of model, core or exhausted,
- `BatSolver`, the in-process engine,
- the literal, variable and model types,
- the budget default (`SatKnobs`, not registered yet),
- the codes (prefix `SAT`),
- the generated query sets that the budget default is measured on.

It depends on `craft-api`, `craft-kernel` and `batsat`.

Design page: [SAT solving](/design/platform/sat-solving/).
