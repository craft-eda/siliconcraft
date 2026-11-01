---
title: Tree building
description: The clock graph, the ctree record, clock cell characterisation, the tree builders, embedding and determinism.
---

## Decision

A clock tree is built per clock root by one implementation of the `TreeBuilder` trait: sinks with offsets, groups and limits in; a buffered, embedded tree out. The default builder is buffered greedy deferred-merge embedding (DME) with sink clustering and sink offsets [@chao92; @boese92; @edahiro93]. Level-by-level electrically-limited clustering [@han20] is a peer builder. Nothing of it is built yet; this page is the design the code follows.

```mermaid
flowchart TD
  cg["Clock graph: roots, gates, sinks with offsets"] --> chk["cts.check"]
  chk --> ch["Characterise clock cells per wire rule"]
  ch --> tb["TreeBuilder"]
  tb --> dme["Default: clustering, greedy DME, buffering per merge"]
  tb --> lvl["Peer: level-by-level clustering"]
  tb --> ht["Options: H-tree, multi-level top"]
  dme --> emb["Embedding with the nearest-legal-site query"]
  lvl --> emb
  ht --> emb
  emb --> com["Commit and legalise new buffers"]
  com --> ct["ctree extension"]
```

## Clock graph

The clock graph is built per command from the timer's clock network of each clock:

- **Root**: the clock source pin, or the output of a generated clock's source cell.
- **Gates**: integrated clock gates and fixed gate cells on the trace. A gate's clock pin is a sink of the tree above; its gated output is a root of the tree below.
- **Existing buffers and inverters**: removed and rebuilt by default (`cts.existing = rebuild`); `keep` treats them as fixed internal nodes. A tree that must stay as it is goes through `cts.adopt` instead.
- **Sinks**: register clock pins, latch enables, macro clock pins and gate clock pins. Each has a position, an input capacitance, a polarity and an offset: the latency it needs on top of the tree. The offset is 0 for a register, the built subtree latency for a gate, the macro's internal clock latency for a macro, and the target of the skew schedule when one exists.
- **Skew groups**: the sinks balanced together. By default one group per clock per root. Skew groups, balance points (a pin treated as a sink with a given offset) and exceptions (pins left out of balancing) are user data from commands or a constraints file, recorded in `ctree.meta`.
- **Limits**: per group the slew, capacitance and fan-out limits the builder must meet.

The graph is a forest of per-root trees in topological order: gate subtrees come before their parents, so a gate's offset is known when its parent is built. A sink takes about 48 bytes. Every delay, offset and bound passed to the builder, cost and scheduler traits is a vector indexed by scenario, of length 1 while the timer has one scenario.

**Decision: generated clocks are built separately.** A generated clock's tree starts at its source pin and is not balanced against its master; the inter-clock latency is reported. Balancing is a skew-group option. Revisit when: a design needs balanced generated clocks by default.

## The clock tree record

The tree is a checkpointed extension, `ctree`, like `hier` and `groute`:

| Section | Content |
|---|---|
| `ctree.nodes` | Per node: role (`root`, `buffer`, `inverter`, `gate`, `sink`, `steiner`), the instance or pin, the parent node, the level, the embedding point in DBU, and the routing rule ID of the wire to its parent (one rule per level by default; 0 is the default rule) |
| `ctree.nets` | The clock nets CTS made or owns, each with its planned topology: node pairs with the planned wire, including detour added for balance |
| `ctree.meta` | Per tree: the builder name and version or `adopted`, the skew groups, balance points and exceptions, the scenario, the target skew or the schedule it was built to, and the knob values that matter |

It names instances and nets by row; compaction remaps it. No instance table gains a column: roles live in `ctree`.

- **Made by** `cts.build`, or **derived** by `cts.adopt` from a tree already in the netlist: the clock network is traced, each buffer, inverter and gate gets its role, and the planned topology comes from the placement.
- **Kept alive by transaction hooks.** `Txn` calls a `ctree` hook on resize, insert and remove of cells on clock nets and on moves of tree cells. The hook updates nodes, parents, nets and planned wires, so hold repair, concurrent clock and data optimisation and other optimisation moves edit the tree and leave it valid. An edit the hook cannot express, such as a cell that is not a buffer or inverter inserted on a clock net, drops the fact `ClockTree` with a note naming the cell.
- **Read by** `cts.remove` (exactly the cells and nets CTS added; sinks go back to the root net), optimisation (roles, so sizing and buffering treat clock cells by their own rules), the timer (planned topology of clock nets), routing (guides, clock-first routing and routing rules) and the GUI.

**Decision: store the tree.** Evidence: removal, optimisation, routing, the GUI and the timer's wire model all need roles and the planned topology, and the hooks let other steps edit the tree without losing it. Revisit when: deriving the record on demand costs less than keeping it.

## Clock cells and characterisation

- **Cell list.** `cts.cells` names the buffers and inverters CTS may use, `cts.delay_cells` the delay buffers for refinement only, and `cts.gates` the gates it may clone or resize. sky130 flows set `clkbuf_*` and `clkinv_*`. The sky130 hd Liberty marks no cell for clock use, so an empty `cts.cells` is an error found by `cts.check`. A fallback to all buffers would put data-path cells with unbalanced rise and fall into clock trees.
- **Polarity.** The default builder uses buffers only; inverter pairs are a builder option.
- **Characterisation.** At command start, for each allowed cell and each wire rule (layer pair and routing rule): the delay and output slew of the cell driving a wire of length `l` into a load `c`, from the NLDM tables through the timer's delay provider, at the slew limit. From that, per cell, the longest wire and the largest load it drives within the limit, and a small delay table over wire length and load. This is the wire-segment characterisation of buffered tree builders [@chen96; @han20]. It is cached per run, keyed by the library body digest, the wire rule and its RC and the knob values, and never stored in the compiled library.

## Candidate methods

| Method | Core idea | Strength | Weakness for us |
|---|---|---|---|
| H-tree, MMM [@jsk90] | Symmetric recursive tree; median splits and centres of mass | Simple, robust top level | Wasteful for uneven sinks |
| Generalised H-tree and level clustering [@han20] | Branching factors per level, buffering by DP; sinks clustered level by level under electrical limits; the method of OpenROAD's tree builder | Low latency and power on large uniform designs | Needs a leaf level that absorbs uneven sinks |
| Exact zero skew [@tsay93] | Bottom-up merge with the tapping point from Elmore delays [@elmore48]; detour when no point balances | Exact zero skew under Elmore | Topology must be given |
| DME [@chao92; @boese92] | Merging segments bottom-up, embedding top-down | Minimum wire for a given topology | Topology must be given |
| Greedy DME [@edahiro93] | Topology from repeated nearest-pair merges | Near-optimal wire, O(n log n) with a spatial index | Unbuffered as published |
| Bounded-skew DME [@huang95; @cong98] | Merging regions for a skew bound | Less wire when skew is allowed | Merging regions are polygons |
| UST/DME [@tsao02] | DME for per-pair skew constraints | Builds to useful-skew targets | Needs a scheduler |
| Arrival-time-constrained trees [@ewetz17] | Build to per-sink arrival constraints | Useful skew in the builder | Less reproduced |
| Buffered zero-skew trees [@chen96; @tellez97] | Buffers inserted during merging, or minimum buffers under skew and slew | Slew-feasible trees on large designs | Need characterised cells |
| Blockage-avoiding buffered CTS [@shih10] | Routes around macros, keeps a latency range | Real floorplans with macros | More code |
| Tuning flows [@contango10; @lkm10] | DME, then wire and buffer sizing, snaking and top-down tuning with accurate timing | Won ISPD 2010; clear pass order | Tuned to the contest model |
| Hierarchical latency-load trees [@icts24] | Recursive clustering with a skew-latency-load tree | Recent results against OpenROAD | One group, recent |
| Mesh, spine, cross links, multisource [@restle01; @meshworks10; @rajaram04; @rajaram08] | Redundant distribution | Low skew under variation | Power, area and SPICE-class analysis |
| Gated trees [@ohpedram01; @farrahi01] | Gates in the tree, activity-aware topology | Clock power | Needs activity |

## The default builder

1. **Leaf clustering.** The sinks of a tree are split by recursive geometric bisection (alternating axis, median, ties by sink ID) until each part meets the leaf limits: total load under the driving cell's characterised limit, diameter under `cts.cluster.diameter`, count under `cts.cluster.size`. Each cluster becomes a zero-skew DME subtree driven by one leaf buffer. A cluster that fails the slew check after embedding is split again. Basis: clustering-based zero-skew routing [@edahiro93] and the sink pre-clustering of [@han20]. Bisection needs no seed and gives balanced clusters.
2. **Upper tree.** Leaf buffers and gate sinks are merged by greedy DME [@edahiro93]: the pair of merging regions with the smallest merge cost (wire plus detour for balance) is merged next, found with a nearest-neighbour index. Each merge computes the zero-skew tapping point under Elmore delay with sink offsets added [@tsay93]. When the merged subtree's capacitance or its wire would break the slew limit, a characterised buffer is inserted at the subtree root (buffering per merge [@chen96]). Where the zero-skew point lies outside the segment, the shorter side gets a detour [@tsay93].
3. **Embedding.** Top-down, each merging region is reduced to the point nearest its parent's point [@chao92; @boese92]. Each point goes through the nearest-legal-site query of the legaliser's site map, so points inside macros and blockages move to the nearest legal site. The delay error this makes is left to refinement.
4. **Commit.** Buffers become instances at their points, nets are cut and reconnected, and the new buffers are legalised by the Abacus legaliser in the incremental scope: only the new cells move. All in one transaction.
5. **Timing check.** The timer switches to propagated clocks with clock-net wires from the stored embedding and reports latency, skew and design-rule checks per group.

**Peer builder: level-by-level clustering.** Sinks are clustered under slew, capacitance and fan-out limits; each cluster gets a buffer; the buffers are clustered again, level by level, up to the root [@han20]. **Options:** the generalised H-tree with its DP buffering [@han20] for trees with more than `cts.htree.min_sinks` sinks spread over the core, and a multi-level top (an H-tree or level-clustered top over DME leaves).

**Decision: DME is the default builder.** Evidence: DME gives exact zero skew under Elmore with minimum wire for its topology, carries gate and useful-skew offsets in one merge, and is the basis of the ISPD 2010 winner [@contango10]. Revisit when: the DME against level-clustering experiment (skew, latency, buffer area, clock wirelength, run time) on sky130 and the ISPD CTS benchmarks favours level clustering.

**Decision: zero skew per group.** Zero skew within one group per clock is the default target [@chao92]; a bounded skew per group is a knob [@huang95; @cong98]. Revisit when: a measured trade-off of wire and power against slack favours a bound.

**Decision: existing clock buffers are rebuilt.** Buffers and inverters on clock nets are removed and rebuilt; gates and user-instantiated cells stay. Revisit when: netlists arrive mostly with good trees, which `cts.adopt` and `keep` already cover.

## Determinism and parallelism

- **Integer geometry.** Merging segments and regions are Manhattan arcs with DBU coordinates; distances are exact integers. Delays are `f64` computed in a fixed order; tapping points are rounded to DBU half to even and the delays recomputed from the rounded points.
- **Order.** Trees in topological order, then by root pin ID. Merges are picked by (cost, smaller node ID, larger node ID).
- **Parallel work.** Independent trees build in parallel and commit in tree order. Inside a tree, bisection is a parallel recursion with a fixed split, and greedy merging runs in rounds: each round finds all mutually nearest pairs in parallel and commits them in pair order. The result is the same at any thread count.
- **No random numbers** in estimate, build and refine.
- **Work units**: one per sink clustered, per merge and per move evaluated. Cancellation at round boundaries; a cancelled command commits nothing.

## Budgets

Two reference designs give the sizes: design S (sky130, 5 million instances, 0.5 million sinks) and design A (10 million nets, 2 million sinks). The figures are targets, not measurements of our code.

| Data | Bound | S | A |
|---|---|---|---|
| Clock graph | at most 64 bytes per sink | 32 MB | 128 MB |
| Tree nodes during the build | at most 96 bytes per node, about 2 nodes per sink | 96 MB | 384 MB |
| Nearest-neighbour index | at most 64 bytes per active node | 32 MB | 128 MB |
| `ctree` extension | at most 32 bytes per node plus planned wires | 40 MB | 160 MB |

Peak for `cts.build` on design A is under 1 GB beyond the database and timer. Per-gate subtrees size their arrays by their own sinks. At 16 threads the time targets are: `cts.estimate` under 10 s on design S; `cts.build` without legalisation and the first timer update under 60 s on S and 4 min on A.

## Knobs

| Knob | Default | Source |
|---|---|---|
| `cts.cells`, `cts.delay_cells`, `cts.gates` | none; an empty `cts.cells` is an error | flow files for sky130 |
| `cts.max_slew`, `cts.max_cap` | the tighter of SDC `set_max_transition -clock_path` and Liberty `max_transition`, `max_capacitance`; a note when neither exists | [@liberty-rm; @sdc22] |
| `cts.skew_target` | 0 | [@chao92] |
| `cts.cluster.size`, `cts.cluster.diameter` | measured on the pinned designs | |
| `cts.builder` | `greedy_dme`; `level_cluster` and `htree` as options | this page |
| `cts.htree.min_sinks` | off until measured | [@han20] |
| `cts.existing` | `rebuild` | this page |
| `cts.wire.rule` | the default rule; per level when set | routing rules |
| `cts.wire.layer` | the clock unit RC that the [timing correlation](/design/timing/timing-correlation/) sets, else the signal RC | |
