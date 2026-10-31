# sc-equiv-net

## Purpose

Layer 3, see `xtask/layers.toml`. Maps a gate-level Verilog netlist (the parse model of `sc_io::verilog::read`) onto the equivalence model: the implementation side of the netlist sign-off. The mapping and its semantics are this crate's own code. Codes `EQV0400` to `EQV0499`.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it (`sc-equiv-model`), and on external crates that pass `cargo deny`. Outside the group it may use: `sc-api`, `sc-core`, `sc-io`. `sc-alloc-probe` is allowed as a dev-dependency only. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; for `sc-io` these are the Verilog and Liberty parse models and readers. `sc_io::verilog::load` joins nets and ties constants and is never used.
- It may not use `sc-word`, `sc-check`, `sc-sat`, `sc-bit`, `sc-slang`, `sc-worker`, `sc-kernel`, `sc-db`, `sc-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Mapping

- `map_netlist` returns a model that the verifier of the model has accepted. The rules (ports and bit order, nets joined by name, `assign`, constants, undriven nets, drivers, instances, clock gates) are in the header of `src/map.rs` and on the design page `design/equivalence-check/netlist.md`; change them there and here together.
- A bit of a net has one driver. An `assign` copy is an alias that `finish` follows to a source, so a bus whose bits copy other bits of itself does not make a word-level cycle (the verifier refuses every word cycle without an instance).
- Library cells are black boxes (`InstTarget::Cell`) with the pin directions of the Liberty library. `functional_module` in `src/map.rs` is the one place that a functional module of a cell is made; it returns `None` today.
- `CellDeps` (from the Liberty `function` attributes) gives the registered outputs of flip-flops, so a ring through a flip-flop is not a loop. Without it every cell output reads every input.
- Cost is linear in the netlist; the Liberty library is looked up once per distinct master, never once per instance.

## Tests

- `nix develop -c cargo nextest run -p sc-equiv-net` (needs `SC_SKY130_HD`, which `nix develop` sets). The ibex-small test reads `out/designs/ibex-small/netlist.v`, or the file named by `SC_IBEX_NETLIST`, and is skipped when neither exists.
- Design pages: `design/equivalence-check/netlist.md`, `design/equivalence-check/index.md`.
