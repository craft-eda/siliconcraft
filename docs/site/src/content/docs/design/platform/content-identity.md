---
title: Content identity
description: When two modules are one content, so that synthesis and its checks work once per distinct module.
---

## Decision

With `hier.mode = shared`, `lower` stage merges the Bit IR modules of equal content into one module, so the steps after it optimise, map and check each distinct module once. Two modules are one content when every field that a pass reads is equal. A digest finds the candidates and a full compare decides.

```mermaid
flowchart TD
  low["lower: Bit IR"] --> dig["Body and content digests"]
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
- **Classes.** Two modules merge only when their class is equal (`sc_synth::shared::merge_classes`). Each top and each root of the instance trees has a class of its own. Each block definition has one class, so the parameter sets of one block may merge with each other and never with another module. Every other module is in one class. A group of equal content is merged only when it pays: it holds a block or a module with a tri-state or `inout` port, or the gates that a copy into its parents would duplicate (its own and those of its children that are not shared themselves) times the occurrences of all its members less one reach `hier.share_min_gates` (`apart_modules`, `share_plan`, children first). A group that does not pay is compared but not merged, so each member keeps the constants of its own instances, as in the flat copy, and its parents are compared as if they held the first member of the group (`merge_equal_apart`): two parents of equal content that each hold a copy of a small child merge, and the copy of the child that lost its last instance is retired. So every merged module is a boundary, and `lower` stage checks it (`SYN0136`), because a pipeline that leaves out the pass `inline` would leave a merged module that no pass copied. A boundary has no fact across its ports, and the golden side, which keeps every member of a boundary as a module of its own, has the same function for each member as the netlist has for the survivor.
- **The checks do not rest on the merge.** `synth.check` compares each golden member on its own with the netlist module of its survivor ([Equivalence](/design/frontend-and-synthesis/equivalence/)). The sign-off checker groups the modules of its own model by a digest and a full compare of its own (`sc-equiv-model`, `content.rs`), with no code shared with this one but the hash helper.
- **The hash crate.** The helper of `sc-core` uses the `blake3` crate (licence CC0-1.0 or Apache-2.0, maintained by the BLAKE3 team, already used by `sc-db`, `sc-synth` and other crates of the workspace for the step hash and the library digest), so no new crate came in. `StableHasher` of the same module gives a `Hash` value that is the same on every run and host; a hot path whose hash is only compared within one process uses `std::hash::DefaultHasher::new()` instead.

## Evidence

- Tests in `sc-bit` (`tests/it/digest.rs`, `tests/it/merge.rs`): one change of any field of any row kind changes the body digest; other global ID offsets and dead rows do not; another child order changes the content digest; the digests are the same at 1 and 8 threads, also for a module of more than one chunk; a golden digest of a small module pins the recipe; with every digest equal, different modules are not merged.
- Tests in `sc-app` (`tests/it/synth_shared.rs`): a merge with a compare that wrongly calls two different modules equal is found by `synth.check` in the compare of the member; two levels of merged members pass the check.
- Measurements: the section below.

## Measurements

**Decision rule.** `shared` becomes the default only when its area is within the synthesis quality bar of flat (#1205 fixes the bar against the reference script, not between two modes of ours), its CPU time and peak RSS are not higher, and every agreement holds. The measurement of the current flow, flat against `shared` at three thresholds of `hier.share_min_gates` on the measured set, is recorded with #1853; until it shows the bar met, `flat` stays the default.

**What decides the area.** A shared module takes the facts that hold at every one of its occurrences (a constant, equal or opposite inputs, a constant or equal outputs), and the walk of unread nodes frees an output that no occurrence reads, except for the modules with a named port bit and the merged groups. The facts that hold at some occurrences only are not used (no cloning); their count is what a split by context would be judged on. The sign-off agreement of a shared netlist is `synth.check`, which proves every output; the external sign-off needs a clock and resets per design (`bench/corpus/pulp-equiv.toml`).

**Effects.**
1. The rule counts the gates of the content, so a wrapper module with few gates that holds large children is shared when it is equal in all its occurrences.
2. A child that saves too little is not merged and not shared, so two parents that each hold a copy of it are one content and both stay shared.
3. A shared boundary gets no register-correspondence relation and no reset fact. `SYN0910` counts the lost resets; nothing counts the lost relations, and `SYN0140` counts only the constants that a named pin keeps out.

## The scope passes

The stage `lower` makes no choice of its own about the hierarchy. After the pass `lower` it runs three passes of the Bit IR on the contract of `sc-pass`, in this order:

1. `merge_modules` (only with `hier.mode = shared`): merges the modules of equal content as above and leaves the modules that stay shared in the subject as its boundaries (`BitSubject::kept`); in flat mode the boundaries are the blocks of the design. Its check is exempt: only an equal digest and an exact equal body merge, and `synth.check` compares each merged member with its survivor.
2. `port_constants`: the facts that cross the ports of the modules (constants and equal signals), taken as the meet over the instances of each module, boundaries and blocks included, and no fact on a port bit that a stored constraint names (a bit named at any occurrence is kept for the whole module). Its check compares each changed module with the module before the pass with only the facts substituted (SAT within `sat.inproc_conflicts`).
3. `inline`: copies the instances into their parents (every instance in flat mode, all but the boundaries in shared mode) and puts a buffer on each kept hierarchy pin. The pass numbers the regions of the copy after the last region of the subject and lists them (occurrence, region copied, path); the stage adds them to its transaction in the same order and refuses a copy whose numbering differs. Its check, under `run.self_check` only, simulates the cut points of the Bit IR before the copy and of the copy on the keyed patterns of `sc_check::patterns` (the kernel `sc-sim`, no second simulator; 64 to a word, `synth.self_check_patterns`). The graph of a cut point is built on demand from the cut point back to its sources, crossing instance ports with an explicit stack, so a loop between sibling instances that is no loop of bits is no loop of the walk; the cut points are cut into units by name, one task each, so the result is the same at any thread count. The cut points are the output ports of the top, the data, enable, clock and controls of each register, latch and clock gate, each input pin of a fixed cell and of an instance that stays, each named by its flat name. The check also compares what the copy promises about each element: its kind, keep flag, the polarity of its controls, its library cell, its origin (the instance path of its occurrence and its module) and its region tag (one new tag for each tag of each occurrence of a copied module, the same tag for a module that stays). Every cut point of the hierarchy must be in the copy and the copy has no other; the boundary buffers read as wires. Serial: the list of occurrences and cut points (names and literals), the size of the flat design. Memory: that list for both sides and, for each running unit, the values of its two graphs.

A `pipeline` of the step may leave a pass out, since each choice is a pass: without `inline` nothing is copied and nothing is recorded as copied. The runner notes `SYN0005` (a pass that ran without its check) and the metrics `synth.<pass>.*` are those of every pass; the counts of the propagation stay `synth.lower.*`. The verifier of the propagated result runs whatever `run.self_check` says.

The scope plan (which pass runs, which modules are boundaries, which pins are kept) is the only input that a pass reads besides the Bit IR; the stage computes it from the knobs and the constraints, never a pass. Each pass has IR-text cases under `tests/passes/` of `sc-synth` and a fault hook for each rule: `merge_modules.unequal_merged`, `port_constants.kept_bit_takes_fact`, and `inline.port_bound_wrong`, `origin_not_carried`, `tag_dropped`, `buffer_not_made` and `buffer_on_the_wrong_side`.

## Revisit when

- A step reads a digest after each edit. A digest kept in a derived column, marked on commit and filled on read, then pays.
- The corpus shows many modules that are equal in rows but have different digests (local positions missed). A canonical order of the rows then pays.
- Facts cross the ports of a shared content. The key of a content then needs the digest of those facts, since the result of a content would depend on them.
- The `blake3` crate is no longer maintained or changes its licence.
