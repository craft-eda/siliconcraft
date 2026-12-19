---
title: Content identity
description: When two modules are one content, and why synthesis merges no modules.
---

## Decision

The stage `lower` merges no modules. Each module of the Bit IR is one module of the design: one for each parameter set of a definition, and the instances of a module that is not a block are copied into their parents. A block (`design.block`) used by several instances is lowered, optimised and mapped once, and the stage `uniquify` gives each use its own copy after the map. Two modules are one content when every field that a pass reads is equal. A digest finds the candidates and a full compare decides; the digests of `BitIr::module_digests` serve the structural hash and the tests of `sc-logic`, and no stage merges on them.

```mermaid
flowchart TD
  low["lower: Bit IR"] --> prop["port_constants: facts across ports"]
  prop --> inl["inline: copy the instances that are no block"]
  inl --> blk["Blocks stay modules, synthesized once"]
```

- **Body digest.** A hash of the live rows of one module in ID order, each field length prefixed, through the hash helper of `sc-core` (`sc_core::digest::Digest`, under a context string of its own). A reference to another row of the module is its position among the live rows of that table in the module, never its global ID. Names are text. Global IDs, string IDs, dead rows, the generation, the epoch and the name of the module itself are left out. The callee of an instance is left out too: it is in the content digest. The fields, row kind by row kind, are listed in the header of `crates/sc-bit/src/digest.rs`, and the property test `any_field_changes_the_body_digest` changes each of them.
- **Content digest.** The body digest, then the content digests of the children in instance order: a hash tree [@merkle87]. Two modules with the same body and children of the same content have one content digest.
- **Local positions, no canonical form.** The digest reads rows in the order the lowering made them. It needs no canonical form of the graph, it is linear in the rows, and a large module is hashed in parallel by chunks of live rows, combined in order. Equal logic that one deterministic pass makes from two parameter sets of a definition has equal positions. Equal logic built in another row order has another digest and counts as two contents.
- **When it is computed.** `BitIr::module_digests` runs when a step asks for it, once per ask, in parallel per module and per chunk. Nothing is stored, and no digest is written to a checkpoint or a report.
- **Full compare.** `BitIr::same_body` compares the stream of words that the digest hashes, built by the same routine, so the digest and the compare cannot disagree on which fields count. A digest collision costs a compare, never a wrong result.
- **The hash crate.** The helper of `sc-core` uses the `blake3` crate (licence CC0-1.0 or Apache-2.0, maintained by the BLAKE3 team, already used by `sc-db`, `sc-synth` and other crates of the workspace for the step hash and the library digest), so no new crate came in. `StableHasher` of the same module gives a `Hash` value that is the same on every run and host; a hot path whose hash is only compared within one process uses `std::hash::DefaultHasher::new()` instead.

## Evidence

- Tests in `sc-bit` (`tests/it/digest.rs`): one change of any field of any row kind changes the body digest; other global ID offsets and dead rows do not; another child order changes the content digest; the digests are the same at 1 and 8 threads, also for a module of more than one chunk; a golden digest of a small module pins the recipe.
- Measurements: merging equal modules and keeping the shared ones as boundaries (no fact across their ports) cost 4 to 10 % area against the flat copy on `snitch_cluster.default` and `mempool.minpool`, with no share rule inside the area bar of 0.8 % (#1853). A module that is no block is therefore copied into its parents.
- Sign-off: the checker groups the modules of its own model by a digest and a full compare of its own (`sc-equiv-model`, `content.rs`), with no code shared with this one but the hash helper.

## The scope passes

The stage `lower` makes no choice of its own about the hierarchy. After the pass `lower` it runs two passes of the Bit IR on the contract of `sc-pass`, in this order:

1. `port_constants`: the facts that cross the ports of the modules (constants and equal signals), taken as the meet over the instances of each module, boundaries and blocks included, and no fact on a port bit that a stored constraint names (a bit named at any occurrence is kept for the whole module). Its check compares each changed module with the module before the pass with only the facts substituted (SAT within `sat.inproc_conflicts`).
2. `inline`: copies the instances into their parents (every instance but those of the blocks) and puts a buffer on each kept hierarchy pin. The pass numbers the regions of the copy after the last region of the subject and lists them (occurrence, region copied, path); the stage adds them to its transaction in the same order and refuses a copy whose numbering differs. Its check, under `run.self_check` only, simulates the cut points of the Bit IR before the copy and of the copy on the keyed patterns of `sc_check::patterns` (the kernel `sc-sim`, no second simulator; 64 to a word, `synth.self_check_patterns`). The graph of a cut point is built on demand from the cut point back to its sources, crossing instance ports with an explicit stack, so a loop between sibling instances that is no loop of bits is no loop of the walk; the cut points are cut into units by name, one task each, so the result is the same at any thread count. The cut points are the output ports of the top, the data, enable, clock and controls of each register, latch and clock gate, each input pin of a fixed cell and of an instance that stays, each named by its flat name. The check also compares what the copy promises about each element: its kind, keep flag, the polarity of its controls, its library cell, its origin (the instance path of its occurrence and its module) and its region tag (one new tag for each tag of each occurrence of a copied module, the same tag for a module that stays). Every cut point of the hierarchy must be in the copy and the copy has no other; the boundary buffers read as wires. Serial: the list of occurrences and cut points (names and literals), the size of the flat design. Memory: that list for both sides and, for each running unit, the values of its two graphs.

A `pipeline` of the step may leave a pass out, since each choice is a pass: without `inline` nothing is copied and nothing is recorded as copied. The runner notes `SYN0005` (a pass that ran without its check) and the metrics `synth.<pass>.*` are those of every pass; the counts of the propagation stay `synth.lower.*`. The verifier of the propagated result runs whatever `run.self_check` says.

The scope plan (which pass runs, which modules are boundaries, which pins are kept) is the only input that a pass reads besides the Bit IR; the stage computes it from the blocks and the constraints, never a pass. Each pass has IR-text cases under `tests/passes/` of `sc-synth` and a fault hook for each rule: `port_constants.kept_bit_takes_fact`, and `inline.port_bound_wrong`, `origin_not_carried`, `tag_dropped`, `buffer_not_made` and `buffer_on_the_wrong_side`.

## Revisit when

- A step reads a digest after each edit. A digest kept in a derived column, marked on commit and filled on read, then pays.
- The corpus shows many modules that are equal in rows but have different digests (local positions missed). A canonical order of the rows then pays.
- A measured design repeats large content that is no block. Merging equal modules then pays again, with the facts of the ports in the key of a content.
- The `blake3` crate is no longer maintained or changes its licence.
