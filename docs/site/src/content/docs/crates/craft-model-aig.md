---
title: craft-model-aig
description: The and-inverter graph, its builder and the name tables of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses no other crate of the group.

`craft-model-aig` holds:

- the builder (`AigBuilder`): inputs, latches with an initial value (`Zero`, `One` or `Free`), plain AND gates without hashing or folding, bad-state literals and outputs; `finish` refuses a latch without next state,
- `Lit`, the literal `2 * var + negated`, with variable 0 as false,
- the name tables: `NameTable` (the declared bit behind each latch) and `RailMap` (the x literal of each gold value literal), filled by the miter and read by the register pairing,
- the AIGER writer, the witness reader and writer, `eval` and `check_trace`, and the VCD output.

It uses `craft-aiger` to read the model of a trace check; it uses no other workspace crate outside `craft-api` and `craft-core`. It raises no codes.

Design page: [Equivalence](/design/equivalence-check/).
