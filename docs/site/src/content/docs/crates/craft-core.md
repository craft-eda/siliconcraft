---
title: craft-core
description: The types every crate shares.
---

Layer 0. It may be used by every crate.

`craft-core` owns the types every crate shares:

- typed IDs (`id.rs`),
- integer geometry (`geom.rs`),
- physical units and the conversion from microns to database units (`units.rs`),
- interned names and paths (`names.rs`).

It has no runtime dependencies. `serde` and `schemars` are optional features that add `Serialize`, `Deserialize` and `JsonSchema`. `work::Probe` is the one counter of work for tests that bound the cost of a pass: a shared atomic that the owner of the work holds, off by default.
