# sc-core

## Purpose

Layer 0, see `xtask/layers.toml`. Owns the types every crate shares: typed IDs (`id.rs`), integer geometry (`geom.rs`), physical units and micron to DBU conversion (`units.rs`), and interned names and paths (`names.rs`).

- No runtime dependencies. `serde` and `schemars` are optional features that add `Serialize`, `Deserialize` and `JsonSchema`.
- Design page: `names-and-buses.md`.

## Invariants

- IDs are plain `u32` newtypes made by `define_id!`.
- Stored coordinates are integer DBU. Floating point lives only in `units.rs`.
- The serde and schemars impls stay behind their features, so a plain build has no dependencies.
