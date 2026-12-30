---
title: Routing estimate
description: route.estimate and the engine behind it, the pass structure, the exact incremental replay, RC per net, and the wire sources it serves to timing and synthesis.
---

## Decision

`route.estimate` is one fast, deterministic, incremental routing estimate on a placed design, committed or a trial overlay. It gives a per-layer congestion map with ACE metrics [@glare12], and per net the length per layer, the vias and an RC tree. The same engine object, a `GlobalRouter`, stays alive across placement and optimisation moves. It shares the grid, the capacity model, the topology and the pattern code with `route.global`, so the global router adds the maze, not a second model. Every default named "measured" is set by the experiment named in the table at the end of the page.

What is built (`sc-route`, the command `route.estimate` in `sc-app`) and what is not:

| Part | State |
|---|---|
| Grid and capacity | Built: the tile grid and `CapacityMap` of `sc-grid`, square GCells of the `tile_um` parameter, `route.estimate.coarsen` on top, and the capacity reserve for pins and local wiring (uniform 0.9 by default, `route.estimate.reserve_*`, see [global routing](/design/routing/global-routing/#the-capacity-the-router-plans-with)). Not built: the GCell grid from the DEF `GCELLGRID`, `route.gcell.tracks`, an access-point count in the reserve, power grid blockage from a plan |
| Topology | Built: `TopologySource` with the trees of `sc-steiner` (FLUTE up to `timing.pd_degree` pins, Prim-Dijkstra above). Not built: the criticality split and `given` |
| Pattern routing and layers | Built: `LayerAssign` with the dynamic program over L, straight and local edges in the first pass and L and Z in the rip-up pass, via stacks at nodes and pins, `CostModel` with an integer table |
| Engine | Built: `PlacedView`, `GlobalRouter::reroute(view, dirty, mode)` with the exact replay in `estimate` mode, batches of disjoint boxes |
| Outputs | Built: demand per GCell and layer, overflow, utilisation and its highest shares, wire length per layer, the length between GCell centres, the straight runs and the length with one GCell side per run, vias, the map file and the net file. Not built: ACE over 3D edges, RC statistics, the RUDY map inside the command (it is `place.rudy`), the feature dump |
| Timing and synthesis | Not built: `RcModel`, `NetWireSource` `groute`, `WireModel` `route`, `CriticalityProvider`, `CongestionEstimator` |

```mermaid
flowchart TD
  view["PlacedView: pins, nets, obstructions"] --> topo["TopologySource: FLUTE, Prim-Dijkstra, given"]
  view --> cap["Grid and capacity"]
  topo --> p1["Pass 1: L patterns on start costs"]
  cap --> p1
  p1 --> d1["Pass-1 demand D1"]
  d1 --> p2["Pass 2: rip-up with L and Z on overflowed edges"]
  p2 --> est["Estimate: map, ACE, layer lengths"]
  p2 --> rec["Per-net route records"]
  rec --> rc["RcModel: RC tree per net"]
  rc --> nws["NetWireSource groute: timer"]
  est --> plc["Placement: demand and capacity grid"]
```

## Estimation model

| Model | Method | Gives |
|---|---|---|
| `pattern` (default) | 3D pattern routing on a Steiner tree with layer DP, demand committed [@cugr20], pattern set of FastRoute [@fastroute06], then one pattern rip-up pass | Congestion map, a layer per wire, a committed route |
| `rudy` | Wire density spread over each net's box, one pass [@rudy07] | Congestion map only; baseline, test and fallback |

Both are to be implementations of one `CongestionEstimator` trait, selected by `route.estimate --model`; today `route.estimate` is the pattern model and RUDY is the command `place.rudy`. Probabilistic estimation over L and Z patterns and learned maps are further implementations of the same trait; neither is built.

**Pass structure.** It fixes the incremental semantics below.

1. Pass 1 routes every net with L patterns against the start costs, which depend on capacity only, not on demand. A net's pass-1 route is a pure function of its pins, its topology and the capacity. The pass-1 demand `D1` is the integer sum of all pass-1 routes, so the pass is parallel and its order does not matter.
2. Pass 2 takes the nets whose pass-1 route crosses a GCell and layer that `D1` overflows (demand above the free track length), the set `R`, in the fixed net order (box half-perimeter in GCells, then net index) and in batches of disjoint boxes (the scheduler contract of [global routing](/design/routing/global-routing/#determinism-and-the-scheduler)). Each net's pass-1 route is removed and the net is rerouted with L and Z patterns against the current demand.

**Decision: pattern routing with one rip-up pass, RUDY behind the same trait.** Evidence: CUGR uses 3D pattern routing with layer DP as its first stage on ISPD 2018 and 2019 [@cugr20]; ACE is the congestion metric of the ISPD contests [@glare12]. A probabilistic map gives no layer per net and no committed route, so it cannot feed per-layer RC or the global router; pattern routing gives both from the code the global router needs. Revisit when: RUDY or a probabilistic map predicts the global router's overflow as well at a fraction of the cost on every pinned design; the pattern model then stays for RC only.

**Decision: Z patterns in the rip-up pass, on by default.** A Z with one extra bend inside the net's box [@fastroute06] is what lets a pattern rip-up pass leave an overflowed edge at all; with L patterns only, a rerouted net has two choices per tree edge. The knob is `route.estimate.z` (`on` or `off`). Revisit when: the model comparison shows Z gives no gain in overflow correlation over L only.

**Decision: the rip-up pass has two schedules, and two passes stay the default.** `route.estimate.schedule = live` routes every net in the rip-up pass, smallest box first, against the demand of the nets routed before it alone, the order of the pattern stage of InstantGR [@instantgr26]; the first pass then gives the trees only. It uses the program, the order and the batches of the two-pass schedule. Evidence: the pattern stage alone on designs of the ISPD 2024 contest [@ispd24gr], scored by the contest evaluator (`cargo xtask bench ispd2024 --estimate-only`), all nets connected:

| Design | `two-pass` total | `live` total | `two-pass` via cost | `live` via cost | `two-pass` time | `live` time |
|---|---|---|---|---|---|---|
| mempool_tile_rank | 17,144,182 | 14,878,743 | 3,655,320 | 3,344,160 | 6.5 s | 7.6 s |
| ariane133_51 | 23,046,856 | 22,788,108 | 3,252,532 | 3,025,456 | 9.8 s | 13.2 s |
| mempool_group | 452,818,123 | 436,508,813 | 95,095,176 | 77,987,088 | 532 s | 556 s |

The via cost falls by 4 to 18 % on all five designs measured and the wire cost stays within 0.01 %. On nvdla and bsg_chip the overflow term of either schedule is beyond 10^9, from a few edges far over their capacity that the bounded congestion term of the cost does not price, so the total says nothing about the schedule there. In the flow one design is measured, `ibex.minimal` sky130 (`bench corpus pnr --threads 16`, one run per schedule; the placement differs between the runs because the estimate feeds it): both runs end with no overflow in `route.global` and no violation in `route.detailed`, which is clean after row 7 with `live` and row 8 with two passes; the vias of the global route rise from 95 555 to 98 662 and its grid wire falls from 585 403 um to 584 670 um. Two passes stay the default because one design does not separate the schedules, and an incremental call under `live` routes every net again. Revisit when: the corpus flow has run with `live` on its other designs, or the cost prices an edge over its capacity without a bound.

## Grid and capacity

The grid is the [grid type](/design/routing/global-routing/#the-grid-and-the-capacity-model): DEF `GCELLGRID` from the GCell grid table, else uniform at `route.gcell.tracks` times the pitch of the lowest routing layer above the pin layer. `route.estimate.coarsen` (default 1) applies on top.

- **Capacity** per edge and layer: the tracks of the layer (`sc_db::tracks::tracks_of`: the track table, else the floorplan's track rule on the LEF pitch and offset with the note `GRD0014`; see [routing tracks](/design/floorplan/routing-tracks/)) that cross the edge, minus blocked tracks (routing blockages, cell obstructions, special wiring, fixed wires), with partial blockage counted by the free length fraction, then derated by the reserve below. Fixed point `u32`, 1/256 track. A routing layer for which neither gives tracks is a coded error (`GRD0015`, `GRD0017`).
- **`route.gcell.tracks`** is measured per technology (sky130, ASAP7 and a 2 nm predictive kit each get a value). ISPD designs use their `GCELLGRID`. Revisit when: one value fits all three technologies within the correlation limits.
- **Pin access and the reserve.** No access-point analysis. On the layer the pin accesses land on (`met1` on sky130) each pin is static demand of half a track in its tile and that layer takes no reserve (see [pin access as static demand](/design/routing/grid-and-capacity/#pin-access-as-static-demand)). On the other layers the router plans with a share of the free tracks of each GCell and layer: `soft = ratio(cong) * hard`, the soft capacity of `SPRoute` 2.0 [@sproute2-22]. `cong` is the pins of the GCell over its routing sites (the tracks of the lowest horizontal and lowest vertical layer) plus `reserve_rudy_weight` times the RUDY wire [@rudy07] of the nets over the free track length of all layers in it, and `ratio = min + (max - min) / (1 + exp((cong - mid) * slope))`. The default is the published uniform share 0.9 (`reserve_max = reserve_min = 0.9`); `reserve_layers` names the layers it applies to (all when empty, except the layer the pin accesses land on; naming that layer is the warning `RTE0050` and it takes no reserve); `max` and `min` at 1 plan with all free tracks. The overflow and the utilisation the estimate reports are against the soft capacity. The via stack from each pin's layer to the wire layer is in the layer DP cost and in the RC. The [global routing](/design/routing/global-routing/#the-capacity-the-router-plans-with) page has the cost, the shaped settings and their measurement. Revisit when: access-point counts predict the detailed router's shorts better than pin counts.
- **Power grid.** Capacity removes the tracks under special wiring: built power grid shapes and DEF `SPECIALNETS` when present; else, when a power grid plan exists but is not built, the shapes the plan would build (rails over rows, straps at pitch, via stacks at crossings), computed per GCell without building them; else no power grid blockage, with a note naming the missing plan. Backside power layers are outside `route.layers` and block nothing on the front. Evidence: sky130 rails sit on every row boundary of `met1` and straps on `met4` and `met5` remove whole tracks; a trial placement in synthesis has no built grid but can have a plan. Revisit when: plan-derived blockage differs from built-shape blockage by more than 1/256 track on any GCell; the estimate then builds the shapes in an overlay.

The capacity model is CUGR's resource model [@cugr20]. OpenROAD reduces capacity by per-layer percentages instead, so its map is a reference for our gate, not our model.

## Topology

Trees come from a `TopologySource` trait with three implementations: FLUTE [@flute08] for nets below the criticality threshold `route.timing.pd_threshold`, Prim-Dijkstra [@pd18] above it (radius trade-off `route.timing.pd_alpha`, defaulting to the timer's measured `pd_alpha`), and `given` for nets with a stored topology (clock nets in `ctree`). A net above `route.max_degree` uses FLUTE's net breaking [@flute08]. Without a criticality provider (synthesis trial, placement) every net takes FLUTE.

**Decision: trees are built on the DBU pin points.** The tree takes the DBU pin positions, the same input as the timer's `steiner` wire model, so on the nets of at most `timing.pd_degree` pins `steiner` and `groute` differ only in layers and detours; above that degree the wire estimate of the timer builds the minimum-length tree by default (`timing.estimate_tree`, see [Steiner trees](/design/timing/steiner-trees/)) and the router the Prim-Dijkstra tree. The tree is then mapped onto the grid:

- every tree node (pin or Steiner point) maps to the GCell that contains it;
- a tree edge whose two ends map to one GCell is a local edge: it puts no demand on wire edges, takes the local layer rule (see RC below), and its via stack to the neighbouring legs is counted in the DP at that node;
- pins in one GCell share that GCell for demand, but each keeps its own node and stub in the RC tree.

The topology is a pure function of the pin positions, the topology kind and the knobs. Today every net takes the trees of `sc-steiner` with the knobs `timing.pd_degree` and `timing.pd_alpha` (FLUTE up to the degree, Prim-Dijkstra above), and the router keeps the tree (see [engine API](#engine-api-and-incremental-update)). The topology does not read `timing.estimate_tree`, the choice of the timer's wire estimate before routing, so a routing result does not depend on it. Evidence: the two knobs were measured on placed Ibex for the timer (see [Steiner trees](/design/timing/steiner-trees/)); one code path in `sc-steiner` serves both. Against OpenROAD's global route the tree rule is the largest part of the length difference that remains (see [tree rule](#the-tree-rule)): the Prim-Dijkstra trees above 11 pins make nets of 31 pins and more 7 to 9 % longer than OpenROAD's, and the total 1.0 to 3.7 %; the shortest trees and OpenROAD's own rule change the congestion map by at most 0.01 in rank correlation, so these trees stay. Revisit when: routed timing or wirelength is measured with FLUTE for every net, the tree of the wire estimate of the timer; the router then takes that tree and the two agree at every degree. Revisit when: trees on snapped GCell points (CUGR's form [@cugr20]) give better congestion correlation; congestion then uses snapped trees and RC keeps the DBU tree, at the cost of two trees per net. Revisit the Prim-Dijkstra threshold when: Prim-Dijkstra on critical nets does not improve slack correlation against OpenROAD's routed timing.

## Layer assignment

The first `LayerAssign` implementation is CUGR's bottom-up DP over the tree [@cugr20]. It minimises wire, via (pin via stacks included) and congestion cost from the `CostModel`. A criticality term, criticality times layer R times downstream C, as TILA [@tila15], with weight 0 by default, and `CriticalityProvider::refresh`, called once before the estimate when a provider is given, are the design; neither is built.

**How the program is exact.** For each tree edge and each layer of its leg at the parent end the program keeps the least cost of the edge and the subtree below it, and the pattern and leg layers that give it. The cost at a tree node is a via stack from the lowest to the highest layer that meets there (the pin layer included at a pin), so it depends on the layers of all edges of the node together. The program adds the child edges of a node one at a time and carries the range (lowest, highest) of the layers chosen so far, `L^2` states; the parent edge's layer and the pin layer join the range at the end. The minimum is the minimum over every choice of patterns and layers: a test compares it with brute force on random trees, grids, blockages and demand. Work per tree edge is `O(L^3)` for the stacks plus `O(L^2)` per pattern; ties go to the first pattern in the order local, straight, horizontal-first L, vertical-first L, Z (bend ascending), then to the lowest layer.

**Decision: layer choice in the estimate, by DP.** Evidence: layer choice sets R at advanced nodes (about 620 ohm per um on M2 of the 2 nm kit), so one mean R and C per direction, as the timer's unit RC has, cannot rank long nets. Revisit when: per-layer RC from the DP correlates no better with extraction than `steiner` with a calibrated per-layer length distribution; the DP then stays for congestion and RC comes from the calibrated table.

## RC per net

**Decision: one geometry rule per route source.**

- **Rule P, pattern routes** (the live estimate, and stored pattern records). Each tree edge carries a route record: the pattern (L lower, L upper, Z horizontal first, Z vertical first), the Z bend as a GCell index, and the layer of each leg (up to three legs).
  - RC tree nodes are the DBU tree nodes plus one node per bend. An L bend is the exact DBU corner (x of one end, y of the other). A Z bend's middle leg sits at the GCell centre on its axis, the only grid-derived coordinate.
  - Each leg is a segment of its DBU length on its layer, with that layer's unit R and C from the `RcModel`.
  - At every node where the incident legs' layers differ, a via stack from the lowest to the highest of them. At a pin, a via stack from the pin layer to the lowest incident leg.
  - Local edges and nets with all pins in one GCell lie on the lowest horizontal and vertical routing layer pair above the pin layer (`route.estimate.local_layers`, measured).
  - Via R comes from the via definitions (the `DEFAULT` via per cut layer, else the via resistance times the cuts). Via C is ignored, with a note.
- **Rule G, maze routes in a stored `groute`** (GCell coordinates only): wires between GCell centres per the stored wires and vias, plus for each pin a DBU stub from the pin to its GCell centre on the layer of the stored wire there, with the via stack from the pin layer. A net that the global router did not reroute by maze can keep its pattern record in an optional `groute.patterns` section, so Rule P applies to it.
- The rule of each net (P or G) is recorded per net and counted in a note.

Evidence: on placed Ibex the timer's wire C agrees with OpenROAD's trees to a median of 0.57 %, and the Elmore errors that remain are on short nets and come from pin position and the direction split (see [timing correlation](/design/timing/timing-correlation/)). GCell-centre geometry moves every pin to a GCell centre, up to half a GCell (2.5 um on sky130), which is the dominant length on most nets. The verdict compares both geometries against OpenROAD's extraction after detailed routing only; OpenROAD's estimate on its global route uses GCell-centre geometry itself and cannot judge ours. Revisit when: GCell-centre geometry correlates better with that extraction (for example because detours inside GCells matter more than pin offsets).

**Decision: RC per layer through an `RcModel` trait.**

| Implementation | Values | State |
|---|---|---|
| `lef` | The library's unit R and C from the technology LEF: R = `RPERSQ / WIDTH`, C = `CPERSQDIST * WIDTH + 2 * EDGECAPACITANCE`; via R per cut layer | First |
| `table` | A per-technology layer RC table with provenance, the values the reference flow uses; overrides `lef` when present | First |
| Rules with density | C per layer from extraction rules as a function of neighbour density, with density from GCell demand over capacity | Later |
| Calibrated | Per-layer, per-length-bin scales fitted against extraction from the RC statistics of `Estimate` | Later |

Each net's record names its RC source. The table is a small TOML file per technology: layer, R per um, C per um, via R per cut layer, source URL and commit. It is read by a reader with a construct table; an `xtask` command copies the values from the reference platform with their provenance. Evidence: the LEF C has no coupling term, so a like-for-like comparison needs the values the reference flow uses; the 2 nm kit ships per-layer RC but no extraction rules. Revisit when: every kit's LEF RC equals the reference flow's values; the table is then not needed.

## Engine API and incremental update

One stateful `GlobalRouter` in `sc-route` runs over a `PlacedView` trait: pin positions, net pins, obstructions and capacity inputs. `sc-app` implements `PlacedView` for the committed design and for the trial placement overlay. `reroute(view, dirty, mode) -> Estimate` takes `mode = estimate | full`; `full` adds the maze of the global router and is an error until that exists.

**Per-net state.** No per-pin state is kept.

| State | Size |
|---|---|
| The tree: DBU nodes and `(parent, child)` edges | 8 bytes per node and 8 per edge, in chunks of 1024 nets with 12 bytes per net of offsets and pin count |
| Pass-1 route record, and the pass-2 record for nets in `R`: per tree edge the pattern, the Z bend (`GIdx`) and up to three leg layers | 6 bytes per tree edge; the pass-2 records with a 4-byte offset per net of `R` |
| `D1` and the current demand | 4 bytes each per GCell and layer |
| Layer lengths and vias | Derived from the records on request, not stored |

**Decision: the router keeps each net's tree.** An incremental call takes a dirty net's old pass-1 demand out of `D1`, and after its pins moved the old tree can no longer be built from the view; the stored tree gives the old route exactly. The trees are kept per chunk of 1024 nets, so a call rebuilds the chunks that hold dirty nets, not the whole store. At about 5 nodes and 3.5 tree edges per net this is about 75 bytes per net, about 5 GB at 70 million nets. Evidence: the incremental test reroutes random moves and compares with a full estimate after every call. Revisit when: the view can hand the old pin positions of the dirty nets (a placement delta), so the old tree is built again and only the kind (1 byte) is stored, as the scale page sizes it.

**Decision: incremental updates are exact.** Because a pass-1 route depends only on the net and the capacity, an incremental call reproduces the full run:

1. Remove the old pass-1 records of the dirty nets from `D1` (integer subtraction, order-free, parallel). Route the dirty nets' pass 1 against the start costs. Add the new records to `D1`.
2. Recompute `R` from the overflowed GCells and layers of `D1`. Today this reads every pass-1 route (in parallel), a cost linear in the tree edges of the design; a net list kept for overflowed GCells only is the design.
3. Replay pass 2 over all of `R` from `D1`, in net order and disjoint-box batches, as the full run does.

The result is bit-identical to a full estimate on the same placement and capacity, whatever moves led there. The cost is pass 1 on the dirty nets plus pass 2 on `R`. When `R` exceeds `route.estimate.replay_share` of all nets, the call is to report a note and run the full estimate: the same result at the plain cost; the knob is not built and every call replays. The approximate form (dirty nets rerouted against the current demand of all others) is cheaper when `R` is large but path-dependent: two move orders give different maps, and loop decisions and gates would depend on history. Evidence: placement and optimisation make many small moves; a full estimate costs O(nets), the replay O(dirty + `R`). Revisit when: `R` exceeds about 20 % of nets on the pinned routable designs, so that the replay misses the incremental target; the approximate mode then becomes an option for engine loops only, each loop ending with a full estimate before it reports or commits.

- **Dirty set.** Nets whose pins moved; nets created or removed by netlist edits (split and merge of a buffered net); nets whose topology kind changed (criticality bucket); nets whose box covers a GCell whose capacity changed (macro moved, power grid rebuilt, blockage edited). `sc-app` builds the set from the transaction delta; the router never polls.
- **Changed nets.** The router returns the nets whose final route changed, in pass 1 or pass 2, and `sc-app` passes them to the timer as wire-dirty nets.
- **Ownership.** The live router belongs to the `sc-app` command that runs a loop: the optimisation loop, routability-driven placement, or a timing command with `timing.wire = groute`. It lives as long as that command and is never checkpointed or shared between commands. Every command starts from a full estimate, so a resumed flow sees the same values as an uninterrupted one by construction.
- **Determinism.** Pass 1 runs in parallel (`try_map` over chunks of 1024 nets) and adds its demand with atomic integer additions, whose sum does not depend on order. Pass 2 runs the nets of `R` in the fixed net order in batches: a batch is a run of nets of `R` whose boxes (in blocks of 8 by 8 GCells) are disjoint from each other and from every earlier net that is still unrouted, found in a window of 512 nets. A net reads and writes demand inside its box only, so a batch routed in parallel equals routing its nets one by one (tested with a window of 1). Batch formation reads no thread count. The pattern DP is the `LayerAssign` trait with the CPU implementation only. Commands and gates read a full estimate, or an incremental state that equals it; the debug knob `route.estimate.check_full`, as `timing.check_full` for the timer, is not built.
- **Work units and cancellation.** One work unit per pattern-routed tree edge; cancellation at batch boundaries; a cancelled estimate returns nothing.

## Serving timing: the `groute` wire source

The timer owns the per-net wire source trait `NetWireSource`; `sc-route` does not depend on `sc-timing`. `sc-app` implements `GrouteWires: NetWireSource` over the live `GlobalRouter` (Rule P) or over a stored `groute` (Rule G, or Rule P for nets with a pattern record). The trait meets these requirements:

1. **Content.** The source returns the wire only: a tree of nodes and segments with R and C per segment (and the layer, for reports), plus a map from each pin of the net to its node. The timer adds pin capacitances (rise and fall, early and late) at those nodes, as it does for `steiner`. Per-layer R survives, and pin capacitances stay the timer's.
2. **Change notification.** `sc-app` pushes the changed nets of each `reroute` to the timer, which drops their cached RC trees. The timer's own dirty rule (pins moved) stays.
3. **Precedence per net**, fixed:
   - a net in a `ctree` record takes the stored topology, until a stored `groute` from `route.global` covers it (a run with clock nets included);
   - an estimate never overrides `ctree`;
   - every other net covered by the active `groute` source takes it;
   - the rest take `steiner` (for example a net the router skipped).
   - Counts per source are reported in a note.
4. **Determinism.** A net's tree depends only on the router state and the view, never on query order or thread count.

`timing.wire = groute` reads the stored `groute` when the design has `GlobalRouted`. Otherwise the timing command builds a `GlobalRouter`, runs one full estimate on its snapshot and drops it at the end; `route.estimate` stays a query and writes nothing. The run reports which path it took in a note.

`io.write_spef` writes every net from the timer's active `NetWireSource`, so OpenSTA times the same RC as our timer in the correlation harness.

Clock nets with a `ctree` record are still pattern-routed on the `given` topology, so their demand is in the congestion map; their RC comes from `ctree` by the precedence above. Non-default rule width and spacing enter as a per-net demand weight in tracks, which the API carries from the start.

**Decision: `groute` is a `NetWireSource`, not a second wire path.** Evidence: the timer's per-net cache is already invalidated per net, and clock nets already need a per-net source for their stored topology. Revisit when: the trait cannot carry per-segment wire RC with a pin map.

## Outputs and the congestion map

`Estimate` and the result of `route.estimate` are to hold the list below; today `route.estimate` gives per layer the wire length, the demand, the free track length and the overflow, and on the layers summed the overflow, the peak utilisation and the mean utilisation of the 0.5, 1, 2 and 5 percent of the GCells with the highest one, the total wire length, the length between GCell centres, the straight runs, the length with one GCell side per run and the vias, the map file (`map_out`) and the net file (`nets_out`: per net the pins, tree edges, wire length, length between GCell centres, runs, vias and the length between GCell centres per layer):

- per layer and GCell, demand and capacity (fixed point), and their 2D sum;
- total and maximum overflow, the overflowed edge count, and ACE(0.5, 1, 2, 5) [@glare12];
- per net, layer lengths (DBU), the length between GCell centres, the straight runs and the via count, derived from the route records;
- on request, per-layer and per-length-bin R and C statistics, the RUDY map, and a feature dump (`route.estimate --features`: per GCell RUDY, pin density, pattern demand and blockage; per net features) as training input for learned estimators.

The command keeps all of this in memory; `route.global` stores its result in `groute`. Placement reads the demand and capacity grid aligned to the GCell grid, plus RUDY.

**Comparison with OpenROAD's map.** Both maps go onto one comparison grid, the coarser of the two. Where the grids do not align, each source GCell's demand and capacity are split over the target GCells by overlap area. Utilisation (demand over capacity) and overflow per GCell are computed on the comparison grid. The gate is on the 2D sum; per-layer values are recorded. OpenROAD's per-layer capacity reduction is set to 0 in the harness, or its value is recorded with the run. Utilisation is correlated as well as overflow, because on a routable design most GCells have zero overflow and a rank correlation of overflow alone is mostly ties.

## Scale and hierarchy

The estimate is flat over a flat placed design, behind `PlacedView`. The large arrays are sized by nets, tree edges and GCells, with no per-pin state kept after routing.

- Per-module estimates shared by instances do not work for soft hierarchy: instances of one module sit at different positions, so their routes differ.
- A flat estimate over a hierarchical database through instance contexts, without uniquify or flatten, is another `PlacedView` implementation. Hardened, replicated blocks are read through a `BlockAbstract`: an obstruction per layer, port pins with access and port RC, read by a top-level estimate as a macro. Neither is built.
- Memory: the per-net state above, `D1` and the current demand (4 bytes per 3D edge each, inside the 16-byte budget per edge), net lists for overflowed edges only, and per batch the Steiner trees (at most 64 bytes per pin of the batch).

| Case | Grid | Grid memory | Per-net state |
|---|---|---|---|
| 70 million nets, sky130 hd, core about 26 mm square at 60 % utilisation | GCells of 5.1 um, about 5100 x 5100, 6 layers, 156 million 3D edges | 2.5 GB | about 2 to 3.5 GB |
| 70 million nets, ASAP7, core about 3.5 mm square | GCells of 15 M2 pitches, about 6500 x 6500, 9 layers, 380 million edges | 6 GB, 1.5 GB at `coarsen = 2` | about 2 to 3.5 GB |

The figures are sizes, not measurements. On ASAP7 the default is `coarsen = 2` until the coarsening experiment sets it.

**Decision: the scale run uses a synthetic `PlacedView`.** The netlist and placement of a 70-million-cell flat design are themselves the limit on a 61 GB host. The scale run feeds a synthetic `PlacedView` generated in `xtask` from a seed, with no database, netlist or timer:

- net degrees from the measured degree distribution of the largest corpus design;
- positions with Rent-like locality: recursive bisection of the die, each net assigned to the smallest region that holds its pins, the number of nets per level set by Rent's rule at exponent `p` [@landman71], so that net lengths follow the Rent-derived length distribution [@donath79];
- `p` is a parameter (0.6 by default, swept from 0.5 to 0.75), because uniform random pins make every net span the die and overstate congestion and runtime.

Memory measured this way is the estimator's alone. Revisit when: the flat path cannot hold the state of the largest design even without the netlist; the estimate over instance contexts then moves first.

## Targets

At 16 threads on the 61 GB host. "Incremental" is pass 1 on 1 % dirty nets plus the pass-2 replay over `R`, on a routable design. These are targets, not gates.

The designs of the targets (design S, `mempool.minpool` placed, the largest ISPD 2024 design and a synthetic 70-million-net design) and their numbers are on [Routing suites](/benchmarks/routing-method/#estimate-targets).

Work is O(P log P) for topology plus O(E L^2) for the DP (P pins, E tree edges, L layers).

## The resource is the edge between two GCells

The resource is the edge between two neighbouring GCell centres along a layer's tracks, as in NTHU-Route 2.0 [@nthuroute2-10], FGR [@fgr08] and CUGR's capacity per edge between G-cells [@cugr20]. One value per GCell and layer holds the edge from the previous GCell to this one (the first GCell of a row or column holds none, capacity 0). A wire from the centre of one GCell to the centre of another puts one GCell length (the length of the GCell that holds the edge) of demand on every edge it crosses, so one wire is one track of demand and compares with the edge's free track length directly. A leg that starts or ends at a pin is counted from the GCell of the pin, as the route is stored and written, so a pattern route and a maze route of the same cells have the same demand; a leg inside one GCell crosses no edge and puts no demand. The capacity of an edge is the smaller of the free tracks of its two GCells (`CapacityMap::edges`): exact where blockage is uniform along a GCell, never above the free track count otherwise. The soft capacity reserve derates the GCells first, so the edge takes the smaller derated share. The legs of a net are merged per layer and row or column before they become demand: wire that two tree edges of one net share (two L shapes from one node that leave along one row) is one wire and is demand once, as a router lays it once and as OpenROAD's route keeps each GCell step of a net once [@openroad-grt-code]. Demand is a 32-bit count of DBU per edge and layer (`RTE0005` beyond it).

**Decision: demand and capacity per edge between two GCells, one value per GCell and layer.** Evidence: the contest evaluator and every router surveyed check edges. The alternative not chosen is the tile model (the mean of the two edges of a tile against the smaller edge capacity, wire counted by its length from the pin). Measured on the five ISPD 2008 designs with the same knobs, the contest overflow is 104692, 34666, 145410, 52312 and 62356 with the tile model and 60362, 7100, 117126, 13174 and 0 with the edge model; the table in [global routing](/design/routing/global-routing/#the-ispd-2008-contest-gate) has maxima, iterations and wirelength. Cost: nets inside one GCell put no demand, so the soft reserve is the only room kept for them. Revisit when: the detailed router or the corpus flow gets worse from local use that no edge sees; then a local-use term joins the edge capacity on both sides.

**Measured: the smaller of two GCells against the span between the centres** (the evidence for our own rule, the smaller of two GCells) (sky130, `met1` to `met5`, GCells of 6.9 um, hard capacity; the reference is the free track length over the span from one centre to the next, counted by the same code on a grid cut at the centres, so a partly blocked track counts by its free fraction). `ibex.minimal` (6 006 edges per layer): the smaller-of-two total is 3.7, 0.7, 4.1, 0.2 and 0.4 % below the span count on `met1` to `met5`, with a mean difference per edge of 0.66, 0.30, 0.46, 0.012 and 0.004 tracks. `ibex.full` (122 850 edges per layer): 3.0, 0.7, 4.0, 0.04 and 0.08 % below, mean differences 0.58, 0.32, 0.48, 0.002 and 0.001 tracks. The rule is conservative on the layers with local blockage (rails, cell obstructions) and exact on the upper layers; it is below the span count on 52 % and 68 % of the edges of `met1` and `met3` of `ibex.full` and above it on 16 % and 19 %. An exact per-track interval count on the span is not built.

The maps that come out count the same: the map file and the per-layer and 2D outputs of `route.estimate` and `route.global` are per edge, held by the GCell further along (the left edge of a GCell on a horizontal layer, the lower edge on a vertical one), so the 2D sum of the horizontal and the vertical layers shifts each by half a GCell. `place.congestion` and the routability inflation of `place.global` do not use the router: they count RUDY against the free tracks of a tile.

What the estimate does not count yet: via demand on the wire capacity (CUGR's via model [@cugr20]) and the demand of local edges (both ends in one GCell), which put no demand and whose length goes to the lowest horizontal and lowest vertical layer in the per-layer lengths, as does the part of a straight edge across its row or column.

## Cost

The cost model is the `CostModel` trait; its first implementation has the logistic form of CUGR's resource cost [@cugr20]: one DBU of wire costs `1 + w / (1 + exp(s f))`, where `f` is the free tracks left on the layer in the GCell (capacity minus demand, in tracks). The value is an integer in 1/256 from a table over `f` in quarter tracks from -64 to 64 tracks (beyond it the end value holds), built once with `libm` so its bits do not depend on the host. A via level costs `route.estimate.via_gcells` GCell sides of wire at an empty GCell, and wire on a layer costs more with its resistance (`route.estimate.layer_r_weight`, see [layers](/design/routing/global-routing/#the-layers-of-a-wire)). With no demand (the first pass) the cost still depends on the capacity: a GCell with few free tracks costs more. The constants are our own:

| Knob | Default | Source |
|---|---|---|
| `route.estimate.congestion_weight` (`w`) | 4 | proposed; the sweep below does not separate it |
| `route.estimate.slope` (`s`, per track) | 1 | proposed; 0.25 lowers the correlation on two placements |
| `route.estimate.via_gcells` | 0.435 GCell sides (3 um at 6.9 um, 0.25 um at 0.57 um) | proposed; see [layers](/design/routing/global-routing/#the-layers-of-a-wire) |
| `route.estimate.layer_r_weight` | 0.8 | proposed; see [layers](/design/routing/global-routing/#the-layers-of-a-wire) |
| `route.estimate.z` | on | the rip-up pass needs a third choice per tree edge |
| `route.estimate.schedule` | `two-pass` | proposed; `live` is measured on the contest designs only, see the estimation model |
| `route.estimate.coarsen` | 1 | the coarsening experiment |

The tables on this page are at `layer_r_weight = 0` with a via of 3 um; [layers](/design/routing/global-routing/#the-layers-of-a-wire) has the measurements of the defaults.

Pins sit on the lowest routing layer of the library (`li1` on sky130), with the note `RTE0007`: the pin layer of each master pin is not read. The stack from there to the first wire is in the cost and in the via count. On sky130 hd the cell pins are on `li1`, and OpenROAD connects them there too (a pin below the lowest routing layer keeps its layer, and its stack up to `met1` is in its via count), so the rule moves no wire; the I/O pins of the DEF on `met2` get one or two vias too many and no length.

## Crates

No crate was taken. Checked on crates.io on 2026-11-06: `libreda-pnr` 0.0.4 holds interface definitions only and is AGPL-3.0-or-later (fails cargo-deny); `physdes-rs` 0.1.9 and `iron-shapes` 0.1.1 are geometry types; no crate routes or assigns layers. The program is a few hundred lines on the arrays of the grid; `pathfinding` 4.16.0 (Apache-2.0 or MIT, already in the workspace) would hash states and allocate per search, and the brute force of the tests is a plain enumeration. The trees come from `sc-steiner`, the grid and capacity from `sc-grid`, the parallel building blocks from `sc-kernel`.

## Evidence

### Congestion map against OpenROAD

`cargo xtask bench place-eval --check-openroad` on the three serial_link sky130 placements of [placement scoring](/benchmarks/place-eval-method/): our flow (`placed.def` of `bench corpus pnr`), and the reference flow without and with repair (`bench corpus pnr --flow orfs --from placement --from-dir DIR --to placement --no-repair`). GCells of 6.9 um over `met1` to `met5` on both sides; OpenROAD runs `global_route` with the platform setup [@orfs-sky130hd-fastroute], which derates every layer by 0.2 (not set to 0 here, recorded). Rank correlation is Spearman's over the GCells of the utilisation (ours: demand over free track length, summed over the layers; OpenROAD: usage over capacity); hotspots are the 5 % of the GCells with the highest utilisation on each side, and the share is the part of OpenROAD's that are ours (precision and recall at equal count). No placement overflows in OpenROAD, so the rank correlation of the overflow is not defined. Times are the wall time of the step (`stream.jsonl`) and of `global_route` in the OpenROAD script, at 8 threads, load average 70 to 83 on a 28-core host (other jobs), so they are an upper bound.

| Placement | RUDY rho | Estimate rho | RUDY hotspots | Estimate hotspots | Nets ripped up | Estimate time | `place.congestion` time | OpenROAD `global_route` time |
|---|---|---|---|---|---|---|---|---|
| Our flow | 0.810 | 0.817 | 0.403 | 0.388 | 752 | 152 ms | 67 ms | 1 488 ms |
| ORFS without repair | 0.617 | 0.705 | 0.269 | 0.350 | 202 | 248 ms | 66 ms | 1 462 ms |
| ORFS with repair | 0.647 | 0.729 | 0.262 | 0.404 | 244 | 53 ms | 13 ms | 1 069 ms |

The estimate ranks the GCells closer to OpenROAD's global route than RUDY on the two reference placements (0.705 and 0.729 against 0.617 and 0.647) and shares more of its hotspots (0.350 and 0.404 against 0.269 and 0.262); on our own placement both are at 0.81 to 0.82.

### Wirelength against OpenROAD

**What OpenROAD's length counts.** From the source of the pinned commit [@openroad-grt-code]: the route of a net is one segment per GCell step between GCell centres, each step kept once per net. Consecutive segments of one layer and one row or column join into a straight run where no third segment, via or pin meets their shared point. `report_wire_length -net * -global_route` reports per net the sum over its runs of the run's length between GCell centres plus one GCell side (6.9 um); vias add nothing, and a net with all its pins in one GCell has length 0. The total that `global_route` prints is the same sum. `report_wire_length -global_route -summary` sums the length between GCell centres per layer without the side, and `report_net_detours` gives per net the length between GCell centres of its first tree and of its final route. The harness runs all three.

**Decision: report both lengths, compare like with like.** The length between GCell centres is the router's own geometry and the measure of the estimate: `route.estimate.grid_wirelength_um`, per net in the net file, against OpenROAD's length between GCell centres. One GCell side per run is OpenROAD's reporting convention, a guide's half GCell at both ends of every run; `route.estimate.runs` and `route.estimate.run_wirelength_um` give it, so OpenROAD's reported total is matched too. The wire length in DBU (`route.estimate.wirelength_um`, Rule P) is a third measure, from pin to pin. Evidence: the table below; one GCell side per run is 32 to 38 % of OpenROAD's reported length. Revisit when: our own global router reports its length; it then reports between GCell centres, and the run count if a comparison needs it.

The decomposition, in um, on the placements above (OpenROAD's numbers from the files the harness writes):

| | Our flow | ORFS without repair | ORFS with repair |
|---|---|---|---|
| OpenROAD, reported | 579 262 | 470 359 | 488 755 |
| its straight runs | 27 081 | 26 079 | 26 664 |
| one GCell side per run | 186 859 | 179 945 | 183 982 |
| OpenROAD, between GCell centres | 392 403 | 290 414 | 304 773 |
| its first trees, between GCell centres | 390 354 | 291 014 | 305 456 |
| its detours (final route less first tree) | +2 049 | -600 | -683 |
| ours, summed over tree edges between GCell centres | 399 660 | 303 455 | 316 565 |
| wire that two tree edges of a net share, counted once | -3 290 | -2 318 | -2 325 |
| ours, between GCell centres | 396 370 | 301 137 | 314 240 |
| ours against OpenROAD, between GCell centres | +1.0 % | +3.7 % | +3.1 % |
| our straight runs | 27 157 | 26 453 | 26 918 |
| ours with one GCell side per run | 583 753 | 483 662 | 499 974 |
| ours against OpenROAD, reported | +0.8 % | +2.8 % | +2.3 % |
| per-net rank correlation, between GCell centres (nets) | 0.970 (12 912) | 0.966 (12 241) | 0.968 (12 428) |
| per-net rank correlation, reported | 0.969 | 0.965 | 0.967 |

OpenROAD's reported length is 1.46 to 1.54 times our DBU wire length (398 036, 305 847 and 319 258 um), two conventions: most of the difference is the GCell side per run (186 859 um of OpenROAD's 579 262 um on our flow).

**Decision: the length between GCell centres agrees with OpenROAD's global route within 5 % per design and the per-net rank correlation is at least 0.95.** Measured: +1.0 to +3.7 % and 0.966 to 0.970 on the three placements. The part that remains is in the tree rule and the pin's GCell, by pin count (ours over OpenROAD between GCell centres, and the per-net rank correlation):

| Pins | Our flow nets | Our flow | ORFS without repair | ORFS with repair |
|---|---|---|---|---|
| 2 | 8 850 | 0.980, 0.945 | 0.983, 0.939 | 0.983, 0.939 |
| 3 | 2 053 | 1.016, 0.980 | 0.994, 0.988 | 0.997, 0.987 |
| 4 to 5 | 1 277 | 1.005, 0.981 | 1.000, 0.982 | 1.001, 0.981 |
| 6 to 10 | 251 | 0.933, 0.992 | 0.986, 0.998 | 0.992, 0.998 |
| 11 to 30 | 313 | 1.049, 0.980 | 1.029, 0.987 | 1.032, 0.986 |
| 31 and more | 168 | 1.092, 0.976 | 1.086, 0.983 | 1.074, 0.988 |

- **Two-pin nets**, 1.7 to 2 % shorter, rank correlation 0.94: OpenROAD's detours (its two-pin routes are 2.5 % longer than its first trees on our flow: 120 598 against 117 659 um; ours 118 160) and the GCell of a pin: we take the GCell of the pin's point (the centre of its shapes), OpenROAD the GCell that most of the pin's shapes fall in [@openroad-grt-code]. 182 nets are local for us and routed for OpenROAD, 217 the other way round (our flow).
- **Six to ten pins on our flow**, 6.7 % shorter: OpenROAD builds every tree with Prim-Dijkstra at a radius weight of 0.3, its default, and falls back to FLUTE only when that fails [@openroad-stt-code; @pd18]. On nets that end in several I/O pins at the die edge the radius term makes long trees: `axi_in_rsp_o[58]` (6 pins) is 772.8 um for us and 1 041.9 um in OpenROAD's first tree.
- **31 pins and more**, 7 to 9 % longer: our trees, Prim-Dijkstra at 0.45 above 11 pins on the DBU points, against OpenROAD's 0.3 on GCell centres, where the pins of one GCell are one point.

#### The tree rule

The same placements with other tree rules (length between GCell centres in um, ours over OpenROAD on nets of 31 pins and more, the map's rank correlation and hotspot share as above):

| Rule | Between GCell centres | 31 pins and more | Map rho | Hotspots |
|---|---|---|---|---|
| The default: FLUTE up to 11 pins, Prim-Dijkstra at 0.45 above | 396 370, 301 137, 314 240 | 1.092, 1.086, 1.074 | 0.817, 0.705, 0.729 | 0.388, 0.350, 0.404 |
| FLUTE for every net | 386 432, 288 751, 301 689 | 1.009, 1.002, 0.991 | 0.814, 0.695, 0.723 | 0.378, 0.346, 0.388 |
| FLUTE up to 11 pins, Prim-Dijkstra at 0 above | 386 343, 287 896, 301 385 | 1.003, 0.995, 0.988 | 0.808, 0.708, 0.722 | 0.349, 0.369, 0.423 |
| Prim-Dijkstra at 0.3 for every net (OpenROAD's rule) | 397 274, 296 058, 308 554 | 1.057, 1.049, 1.035 | 0.820, 0.703, 0.733 | 0.381, 0.365, 0.404 |

The per-net rank correlation is 0.970, 0.966 and 0.968 under every rule. FLUTE for every net costs 0.14 s more CPU on our flow (the process 0.49 against 0.35 s; its net breaking on the nets of 1 308 and 1 856 pins). **Decision: the estimate keeps the timer's trees.** Evidence: every rule is within the 5 % margin (the shorter rules 0.3 to 1.5 % under OpenROAD, its own rule 1.2 to 1.9 % over, the timer's trees 1.0 to 3.7 % over), and the map moves by at most 0.01 in rank correlation and 0.039 in hotspot share, both ways; one tree per net serves the timer's `steiner` model and the estimate, so the two differ in layers and detours only. Revisit when: the criticality split is built (non-critical nets take the shortest trees then), or a design's length between GCell centres differs from OpenROAD's by more than 5 %.

#### Layers

Length between GCell centres per layer (`met1`, `met2`, `met3`, `met4`, `met5`; the share above `met2`):

| Placement | OpenROAD, platform setup (0.2) | OpenROAD, no layer adjustment | Ours |
|---|---|---|---|
| Our flow | 174 260, 166 366, 39 185, 12 592, 0 (13.2 %) | 190 150, 171 431, 23 702, 4 989, 0 (7.3 %) | 190 000, 181 408, 12 824, 10 964, 1 173 (6.3 %) |
| ORFS without repair | 141 153, 138 690, 3 988, 6 583, 0 (3.6 %) | 142 402, 143 009, 2 139, 2 305, 0 (1.5 %) | 141 050, 157 486, 738, 1 863, 0 (0.9 %) |
| ORFS with repair | 144 900, 144 113, 5 720, 10 040, 0 (5.2 %) | 147 653, 151 269, 3 036, 2 739, 0 (1.9 %) | 146 515, 164 979, 821, 1 925, 0 (0.9 %) |

The column without layer adjustment is the harness's OpenROAD script with `set_global_routing_layer_adjustment met1-met5 0` after the platform setup (reported totals 575 218, 468 275 and 486 967 um). OpenROAD's layer assignment costs a GCell step 1 and a via level 3 (2 at the ends of an edge) and takes a layer only where its edge between two GCells has capacity left [@openroad-grt-code], so it leaves `met1` and `met2` only where they are full; the 0.2 derating fills them earlier and doubles the share above `met2` on our flow. Without it OpenROAD keeps 93 % on `met1` and `met2` on our flow and 98 % on the reference placements; we keep 94 % and 99 %. Our cost knobs move little: `route.estimate.via_gcells = 0.072` (0.5 um) gives 7.4 % above `met2` on our flow, `congestion_weight = 16` 7.2 %.

Capacity per layer in um, OpenROAD's resource before derating (its edge tracks times the GCell side, from its routing resources report on the DEF alone) and ours (free track length):

| Placement | `met1` | `met2` | `met3` | `met4` | `met5` |
|---|---|---|---|---|---|
| Our flow, OpenROAD | 631 930 | 573 404 | 384 827 | 286 447 | 77 066 |
| Our flow, ours | 735 230 | 583 421 | 394 667 | 291 451 | 79 037 |
| ORFS without repair, OpenROAD | 520 784 | 459 016 | 340 598 | 227 562 | 50 460 |
| ORFS without repair, ours | 502 358 | 516 765 | 346 102 | 213 178 | 38 102 |

The power straps on `met4` and `met5` take as much capacity on both sides (within 7 % on `met4`), so they do not explain the split. Our flow's DEF has no `TRACKS`; its tracks come from the floorplan's track rule on the LEF pitch and offset (`GRD0014`), and OpenROAD makes its own with the platform's `make_tracks.tcl`. The reference placements carry their own tracks. Vias on our flow: 71 485 levels against OpenROAD's 73 285. **Decision: the layer split is compared with OpenROAD at the platform setup and the derating is recorded, not copied into our cost.** Evidence: the table; with the derating removed the shares agree within 1 percentage point. Revisit when: the pin-access reserve or a capacity reduction per layer is measured (`route.access.reserve`), or the RC experiment shows that the layer of the wire changes the slack ranking.

### Knob sweep

The same three placements, `siliconcraft run` of `lib.load`, `io.read_placed_def` and `route.estimate` with one knob changed from `layer_r_weight = 0`, rank correlation and hotspot share against the OpenROAD maps above:

| Setting | Our flow | ORFS without repair | ORFS with repair |
|---|---|---|---|
| defaults | 0.817, 0.388 | 0.705, 0.350 | 0.729, 0.404 |
| `via_gcells = 0.145` | 0.817, 0.385 | 0.706, 0.354 | 0.728, 0.415 |
| `via_gcells = 0.072` | 0.818, 0.378 | 0.704, 0.354 | 0.730, 0.415 |
| `congestion_weight = 16` | 0.819, 0.378 | 0.704, 0.358 | 0.728, 0.415 |
| `z = false` | 0.823, 0.392 | 0.704, 0.350 | 0.730, 0.412 |
| `slope = 0.25` | 0.823, 0.399 | 0.669, 0.350 | 0.691, 0.373 |

No setting moves the 2D correlation by more than 0.01 except the lower slope, which costs 0.04 on the reference placements; the defaults stay `proposed`.

### Cost at 1 and 8 threads

One `siliconcraft run` of `lib.load`, `io.read_placed_def` and `route.estimate` on our flow's placement (12 554 cells, 13 159 nets, 75 by 76 GCells), seven runs each, interleaved with the build before shared pieces were counted once, median CPU time of the process, at a load average of 157 to 186 on the 28-core host (other jobs; the wall times are not comparable and are left out). The peak resident set is that of the whole process; it varies between two levels at 8 threads with the allocator, on both builds.

| Build | Threads | CPU (process) | Peak RSS |
|---|---|---|---|
| shared pieces counted per tree edge | 1 | 0.35 s | 73.7 to 75.0 MiB |
| shared pieces counted per tree edge | 8 | 0.36 s | 76.5 to 92.9 MiB |
| this page | 1 | 0.35 s | 73.7 to 74.9 MiB |
| this page | 8 | 0.38 s | 76.6 to 93.6 MiB |

The map and net files have the same bytes at 1 and 8 threads on the three placements. Merging the legs of a net sorts its legs (at most 3 per tree edge), in the working memory of the task, so the cost is the net's own size. The serial parts are the batch formation (a scan of the window per batch) and the copy of `D1` into the current demand (one pass over the GCells and layers), both small next to routing the nets.

### Tests

`sc-route` `tests/it/`: an L by hand (cost, record, demand per GCell, vias with the pin stacks, `an_l_costs_its_length_one_via_per_bend_and_the_pin_stacks`), the pin stack choosing the layer of a straight edge and the cross part on the lowest vertical layer, a local edge with no demand and its lengths, an L turning from a blocked GCell, a Z leaving when both L shapes are blocked (bend column, cost, demand by hand), the demand raising the cost of the rip-up pass, the program against brute force over every pattern and layer on 120 random cases (`the_program_finds_the_least_cost_of_every_pattern_and_layer`), wire that two tree edges share counted once in the demand, the length and the length between GCell centres (`a_piece_two_tree_edges_share_counts_once`), runs split where a via of the net meets their layer and not at a Steiner point (`a_run_is_split_where_a_via_of_the_net_meets_its_layer`), the rip-up pass on two nets over one track by hand (and none at exactly full capacity, two runs per L), incremental reroutes against a full estimate after every move on 300 random nets, two move orders to one placement, batches against one net at a time, the estimate at 1, 2 and 8 threads, and the codes `RTE0004` and `RTE0008`. `sc-app` `tests/it/route_estimate.rs`: the 20-cell sky130 DEF (the note `RTE0007`, wire length against the half-perimeter, the map file and its sums, the net file and its sums against the output and the metrics, coarsening, `GRD0011` and `RTE0002`, the output, map and net file at 1 and 8 threads). `xtask-stack` `place_eval`: the per-layer summary of OpenROAD's log, the per-net files of both sides matched by name and compared by hand.

Mutations that fail them: no pin stack in the program, no via at a bend, the whole GCell for every leg, the Z bend at an end column, the rip-up set from demand at or above capacity, an incremental call that keeps the old first-pass demand of a dirty net, an incremental call without the second-pass replay, deferred nets that do not block later nets of a batch, legs that are never merged, pieces between GCell centres that are never merged, runs that are never split, and OpenROAD runs counted from the reported length alone.

## Open defaults and the experiments that set them

Each experiment records its inputs and key numbers on this page when it runs, and the default changes in place.

| Default or choice | Experiment | Designs and kits |
|---|---|---|
| `route.estimate.coarsen` | Correlation and runtime against the coarsening factor | sky130, ASAP7, ISPD 2018 |
| Wire model for timing in loops | Per-net `groute` RC against calibrated tables and against `steiner` with one unit RC, against extraction; slack correlation per model | sky130, ASAP7 |
| `route.gcell.tracks` | Correlation, runtime and memory against tracks per GCell | sky130, ASAP7, 2 nm kit |
| `route.estimate.reserve_*` | Violations of the detailed router against the shape of the reserve | sky130, ASAP7, 2 nm kit |
| RC geometry rule | Rule P against GCell-centre geometry, against extraction after detailed routing | sky130, ASAP7 |
| `route.estimate.local_layers` | Lowest layer pair against the DP's choice for local nets | sky130, ASAP7 |
| `RcModel` source | LEF against the reference platform table | per technology |
| `route.estimate.replay_share` | Size of `R` and replay cost on move traces from detailed placement and buffering | pinned routable designs |
| Estimation model, `route.estimate.z` | RUDY, L only, L and Z rip-up: utilisation and overflow correlation, hotspot precision and recall | ISPD 2018, 2019, sky130 |
| Scale | Time and memory per phase, tree edges per net | ISPD 2024 largest, `minpool`, synthetic 70M nets |
| Power grid blockage | From the plan against built shapes | sky130 |
| Clock net topology | `given` against FLUTE, on the congestion map only | sky130 |
| `route.timing.pd_threshold` | Slack correlation against the threshold | sky130, ASAP7 |
| Tree points | DBU against snapped GCell points: congestion and RC correlation | ISPD 2018, sky130 |
