---
title: Netlist mapping
description: How a gate-level Verilog netlist becomes the implementation side of the equivalence model.
---

`sc-equiv-net` reads a netlist with `sc_verilog::read` and maps the parse model onto the equivalence model. The loader of `sc-io` is not used (the group never uses `sc-io`): it joins nets and ties constants by its own rules, and the check owns the meaning of the netlist.

## Rules

- **Modules.** One model module per netlist module that the top reaches, in file order. A module name defined twice is `EQV0402`; a recursive hierarchy is refused by the verifier of the model (`EQV0306`).
- **Ports.** Header order. A scalar port is named `p`, a vector port `p[msb:lsb]` with the declared bounds, and the characters `\ , . [ ]` of a name are escaped with a backslash so the name is one identifier. Bit 0 of a signal is the rightmost declared position (index `lsb` of `[msb:lsb]`), so a port `[0:7]` has index 7 at bit 0. The miter pairs ports by the text of this name. An `inout` port is a wire port: it has no model port and joins the wires of the module ([Wires](/design/equivalence-check/wires/)); declarations that contradict each other or the port list are `EQV0404`.
- **Nets.** Joined by name only. A name that no declaration declares is `EQV0403`; there are no implicit nets. Selects must lie inside the declared range and run in its direction (`EQV0406`). Widths must agree exactly, for an `assign` and for a port connection (`EQV0407`); nothing is extended or truncated.
- **Drivers.** Each bit of a net has at most one driver: an input port, a supply net, an output pin, or the right side of an `assign`. A second driver is `EQV0410`. A constant on an output pin or on the left of an `assign` is `EQV0411`. A bit with no driver is `Op::Tristate { en: 0, d: x }`, as on the gold side. A net that nothing reads has no signal.
- **Assign.** `assign l = r` makes each bit of `l` a copy of the same position of `r`. A copy is followed to its source when the net is built, so a bus whose bits copy other bits of the same bus is not a word-level cycle. A loop of copies is `EQV0303`.
- **Constants.** `0` and `1` as written. An `x` is a constant x: gold reads it as x and the implementation side as a free value, the rule for an x primary of the model. A `z` read by an instance input or by the right side of an `assign` is a constant z, which the model refuses where it reaches logic (`EQV0311`). On the driven side of an `assign` a `z` bit drives nothing: the bit stays undriven, or keeps its other driver.
- **Instances of netlist modules** are `InstTarget::Module`, bound by port name or by position. An unconnected input is an undriven net; an unconnected output is a signal that nothing reads. A port that the module does not have, a port bound twice, or too many positions is `EQV0409`.
- **Instances of library cells** with a function are instances of the functional module of the cell (built once for each distinct cell, see [Liberty cells](/design/equivalence-check/liberty-cells/)); a pin the netlist leaves open reads an undriven net or drives a signal nothing reads. A cell that cannot be built (`EQV0336` to `EQV0338`, `EQV0343`) stops the run and is reported once for the cell. A cell without a function is an `InstTarget::Cell` black box with the pin directions of the Liberty library. A master that is no module of the netlist, no cell of the Liberty files and no [cell of the LEF files without a signal](#cells-that-are-left-out) is `EQV0408`. Pins bind by name; a pin the cell does not list as input or output, or one bound twice, or a position binding is `EQV0409`. Pins of a black box that the netlist leaves unconnected are not bound. An integrated clock gate cell becomes a model `ClockGate`, and a cell instance of its other pins only when one of them is neither the enable nor the test enable (`CellLib::split_gate`, `GateSplit::keeps_instance`); a gate instance that lacks the pins of the gate is `EQV0412`.
- **Registered outputs.** `CellDeps` reads the Liberty `function` of each scalar output pin (even on cells with `bus` groups): the input pins it names are its combinational dependencies, and the state variable of an `ff` group is a registered value that reads nothing in the same step; bidirectional (`inout`) pins are cut at the instance boundary (`sta_bidirect_inst_paths_enabled` default `false`, [@opensta-variables-source]). A state variable of a `latch` reads every input. A pin without a `function` reads every input, except an output of a cell without `seq` whose timing groups are all clock edges (see [Memory black boxes](#memory-black-boxes)). Without `CellDeps`, every output of a cell reads every input, so a ring through a flip-flop is `EQV0303`.

## Cells that are left out

The back end adds cells that cannot change a logic value: taps, fillers, decaps and antenna diodes. Gold has none of them, so they have no partner. The rule (`sc_equiv_model::left_out`) reads what the library says of the pins, never the name of a cell:

| Cell | Gold | Netlist |
|---|---|---|
| No signal pin (`supply_only`): a tap, a filler, a decap | left out | left out |
| Inputs only and no state (`inputs_only`): an antenna diode, a monitor macro | compared; `EQV0325` when the netlist lacks it | left out when gold has no instance of that path, else compared |
| Every other cell | stays | stays: a cell with a function is modelled, one without needs its partner in gold (`EQV0325`) |

A cell with inputs only can be in the RTL on purpose. It changes no value, but what drives its inputs is what the design computes for it. So one that gold has is paired, and each input bit is a claim. Any instance of gold with the path counts, also one of a module.

**What the library has to say.** A Liberty cell has inputs only when each `pin` and each `bus` has the direction `input` and no `function` or `three_state`, and the cell has no `ff`, `latch`, `ff_bank`, `latch_bank`, `statetable` or `memory` group. A pin without a direction keeps the cell in the check: a scalar one stops the run (`EQV0336`), because the mapping cannot say what it is. The supply pins (`pg_pin`) are no signal pins. What an instance connects does not matter: a cell with an output needs its partner also when the output is open, and when no pin is connected.

**Cells without a Liberty view.** Some libraries describe taps and fillers in the LEF only. The run takes these files as `cell_lefs`. A macro has no signal when its class is `CORE SPACER`, `CORE WELLTAP` or `ENDCAP` and each pin has the `USE` `POWER` or `GROUND` [@lefdef60]; a pin without a `USE` is a signal pin, the default of the format. A macro in several files has to fit in each. Any other macro of the LEF is no cell of the run (`EQV0408`). A cell that Liberty has is read from Liberty alone. Neither kind of cell takes a connection of a supply pin (`EQV0409`): the netlists that the check reads have no supply nets.

**What stays in the model.** Only the instance goes. Its connections are read like all others, so an undeclared net, a second driver (`EQV0410`) and an `assign` that joins two nets are found next to a diode. A cell with inputs only drives nothing in the model, so no other claim depends on it. The diode is gone before the clock trace, so it may sit on a clock net, and its pin is no load of a [pad wire](/design/equivalence-check/wires/).

**The certificate.** The claims and their number come from gold: its output bits, its register bits and the input bits of its cells. The rule never takes an instance with a pin out of gold, so no claim is lost and the certificate checker counts the same claims.

**In the result.** The note `EQV0042`, `left_out_cells` of `verdict.json` and the result of the command give the number of instances for each side, kind and library cell.

**Measured.** `ibex.minimal` on sky130 (`bench corpus pnr`, release build, 6 threads), the netlist written after `route.repair_antennas` and `finish.fillers`: `equivalent`, 394 of 394 output bits, with 19304 cells left out (21 antenna diodes, 2656 taps, 16627 fillers in four sizes). The counts are those of a text search in the netlist. The same netlist with one `nor2` changed to a `nand2` on the net of a diode is `different`.

The check does not say that these cells are placed or connected right, that a gate has the diode it needs, or that a supply is present. The antenna check, the design rule check and a comparison of the layout with the netlist cover that.

What would change it: a library whose cells with inputs only act on another net, for example through a supply that they switch. The check has no supplies, so that needs a model of them first.

## Memory black boxes

The `black_boxes` of `equiv.netlist` and `equiv.frontend` are the entries that `elaborate` of the implementation took, and the Liberty files of their views are in `liberty`. On the gold side the mapping (`sc_equiv_rtl::map::cells`, its own reading of the entries, not the code of the frontend) maps an instance of a matching module as the library cell of the entry, in the scope of the instance, with the expressions of its connections; the module body stays unread. No single matching entry is `EQV0195`.

The cells are paired by path as for any cell without a function: their outputs are shared inputs of the miter and each input bit is a property, so the check proves that every memory sees the same request, address, data and mask in every step and that the logic around it agrees.

**Widths.** A pin or bus of such a cell has the width of the Liberty library: a scalar pin one bit, a bus the width of its `type` group. A connection of another width is `EQV0413` on the netlist side and `EQV0196` on the gold side; nothing is extended or truncated. A bus must run from the most significant bit down to bit 0 (`bit_from` = width - 1, `bit_to` = 0), so bit `k` of the value is member `k`; another bus is `EQV0347` where a connection binds it. The type must give `bit_from` and `bit_to` as whole numbers, a `bit_width` equal to the range they give and a `downto` that agrees with their order; the check takes no default for them, and a type that does not is `EQV0349` where a connection binds the bus. A bus, and only a bus, may be bound bit by bit, as `io.write_verilog` writes it (`.\d[3] (x)`): each bit at most once (`EQV0409`, also for a bit of a scalar pin), below the width of the bus (`EQV0414`) and the bus at most 2^24 bits wide (`EQV0415`); a bit left out is undriven on an input and drives nothing on an output, as an open pin. A bus bound whole and by bits is `EQV0409`.

Not proved by the check, because both sides read the same entries: that the view is the memory, since it has no function.

**Clock pins.** A Liberty pin with `clock : true` on a cell without a function is no property, because a clock net has no value in a step. It must be bound (`EQV0345`) and be a clock of the run, through any buffers, inverters and clock gates (`EQV0344` on another net). Both sides have to give the cell the same edges: the same port (`EQV0365`), and the same phase and gate edge (`EQV0366`). For a pin behind a clock gate in one of the designs the enable of the clock is a compared bit with the name of the pin, `inst:<instance>.<pin>`, and the outputs of the cell rest on it like on its inputs ([Clocks at pins and ports](/design/equivalence-check/cones/#clocks-at-pins-and-ports)). The pairing compares the clock pins of two cells by name like their other pins (`EQV0323` when one side lacks one). With the clock `none` such a pin is `EQV0346`.

**Loops.** Such a cell has `deps` from its timing groups: an output pin whose groups are all clock edges (`rising_edge`, `falling_edge`) reads nothing in the same step. An output bus does so when every group of the bus and of its member pins is a clock edge and every bit has one, from a group of the bus itself or from member pins (`q[7:0]`, `q[3]`) that name every bit; a bit without a group reads every input. The output is a free input of the miter in any case, so this only keeps the loop check (`EQV0303`) from seeing a path through a memory where the view has none. Both sides read it from the Liberty files.

## Cost

Linear in the size of the netlist. Every module is read three times (declarations, bodies, nets); a connection bit costs a constant number of steps, and a run of consecutive bits of one signal is one slice or concatenation. Net signals are made on first use. The Liberty library is looked up once per distinct master (a hash map of pin directions per cell), never once per instance; `CellDeps::from_liberty` makes one pass over the library. Memory is a few words per net bit and per instance connection.
