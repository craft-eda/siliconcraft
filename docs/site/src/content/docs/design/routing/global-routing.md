---
title: Global routing
description: The GCell grid, the capacity model, 3D pattern routing, the maze, determinism, estimate mode and guides.
---

## Decision

Global routing follows CUGR [@cugr20]: a 3D GCell grid with capacity counted from free tracks, 3D pattern routing with layer assignment by dynamic programming over a Steiner tree, then 3D maze rip-up and reroute under negotiated congestion [@pathfinder95]. All of it is built in `sc-route`: the estimate (topology, 3D pattern routing with layer assignment, one rip-up pass; see [routing estimate](/design/routing/estimate/)), the maze and the negotiation (`route.global`), the stored result (`groute`) and the guide file (`io.write_guides`). The multi-level maze, guide patching, the guide source with overrides and the timing hooks are not built; for them this page is the design the code follows. Every default named "measured" is measured on the pinned designs of the [verification](/design/routing/verification/) page, and the measurement is recorded here when it exists.

```mermaid
flowchart TD
  net["Net pins"] --> topo["Topology: FLUTE or Prim-Dijkstra"]
  topo --> pat["3D pattern routing, layer DP"]
  pat --> est["Estimate: congestion map, layer lengths"]
  pat --> rrr["Rip-up and reroute: 3D A* with bucket queue"]
  rrr --> best["Best state restored"]
  best --> gr["groute extension"]
  gr --> guides["Guide source with guide patching"]
```

## Candidates

| Router | Core method | Strength | Weakness for us |
|---|---|---|---|
| FastRoute 1.0 to 4.0 [@fastroute06; @fastroute4-09] | FLUTE topology, congestion-driven edge shifting, pattern and monotonic routing, via-aware layer assignment | Fast; the basis of a widely used open router | 2D, then layer assignment loses layer information |
| BoxRouter 2.0 [@boxrouter2-07] | Box expansion, progressive ILP, negotiation | Good overflow on ISPD 2007 and 2008 | The ILP needs an external solver and is serial |
| NTHU-Route 2.0 [@nthuroute2-08; @nthuroute2-10] | History-based cost, adaptive multi-source multi-sink maze, rip-up order | Best overflow on ISPD 2008 at its time; clear cost schedule | 2D plus separate layer assignment |
| NCTU-GR 1.0 and 2.0 [@nctugr12; @nctugr2-13] | Simulated-evolution rip-up, bounded-length maze, multithreaded collision-aware routing | A parallel scheme we can make deterministic | 2D plus separate layer assignment |
| FGR [@fgr08], MaizeRouter [@maize08] | Lagrangian history cost (FGR), extreme edge shifting (Maize) | Simple, good wirelength | Older; serial |
| CUGR [@cugr20] | 3D pattern routing with layer DP, multi-level 3D maze, probabilistic resource model, guide patching | Built for detailed routability on ISPD 2018 and 2019; 3D from the start | The paper does not describe the parallel scheme; no timing awareness |
| GPU routers [@fastgr22; @gamer21; @ispd24gr] | Batched pattern routing and maze sweeps on GPU | 10x and more at scale | Need a CPU reference first |

Negotiated congestion is a Lagrangian relaxation of the capacity constraints with the history term as the multiplier; FGR [@fgr08] makes this explicit. We use the PathFinder form because its schedule is published and simple, and because integer history fits the determinism contract.

**Decision: 3D routing with layer DP from the start.** Evidence: layer choice drives wire RC for timing, and CUGR [@cugr20] reports detailed-routability-aware 3D routing on ISPD 2018 and 2019. Risk: the 3D maze is slower; the multi-level maze and bounded boxes address it. Revisit when: the comparison of 3D DP against a 2D route plus layer assignment ([@cola08]; see [extension points](/design/routing/extension-points/)) shows the 2D form gives equal guide quality at lower cost on the pinned designs.

## The grid and the capacity model

**The grid is a type with one sorted coordinate array per axis**, GCell boundaries in DBU, not a pitch: `sc_grid::TileGrid` (page [grid and capacity](/design/routing/grid-and-capacity/)). A uniform grid is the common case; DEF `GCELLGRID` with several patterns and coarsened grids use the same type. A `coarsen(fx, fy)` view merges GCells; `CapacityMap::coarsen` and `coarsen_sum` carry capacity and demand onto it, so the estimate and the multi-level maze can run on a coarser grid of the same design. Distances in the A* heuristic come from the coordinate arrays (prefix sums), never from a constant pitch. A GCell is one index type, `sc_grid::Tile` (`u32`, row by row); a GCell coordinate in the `groute` record is `u16` per axis.

**The grid comes from the DEF if it has one, else it is uniform.** The pitch is `route.gcell.tracks` times the pitch of the lowest routing layer above the pin layer (`met1`, 0.34 um on sky130). No published default exists for our floorplans. The default is to be measured on the pinned sky130 design (wirelength, overflow and runtime against size) and recorded here. Revisit when: that measurement gives a different default.

The grid has one plane per routing layer. The resource is the GCell on a layer, its free track length as `CapacityMap` counts it; a wire puts its length inside each GCell it crosses into that GCell's demand, along the layer's preferred direction. The capacity is CUGR's tracks per GCell [@cugr20]; counting the demand per GCell rather than per edge between two GCells is our choice. Wrong-way wires are not routed in global routing. See [routing estimate](/design/routing/estimate/#the-resource-is-the-gcell-on-a-layer) for the decision.

- **Capacity** per edge is the number of tracks of the layer that cross the edge, minus tracks fully blocked by routing blockages, cell obstructions, special wiring and fixed wires, with partial blockage counted by the free length fraction. `sc_grid::CapacityMap` builds it per GCell and layer from tracks, blockages, obstructions and special wiring; fixed regular wires and the reserve are not in it. A pin-access reserve per GCell on the two lowest routing layers, from pin counts, is subtracted. The reserve has the same aim as CUGR's detailed-routability-driven resource model [@cugr20]; its factor is a knob with a default to be measured on the pinned designs. Capacities are fixed point (`u32`, 1/256 track).
- **Demand** per edge is wires plus via demand. A via uses a fraction of the wire capacity of the GCells it sits in on both layers (CUGR's via cost model [@cugr20]).
- **History** per edge is fixed point and grows with overflow each rip-up iteration [@pathfinder95].
- **Layout** is a struct of arrays per layer, row-major per layer plane, so a GPU backend can take it as a resident view. A 3D edge takes 12.1 bytes, within a budget of 16.

## The global route result

`route.global` stores the global route as the extension `groute`, with two checkpoint sections, each a format byte and a canonical postcard encoding:

- `groute.grid`: the GCell boundaries per axis in DBU, the routing layers (name and direction) and the pin layer as an index into them;
- `groute.nets`: per routed net, by net row in ascending order, its wires (layer, row or column, first and last GCell, from GCell centre to GCell centre), its vias (lower layer, GCell) and the GCells of its pins, as offsets into three lists.

A pattern-routed net is stored in the same form: its pattern legs between GCell centres, merged per layer and line, and one via per layer crossed at each bend and in each stack (between routing layers; the levels from the pin layer up to the lowest routing layer follow from the pin GCells). Compaction renumbers the nets and drops the route of a dropped net. The command provides the fact `global_routed`; every command that moves or resizes a cell or changes a net invalidates it, so a stale route is never read as current. The reader checks the format byte, the canonical form, the offsets and that every layer and GCell lies inside the grid. A wire takes 8 bytes, a via 6 and a pin GCell 4, plus 12 bytes of offsets per net. The optional `groute.patterns` section (the pattern record of nets that the maze did not reroute, so their RC keeps the DBU geometry of the estimate) is not built.

**Decision: store the global route.** Evidence: resume between `route.global` and `route.detailed` needs no reroute, timing (`timing.wire = groute`) and the GUI read it, and it is the guide source; the size is bounded at about 128 bytes per net. Revisit when: at design A scale recomputing the global route costs less than holding and loading it.

## Topology and pattern routing

1. **Topology.** A `TopologySource`: FLUTE [@flute08] for nets below the criticality threshold `route.timing.pd_threshold`, Prim-Dijkstra [@pd18] for critical nets, and the stored topology for clock nets in `ctree`. The code is the existing port in `sc-steiner`. The tree is built on the DBU pin points and then mapped onto the grid: each node goes to the GCell that holds it, and a tree edge inside one GCell is a local edge with no wire demand. A net above `route.max_degree` uses net breaking. See [topology](/design/routing/estimate/#topology) on the estimate page.
2. **3D pattern routing.** Each tree edge is an L in the first pass; a pattern rip-up pass reroutes the nets on overflowed edges with L and Z shapes (FastRoute's pattern set [@fastroute06]), Z on by default (`route.estimate.z`). Layers are chosen by a bottom-up DP over the tree that minimises wire, via and congestion cost, with the via stack to each pin included [@cugr20]. Layer assignment happens in this pass.

**Decision: the Steiner code lives in `sc-steiner`.** Evidence: routing should not depend on the timer, and placement may need the trees; one implementation serves timing and routing. No maintained Rust crate for rectilinear Steiner minimal trees was found. Revisit when: a maintained crate with a published-algorithm match appears.

## Layer assignment stage

Layer choice is one implementation of a `LayerAssign` stage trait. A second implementation runs on stored `groute` after rip-up and reroute: a timing-driven incremental pass that moves wires of critical nets to lower-resistance layers under congestion and detour limits, as TILA [@tila15]. It is off by default until measured. The same trait lets a 2D route plus separate layer assignment ([@cola08]) run as a comparison, on a 2D view of the grid. The criticality provider has a `refresh` that the router calls between rip-up phases and before the post-pass, so slack computed on current global routes replaces the pre-route estimate.

## Cost model

Costs come from the `CostModel` trait, which returns integer multipliers per DBU of wire from the capacity, the demand and the history of a GCell on a layer, and a via cost; it reports the largest step (`max_step`) and the largest multiplier (`max_unit`). Two implementations exist: `LogisticCost`, CUGR's logistic resource cost [@cugr20] of the estimate, and `NegotiatedCost` of rip-up and reroute.

**Decision: the negotiated cost is (base + history) times present.** This is the PathFinder form [@pathfinder95]: one DBU of wire costs `(b + h) p`, where

- `b` is the logistic cost of the estimate (`route.estimate.congestion_weight`, `slope`), which already rises as a GCell runs out of free tracks, so near-full GCells are avoided before they overflow;
- `h` is the history of the GCell on the layer, which grows after every iteration by `route.global.history_step` times its overflow in tracks and never falls (capped at 4096 times the empty cost);
- `p = 1 + present * o`, where `o` is the overuse in tracks the GCell would have with one more track of wire, and `present` is `route.global.present_start` times `route.global.present_growth` to the power of the iteration less one.

All terms are exact integers (1/256 per DBU, 1/256 track); the product is held at 2^16 times the empty cost and the maze counts the steps held there (metric `route.global.saturated`, 0 on every run below). A via costs `route.estimate.via_um` of empty wire. The constants have no published source for our resource model: 0.5, 1.5 and 1 are our own (`proposed`); the runs below are their evidence. NTHU-Route 2.0's history cost [@nthuroute2-10] is the alternative implementation. Per-layer shaping of the base cost is not built. Revisit when: the cost schedule comparison on ISPD 2008 and ISPD 2018 favours another implementation, or a sweep of the three constants on the pinned designs gives less wire at equal overflow.

## The maze

Nets that cross an overflowed GCell and layer are ripped up and rerouted by 3D A* search [@astar68] inside a box: the box of their pin GCells grown by `route.global.margin` (2) plus `route.global.margin_growth` (2) GCells per earlier maze route of the net, at most `route.global.margin_max` (10), the bounded box of NTHU-Route 2.0 and NCTU-GR 2.0 [@nthuroute2-10; @nctugr2-13]. A box above `route.maze.max_nodes` nodes (GCells times layers, 4 million) shrinks its margin; a net whose pin box alone is larger keeps its route (note `RTE0010`). The whole net is ripped up; rerouting only the overflowed two-pin connections [@nctugr12] and the multi-level maze on a coarsened grid [@cugr20] are not built.

- **Graph.** The nodes are the GCells of the box on every routing layer; neighbours come from the node index and no graph is built. A wire step goes from GCell centre to GCell centre along the layer's direction and costs the length it puts into each of the two GCells times their multiplier; a via goes one layer up or down. Maze costs are the pattern costs shifted right so that a step through an empty GCell costs about 16.
- **Integer costs and the bucket queue.** A Dial bucket queue [@dial69]: a ring of buckets over the keys from the current one (a power of two above twice the largest step, at most 4096) and a heap for keys beyond the ring, so the order stays exact whatever the step. A reset clears only the buckets it used.
- **Heuristic.** The distance to the aimed pin GCell as the sum of the cheapest step costs along each axis, from prefix sums over the GCell centres, never a constant pitch. Every step costs at least its cheapest form, so the heuristic is admissible and consistent; the tests check the cost of every two-pin route against an independent Dijkstra.
- **Multi-source, multi-sink.** The tree grows one pin at a time [@nthuroute2-10]. The first search starts at the GCell of pin 0 on every layer at the cost of the via stack from the pin layer; each later search starts from the tree nodes whose heuristic is within 8 cheapest steps of the least, aims at the unconnected pin nearest to the pin connected last (above 1024 pins, at the first in column, row order), and stops at the first unconnected pin GCell it reaches, after the via stack down to the pin layer. A pin GCell a path crosses is connected. The stack of every pin from the lowest routing layer up to the route is stored as vias.
- **Search state** lives in per-task arrays of the box, 24 bytes per node (cost, parent, two epochs, tree mark), reset by epoch counters, never cleared.
- **Tie rule.** Among equal costs a node keeps the parent with the smaller node index, and the queue pops the last pushed node of a bucket first, so the route is a pure function of the net, the box and the costs.

**Decision: an own A* with a bucket queue, not a graph crate.** Evidence: the grid is implicit and costs are small integers. Checked on crates.io on 2026-11-06: `bucket_queue` 2.0.0 was last released in 2018 and is generic over a `Vec` of queues, with no ring; `pathfinding` 4.16.0 (already in the workspace) hashes visited states and allocates per search; `petgraph` needs an explicit graph, which costs gigabytes for 160 million edges; `radix-heap` is unmaintained; `priority-queue` fails the licence check. The queue is about 80 lines. Revisit when: measurement shows the queue limits speed.

**Stop and best state.** The iterations stop when no overflow is left, after `route.global.patience` (5) iterations in a row without a better state, or at `route.global.iterations` (30); overflow left is the warning `RTE0009`. The best state seen is kept: a copy of the demand and of the maze routes whenever an iteration improves on it, restored at the end. "Best" is the lexicographic order of total overflow, largest overflow of one GCell and layer, then demand plus `route.estimate.via_um` times the vias. The order and the constants are our own, with no published numbers; divergence detection beyond the patience is not built.

## Determinism and the scheduler

The net order is a pure function of the data: search box half-perimeter (of the pin GCells) ascending, then net ID; the criticality bucket is not built. Batches of disjoint boxes are the scheduler of both the estimate's rip-up pass and the maze, behind one batcher; the scheduler trait is not built.

- Walk the order within a window of the next 512 pending nets. A net joins the batch if its box (in blocks of 8 by 8 GCells for the estimate, 2 by 2 for the maze) is disjoint from the box of every net already in the batch and of every earlier net still pending. The scan is O(window) per batch, and batch formation reads no thread count.
- A net reads and writes the demand inside its box only (no via demand), so the nets of a batch routed in parallel see exactly the costs they would see one by one in order, and a batch equals one-by-one routing in the fixed order (tested with a window of 1). Demand is integer and added and taken with atomic operations; the history is read only during an iteration. The result is bit-identical at any thread count (tested at 1, 2 and 8 threads, and on the measured designs at 1 and 8).
- Each iteration's scans (overflow and history, the nets to rip up) run in parallel over chunks; the new maze routes are merged into the store in net order after the iteration.

**Decision: batches of disjoint boxes, fixed net order, frozen costs per batch.** Evidence: NCTU-GR 2.0 and FastGR use collision-aware batching [@nctugr2-13; @fastgr22]; a batch formed from the fixed order alone makes the result independent of the thread count. Measured: on Ibex on `met1` to `met3` (below) the maze batches hold 1 to 2 nets on average, because the rerouted nets crowd the congested GCells and an earlier pending net blocks every later one it meets; the run takes the same time at 1 and 8 threads. A batch that lets a later net pass an earlier pending one (the batches then fix the order) gave larger batches but converged later on that design (zero overflow after 15 iterations against 13, with more wire) and no faster, so it is not used. Revisit when: the comparison of batches against overlapping partitions, or a measured scheduler that parallelises the late iterations, gives the same result at a lower time.

## Estimate mode and the reroute API

`route.estimate` runs topology and pattern routing, with one pattern rip-up pass. It has no maze and writes nothing to the design. The [routing estimate](/design/routing/estimate/) page holds its decisions; its outputs are:

- per-layer demand and capacity per GCell (the congestion map);
- the ACE congestion metric of GLARE [@glare12] (the average congestion of the x percent most congested edges, for x = 0.5, 1, 2, 5) as metrics;
- per net, the length per layer and the via count.

The estimate may run on a coarsened grid (`route.estimate.coarsen`, default 1, to be measured).

**The engine API.** One stateful `GlobalRouter` over a `PlacedView` has `reroute(view, dirty, mode) -> Estimate`, where `mode` is `estimate` (pattern only) or `full` (pattern plus maze rip-up and reroute of the dirty nets). The optimisation loop calls `estimate` after a batch of moves through a trait that `sc-app` implements, as placement does for timing; ECO routing and post-optimisation clean-up call `full`. `Estimate` can carry per-layer, per-length-bin wire R and C statistics, so a calibrated-table wire model for timing can be compared with per-net `groute` RC. No command exists per loop iteration.

The router keeps its grid and a route record per net between calls. An `estimate` call is exact: the first pass of every net depends only on the net and the capacity, so a call reroutes the first pass of the dirty nets and replays the rip-up pass over every net on an overflowed edge, and the result is bit-identical to a full estimate on the same placement. See [engine API and incremental update](/design/routing/estimate/#engine-api-and-incremental-update).

**Placement feedback.** The estimate gives placement a demand and capacity grid per layer in fixed point, aligned to the GCell grid. Placement turns it into cell inflation (RePlAce's routability mode [@replace19]) or a smooth demand term. RUDY [@rudy07] is the router-free fallback and costs one pass over nets. The router map must correlate with RUDY on congestion-free designs and must predict the full router's overflow better than RUDY does.

**Decision: ship the estimate before the full router.** Evidence: it unblocks routability-driven placement and the optimisation loop early and builds the grid, capacity model and topology the router needs. Revisit when: the estimate cannot share the grid with the router.

## Timing hooks

`sc-route` does not depend on `sc-timing`. It defines a criticality provider trait; `sc-app` implements it with the timer. Criticality per net is the placement definition.

- **Topology.** Critical nets get a Prim-Dijkstra tree [@pd18] (radius trade-off `route.timing.pd_alpha`), others FLUTE.
- **Order.** Critical nets route first and are ripped up last. A timing-guarded reroute refuses to lengthen the source-to-sink path of a critical net by more than `route.timing.guard` percent.
- **Layer assignment.** The layer DP cost of a critical net adds criticality times the Elmore term (layer resistance times downstream capacitance) of TILA [@tila15], so long critical wires go to low-resistance upper layers.
- **Crosstalk.** A coupling estimate per edge, the demand of critical nets over capacity on the same edge; a critical net pays `route.xtalk.weight` times the neighbour demand, following Ho et al. [@ho05xtalk]. Off by default until it correlates with extracted coupling.
- **Extraction estimate.** `timing.wire = groute` is a `NetWireSource` of the timer. A pattern route gives its RC tree on the DBU tree with each leg on the layer the DP chose (Rule P); a maze route in a stored `groute` gives wires between GCell centres plus DBU pin stubs (Rule G). Unit R and C per layer come from an `RcModel`, via R from the via definitions. Elmore and Ceff then run as for Steiner trees. See [RC per net](/design/routing/estimate/#rc-per-net).

The threshold and the guard have no published source and are measured. Revisit when: correlation with post-route extraction shows the hooks do not pay.

## Guides

`io.write_guides` writes the stored route in the ISPD 2018 guide format [@ispd18dr], which detailed routers read: per routed net with two or more pins its name as the DEF writer writes it, `(`, one line `x1 y1 x2 y2 layer` per rectangle in DBU, and `)`. A net's guides are the GCells each of its wires runs through on the wire's layer, the GCell of each via on both of its layers and the GCell of each pin on the lowest routing layer, sorted by layer and corner without repeats. The writer does not read its output back; a hand test fixes the text. Not built: CUGR's guide patching (pin regions, long single-layer runs, overflowed GCells get neighbours) [@cugr20], the `GuideSource` with a stored override, and a guide reader (the reader of a format needs its inventory and construct table).

## Clock-first routing

`route.global` and `route.detailed` accept a net subset, `nets`. With `nets=clock` they route only the clock nets that the `ctree` extension lists, with their routing rules, before any data net. The flow runs this between CTS refinement and data optimisation:

```mermaid
flowchart TD
  cts["cts.build or cts.adopt, then cts.refine"] --> cg["route.global nets=clock"]
  cg --> cd["route.detailed nets=clock"]
  cd --> opt["opt.*: useful skew moves, hold repair"]
  opt --> rg["route.global: the remaining nets"]
  rg --> rd["route.detailed: the remaining nets"]
```

- **Guides.** A clock net follows the planned topology of its tree: the `ctree` embedding is its stored guide override, so the router follows the tree that CTS timed.
- **Rules.** A clock net uses the routing rule that `ctree` stores per node or level (wider wires, more spacing, shielding when the rule asks for it). A rule the router does not honour is a warning that names the rule and the net, as for every rule.
- **Fixed after routing.** Routed clock wires stay in the database. A later call without `nets` routes the remaining nets around them as obstacles and does not rip them up. A step that edits a clock net invalidates its wiring through the usual facts, and `route.eco` reroutes it.
- **Timing.** Once clock nets are routed, `timing.wire = groute` or extraction replaces the planned topology for those nets.
- **Facts.** A call with a subset does not provide `global_routed` or `routed`; those facts mean every net is routed. The subset call records which nets it routed, and the later full call completes the facts.

**Decision: clock nets route first, by subset.** Evidence: clock skew depends on the wires the clock nets get; routing them first with their rules, before data nets compete for tracks, keeps the routed tree close to the planned one. A subset on the existing commands needs no new command. Revisit when: the post-route skew experiment with and without clock-first routing shows no gain.

## GPU

The grid is a struct of arrays with integer costs. A later GPU backend of the pattern-routing kernel [@fastgr22; @ispd24gr] and of the maze [@gamer21] must be bit-identical to the CPU reference. The kernel trait exists from the first stage with the CPU backend only. Revisit when: the CPU gates pass.

## Budgets (targets)

At 16 threads on design S: the estimate is O(P log P) for topologies plus O(E L^2) for pattern DP (E tree edges, L layers), with a target under 60 s and under 5 s for an incremental call touching 1 percent of nets. `route.global` has a target under 15 minutes to zero overflow on a design the pinned table shows routable. Work-unit budgets per phase count pattern-routed edges, maze node pops and rip-up iterations; cancellation is checked at batch boundaries and a cancelled command commits nothing. These are targets, not gates, until a budget measurement sets gates.

## Evidence

### Against OpenROAD's global router

`cargo xtask bench route-eval` (`nix develop .#ref`) runs our `route.global` and OpenROAD's `global_route` on the same placed DEF, each under `measure` twice: reading its inputs only, and reading and routing, so the routing memory is the difference of the two peaks. Our side: `lib.load`, `io.read_placed_def`, `route.global` (GCells of 6.9 um, pins on `li1`, default knobs) and `io.write_guides`. OpenROAD's side: the platform LEF and Liberty files, the DEF, the SDC, then the platform setup [@orfs-sky130hd-fastroute] and `global_route -allow_congestion`. Wire length is between GCell centres and in OpenROAD's reported form (one GCell side added per straight run; see [the estimate](/design/routing/estimate/#wirelength-against-openroad)); rho is the per-net rank correlation of the length between GCell centres. Vias: ours count every via level, the stacks from the pin layer included; OpenROAD's are its final via count. Times are the wall time of the routing step (`live.jsonl`) and of `global_route` in the script; memory is the peak of the routing run less the reading run. 8 threads, load average 13 to 35 on a 28-core host.

On `met1` to `met5` OpenROAD derates every layer by its platform adjustment (20 to 49 % of the tracks) and we do not, so the capacities differ; no placement overflows on either side.

| Placement | Wire between centres, ours / OpenROAD | Reported form | Vias | rho | Iterations, maze nets | Time ms | Memory MiB |
|---|---|---|---|---|---|---|---|
| serial_link, our flow | 400 678 / 392 403 (+2.1 %) | 590 856 / 579 262 (+2.0 %) | 70 334 / 73 292 | 0.970 | 2, 284 | 193 / 1 048 | 13 / 173 |
| serial_link, ORFS without repair | 301 240 / 290 414 (+3.7 %) | 483 842 / 470 359 (+2.9 %) | 67 442 / 70 905 | 0.966 | 1, 11 | 346 / 861 | 18 / 168 |
| serial_link, ORFS with repair | 314 502 / 304 773 (+3.2 %) | 500 416 / 488 755 (+2.4 %) | 68 203 / 72 864 | 0.968 | 2, 26 | 97 / 560 | 17 / 168 |
| serial_link, our flow at density 1.0 | 403 045 / 393 617 (+2.4 %) | 593 871 / 581 656 (+2.1 %) | 70 244 / 73 601 | 0.972 | 2, 272 | 124 / 926 | 13 / 173 |
| Ibex, our flow | 547 764 / 574 073 (-4.6 %) | 819 872 / 856 994 (-4.3 %) | 100 566 / 117 656 | 0.975 | 5, 807 | 352 / 2 948 | 7 / 244 |
| Ibex, ORFS with repair | 660 692 / 646 778 (+2.2 %) | 968 121 / 956 340 (+1.2 %) | 106 430 / 123 693 | 0.977 | 2, 124 | 318 / 2 093 | 9 / 251 |
| Ibex, our flow at density 1.0 | 553 868 / 568 629 (-2.6 %) | 825 749 / 851 957 (-3.1 %) | 101 874 / 118 224 | 0.975 | 4, 596 | 229 / 3 764 | 7 / 253 |

The congested cases route the same placements on fewer layers with OpenROAD's adjustment set to 0 (`--max-layer`, `--layer-adjustment 0`), so both routers see the full tracks. Overflow is in tracks summed over GCells and layers (ours: demand over the GCell side less the free tracks):

| Placement, layers | Overflow, ours / OpenROAD | Wire between centres | Reported form | Vias | rho | Iterations | Time ms | Memory MiB |
|---|---|---|---|---|---|---|---|---|
| Ibex, our flow, `met1` to `met3` | 0 / 0 | 577 323 / 592 503 (-2.6 %) | 863 494 / 871 084 (-0.9 %) | 95 564 / 109 763 | 0.965 | 13 | 1 730 / 2 441 | 9 / 222 |
| Ibex at density 1.0, `met1` to `met3` | 0 / 0 | 575 520 / 592 186 (-2.8 %) | 858 041 / 870 456 (-1.4 %) | 96 071 / 110 069 | 0.967 | 8 | 875 / 1 638 | 6 / 218 |
| Ibex, our flow, `met1` and `met2` | 174 in 300 GCells / 1 732 in 913 GCells | 638 067 / 727 350 (-12.3 %) | 936 706 / 1 076 980 (-13.0 %) | 93 352 / 121 031 | 0.965 | 29 (kept 24) | 33 904 / 31 203 | 8 / 243 |
| serial_link, our flow, `met1` and `met2` | 0 / 0 | 407 438 / 395 770 (+2.9 %) | 598 886 / 584 140 (+2.5 %) | 69 171 / 70 915 | 0.968 | 6 | 182 / 1 317 | 13 / 168 |

On `met1` and `met2` Ibex cannot be routed without overflow by either router; ours leaves a tenth of OpenROAD's overflow with 12 % less wire. OpenROAD's `global_route` runs on several threads there (58.8 s CPU in 31.9 s); ours on one in effect (34.0 s CPU).

**Decision: the margin stops growing at 10 GCells (`route.global.margin_max`).** Evidence: on Ibex on `met1` and `met2` without the cap the late iterations search ever larger boxes for the few nets that keep their overflow: 45.7 tracks of overflow in 142 GCells, 670 268 um between centres and 93 815 vias in 71.3 s; with the cap 174 tracks in 300 GCells and 638 067 um in 33.9 s. The cap halves the time on the hardest case and changes nothing on the others (their nets stop below it). Revisit when: a schedule that grows the box only for the nets on the remaining overflow keeps both.

The length between GCell centres is within 4 % of OpenROAD's on every placement and the per-net rank correlation is 0.965 to 0.977; where OpenROAD's derated capacity makes it detour (Ibex, our placements) ours is shorter. The remaining difference on the uncongested placements is the tree rule of the estimate (see [the estimate](/design/routing/estimate/#the-tree-rule)). Ours uses 4 to 22 % fewer vias, is faster on every placement and adds 6 to 18 MiB to the reading run against OpenROAD's 168 to 253 MiB.

### Threads

The same results at 1 and 8 threads, with the time and peak memory of the routing run (`bench route-eval --ours-only`, load average 16 to 27):

| Placement | Route ms at 1 / 8 threads | Peak MiB at 1 / 8 | Process CPU s at 1 / 8 |
|---|---|---|---|
| serial_link, our flow | 261 / 128 | 79 / 82 | 0.5 / 0.3 |
| Ibex, our flow | 347 / 236 | 87 / 95 | 0.5 / 0.5 |
| Ibex, our flow, `met1` to `met3` | 1 826 / 1 752 | 88 / 93 | 1.9 / 2.0 |

The serial parts per iteration are the merge of the new maze routes into the store (linear in the maze routes) and the copy of the demand when a state improves (linear in the GCells and layers), both small next to the searches. The searches of the late iterations of a congested design run nearly one net per batch (see the scheduler above), so that design gains nothing from threads yet.

### Memory bound

Beyond the estimate (see [the estimate](/design/routing/estimate/#scale-and-hierarchy)): the history, 4 bytes per GCell and layer; the best state, one more demand map and maze store; 1 byte of reroute count per net; per maze-routed net 12 bytes of offsets, 8 per run and 6 per via; per task one search state of at most `route.maze.max_nodes` nodes at 24 bytes each plus the queue. The stored `groute` adds 8 bytes per wire, 6 per via, 4 per pin GCell and 12 per net.

### Tests

`sc-route` `tests/it/maze.rs`: the units of the grid; a two-pin net on the lowest horizontal layer, history moving a route to an upper layer, a three-pin tree grown from the nearest pin, all by hand (runs, vias, lengths, via counts); the cost of 200 random two-pin routes against an independent Dijkstra on random demand, history and via costs; 300 random multi-pin routes connected and reaching the lowest layer at every pin. `tests/it/router.rs`: the negotiation resolving two nets on one row by hand, the warning `RTE0009` without iterations, a net at exactly full capacity not ripped up, the present factor of each iteration, overflow halved on a congested case, the best state restored, maze batches against one net at a time, 1, 2 and 8 threads, and a `full` reroute after moves equal to a fresh route with exactly the changed nets reported. `cost.rs`: the negotiated multiplier by hand. `sc-app`: the `groute` record round trip and its rejections, compaction, the guide text of a hand route, and `route.global` with `io.write_guides` on the 20-cell sky130 DEF (iterations, metrics, undo, guide file, 1 and 8 threads).

Mutations that fail them: no best-state restore, the history left out of the cost, a doubled (inadmissible) heuristic, pin stacks not stored as vias, the rip-up set at or above capacity, a merge that keeps the old maze route, a changed list that keeps unchanged maze nets, a present factor that never grows, a guide via on one layer, and a compaction that keeps the old net rows.
