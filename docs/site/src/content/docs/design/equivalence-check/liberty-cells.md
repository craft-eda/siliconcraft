---
title: Liberty cells
description: How the equivalence check uses a Liberty library for pin directions and library clock gates.
---

The check does not model what a library cell computes. A Liberty library gives it two facts about a cell: the direction of each pin, and whether the cell is an integrated clock gate. The library is read with the `sc-io` Liberty reader and its parse model; `CellLib` (in `sc-equiv-model`) holds the result.

## Pin directions

`CellInfo::pins` lists the `input` and `output` pins of a cell in file order. A bus is listed under the name of the bus, with its own direction or that of its first member that has one. A pin with another direction (`inout`, `internal`) is not listed, because the model has only the two. Gold takes the pin directions of a cell from the library; impl takes them from the ports of the `library` module of the Word IR text. Two paired instances of one cell that disagree on the direction of a pin are refused with `EQV0335`, instead of reporting the pin as present on one side only (`EQV0323`).

## Library clock gates

A cell is an integrated clock gate when it has `clock_gating_integrated_cell` [@liberty-rm, p. 103] with the value `latch_posedge` or `latch_posedge_precontrol`, each with an optional `_obs` suffix. Its pins are the ones marked `clock_gate_clock_pin` [@liberty-rm, p. 234], `clock_gate_enable_pin`, `clock_gate_test_pin` and `clock_gate_out_pin` [@liberty-rm, p. 235]. The gated clock is `clk & latch(en | te)`, which is the model clock gate (`ClockGate`); a cell without a test pin has `te` = 0. A cell that does not mark exactly one clock input, one enable input and one gated clock output, or marks several test pins, is `EQV0334`. Any other style (no latch, falling edge, `postcontrol`, where the test enable bypasses the latch) is not this form: the cell stays a plain cell, and a clock that comes out of it is refused by the clock trace.

An instance of a gate cell becomes the clock gate node and keeps a cell instance of the same name that holds every other pin, the enable and the test enable among them. The existing pairing then applies to it unchanged: the instances are paired by structured path, the cell names are compared (`EQV0327`), a pin on one side only is `EQV0323`, and the inputs are bads with cover targets. So the enable and the test enable of a gate are checked on both sides, not assumed, and the registers behind the gate are compared with the gated clock as their enable. The clock pin and the gated clock pin are carried by the gate node and are not cell pins.

On the Word IR side the instance of a library module whose name is a gate cell of the library is mapped this way. If the ports of the module do not include the clock and enable inputs and the gated clock output of the library, with those directions, the instance is `EQV0214`. Without a library, or for a cell the library does not list, an instance is a plain cell.

## Gold instances

An instance of a module that no source defines is an `UninstantiatedDef` in the slang AST (with `--ignore-unknown-modules`). The gold mapping (`map::cells`) takes the direction of each pin from `CellLib`:

- No library, or a library without cells: `EQV0115`. A library that does not hold the module: `EQV0116`.
- The instance becomes a cell instance of the module name with the generate scopes in front of the instance name. A connected input pin reads its expression; a connected output pin is driven by a fresh signal, and the lvalue is driven from slices of it. A pin that the instance leaves open is not a connection. A connected pin that the library does not list as input or output is `EQV0148`. A pin connected twice is `EQV0150`. Positional connections and parameter overrides are refused (`EQV0101`).
- A gate cell is split by `CellLib::split_gate`, the function the Word IR side calls, into a `ClockGate` and a cell instance of the same name with the other pins; a cell without a test pin gets the constant 0 as test enable. A gate instance that does not bind the clock, enable or gated clock pin is `EQV0149`. A gated clock pin left open still gets a signal, so the gate clocks the registers behind it.

## Pads on the impl side

A three-state net that drives the input of a library cell on the impl side (a pad) reads as `e ? d : free` for each bit that can be undriven, with a fresh free value that gold does not share, as the Word IR format page states for a `tristate`. This holds only where the z comes from three-state drivers through copies and `Op::Resolve`; it is not used when a z constant reaches logic. The miter compares the pad against gold for every free value, so an impl whose driver can be off while gold drives a defined value is different. On the gold side a three-state net into a cell input stays `EQV0311`.

## Cost

`from_liberty` reads each pin of each cell once; a lookup is `O(log cells)`. Mapping an instance costs one lookup. A pad costs one AIG input and one multiplexer per undriven-capable bit.
