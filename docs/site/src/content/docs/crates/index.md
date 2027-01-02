---
title: Crates
description: The crates of the workspace, their layers and what each one owns.
sidebar:
  order: 0
---
Each crate has a layer. A crate may depend on crates in lower layers, and on the crates its AGENTS.md lists as same-layer exceptions. `cargo xtask layers` checks this from `xtask/layers.toml`.

| Layer | Crates |
|---|---|
| 0 | [sc-core](/crates/sc-core/), [sc-api](/crates/sc-api/), [sc-alloc-probe](/crates/sc-alloc-probe/), [sc-lrat](/crates/sc-lrat/), [sc-blast](/crates/sc-blast/) |
| 1 | [sc-db](/crates/sc-db/), [sc-mmap](/crates/sc-mmap/), [sc-gpu](/crates/sc-gpu/), [sc-word](/crates/sc-word/), [sc-bit](/crates/sc-bit/), [sc-aiger](/crates/sc-aiger/), [sc-blif](/crates/sc-blif/), [sc-irtext](/crates/sc-irtext/) |
| 2 | [sc-kernel](/crates/sc-kernel/), [sc-pass](/crates/sc-pass/), [sc-io](/crates/sc-io/), [sc-worker](/crates/sc-worker/), [sc-slang](/crates/sc-slang/), [sc-ghdl](/crates/sc-ghdl/), [sc-downto](/crates/sc-downto/), [sc-astli](/crates/sc-astli/), [sc-frontend](/crates/sc-frontend/), [sc-libbuild](/crates/sc-libbuild/), [sc-pins](/crates/sc-pins/), [sc-buffer](/crates/sc-buffer/), [sc-sat](/crates/sc-sat/), [sc-prove](/crates/sc-prove/) |
| 3 | [sc-cts](/crates/sc-cts/), [sc-check](/crates/sc-check/), [sc-synth](/crates/sc-synth/), [sc-floorplan](/crates/sc-floorplan/), [sc-equiv](/crates/sc-equiv/), [sc-equiv-aig](/crates/sc-equiv-aig/), [sc-equiv-rtl](/crates/sc-equiv-rtl/), [sc-equiv-word](/crates/sc-equiv-word/), [sc-word-lean](/crates/sc-word-lean/), [sc-equiv-model](/crates/sc-equiv-model/), [sc-equiv-net](/crates/sc-equiv-net/), [sc-equiv-search](/crates/sc-equiv-search/), [sc-equiv-cert](/crates/sc-equiv-cert/), [sc-route](/crates/sc-route/), [sc-drc](/crates/sc-drc/) |
| 4 | the command crates (`sc-cmd-*`), none yet |
| 5 | [sc-app](/crates/sc-app/) |
| 6 | [sc-cli](/crates/sc-cli/) |
| 7 | [siliconcraft](/crates/siliconcraft/) |

The command line (`sc-cli`) holds no command logic; the program `siliconcraft` is its `main`. Commands are in the registry of `sc-app`, which uses the engines and readers below it. The interface that commands and the registry share is in `sc-api`.

The `sc-equiv*` crates form an isolated group: each depends only on the crates its own list names (see the dependency rule of Equivalence), and on external crates. See [Equivalence](/design/equivalence-check/).
