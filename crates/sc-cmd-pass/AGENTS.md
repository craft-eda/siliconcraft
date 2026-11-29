# sc-cmd-pass

## Purpose

Layer 4, a command crate (`command-layer` in `xtask/layers.toml`). Holds the generic pass commands `pass.word` and `pass.bit`: each reads an IR text, runs the pipeline of its `pipeline` param through `sc_synth::host` and prints the canonical text. They keep no design state and run no flow.

- The crate depends on `sc-api`, `sc-kernel`, `sc-pass` and `sc-synth`. Never `sc-app`: `sc-app` registers the crate (`registry::entries`, `CrateEntry`) and nothing else.
- A new hostable pass is added to `sc_synth::host`, not here. The pass tests do not use these commands: the case runners of `sc-synth` and `sc-logic` call the host directly.
- Codes: `PCM0001` (input file), `PCM0002` (output file), `PCM0003` (reader failed without a diagnostic); the `SYN15xx` codes of the pipeline.
- Examples read `crates/sc-app/help/data/narrow.sw` and `unread.sb`.

Test: `nix develop -c cargo nextest run -p sc-cmd-pass`.
