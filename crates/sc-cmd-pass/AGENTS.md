# sc-cmd-pass

## Purpose

Layer 4, a command crate (`command-layer` in `xtask/layers.toml`). Holds the generic pass command `pass.run`: it reads an IR text, takes the IR from the header (`sc.word`, `sc.bit` or `sc.netlist`), runs the pipeline of its `pipeline` param through `sc_synth::host` and prints the canonical text. A pipeline whose first anchor is another IR is `SYN1502`. A pipeline may change the IR through `sc_synth::host::run_text`: a Word text can run `word(..,lower),bit(..)` with the library set of the session; `techmap` is not hosted (a netlist has no text form there). They keep no design state and run no flow.

- The netlist text (`sc.netlist 1`) is read by `sc_libbuild::netlist_text::NetlistText` (code `LB0148`), the one parser, which the `sc-synth` pass cases use too; `pass.run` then calls `sc_synth::host::run_netlist` on its database.
- A netlist pipeline that names a pass of `sc-opt` (`repair_design`) runs through `sc_opt::host::run_netlist`; the notes of the pass are emitted; any other netlist pipeline runs through `sc_synth::host`. A pipeline runs the passes of one of them, not both (`SYN1503`).
- The crate depends on `craft-api`, `craft-kernel`, `sc-libbuild`, `sc-opt`, `craft-pass` and `sc-synth`. Never `sc-app`: `sc-app` registers the crate (`registry::entries`, `CrateEntry`) and nothing else.
- A pass that runs on an IR text is added to `sc_synth::host`, not here. The pass tests do not use these commands: the case runners of `sc-synth` and `craft-logic` call the host directly.
- Codes: `PCM0001` (input file), `PCM0002` (output file), `PCM0003` (reader failed without a diagnostic), `PCM0004` (header names no IR); the `SYN15xx` codes of the pipeline.
- Two examples, one for each IR, read `crates/sc-app/help/data/width_reduce.sw` and `unread.sb`.

Test: `./dev cargo nextest run -p sc-cmd-pass`.
