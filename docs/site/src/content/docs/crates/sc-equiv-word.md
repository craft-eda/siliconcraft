---
title: sc-equiv-word
description: The Word IR side of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-model`, and it is the one crate of the group that uses `sc-word`.

`sc-equiv-word` reads the Word IR text with the text reader of `sc-word` (`read_text`) and maps the IR onto the equivalence model (`to_model`). The mapping and its semantics are this crate's own code.

- Every case that the format page leaves free becomes a `Free` node: `dontcare`, a division or remainder by zero, a `onehot_mux` off one-hot and a `tristate` that is off. A register without a reset has no initial value. An asynchronous reset keeps its constant; a synchronous reset with a constant value is a `sync_rst`, any other one goes into the data input and the enable.
- Names of registers follow the name grammar of the format page. A name that does not parse gives the note `EQV0213` and the register keeps an internal name. A name that does not name the bits of its register, or shares a bit with another name of the module, is `WRD0121`.
- The cycle rules of the format page, with the bit dependency table, are checked on the IR by this crate (`WRD0104`); it does not rely on the reader for them. Its bit graph has bounds of its own, lower than the reference ones; a graph over them is reported as a cycle.
- Only the modules that the top reaches are mapped. A library module becomes a cell instance, `InstTarget::Cell`. A latch is outside the one-clock subset (`EQV0211`).
- The source scan lets the crate name only the listed paths of `sc-word`: the text reader, the IR data types and the codes.
- The codes use EQV 0200 to EQV 0299: `EQV0211`, `EQV0212`, `EQV0213` and `EQV0215`.

It depends on `sc-equiv-model`, `sc-word`, `sc-db` and `sc-api`.

Design page: [Equivalence](/design/equivalence-check/).
