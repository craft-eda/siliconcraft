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

**Inputs.** The runs of this page are of the old flow (commit c5372ebcd5), whose steps included `inline` and `sweep_flat`. `cargo xtask bench corpus synth --buffering off --threads 8 --cpu-limit 30000` on sky130, release build, one run each, on the branch of this page (`9c6f1aa42b`) with `--set hier.mode="shared" --set hier.share_min_gates=N` for the shared arms; the flat arm is the default flow. Area, cells, flops and pins are of the netlist after `map` stage with every instance counted. CPU and wall are the sums of the steps `sweep`, `inline`, `sweep_flat`, `opt`, `clock_gate`, `constraints`, `map`, `ties` and `check`; the peak RSS is the largest of them. The host is shared: the load average at the start of the runs was 1 to 110, so CPU and wall times are good to tens of percent only, and a repeat of the same netlist (`share_min_gates` 100000 on `mempool.minpool`) cost 4,824 CPU s against 2,646 CPU s for flat at load 25 to 33. Area and counts are exact. Runs with `--set` are not recorded; the numbers come from the result files of the runs (`target/bench/corpus/pulp/sc-synth-sky130/` of the worktree) and their log folders.

**Flat against main.** `snitch_cluster.default`, flat, defaults, `--buffering off`, at `46ca43d275` (main) and at the branch: equal in area (19,671,167.46 um2), cells (2,414,993), flops (285,429), pins (9,211,911), netlist size (610,882,900 bytes), the cell histogram and the output record of every step; the only difference is the added `contents` and `occurrences` of the `check` record. The netlist file itself is not kept by the harness, so the comparison is of these statistics, not of the bytes.

**Area and cost, 8 threads.** Flat is the default flow. The columns are area, its change against flat, the contents and occurrences at `synth.check`, and the CPU, wall and peak RSS of the steps above.

| Design | Arm | Area (um2) | Against flat | Cells / flops / pins | Contents / occurrences | CPU s | Wall s | Peak RSS MiB | Load at start |
|---|---|---|---|---|---|---|---|---|---|
| `snitch_cluster.default` | flat | 19,671,167 | | 2,414,993 / 285,429 / 9,211,911 | 1 / 1 | 14,354 | 2,139 | 6,027 | 9.6 |
| | shared 0 | 24,205,852 | +23.1 % | 3,029,106 / 313,485 / 12,823,133 | 362 / 5,691 | 952 | 434 | 2,257 | 2.4 |
| | shared 1,000 | 23,521,677 | +19.6 % | 2,946,599 / 309,180 / 11,842,005 | 67 / 906 | 958 | 356 | 2,267 | 3.9 |
| | shared 10,000 | 20,517,184 | +4.3 % | 2,496,248 / 289,343 / 9,668,544 | 13 / 119 | 1,510 | 474 | 3,527 | 1.6 |
| | shared 100,000 | 19,671,167 | 0.0 % | 2,414,993 / 285,429 / 9,211,911 | 1 / 1 | 13,336 | 2,017 | 6,047 | 1.3 |
| `mempool.minpool` | flat | 7,514,213 | | 810,264 / 128,979 / 3,088,327 | 1 / 1 | 2,646 | 439 | 4,483 | 6.4 |
| | shared 0 | 9,407,162 | +25.2 % | 1,037,340 / 145,908 / 5,001,977 | 379 / 5,515 | 78 | 36 | 711 | 100.7 |
| | shared 1,000 | 9,012,735 | +19.9 % | 987,318 / 143,723 / 4,026,597 | 48 / 427 | 129 | 65 | 1,003 | 33.0 |
| | shared 10,000 | 7,846,648 | +4.4 % | 834,667 / 132,693 / 3,229,346 | 6 / 46 | 1,035 | 271 | 3,837 | 42.9 |
| | shared 100,000 | 7,514,213 | 0.0 % | 810,264 / 128,979 / 3,088,327 | 1 / 1 | 4,824 | 799 | 4,482 | 24.7 |
| `mempool.mempool` | flat | not run | | | | | | | |
| | shared 0 | 111,328,557 | | 13,168,134 / 1,424,614 / 61,086,484 | 383 / 53,935 | 248 | 140 | 2,054 | 109.9 |
| | shared 1,000 | 108,976,545 | | 13,048,806 / 1,401,745 / 53,280,451 | 65 / 5,654 | 691 | 276 | 5,148 | 5.3 |
| | shared 10,000 | 91,062,629 | | 10,227,648 / 1,286,411 / 39,724,405 | 13 / 619 | 7,165 | 1,725 | 13,831 | 26.6 |
| | shared 100,000 | no result | | | | 17,180 at the end | 2,302 | 50,065 | 9.0 |
| `snitch_cluster.minimal` | flat | 8,435,310 | | 942,071 / 200,984 / 3,480,103 | 1 / 1 | 1,125 | 414 | 3,371 | 46.4 |
| | shared 0 | 10,369,484 | +22.9 % | 1,197,592 / 225,853 / 4,933,851 | 291 / 1,696 | 510 | 221 | 1,889 | 45.3 |
| | shared 1,000 | 10,156,390 | +20.4 % | 1,163,938 / 223,440 / 4,506,198 | 45 / 227 | 476 | 175 | 1,767 | 6.4 |
| `cvfpu.full` | flat | 1,139,354 | | 176,665 / 5,255 / 651,646 | 1 / 1 | 344 | 84 | 1,247 | 8.0 |
| | shared 1,000 | 1,469,657 | +29.0 % | 226,107 / 7,283 / 868,459 | 19 / 61 | 114 | 34 | 538 | 1.8 |

`mempool.mempool` has 10M cells and the corpus skips it above 5M, so these runs use `--max-size 20M`. The flat flow of that design was not run: the arm at 100,000 gates copies every module as flat does, and its step `sweep_flat` was ended by SIGTERM (exit code 143, not from the harness) after 17,132 CPU s and 50 GiB, on a host of 62 GiB. The shared arms never ended on a limit. `synth.check` proved every output of every shared netlist that finished (no `different`, no step failed). The arm at 0 gates left 128 outputs of `snitch_cluster.default` unproved within the budget of the check (a count, `outputs_unproved`); every other arm left none.

**One and eight threads.** The same netlists at 1 and at 8 threads (`--threads 1`). The load average at the start of the 1 thread runs was 31 (flat, `snitch_cluster.default`), 80 (shared 10,000, `snitch_cluster.default`) and 5 to 6 (`mempool.minpool`):

| Design | Arm | CPU s, 1 thread | Wall s, 1 thread | CPU s, 8 threads | Wall s, 8 threads | Peak RSS MiB, 1 / 8 threads |
|---|---|---|---|---|---|---|
| `snitch_cluster.default` | flat | 13,086 | 13,100 | 14,354 | 2,139 | 5,699 / 6,027 |
| | shared 10,000 | 1,383 | 1,389 | 1,510 | 474 | 3,393 / 3,527 |
| `mempool.minpool` | flat | 2,594 | 2,596 | 2,646 | 439 | 4,150 / 4,483 |
| | shared 10,000 | 431 | 434 | 1,035 | 271 | 3,519 / 3,837 |

The netlists of 1 and 8 threads have equal area, cells, flops and pins in every pair. The 8 thread CPU time of `shared 10,000` on `mempool.minpool` was measured at load 43, so it is not comparable. At one thread the CPU time equals the wall time (efficiency 1.0, one thread busy for the whole step), so the 1 thread CPU time is the least disturbed figure: flat costs 9.5 times (`snitch_cluster.default`) and 6.0 times (`mempool.minpool`) the CPU time of shared at 10,000 gates.

**Parallel work, `snitch_cluster.default`, 8 threads.** Efficiency is CPU time over wall time times threads; the share is the part of the wall time of the phases that one thread was busy.

| Step | Flat efficiency / one thread | Shared 10,000 | Shared 0 |
|---|---|---|---|
| `inline` | 0.19 / 75 % | 0.15 / 84 % | 0.12 / 89 % |
| `opt` (`logic_opt` stage) | 0.18 / 98 % | 0.28 / 97 % | 0.54 / 95 % |
| `map` | 0.54 / 40 % | 0.41 / 55 % | 0.44 / 53 % |
| `check` | 0.90 / 6 % | 0.33 / 72 % | 0.25 / 68 % |

The serial share of `inline` and `opt` is high in every arm and is not caused by sharing. The check of a shared netlist is serial for most of its wall time: its work is small (a few contents, one of them large), so it runs on few threads.

**What sharing gives up.** Source: the notes `SYN0134` and `SYN0135` of `lower` stage on `snitch_cluster.default` (run again to the step `lower` with `--sarif`, since the harness deletes the run record).

| `share_min_gates` | Modules merged (`SYN0134`) | Distinct contents / occurrences after the merge | Modules with `SYN0135` | Input bits tied to one constant at every occurrence and not used |
|---|---|---|---|---|
| 0 | 68 | 539 / 5,868 | 199 | 5,787 |
| 1,000 | 17 | 590 / 5,868 | 48 | 3,695 |

The largest at 0 gates are `snitch_cc` (1,024 bits), `axi_mcast_demux_mapped` (897) and `cc_rr_arb_tree__5` (593); at 1,000 gates `axi_mcast_demux_simple` (806), `cc_addr_decode_dync` (750) and `mem_wide_narrow_mux` (591). `fpnew_classifier` has 22 contents for 1,046 occurrences and `cc_lzc` 21 for 608 in both arms: modules with the same definition but not the same content, so they stay apart.

The flat netlist is one module, so there is no area per definition to subtract: the difference of area is of the whole design only (the table above). The part of the +23.1 % at 0 gates that facts across the shared ports would recover is not separated from the part that the missing cross-boundary optimisation costs.

**Sign-off.** The flat external sign-off (`--equiv`, `equiv.netlist`) is not available for the designs of the arms:
- `snitch_cluster.default`, `mempool.minpool` and `mempool.mempool` have no entry in `bench/corpus/pulp-equiv.toml` (setup error, no clock and resets).
- `snitch_cluster.minimal` has one, and the flat netlist fails with `EQV0303` (a combinational loop in the model of the RTL module `snitch`), as do both shared netlists.
- On `cvfpu.full`, the flat netlist and the shared one at 1,000 gates both end `EQV0004` after about 2,400 s: 73 output bits undecided, none proved, none different.
- The run on `cva6.default` was stopped by hand after 48 min of the check on the flat netlist (no verdict); its shared run was not made.

So no `different` and no `proved` verdict exists on a shared netlist from the external sign-off; the agreement is not shown. What decides is `synth.check`, which proved every output on every shared run that finished.

**Effects.**
1. The rule counts the gates of the content, so a wrapper module with few gates that holds large children is shared when it is equal in all its occurrences.
2. A child that saves too little is not merged and not shared, so two parents that each hold a copy of it are one content and both stay shared.
3. A shared boundary gets no register-correspondence relation and no reset fact. `SYN0910` counts the lost resets; nothing counts the lost relations, and `SYN0135` counts constants only.

**Decision rule and result.** `shared` becomes the default only when its area is within the synthesis quality bar of flat (#1205 fixes the bar against the reference script, not between two modes of ours), its CPU time and peak RSS are not higher, and every agreement holds. Area fails at every threshold that shares anything: +4.3 % (`snitch_cluster.default`) and +4.4 % (`mempool.minpool`) at 10,000 gates, +19.6 % to +29.0 % at 1,000 gates, +22.9 % to +25.2 % at 0, and the flat arm is the same netlist as shared at 100,000. CPU time and peak RSS are lower for every arm that shares real modules (7 % to 39 % of the flat CPU time at 8 threads, 16 % to 86 % of its peak RSS; the arm at 100,000 gates is flat itself). The sign-off agreement is not shown (above). So `flat` stays the default, and the 21 variants were not run.

## The scope passes

The stage `lower` makes no choice of its own about the hierarchy. After the pass `lower` it runs three passes of the Bit IR on the contract of `sc-pass`, in this order:

1. `merge_modules` (only with `hier.mode = shared`): merges the modules of equal content as above and leaves the modules that stay shared in the subject as its boundaries (`BitSubject::kept`); in flat mode the boundaries are the blocks of the design. Its check is exempt: only an equal digest and an exact equal body merge, and `synth.check` compares each merged member with its survivor.
2. `port_constants`: the facts that cross the ports of the modules (constants and equal signals), with no fact on a boundary and none on a port bit that a hierarchy pin of a constraint keeps. Its check compares each changed module with the module before the pass with only the facts substituted (SAT within `sat.inproc_conflicts`).
3. `inline`: copies the instances into their parents (every instance in flat mode, all but the boundaries in shared mode) and puts a buffer on each kept hierarchy pin. The pass numbers the regions of the copy after the last region of the subject and lists them (occurrence, region copied, path); the stage adds them to its transaction in the same order and refuses a copy whose numbering differs. Its check, under `run.self_check` only, simulates the cut points of the Bit IR before the copy and of the copy on the keyed patterns of `sc_check::patterns` (the kernel `sc-sim`, no second simulator; 64 to a word, `synth.self_check_patterns`). The graph of a cut point is built on demand from the cut point back to its sources, crossing instance ports with an explicit stack, so a loop between sibling instances that is no loop of bits is no loop of the walk; the cut points are cut into units by name, one task each, so the result is the same at any thread count. The cut points are the output ports of the top, the data, enable, clock and controls of each register, latch and clock gate, each input pin of a fixed cell and of an instance that stays, each named by its flat name. The check also compares what the copy promises about each element: its kind, keep flag, the polarity of its controls, its library cell, its origin (the instance path of its occurrence and its module) and its region tag (one new tag for each tag of each occurrence of a copied module, the same tag for a module that stays). Every cut point of the hierarchy must be in the copy and the copy has no other; the boundary buffers read as wires. Serial: the list of occurrences and cut points (names and literals), the size of the flat design. Memory: that list for both sides and, for each running unit, the values of its two graphs.

A `pipeline` of the step may leave a pass out, since each choice is a pass: without `inline` nothing is copied and nothing is recorded as copied. The runner notes `SYN0005` (a pass that ran without its check) and the metrics `synth.<pass>.*` are those of every pass; the counts of the propagation stay `synth.lower.*`. The verifier of the propagated result runs whatever `run.self_check` says.

The scope plan (which pass runs, which modules are boundaries, which pins are kept) is the only input that a pass reads besides the Bit IR; the stage computes it from the knobs and the constraints, never a pass. Each pass has IR-text cases under `tests/passes/` of `sc-synth` and a fault hook for each rule: `merge_modules.unequal_merged`, `port_constants.kept_bit_takes_fact`, and `inline.port_bound_wrong`, `origin_not_carried`, `tag_dropped`, `buffer_not_made` and `buffer_on_the_wrong_side`.

## Revisit when

- A step reads a digest after each edit. A digest kept in a derived column, marked on commit and filled on read, then pays.
- The corpus shows many modules that are equal in rows but have different digests (local positions missed). A canonical order of the rows then pays.
- Facts cross the ports of a shared content. The key of a content then needs the digest of those facts, since the result of a content would depend on them.
- The `blake3` crate is no longer maintained or changes its licence.
