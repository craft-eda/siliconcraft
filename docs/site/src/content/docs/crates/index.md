---
title: Crates
description: The crates of the workspace, their layers and what each one owns.
sidebar:
  order: 0
---

Each crate has a layer. A crate may depend on crates in lower layers, and on the crates its AGENTS.md lists as same-layer exceptions. `cargo xtask layers` checks this from `xtask/layers.toml`.

| Layer | Crates |
|---|---|
| 0 | [sc-core](/crates/sc-core/), [sc-api](/crates/sc-api/), [sc-alloc-probe](/crates/sc-alloc-probe/) |
| 1 | [sc-db](/crates/sc-db/), [sc-mmap](/crates/sc-mmap/), [sc-word](/crates/sc-word/), [sc-bit](/crates/sc-bit/), [sc-irtext](/crates/sc-irtext/) |
| 2 | [sc-kernel](/crates/sc-kernel/), [sc-io](/crates/sc-io/), [sc-worker](/crates/sc-worker/), [sc-frontend](/crates/sc-frontend/), [sc-libbuild](/crates/sc-libbuild/) |
| 3 | [sc-sat](/crates/sc-sat/), [sc-check](/crates/sc-check/), [sc-synth](/crates/sc-synth/), [sc-floorplan](/crates/sc-floorplan/) |
| 4 | [sc-app](/crates/sc-app/) |
| 5 | [sc-cli](/crates/sc-cli/) |

The command line (`sc-cli`) holds no command logic. Commands are in the registry of `sc-app`, which uses the engines and readers below it. The interface that commands and the registry share is in `sc-api`.
