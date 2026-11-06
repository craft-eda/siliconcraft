---
title: Global routing
description: The GCell grid, the capacity model, 3D pattern routing, the maze, determinism, estimate mode and guides.
---

## Decision

Global routing follows CUGR [@cugr20]: a 3D GCell grid with capacity counted from free tracks, 3D pattern routing with layer assignment by dynamic programming over a Steiner tree, then 3D maze rip-up and reroute under negotiated congestion [@pathfinder95]. The estimate part is built in `sc-route` (topology, 3D pattern routing with layer assignment, one rip-up pass; see [routing estimate](/design/routing/estimate/)); the maze, the stored result and the guides are not, and for them this page is the design the code follows. Every default named "measured" is measured on the pinned designs of the [verification](/design/routing/verification/) page, and the measurement is recorded here when it exists.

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

The global route is a checkpointed extension, `groute`, with the grid (and the capacity model version) and, per net, a list of wires and vias in GCell coordinates. It names nets by row and compaction remaps it. A wire is a layer and two `u16` GCell points; a via is a layer and one point. A larger grid than 65535 GCells per axis is an error naming the axis. An optional `groute.patterns` section keeps the pattern record of nets that the maze did not reroute, so their RC keeps the DBU geometry of the estimate.

**Decision: store the global route.** Evidence: resume between `route.global` and `route.detailed` needs no reroute, timing (`timing.wire = groute`) and the GUI read it, and it is the guide source; the size is bounded at about 128 bytes per net. Revisit when: at design A scale recomputing the global route costs less than holding and loading it.

## Topology and pattern routing

1. **Topology.** A `TopologySource`: FLUTE [@flute08] for nets below the criticality threshold `route.timing.pd_threshold`, Prim-Dijkstra [@pd18] for critical nets, and the stored topology for clock nets in `ctree`. The code is the existing port in `sc-steiner`. The tree is built on the DBU pin points and then mapped onto the grid: each node goes to the GCell that holds it, and a tree edge inside one GCell is a local edge with no wire demand. A net above `route.max_degree` uses net breaking. See [topology](/design/routing/estimate/#topology) on the estimate page.
2. **3D pattern routing.** Each tree edge is an L in the first pass; a pattern rip-up pass reroutes the nets on overflowed edges with L and Z shapes (FastRoute's pattern set [@fastroute06]), Z on by default (`route.estimate.z`). Layers are chosen by a bottom-up DP over the tree that minimises wire, via and congestion cost, with the via stack to each pin included [@cugr20]. Layer assignment happens in this pass.

**Decision: the Steiner code lives in `sc-steiner`.** Evidence: routing should not depend on the timer, and placement may need the trees; one implementation serves timing and routing. No maintained Rust crate for rectilinear Steiner minimal trees was found. Revisit when: a maintained crate with a published-algorithm match appears.

## Layer assignment stage

Layer choice is one implementation of a `LayerAssign` stage trait. A second implementation runs on stored `groute` after rip-up and reroute: a timing-driven incremental pass that moves wires of critical nets to lower-resistance layers under congestion and detour limits, as TILA [@tila15]. It is off by default until measured. The same trait lets a 2D route plus separate layer assignment ([@cola08]) run as a comparison, on a 2D view of the grid. The criticality provider has a `refresh` that the router calls between rip-up phases and before the post-pass, so slack computed on current global routes replaces the pre-route estimate.

## Cost model

Edge costs come from a `CostModel` trait that returns integer costs. Nonlinear terms (CUGR's logistic resource cost, present-congestion growth) are integer lookup tables indexed by demand, capacity and iteration, so they stay exact and cheap. The model reports the largest cost one step can add (`max_step`), timing terms included. PathFinder, NTHU-Route 2.0 and CUGR schedules are implementations of the same trait, compared on the pinned designs.

**Decision: edge cost is (base + history) times present.** This is the PathFinder form [@pathfinder95]. Base is the length cost (plus the via cost on via edges), history only grows by the edge's overflow each iteration, and present grows with the edge's overuse and with the iteration. CUGR's logistic resource cost [@cugr20] replaces the present term once overflow is near zero, so near-full edges are avoided before they overflow. NTHU-Route 2.0's history cost [@nthuroute2-10] is the alternative. Low layers get a higher base cost for long wires (per-layer shaping, a knob measured on the pinned designs). Constants are copied from the cited papers when implemented and recorded here; constants with no published source are measured. Revisit when: the cost schedule comparison on ISPD 2008 and ISPD 2018 favours another implementation.

## The maze

Nets that cross an overflowed edge are ripped up and rerouted by 3D A* maze routing [@astar68] inside a bounded box: the net's box grown by `route.maze.margin` GCells, grown again each time the net is rerouted (the bounded box of [@nthuroute2-10; @nctugr2-13]). A large box routes on a coarsened grid first (CUGR's multi-level maze [@cugr20]). Early iterations rip up whole nets, later ones only the overflowed two-pin connections (NCTU-GR's phased granularity [@nctugr12]).

- **Integer costs and the bucket queue.** Costs are `u32` fixed point. The queue is a Dial bucket queue [@dial69] with `max_step + 1` buckets, so it is exact. Saturation at `u32::MAX` is a reported metric, never silent. The grid is implicit: neighbours are computed from the GCell index and no graph is built. The heuristic is the Manhattan distance to the nearest target box times the minimum unit cost, plus the minimum via cost to reach the target layer range. It is admissible, so A* stays optimal under the cost.
- **Multi-source, multi-sink.** The search starts from the whole routed part of the net and stops at any unrouted pin GCell; the tree grows one pin at a time [@nthuroute2-10].
- **Search state** lives in per-thread arrays of at most `route.maze.max_nodes` nodes, reset by an epoch counter. A net whose box exceeds the cap routes on the coarse grid only, or in a serial phase with one shared buffer.
- **Tie rule on paths.** Among paths of equal cost the result is the one whose sequence of GCell indices from the target back to the source is lexicographically smallest. The CPU A* implements it by parent choice (on equal cost, keep the smaller parent index). A GPU sweep ([@gamer21] is a sweep, not A*) implements the same rule, so both give the same path, not only the same cost.

**Decision: an own A* with a bucket queue, not a graph crate.** Evidence: the grid is implicit and costs are small integers. `pathfinding` hashes visited states and allocates per search; `petgraph` needs an explicit graph, which costs gigabytes for 160 million edges; `radix-heap` is unmaintained; `priority-queue` fails the licence check. A bucket queue is about 50 lines, and `pathfinding::dijkstra` is the test oracle on small grids. Revisit when: measurement shows the queue limits speed.

**Stop and best state.** The stop is total overflow zero, `route.global.iterations` reached (a warning), or no improvement of (overflow, wirelength, vias) for `route.global.patience` iterations. The best state seen is kept and restored. "Best" is the lexicographic order of total overflow, maximum overflow, then wirelength plus a via weight times vias. This is an engineering choice with no published numbers; its constants are measured.

## Determinism and the scheduler

The net order is a pure function of the data: criticality bucket descending, search box half-perimeter ascending, then net ID. The scheduler is a trait. The determinism contract is stated on the trait: any scheduler gives the batch-synchronous result at any thread count.

The first implementation forms batches of nets with disjoint boxes, as in collision-aware routing [@nctugr2-13; @fastgr22].

- Walk the order within a lookahead window of the next `route.global.lookahead` unrouted nets. A net joins the current batch if its search box, grown by one GCell on every side, is disjoint from every grown box in the batch (tested on an occupancy bitmap of tiles of `route.global.tile` GCells). The batch closes at `route.global.batch` nets or at the end of the window. The scan is O(lookahead) per batch. Batch formation reads no thread count.
- Nets of a batch route in parallel against the costs at the start of the batch. Because grown boxes are disjoint, no edge (via demand included) is read or written by two nets of one batch, so each net sees the costs it would see if the batch ran serially in net order. Demand updates commit in net order. The result is bit-identical at any thread count. A search that needs a bigger box fails inside the batch and is retried in a later batch with the grown box; the retry is part of the order.
- The batch uses the kernel's `try_map`; the commit is a plain loop in net order.
- Pattern routing has no interaction between nets in one pass: all nets are pattern-routed against the same start costs, demand is added in fixed point, then a second pass reroutes nets on overflowed edges in order. This is the GPU-friendly step [@fastgr22] and the core of the estimate.

**Decision: batches of disjoint boxes, fixed net order, frozen costs per batch.** Evidence: NCTU-GR 2.0 and FastGR use collision-aware batching [@nctugr2-13; @fastgr22]; a batch formed from the fixed order alone makes the result independent of the thread count. Revisit when: the comparison of batches against overlapping partitions on ISPD 2024 scale designs favours partitions with the same contract.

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

Detailed routing reads route guides through a `GuideSource`. The default source derives them from `groute`: per net per layer, the GCell rectangles it uses, patched by CUGR's guide patching (pin regions, long single-layer runs, overflowed GCells get neighbours) [@cugr20]. An optional stored override table lets user or hotspot guides replace the derived ones for chosen nets. Derived guides are not stored. `io.write_guides` writes them in the ISPD 2018 guide format [@ispd18dr] so an external detailed router can use them.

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
