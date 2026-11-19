---
title: sc-equiv-net
description: The netlist side of the equivalence checker.
---

Layer 3, in the isolated group of the equivalence crates. It uses `sc-equiv-model`, and of the platform crates only `sc-api`, `sc-core`, `sc-liberty` and `sc-verilog`.

`sc-equiv-net` maps a gate-level Verilog netlist onto the equivalence model. The netlist is read with `sc_verilog::read` into its parse model, and this crate maps that model itself: the loader of `sc-io`, which the group never uses, joins nets and ties constants by its own rules and is not used. `map_netlist` returns the model only after the verifier of the model has accepted it. The rules are on the page [Netlist mapping](/design/equivalence-check/netlist/).

- `map_netlist(netlist, top, cells, rules)` and `map_netlist_with`, which also takes the `CellDeps` of the library.
- `CellDeps`: the combinational input dependencies of library cell outputs, from the Liberty `function` attributes, for the cells that stay black boxes (clock gate cell instances and cells without a function).
- The codes use EQV 0400 to EQV 0499: `EQV0401` to `EQV0412`.

It depends on `sc-equiv-model`, `sc-liberty`, `sc-verilog` and `sc-api`.

Design page: [Equivalence](/design/equivalence-check/).
