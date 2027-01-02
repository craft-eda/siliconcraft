# craft-word-model

## Purpose

Layer 3, see `xtask/layers.toml`. Maps the Word IR (read with craft-word's text reader) onto the equivalence model; the mapping and its semantics are this crate's own code. Codes `EQV0200` to `EQV0299`.

## Dependency rule

- It may depend on the other crates of its group that `same-layer` in `xtask/layers.toml` lists for it, and on external crates that pass `cargo deny`. Outside the group it may use: `craft-api`, `craft-core`, `craft-aiger`, `craft-word`. `craft-alloc-probe` is allowed as a dev-dependency only. The list is `[isolated.equiv.allow]` of `xtask/layers.toml`.
- The partly used crates among them are limited to the paths of `[isolated.equiv.paths.<crate>]` there; no other path of them may be named, also not in a macro, and no dependency may rename a workspace crate.
- It may not use `sc-check`, `craft-sat`, `craft-bit`, `craft-slang`, `craft-worker`, `craft-kernel`, `craft-db`, `craft-frontend`, `sc-synth`, `sc-libbuild`, or any crate above them. Do not open `crates/craft-frontend`, `crates/sc-synth` or `workers/`; its briefs contain no frontend, Word IR, Bit IR or synthesis code.
- The source scan reads the code of every Rust file of the crate, not comments or strings; the design page `design/equivalence-check/index.md` lists the checks.

## Mapping

- `to_model` returns a `Verified` model: the verifier of the model has accepted it. Tests that need the mapping before the verifier use the private `map_ir` (unit tests in `src/to_model.rs`).
- A Word latch becomes a model `Latch` with a high enable, and a falling edge register has `not clk` as its clock. The model's one-clock encoding reads both as the other level of the clock and the other edge, and accepts only the latch of a standard clock gate.
- A Word `tristate` is a model `Op::Tristate` (an internal three-state net is allowed).
- Selects are emitted as `Mux` with the condition form.
- Register flags and the predicate of an `icmp` are read with `WordIr::reg_shape` and `WordIr::icmp_pred` of `craft-word`, not from the attribute words. A shape the verifier of the Word IR would refuse is `EQV0216`.
- `cycles.rs` takes an instance as the paths from the inputs to the outputs of its callee (`Summary`), never as a table of input bits for each output bit. A bit graph over a bound is `EQV0217`, never `WRD0104`; `Bounds` is a parameter so tests can use small ones.
- `read_text` calls `text::parse_with` with `text::Detached`, a region sink that stores nothing. The group never opens a `Db` or a `Txn` (`craft-db` has no `Db` or `Txn` on its path list in `xtask/layers.toml`).

## Tests

- `./dev cargo nextest run -p craft-word-model`
- Design pages: `design/equivalence-check/index.md`.
- Wires: `to_model` turns the attach list into `Model::wires` (`Cx::wires`) and leaves out the input pin of each `load` member, as the other mappings do. Test: `tests/it/wires.rs` (the flat wires of the model equal `WordIr::flat_wires`).
- A `memory` of `R` rows of `W` bits is `R` model registers of `W` bits named as the element registers of `sroa` are: row `k` is the run of bits `(R-1-k)*W` to `(R-k)*W` of the name of the memory (`craft_model::RegName::part`; the name names all `R * W` bits, `WRD0158`) with the clock of its write ports (a constant 0 when it has none, so the rows keep their value), and its value is their concatenation. Row `k` after the edge applies the write ports in order of their priority (`(row & ~m) | (data & m)`, `m` = mask where `en` is 1 and the address is `k`), so the later port wins; an address past the last row hits no row (`array_index` as for `array_inject`), and `read_port` is the `array_get` tree on the concatenation. The ports apply by their priority (`WordIr::memory_ports`). A register of the module that shares a bit with the name of the memory is `WRD0158`, raised by the verifier when the text is read. Test: `a_memory_maps_to_one_register_for_each_row_with_the_meaning_of_the_page` checks the model against an oracle in the test written from the format page (the crate may not use the evaluators of `craft-word`).
- Arrays are flat signals of `N * W` bits (element 0 low). `array_get` is a tree on the low `ceil(log2 N)` bits of the index with a free value past the end, `array_inject` a mux per element on a compare with a constant of that width, and an index wider than the count is cut and reduced once (`array_index`), so the nodes grow with `N * W`, not with the index width. `freeze` and `bitcast` are one-operand concatenations: a free value of the model is one value for all readers.
