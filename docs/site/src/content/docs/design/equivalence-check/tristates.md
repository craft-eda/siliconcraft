---
title: Tristates
description: How the equivalence check models three-state drivers, resolves several drivers of one net, and compares a port that either side can leave undriven.
---

The model has no z rail (see [Semantics](/design/equivalence-check/semantics/)). A net that a three-state driver drives carries a drive instead: one extra pair of literals per bit that says whether the bit is driven. The drive is an enable. No operator reads it.

## Rules

- `Op::Tristate { en, d }` drives `d` where `en` is 1 and does not drive where `en` is 0. An x enable gives an unknown drive and an x value.
- The value rail of an x bit follows [Semantics](/design/equivalence-check/semantics/#the-value-of-an-x-bit); the drive is no value rail.
- `Op::Resolve` joins the drivers of one net by IEEE 1800-2023 6.6.1, Table 6-2 [@ieee1800-2023, p. 92]: no driver on, the bit is not driven and reads x; one driver on, its value; several on with the same value, that value; several on with different values, x. An operand that is not a three-state net (a plain driver) is refused with `EQV0333`.
- The drive follows the net through copies: a slice, a concatenation, a replication and an extension keep the drive of each source bit, and a bit that no operand supplies (the fill of an extension) is driven. A library cell is no copy: a buffer cell reads the bit as an operator does. A continuous assignment or a port connection that copies a net is such a copy, so a 4-state variable assigned from a net has the net's drive.
- An operator that reads a bit that may be z is refused with `EQV0311` [@ieee1364-1-2002, p. 13]: this includes the data of a conditional or a select, a dynamic slice, the enable and data of a driver, the input of a library cell on the gold side and the data and controls of a register, a latch or a clock gate.
- On the impl side a three-state net into the input of a library cell (a pad) is not refused: the bit reads `driven ? d : free`, with a fresh free value that gold does not share, so the pad bad compares gold against every value the pad can see while nothing drives it. This holds for nets whose z comes from three-state drivers through copies and `Op::Resolve`, and only when no z constant reaches logic ([Liberty cells](/design/equivalence-check/liberty-cells/)).
- A conversion to a two-state type (IEEE 1800-2023 6.11.2) is no copy: a z does not pass it. The gold side keeps the conversion as the identity and refuses one whose value can come from a three-state driver through copies and ports (`EQV0134`, `map::floats`), also the read of a two-state member of a four-state packed struct (7.2.1); a design with three-state drivers is mapped a second time to find them.
- A net that nothing drives is x, not z (IEEE 1364.1-2002 5.4): `Op::Undriven` has the value x and a known drive of 0, and it is not a z source. Its drive passes through copies (slice, concatenation, replication, extension), so an output that is or copies it still compares its enable. Logic, the data of a conditional, select or dynamic slice and the enable and data of a driver read it as x without a refusal, and the drive ends there. In `Op::Resolve` it is a driver that is never on.
- The z analysis is exact for the nets of three-state drivers. Any other z source (a constant with a z bit that reaches logic) keeps the over-approximation: every input of a module then counts as possibly z.
- On the Word IR side a `tristate` op is a driver. The enable of an output bit is the enable of the driver that the output reads directly, or through concatenation, slicing, replication and extension only; any other output bit is driven.

## Comparison

An output bit where either side can leave the bit undriven (gold has a drive, or impl reads a driver) has two bads, `port[i].en` and `port[i]`:

- `port[i].en` fires when gold's drive is known and differs from impl's enable.
- `port[i]` fires when gold drives a defined value and impl's value differs.

Every other bit has the single bad of the plain comparison. The cover model has one target for each bad: the drive is known after step 0 for `.en`, and the bit is driven and defined after step 0 for the value. A bit whose drive is unknown (an x enable) is not compared by either bad; its `.en` target and its value target are unreachable there and the run reports them as vacuous.

## Cost

The blaster is linear in the number of driver bits. Each bit adds a constant number of AND nodes per driver. The drive map has one entry per signal that carries a drive. The miter adds two bads and two cover targets for each undriven-capable output bit.
