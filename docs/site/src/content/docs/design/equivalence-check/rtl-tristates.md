---
title: RTL mapping of three-state drivers
description: How the gold side maps a z on the right side of an assignment to three-state drivers of the model, how several drivers of one net resolve, and which forms are refused.
---

The model side of three-state drivers is in [Tristates](/design/equivalence-check/tristates/). This page is the mapping from the slang AST.

## Forms

A z on the right side of a continuous assignment, a net declaration assignment or an input connection infers a driver (IEEE 1800-2023 6.6.1, p. 91; 10.3.2, p. 255) [@ieee1800-2023]. The value is read through its conditional, concatenation and conversion skeleton:

- A constant with z bits: each run of z bits is a driver that is never enabled, each other run is the constant.
- `c ? a : z` is an `Op::Tristate` with enable `c` and value `a`; `c ? z : a` has the enable `!c`. A condition wider than one bit is first reduced to one bit with a reduction OR. A condition that is a known constant keeps the live arm only.
- A nested conditional merges its arms: with one arm z the enable is the conjunction of the conditions, with two driver arms the enable and the value are muxed with the same condition (an x condition merges as 11.4.11, Table 11-20). With both arms z the result is a driver that is never enabled, also for an x condition: the bits are undriven, not x.
- A concatenation of such forms is a concatenation of the drivers. A conversion that keeps width and four-state type is transparent.

A z that reaches logic in another way (an operator on a z constant, a z in a replication) is not a driver; the model refuses it with `EQV0311`. A conditional that merges a concatenation of drivers with another value, and a z that passes a conversion that changes the width, are `EQV0134`.

## Several drivers

Each driver is a piece of the bits of its net. On a net the pieces of drivers may overlap each other and plain pieces; the join of the symbol cuts the bits at the edges of all pieces and gives each segment

- no operand: the net is not driven (`Op::Undriven`) there,
- one operand: that piece (a slice of it if the piece is longer),
- several operands: one `Op::Resolve` of the slices (Table 6-2, p. 92).

A plain piece that overlaps a driver is resolved too, so the model raises `EQV0333`. Two plain pieces still overlap with `EQV0112`, and so do two pieces of a variable. The output connections of instances are plain pieces: a bus that several instances drive through their ports is `EQV0112`.

A four-state variable or a net that copies a net keeps the drive: the continuous assignment and the port connection are plain copies, which the model follows.

## Two-state types

A conversion to a two-state type gives 0 for a z (IEEE 1800-2023 6.11.2, p. 110), so a two-state variable always drives its value. The conversion itself is the identity of the model, so `map::floats` finds, through the whole hierarchy, which nets without a drive reach one:

- A net of a three-state driver that is converted is `EQV0134`: the value is a 0 where the net is released, and no copy of the net.
- A bit that nothing drives stays x (it has no value that the identity would get wrong) and goes through an operator that ends the missing drive. An output of a two-state type that reads such a bit is compared by its value only, and the value is x, so a netlist may drive either value there. The design is mapped a second time to find these bits, and a third time with the operators, only when it has such a net and a conversion.

## Strengths

A drive strength (IEEE 1800-2023 10.3.4) decides between the drivers of one net (28.12) and nothing else: a net with one driver has the value of that driver, whatever its strength. So a strength is read and dropped where no other driver can reach its bits, and it is `EQV0134` where it can decide:

- another driver, plain or three-state, drives one of the bits in the body;
- the driver is a three-state one on an output port of a module below the top: a parent may drive the net too, and the mapping of the module does not know. On a port of the top module nothing in the design does: the claim is about the drive and the value that the module alone gives. A plain driver on such a port needs no rule here, because the parent refuses a second driver (`EQV0112`, `EQV0333`);
- `highz0` and `highz1`: a 0 or a 1 of the value is then a z of the net (28.11).

Mapping two drivers of different strength would need the strength levels of 28.12 in `Op::Resolve`, for example for a pull-up (`assign (weak0, weak1) n = 1;`) beside a three-state driver. A design whose logic reads such a net inside the chip would change this; at a pad the net is an `inout` port, which is a wire ([Wires](/design/equivalence-check/wires/)) and refuses logic on it (`EQV0197`) before a strength matters.

## Refusals

- A procedural assignment (block or subroutine) of a value with a z to a variable is `EQV0138`; the walk follows the children that the reader gives.
- The net types `tri0`, `tri1`, `triand`, `trior`, `trireg`, `wand` and `wor`, and a charge strength are `EQV0134`. `tri` is the same net as `wire` (Table 6-1, p. 87).
- An `inout` port is a wire, not a driver: it is read by the connections of `inout` ports and pins only ([Wires](/design/equivalence-check/wires/)); logic that reads or drives it is `EQV0197`.

## Cost

The form walk visits each node of the skeleton once. A driver adds a constant number of nodes, a constant with `r` runs adds `r` nodes. The join is $O(\mathrm{pieces} \log \mathrm{pieces})$ plus, for each segment, its drivers; a bus of `n` drivers over `w` bits costs $O(n w)$ slice nodes at most. The recursion depth is capped at the expression depth, 512 levels (`EQV0125`).

The cases are `tests/rtl/tristate_*.sv`; `tests/it/map_tristate.rs` maps them, checks the nodes and builds the miter with the model.
