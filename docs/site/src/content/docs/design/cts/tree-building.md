---
title: Tree building
description: The clock graph, the ctree record, clock cell characterisation, the tree builders, embedding, the measurements against the reference tree and determinism.
---

## Decision

A clock tree is built per clock root by one implementation of the `TreeBuilder` trait: sinks with offsets and limits in; a buffered, embedded tree out. The default builder is level-by-level clustering [@han20] whose clusters are zero-skew deferred-merge embedding (DME) subtrees [@chao92; @boese92; @tsay93]; buffered greedy DME with sink clustering and sink offsets [@edahiro93; @chen96] is the peer builder. The record, its hooks, adoption, `cts.check` and `cts.build` are built; skew groups as build input, the H-tree options, multi-level tops, inverter pairs, wire rules and placement of points on legal sites before legalisation are the design the code follows.

```mermaid
flowchart TD
  cg["Clock graph: roots, gates, sinks with offsets"] --> chk["cts.check"]
  chk --> ch["Characterise clock cells"]
  ch --> tb["TreeBuilder"]
  tb --> lvl["Default: leaf clusters, then levels of DME clusters"]
  tb --> dme["Peer: leaf clusters, greedy DME, buffering per merge"]
  tb --> ht["Options: H-tree, multi-level top"]
  dme --> emb["Embedding"]
  lvl --> emb
  ht --> emb
  emb --> com["Commit, legalise the new buffers, trace again"]
  com --> ct["ctree extension"]
```

## Clock graph

The clock graph is built per command from the timer's clock network of each clock:

- **Root**: the clock source pin, or the output of a generated clock's source cell.
- **Gates**: integrated clock gates and fixed gate cells on the trace. A gate's clock pin is a sink of the tree above; its gated output is a root of the tree below.
- **Existing buffers and inverters**: removed and rebuilt, except an inverter that keeps the clock sense of a sink (below). A tree that must stay as it is goes through `cts.adopt` instead.
- **Clocks without a tree**: a clock with no source (`CTR0005`) and a clock on an output port (`CTR0009`). An output port is a load of its net: the cell that drives the net is not behind the port, so a tree from there would move that driver onto a buffer output. Such a clock still times the paths that name it.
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

- **Cell list.** `cts.cells` names the buffers CTS may use. The sky130 hd Liberty marks no cell for clock use, so an empty `cts.cells` is an error (`CTS0001`), as are a name that is no cell (`CTS0002`), a cell that is no buffer (`CTS0003`: inverters included, the builders insert buffers only) and a `dont_use` cell (`CTS0004`). A fallback to all buffers would put data-path cells with unbalanced rise and fall into clock trees.
- **Limits.** The slew limit is the tighter of `cts.max_slew_ps` and the Liberty `max_transition` of the output pins of the cells (else the library default); without either the build is `CTS0005`. The capacitance limit of a cell is the Liberty `max_capacitance` of its output pin (else the library default, else `CTS0006`). A stage may use `cts.limit_share` of both.
- **Wire.** The unit RC of the clock nets is the timer's: the explicit `wire.clock_*` pair, else the mean over `wire.clock_layer_range`, else the signal estimate. A resistance or capacitance of 0 is `CTS0014`.
- **Characterisation.** At command start, each cell's delay and output slew are straight lines in its load, fitted by least squares to eight lumped loads from an eighth of its capacitance limit to all of it, through the timer's stage estimate on the Liberty tables. The input slew of each point is the cell's own output slew at that load, a fixed point of four rounds from half the slew limit: the slew along a path of like stages. A first version took the slew limit itself as input slew and over-estimated the delay of lightly loaded stages by about 70 ps against the external timer (107 ps per stage of a delay chain against 177 in the model), which unbalanced the trees that delay chains feed. The note `CTS0010` gives the fitted lines. The slew at a sink adds `ln((1 - p_lo) / (1 - p_hi))` times the Elmore delay of the wire to the driver slew, the one-pole response between the slew thresholds of the library [@elmore48]. Wire-segment tables over wire length [@chen96; @han20] are not built: the wire of a clock stage enters as Elmore delay and capacitance.
- **Gates.** A gate input of a tree takes as offset the latency of the tree below it plus the delay of the gate's arc from that input to the root of the tree below, at half the slew limit, from the Liberty tables.

## Candidate methods

| Method | Core idea | Strength | Weakness for us |
|---|---|---|---|
| H-tree, MMM [@jsk90] | Symmetric recursive tree; median splits and centres of mass | Simple, robust top level | Wasteful for uneven sinks |
| Generalised H-tree and level clustering [@han20] | Branching factors per level, buffering by DP; sinks clustered level by level under electrical limits | Low latency and power on large uniform designs | Needs a leaf level that absorbs uneven sinks |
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

## The builders

`cts.build` traces the trees as `cts.adopt` does (one tree per clock source and per gate output), takes the buffers and inverters already on them out (note `CTS0009`, as `cts.remove` does) and builds each tree from its sinks in `sc-cts`. Both builders share these parts:

1. **Leaf clusters.** The sinks of a tree that are not gate inputs are split by recursive geometric bisection (the median of the longer side of their bounding box, ties by sink index) until each part has at most `cts.cluster.size` sinks, a rectilinear diameter of at most `cts.cluster.diameter_um`, and a zero-skew subtree that the strongest cell drives within the limits. A part that breaks the electrical check after its subtree is built is split again (re-cluster repair). Each cluster is driven by the weakest cell that keeps the limits. Basis: clustering-based zero-skew routing [@edahiro93] and sink pre-clustering [@han20]; bisection needs no seed and gives balanced clusters.
2. **Zero-skew merges.** A subtree is a merging region (a Manhattan arc, integer coordinates in `u = x + y`, `v = x - y`), its latest and earliest sink delay with offsets, and its load. Two subtrees merge at the tapping point that balances their Elmore delays (Tsay, eq. 5 [@tsay93]); when no point on the wire balances them, the slower side keeps the point and the wire to the faster side is lengthened (a detour), by at most `cts.max_detour_um`. Two subtrees that touch are balanced the same way. Lengths are whole database units (the interior split half to even, the detour up), so rounding leaves at most the delay of one unit of wire per merge. With `cts.skew_target_ps` above 0 a merge takes only the detour that keeps its skew at the target; the region stays a Manhattan arc, a simplification of bounded-skew merging [@huang95; @cong98].
3. **Embedding.** Top down, each region is reduced to its point nearest the point of its parent [@chao92; @boese92]; a planned wire longer than the distance keeps the difference as its detour. A buffer at the root pin drives the wire to the top of the tree, so a weak gate drives one buffer input. Points are not moved to legal sites here: the buffers are placed with their input pin at the planned point and legalised afterwards.
4. **Commit.** The buffers are `sc_opt::apply` plans (the buffer edit API of the optimiser: cells by function, `g<k>` on nets `sc_hfn<k>`), placed, and legalised by Abacus in the incremental scope: the cells that are already legal stay as obstacles. The netlist is then traced again and must give the built trees, every sink once behind the new buffers (`CTS0013`). The record holds the trees with their Steiner points and detours, the builder and its knobs. All of it is one transaction.

**The default builder: levels of clusters (`level_cluster`).** After the leaf clusters, the buffers of each level are fixed at the point of their region nearest the centroid of what they drive and clustered again, by the same bisection with the electrical limits only (the diameter bounds the leaf level), each cluster a zero-skew subtree with one buffer, until one buffer is left: level-by-level electrically-limited clustering [@han20] with DME inside each cluster. Every sink sees the same number of buffers. The clusters of one level take the cells that equalise their delays: the target is the latest sink delay that the slowest cluster reaches with its fastest cell that keeps the limits, and each cluster takes the cell (among those that keep the limits) whose latest sink delay is closest to it. A gate input joins the level whose latest delay is closest to its offset; while a single node is left and a gate waits for a later level, the node gets a delay buffer. A level that does not reduce its nodes (every pair breaks a limit) is merged by the greedy builder below.

**Peer builder: greedy DME with buffers per merge (`greedy_dme`).** The cluster buffers and the gate inputs are merged pair by pair by greedy DME [@edahiro93]: in each round every subtree finds its partner of least merge wire (detour included; ties by node ID) through an R-tree over the regions, and all mutually nearest pairs merge in parallel. Before a merge, the faster side gets delay buffers while it is behind the slower side by at least half a buffer stage; when the merged stage would break a limit for the strongest cell, each side without a buffer gets one (buffering per merge, both sides at once as in level-balanced buffering [@chen96]).

**Decision: `level_cluster` is the default builder.** The D3 experiment on the corpus Ibex below (the sky130 part; the ISPD part waits for the contest data): `greedy_dme` left 206 ps of skew under the external timer, `level_cluster` 88 ps, at a lower latency. The cause is the wire of a 130 nm clock layer: 100 um of it adds well under a picosecond, so the tapping point of a merge cannot balance two subtrees whose buffer delays differ by tens of picoseconds, and buffers added per merge at different depths leave exactly such differences; levels give every sink the same number of buffers and balance the delays of a level by the cell choice. DME keeps its role inside each cluster, where it gives the least wire for zero skew under Elmore. Revisit when: the ISPD part of the experiment, a wire with more resistance per delay, or `greedy_dme` with level-balanced buffering favours the merge builder.

**Decision: zero skew per group.** Zero skew within one group per clock is the default target [@chao92]; a bounded skew is `cts.skew_target_ps` [@huang95; @cong98]. Revisit when: a measured trade-off of wire and power against slack favours a bound.

**Decision: existing clock buffers are rebuilt.** Buffers and inverters on clock nets are removed and rebuilt; gates and user-instantiated cells stay. Revisit when: netlists arrive mostly with good trees, which `cts.adopt` already covers.

**Decision: one kept inverter stage per inverted group.** The builders insert buffers only, so a sink at an odd number of inverters from its root (negative-edge logic, DDR receivers) needs an inverter that stays. In each tree the topmost inverter with a leaf below it at an odd count from the driver that stays is kept (note `CTS0019`, `sc_ctree::kept_inverters`), and counting starts again at its output; an inverter whose leaves are all even goes, so pairs of inverters disappear. A kept inverter is a gate to the builders: its output starts a tree, built first, and the latency of that tree plus the delay of the inverter is the offset of the inverter input in the tree above, whose delay buffers and level balancing bring the two senses to one latency target. Nothing else is new: the trace, the offsets, the commit and the hook are those of a clock gate. The sweep is linear in the tree's nodes, one task per tree. A netlist where a kept inverter has leaves at both counts below it keeps a second inverter for the even ones, one stage more than moving them to the net above would need; the case is not in the corpus.

Published polarity work assigns the two senses to the buffers of an existing tree to oppose their switching currents [@samanta06]; here the netlist fixes the sense of each sink, so there is no assignment to make, and the method taken from that work is only that a tree can hold both senses in separate subtrees. OpenROAD treats an inverter as a non-register cell of the clock network, like a clock gate [@openroad-cts], and the same reading is used here. Revisit when: a netlist with many small inverted groups spends more on their separate trees than one inverted subtree over all of them would.

**Measured: an inverted group on the corpus serial link.** Input: `serial_link.default` (sky130 hd), clock `slink_rcv_clk` with 530 sinks of the true sense and 8 DDR registers behind one `clkinv_1`, on the OpenROAD-flow-scripts placement with repair (`bench cts-compare --no-refine`, 8 threads, load average 16 to 32). Both tools keep that inverter and build a tree below it. Under the external timer, rising edge at the pins:

| Figure | Ours | Reference |
|---|---|---|
| Inverted group latency (ns) | 0.837 to 0.839 | 0.754 to 0.757 |
| True group latency (ns) | 0.761 to 0.800 | 0.788 to 1.130 |
| Spread over both groups (ps) | 79 | 376 |
| Clock buffers and inverters, whole design | 331 | 456 |
| Clock wire, whole design (mm) | 28.9 | 29.7 |

On our own placement (`bench corpus pnr`, our timer on Steiner wires) the true group has 536 to 562 ps and the inverted group 647 to 660 ps: the inverter input joins the tree above at the level nearest its offset, so the two groups can differ by up to half a buffer stage.

**Decision: no clock tree is a result, not an error.** A design with no register or latch clock pin and no clock that reaches a sink, such as a combinational design timed against a virtual clock, has nothing to build: `cts.check` and `cts.build` give the note `CTS0018`, the build records an empty list of trees and `cts.report` gives that empty list with the note `CTR0306`. With registers, the same constraints stay the errors `CTR0004` and `CTS0012`: there the constraints are wrong. No knob decides this; the design does. Revisit when: a design needs a tree for a clock with ports as its only sinks and no registers, which already builds, since its clock reaches a sink.

**Decision: no clustering or buffering code of the optimiser.** The optimiser's clustering (a Steiner order cut by stage estimates) and van Ginneken buffering serve data nets with required times; the clock builders need zero-skew subtrees and balanced levels. They share the edit API (`sc_opt::BufferPlan`, `apply`, `Names`) through `sc-app`. `sc-cts` cannot use `sc-opt` (same layer). The shared buffering crate the optimiser's buffering moves to must offer, for the builders to move onto it: the stage model of one buffer driving a set of sinks at a given input slew (delay, output slew, load) and of any cell's arc, the buffer cell record with its limits and pin offsets, and the cell list check; the builders keep their own `DelayModel` until then. Revisit when: that crate exists.

**Decision: an R-tree for the partner search, own merging regions.** The partner search of the greedy builder is a box query in `(u, v)` on `rstar` 0.13.0 (MIT or Apache-2.0, the routing choice): a box of half side `R` holds every region within rectilinear distance `R`, and a second query with `R` set to the best merge cost finds every cheaper partner. A nearest-neighbour query of `rstar` takes a point and a Euclidean bound, which does not fit a region-to-region rectilinear distance. No maintained Rust crate implements DME, its merging regions or clock clustering.

**Measured: the D3 experiment and the reference tree on the corpus Ibex.** Input: `ibex.minimal` (sky130 hd, 2 007 edge-triggered register clock pins behind one integrated clock gate, plus 4 on the clock port), placed by OpenROAD-flow-scripts with repair (`bench ref-pnr`), constraints of the corpus with the clock at 1000 ns; both trees on that placement with `clkbuf_4`, `clkbuf_8` and `clkbuf_16` (`bench cts-compare`, 8 threads, load average 12). Our knobs: `cts.max_slew_ps` 400, the other defaults. The reference: `clock_tree_synthesis -sink_clustering_enable -repair_clock_nets` and `detailed_placement`. Both timed by OpenSTA inside OpenROAD in propagated mode on its placement parasitics with the platform's `setRC.tcl`.

| Figure | `level_cluster` | `greedy_dme` | Reference |
|---|---|---|---|
| Latency, rising edge (ns) | 1.529 to 1.617, median 1.581 | 1.797 to 2.002, median 1.887 | 1.301 to 1.438, median 1.392 |
| Global skew, rising / falling edge (ps) | 88 / 242 | 206 / 396 | 138 / 318 |
| Clock buffers and inverters | 353 | 366 | 441 |
| Their area (um^2) | 4 108 | 3 074 | 8 291 |
| Clock wire, Steiner trees over each net (mm) | 28.2 | 28.4 | 28.1 |
| Legal by both checkers | yes | yes | yes |
| Run time of the tree, wall / CPU (s) | 0.31 / 0.25 | 0.0 / 0.22 | 2.46 / 3.34 |
| Peak memory of the run (MiB) | 126 (reading alone 122) | 125 (117) | 353 (157) |

The `greedy_dme` column is the same command with `--set cts.builder=greedy_dme`. The run time is the run with the tree less the run that only reads the inputs, both whole processes; below a second it is within the noise of the two runs. The worst skew of a timed register pair (`report_clock_skew`) is 1.32 ns for ours and 1.20 ns for the reference; both are the internal latch of the clock gate against the registers behind it. Sweep of `cts.max_slew_ps` with `level_cluster` on the same input (rising-edge latency and global skew): 200 ps 1.715 to 1.914 ns and 199 ps, 300 ps 1.715 to 1.881 ns and 166 ps, 400 ps 1.529 to 1.617 ns and 88 ps, 600 ps and 800 ps 1.586 to 1.721 ns and 135 ps (the clusters are bounded by size and diameter there). `cts.max_detour_um` 0 at 400 ps: 299 ps of skew; 150: 201 ps. The figures move by tens of picoseconds with small knob changes. The same trees after `cts.refine` are on [Refinement and useful skew](/design/cts/refinement-and-useful-skew/).

**Measured: clock buffers and slew limit on ASAP7.** Input: `ibex.minimal` (ASAP7 RVT TT, 2 051 clock sinks behind one integrated clock gate), placed by our flow (`bench corpus pnr`), clock at 1000 ps; `bench cts-compare --no-refine`, 8 threads, load average about 100. The library does not name its clock cells: no Liberty clock attribute in the INVBUF file, no cell name with `CLKBUF`, LEF `USE CLOCK` only on the clock pins of flops, latches, clock gates and scan flops. The reference platform sets no `CTS_BUF_LIST`, so the reference tool infers buffers from names. Its log lists `BUFx16f` and `BUFx24` for its tree. A name match is no evidence that a buffer suits a clock, so `cts_cells` is our choice from the Liberty and this measurement. The reference flow's dont-use patterns are `*x1p*_ASAP7*`, `*xp*_ASAP7*`, `SDF*` and `ICG*`; the first two remove the `HB*` delay cells and the fractional `BUF` cells, and the kit keeps `ICG*` for synthesis, which does not touch a buffer list.

From the Liberty, at 20 ps input slew and the same table index of the load, in ps (rise minus fall):

| Cell | Input (fF) | Area (um^2) | Delay difference | Transition difference |
|---|---|---|---|---|
| `BUFx2` | 0.53 | 0.073 | 1.2 | 11.3 |
| `BUFx3` | 0.63 | 0.087 | 0.3 | 7.5 |
| `BUFx4` | 0.54 | 0.102 | -0.1 | 10.8 |
| `BUFx6f` | 1.20 | 0.146 | 0.4 | 7.3 |
| `BUFx8` | 0.85 | 0.175 | 0.3 | 11.5 |
| `BUFx12` | 1.20 | 0.233 | -1.1 | 6.6 |
| `BUFx12f` | 2.34 | 0.262 | 0.7 | 8.0 |
| `BUFx16f` | 2.34 | 0.321 | 1.5 | 11.1 |
| `BUFx24` | 2.35 | 0.437 | 2.0 | 14.5 |

`BUFx3`, `BUFx6f` and `BUFx12` have the smallest transition difference across the range of drive, so they are the balanced set. The `CKINVDCx*` inverters are the only cells named for the clock, and they pass the dont-use patterns, but they are less balanced (delay difference 3.7 to 7.5 ps, transition difference 8.9 to 19.1 ps) with 3.7 to 11.9 fF of input. `cts.build` refuses inverters, so they do not matter today, and these numbers give no reason to change that for this kit.

Sets at a 60 ps limit, and the `BUFx16f`, `BUFx24` pair of the reference tool at 100 ps; latency and rising / falling global skew by OpenSTA, no `CTS0011` on any row:

| Cells | Latency (ps) | Skew (ps) | Buffers | Area (um^2) |
|---|---|---|---|---|
| `BUFx2`, `x4`, `x8` | 190 to 247 | 56.6 / 46.9 | 87 | 14.0 |
| `BUFx4`, `x8`, `x12` | 205 to 250 | 45.0 / 32.5 | 83 | 17.7 |
| `BUFx3`, `x6f`, `x12` | 191 to 232 | 41.4 / 32.8 | 85 | 17.6 |
| `BUFx6f`, `x12f`, `x24` | 162 to 208 | 45.8 / 38.2 | 85 | 21.8 |
| All 12 `BUF` cells outside dont-use | 177 to 225 | 48.0 / 38.9 | 86 | 23.1 |
| `BUFx16f`, `x24` (100 ps) | 158 to 204 | 46.2 / 36.6 | 79 | 25.7 |

Sweep of `cts.max_slew_ps` with `BUFx3`, `x6f`, `x12`:

| Limit (ps) | Latency (ps) | Skew (ps) | Sink slew (ps) | Buffers | `CTS0011` |
|---|---|---|---|---|---|
| 25 | 257 to 316 | 58.9 / 58.9 | 22.9 | 195 | 1 (worst 71.1 ps) |
| 40 | 189 to 229 | 40.4 / 33.2 | 29.7 | 93 | 0 |
| 60 | 191 to 232 | 41.4 / 32.8 | 40.0 | 85 | 0 |
| 80 | 176 to 212 | 36.1 / 28.1 | 40.0 | 82 | 0 |
| 100 | 176 to 211 | 35.0 / 21.4 | 41.2 | 81 | 0 |
| 140 | 191 to 238 | 46.8 / 35.4 | 40.4 | 81 | 0 |

The kit takes `BUFx3`, `BUFx6f` and `BUFx12` with 100 ps. The Liberty `max_transition` is 320 ps, so it does not bind. On the same placement the reference tree has latency 182 to 196 ps, skew 14.5 / 17.8 ps, sink slew 17.3 ps, 203 buffers, 63.0 um^2 and 2 874 um of clock wire, against 81 buffers, 16.6 um^2 and 2 487 um for ours: ours has about 2.4 times the skew at a quarter of the area. The differences between sets are of the same size as the knob noise above, and this is one design, so a measurement on more designs or a change to the builder could change the choice.

**Measured: threads.** The same input at 1 and 8 threads, twice each, back to back, load average 5.4 to 5.6: the same trees (353 buffers, 28 247 um of wire, identical checkpoints in the property test); the run with the tree took 0.83 and 0.84 s wall at 1 thread, 0.62 and 0.92 s at 8, against 0.41 and 0.92 s for reading alone: the build is below the noise of a whole run on this design. Peak memory 126 to 130 MiB at 1 thread, 128 to 164 MiB at 8.

## Determinism and parallelism

- **Integer geometry.** Merging regions are rectangles in `(u, v)` with integer coordinates; distances are exact. Delays are `f64` computed in a fixed order; lengths are whole database units.
- **Order.** Trees are built level by level, the trees below gates first; the trees of one level in parallel (`sc_kernel::try_map`), committed in record order. Inside a tree: the parts of one bisection wave in parallel, kept in bisection order; in the greedy builder, the partners of one round in parallel, the merges of one round in parallel, new nodes appended in pair order, ties by node ID. The R-tree of a round is built serially from the active nodes, `O(m log m)`, small against the queries and merges of the round. The result is the same at any thread count (`the_tree_is_the_same_at_any_thread_count`, `build_is_the_same_at_1_2_and_8_threads`).
- **No random numbers** in the builders.
- **Work units**: one per merge. Cancellation between rounds and levels; a cancelled command commits nothing.

## Budgets

Two reference designs give the sizes: design S (sky130, 5 million instances, 0.5 million sinks) and design A (10 million nets, 2 million sinks). The bounds of the table are targets; the arena node is 96 bytes as built.

| Data | Bound | S | A |
|---|---|---|---|
| Sinks of a tree as the builder reads them | 32 bytes per sink | 16 MB | 64 MB |
| Tree nodes during the build | 96 bytes per node, about 2 nodes per sink | 96 MB | 384 MB |
| Nearest-neighbour index of a round | at most 64 bytes per active node | 32 MB | 128 MB |
| `ctree` extension | at most 32 bytes per node plus planned wires | 40 MB | 160 MB |

The trees of a level are built at once, each with arrays sized by its own sinks, so the peak beyond the database and timer is the threads times the largest tree, plus the built trees kept for the commit. At 16 threads the time targets are: `cts.estimate` under 10 s on design S; `cts.build` without legalisation and the first timer update under 60 s on S and 4 min on A.

## Knobs

| Knob | Default | Source |
|---|---|---|
| `cts.cells` | none; an empty list is an error | flow files for sky130 |
| `cts.max_slew_ps` | unset: the Liberty `max_transition` of the cells; the kit data sets 400 on sky130 and 100 on ASAP7 | [@liberty-rm], measured above |
| `cts.limit_share` | 0.9 | proposed |
| `cts.skew_target_ps` | 0 | [@chao92] |
| `cts.max_detour_um` | 50 | proposed; measured above against 0 and 150 |
| `cts.cluster.size`, `cts.cluster.diameter_um` | 32, 60 | proposed |
| `cts.builder` | `level_cluster`; `greedy_dme` | measured above |
| `wire.clock_*`, `wire.clock_layer_range` | the timer's | [timing correlation](/design/timing/timing-correlation/) |
