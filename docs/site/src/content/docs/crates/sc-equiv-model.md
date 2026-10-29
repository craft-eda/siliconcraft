---
title: sc-equiv-model
description: The equivalence model with IR, x rules, bit-blasting and the miter.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-aig`.

`sc-equiv-model` holds the model IR and its verifier (`EQV0301` to `EQV0310`), the rule set with the seeded mutations and the dispatch of the bit-blaster (`blast/`). The modules for the sequential rules, clock gate recognition, the miter with the cover model and the library cell models (`CellLib`) are empty. The codes use EQV 0300 to EQV 0399. The feature `mutation-controls` is for the seeded rule mutations of the control tests.

It depends on `sc-equiv-aig` and `sc-api`. It never uses `sc-equiv-search`.

Design page: [Equivalence](/design/equivalence-check/).
