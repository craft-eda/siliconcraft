# sc-core

## Purpose

Layer 0. Owns the types every crate shares: typed IDs (`id.rs`), integer geometry (`geom.rs`), physical units and micron to DBU conversion (`units.rs`), and interned names and paths (`names.rs`).

- No runtime dependencies. `serde` and `schemars` are optional features that add `Serialize`, `Deserialize` and `JsonSchema`.
- May not depend on any other workspace crate. `sc-api` is the only crate that shares its layer.

## Invariants

- IDs are plain `u32` newtypes made by `define_id!`. Stored data does not hold `Option<Id>`.
- Stored coordinates are integer DBU. Floats appear only at the conversion in `units.rs`.
- Adding a runtime dependency needs a decision record in `docs/site/src/content/docs/design/`. `cargo xtask layers` and `cargo-machete` run in the gate.
- The serde and schemars impls stay behind their features, so a plain build has no dependencies.

## Recurring mistakes

- Optional references in tables are sentinel columns (`u32::MAX`), not `Option`. Name the sentinel next to the table that uses it, not here.
- Tests must be able to fail. Write them first and see them fail, or prove them with a mutation. Assert values, not only that a call succeeds.
- Determinism: no `HashMap` iteration order in any output. IDs are handed out in creation order.

## Commands

- Tests: `nix develop -c cargo nextest run -p sc-core`
- Full gate: `nix develop -c cargo xtask ci`
