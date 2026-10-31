---
title: Netlist mapping
description: How a gate-level Verilog netlist becomes the implementation side of the equivalence model.
---

`sc-equiv-net` reads a netlist with `sc_io::verilog::read` and maps the parse model onto the equivalence model. The loader of `sc-io` is not used: it joins nets and ties constants by its own rules, and the check owns the meaning of the netlist.

## Rules

- **Modules.** One model module per netlist module that the top reaches, in file order. A module name defined twice is `EQV0402`; a recursive hierarchy is refused by the verifier of the model (`EQV0306`).
- **Ports.** Header order. A scalar port is named `p`, a vector port `p[msb:lsb]` with the declared bounds, and the characters `\ , . [ ]` of a name are escaped with a backslash so the name is one identifier. Bit 0 of a signal is the rightmost declared position (index `lsb` of `[msb:lsb]`), so a port `[0:7]` has index 7 at bit 0. The miter pairs ports by the text of this name. An `inout` port is `EQV0405`; declarations that contradict each other or the port list are `EQV0404`.
- **Nets.** Joined by name only. A name that no declaration declares is `EQV0403`; there are no implicit nets. Selects must lie inside the declared range and run in its direction (`EQV0406`). Widths must agree exactly, for an `assign` and for a port connection (`EQV0407`); nothing is extended or truncated.
- **Drivers.** Each bit of a net has at most one driver: an input port, a supply net, an output pin, or the right side of an `assign`. A second driver is `EQV0410`. A constant on an output pin or on the left of an `assign` is `EQV0411`. A bit with no driver is `Op::Tristate { en: 0, d: x }`, as on the gold side. A net that nothing reads has no signal.
- **Assign.** `assign l = r` makes each bit of `l` a copy of the same position of `r`. A copy is followed to its source when the net is built, so a bus whose bits copy other bits of the same bus is not a word-level cycle (the verifier refuses every word-level cycle that passes no instance). A loop of copies is `EQV0303`.
- **Constants.** `0` and `1` as written. An `x` is a constant x: gold reads it as x and the implementation side as a free value, the rule for an x primary of the model. A `z` read by an instance input or by the right side of an `assign` is a constant z, which the model refuses where it reaches logic (`EQV0311`). On the driven side of an `assign` a `z` bit drives nothing: the bit stays undriven, or keeps its other driver.
- **Instances of netlist modules** are `InstTarget::Module`, bound by port name or by position. An unconnected input is an undriven net; an unconnected output is a signal that nothing reads. A port that the module does not have, a port bound twice, or too many positions is `EQV0409`.
- **Instances of library cells** are `InstTarget::Cell` with the pin directions of the Liberty library ([Liberty cells](/design/equivalence-check/liberty-cells/)). A master that is neither a module of the netlist nor a cell of the library is `EQV0408`. Pins bind by name; a pin the cell does not list as input or output, or one bound twice, or a position binding is `EQV0409`. Pins the netlist leaves unconnected are not bound. An integrated clock gate cell becomes a model `ClockGate` and a cell instance of its other pins (`CellLib::split_gate`); a gate instance that lacks the pins of the gate is `EQV0412`.
- **Registered outputs.** `CellDeps` reads the Liberty `function` of each output pin: the input pins it names are its combinational dependencies, and the state variable of an `ff` group is a registered value that reads nothing in the same step. A pin without a `function`, a state variable of a `latch`, and a cell with a bus read every input. Without `CellDeps`, every output of a cell reads every input, so a ring through a flip-flop is `EQV0303`.

## Cost

Linear in the size of the netlist. Every module is read three times (declarations, bodies, nets); a connection bit costs a constant number of steps, and a run of consecutive bits of one signal is one slice or concatenation. Net signals are made on first use. The Liberty library is looked up once per distinct master (a hash map of pin directions per cell), never once per instance; `CellDeps::from_liberty` makes one pass over the library. Memory is a few words per net bit and per instance connection.
