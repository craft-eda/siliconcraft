---
title: Tree building
description: The clock graph, the ctree record, clock cell characterisation, the tree builders, embedding and determinism.
---

## Decision

A clock tree is built per clock root by one implementation of the `TreeBuilder` trait: sinks with offsets, groups and limits in; a buffered, embedded tree out. The default builder is buffered greedy deferred-merge embedding (DME) with sink clustering and sink offsets [@chao92; @boese92; @edahiro93]. Level-by-level electrically-limited clustering [@han20] is a peer builder. Of this page the clock tree record, its hooks and adoption are built; the builders are the design the code follows.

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
- **Skew groups**: the sinks balanced together. By default one group per clock per root. Skew groups, balance points (a pin treated as a sink with a given offset) and exceptions (pins left out of balancing) are user data from commands or a constraints file, recorded in the user data of the clock tree record.
- **Limits**: per group the slew, capacitance and fan-out limits the builder must meet.

The graph is a forest of per-root trees in topological order: gate subtrees come before their parents, so a gate's offset is known when its parent is built. A sink takes about 48 bytes. Every delay, offset and bound passed to the builder, cost and scheduler traits is a vector indexed by scenario, of length 1 while the timer has one scenario.

**Decision: generated clocks are built separately.** A generated clock's tree starts at its source pin and is not balanced against its master; the inter-clock latency is reported. Balancing is a skew-group option. Revisit when: a design needs balanced generated clocks by default.

## The clock tree record

The tree is a checkpointed extension, `ctree`, like `hier` and `groute`. It lives in its own L2 crate, `sc-ctree`, below every crate that reads it: the tree builders and refinement of `sc-cts`, optimisation, the timer's wire model (`sc-timing`), routing and the GUI all sit in L3 or above and none may depend on another of its layer. The crate holds the record, the trace of a tree on the netlist, adoption, the transaction hook, removal, the report and the user data; it does not depend on the timer. One section, `ctree.record`, holds a format byte and the postcard encoding of the record:

| Part | Content |
|---|---|
| State | `absent` (no trees; no adoption ran, or `cts.remove` took them out), `live` (the fact `ClockTree`), or `dropped` with the code and message of the reason |
| Trees | Per tree: the metadata and the node columns |
| Tree metadata | The clocks, the input pin of the gate of the tree above, the builder name and version or `adopted`, the scenario, the skew target, the knob values that matter |
| Node columns | Per node: flags (role `root`, `buffer`, `inverter`, `gate`, `sink`, `steiner`; port; owned), the object (a pin, a port, or none for a Steiner point), the net it drives, the parent, the embedding point in DBU, the routing rule ID of the wire to its parent (0 is the default rule) and the detour of that wire |
| User data | Skew groups, balance points and exceptions, by flat pin name |

- **One tree per root.** A tree starts at a clock source or at the output of a gate of the tree above and follows nets through buffers and inverters. Every other load ends it: a register clock pin, a data pin or an output port is a sink; a clock gate, a plain gate, or a repeater whose output is the source of another clock is a gate. A gate's output roots a tree below, which names the gate as its parent gate. Small trees keep the work of an edit small.
- **Layout.** Nodes are columns (struct of arrays) in breadth-first order from the root, the children of a node sorted by object (pins by ID, then ports by ID, then Steiner points by place). The children of a node are then one contiguous range, no node owns an allocation of its own, and the bytes are canonical: the loader rebuilds each tree in this order and refuses stored bytes that differ. The planned topology of a net is the set of edges from its driver node to its children, through Steiner points; the planned wire of an edge is the rectilinear distance between the two points plus the detour.
- **Lookups.** The record carries an index, built with it: object to node and net to its driver node, sorted, so a lookup by pin, port, cell (through the cell's own pin list) or net is a binary search. Readers use `ClockTreeRecord` and `Tree` only and never reach into the columns.
- **Memory.** 27 bytes of columns and 4 bytes of child offset per node, 16 bytes of the object index per node, 12 bytes of the net index per driver: about 47 bytes per node, above the 32-byte target of the budget table; the index buys the lookups without scans. Trees are shared (`Arc`), so a change replaces only the trees it touches.
- **Rows and compaction.** Nodes name pins, ports and nets by row. Compaction renumbers them (`Extension::remap`); a row it dropped drops the trees with `CTR0103`.

**Made by** `cts.build`, or **derived** by `cts.adopt` from a tree already in the netlist: the clocks come from the timer's resolution of the constraints, each source becomes a root, and the trees of one level (the sources, then the gates the level before found) are traced in parallel, one task per tree. Repeaters are marked as owned. The embedding point of a cell node is the centre of its pin shapes at the placed cell, of a port the centre of its first I/O pin.

**Kept alive by transaction hooks.** `Txn::commit` calls the hook of every extension that the transaction did not set itself (`Extension::absorb`), before it publishes, so readers never see a record that does not match its design; the replacement is an operation of the group, so undo and redo restore it. The `ctree` hook finds the trees an edit touches from the operations of the commit by the index (a pin connected to or from a net a tree drives, a pin, cell or port of a node resized, moved or deleted, a net of a tree tied or deleted) and traces each again, in parallel, with the pins of each net taken from the record and the connections of the commit, not from a pass over the design. It absorbs resizes (a buffer that becomes an inverter changes role), repeaters added or taken out, moves of every node and sinks that come or go, and keeps the rule, detour and owned flag of every node that stays. An edit of the I/O pins of a port node (shaped, placed or deleted) touches its tree, since a port node sits at its first live I/O pin; a new I/O pin is unplaced at the origin, where a port without pins sits, so adding one moves nothing. A tree traced again has no Steiner points: the planned topology of its nets is the star from each driver. An edit it cannot express drops the trees, keeps the user data and gives the note `CTR0101` naming the cell: a gate that comes or goes (a cell that is not a buffer or inverter put on or taken off a clock net), a root that stops driving its net, a buffer loop (a trace that reaches a net twice) or trees that meet. A design without a library set, a kernel limit and a trace that gives no tree drop the trees with their own codes (`CTR0104` to `CTR0106`). `place.global`, `place.detailed` and `place.legalize scope = all` drop the trees with `CTR0102`; `place.legalize scope = illegal` keeps them, its moves absorbed by the hook. The runner of a step reports the note of a record that the step dropped.

**Read by** `cts.remove` (the owned repeaters go, their nets are deleted with their route segments and vias, since wires of a net that no longer exists mean nothing and a deleted net may carry no routing; the routing of the nets that stay is kept; every pin behind them goes to the net of the nearest driver that stays; a pin behind an odd number of removed inverters is refused with `CTR0202`), `cts.report` (levels, sinks, gates, repeaters, nets and planned wire per tree), optimisation (roles, so sizing and buffering treat clock cells by their own rules), the timer (planned topology of clock nets), routing (guides, clock-first routing and routing rules) and the GUI.

**Decision: store the tree.** Evidence: removal, optimisation, routing, the GUI and the timer's wire model all need roles and the planned topology, and the hooks let other steps edit the tree without losing it. Revisit when: deriving the record on demand costs less than keeping it.

**Decision: a crate of its own at L2, own storage.** The record is read by crates of L3 that may not depend on each other, so it sits below them. No maintained Rust crate stores a rooted tree as breadth-first columns with canonical bytes: a general graph crate such as `petgraph` keeps per-node edge lists (an allocation per node), has no canonical order and no checkpoint form, and the record needs neither its algorithms nor its generality. Revisit when: a reader needs graph algorithms on the tree that a maintained crate gives.

**Measured: adoption of a tree built elsewhere.** Input: the corpus Ibex (`ibex.minimal`, sky130 hd, 20 980 cells, 2 008 clock sinks behind one integrated clock gate), placed by OpenROAD-flow-scripts without repair (`bench ref-pnr`), then `clock_tree_synthesis -sink_clustering_enable -repair_clock_nets` with `clkbuf_4`, `clkbuf_8` and `clkbuf_16` and `detailed_placement` in the OpenROAD of `nix develop .#ref`, written as DEF and read with `io.read_placed_def`.

| Figure | OpenROAD | `cts.adopt`, `cts.report` |
|---|---|---|
| Clock buffers (cells used plus dummy loads) | 236 + 10 delay + 123 = 369 | 369 |
| Inverting dummy loads | 69 | 69 inverters |
| Sinks | 2 008 | 2 007 sinks and 1 gate |
| Trees | 3 clock nets at the root | 2 trees: the clock port, and the gate output |
| Depth below the clock gate | 3 to 4 buffers | 4 levels |
| Latency and skew | 1.31 to 1.43 ns, skew 0.13 ns (rise) | none: no propagated clocks in the timer |

`cts.remove` then takes out the 438 repeaters and gives a netlist whose cells (name and master) and nets (with their pins) equal those of the placed DEF before clock tree synthesis. Run time and memory of the whole flow (library, DEF, constraints, adopt, report, remove) at 1 and 16 threads, two runs each, load average 6: 0.34 to 0.43 s wall, 0.31 to 0.34 s CPU, 117 MiB peak, against 0.28 to 0.41 s and 117 MiB for the same flow without the clock tree steps, on this branch and on the commit before it alike: the record and its hooks are within the noise at this size.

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
