---
title: Liberty cells
description: How the equivalence check uses a Liberty library for pin directions, library clock gates and cell functions.
---

A Liberty library gives the check four facts about a cell: the direction of each pin, whether the cell is an integrated clock gate, what the cell computes, and whether it [cannot change a logic value](/design/equivalence-check/netlist/#cells-that-are-left-out). The library is read with the `sc-liberty` reader and its parse model; `CellLib` (in `sc-equiv-model`) holds the result.

## Pin directions

`CellInfo::pins` lists the `input` and `output` pins of a cell in file order. A bus is listed under the name of the bus, with its own direction or that of its first member that has one. An `inout` pin is not listed there but in `CellInfo::inouts`: it is a wire pin of a cell without a function ([Wires](/design/equivalence-check/wires/)). A pin with another direction (`internal`) is not listed, because the model has only the two. Gold takes the pin directions of a cell from the library; impl takes them from the ports of the `library` module of the Word IR text. Two paired instances of one cell that disagree on the direction of a pin are refused with `EQV0335`, instead of reporting the pin as present on one side only (`EQV0323`).

## Library clock gates

A cell is an integrated clock gate when it has `clock_gating_integrated_cell` [@liberty-rm, p. 103] with the value `latch_posedge` or `latch_posedge_precontrol`, each with an optional `_obs` suffix. Its pins are the ones marked `clock_gate_clock_pin` [@liberty-rm, p. 234], `clock_gate_enable_pin`, `clock_gate_test_pin` and `clock_gate_out_pin` [@liberty-rm, p. 235]. The gated clock is `clk & latch(en | te)`, which is the model clock gate (`ClockGate`); a cell without a test pin has `te` = 0. A cell that does not mark exactly one clock input, one enable input and one gated clock output, or marks several test pins, is `EQV0334`. Any other style (no latch, falling edge, `postcontrol`, where the test enable bypasses the latch) is not this form: the cell stays a plain cell, and a clock that comes out of it is refused by the clock trace.

An instance of a gate cell becomes the clock gate node. The node models the clock, the enable, the test enable and the gated clock. A cell instance of the same name with the other pins stays when one of them is neither the enable nor the test enable (`GateSplit::keeps_instance`), so the miter pairs it with the other side and compares that pin; the existing pairing then applies to it (structured path, `EQV0327`, `EQV0323`, inputs as bads with cover targets, the enable and the test enable among them). A gate cell with only those pins, which is every gate of sky130, leaves no instance on any side, so a library gate pairs with the same cell and with an RTL gate (a latch transparent while the clock is low and an `and`) alike. The enable and the test enable are then checked through the registers behind the gate, which are compared with the gated clock as their enable, not assumed.

A clock gate whose instance does not have the clock and enable inputs and the gated clock output of the library, with those directions, is `EQV0149` in the RTL, `EQV0214` in the Word IR and `EQV0412` in a netlist.

## What an instance of a cell is

One rule, `CellLib::model`, says what an instance of a library cell is in the model. It reads the Liberty data of the cell and nothing else:

| The library gives | An instance is |
|---|---|
| an integrated clock gate of the form above | a clock gate |
| the whole function (`function`, `three_state`, `ff`, `latch`) in a form that the model holds | its function, see [Cell functions](#cell-functions) |
| no output function: a memory view, a supply pad | a black box |
| a function that the model has no form for: a pad that drives an `inout` pin, a flip-flop that is refused below | a black box |

A black box is paired by the path of its instance: both designs read the same free outputs, and each input bit is a compared bit.

**The rule is the same on every side.** Gold, the Word IR and a netlist read one `CellLib`, and the rule does not see the design or the side, so a cell cannot be logic in one design and a black box in the other. `Binder` applies it to the RTL and the Word IR when a module is mapped; the netlist mapping asks for it once per cell. An instance of a black box that only one of the designs has is `EQV0325`, and one whose partner is another cell is `EQV0327`: an error, never `equivalent`. When such a cell has a function that the model cannot hold, the reason follows with its own code (`EQV0336` to `EQV0338`, `EQV0342`, `EQV0343`).

**Why it is right.** The statement of the check is that the netlist does what the RTL says. The RTL says "this cell", and the Liberty file is the only description of the cell that the run has. A cell with a known function is therefore no different from the same logic written in the RTL: synthesis may resize it, merge it, move it over a hierarchy border or remove it, and the proof follows, while a swapped pin is a difference. Its flip-flops and latches are register bits of gold, and its clocks are followed as those of a netlist ([Clock nets](/design/equivalence-check/)): through buffers, inverters and gates, and through a multiplexer whose select is known. As a black box it would hide more than it shows: a clock out of it is no clock, and a netlist without the instance is refused.

**x.** Gold reads the function with two rails, so the operator tables apply, as for RTL logic. A multiplexer cell is `(A0 & !S) | (A1 & S)`, so an x select gives x also when both data inputs are 1, and an open input pin is a net without a driver, which reads as x. Where gold is x the netlist may have any value. The outputs of a black box have no x.

**Pins.** An instance that binds a pin that the function does not have, or has in the other direction, is `EQV0371`. A cell with a function, or a clock gate, on a wire of `inout` ports is `EQV0372` (`EQV0416` in a netlist), because such a [wire](/design/equivalence-check/wires/) has no value that logic could read. A clock pin (`clock : true`) of a flip-flop that stays a black box is compared as a clock, like the one of a memory.

**`black_boxes` is a binding.** An entry says that a module of the RTL stands for a library cell. It does not say that the cell is opaque: the rule above decides that by the cell. The body of the module, if it has one, is not read, and the Liberty function takes its place. So an entry is a statement of the user that the check trusts: it does not compare the body with the cell. An entry that binds a wrong cell gives a proof against the function of that cell. A module with a body should be bound only when the body is a simulation model of the cell; without an entry the body is read and proved like all other RTL.

**A module without a body and without an entry** is an empty module for the RTL reading: its outputs are nets without a driver. `elaborate` refuses it as unbound (`RTL0278`), and gold reads the outputs as x. A clock from it is refused (`EQV0317`).

**Measured.** `ibex.minimal` and `cv32e40p.default` with a clock gate wrapper that is an instance of `sky130_fd_sc_hd__sdlclkp_1`, declared as a module without a body and bound by `black_boxes` (release build, 6 threads): `equiv.netlist` and `equiv.frontend` prove both. With the enable of the gate tied to 1 in the netlist, and with the data pins of one `mux2_1` swapped, both netlists are `different`. The pad `sky130_ef_io__gpiov2_pad_wrapped` of the sky130 I/O library has a function on an `inout` pin and a bus; it stays a black box, and a netlist with its `OUT` and `OE_N` swapped is `different`.

What would change the rule: a library whose function is known to be wrong for a cell, which would need a way to say that one cell is opaque.

## Gold instances

An instance of a module that no source defines is an `UninstantiatedDef` in the slang AST (with `--ignore-unknown-modules`). The gold mapping (`map::cells`) takes the direction of each pin from `CellLib`:

- No library, or a library without cells: `EQV0115`. A library that does not hold the module: `EQV0116`.
- The instance is what [the rule](#what-an-instance-of-a-cell-is) says of the cell, named with the generate scopes in front of the instance name. A connected input pin reads its expression; a connected output pin is driven by a fresh signal, and the lvalue is driven from slices of it. A pin that the instance leaves open is not a connection. A connected pin that the library does not list as input or output is `EQV0148`. A pin connected twice is `EQV0150`. Positional connections and parameter overrides are refused (`EQV0101`).
- A gate cell is split by `CellLib::split_gate` into a `ClockGate` and, when one of the other pins is neither the enable nor the test enable, a cell instance of the same name with the other pins; a cell without a test pin gets the constant 0 as test enable, and a test pin that the instance leaves open is a net without a driver. A gated clock pin left open still gets a signal, so the gate clocks the registers behind it.

## Cell functions

`functional_module(lib, cell)` builds one model module for a cell from its Liberty `function`, `three_state` and `ff` data. The checker blasts the expressions itself (`sc_liberty::expr` parses them); the synthesis library build is not used. `from_liberty` parses every expression once; a function that does not parse, a bus next to a function or a statetable only marks the cell, which stays a black box with the reason `EQV0336`. The codes in this section name what the model has no form for; a run reports one only when an instance of the cell has no partner or another cell as its partner.

- `function` [@liberty-rm, p. 248]: `'` and `!` are not, `^` xor, `*`, `&` and a space and, `+` and `|` or, `0` and `1` constants; inversion binds first, then xor, then and, then or. Each operator is the bitwise op of the model on one bit, so x propagates by the operator rules and gold (`Dual`) and impl (`Two`) read the same module. A name must be an input pin, or in an output function a state variable of the `ff` group; any other name is `EQV0336`.
- `three_state` [@liberty-rm, p. 280] is the condition that gives high impedance, so the output is `Op::Tristate` with the enable `!condition` and the data `function`.
- `ff` [@liberty-rm, p. 157 to 161]: the first state variable is a register `Reg` with `next_state` as data; `next_state` may read the first state variable, not the second (`EQV0337`). `clocked_on` must be a pin (rising edge) or the inverse of a pin (falling edge of the pin); the one-clock encoder then accepts the rising edge and refuses the falling edge with `EQV0317`. `clear` alone loads 0 and `preset` alone loads 1, asynchronously; both active load the value Table 11 (p. 161) gives for that row, computed from the two controls: `clear_preset_var1` for the first state variable, and, only when an output reads the second state variable, the pair is checked as below. The model stores only the first state variable and reads the second as its `Not`. That is right outside the both-active row (Table 11's `!next_state`, `0`/`1` and `1`/`0` rows). With both controls active the two variables take `clear_preset_var1` and `clear_preset_var2`, and the second keeps its value after both release until the next event; that equals the complement of the first only for (`H`, `L`) and (`L`, `H`). A cell whose output reads the second state variable with any other pair is refused (`EQV0343`). `Reg::async_rst` holds the value as a signal, not a constant, so it can carry this computed mux; the merge that gives a single asynchronous control its sticky behaviour (`seq::lower_async`, which writes the value into the register's own stored field every step the control is active, independent of the clock) applies to the computed value exactly as it does to a constant one.

  Table 10 (p. 158) gives `clear_preset_var1`/`var2` one of `L` (0), `H` (1), `N` (holds the stored value), `T` (toggles it) or `X` (unknown). The model builds `L`, `H` and `X` (a free value on the implementation side); `N` and `T` need the register's own current value from inside its own asynchronous override, a self-reference `Reg::async_rst` cannot express, and stay refused (`EQV0338`). A missing `clear_preset_var1` is always refused, since the first state variable is the register's own stored output; a missing `clear_preset_var2` is refused (`EQV0338`) only when an output reads the second state variable.

  The real ASAP7 cell `DFFASRHQNx1_ASAP7_75t_R` has `clear_preset_var1 : L` and `clear_preset_var2 : L` (both 0, matching Example 19 of the manual, p. 162): its only output, `QN`, has `function : "IQN"`, the literal name of the first state variable (`ff (IQN, IQNN)` names it first, per the manual's order), so `QN` reads the first state variable directly, not the second, and the cell builds although `clear_preset_var2` is missing. Six sky130 cells (`dfbbn_1`, `dfbbn_2`, `dfbbp_1`, `sdfbbn_1`, `sdfbbn_2`, `sdfbbp_1`) have `clear_preset_var1 : "H"`, `clear_preset_var2 : "L"` and an output reading each state variable (`Q` and `Q_N`); all six build, since (`H`, `L`) is a complementary pair. No cell of either library uses `N`, `T` or a missing-and-read `clear_preset_var2`, which would change this to a refusal.
- `latch` [@liberty-rm, p. 183]: the first state variable is a model latch `Latch`, transparent while `enable` is 1, with `data_in` as data. `clear` and `preset` act at their level with the meaning of the `ff` group: the latch is transparent while `enable | clear` with data `data_in & !clear` (`enable | preset` and `data_in | preset` for a preset), which holds the same value in every state. The complement of the state variable is built only when an output reads it. A missing `enable` or `data_in`, an `enable_also`, both `clear` and `preset`, or a state variable read in `enable`, `data_in`, `clear` or `preset` is `EQV0342`. A latch that builds is accepted by the one-clock encoder only in the clock gate form of [Model](/design/equivalence-check/); any other use of the cell is `EQV0314`, whose message names the cell (the module of the latch) and the instance. All 18 latch cells of sky130 HD build.
- `clocked_on_also` (two-stage flip-flop) or any other `clocked_on` is `EQV0337`. An integrated clock gate and a cell without any output function (a filler, a diode, a memory view, also with bus groups) give no module: `split_gate` takes a gate apart.

The held Liberty Reference Manual has the pages cited above. Edge reading: the active edge is the rising edge of the `clocked_on` expression, so `"!CLK_N"` is the falling edge of `CLK_N`.

Each mapping of a design builds a cell once and uses the module for every instance.

## Pads on the impl side

A three-state net that drives the input of a library cell on the impl side (a pad) reads as `e ? d : free` for each bit that can be undriven, with a fresh free value that gold does not share, as the Word IR format page states for a `tristate`. This holds only where the z comes from three-state drivers through copies and `Op::Resolve`; it is not used when a z constant reaches logic. The miter compares the pad against gold for every free value, so an impl whose driver can be off while gold drives a defined value is different. On the gold side a three-state net into a cell input stays `EQV0311`.

## Cost

`from_liberty` reads each pin of each cell and parses each expression once. A module has one signal and node per node of the function trees plus a constant for ports and the register. A cell is built on its first use, so a design of millions of instances of a few hundred cells builds a few hundred modules. A lookup is $O(\log \mathrm{cells})$. Mapping an instance costs one lookup. A pad costs one AIG input and one multiplexer per undriven-capable bit.
