---
title: Crates
description: The crates of the workspace, their layers and what each one owns.
sidebar:
  order: 0
---
Each crate has a layer. A crate may depend on crates in lower layers, and on the crates its AGENTS.md lists as same-layer exceptions. `cargo xtask layers` checks this from `xtask/layers.toml`.

| Layer | Crates |
|---|---|
| 0 | [craft-core](/crates/craft-core/), [craft-api](/crates/craft-api/), [craft-alloc-probe](/crates/craft-alloc-probe/), [craft-lrat](/crates/craft-lrat/), [craft-blast](/crates/craft-blast/) |
| 1 | [craft-db](/crates/craft-db/), [craft-mmap](/crates/craft-mmap/), [sc-gpu](/crates/sc-gpu/), [craft-word](/crates/craft-word/), [craft-bit](/crates/craft-bit/), [craft-aiger](/crates/craft-aiger/), [sc-blif](/crates/sc-blif/), [craft-irtext](/crates/craft-irtext/) |
| 2 | [craft-kernel](/crates/craft-kernel/), [craft-pass](/crates/craft-pass/), [sc-io](/crates/sc-io/), [craft-worker](/crates/craft-worker/), [craft-slang](/crates/craft-slang/), [craft-ghdl](/crates/craft-ghdl/), [craft-downto](/crates/craft-downto/), [craft-astli](/crates/craft-astli/), [craft-frontend](/crates/craft-frontend/), [sc-libbuild](/crates/sc-libbuild/), [sc-pins](/crates/sc-pins/), [sc-buffer](/crates/sc-buffer/), [craft-sat](/crates/craft-sat/), [craft-prove](/crates/craft-prove/) |
| 3 | [sc-cts](/crates/sc-cts/), [sc-check](/crates/sc-check/), [sc-synth](/crates/sc-synth/), [sc-floorplan](/crates/sc-floorplan/), [fc-equiv](/crates/fc-equiv/), [craft-model-aig](/crates/craft-model-aig/), [fc-rtl](/crates/fc-rtl/), [craft-word-model](/crates/craft-word-model/), [craft-lean](/crates/craft-lean/), [craft-model](/crates/craft-model/), [fc-netlist](/crates/fc-netlist/), [fc-search](/crates/fc-search/), [fc-cert](/crates/fc-cert/), [sc-route](/crates/sc-route/), [sc-drc](/crates/sc-drc/) |
| 4 | the command crates (`sc-cmd-*`), none yet |
| 5 | [sc-app](/crates/sc-app/) |
| 6 | [craft-cli](/crates/craft-cli/) |
| 7 | [siliconcraft](/crates/siliconcraft/) |

The command line (`craft-cli`) holds no command logic; the program `siliconcraft` is its `main`. Commands are in the registry of `sc-app`, which uses the engines and readers below it. The interface that commands and the registry share is in `craft-api`.

The equivalence crates form an isolated group: each depends only on the crates its own list names (see the dependency rule of Equivalence), and on external crates. See [Equivalence](/design/equivalence-check/).
