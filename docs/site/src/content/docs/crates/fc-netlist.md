---
title: fc-netlist
description: The netlist side of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses `craft-model`, and of the platform crates only `craft-api`, `craft-core`, `craft-liberty` and `craft-verilog`.

`fc-netlist` maps a gate-level Verilog netlist onto the equivalence model. The netlist is read with `craft_verilog::read` into its parse model, and this crate maps that model itself: the loader of `sc-io`, which the group never uses, joins nets and ties constants by its own rules and is not used. `map_netlist` returns the model only after the verifier of the model has accepted it. The rules are on the page [Netlist mapping](/design/equivalence-check/netlist/).

- `map_netlist(netlist, top, cells)` and `map_netlist_with`, which also takes the `CellDeps` of the library.
- `CellDeps`: the combinational input dependencies of library cell outputs, from the Liberty `function` attributes, for the cells that stay black boxes (clock gate cell instances and cells without a function).
- The codes use EQV 0400 to EQV 0499: `EQV0401` to `EQV0420`.

It depends on `craft-model`, `craft-liberty`, `craft-verilog` and `craft-api`.

Design page: [Equivalence](/design/equivalence-check/).
