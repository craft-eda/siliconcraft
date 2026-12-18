# sc-core

## Purpose

Layer 0, see `xtask/layers.toml`. Owns the types every crate shares: typed IDs (`id.rs`), integer geometry (`geom.rs`, with the orientation maths of pin offsets), physical units and micron to DBU conversion (`units.rs`), interned names and paths (`names.rs`, with `bus_bit_readings`, the one rule that reads a name of a file as a bus bit or as a scalar of the whole text, for the readers that match the names of another tool), hierarchical names (`hier_name.rs`), the one name of a copy of a module (`copy_name.rs`: `copy_name`, `fresh_copy_name`; `uniquify`, the grouping flatten and the frontend all use it), the one scope tree with the state of each scope (`scope.rs`), the register name rule (`reg_name.rs`: `<element>_reg[bit]` made, undone and read by synthesis, the netlist reader, the equivalence pairing, `bench sec` and the replay), and the one shortening of hierarchical names for a width (`fit_name.rs`).

- One runtime dependency, `blake3`, for `digest.rs`: `Digest` (length-prefixed 32-byte content digests under a context string) and `StableHasher` (a `Hasher` with the same `u64` on every run and host; use it instead of `DefaultHasher` for a value that is stored, written or compared across builds; a hot path whose hash is only compared within one process, such as the net fingerprint of `sc-timing` and the window signature of `sc-route`, uses `DefaultHasher::new()`, which has fixed keys, with a comment saying so). `serde` and `schemars` are optional features that add `Serialize`, `Deserialize` and `JsonSchema`. The optional `fuzzy` feature adds `fuzzy.rs`, the one fuzzy matcher of names (`nucleo-matcher`): `design.find` with `fuzzy`, the hierarchy filter and the Layers filter of the viewer all call it, and no other crate scores names on its own.
- `work.rs` is `Probe`, the one counter of work for the tests that bound the cost of a pass without a clock: a shared atomic that the owner of the work holds (an IR, a context), off by default and then one branch on a `None`, counting from any thread and into the same counter for every clone. No thread-local, no process-wide counter and no feature: a build of one crate after a build of the workspace recompiles nothing for it. `units.rs` has the `_counted` variants of the conversions that take a probe.

- `sorted.rs`: `SortedMap` and `SortedSet`, hash lookup with iteration in key order only. Use them where code wants a `HashMap` or `HashSet` and an output could depend on its order; std hash collections outside test code are held by the ratchet in `xtask/ratchet.toml`.

## Invariants

- IDs are plain `u32` newtypes made by `define_id!`.
- Stored coordinates are integer DBU. Floating point lives only in `units.rs`.
- The serde and schemars impls and the fuzzy matcher stay behind their features, so a plain build has only `blake3`.
- Instance paths are built and parsed only through `hier_name`; `cargo xtask ci` fails on a literal `/` join or split of a path outside it (`xtask/src/names.rs`). The text helpers (`join`, `push_join`, `below`, `object`, `rooted`, `prefix_of`, `SEP`, ...) are for unchecked text such as patterns, messages and UPF names. `HierPath` is the only key type for an instance path and has no constructor from a raw string except `HierPath::parse`.
