---
title: sc-equiv-model
description: The equivalence model with IR, x rules, bit-blasting and the miter.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-aig`.

`sc-equiv-model` holds the model IR and its verifier (`EQV0301` to `EQV0310`, `EQV0312`, `EQV0321` and `EQV0332`), the rule set with the seeded mutations and the dispatch of the bit-blaster (`blast/`). `seq` flattens the hierarchy, traces the clock of a run (`clock_nets`) and encodes registers, resets and standard clock gates for one clock (`one_clock`), with codes `EQV0314` to `EQV0320` and `EQV0322`; `clock_gate` recognises the standard clock gate. A latch is accepted only as the latch of a standard clock gate and holds no state across steps; every other latch is refused. `step::one_step` builds the graph of one step, on which the claims are asked, `miter::cover` the cover model and `miter::build` the miter of two models (codes `EQV0323` to `EQV0331`); `EQV0333` is a three-state driver on a net with a plain driver; `CellLib` (`cells`) holds the pin directions and the clock gates of a Liberty library (`from_liberty`, `EQV0334` for a gate cell without its pin attributes), and the miter refuses paired instances whose pin directions differ (`EQV0335`); `left_out` is the rule for the cells that cannot change a logic value, which the check leaves out and counts; `functional_module` blasts the function, three-state and flip-flop data of a cell into a model module (`EQV0336` to `EQV0338`, `EQV0343`). The codes use EQV 0300 to EQV 0399. The feature `mutation-controls` is for the seeded rule mutations of the control tests.

It depends on `sc-equiv-aig` and `sc-api`. It never uses `sc-equiv-search`.

Design page: [Equivalence](/design/equivalence-check/).
