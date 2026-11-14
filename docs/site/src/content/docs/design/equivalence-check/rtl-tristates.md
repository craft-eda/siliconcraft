---
title: RTL mapping of three-state drivers
description: How the gold side maps a z on the right side of an assignment to three-state drivers of the model, how several drivers of one net resolve, and which forms are refused.
---

The model side of three-state drivers is in [Tristates](/design/equivalence-check/tristates/). This page is the mapping from the slang AST.

## Forms

A z on the right side of a continuous assignment, a net declaration assignment or an input connection infers a driver (IEEE 1800-2023 6.6.1, p. 91; 10.3.2, p. 255) [@ieee1800-2023]. The value is read through its conditional, concatenation and conversion skeleton:

- A constant with z bits: each run of z bits is a driver that is never enabled, each other run is the constant.
- `c ? a : z` is an `Op::Tristate` with enable `c` and value `a`; `c ? z : a` has the enable `!c`. A wide condition is reduced with a reduction or first. A condition that is a known constant keeps the live arm only.
- A nested conditional merges its arms: with one arm z the enable is the conjunction of the conditions, with two driver arms the enable and the value are muxed with the same condition (an x condition merges as 11.4.11, Table 11-20).
- A concatenation of such forms is a concatenation of the drivers. A conversion that keeps width and four-state type is transparent.

A z that reaches logic in another way (an operator on a z constant, a z in a replication) is not a driver; the model refuses it with `EQV0311`. A conditional that merges a concatenation of drivers with another value, and a z that passes a conversion that changes the width, are `EQV0134`.

## Several drivers

Each driver is a piece of the bits of its net. On a net the pieces of drivers may overlap each other and plain pieces; the join of the symbol cuts the bits at the edges of all pieces and gives each segment

- no operand: the net is not driven (`Op::Undriven`) there,
- one operand: that piece (a slice of it if the piece is longer),
- several operands: one `Op::Resolve` of the slices (Table 6-2, p. 92).

A plain piece that overlaps a driver is resolved too, so the model raises `EQV0333`. Two plain pieces still overlap with `EQV0112`, and so do two pieces of a variable. The output connections of instances are plain pieces: a bus that several instances drive through their ports is `EQV0112`.

A variable or a net that copies a net keeps the drive: the continuous assignment and the port connection are plain copies, which the model follows.

## Refusals

- A procedural assignment (block or subroutine) of a value with a z to a variable is `EQV0138`; the walk follows the children that the reader gives.
- The net types `tri0`, `tri1`, `triand`, `trior`, `trireg`, `wand` and `wor`, and a drive or charge strength on a net or a continuous assignment are `EQV0134`. `tri` is the same net as `wire` (Table 6-1, p. 87).
- An `inout` port is a wire, not a driver: it is read by the connections of `inout` ports and pins only ([Wires](/design/equivalence-check/wires/)); logic that reads or drives it is `EQV0197`.

## Cost

The form walk visits each node of the skeleton once. A driver adds a constant number of nodes, a constant with `r` runs adds `r` nodes. The join is $O(\mathrm{pieces} \log \mathrm{pieces})$ plus, for each segment, its drivers; a bus of `n` drivers over `w` bits costs $O(n w)$ slice nodes at most. The recursion depth is capped at the expression depth, 512 levels (`EQV0125`).

The cases are `tests/rtl/tristate_*.sv`; `tests/it/map_tristate.rs` maps them, checks the nodes and builds the miter with the model.
