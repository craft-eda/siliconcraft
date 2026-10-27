---
title: sc-core
description: The types every crate shares.
---

Layer 0. It may be used by every crate.

`sc-core` owns the types every crate shares:

- typed IDs (`id.rs`),
- integer geometry (`geom.rs`),
- physical units and the conversion from microns to database units (`units.rs`),
- interned names and paths (`names.rs`).

It has no runtime dependencies. `serde` and `schemars` are optional features that add `Serialize`, `Deserialize` and `JsonSchema`. The `work-count` feature is test support and product builds never enable it.
