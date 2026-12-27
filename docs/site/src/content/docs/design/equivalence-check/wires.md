---
title: Wires
description: How the check compares the pad wires of a design (inout ports and pins, their drivers and loads) with its own structural check, and how the logic check treats them.
---

A design with pads has wires that no logic reads or drives: an `inout` port of the top passes down through the modules to the `inout` pin of a pad cell, and the output pin of a cell may drive it and the input pins of other cells may read it. The Word IR and the Bit IR keep these as an attach list beside the dataflow graph, like the `Analog` type and the `attach` statement of FIRRTL [@firrtl-spec]. The check has to say that two such designs have the same wires.

## Decision

Two checks, one cut.

**The structural check of the wires** is the checker's own code (`sc_equiv_model::wires`). Each side keeps its wires in the model (`Model::wires`: for each module, one wire for each wire bit, with its members), and the check flattens them through the `inout` ports of the modules in between. A flat wire is the set of its leaves:

- an `inout` port bit of the top (the port name and the bit),
- an `inout` pin of a library cell instance,
- the output pin of a library cell instance that drives the wire (a driver),
- an input pin of a library cell instance that reads the wire (a load), but for a cell of the netlist that the check [leaves out](/design/equivalence-check/netlist/#cells-that-are-left-out), such as an antenna diode on a pad wire.

A cell leaf is named by the instance path (each instance a name of its own), the pin name and the bit, with its role. The bits of a pin are numbered from its least significant bit, so a bit bound by member number (`.PAD[k]`) is placed by the declared range of the bus. The names of the wires are not part of the result. The two sets of wires must be equal, leaf for leaf and role for role. The first difference, in the order of the sorted leaves, is reported with the new code `EQV0350`, and the message names the wire (by its first leaf) and the leaves that are missing or extra on each side. The verdict of the run is `different`: the difference is one bit of the verdict named `wires`. A flat wire with more than one driver, on either side, is `EQV0352`. A constant on an `inout` pin of a netlist is `EQV0418`. A model whose wires name an instance that is not there, or put a driver or a load on an instance of a module, is `EQV0351` (a defect of a mapping, an internal error of the run). The cost is linear in the members of the modules that hold a wire or lead to one, once for each occurrence in the instance tree; a module with no wire below it is not entered. The sets are sorted, so no wire is compared against every other.

**The logic check** sees the same cut on both sides:

- an `inout` port is neither an input nor an output of the top, and has no port in the model of a module;
- a driver pin (the output pin of a cell on a wire) is a connection of the cell like any output pin: a free input of the miter, paired with the other side by instance name;
- a load pin (an input pin of a cell on a wire) is no connection of the model instance, so it is no observation point; the wire check covers it;
- an `inout` pin is no connection either.

Logic that reads or drives a wire (an `assign`, a procedural block, a port of an instance of a module, a pin of a cell that has a function) is a tri-state bus, which this model does not read: `EQV0197` on the RTL side, `EQV0416` on the netlist side. A load pin that takes wire bits and other bits is `EQV0198` and `EQV0417`, because cutting it would leave the other bits unchecked.

The structural check is trusted bookkeeping, like the split of the sign-off into claims: no solver or proof checker sees it, and the AIGER certificate that certifaiger accepts has no wire in it. What the external checkers see is the logic cut above, the same on both sides; what the cut leaves out is what the wire check covers. The two are shown to agree on the pads fixtures in two ways. First, with one pad pin swapped the logic check still proves every output (the cut is the same) and only the wire check makes the verdict `different`; with the pads right, both pass. Second, the wires of each side are checked against an independent reference: for the Word IR the flat wires of the model equal `WordIr::flat_wires`, and the Bit IR has its own `flat_wires` that equals the Word one.

The mappings read their sides on their own. The RTL mapping reads the connection of an `inout` port or pin as an lvalue made of bits of `inout` ports of the module (`EQV0198` for a local net, a variable or a constant); the netlist mapping marks a net bit as a wire when it touches an `inout` port of its module or an `inout` pin or port of an instance in it; the Word IR mapping reads the attach list. The `inout` pins of a cell come from the direction `inout` of the Liberty pin (`CellInfo::inouts`); a cell with a function and an `inout` pin is `EQV0336`.

## Evidence

- Cost: each member is a union-find node and the flat result is built once. The model tests are in `crates/sc-equiv-model/tests/it/wires.rs`. The RTL mapping of OpenTitan Earl Grey is refused before the wire check (a strength, `EQV0134`, and an assignment whose element is chosen by an index in a form the mapping does not place, `EQV0101`), so the check has not run on that chip; the netlist side maps with its wires.
- The agreement tests are `crates/sc-equiv/tests/it/net_wires.rs` (the RTL pads ring against netlists: right, a swapped pad pin, a moved load, a missing driver, logic on a wire), `crates/sc-equiv-word/tests/it/wires.rs` (the Word IR against `WordIr::flat_wires`) and the mapping tests of each side. The mutations that were tried: a load kept as a connection (on each of the three sides), the occurrence ignored in the flat path, a role changed, and the first difference dropped; each fails a test.

## What would change it

- A design whose pads have a function in the library (a bidirectional cell with a modelled `three_state` pin) needs the drive of the tri-state model on the wire: the wire would no longer be only structure.
- A wire that joins two `inout` ports through a local net or an `assign` (a join the RTL does not write as a connection of ports) needs the join read as a member; today it is `EQV0198` and `EQV0416`.
- Once certifaiger or another checker can take a structural claim (a certificate over the wires), the wire check would move from trusted code to a checked claim.
