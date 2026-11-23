---
title: Content identity
description: When two modules are one content, so that synthesis and its checks work once per distinct module.
---

## Decision

With `hier.mode = shared`, `synth.lower` merges the Bit IR modules of equal content into one module, so the steps after it optimise, map and check each distinct module once. Two modules are one content when every field that a pass reads is equal. A digest finds the candidates and a full compare decides.

```mermaid
flowchart TD
  low["synth.lower: Bit IR"] --> dig["Body and content digests"]
  dig --> grp["Groups: same class and content digest"]
  grp --> cmp["Full compare of the rows"]
  cmp -->|"equal"| mrg["Merge into the lowest ID"]
  cmp -->|"different"| keep["Stay apart"]
```

- **Body digest.** A hash of the live rows of one module in ID order, each field length prefixed, through the hash helper of `sc-core` (`sc_core::digest::Digest`, under a context string of its own). A reference to another row of the module is its position among the live rows of that table in the module, never its global ID. Names are text. Global IDs, string IDs, dead rows, the generation, the epoch and the name of the module itself are left out. The callee of an instance is left out too: it is in the content digest. The fields, row kind by row kind, are listed in the header of `crates/sc-bit/src/digest.rs`, and the property test `any_field_changes_the_body_digest` changes each of them.
- **Content digest.** The body digest, then the content digests of the children in instance order: a hash tree [@merkle87]. Two modules with the same body and children of the same content have one content digest.
- **Local positions, no canonical form.** The digest reads rows in the order the lowering made them. It needs no canonical form of the graph, it is linear in the rows, and a large module is hashed in parallel by chunks of live rows, combined in order. Equal logic that one deterministic pass makes from two parameter sets of a definition has equal positions, which is the case the merge is for. Equal logic built in another row order has another digest and stays two modules: a share is lost, never a wrong merge.
- **When it is computed.** `BitIr::module_digests` runs when the merge asks for it, once per merge, in parallel per module and per chunk. Nothing is stored, and no digest is written to a checkpoint or a report.
- **Full compare.** `BitIr::same_body` compares the stream of words that the digest hashes, built by the same routine, so the digest and the compare cannot disagree on which fields count. Children are compared by identity: the merge works bottom up by depth, so the children of two candidates are already merged when they are compared. A digest collision costs a compare, never a wrong result; the test hook `merge_equal_with_equal_digests` makes every digest equal and the merge still keeps different modules apart.
- **Classes.** Two modules merge only when their class is equal (`sc_synth::shared::merge_classes`). Each top and each root of the instance trees has a class of its own. Each block definition has one class, so the parameter sets of one block may merge with each other and never with another module. Each module with fewer than `hier.share_min_gates` gates has a class of its own and never merges. Every other module is in one class. So every merged module has two or more occurrences and enough gates to be a boundary, or is a block: no fact crosses its ports, and the golden side, which keeps every member as a module of its own, has the same function for each member as the netlist has for the survivor. `synth.lower` checks that every merged module is a boundary (`SYN0136`).
- **The checks do not rest on the merge.** `synth.check` compares each golden member on its own with the netlist module of its survivor ([Equivalence](/design/frontend-and-synthesis/equivalence/)). The sign-off checker groups the modules of its own model by a digest and a full compare of its own (`sc-equiv-model`, `content.rs`), with no code shared with this one but the hash helper.
- **The hash crate.** The helper of `sc-core` uses the `blake3` crate (licence CC0-1.0 or Apache-2.0, maintained by the BLAKE3 team, already used by `sc-db`, `sc-synth` and other crates of the workspace for the step hash and the library digest), so no new crate came in. `StableHasher` of the same module gives a `Hash` value that is the same on every run and host; a hot path whose hash is only compared within one process uses `std::hash::DefaultHasher::new()` instead.

## Evidence

- Tests in `sc-bit` (`tests/it/digest.rs`, `tests/it/merge.rs`): one change of any field of any row kind changes the body digest; other global ID offsets and dead rows do not; another child order changes the content digest; the digests are the same at 1 and 8 threads, also for a module of more than one chunk; a golden digest of a small module pins the recipe; with every digest equal, different modules are not merged.
- Tests in `sc-app` (`tests/it/synth_shared.rs`): a merge with a compare that wrongly calls two different modules equal is found by `synth.check` in the compare of the member; two levels of merged members pass the check.
- The page holds no measured numbers: the share of modules that merge on the corpus is not measured.

## Revisit when

- A step reads a digest after each edit. A digest kept in a derived column, marked on commit and filled on read, then pays.
- The corpus shows many modules that are equal in rows but have different digests (local positions missed). A canonical order of the rows then pays.
- Facts cross the ports of a shared content. The key of a content then needs the digest of those facts, since the result of a content would depend on them.
- The `blake3` crate is no longer maintained or changes its licence.
