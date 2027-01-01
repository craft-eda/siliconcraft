---
title: fc-ts
description: The transition system that the engines of the formal checker share.
---

Layer 2. It may use `sc-aiger` and `sc-api`.

`fc-ts` holds one read-only transition system for a design, and what every engine needs around it:

- flat arrays with `u32` ids: and-inverter nodes with complemented literals, inputs, registers (next literal, initial value 0, 1, free or a literal), assumptions, safety properties (a bad literal) and liveness properties (justice sets and fairness, as in AIGER 1.9 [@aiger11]); names beside the arrays,
- a builder, and a conversion from a parsed `sc-aiger` model and back; malformed input gives diagnostics (prefix `FCT`),
- the cone of influence of a set of properties (assumptions, fairness and initial literals included), as one sorted list with offsets and a reusable workspace with a constant-time local index,
- a trace (the registers and inputs it lists, the initial values, inputs per cycle, for liveness a lasso with its loop start) and a replay that evaluates the cone only and decides by evaluation alone whether it is a real counterexample; a loop closes on the registers of the cone, and a trace that leaves out a register or input of the cone is refused.

Assumptions must hold in every cycle. A path has allowed cycles only, a failing cycle needs no successor, and a justice property fails on an infinite path of allowed cycles. The crate documentation gives the rules in full.

The engines are tested against [fc-oracle](/crates/fc-oracle/).
