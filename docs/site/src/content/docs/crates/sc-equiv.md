---
title: sc-equiv
description: The run API of formal equivalence.
---

Layer 3, in the isolated group of the equivalence crates. It may use the other crates of the group.

`sc-equiv` is the entry point of the group. It holds:

- `ALL_CODES`: the code tables of `sc-equiv`, `sc-equiv-rtl`, `sc-equiv-word`, `sc-equiv-model` and `sc-equiv-net` (prefix `EQV`, EQV 0001 to EQV 0099 for this crate), which `sc-app` registers,
- `run`, the run in frontend and in netlist mode, with its budgets, the `Runner` trait, the verdict and the output files,
- `cones`, the check: the register map, the claims of one step, the reset phase and the search for a difference ([One check for each cone](/design/equivalence-check/cones/)),
- re-exports of the other crates of the group.

It depends on all seven other `sc-equiv-*` crates and on `sc-api`. `sc-app` depends on this crate only.

Design page: [Equivalence](/design/equivalence-check/).
