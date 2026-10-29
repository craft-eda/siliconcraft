---
title: sc-equiv-model
description: The equivalence model with IR, x rules, bit-blasting and the miter.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-aig`.

`sc-equiv-model` holds the module stubs for the model IR, the x rules, bit-blasting (`blast/`), the sequential rules, clock gate recognition, the miter with the cover model and the library cell models (`CellLib`). The codes use EQV 0300 to EQV 0399. The feature `mutation-controls` is for the seeded rule mutations of the control tests.

It depends on `sc-equiv-aig` and `sc-api`. It never uses `sc-equiv-search`.

Design page: [Equivalence](/design/equivalence-check/).
