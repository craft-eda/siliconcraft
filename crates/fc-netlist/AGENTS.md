# fc-netlist

## Purpose

Layer 3, see `xtask/layers.toml`. Maps a gate-level Verilog netlist (the parse model of `craft_verilog::read`) onto the equivalence model: the implementation side of the netlist sign-off. The mapping and its semantics are this crate's own code. Codes `EQV0400` to `EQV0499`.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it (`craft-model`), and on external crates that pass `cargo deny`. Outside the group it may use: `craft-api`, `craft-core`, `craft-liberty`, `craft-verilog`. `craft-alloc-probe` is allowed as a dev-dependency only. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; for `craft-verilog` these are the Verilog parse model and reader, and for `craft-liberty` the Liberty ones. The loader of `sc-io` joins nets and ties constants; `sc-io` is banned for the whole group.
- It may not use `craft-word`, `sc-check`, `craft-sat`, `craft-bit`, `craft-slang`, `craft-worker`, `craft-kernel`, `craft-db`, `craft-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Mapping

- `map_netlist` returns a model that the verifier of the model has accepted. The rules (ports and bit order, nets joined by name, `assign`, constants, undriven nets, drivers, instances, clock gates) are in the header of `src/map.rs` and on the design page `design/equivalence-check/netlist.md`; change them there and here together.
- A bit of a net has one driver. An `assign` copy is an alias that `finish` follows to a source, so a bus whose bits copy other bits of itself does not make a word-level cycle.
- A library cell with a function is an instance of its functional module (`craft_model::cells::CellLib::model`, the rule of all readers, called once for each distinct cell by the mapping cache). A cell without a function, or with one the model has no form for, is a black box (`InstTarget::Cell`) with the pin directions of the Liberty library. A clock gate goes through `CellLib::split_gate`.
- `CellDeps` (from the Liberty `function` attributes) gives the dependencies of the cells that stay black boxes (clock gate cell instances, cells without a function). Cells with a function are modules and need no table.
- Cost is linear in the netlist; the Liberty library is looked up once per distinct master, never once per instance.

## Tests

- `./dev cargo nextest run -p fc-netlist` (needs `SC_SKY130_HD`, which `nix develop` sets). The ibex test reads the file named by `SC_IBEX_NETLIST` (the synthesis stage of ORFS for `ibex.minimal`, `out/orfs-synth/ibex.minimal/netlist.v`, written by `cargo xtask bench timing`), is skipped when the variable names no file, takes the top module and the clock port from `SC_IBEX_TOP` and `SC_IBEX_CLOCK` (`ibex_minimal_synth` and `clk_i`, no default), and fails instead when `SC_REQUIRE_IBEX_NETLIST` is set.
- Design pages: `design/equivalence-check/netlist.md`, `design/equivalence-check/index.md`.
- Wires: an `inout` port of a module and an `inout` pin of a library cell (`CellInfo::inouts`) or of an instance of a module make `Model::wires`; a net bit that touches one is a wire bit. An input pin of a cell without a function on a wire bit is a load (no connection), an output pin a driver (a connection). Logic on a wire bit is `EQV0416`, a load pin with wire bits and other bits `EQV0417`. `EQV0405` is retired. Design page: `design/equivalence-check/wires.md`.
