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
  emb --> com["Commit, clock cells on their points, logic gives way, trace again"]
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
| Node columns | Per node: flags (role `root`, `buffer`, `inverter`, `gate`, `sink`, `steiner`; the stage of a repeater; port; owned), the object (a pin, a port, or none for a Steiner point), the net it drives, the parent, the embedding point in DBU, the routing rule ID of the wire to its parent (0 is the default rule) and the detour of that wire |
| User data | Skew groups, balance points and exceptions, by flat pin name |

- **One tree per root.** A tree starts at a clock source or at the output of a gate of the tree above and follows nets through buffers and inverters. Every other load ends it: a register clock pin, a data pin or an output port is a sink; a clock gate, a plain gate, or a repeater whose output is the source of another clock is a gate. A gate's output roots a tree below, which names the gate as its parent gate. Small trees keep the work of an edit small.
- **Layout.** Nodes are columns (struct of arrays) in breadth-first order from the root, the children of a node sorted by object (pins by ID, then ports by ID, then Steiner points by place). The children of a node are then one contiguous range, no node owns an allocation of its own, and the bytes are canonical: the loader rebuilds each tree in this order and refuses stored bytes that differ. The planned topology of a net is the set of edges from its driver node to its children, through Steiner points; the planned wire of an edge is the rectilinear distance between the two points plus the detour.
- **Lookups.** The record carries an index, built with it: object to node and net to its driver node, sorted, so a lookup by pin, port, cell (through the cell's own pin list) or net is a binary search. Readers use `ClockTreeRecord` and `Tree` only and never reach into the columns.
- **Memory.** 27 bytes of columns and 4 bytes of child offset per node, 16 bytes of the object index per node, 12 bytes of the net index per driver: about 47 bytes per node, above the 32-byte target of the budget table; the index buys the lookups without scans. Trees are shared (`Arc`), so a change replaces only the trees it touches.
- **Rows and compaction.** Nodes name pins, ports and nets by row. Compaction renumbers them (`Extension::remap`); a row it dropped drops the trees with `CTR0103`.

- **Stages.** A repeater made by `cts.build` carries what the builder made it for: a stage of the clustering (`cluster`), a repeater of a line or gathering level (`line`), a delay stage (`delay`), a stage of the final balance (`tune`) or the buffer of the root pin (`root`). The stage stays through resizes and moves (the trace keeps it by object) and is unknown for adopted repeaters and repeaters that refinement adds. `cts.report` splits the latency of the latest sink of each clock by these stages, and by `gate` and `port`, and counts the cells and area of each.

**Made by** `cts.build`, or **derived** by `cts.adopt` from a tree already in the netlist: the clocks come from the timer's resolution of the constraints, each source becomes a root, and the trees of one level (the sources, then the gates the level before found) are traced in parallel, one task per tree. Repeaters are marked as owned. The embedding point of a cell node is the centre of its pin shapes at the placed cell, of a port the centre of its first I/O pin.

**Kept alive by transaction hooks.** `Txn::commit` calls the hook of every extension that the transaction did not set itself (`Extension::absorb`), before it publishes, so readers never see a record that does not match its design; the replacement is an operation of the group, so undo and redo restore it. The `ctree` hook finds the trees an edit touches from the operations of the commit by the index (a pin connected to or from a net a tree drives, a pin, cell or port of a node resized, moved or deleted, a net of a tree tied or deleted) and traces each again, in parallel, with the pins of each net taken from the record and the connections of the commit, not from a pass over the design. It absorbs resizes (a buffer that becomes an inverter changes role), repeaters added or taken out, moves of every node and sinks that come or go, and keeps the rule, detour and owned flag of every node that stays. An edit of the I/O pins of a port node (shaped, placed or deleted) touches its tree, since a port node sits at its first live I/O pin; a new I/O pin is unplaced at the origin, where a port without pins sits, so adding one moves nothing. A tree traced again has no Steiner points: the planned topology of its nets is the star from each driver. An edit it cannot express drops the trees, keeps the user data and gives the note `CTR0101` naming the cell: a gate that comes or goes (a cell that is not a buffer or inverter put on or taken off a clock net), a root that stops driving its net, a buffer loop (a trace that reaches a net twice) or trees that meet. A design without a library set, a kernel limit and a trace that gives no tree drop the trees with their own codes (`CTR0104` to `CTR0106`). `place.global`, `place.detailed` and `place.legalize scope = all` drop the trees with `CTR0102`; `place.legalize scope = illegal` keeps them, its moves absorbed by the hook. The runner of a step reports the note of a record that the step dropped.

**Read by** `cts.remove` (the owned repeaters go, their nets are deleted with their route segments and vias, since wires of a net that no longer exists mean nothing and a deleted net may carry no routing; the routing of the nets that stay is kept; every pin behind them goes to the net of the nearest driver that stays; a pin behind an odd number of removed inverters is refused with `CTR0202`), `cts.report` (levels, sinks, gates, repeaters, nets and planned wire per tree), optimisation (roles, so sizing and buffering treat clock cells by their own rules), the timer (planned topology of clock nets), routing (guides and routing rules) and the GUI.

**Decision: store the tree.** Evidence: removal, optimisation, routing, the GUI and the timer's wire model all need roles and the planned topology, and the hooks let other steps edit the tree without losing it. Revisit when: deriving the record on demand costs less than keeping it.

**Decision: a crate of its own at L2, own storage.** The record is read by crates of L3 that may not depend on each other, so it sits below them. No maintained Rust crate stores a rooted tree as breadth-first columns with canonical bytes: a general graph crate such as `petgraph` keeps per-node edge lists (an allocation per node), has no canonical order and no checkpoint form, and the record needs neither its algorithms nor its generality. Revisit when: a reader needs graph algorithms on the tree that a maintained crate gives.

**Measured: adoption of a tree built elsewhere.** Input: the corpus Ibex (`ibex.minimal`, sky130 hd, 20 980 cells, 2 008 clock sinks behind one integrated clock gate), placed by OpenROAD-flow-scripts without repair (`bench corpus pnr --flow orfs --from placement --from-dir DIR --to placement --no-repair`), then `clock_tree_synthesis -sink_clustering_enable -repair_clock_nets` with `clkbuf_4`, `clkbuf_8` and `clkbuf_16` and `detailed_placement` in the OpenROAD of `nix develop .#ref`, written as DEF and read with `io.read_placed_def`.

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
- **Wire.** The unit RC of the clock nets is the timer's: the explicit `wire.clock_*` pair, else the mean over `wire.clock_layer_range`, else the rates per um of the signal estimate (no via stack). A resistance or capacitance of 0 is `CTS0014`.
- **Characterisation.** At command start, each cell's delay and output slew are straight lines in its load, fitted by least squares to eight lumped loads from an eighth of its capacitance limit to all of it, through the timer's stage estimate on the Liberty tables. The input slew of each point is the cell's own output slew at that load, a fixed point of four rounds from half the slew limit: the slew along a path of like stages. A first version took the slew limit itself as input slew and over-estimated the delay of lightly loaded stages by about 70 ps against the external timer (107 ps per stage of a delay chain against 177 in the model), which unbalanced the trees that delay chains feed. The note `CTS0010` gives the fitted lines. The slew at a sink adds `ln((1 - p_lo) / (1 - p_hi))` times the Elmore delay of the wire to the driver slew, the one-pole response between the slew thresholds of the library [@elmore48]. Wire-segment tables over wire length [@chen96; @han20] are not built: the wire of a clock stage enters as Elmore delay and capacitance.
- **Stage model.** The builders load a stage with its pins and the rectilinear Steiner tree of them from the buffer (FLUTE [@flute08] with the timer's `timing.pd_degree` and `timing.pd_alpha`), the wire the timer and the router make of the net, and reads each cell from a table over input slew and load: the timer's lumped stage estimate at eight input slews from 1/80 to 1.5 times the slew limit and at loads from 1 fF doubling to the capacitance limit, read linearly inside and beyond the axes as the timer reads a Liberty table [@liberty-ug1, p. 244]. The builders read the tables at half the slew limit, since the stage above a node is built after it. A built tree is timed as the timer times it (below, "Decision: a built tree is timed as the timer times it").
  - Measured on ibex.full (sky130, the `cts_check` checkpoint of the corpus run, 1,262 gates, `cts.build` alone): per stage of the parent tree the dump of the model against the timer (propagated clocks, Steiner wires) shows the planned load of the 128 stages above 100 fF at 27,058 fF against 14,799 fF of Steiner wire and pins; 8,680 fF of the difference are detours and 3,579 fF the DME topology. Neither is built, so those stages are 100 to 180 ps faster than the model, and the gates with the fewest stages above them (the gates of the large subtrees) arrive late against those with many. The arrival at the gate inputs, timer less model, is -556 ps at the median and 331 ps from the 5th to the 95th percentile with `planned`, -96 ps and 258 ps with `built`.
  - End figures: below, with the cell choice and the placement of the buffers.

**Measured: stage model, cell choice and placement of the buffers.** The rows name the load (planned wire or Steiner wire), the cells a delay aims at (all, or the useful ones) and the placement (nearest free sites, or the window). Input: ibex.full (sky130, the `cts_check` checkpoint of the corpus run with the array marks on and 1,262 clock gates; `cts.cells` clkbuf_4, 8 and 16, `cts.max_slew_ps` 400, `timing.delay_calc` correlate), `cts.build` and `cts.refine`, then `timing.set_io_latency` and `opt.repair_timing` in setup and hold mode with `legalize_changed` on propagated clocks and Steiner wires (8 threads, load average 10 to 60). Skew, tracking error, slew and buffer area are those of `cts.refine`, the subtree spread the 5th to 95th percentile of the middle latency of the 1,263 trees, setup the worst slack after its repair and hold the worst hold slack after its repair; HPWL is that of `place.check` after the tree (9.81 m before it). The rows: the planned load or the Steiner load with the tables; all cells that keep the limits or the useful cells only; the buffers on the nearest free sites or with the cells around them.

| Load | Cells | Placement | Skew (ps) | Tracking (ps) | Spread (ps) | Slew (ps) | Setup (ps) | Hold (ps) | Buffers | Area (um^2) | Buffer move, median and largest (um) |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| planned | all | free sites | 1,145 | 580 | 610 | 430 | +109 | +7 | 31,672 | 374,688 | 16, 603 |
| Steiner | all | free sites | 1,432 | 728 | 917 | 720 | +28 | +12 | 30,106 | 443,555 | 174, 756 |
| planned | all | window | 834 | 491 | 553 | 449 | +9 | +79 | 31,672 | 258,330 | 5, 342 |
| Steiner | all | window | 842 | 435 | 564 | 436 | +14 | +27 | 30,106 | 254,996 | 6, 426 |
| planned | useful | window | 647 | 443 | 417 | 359 | +62 | +78 | 31,426 | 257,702 | 3, 123 |
| Steiner | useful | window | 550 | 317 | 380 | 364 | +41 | +102 | 29,892 | 248,618 | 2.5, 90 |

With all cells, 15,000 of the 31,000 buffers are clkbuf_16 and 6,600 of those are delay stages that drive one buffer input (2 fF): the cell closest to the delay target of a light stage is the slowest one there, and that is the widest. On the free sites clkbuf_16 (20 sites, 9.2 um) lands a median 380 to 430 um from its planned point, clkbuf_8 (11 sites) 10 um and clkbuf_4 (6 sites) 5 um: the rows have a tap cell every 14 um and the design half fills them, so a free gap of 20 sites is rare near a sink. The Steiner load makes this worse than the planned load because it is right about the wire that is built and wrong about where the buffers land. The useful cells take clkbuf_16 out of the delay stages, and the window gives every buffer a place near its point; with both the Steiner load wins on every figure but setup, which stays positive. HPWL after the tree is 11.44 m against 13.22 m for the first row (whose placement also has one violation left), since the buffers sit where their stages were planned. The CTS steps take 25 s wall and 115 s CPU against 26 s and 137 s (8 threads, load average 10 to 30). Skew between the subtrees of the gates (spread 380 ps) is still well above the skew inside them (51 ps at the median). Holding the cells of the trees (sinks and gates) in the window gives 698 ps of skew instead of 550: the flops that make room are what lets the buffers sit at their points.

The same steps on the second input: ibex.full from the corpus flow of main at `46ca43d275` with the array marks on (238 clock gates, 8,400 buffers), its `cts_check` checkpoint, the same knobs (load average 3 to 20):

| Load | Cells | Placement | Skew (ps) | Tracking (ps) | Spread (ps) | Slew (ps) | Setup (ps) | Hold (ps) | Buffers | Area (um^2) | Buffer move, median and largest (um) |
|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| planned | all | free sites | 373 | 208 | 266 | 349 | +83 | +220 | 8,398 | 68,312 | 4.8, 91 |
| Steiner | all | free sites | 498 | 364 | 339 | 351 | +44 | +102 | 7,865 | 63,577 | 4.4, 80 |
| planned | all | window | 426 | 245 | 288 | 358 | +68 | +229 | 8,398 | 66,733 | 1.8, 66 |
| Steiner | all | window | 491 | 349 | 372 | 361 | +8 | +125 | 7,865 | 62,867 | 1.7, 64 |
| planned | useful | window | 524 | 328 | 338 | 345 | +68 | +165 | 8,399 | 66,902 | 1.7, 66 |
| Steiner | useful | window | 458 | 305 | 309 | 350 | +9 | +185 | 7,847 | 63,244 | 1.5, 24 |

Here the buffers already land near their points on free sites (median 4.8 um), and every change of this section loses against the first row. A change of the inner balance moves the figures of `cts.refine` by 50 to 150 ps either way on these designs (a share of 0.5 or 0.6 for the delay stages of a level gives 574 and 458 ps of skew on this input, 806 and 670 ps on the first), so one design decides nothing.

**Decision: the Steiner load and the useful cells are the one path.** Together with the window placement, the delay stages at the gate inputs and the tuning below they win on all three inputs of "Measured: the one path" against the planned load, all cells and free sites; the placement of the clock cells is the one of "Decision: the clock cells keep their planned points and the logic gives way".

**Measured: the spread between the subtrees of the gates.** Input: the two checkpoints above, `cts.build` with the Steiner load, the useful cells and the window, then per tree with a parent gate: the arrival at the gate input under the model (`evaluate` of the tree above) and the timer (propagated clocks, Steiner wires, after the commit), the gate delay (the Liberty arc in the offset against the timer) and the median register latency of the tree below. Per subtree the timer's median register latency T is the model's M plus three errors: b the arrival at the gate input, c the gate delay, d the subtree below. The spread is the 5th to the 95th percentile over the subtrees; the share is the covariance of a term with T over the variance of T.

| Term | 1,262 gates: spread (ps) | share of the variance | 238 gates: spread (ps) | share |
|---|---:|---:|---:|---:|
| T, timer | 509 | 1.00 | 341 | 1.00 |
| M, model | 510 | 1.01 | 344 | 0.96 |
| b, arrival at the gate input | 133 | 0.01 | 68 | 0.05 |
| c, gate delay | 28 | 0.01 | 20 | 0.01 |
| d, subtree | 56 | -0.03 | 24 | -0.02 |

The error of the model is a near constant (-368 ps at the median, 42 ps standard deviation on the first input): the spread is in the model already, so the builder misses the offsets it is given. Offsets measured by the timer only change which gates join which level. In the tree above the gates, a level gathers every gate whose offset lies below its latest delay plus half the step of the level before, and the steps of the upper levels are 450 to 590 ps: on the first input one level takes 744 gates with offsets from 867 to 1,446 ps. Their clusters hold inputs up to a level apart, the delay stages of a level go to the nodes the clusters make, and no merge above makes up a stage between two inputs of one cluster.

Delay stages for the gate inputs against none, with the same steps as above (Steiner load, useful cells, window; base / with the gate stages; latency the largest after `cts.refine`; CTS wall and CPU time at 8 threads, load average 4 to 8):

| Input | Skew (ps) | Tracking (ps) | Spread (ps) | Slew (ps) | Setup (ps) | Hold (ps) | Buffers | Area (um^2) | Latency (ps) | CTS wall, CPU (s) |
|---|---|---|---|---|---|---|---|---|---|---|
| 1,262 gates | 550 / 555 | 317 / 293 | 380 / 243 | 364 / 356 | +41 / +43 | +102 / +119 | 29,892 / 30,967 | 248,618 / 257,053 | 3,128 / 3,635 | 16, 65 / 18, 77 |
| 238 gates | 458 / 301 | 305 / 168 | 309 / 159 | 350 / 353 | +9 / +1 | +185 / +181 | 7,847 / 8,003 | 63,244 / 65,368 | 3,163 / 3,461 | 9, 33 / 15, 57 |

Against the defaults (first rows of the two tables above) the four changes together give 555 against 1,145 ps of skew, 293 against 580 of tracking error and 243 against 610 of spread on the first input, and 301 against 373, 168 against 208 and 159 against 266 on the second; setup stays positive but drops from +109 to +43 and from +83 to +1 ps, since the latency grows by up to one level for the gate with the largest offset. With the planned load and free sites, the gate stages alone give on the first input 1,579 ps of skew, 806 of tracking and 854 of spread, with 587 ps of slew left over the limit (the stages of many gates in a few tens of micrometres land far from their points), and on the second 344, 249 and 180 against 373, 208 and 266. The spread between subtrees stays about five times the skew inside them (243 against 51 ps at the median, 159 against 34): what is left is the granularity of a stage, and the gate delay read at half the slew limit for a gate input that a delay stage drives at 40 ps.

**Decision: a gate input gets a delay stage of its own when it joins behind its level.** A gate waits for the first level that reaches its offset. One that joins a level behind its latest gets a delay stage (the weakest cell that drives a buffer input), so the gate sees the slew of a stage and the stage, a buffer of its own, takes the parts of a stage that balance its level (a smaller or larger cell, a stem); its offset is the one above the stage. A gate input that is the slowest branch joins bare (below). With the Steiner load, the useful cells and the window the gate stages lower the spread by 36 % and 49 % on the two inputs above; alone they break the slew limit.

**Decision: the slowest branch sets the latency and takes no delay.** Before a level is clustered its nodes are padded toward its latest arrival and never past it. A single node at the top that waits for a gate is padded toward the gate's offset, and the gate joins it bare on the next pass. What a padding falls short of (a delay stage of the weakest cell is about 190 ps on sky130, the stem of a stage gives tens of picoseconds) is left to the tuning, which judges the latest sink against the earliest register, and, below an early gate input, to the tree under the gate. The rule it replaces raised a level to where the stage of a gate input a part of a stage behind would end, and padded the single node at the top past the gate with a buffer of its own; the slowest branch then carried up to a stage of padding at each gate it passed, 258 to 468 ps on the critical branch of the three inputs of "Measured: the one path" (the padding on that branch above its unpadded latency was 877, 544 and 335 ps). The gate's delay in the offset is read at the slew of a delay stage; a gate input that a cluster drives sees up to the slew limit, and a later gate. The balance across gates (`cts/close.rs`, "one range per node" below) reads the gate and the tree below it at the slew the input has in the tree as it is (the Liberty arc at nine input slews), and gives a tree below an early gate input the difference as its need. Measured with the inputs of the one path (CTS only, `cts.refine` figures; skew / tracking worst / latency largest, in ps):

| Rule | A | B | C |
|---|---|---|---|
| Raise to the gate's stage (the rule before) | 763 / 433 / 4,235 | 280 / 180 / 3,631 | 90 / 47 / 2,000 |
| No raise, gates bare, the tuning judges against the earliest register | 553 / 311 / 3,913 | 408 / 222 / 3,181 | 125 / 70 / 1,868 |
| Every gate input with a stage of its own | 786 / 511 / 4,331 | 267 / 136 / 3,496 | 138 / 77 / 2,088 |
| A stage when behind, bare when slowest, balance at the slew of the input | 580 / 327 / 3,876 | 304 / 185 / 3,323 | 137 / 81 / 1,876 |

The last row is the rule. A bare gate input in a cluster of registers sees 150 to 350 ps of slew in the model and its gate is up to 150 ps later than its offset says, which the stage of its own avoids; a stage on the slowest branch costs its latency. A stem allowed to run past the node above (the tuning has the distance to it as its budget) gave C 150 ps of skew against 137, and more rounds of the tuning without a gain 156; neither is used. On B and C the skew is higher than before: the trees below the gates take a floor that the tuning reaches only within about 50 ps (a delay stage is too coarse, a stem is bounded by the distance to the node above), where the raise met it exactly at the cost of a stage. A delay element finer than a stage at a legal place, or a tuning that moves the stage above a point instead of adding one, would change it. A tuning that models the clock gate at the root of a tree below it (its delay and output slew by load from the Liberty tables, a stem away from the gate output loading the gate, one point under the gate per round) meets those floors within 5 ps on the model of C, against misses of up to 93 ps, but the timer gives the gate inputs of the tree above on B between 146 ps earlier and 49 ps later than the model (the stages of the strongest cell over long wire), and the trees below inherit it: after `cts.refine`, skew and worst tracking error A 279 / 153 to 267 / 150, B 294 / 166 to 312 / 169, C 113 / 67 to 114 / 90 ps. Taking the timer's latencies at the gate inputs as corrections and balancing again gave B 244 / 122 but A 421 / 271 and C 138 / 77. Neither is used; a stage model that matches the timer on those stages would change it.

**Measured: the one path.** Inputs: A, ibex.full with 1,262 clock gates (the `cts_check` checkpoint above); B, ibex.full with 238 gates (the second input above); C, ibex.minimal at 13 ns, whose tree holds one flop on the clock port next to 55 gated subtrees. `cts.cells` clkbuf_4, 8 and 16, `cts.max_slew_ps` 400, `timing.delay_calc` correlate, propagated clocks and Steiner wires; `cts.build`, `cts.refine`, `timing.set_io_latency`, `opt.repair_timing` in setup then hold mode with `legalize_changed`; 8 threads. Base: the planned load, all cells, free sites, no gate stages and no tuning (the first rows of the tables above). Skew and tracking error (the worst latency of a sink against the median of its tree) are those of `cts.refine`; setup and hold the worst slack before / after the repair.

| Input | Skew (ps) | Tracking (ps) | Setup (ps) | Hold (ps) | Latency (ps) | Buffers | Area (um^2) | Slew (ps) | CTS wall, CPU (s), load |
|---|---|---|---|---|---|---|---|---|---|
| A base | 1,144 | 580 | +109 / +109 | -56 / +7 | 3,855 | 31,672 | 374,688 | 430 | 25, 121, 16 |
| A | 763 | 433 | -216 / +2 | +17 / +17 | 4,235 | 28,908 | 237,818 | 387 | 46, 172, 10 |
| B base | 372 | 208 | -114 / +83 | +220 / +220 | 3,658 | 8,398 | 68,311 | 349 | 26, 89, 15 |
| B | 280 | 180 | -139 / +33 | +261 / +261 | 3,631 | 8,282 | 107,673 | 369 | 55, 156, 12 |
| C base | 240 | 122 | +381 / +381 | +63 / +63 | 2,055 | 1,102 | 9,807 | 325 | 0.9, 3.8, 8 |
| C | 90 | 47 | +268 / +268 | +153 / +153 | 2,000 | 478 | 6,464 | 360 | 2.7, 6.9, 23 |

The worst pair of sinks after `cts.refine`, split into terms that add up to its skew (the builder's view B, the Steiner load M1, the slew passed down M2, the legal places M3, the timer after the build T, the refinement R): A 763 = B +215, M1 +161, M2 -280, M3 +136, T +168 (clock gates +48), R +362, where the refinement lowered the skew from 801 ps and this pair is not the one it started from; B 280 = +557, -166, -254, +74, +67 (gates +50), 0; C 90 = -98, +20, +91, -4, -18, +99. Between the 5 % latest and the 5 % earliest sinks the legal places give A +167, B +3, C +2 ps and the timer against the model A +198 (gates +88), B +61 (gates +47), C -1 ps. Placement is a large term left on A (M2 to M3): a buffer that lands a few micrometres away changes its stage, and the subtrees below early gate inputs cannot reach their floor, since a gate input takes whole delay stages of 60 to 180 ps and the longest stem gives about 25 ps. Setup at the start is lower than the base because the base had useful skew by chance (on C the worst endpoint of the base is a gate enable captured a whole stage early); planned skew is not part of this build. On B the refinement keeps no pass, since none lowers the skew, so the area its sizing for area would take off stays. The result is the same at 1 and 8 threads (C: every node and sink latency equal).

**Decision: the leaf level follows the limits when the diameter leaves single sinks.** The leaf clusters are bounded by `cts.cluster.diameter_um`; where that leaves fewer than two sinks per cluster on average (flops of a gate spread wider than the diameter) the leaf level is clustered by the electrical limits alone. On C this takes the buffers from 1,165 to 475, the latency from 2,242 to 2,055 ps and the skew from 138 to 91 ps; the other inputs have no such gate.

**Decision: stacked stages stand a cell width apart.** Two cells cannot share a point, but a delay stage planned on its node, and the stages of a padding above one another, were planned with no wire between them; legalisation put them 3 to 9 um apart at the median and up to 250 um, and each stage gained the cell's delay per fF times that wire. The stages of a padding now stand side by side along the stem, each the width of its cell beyond the one it drives (away from the node, toward its parent, along x when the stem has no direction), and the links carry that wire in the plan; the evaluation loads a buffer that drives one leaf with at least its own width of wire, which also covers a delay stage on its node and a buffer on its sink. Measured with the inputs of the one path (CTS only, the worst pair after `cts.refine` split by view): the legalisation term (legal places against planned places) of the worst pair goes from +178 to +136 ps on A, +48 to +13 on B and +18 to -4 on C, the model skew of the build on A from 466 to 346 ps; skew A 790 to 763, B 300 to 312, C 96 to 90 ps, tracking A 403 to 433, B 152 to 157, C 49 to 47 ps, where the worst pair on B is the refinement's (+286 ps). A placement that keeps chained cells in their order, or a legaliser that moves a chain as one, would change it.

**Decision: the clock cells of sky130 are clkbuf_4, 8 and 16.** The library marks no cell for clock use, so the set is a choice of the kit (`bench/reference/synth.toml`). With the gates placed legally, stacked stages a cell width apart and the refinement by skew (CTS only, inputs of the one path): adding the delay buffers gives A 1,115 ps against 763 (worst pair: legal places +532 ps, timer against the model +373 ps; worst slew 758 ps, over the limit, so the refinement keeps nothing) and C 236 against 90; adding clkbuf_1 and clkbuf_2 alone gives A 1,511 (legal places +1,303 ps) and C 197. The weak cells still lose on their moves and on the slew at gate inputs. Measured with the inputs above (CTS only, skew of `cts.refine`, a planner that took any cell of the set for the stages of a padding): adding the delay buffers clkdlybuf4s15, s18, s25 and s50 (sizes 1 and 2) gives C 100 ps against 96, B 288 against 300, and A 1,460 against 774 (the worst skew on the planned places 288 ps, on the legal places 1,756 ps); adding clkbuf_1 and clkbuf_2 as well gives C 196 to 249 ps. clkbuf_1 and clkbuf_2 drive 8.3 and 4.1 ps per fF against 2.4 for clkbuf_4, so the few micrometres a legal place adds to a stage (median 3.5 um on C) and the slow slew at a gate input (gate delay error 26 ps standard deviation) outweigh their finer delay. With the builder of this page, which takes the first fitting cell for a driver, the delay buffers drive stages: A 1,045 ps of skew, 714 ps of slew and 6.0 ns of latency. The set changes when a placement keeps chains of small cells at their planned points.


- **Gates.** A gate input of a tree takes as offset the latest latency of the tree below it, which counts the gate's arc from that input as the driver of its root (below), at the slew a delay stage of the weakest cell gives the gate input. The builder plans the gate at that one slew, while the stage in front of a gate input reaches it at 0 to 800 ps: read from the tables at the assumed slew and a lumped load, the timer gave the gate 13 ps more at 0 to 99 ps of input slew, 71 ps more at 300 to 399 ps and 150 to 300 ps more above 400 ps (ibex.full, 1,262 gates). An offset that follows the slew at the gate input (the gate and the tree below read again at 100 ps more slew, the difference as ps per ps, in the evaluation and the tuning) was measured worse with the inputs of the one path (CTS only): skew A 763 to 855, B 312 to 305, C 90 to 108 ps, tracking A 433 to 475, C 47 to 61 ps; the builder plans the gate inputs at the one slew, and the tuning cannot make up the change with whole stages. The balance across gates after the build reads the gate and the tree below at the slew the input gets (above), where the trees below take the change as their floor.
- **Gate drive.** With the buffers at their planned points, each clock gate's output stage (the gate's arc at the slew the tree above gives its input, driving the Steiner tree of its loads at their places) is timed as the model of the build times a stage; a gate the model cannot name takes the timer's lumped estimate (the pins with the clock wire of a star from the gate, at the transition limit of its input). A gate whose stage breaks `cts.limit_share` of the slew limit takes the smallest cell that can stand for it (the same pins, functions and sequential behaviour; `CTS0022`), the rule the builder applies to its own buffers [@tellez97]; when none keeps the limit, the cell with the least slew, and the warning `CTS0023`. The cell the build chose for the gate to drive its tree with no root buffer (below) is where the search starts. The offset of the gate input in the tree above keeps the delay of the cell before a change of this rule.

**Decision: a built tree is timed as the timer times it.** The figures of a built tree (the latencies the tuning balances, the offsets of the gate inputs, the balance across gates and the drive of the gates) time each stage with the one stage calculation of the timer (`Timer::stage_calc_on` on the clock wire, `StageCalc::arc_stage_detail` of `sc-timing`), the rule every caller of a stage uses: the Steiner tree of the stage's pins on the clock wire, the pi model and the effective capacitance of the driver [@dmp96], the waveform at each sink with the driver's resistance at the thresholds of the sink pin, the capacitance of each pin per edge, and rise and fall apart, each from the slew its edge has at the driver's input, passed down the tree stage by stage. A buffer drives from its output pin with its input pin at the planned point. The root of a tree below a gate is driven by the gate's arc from its input, so the gate's delay at the load of the root and at the slew the tree above gives the input counts in the latencies of the tree below; a clock source is an ideal driver with the slew of the source (`StageCalc::ideal_stage_detail`, the timer's rule for a port without a driving cell). The builders still choose cells and plan from the tables. The stages of one depth of a tree are timed in parallel; after the commit the buffers and the sinks the placement moved take their legal places in the figures. On the generated stage nets of `sc_testdata::stage_nets` a stage timed from the slews of the timer at the driver input equals the timer on every term and edge, for every kind of driver but a port with a driving cell (`stage_nets.rs`).

Measured with the clock-tree column of the stage bench (`cargo xtask bench timing-correlate --stages --clock-tree`, [Timing correlation](/design/timing/timing-correlation/)) on the design after `cts.build`, against the timer (propagated clocks, Steiner wires): per stage from the timer's slews at the driver input, the driver delay and slew, the wire delay and slew at each sink and the path to the latest sink; per register, its latency chained from the root with the model's own slews, both edges. Inputs as in "Measured: the one path" (ibex.full with 1,262 and 238 gates, ibex.minimal); |error| in ps, 95th percentile / largest.

| Input | Stages | Stage path, buffers | Stage path, gates | Registers | Register latency |
|---|---|---|---|---|---|
| ibex.full, 1,262 gates | 27,921 | 0 / 0 | 0 / 0 | 63,440 | 0 / 0 |
| ibex.full, 238 gates | 8,292 | 0 / 0 | 0 / 0 | 63,440 | 0 / 0 |
| ibex.minimal | 472 | 0 / 0 | 0 / 0 | 1,967 | 0 / 0 |

Every term is 0 to the last printed digit: the model is the timer's stage calculation, so the column checks that `cts.build` calls it with the pins, the slews and the drivers the timer sees. The same column with the signal wire in place of the clock wire is off by 26 ps per stage and 116 ps per register at the 95th percentile on ibex.minimal. The model this one replaced (tables at a lumped load, the Elmore delay of the planned wire, one edge, the gate from its table at the assumed input slew) was off by 39 / 148 ps per buffer on the falling edge, 70 / 79 ps per gate and 455 / 566 ps per register on ibex.full with 1,262 gates, read from the figures of the build on the same trees. The figures of the build itself read the planned places of the clock cells until the commit and their legal places after it; the output pin of a buffer in a flipped row is taken unflipped.

With the model, after `cts.refine` and the timing repair (8 threads; latency smallest, median, largest; skew; tracking error worst, 95th percentile; setup and hold worst slack after the repair), the rules before / with this decision:

| Input | Latency (ps) | Skew (ps) | Tracking (ps) | Setup (ps) | Hold (ps) | Buffers | Area (um^2) |
|---|---|---|---|---|---|---|---|
| ibex.full, 1,262 gates | 3,324, 3,451, 3,603 / 2,984, 3,110, 3,252 | 279 / 268 | 153, 85 / 142, 82 | +1 / +11 | +89 / +179 | 26,314 / 26,658 | 236,382 / 238,302 |
| ibex.full, 238 gates | 2,826, 2,954, 3,120 / 2,941, 3,037, 3,175 | 294 / 233 | 166, 92 / 137, 82 | +12 / +64 | +254 / +278 | 7,806 / 8,053 | 63,256 / 105,460 |
| ibex.minimal | 1,694, 1,761, 1,807 / 1,660, 1,777, 1,815 | 113 / 155 | 67, 60 / 117, 76 | +275 / +222 | +147 / +151 | 408 / 415 | 5,291 / 4,134 |

On ibex.minimal the skew and the tracking error rise: the model gives the timer's 152 ps of spread after the balance across gates, the spread the old model hid. Its tree holds one register on the clock port next to 55 gated trees; the trees below early gate inputs reach their floors (`sc_cts::tune_to`) only within a delay stage (40 to 120 ps short, or 10 to 30 ps past), and the registers of the gated tree at the top stay 50 to 120 ps early, where no padding short of a delay stage exists. Tried on the timer's model and not kept, since none wins on all three inputs (CTS and `cts.refine`; skew / tracking worst, ps):

| Variant | ibex.full, 1,262 gates | ibex.full, 238 gates | ibex.minimal |
|---|---|---|---|
| The decision | 268 / 141 | 233 / 137 | 155 / 117 |
| The padding counts the change of the driver's delay with its load (buffer or gate) and a point under a gate root takes a stem away from the root pin, one per round | 319 / 186 | 244 / 138 | 113 / 74 |
| The same without the stem under the root | 309 / 167 | 231 / 121 | 136 / 94 |
| The driver's change counted for a gate root only | 297 / 182 | 234 / 136 | 155 / 95 |
| A last pass from the root trees down that pads every tree to the latest register of the clock on the timed latencies | | | 165 / 110 |

A fine balance that can make up part of a stage under a gate (a smaller gate or buffer cell, the wire a gate drives, counted on this model) and wins on all three inputs would change it; so would a builder that plans the gate inputs at the slews they get. The figures cost about 1.7x the CTS time of the old model (ibex.full with 1,262 gates: 65 s wall, 306 s CPU at 8 threads, 155 s at one thread, load 13 to 14; the trees are the same at 1 and 8 threads).

**Decision: a clock gate drives the tree below it with no root buffer where it can.** After the tree below a gate is built, the buffer at the gate's output is taken out where the gate, or a stronger cell that can stand for it (the same pins, functions and sequential behaviour; the smallest that fits, never the strongest), drives the top of the tree within `cts.limit_share` of the slew and capacitance limits (every stage leaf below too, since the gate's output slew passes down the wire), and the sinks below then get less latency than with the buffer: the gate's arc from the Liberty tables at the load of the root stage, against the gate driving one buffer input and that buffer's stage. The offset of the gate input in the tree above is the gate at that load and cell, and the gate input's load is the pin of that cell. Only a clock gate: a kept inverter is read on one edge, and its other edge at the load of the tree is missed (the test of an inverted tree gave 107 ps between its edges). The gate takes the cell at the commit (`CTS0030`) and the site nearest its point, the cells around it giving way (`CTS0028`). The strongest cell stays in reserve for the legal places, where the gate's stage is estimated again (`CTS0022`): taking it in the build left gates above the limit there (`CTS0023`) and moved wide gates up to 196 um on A. A stem toward the root shortens the gate's wire and changes its delay (a delay stage moved up to the gate's output pin made the gate 200 ps faster than its offset on C); the buffer the gate drives alone takes its stem away from the gate instead (next decision). Measured with the inputs of the one path on top of the rule of the slowest branch, before the reserve (CTS only, `cts.refine` figures; skew / tracking worst / latency largest, area in um^2): A 580 / 327 / 3,876, 222,034 to 492 / 259 / 3,652, 214,245 (740 gates took a stronger cell); B 304 / 185 / 3,323, 65,085 to 316 / 158 / 3,146, 62,431; C 137 / 81 / 1,876, 6,116 to 154 / 103 / 1,752, 5,346. With the reserve (and the line of the next decision) 184, 139 and 22 gates take a stronger cell, the largest move of a gate is 27 um, no gate breaks the limit, and A gives 553 / 278 / 3,886, B 297 / 171 / 3,154, C 143 / 76 / 1,833. A gate placement that keeps a wide gate near its place would change it.

**Decision: the buffer a clock gate drives alone stands on a free site, and its stem is the gate's net.** The tree below a gate with a root buffer (or one buffer under the gate) is timed from the gate input: the gate's arc, the gate's output net to that buffer, and the buffer. The buffer is planned on the free site nearest its point (`sc_place::FreeSites`: the row segments less fixed objects, blockages, multi-row objects and the clock gates, the obstacles of the placement of the clock cells), its delay and the gate's are computed from that site, and the commit places it there among the obstacles (the scope `Over` keeps it), so legalisation leaves it where it was timed; the sites are taken tree by tree in record order (a serial pass, one search per gate), so two such buffers never share one. The tuning pads that buffer by its stem: it moves away from the gate toward its children, each length on a free site and timed there, and the gate drives the longer wire (0.8 to 1.2 ps/um for `dlclkp_2` against 0.16 to 0.26 ps/um for `clkbuf_16`, so the gate's net is the continuous knob and the buffer's own net, which gets shorter, costs little); the length is found by bisection, aims at the target of the latest sink below it with no overshoot, and is bounded by the share of the slew limit in the gate's stage, judged as the commit judges it (the worst slew of the stage, with the gate's input at the share of the limit), so the reach is that of the gate that drives it; a site of the reservation that would break it is passed by for the nearest free site back toward the gate. A stage that breaks the share at the commit takes a stronger gate cell, which the tree is not timed with: one such gate on A, its stem 2 um longer than planned once its site was taken, made its tree 126 ps earlier than the model and set the worst tracking error (168.5 ps). Delay a stem cannot give passes to the points below it. Under a root that drives several points there is no stem: the net is shared, so a stem of one point moves the others. This follows the stems of Chen and Wong and of Ewetz and Koh (wire under a driver that only that branch owns, the feasible place of the buffer grown by it, earlier buffers obstacles) [@chen96, pp. 231 to 233; @ewetz18]. Measured with `bench cts-attr` (a command that is gone; last present at commit `0981630cd9`) (8 threads; the gated columns are the floors of the balance across gates, the mean shift of the sinks of a gated tree from the planned to the legal places from the clock source with its own part in brackets, and the model skew after the balance, at the legal places and with every floor met) on A (`ibex.full`, older netlist, 1,262 gates), B (`ibex.full`, current netlist, 238 gates) and C (`ibex.minimal`):

| Input | Floor miss, mean of abs (ps) | Floors missed by over 10 ps | Snap shift (ps) | Model skew balanced / legal / floors met (ps) | Skew, tracking worst, latency largest after `cts.refine` (ps) | Setup / hold after repair (ps) |
|---|---|---|---|---|---|---|
| A, before | 31.2 | 958 of 1,260 | +16.9 (+12.8) | 228.0 / 271.7 / 267.3 | 271.7, 144.1, 3,252 | +45.1 / +192.7 |
| A | 3.5 | 56 of 1,260 | +5.2 (+2.8) | 152.1 / 229.9 / 228.4 | 218.7, 141.6, 3,128 | +19.6 / +121.1 |
| B, before | 21.4 | 138 of 236 | +6.6 (+1.7) | 216.8 / 232.6 / 236.9 | 231.1, 131.0, 3,173 | +13.5 / +159.7 |
| B | 2.0 | 3 of 237 | +2.2 (+0.5) | 195.2 / 204.6 / 206.9 | 192.8, 107.2, 3,046 | +22.2 / +291.1 |
| C, before | 23.7 | 40 of 54 | +23.7 (+5.3) | 152.3 / 161.0 / 126.5 | 141.4, 110.6, 1,826 | +255.5 / +127.5 |
| C | 1.6 | 0 of 54 | +2.1 (+1.1) | 88.7 / 98.8 / 99.8 | 98.7, 66.9, 1,813 | +268.5 / +141.6 |

Without `cts.refine` the skew is A 271.9 to 230.5, B 233.0 to 204.1, C 166.3 to 99.8 ps. The floors are met within a few picoseconds and the root buffers of the gates stay where they were timed; what the legal places still add (A 152 to 230 ps of model skew) comes from the other buffers of the trees, delay stages and stems below the root, which are planned on points and land on the nearest sites, Planning every buffer on a free site would change it.

**Decision: one range per node across the gate hierarchy, balanced to the resolution of the knobs.** A built tree below a gate input is one sink of the tree above. The gate input has a range `[need, allow]`: `need` is the delay the tree above could not put in front of it (the latest arrival of the tree above less the arrival of the input after the tree above is tuned), `allow` its slack there, and a pad never passes `allow`, so the latest arrival of a tree never moves up (the slowest subtree takes no wire [@chen96, pp. 231-232]; the slack of each point is that of [@contango10]). The balance works per tree, in parallel per depth, in two passes. Up, the deepest trees first: each tree is tuned to its own zero skew, the probe of its range, and the tree above reads where it ends (its latest, less the offset of its gate input). Down, from the root trees: each tree is tuned once from its built state to its probed latest plus its `need`, with every sink at that one target (a sink target is the target of the tree plus an offset; the offset is 0 until a schedule gives one). A tree reads the gate and the tree below each gate input at the slew the input has in the tree as it is, in every round of the tuning (`sc_cts::Corr`: the Liberty arc at nine input slews, interpolated), since a pad in front of a gate input changes that slew and with it the delay below the input.

A point is padded while its slack is above the resolution of its knob, which is the delay that one site pitch of wire adds on the net of its driver, read from the stage model (`resolutions` in `sc-cts/src/tune.rs`: 0.04 to 0.4 ps for the gate output net and a clkbuf_16 net on sky130; a point under a root that drives several points has no wire to give and its knob is a delay stage). A pad rounds down: the stem is the longest that stays within the slack, never the nearest. The target of a tuning is the latest arrival at its start (or its floor), and a round that raises the latest by more than it lowers the skew is not kept (the cost of a round is its skew plus what the latest moved up by), since pads add load to a driver that the latest sink shares. A tuning stops when no point has slack above its resolution, after three rounds in a row with no gain, or at 24 rounds. No tolerance is left in the balance.

The leveling of a build (`sc_cts::tune`, the tree is tuned before its offset is read by the tree above) keeps a tolerance of 2 ps (`LEVEL_TOL_PS`), aims at the latest of each round and reaches a pad within 0.5 ps either side. With the resolution there too, the trees below the gates of ibex.minimal end 1 to 8 ps earlier in the build, their offsets in the top gated tree change by as much, and the level builder joins gate inputs of that tree behind a stage of their own: the tree is 45 to 70 ps later (1,887 ps against 1,824), and ibex.full (current netlist) 79 ps later, though no tree is worse tuned. The cliff is in the join rule of the level builder (a gate input joins a level bare or behind a stage by a comparison of the offset with the latest of the level), not in the tuning; it stays until that rule has no cliff. A repeat of both passes, where the tree above reads what the trees below ended at in the repeat before (their `need` included), does not converge: each repeat raises the latest of a tree by the largest overshoot of any gate input below it (ibex.minimal skew without refine 93.5, 105.9 and 98.8 ps after one, two and four repeats with a target that follows the latest of each round, 91.3, 96.2 and 180.1 ps with the target fixed at the start).

Each tree reports what is left in `cts.build` (`per_tree`): `need_ps`, `achieved_ps`, `residual_ps` (the slack at the sink of the tree furthest below its target, the gate inputs left out), `resolution_ps` (the finest knob of the tree) and `in_gap` (the residual is above the resolution: no knob below the points of the tree reaches it, as in a leaf cluster of one stage, whose sinks keep their skew). Measured with `bench cts-attr` (a command that is gone; last present at commit `0981630cd9`) (8 threads) on A (`ibex.full`, older netlist, 1,262 gates), B (`ibex.full`, current netlist, 238 gates) and C (`ibex.minimal`); the first figure of each pair is the build before this decision, the second the build with it:

| Input | Skew without refine (ps) | Latency largest, without refine (ps) | Skew, tracking worst / 95th percentile, latency largest after `cts.refine` (ps) | Setup / hold after repair (ps) | Trees in a gap, mean and largest residual (ps) |
|---|---|---|---|---|---|
| A | 230.5 to 224.4 | 3,139 to 3,134 | 218.7, 141.6 / 46.6, 3,128 to 221.7, 137.5 / 49.1, 3,131 | +19.6 / +121.1 to +14.6 / +176.1 | 1,247 of 1,262: 13.1, 137.5 |
| B | 204.1 to 188.8 | 3,073 to 3,092 | 192.8, 107.2 / 78.0, 3,046 to 183.9, 95.3 / 83.9, 3,088 | +22.2 / +291.1 to +53.4 / +211.2 | 221 of 238: 7.2, 172.2 |
| C | 99.8 to 93.4 | 1,824 to 1,818 | 98.7, 66.9 / 37.9, 1,813 to 93.5, 50.8 / 41.9, 1,804 | +268.5 / +141.6 to +295.8 / +122.7 | 56 of 56: 6.7, 82.1 |

The needs are met as before (mean miss -1.3, -1.8 and -3.6 ps on C, B and A). What is left is in the gaps: on C the registers of the top gated tree (184 of its 239 sinks, under a root that drives several points) end 40 to 100 ps before its gate inputs, which a delay stage (60 ps and more) and the stems of their cluster buffers (the distance to the buffer above) cannot cover, so 56 of 56 trees end in a gap and the model skew at the legal places is 92.4 ps. On A the snap to the legal places adds 72 ps to the 152 ps of the balance. After `cts.refine`, which keeps a pass by the worst tracking error first ([refinement](/design/cts/refinement-and-useful-skew/)), the tracking error is 50.8 / 41.9 ps on C, 95.3 / 83.9 on B and 137.5 / 49.1 on A with a skew of 93.5, 183.9 and 221.7 ps. Each stem reaches at most the length that keeps the slew share, so a gap that is larger than the reach of the stem of a stage has no knob below: the choice between whole stages, the size of the driver and the stem for one edge is not made here.

**Decision: the way to the root is a repeated line.** The top of a tree reaches its root pin through equal segments of the cell and spacing of least delay per length on the clock wire: per cell, the spacings up to the longest wire it drives to its own input within the limits, each read at the input slew the line settles to (the output slew of a stage is the input slew of the next) [@bakoglu90]; the first segment is short enough for the load the top shows. The buffer at a clock source is the fastest cell for its segment; at a gate output the first that keeps the limits, since a stronger buffer there loads the gate (the fastest cell at gate outputs too gave A 3,780 ps against 3,652 and C 1,886 against 1,752). On sky130 this is clkbuf_16 at about 1.6 mm. It replaced repeaters at the longest reach of the strongest cell and the first cell that keeps the limits at the pin (on B a clkbuf_4 at the port driving 69 fF in 239 ps behind a repeater of 1.36 mm). Measured before the reserve of the gate cells (previous decision): the model latency of the build falls by 106 ps on B and 22 ps on C; after `cts.refine`, whose sizing for latency made up most of it before, the latency is 3,626 against 3,652 ps on A, 3,152 against 3,146 on B and 1,752 on C, with the same skew. A line that is not straight (around blockages) would change it.

**Measured: the clock latency.** The inputs and steps of "Measured: the one path", with the clock cells at their planned points and the timing repair; the rules before these three decisions / with them (the measurements of each decision above were taken before the clock cells kept their points). Latency is that of the register sinks after `cts.refine` (least, median, largest), skew and tracking error (worst, 95th percentile) those of `cts.refine`, setup the worst slack before / after the repair, hold after it.

| Input | Latency (ps) | Skew (ps) | Tracking (ps) | Setup (ps) | Hold (ps) | Buffers | Area (um^2) |
|---|---|---|---|---|---|---|---|
| A | 3,442, 3,737, 3,866 / 3,326, 3,431, 3,617 | 424 / 291 | 295, 118 / 185, 85 | -264, +14 / -82, +11 | +127 / +120 | 28,955 / 26,314 | 246,076 / 328,830 |
| B | 3,347, 3,452, 3,600 / 2,826, 2,954, 3,120 | 254 / 294 | 149, 84 / 166, 92 | -140, +13 / -166, +12 | +271 / +254 | 8,282 / 7,806 | 107,673 / 63,256 |
| C | 1,941, 1,997, 2,034 / 1,693, 1,758, 1,807 | 93 / 114 | 55, 40 / 64, 56 | +308, +308 / +275, +275 | +148 / +144 | 478 / 408 | 6,415 / 5,574 |

The latency falls by 249, 480 and 227 ps; the skew and the tracking error fall on A and rise by 40 and 17 ps on B and by 21 and 9 ps on C, where the trees below the gates meet their floor only within about 50 ps (see the decision on the slowest branch). Setup closes on all three. On A the area in the table is that of the build (328,830 um^2, against 246,076 after the refinement of the rules before): no pass of `cts.refine` was kept there; with the floor of sizing for area (see [refinement](/design/cts/refinement-and-useful-skew/)) A ends at 236,382 um^2, 279 ps of skew and 153 / 85 ps of tracking error. The result is the same at 1 and 8 threads.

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
3. **Embedding.** Top down, each region is reduced to its point nearest the point of its parent [@chao92; @boese92]; a planned wire longer than the distance keeps the difference as its detour. The top of the tree reaches its root pin through a repeated line (below); a clock gate that can drive the top of its tree drives it with no buffer at its output (below), else a buffer at the root pin drives the wire to the top of the tree, so a weak gate drives one buffer input. Points are not moved to legal sites here: the buffers are placed with their input pin at the planned point and take the site at that point at the commit.
4. **Commit.** The buffers are `sc_opt::apply` plans (the buffer edit API of the optimiser: cells by function, `g<k>` on nets `sc_hfn<k>`), placed with their input pin at the planned point. A clock gate whose output stage breaks the share of the slew limit there takes a stronger cell (`CTS0022`), keeping its origin. The buffer a gate drives alone is placed on the site the build took for it and is an obstacle to the others. The other buffers and the gates that took a wider cell then take the site and row nearest their points: Abacus over these cells alone, with fixed objects, blockages, macros and the other clock gates as obstacles and every other placed cell left unseen (the scope `Over`). The placed cells they land on are then the changed cells of the window scope of legalisation with every clock cell held: they and the cells within 10 um and one row of them are placed again by Abacus, the displaced cells with four times the weight (Chow et al., section 3 [@chow16]; the scope and window of `legalize_changed` of the optimiser), and a cell still without room after the window grew goes to the nearest free site. `CTS0028` gives the moves of the clock cells and of the other cells. A clock cell moves farther than the snap to its site only where its point has no site of its own (a blockage, a macro, no row, another clock cell at the same point), and `cts.max_buffer_move_um` bounds that move (`CTS0029`). When the placement of the other cells fails or is not legal, the clock cells go to the nearest free sites and no other cell moves (`CTS0025`, `CTS0020` the moves, `CTS0021` the bound). The netlist is then traced again and must give the built trees, every sink once behind the new buffers (`CTS0013`). The record holds the trees with their Steiner points and detours, the builder and its knobs. All of it is one transaction. `cts.refine` places the cells of each pass the same way, the other cells of the record held.

**The default builder: levels of clusters (`level_cluster`).** After the leaf clusters, the buffers of each level are fixed at the point of their region nearest the centroid of what they drive and clustered again, by the same bisection with the electrical limits only (the diameter bounds the leaf level), each cluster a zero-skew subtree with one buffer, until one buffer is left: level-by-level electrically-limited clustering [@han20] with DME inside each cluster. Every sink sees the same number of level buffers; delay stages come on top where a node falls behind (below). The clusters of one level take the cells that equalise their delays: the target is the latest sink delay that the slowest cluster reaches with its fastest cell that keeps the limits, and each cluster takes the cell (among those that keep the limits) whose latest sink delay is closest to it. It takes it among its useful cells only: those that keep the limits and are faster at its load than every smaller cell. A wide cell is then taken for its drive, never for its delay (at a light load the widest cell is the slowest), and a stage that should arrive later gets delay stages of a small cell (below). This is the pruning of inferior options in buffer insertion, an option with more area and no less delay than another is dropped [@lillis96]; the same rule then picks the cells of the delay stages and repeaters of a gather. While a single node is left and a gate waits for a later level, the node gets a delay buffer. A gate input joins the first level whose latest delay reaches its offset and gets the delay stages of that level (the second rule below) before the level is clustered: delay buffers on the faster side before it merges [@chen96]. Three rules keep the nodes of a level together:

- A cluster of one node that already has a buffer gets the buffer of the level above it. Without it, the cell chosen for the level replaced the buffer of the node, so the node lost a stage, and the cell chosen for a light load drove the heavy stage below.
- After a level, a node behind the latest of the level by at least three quarters of a stage of the first cell that keeps the limits gets that stage at its point. The tapping point of a merge moves a delay by a few picoseconds on this wire, so without these stages a level of clusters with much wire next to clusters with little keeps the gap up to the root. A sink offset (the latency a gate input needs, or a scheduled target) counts in the latest delay, so the stages bring each sink to its target, not to one common latency.
- A level whose nodes are about as far apart as one stage reaches gathers them instead of clustering them. One stage drives about 1.5 mm of this wire within the limits, so where the buffers of a level are 0.5 mm or more apart a cluster takes two or three of them and the level reduces the nodes by a factor of 1.1 to 1.5. A gather cuts the nodes by the same bisection into groups, each with at most the inputs the strongest cell drives at one point (and `cts.cluster.size`), all within `k` stages (`k` times the longest wire the strongest cell drives within the limits) of the centroid of the group, for `k` from 1 to 4. Every node gets a repeater toward the centroid of its group (a node alone: toward the centroid of the level), at most that wire away; after `k` such levels the group meets at one point and the next level drives it from there. A gather reduces the nodes by its mean group over `k + 1` levels, the clusters by their ratio in one; the larger reduction per level wins, ties to the clusters. A level whose clusters do not reduce at all always gathers. The way from the top to the root pin gets repeaters the same way. Every node of the level gets one, so the level stays a level. The repeaters of a level equalise their arrivals as the clusters do, with one more choice per node: a delay stage at the node below its repeater. The target is the latest arrival that the slowest node reaches with its fastest way, and each node takes the way (cell, delay stage or not) closest to it; a node with a short wire next to nodes with long ones takes the delay stage. This rule is ours, measured below. Only a level that cannot move (no such wire, or past 64 levels) goes to the greedy builder below.

Two more rules save a stage at the top of a tree that gathers.

- The cluster that joins the repeaters of the last gather, when they sit at one point and the whole level is that one cluster, gets no buffer of its own. Its buffer would only fan out to the repeaters, and the stage above it (a repeater of the way to the root, or the root buffer) drives their inputs. That stage reaches a shorter wire, since it drives the inputs of all of them: the first repeater of the way takes the reach for the load it holds.
- A gate input that is the whole tree (the top of a gated clock) gets no buffer of its own, for the same reason: the chain from the root pin drives it. A lone flop or macro pin keeps its buffer. Both rules apply only where the strongest cell drives what the node holds at all.

The delay stages and repeaters of a level and the groups of a gather (the parts of one bisection wave) are planned in parallel, and appended to the arena in node order: the IDs are part of the output, and the append is a copy per new node.

**Peer builder: greedy DME with buffers per merge (`greedy_dme`).** The cluster buffers and the gate inputs are merged pair by pair by greedy DME [@edahiro93]: in each round every subtree finds its partner of least merge wire (detour included; ties by node ID) through an R-tree over the regions, and all mutually nearest pairs merge in parallel. Before a merge, the faster side gets delay buffers while it is behind the slower side by at least half a buffer stage; when the merged stage would break a limit for the strongest cell, each side without a buffer gets one (buffering per merge, both sides at once as in level-balanced buffering [@chen96]).

**Decision: the clock cells keep their planned points and the logic gives way.** A clock stage is planned with its wire; a buffer that lands a few micrometres away changes the delay of its stage by about 0.5 ps per um on clkbuf_4 and more on weaker cells, and the stages of a tree do not move alike, so every move of a clock cell is skew. A logic cell that moves changes a data path, which the timing repair after the tree sees and can fix; a register that moves changes the wire of the leaf stage by the same few micrometres as before. So the clock cells take the sites at their points and the placed cells make room. The window keeps the logic moves short where there is room nearby; where there is none (a dense region with many clock cells), a displaced cell goes to the nearest free site, which can be far. The clock cells still move where their points collide: several buffers of the plan at one point (the repeaters of a gather that meet, a buffer at the output pin of a gate) are spread by Abacus along the rows.

Measured with the inputs of "Measured: the one path" (A, B, C; the same knobs and steps, 8 threads, load average 3 to 30), against the build that took a free site near a buffer and else placed it with the cells around it (base: the last rows of that table). Skew and tracking error after `cts.refine` (worst / 95th percentile); setup and hold the worst slack before / after the repair; logic moves the placed cells that moved (count, median, 95th percentile, largest in um); clock moves the buffers from their planned input pins (median, 95th percentile, largest in um):

| Input | Skew (ps) | Tracking (ps) | Setup (ps) | Hold (ps) | Logic moves | Clock moves | HPWL after (M um) | CTS wall, CPU (s) |
|---|---|---|---|---|---|---|---|---|
| A base | 763 | 433 / 250 | -216 / +2 | +17 | | 5.1, 38, 180 | 11.90 | 46, 172 |
| A | 424 | 295 / 118 | -264 / +14 | +127 | 73,320: 5.0, 32, 246 | 1.4, 6.7, 32 | 12.32 | 32, 101 |
| B base | 280 | 180 / 93 | -139 / +33 | +261 | | 3.5, 8.8, 29 | 12.84 | 55, 156 |
| B | 254 | 149 / 84 | -140 / +13 | +271 | 26,105: 2.3, 6.0, 114 | 1.1, 3.0, 21 | 12.87 | 34, 95 |
| C base | 90 | 47 / 33 | +268 | +153 | | 4.0, 9.5, 14 | 0.48 | 2.7, 6.9 |
| C | 93 | 55 / 40 | +308 | +148 | 1,259: 2.7, 8.2, 44 | 1.6, 6.0, 28 | 0.48 | 1.5, 3.0 |

On A the legal places are the largest term of the worst pair in the base (+136 ps) and of the spread between the 5 % latest and earliest sinks (+167 ps); holding the clock cells halves the skew and the 95th percentile of the tracking error, and the setup repair still closes. On C the legal places are a small term in both (+14 and +5 ps on the worst pair); its skew is the model (the slew passed down, the refinement, which keeps a pass by the skew across the trees and here trades 5 ps of tracking error for 6 ps of skew). The stages of a chain of delay stages whose stem has no direction go one way along x: back and forth over two points they would collide, and with the clock cells held Abacus spread them up to 22 um apart on C. The build is the same at 1 and 8 threads on all three inputs (every node and sink latency equal). A larger window for the logic (20 um, two rows) cuts the 95th percentile of the logic moves on A from 32 to 21 um and the HPWL after the tree from 12.32 to 12.13 M um, with a skew of 456 ps; a placement that plans the clock cells clear of each other, or a legaliser that moves a crowded clump in two dimensions, would change the clock moves that are left.

Input of the options: the corpus flow of commit `92ecda86f` (the buffers of the stage `buffer` taken out before placement, no repair after it) to detailed placement at `place.global.target_density` 1.0 and 0.7, then `cts.build` with the kit knobs, the tree builder of that commit, and `cts.report` on propagated clocks with Steiner wires (8 threads, load average 20 to 60). The options, on one input each: **Illegal** is the scope `illegal`. **Only** is the scope `Only`. **Planned** moves the planned point of each buffer to the nearest free place while the tree is built, level by level, with the wire to that place in its stage, then the scope `Only`. **Window R** also places again every cell within R um of a buffer (a bounded displacement). **Touch-up** runs `place.detailed` after the build; it drops the record, so the tree is adopted for the report. Skew is the global skew over both edges (these runs predate the tracking error below); the last column is the transition and capacitance violations of `timing.drc`.

`ibex.minimal` (17 599 cells, 2 050 sinks), HPWL before the tree 458.75M dbu at 1.0 and 470.32M dbu at 0.7:

| Density | Option | HPWL (M dbu) | Cells moved | Flops moved | Skew (ps) | Latency (ps) | Violations |
|---|---|---:|---:|---:|---:|---:|---|
| 1.0 | Illegal | 520.81 | 832 | 242 | 207 | 1487 to 1631 | 99 / 4 |
| 1.0 | Only | 483.97 | 0 | 0 | 201 | 1503 to 1704 | 66 / 3 |
| 1.0 | Planned | 482.16 | 0 | 0 | 218 | 1428 to 1611 | 66 / 3 |
| 1.0 | Window 5 | 529.37 | 1 773 | 323 | 193 | 1497 to 1601 | 124 / 7 |
| 1.0 | Window 10 | 533.02 | 6 260 | 993 | 215 | 1487 to 1578 | 196 / 6 |
| 1.0 | Window 20 | 504.23 | 11 856 | 1 532 | 215 | 1480 to 1582 | 66 / 4 |
| 1.0 | Illegal, touch-up | 488.38 | 4 600 | 652 | 241 | 1364 to 1494 | 34 / 2 |
| 1.0 | Only, touch-up | 480.89 | 1 192 | 94 | 253 | 1339 to 1588 | 66 / 3 |
| 0.7 | Illegal | 494.61 | 422 | 107 | 201 | 1491 to 1692 | 35 / 1 |
| 0.7 | Only | 488.75 | 0 | 0 | 223 | 1479 to 1702 | 35 / 1 |
| 0.7 | Planned | 489.46 | 0 | 0 | 263 | 1576 to 1838 | 35 / 1 |
| 0.7 | Window 5 | 495.98 | 788 | 134 | 180 | 1491 to 1671 | 35 / 1 |
| 0.7 | Window 10 | 496.94 | 2 243 | 361 | 169 | 1491 to 1661 | 35 / 1 |
| 0.7 | Window 20 | 492.26 | 2 487 | 362 | 163 | 1491 to 1654 | 35 / 1 |
| 0.7 | Illegal, touch-up | 488.62 | 1 497 | 265 | 232 | 1371 to 1511 | 35 / 1 |
| 0.7 | Only, touch-up | 486.75 | 681 | 105 | 230 | 1373 to 1505 | 35 / 1 |

Larger designs, the three options that hold up (cells moved, flops moved, clock wire as Steiner trees, the move of a buffer from its planned point as median and largest):

| Design | Density | Option | HPWL (M dbu) | Moved | Flops | Clock wire (M dbu) | Buffer move (um) | Skew (ps) | Latency (ps) |
|---|---|---|---:|---:|---:|---:|---|---:|---|
| `cv32e40p` (37 534) | 1.0 | Illegal | 952.67 | 1 133 | 306 | 41.40 | | 323 | 1845 to 2169 |
| | 1.0 | Only | 891.86 | 0 | 0 | 51.91 | 32, 227 | 390 | 1818 to 2208 |
| | 1.0 | Planned | 888.13 | 0 | 0 | 46.97 | 0, 66 | 358 | 2019 to 2274 |
| | 0.7 | Illegal | 975.97 | 853 | 207 | 39.05 | | 208 | 1812 to 1990 |
| | 0.7 | Only | 958.70 | 0 | 0 | 41.82 | 8, 115 | 213 | 1825 to 2028 |
| | 0.7 | Planned | 958.34 | 0 | 0 | 40.63 | 0, 13 | 244 | 1759 to 2003 |
| `ibex.full` (about 316 000) | 1.0 | Illegal | 18 492.61 | 19 341 | 6 683 | 1 189.86 | | 632 | 3219 to 3852 |
| | 1.0 | Only | 14 447.65 | 0 | 0 | 2 226.89 | 252, 1 128 | 2 867 | 3235 to 6102 |
| | 1.0 | Planned | 14 215.67 | 0 | 0 | 1 983.39 | 0, 815 | 1 598 | 3592 to 5190 |
| | 0.7 | Illegal | 13 423.12 | 14 564 | 4 940 | 719.94 | | 825 | 3936 to 4761 |
| | 0.7 | Only | 13 073.29 | 0 | 0 | 774.12 | 12, 176 | 969 | 3994 to 4963 |
| | 0.7 | Planned | 13 050.80 | 0 | 0 | 739.63 | 0, 77 | 1 180 | 2924 to 4104 |
| `opope.default` (about 500 000) | 1.0 | Illegal | 21 763.86 | 30 552 | 9 289 | 1 310.36 | | 1 731 | 5629 to 7167 |
| | 1.0 | Only | 18 276.71 | 0 | 0 | 2 214.65 | 83, 879 | 3 745 | 5770 to 9515 |
| | 1.0 | Planned | 18 336.38 | 0 | 0 | 2 195.24 | 10, 759 | 3 994 | 5711 to 9705 |
| | 0.7 | Illegal | 16 880.12 | 16 875 | 5 652 | 926.71 | | 1 717 | 4979 to 6696 |
| | 0.7 | Only | 16 579.03 | 0 | 0 | 983.91 | 7, 183 | 1 876 | 4952 to 6828 |
| | 0.7 | Planned | 16 574.87 | 0 | 0 | 969.12 | 0, 183 | 2 153 | 6154 to 8307 |

The density explains the split. At `target_density` 1.0 the cells stay in a block at the middle of a half-empty core (`ibex.minimal`: utilisation 0.53, 37 % of the 20 um bins above 0.9, median 0.63; `opope`: 35 %, median 0.70), so there is little free room near a sink and much at the edge: 94 % to 95 % of the free area is in runs of at least 20 sites, the width of `clkbuf_16`. At 0.7 the free room is spread between the cells (11 % to 12 % of the bins above 0.9; median free run 5 sites, 72 % to 74 % of the free area in runs of 20 sites), so a buffer lands near its planned point. The new buffers sit in bins of median density 0.72 at 0.7 and 0.44 at 1.0.

On the current corpus flow (the buffers of the stage `buffer` kept through placement, repair and legalisation after detailed placement) the same comparison, with the builder of this page, gives the tracking error of the next section. **As built** times the tree with every buffer at its planned point and nothing legalised (not legal, a measurement only), so the difference to it is what legalisation does to the tree; the builder there is the one before the fixes of the next section, so its errors are the larger ones. Worst and 95th percentile of the rising edge in ps, then HPWL after the tree:

| Design | Density | As built | Illegal | Only | HPWL Illegal (M dbu) | HPWL Only (M dbu) |
|---|---|---|---|---|---:|---:|
| `opope.default` | 0.7 | 1208, 737 | 1133, 669 | 1211, 716 | 14 885.55 | 14 810.89 |
| `ibex.full` | 0.7 | 569, 469 | 564, 467 | 581, 486 | 12 033.27 | 11 973.03 |
| `cvfpu.full` | 0.7 | 999, 562 | 987, 553 | 985, 538 | 8 587.09 | 8 576.71 |
| `cv32e40p` | 0.7 | 215, 69 | 177, 77 | 216, 95 | 944.77 | 939.35 |
| `ibex.minimal` | 0.7 | 150, 53 | 101, 53 | 141, 61 | 471.59 | 469.64 |
| `opope.default` | 1.0 | 1300, 1044 | 1123, 866 | 1151, 712 | 14 694.25 | 14 124.92 |
| `ibex.full` | 1.0 | 688, 383 | 749, 403 | 901, 468 | 11 827.90 | 11 014.51 |
| `cvfpu.full` | 1.0 | 550, 424 | 540, 430 | 514, 433 | 8 575.49 | 8 445.94 |
| `cv32e40p` | 1.0 | 116, 76 | 143, 96 | 146, 100 | 928.44 | 896.03 |
| `ibex.minimal` | 1.0 | 126, 49 | 116, 52 | 143, 87 | 455.73 | 432.67 |

Legalisation is not what makes the large errors: the tree as built already has them, the sinks that `Illegal` moves change the worst error by under 180 ps either way, and `Only` costs up to 150 ps of worst error at 1.0, where buffers land farther from their points, for 0.5 % to 7 % less signal wire.

These options were measured with an earlier builder and judged by the global skew. Every moved cell costs signal wire there (the signal wire of `Illegal` is 19 % to 28 % longer at density 1.0), and at 1.0 the free sites of `Only` are up to 1,128 um from a buffer, so the moves are reported and `cts.max_buffer_move_um` turns them into an error with the levers named; the knob has no default because how far is too far depends on the kit. The placement of the clock cells is serial and edit-sized (Abacus over the clock cells in x order, a function of the input); the cut of the rows, the search of the cells they land on (`violating_objects`), the window and the check of the result are parallel. The placement model is built once per build and once per pass of `cts.refine`, serially (`PlaceModel::build`, shared by every placement command).

**Measured: threads of the clock tree steps.** The corpus flow at density 1.0 through `legalize_new`, 16 threads, on a 28-core host with a load average of 55 to 150 from other work, so the efficiency figures are bounded by the cores the host gave. `cts.build`: `ibex.full` 2.6 s wall, 4.0 s CPU (check 0.42 s, build 0.16 s, legalisation 0.21 s, the rest reading and writing the checkpoint); `opope.default` 8.1 s wall, 5.6 s CPU (check 4.0 s at a load of 130 to 150, build 0.13 s, legalisation 0.58 s). The build is a few percent of the step; the timer of the check and the checkpoint dominate, and samples of the running threads every 0.2 s show at most one running in 42 % to 77 % of them. The legalisation took 0.4 and 1.1 s before its check covered only the placed buffers. The trees and checkpoints are the same at 1 and 16 threads and the same as before the level steps were planned in parallel. `cts.refine`: `ibex.full` 260 s wall, 1066 s CPU, parallel efficiency 0.26, at most one thread running in 14 % of the samples; `opope.default` 245 s wall, 1259 s CPU, 0.32 and 14 %. Its passes decide the nets of a level in parallel and the timer updates in parallel; the serial parts per pass are the commit and the placement model.

Revisit when: the target density stays at 1.0 for large designs (then `Planned` or whitespace kept for the tree by the placement earns its code); a design needs a registered cell to move for a buffer in a bounded way, which no measurement here supports.

**Measured: tracking error of the tree.** The schedule of every corpus design is the same latency at every register, so the tracking error of a sink is its latency less the median latency of its clock (per clock and edge, register clock pins, `timing.clock_latency` on propagated clocks with Steiner wires, the kit knobs). Global skew stays a diagnostic. Input: the corpus flow (`bench corpus pnr`) through `legalize_new` at `place.global.target_density` 0.7 and 1.0, the same placement for every row, 12 threads, load average 30 to 230 from other work on the host. **Main** is the builder before these rules with the scope `illegal`; **Only** the scope `Only`; **+ one node** adds the first rule; **+ delay, 1/2** the second rule at half a stage, without repeaters; **Built** all three rules (three quarters of a stage); **Refined** `Built` then `cts.refine` with its defaults. Worst and 95th percentile of the rising edge, the median latency, in ps:

| Design | Density | Main | Only | + one node | + delay, 1/2 | Built | Refined | Median latency, Main / Built / Refined |
|---|---|---|---|---|---|---|---|---|
| `opope.default` | 0.7 | 1133, 669 | 1211, 716 | 692, 583 | 1370, 1153 | 443, 312 | 327, 127 | 5813 / 5194 / 4503 |
| `ibex.full` | 0.7 | 564, 467 | 581, 486 | 573, 477 | 339, 202 | 286, 213 | 194, 100 | 4616 / 4739 / 4047 |
| `cvfpu.full` | 0.7 | 987, 553 | 985, 538 | 690, 538 | 300, 213 | 153, 100 | 150, 78 | 3613 / 3033 / 2492 |
| `cv32e40p` | 0.7 | 177, 77 | 216, 95 | 216, 95 | 300, 94 | 216, 95 | 106, 52 | 2013 / 2044 / 1682 |
| `ibex.minimal` | 0.7 | 101, 53 | 141, 61 | 141, 61 | 161, 128 | 141, 61 | 102, 55 | 1756 / 1772 / 1516 |
| `serial_link` | 0.7 | 130, 64 | 122, 56 | 122, 56 | 122, 83 | 122, 56 | 155, 45 | 1147 / 1127 / 911 |
| `opope.default` | 1.0 | 1123, 866 | 1151, 712 | 936, 758 | 947, 740 | 543, 348 | 389, 167 | 5727 / 4620 / 4046 |
| `ibex.full` | 1.0 | 749, 403 | 901, 468 | 641, 418 | 1004, 411 | 376, 209 | 291, 120 | 4911 / 3921 / 3153 |
| `cvfpu.full` | 1.0 | 540, 430 | 514, 433 | 299, 224 | 307, 243 | 221, 166 | 177, 112 | 2861 / 2914 / 2261 |
| `cv32e40p` | 1.0 | 143, 96 | 146, 100 | 146, 100 | 231, 157 | 169, 95 | 140, 71 | 1809 / 2039 / 1730 |
| `ibex.minimal` | 1.0 | 116, 52 | 143, 87 | 143, 87 | 143, 87 | 143, 87 | 99, 49 | 1683 / 1679 / 1481 |
| `serial_link` | 1.0 | 111, 57 | 141, 95 | 141, 95 | 128, 90 | 141, 95 | 148, 58 | 1240 / 1235 / 935 |

The causes, by what they change on the three large designs: a node alone in its cluster that lost its stage (down to 519 ps of worst error on `opope`); a level that leaves its fast nodes behind and the stages that a level could not reduce, which went to the greedy merges with stages above the slew limit (another 250 to 540 ps: `CTS0011` on `opope`, `ibex.full` and `cvfpu.full` goes from 4 to 30 stages to none); refinement against the timer (100 to 150 ps, and half the 95th percentile, at about two thirds of the buffer area); the placement under the tree (the legalisation table above, under 180 ps). Delay stages at half a stage overshoot (the `+ delay, 1/2` column is worse than `+ one node` on six rows): the weaker input of the stage also changes the merge above it, so the share is three quarters. On the small designs the build changes nothing beyond the scope `Only`, and refinement brings them to or below `Main`. Lower slew limits make it worse, not better (`ibex.full` at 0.7 with the builder before the rules: 120 ps gave 47 levels and 2107 ps of skew, 200 ps 1151 ps, 300 ps 682 ps, 400 ps 871 ps), so the leaf clusters are not the cause. Refinement takes 250 to 340 s of wall time on the three large designs (1 066 s and 1 259 s of CPU on `ibex.full` and `opope` at 16 threads), more than the CPU limit of a corpus run leaves, so it is not a step of the corpus flow.

Against the tree of the reference tool on the same placements (refined, measured at commit `e661eae949` with a comparison command that has since been removed, the corpus flow before the buffers of the stage `buffer` were kept, density 0.7, its external timer), our median latency is 22 % to 46 % higher on `cv32e40p`, `ibex.full` and `opope` (2 % lower on `ibex.minimal`) at 27 % to 39 % of its buffer area, and the farthest sink from the median is within 17 % of the reference's or nearer (`opope` 372 ps against 458 ps).

**Measured: gathering levels.** Input: the corpus flow (`bench corpus pnr`, commit `ab8e6f9a9`) through `legalize_new` at `place.global.target_density` 1.0 (the corpus default) and, for `cva6.default`, 0.7; `cva6.default` at a clock of 60 ns with its 18 memory macros (generated views: `cva6_sram_256x128` 4 times, `cva6_sram_256x45` 12 times, `cva6_sram_256x512` twice; about 5.5 mm of die), the others at their manifest period; then `cts.check`, `cts.build` and `cts.refine` with no rounds for the tracking error (worst and 95th percentile against the median, rising edge, our timer on propagated clocks and Steiner wires), the latest latency and the global skew; `cts.report` for the levels (the most buffers on a path); the worst register-to-register hold slack of `timing.report`. 20 threads, load average 25 to 60 from other work. **Before** is the builder without gathering; **No delay** gathers but the repeaters take only a cell; **Built** is the builder of this page:

| Design | Kit, density | Levels | Latest latency (ps) | Tracking error (ps) | Skew (ps) | Buffers (um^2) | Reg-to-reg hold (ps) |
|---|---|---|---|---|---|---|---|
| `cva6.default` | sky130, 1.0 | 30 / 18 | 10 124 / 6 739 | 3585, 2486 / 2755, 1231 | 4618 / 3180 | 61 184 / 63 597 | -3077 / -1397 |
| `cva6.default` | sky130, 0.7 | 33 / 18 | 7 066 / 4 674 | 498, 264 / 341, 173 | 904 / 615 | 71 120 / 71 659 | 219 / 303 |
| `opope.default` | sky130, 1.0 | 23 / 20 | 5 198 / 4 494 | 358, 231 / 358, 245 | 662 / 668 | 96 754 / 106 236 | 236 / 323 |
| `ibex.full` | sky130, 1.0 | 13 / 12 | 4 244 / 3 439 | 605, 279 / 326, 179 | 1003 / 548 | 69 851 / 71 126 | -28 / 243 |
| `ibex.full` | ASAP7, 1.0 | 13 / 14 | 583 / 594 | 41.8, 27.5 / 40.5, 24.1 | 73 / 74 | 592 / 628 | 34 / 34 |
| `opope.default` | ASAP7, 1.0 | 22 / 17 | 748 / 605 | 61.6, 36.3 / 32.1, 17.6 | 107 / 63 | 427 / 439 | 40 / 40 |

The corpus has no memory view generator profile for ASAP7, so `cva6.default` has no ASAP7 row. Each cell is Before / Built. **No delay** gave 332, 166 ps on `cva6.default` at 0.7 (latency 4288 ps), 466, 289 ps on `opope` and 429, 216 ps on `ibex.full`: the delay stage at the node is what keeps a gather level together on the designs with many short arms next to long ones.

On `cva6.default` (sky130, 1.0) the levels of the tree before were: the leaf clusters (35 146 sinks to 4 391 buffers, a factor of 8.0), two levels of 9.2 and 4.7, then nine levels from 101 nodes to 4 at factors of 1.1 to 1.6 with two repeater levels among them, one level to the top, and four repeaters over the 5.3 mm from the top to the clock port; delay stages on top make 30. The nodes of those nine levels were 0.5 to 1.5 mm apart, about the 1.36 mm one stage of `clkbuf_16` drives within the 400 ps limit, so each cluster took two or three of them. With gathering, the 101 nodes take two repeater levels and meet in four points (a factor of 25 in three levels), and the tree has 8 levels of clusters and gathers plus the repeaters to the port. Everything else is as before: one clock root, no gate, no gated subtree; the delay stages are a few per level. The trees are the same at 1 and 20 threads (equal checkpoints). The build is a small part of the step (`cts.check` and `cts.build` together: 8.0 s CPU before, 8.3 s after).

At density 1.0 the buffers of `cva6.default` land a median of 166 um (largest 1.1 mm) from their planned points, the stages they leave break the slew limit (1.2 ns at a sink) and the timer's skew is six to ten times the model's: the hold violations between registers at 1.0 are that skew (worst before: a launch latency of 5.6 ns against a capture latency of 10.0 ns on the same clock and edge, 1.3 ns of data path). At 0.7 the median move is 8 um and no register-to-register hold path fails. Against the reference tool on the same placement at 0.7 (no refinement, with macros, its external timer; measured at commit `deb65d51d1` with a comparison command that has since been removed): 19 levels, latency 4.13 to 5.01 ns, skew 0.88 ns, 6 875 buffers of 137 533 um^2; the tree before had 33 levels, 6.41 to 7.18 ns and 0.77 ns there.

Revisit when: a schedule with unequal targets reaches the builder (the offsets are in place; the delay stages then decide against the target of each sink), the tracking error of a design is above that of refinement on the corpus, or the latency matters more than the buffer area.

**Decision: `level_cluster` is the default builder.** The D3 experiment on the corpus Ibex below (the sky130 part; the ISPD part waits for the contest data): `greedy_dme` left 206 ps of skew under the external timer, `level_cluster` 88 ps, at a lower latency. The cause is the wire of a 130 nm clock layer: 100 um of it adds well under a picosecond, so the tapping point of a merge cannot balance two subtrees whose buffer delays differ by tens of picoseconds, and buffers added per merge at different depths leave exactly such differences; levels give every sink the same number of buffers and balance the delays of a level by the cell choice. DME keeps its role inside each cluster, where it gives the least wire for zero skew under Elmore. Revisit when: the ISPD part of the experiment, a wire with more resistance per delay, or `greedy_dme` with level-balanced buffering favours the merge builder.

**Decision: zero skew per group.** Zero skew within one group per clock is the default target [@chao92]; a bounded skew is `cts.skew_target_ps` [@huang95; @cong98]. Revisit when: a measured trade-off of wire and power against slack favours a bound.

**Measured: the top of the tree and the clock gate.** Input: the placed and legal design before the clock trees (sky130, `clkbuf_4`, `clkbuf_8` and `clkbuf_16`, `cts.max_slew_ps` 400), written as DEF; measured at commit `ff0ed1e72a` with a comparison command that has since been removed, with `cts.refine` at 8 threads (load average 12 to 22 from other work, so the times mean nothing): our tree and the reference flow's on that DEF, both timed by the external timer with propagated clocks. The DEF of our tree marks each clock net with `+ USE CLOCK`, so the external timer takes the clock layer for its wire RC; without the mark it takes the signal layer, which has about eight times the resistance.

| Design | Sinks | Clock gates | Die (mm) |
|---|---|---|---|
| `ibex.full` | 63 440 | 238 | 2.30 by 2.30 |
| `ibex.minimal` | 1967 | 56 | 0.48 by 0.48 |

| Design, tree | Latency min / median / max (ns) | Spread (ns) | Repeaters | Repeater area (um2) | Max sink slew (ps) |
|---|---|---|---|---|---|
| `ibex.full`, ours | 3.350 / 3.465 / 3.607 | 0.257 | 8282 | 107 673 | 294 |
| `ibex.full`, reference | 2.779 / 3.082 / 3.409 | 0.630 | 11 858 | 231 192 | 124 |
| `ibex.minimal`, ours | 1.878 / 1.979 / 2.026 | 0.147 | 478 | 6415 | 314 |
| `ibex.minimal`, reference | 1.469 / 1.720 / 1.810 | 0.341 | 504 | 10 426 | 121 |

Our median latency is 12 % (`ibex.full`) and 15 % (`ibex.minimal`) above the reference's, at 47 % and 62 % of its repeater area, and the spread is 41 % and 43 % of the reference's. Our own timer on its Steiner wire model gives latencies within 0.07 ns of these. Where the top of the tree cannot be driven by one stage (the gate input and the top node of a large design are millimetres apart, more than the strongest cell drives within the slew limit), the two repeaters gather at their centroid and a cluster joins them; the cluster has no buffer over the gathered repeaters.

**Decision: a clock gate is sized, not moved, for the slew of its output.** The builder puts a buffer at the output pin of each gate, so a gate drives one buffer input; but the gates sit where their enables put them, often many in a few tens of micrometres, and a root buffer placed on the nearest free site lands up to hundreds of micrometres away. The weakest gate cell then drives that wire with a slew far above the limit and a delay far above the offset the tree above was built with, and `cts.refine` keeps gates as they are. Moving the gate to the root of its tree [@ohpedram01] changes the enable path and needs a legal site for a cell the placement owns; a stronger cell of the same function changes neither. Measured on `ibex.full` (sky130, 1,262 clock gates, the corpus flow of commit `5f72417770` with the array marks on, from its `cts_check` checkpoint; `cts.build`, `cts.refine`, `timing.set_io_latency`, `opt.repair_timing` and its hold mode as the corpus flow runs them; 8 threads, load average 5 to 27): 75 gates take a stronger cell; the worst clock slew after refinement went from 923 ps (161 gate outputs above 400 ps) to 430 ps, the global skew after refinement from 1,554 ps to 1,145 ps, the worst tracking error from 822 ps to 580 ps and the latest latency from 4.75 ns to 3.86 ns; setup before its repair from -575 ps to +109 ps, hold after its repair from -314 ps on 47 endpoints to +7 ps; 31,672 buffers on both. The model skew of the build stays 828 ps: the offsets of the gate inputs were right under the model, and the spread under the timer came from the gate stages it did not model. Revisit when: a gate moved to its tree root with its enable timed measures better, or a library has no stronger gate cell.

**Decision: existing clock buffers are rebuilt.** Buffers and inverters on clock nets are removed and rebuilt; gates and user-instantiated cells stay. Revisit when: netlists arrive mostly with good trees, which `cts.adopt` already covers.

**Decision: one kept inverter stage per inverted group.** The builders insert buffers only, so a sink at an odd number of inverters from its root (negative-edge logic, DDR receivers) needs an inverter that stays. In each tree the topmost inverter with a leaf below it at an odd count from the driver that stays is kept (note `CTS0019`, `sc_ctree::kept_inverters`), and counting starts again at its output; an inverter whose leaves are all even goes, so pairs of inverters disappear. A kept inverter is a gate to the builders: its output starts a tree, built first, and the latency of that tree plus the delay of the inverter is the offset of the inverter input in the tree above, whose delay buffers and level balancing bring the two senses to one latency target. Nothing else is new: the trace, the offsets, the commit and the hook are those of a clock gate. The sweep is linear in the tree's nodes, one task per tree. A netlist where a kept inverter has leaves at both counts below it keeps a second inverter for the even ones, one stage more than moving them to the net above would need; the case is not in the corpus.

**Decision: a buffer marked keep is a gate of the tree.** A buffer that the flow marks keep is the boundary buffer of a pin that a constraint names in a scope that synthesis dissolved (see [Flat netlist and recorded hierarchy](/design/platform/hierarchy-record/)). The build cannot take it out (`OPT0092` would stop on the mark) and must not size it away, so it is treated as the kept inverter is: in the trace the buffer ends the tree above, its output starts a tree of its own, and it keeps its cell (note `CTS0032`, `sc_ctree::kept_buffers`). The scan is one pass over the nodes of each tree. Revisit when: a design has so many boundary buffers on its clocks that the separate trees cost more than one tree through them.

Published polarity work assigns the two senses to the buffers of an existing tree to oppose their switching currents [@samanta06]; here the netlist fixes the sense of each sink, so there is no assignment to make, and the method taken from that work is only that a tree can hold both senses in separate subtrees. OpenROAD treats an inverter as a non-register cell of the clock network, like a clock gate [@openroad-cts], and the same reading is used here. Revisit when: a netlist with many small inverted groups spends more on their separate trees than one inverted subtree over all of them would.

**Measured: an inverted group on the corpus serial link.** Input: `serial_link.default` (sky130 hd), clock `slink_rcv_clk` with 530 sinks of the true sense and 8 DDR registers behind one `clkinv_1`, on the OpenROAD-flow-scripts placement with repair (no refinement, 8 threads, load average 16 to 32; measured at commit `809e8a0e26` with a comparison command that has since been removed). Both tools keep that inverter and build a tree below it. Under the external timer, rising edge at the pins:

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

**Measured: the D3 experiment and the reference tree on the corpus Ibex.** Input: `ibex.minimal` (sky130 hd, 2 007 edge-triggered register clock pins behind one integrated clock gate, plus 4 on the clock port), placed by OpenROAD-flow-scripts with repair (`bench corpus pnr --flow orfs --from placement --from-dir DIR`), constraints of the corpus with the clock at 1000 ns; both trees on that placement with `clkbuf_4`, `clkbuf_8` and `clkbuf_16` (8 threads, load average 12; measured at commit `6c2631dc04` with a comparison command that has since been removed). Our knobs: `cts.max_slew_ps` 400, the other defaults. The reference: `clock_tree_synthesis -sink_clustering_enable -repair_clock_nets` and `detailed_placement`. Both timed by OpenSTA inside OpenROAD in propagated mode on its placement parasitics with the platform's `setRC.tcl`.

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

**Measured: clock buffers and slew limit on ASAP7.** Input: `ibex.minimal` (ASAP7 RVT TT, 2 051 clock sinks behind one integrated clock gate), placed by our flow (`bench corpus pnr`), clock at 1000 ps; no refinement, 8 threads, load average about 100; measured at commit `f37817a243` with a comparison command that has since been removed. The library does not name its clock cells: no Liberty clock attribute in the INVBUF file, no cell name with `CLKBUF`, LEF `USE CLOCK` only on the clock pins of flops, latches, clock gates and scan flops. The reference platform sets no `CTS_BUF_LIST`, so the reference tool infers buffers from names. Its log lists `BUFx16f` and `BUFx24` for its tree. A name match is no evidence that a buffer suits a clock, so `cts_cells` is our choice from the Liberty and this measurement. The reference flow's dont-use patterns are `*x1p*_ASAP7*`, `*xp*_ASAP7*`, `SDF*` and `ICG*`; the first two remove the `HB*` delay cells and the fractional `BUF` cells, and the kit keeps `ICG*` for synthesis, which does not touch a buffer list.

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

## Trial trees

**Decision.** `cts.annotate` runs the build of `cts.build` in memory up to the commit (one function, `cts/trial.rs`, serves both commands): the sinks and gates, the slews at the clock sources, the model of the figures, the free sites of the buffers that gates drive alone, the builds level by level and the balance across gates. The arrival at a gate input is the start of the tree it sits on (the sum over the trees above it) plus its latency in that tree less its offset; the arrival at a register is the same through its gate. The value stored for a gate is the latency the constraints give its pin plus the arrival at the gate less the median arrival at the registers of the clock ([C0-D5](/design/cts/timer-requirements/#c0-d5-latency-annotations)). The placement need not be legal: the trial is built on a legalised copy of it, the one `place.legalize` with scope `all` makes (the same legaliser on the same model, without the timing weights), so the sinks stand where the finished tree finds them. The copy is a scratch fork of the database (`Db::fork`, the tables shared copy-on-write) with the legal places committed in it; the design itself is not edited, and a placement that is legal already gives the figures it gave without the copy. On the copy the free sites are those of the rows with only fixed objects, blockages and the clock gates as obstacles, and the cells around them make room only at the commit, which the trial never reaches. The trees of the record are traced again on the copy, since they hold the places of the sinks. A placement the legaliser refuses (no row, no segment that fits a cell) is `CTS0037` with the code and text of the legaliser, never a fall-back to the placement as it is. There is no second estimator and no second tree model, so the figures are those of the build, at the placement the commit would start from. The pass is parallel per tree for the arrivals; its serial merge grows with the gates and registers and is small next to the build.

**Evidence.** Error of the stored value against the finished tree: the same checkpoint, legalised, `cts.build`, propagated clocks, the late rising latency of each clock gate pin less the register median, on sky130 at 8 ns (flow of the checkpoint `rebuffer_final`, before the first setup repair). The "legalised" rows run `place.legalize` on the checkpoint first. Signed error is trial less finished, in ps. With ideal clocks the error is the whole offset: 732 ps (median absolute) on ibex.minimal and 623 ps on cv32e40p.default.

| Design | Gates | Free sites | Placement | Median error | Median absolute error | 90th percentile | Largest |
|---|---|---|---|---|---|---|---|
| ibex.minimal | 65 | none | as it is | +92 | 92 | 147 | 259 |
| ibex.minimal | 65 | none | legalised | +71 | 71 | 114 | 272 |
| ibex.minimal | 65 | yes | as it is | +17 | 31 | 75 | 183 |
| ibex.minimal | 65 | yes | legalised | +31 | 31 | 69 | 69 |
| cv32e40p.default | 67 | none | as it is | +51 | 51 | 76 | 168 |
| cv32e40p.default | 67 | none | legalised | +49 | 49 | 83 | 169 |
| cv32e40p.default | 67 | yes | as it is | +26 | 27 | 49 | 140 |
| cv32e40p.default | 67 | yes | legalised | +21 | 21 | 50 | 54 |

Without the free sites the buffer a gate drives alone is timed where the builder puts it; with them it is timed on the site the commit gives it. That one change takes the 90th percentile on the unlegalised placement from 147 to 75 ps on ibex.minimal and from 76 to 49 ps on cv32e40p.default, so the command uses the free sites: legalising without them still leaves 114 ps on ibex.minimal. With the sites the trial is later than the finished tree by a median of 17 to 31 ps.

**Measured: the legalised copy.** On ibex.full (1,322 gates, 63,428 registers) the free sites alone left an absolute error with a median of 107 ps, a 90th percentile of 192 ps and a largest of 452 ps against the finished tree; with `place.legalize` first they gave 57, 71 and 78 ps. The 90th percentile was above 100 ps, the rule fixed beforehand for building the trial on a legalised copy, and legalising took 0.3 s. The command now does it. The same measurement of the command, before and after the copy, on one placement of each design (sky130, finished tree from `place.legalize`, `cts.build`, `cts.refine`, propagated clocks, 8 threads, load average 17 to 24):

| Design | Period | Gates | Copy | Median absolute error | 90th percentile | Largest | Median error | `cts.annotate` CPU, peak memory |
|---|---|---|---|---|---|---|---|---|
| ibex.full | 20 ns | 1324 | no | 50 | 151 | 369 | -20 | 42.8 s, 622 MiB |
| ibex.full | 20 ns | 1324 | yes | 24 | 51 | 93 | -2 | 42.5 s, 648 MiB |
| ibex.minimal | 8 ns | 65 | no | 29 | 84 | 187 | +20 | 1.9 s, 203 MiB |
| ibex.minimal | 8 ns | 65 | yes | 36 | 72 | 72 | +34 | 1.5 s, 204 MiB |
| cv32e40p.default | 8 ns | 70 | no | 32 | 64 | 160 | -11 | 1.7 s, 214 MiB |
| cv32e40p.default | 8 ns | 70 | yes | 17 | 32 | 67 | +9 | 1.9 s, 216 MiB |

The CPU and the peak memory are those of the whole step, which includes reading the checkpoint; with and without the copy they agree within the noise of a loaded host. The copy takes the largest error down on every design and the 90th percentile down on every design; the median grows on ibex.minimal, where the shift of the trial against the finished tree is a near constant of +34 ps. That shift is the difference between the figures of the builder and the timer and the copy does not touch it.

**Measured: the flow.** The corpus flow with and without the step `gate_arrivals`, sky130, extracted wires, routed with 0 rule violations and with hold clean in all twelve runs, three periods per design, 8 threads, commit `1a39a43eb`. Final setup WNS in ps after the detailed route, plain / with the step, and the worst slack right after the clock tree (`timing_cts` start, ps):

| Design | Period | Final WNS | Final TNS (ns) | Worst slack after the tree |
|---|---|---|---|---|
| ibex.minimal | 7960 ps | -756 / -242 | -287.0 / -46.7 | -804 / -172 |
| ibex.minimal | 8000 ps | -531 / -432 | -130.1 / -162.5 | -825 / -361 |
| ibex.minimal | 8040 ps | -659 / -112 | -284.1 / -7.9 | -842 / -183 |
| cv32e40p.default | 7960 ps | -310 / -245 | -17.6 / -16.9 | -500 / -282 |
| cv32e40p.default | 8000 ps | -152 / -253 | -4.4 / -2.6 | -224 / -163 |
| cv32e40p.default | 8040 ps | -145 / -223 | -4.7 / -6.5 | -284 / -88 |

The median final WNS of ibex.minimal goes from -659 to -242 ps and its median TNS from -284.1 to -46.7 ns, for a median area of +1.7 % (+1.2, +1.7 and +2.3 %). On cv32e40p.default the median final WNS is 92 ps worse with the step (-152 plain, -245 with it), the median TNS goes from -4.7 to -6.5 ns, and the median area is +0.1 % (+0.1, -0.4 and +0.8 %). The worst slack right after the tree is better with the step in all six pairs. Between the repair after the tree and the final report the near-critical endpoints of cv32e40p.default (slack below 300 ps at `timing_cts`) lose about the same in both arms: the median loss is 102 / 100 ps at 7960, 24 / 20 ps at 8000 and 40 / 76 ps at 8040 (plain / with the step). The final figure is set by a few single nets: at 8000 ps the worst endpoint with the step is `instr_addr_o[25]` at -253 ps, 54 ps below the next, and the 100th worst endpoint has +30 ps; at 8040 ps it is the gate input `clock_gate_12_reg/GATE` at -223 ps. The WNS alone therefore does not rank the two arms on cv32e40p.default. The CPU time of `timing_gp` is 77 to 88 s plain and 181 to 243 s with the step on ibex.minimal (2.1 to 2.8 times: the repair has the paths into the gates to work on) and 61 to 84 s against 65 to 86 s on cv32e40p.default; `cts.annotate` itself takes 0.6 to 0.8 s of CPU on both.

On ibex.full (1,324 gates, one period, 20 ns, the same commit) the detailed route is stopped after row 14 of the repair, where the wire length no longer changes, and the wires are extracted with 720 and 943 rule violations left, so the row compares timing only. Plain / with the step:

| ibex.full at 20 ns | Plain | With the step |
|---|---|---|
| Worst slack after the tree | -578 ps | -401 ps |
| TNS after the tree | -441.5 ns | -136.0 ns |
| WNS on the extracted wires | -1224 ps | -1074 ps |
| TNS on the extracted wires | -1825.1 ns | -620.2 ns |
| Failing endpoints on the extracted wires | 8,430 | 4,204 |
| Cell area | 2,381,066 um2 | 2,378,547 um2 |
| CPU of `cts.annotate`, `timing_gp` and `timing_legal` | 1,800 s | 1,726 s |

Both arms meet the setup time after the repair that follows the tree; what is left comes from the difference between the planned and the extracted wires, and the worst endpoints of both are read data registers of the memories.

**What would change it.** A design whose trial error stays above 100 ps at the 90th percentile with the copy: the balance of the build is then read at the legal places, or the shift between the builder and the timer is calibrated. A legalisation that grows to a visible share of the step on a design of millions of cells (it is one serial pass): the copy then legalises by regions in parallel.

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

The trees of a level are built at once, each with arrays sized by its own sinks, so the peak beyond the database and timer is the threads times the largest tree, plus the built trees kept for the commit. At 16 threads the time targets are: `cts.build` without legalisation and the first timer update under 60 s on S and 4 min on A.

## Knobs

| Knob | Default | Source |
|---|---|---|
| `cts.cells` | none; an empty list is an error | flow files for sky130 |
| `cts.max_slew_ps` | unset: the Liberty `max_transition` of the cells; the kit data sets 400 on sky130 and 100 on ASAP7 | [@liberty-rm], measured above |
| `cts.limit_share` | 0.9 | proposed |
| `cts.skew_target_ps` | 0 | [@chao92] |
| `cts.max_detour_um` | 50 | proposed; measured above against 0 and 150 |
| `cts.max_buffer_move_um` | unset: no bound, the moves are reported (`CTS0028`, `CTS0020`) | a choice of the kit; measured above |
| `cts.cluster.size`, `cts.cluster.diameter_um` | 32, 60 | proposed |
| `cts.builder` | `level_cluster`; `greedy_dme` | measured above |
| `wire.clock_*`, `wire.clock_layer_range` | the timer's | [timing correlation](/design/timing/timing-correlation/) |
