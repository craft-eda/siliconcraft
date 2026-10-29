---
title: sc-equiv-aig
description: The and-inverter graph, its builder and the name tables of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses no other crate of the group.

`sc-equiv-aig` holds:

- the builder (`AigBuilder`): inputs, latches with an initial value (`Zero`, `One` or `Free`), plain AND gates without hashing or folding, bad-state literals and outputs; `finish` refuses a latch without next state,
- `Lit`, the literal `2 * var + negated`, with variable 0 as false,
- the name tables: `NameTable` (the declared bit behind each latch) and `RailMap` (the x literal of each gold value literal), filled by the miter and read by the search,
- stubs for the AIGER writer, the trace evaluation and the waveform output.

It depends on no other workspace crate. It raises no codes.

Design page: [Equivalence](/design/equivalence-check/).
