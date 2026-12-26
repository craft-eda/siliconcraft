# sc-bdd

## Purpose

Layer 0, see `xtask/layers.toml`. A faithful port of the BDD core of CUDD 3.0.0 (BSD-3-Clause, see `LICENSE-CUDD`): the manager, the per-level unique tables, the computed table, reference counting, `ite`/`and`/`xor`, quantification, `restrict`/`constrain`/`cofactor`, `compose`, sifting and `shuffle_heap`. No ADDs, no ZDDs, no variable groups, no automatic reordering. The contract is the module docs of `src/lib.rs` and the design page `docs/site/src/content/docs/design/frontend-and-synthesis/bdd.md`.

- Every ported function names its CUDD function in its doc comment and keeps the order of the C steps. Pointers are `u32` handles into one node arena (`Bdd`: arena index shifted by 4, bit 0 is the complement bit, bits 1 to 3 stay free for the cache tags).
- No dependencies and no `unsafe`. Test: `nix develop -c cargo nextest run -p sc-bdd`.

## Invariants

- Do not redesign. A change of an algorithm, a default or a threshold needs a CUDD source reference. Differences from CUDD are listed in the module page of `lib.rs`.
- Results are returned unreferenced; the caller calls `reference` and `deref` as with `Cudd_Ref` and `Cudd_RecursiveDeref`.
- Output is deterministic: no hash collections, no clocks, no random numbers.

## Recurring mistakes

- A new lint allow for `too_many_lines` or `too_many_arguments` is counted by the ratchet. Split the function instead.
