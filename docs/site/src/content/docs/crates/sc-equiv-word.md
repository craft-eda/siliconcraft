---
title: sc-equiv-word
description: The Word IR side of the equivalence checker, with an own reader of the text form.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-model`.

`sc-equiv-word` holds the module stubs for the reader of the Word IR text form, written from the format page only, and its mapping into the equivalence model. `CONSTRUCTS` lists the constructs of the text form that the reader supports. The codes use EQV 0200 to EQV 0299.

It depends on `sc-equiv-model` and `sc-api`. It never sees the types of the Word IR crate.

Design page: [Equivalence](/design/equivalence-check/).
