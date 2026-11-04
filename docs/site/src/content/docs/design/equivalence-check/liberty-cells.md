---
title: Liberty cells
description: How the equivalence check uses a Liberty library for pin directions, library clock gates and cell functions.
---

A Liberty library gives the check three facts about a cell: the direction of each pin, whether the cell is an integrated clock gate, and what the cell computes. The library is read with the `sc-io` Liberty reader and its parse model; `CellLib` (in `sc-equiv-model`) holds the result.

## Pin directions

`CellInfo::pins` lists the `input` and `output` pins of a cell in file order. A bus is listed under the name of the bus, with its own direction or that of its first member that has one. A pin with another direction (`inout`, `internal`) is not listed, because the model has only the two. Gold takes the pin directions of a cell from the library; impl takes them from the ports of the `library` module of the Word IR text. Two paired instances of one cell that disagree on the direction of a pin are refused with `EQV0335`, instead of reporting the pin as present on one side only (`EQV0323`).

## Library clock gates

A cell is an integrated clock gate when it has `clock_gating_integrated_cell` [@liberty-rm, p. 103] with the value `latch_posedge` or `latch_posedge_precontrol`, each with an optional `_obs` suffix. Its pins are the ones marked `clock_gate_clock_pin` [@liberty-rm, p. 234], `clock_gate_enable_pin`, `clock_gate_test_pin` and `clock_gate_out_pin` [@liberty-rm, p. 235]. The gated clock is `clk & latch(en | te)`, which is the model clock gate (`ClockGate`); a cell without a test pin has `te` = 0. A cell that does not mark exactly one clock input, one enable input and one gated clock output, or marks several test pins, is `EQV0334`. Any other style (no latch, falling edge, `postcontrol`, where the test enable bypasses the latch) is not this form: the cell stays a plain cell, and a clock that comes out of it is refused by the clock trace.

An instance of a gate cell becomes the clock gate node. The node models the clock, the enable, the test enable and the gated clock. A cell instance of the same name with the other pins stays when one of them is neither the enable nor the test enable (`GateSplit::keeps_instance`), so the miter pairs it with the other side and compares that pin; the existing pairing then applies to it (structured path, `EQV0327`, `EQV0323`, inputs as bads with cover targets, the enable and the test enable among them). A gate cell with only those pins, which is every gate of sky130, leaves no instance on any side, so a library gate pairs with the same cell and with an RTL gate (a latch transparent while the clock is low and an `and`) alike. The enable and the test enable are then checked through the registers behind the gate, which are compared with the gated clock as their enable, not assumed.

On the Word IR side the instance of a library module whose name is a gate cell of the library is mapped this way. If the ports of the module do not include the clock and enable inputs and the gated clock output of the library, with those directions, the instance is `EQV0214`. Without a library, or for a cell the library does not list, an instance is a plain cell.

## Gold instances

An instance of a module that no source defines is an `UninstantiatedDef` in the slang AST (with `--ignore-unknown-modules`). The gold mapping (`map::cells`) takes the direction of each pin from `CellLib`:

- No library, or a library without cells: `EQV0115`. A library that does not hold the module: `EQV0116`.
- The instance becomes a cell instance of the module name with the generate scopes in front of the instance name. A connected input pin reads its expression; a connected output pin is driven by a fresh signal, and the lvalue is driven from slices of it. A pin that the instance leaves open is not a connection. A connected pin that the library does not list as input or output is `EQV0148`. A pin connected twice is `EQV0150`. Positional connections and parameter overrides are refused (`EQV0101`).
- A gate cell is split by `CellLib::split_gate`, the function the Word IR side calls, into a `ClockGate` and, when one of the other pins is neither the enable nor the test enable, a cell instance of the same name with the other pins; a cell without a test pin gets the constant 0 as test enable. A gate instance that does not bind the clock, enable or gated clock pin is `EQV0149`. A gated clock pin left open still gets a signal, so the gate clocks the registers behind it.

## Cell functions

`functional_module(lib, cell)` builds one model module for a cell from its Liberty `function`, `three_state` and `ff` data. The checker blasts the expressions itself (`sc_io::liberty::expr` parses them); the synthesis library build is not used. `from_liberty` parses every expression once; a function that does not parse, a bus or a statetable only marks the cell, and the error (`EQV0336`) is raised when that cell is asked for.

- `function` [@liberty-rm, p. 248]: `'` and `!` are not, `^` xor, `*`, `&` and a space and, `+` and `|` or, `0` and `1` constants; inversion binds first, then xor, then and, then or. Each operator is the bitwise op of the model on one bit, so x propagates by the operator rules and gold (`Dual`) and impl (`Two`) read the same module. A name must be an input pin, or in an output function a state variable of the `ff` group; any other name is `EQV0336`.
- `three_state` [@liberty-rm, p. 280] is the condition that gives high impedance, so the output is `Op::Tristate` with the enable `!condition` and the data `function`.
- `ff` [@liberty-rm, p. 157 to 161]: the first state variable is a register `Reg` with `next_state` as data; `next_state` may read the first state variable, not the second (`EQV0337`). `clocked_on` must be a pin (rising edge) or the inverse of a pin (falling edge of the pin); the one-clock encoder then accepts the rising edge and refuses the falling edge with `EQV0317`. `clear` alone loads 0 and `preset` alone loads 1, asynchronously (Table 11, p. 161). A flip-flop with both `clear` and `preset` is refused (`EQV0338`): the model register has one asynchronous control, and building it from extra gates would lose a preset that arrives while a clock gate is closed.
- `latch` [@liberty-rm, p. 183]: the first state variable is a model latch `Latch`, transparent while `enable` is 1, with `data_in` as data. `clear` and `preset` act at their level with the meaning of the `ff` group: the latch is transparent while `enable | clear` with data `data_in & !clear` (`enable | preset` and `data_in | preset` for a preset), which holds the same value in every state. The complement of the state variable is built only when an output reads it. A missing `enable` or `data_in`, an `enable_also`, both `clear` and `preset`, or a state variable read in `enable`, `data_in`, `clear` or `preset` is `EQV0342`. A latch that builds is accepted by the one-clock encoder only in the clock gate form of [Model](/design/equivalence-check/); any other use of the cell is `EQV0314`, whose message names the cell (the module of the latch) and the instance. All 18 latch cells of sky130 HD build.
- `clocked_on_also` (two-stage flip-flop) or any other `clocked_on` is `EQV0337`. An integrated clock gate and a cell without any output function (a filler, a diode) give no module: `split_gate` takes a gate apart.

The held Liberty Reference Manual has the pages cited above. Edge reading: the active edge is the rising edge of the `clocked_on` expression, so `"!CLK_N"` is the falling edge of `CLK_N`.

`ModuleCache` builds each cell once for a run and returns the same module for every instance.

## Pads on the impl side

A three-state net that drives the input of a library cell on the impl side (a pad) reads as `e ? d : free` for each bit that can be undriven, with a fresh free value that gold does not share, as the Word IR format page states for a `tristate`. This holds only where the z comes from three-state drivers through copies and `Op::Resolve`; it is not used when a z constant reaches logic. The miter compares the pad against gold for every free value, so an impl whose driver can be off while gold drives a defined value is different. On the gold side a three-state net into a cell input stays `EQV0311`.

## Cost

`from_liberty` reads each pin of each cell and parses each expression once. A module has one signal and node per node of the function trees plus a constant for ports and the register. `ModuleCache` builds a cell on its first use, so a design of millions of instances of a few hundred cells builds a few hundred modules. A lookup is $O(\log \mathrm{cells})$. Mapping an instance costs one lookup. A pad costs one AIG input and one multiplexer per undriven-capable bit.
