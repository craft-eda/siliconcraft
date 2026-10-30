---
title: sc-equiv-word
description: The Word IR side of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-model`.

`sc-equiv-word` maps the Word IR (read with the text reader of `sc-word`) onto the equivalence model. The mapping and its semantics are this crate's own code.

- The codes use EQV 0200 to EQV 0299. The table is empty.

It depends on `sc-equiv-model` and `sc-api`.

Design page: [Equivalence](/design/equivalence-check/).
