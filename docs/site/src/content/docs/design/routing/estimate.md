---
title: Routing estimate
description: route.estimate and the engine behind it, the pass structure, the exact incremental replay, RC per net, and the wire sources it serves to timing and synthesis.
---

## Decision

`route.estimate` is one fast, deterministic, incremental routing estimate on a placed design, committed or a trial overlay. It gives a per-layer congestion map with ACE metrics [@glare12], and per net the length per layer, the vias and an RC tree. The same engine object, a `GlobalRouter`, stays alive across placement and optimisation moves. It shares the grid, the capacity model, the topology and the pattern code with `route.global`, so the global router adds the maze, not a second model. Every default named "measured" is set by the experiment named in the table at the end of the page.

What is built (`sc-route`, the command `route.estimate` in `sc-app`) and what is not:

| Part | State |
|---|---|
| Grid and capacity | Built: the tile grid and `CapacityMap` of `sc-grid`, square GCells of the `tile_um` parameter, `route.estimate.coarsen` on top. Not built: the GCell grid from the DEF `GCELLGRID`, `route.gcell.tracks`, the pin-access reserve, power grid blockage from a plan |
| Topology | Built: `TopologySource` with the trees of `sc-steiner` (FLUTE up to `timing.pd_degree` pins, Prim-Dijkstra above, the timer's trees). Not built: the criticality split and `given` |
| Pattern routing and layers | Built: `LayerAssign` with the dynamic program over L, straight and local edges in the first pass and L and Z in the rip-up pass, via stacks at nodes and pins, `CostModel` with an integer table |
| Engine | Built: `PlacedView`, `GlobalRouter::reroute(view, dirty, mode)` with the exact replay in `estimate` mode, batches of disjoint boxes |
| Outputs | Built: demand per GCell and layer, overflow, utilisation and its highest shares, wire length per layer, the length between GCell centres, vias, the map file. Not built: ACE over 3D edges, RC statistics, the RUDY map inside the command (it is `place.rudy`), the feature dump |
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

## Grid and capacity

The grid is the [grid type](/design/routing/global-routing/#the-grid-and-the-capacity-model): DEF `GCELLGRID` from the GCell grid table, else uniform at `route.gcell.tracks` times the pitch of the lowest routing layer above the pin layer. `route.estimate.coarsen` (default 1) applies on top.

- **Capacity** per edge and layer: the tracks of the layer (`sc_db::tracks::tracks_of`: the track table, else the floorplan's track rule on the LEF pitch and offset with the note `GRD0014`; see [routing tracks](/design/floorplan/routing-tracks/)) that cross the edge, minus blocked tracks (routing blockages, cell obstructions, special wiring, fixed wires), with partial blockage counted by the free length fraction, minus the pin-access reserve on the two lowest routing layers. Fixed point `u32`, 1/256 track. A routing layer for which neither gives tracks is a coded error (`GRD0015`, `GRD0017`).
- **`route.gcell.tracks`** is measured per technology (sky130, ASAP7 and a 2 nm predictive kit each get a value). ISPD designs use their `GCELLGRID`. Revisit when: one value fits all three technologies within the correlation limits.
- **Pin access.** No access-point analysis. A reserve per GCell on the two lowest routing layers comes from pin counts, factor `route.access.reserve` (measured). The via stack from each pin's layer to the wire layer is in the layer DP cost and in the RC. The reserve is read through an `AccessDemand` trait; pin access analysis replaces pin counts by access-point counts through the same trait. Evidence: CUGR counts pin-access needs in its resource model [@cugr20]. Revisit when: no reserve value improves correlation on both sky130 (pins on `li1`) and the advanced kits.
- **Power grid.** Capacity removes the tracks under special wiring: built power grid shapes and DEF `SPECIALNETS` when present; else, when a power grid plan exists but is not built, the shapes the plan would build (rails over rows, straps at pitch, via stacks at crossings), computed per GCell without building them; else no power grid blockage, with a note naming the missing plan. Backside power layers are outside `route.layers` and block nothing on the front. Evidence: sky130 rails sit on every row boundary of `met1` and straps on `met4` and `met5` remove whole tracks; a trial placement in synthesis has no built grid but can have a plan. Revisit when: plan-derived blockage differs from built-shape blockage by more than 1/256 track on any GCell; the estimate then builds the shapes in an overlay.

The capacity model is CUGR's resource model [@cugr20]. OpenROAD reduces capacity by per-layer percentages instead, so its map is a reference for our gate, not our model.

## Topology

Trees come from a `TopologySource` trait with three implementations: FLUTE [@flute08] for nets below the criticality threshold `route.timing.pd_threshold`, Prim-Dijkstra [@pd18] above it (radius trade-off `route.timing.pd_alpha`, defaulting to the timer's measured `pd_alpha`), and `given` for nets with a stored topology (clock nets in `ctree`). A net above `route.max_degree` uses FLUTE's net breaking [@flute08]. Without a criticality provider (synthesis trial, placement) every net takes FLUTE.

**Decision: trees are built on the DBU pin points.** The tree takes the DBU pin positions, the same input as the timer's `steiner` wire model, so `steiner` and `groute` differ only in layers and detours. The tree is then mapped onto the grid:

- every tree node (pin or Steiner point) maps to the GCell that contains it;
- a tree edge whose two ends map to one GCell is a local edge: it puts no demand on wire edges, takes the local layer rule (see RC below), and its via stack to the neighbouring legs is counted in the DP at that node;
- pins in one GCell share that GCell for demand, but each keeps its own node and stub in the RC tree.

The topology is a pure function of the pin positions, the topology kind and the knobs. Today every net takes the trees of the timer's `steiner` wire model with the knobs `timing.pd_degree` and `timing.pd_alpha`, and the router keeps the tree (see [engine API](#engine-api-and-incremental-update)). Evidence: the timer already builds Prim-Dijkstra trees on placed Ibex with measured `pd_degree` and `pd_alpha`; one code path in `sc-steiner` serves both. Revisit when: trees on snapped GCell points (CUGR's form [@cugr20]) give better congestion correlation; congestion then uses snapped trees and RC keeps the DBU tree, at the cost of two trees per net. Revisit the Prim-Dijkstra threshold when: Prim-Dijkstra on critical nets does not improve slack correlation against OpenROAD's routed timing.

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
- **Ownership.** The live router belongs to the `sc-app` command that runs a loop: the optimisation loop, routability-driven placement, the synthesis provider's trial, or a timing command with `timing.wire = groute`. It lives as long as that command and is never checkpointed or shared between commands. Every command starts from a full estimate, so a resumed flow sees the same values as an uninterrupted one by construction.
- **Determinism.** Pass 1 runs in parallel (`try_map` over chunks of 1024 nets) and adds its demand with atomic integer additions, whose sum does not depend on order. Pass 2 runs the nets of `R` in the fixed net order in batches: a batch is a run of nets of `R` whose boxes (in blocks of 8 by 8 GCells) are disjoint from each other and from every earlier net not yet routed, found in a window of 512 nets. A net reads and writes demand inside its box only, so a batch routed in parallel equals routing its nets one by one (tested with a window of 1). Batch formation reads no thread count. The pattern DP is the `LayerAssign` trait with the CPU implementation only. Commands and gates read a full estimate, or an incremental state that equals it; the debug knob `route.estimate.check_full`, as `timing.check_full` for the timer, is not built.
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

`timing.write_spef` writes every net from the timer's active `NetWireSource`, so OpenSTA times the same RC as our timer in the correlation harness.

Clock nets with a `ctree` record are still pattern-routed on the `given` topology, so their demand is in the congestion map; their RC comes from `ctree` by the precedence above. Non-default rule width and spacing enter as a per-net demand weight in tracks, which the API carries from the start.

**Decision: `groute` is a `NetWireSource`, not a second wire path.** Evidence: the timer's per-net cache is already invalidated per net, and clock nets already need a per-net source for their stored topology. Revisit when: the trait cannot carry per-segment wire RC with a pin map.

## Serving synthesis: the `route` wire model

The `route` wire model of the synthesis provider is: the trial placement overlay, then a `GlobalRouter` run through the engine API in `sc-app` on the overlay's `PlacedView`, then the timer's `groute` source on the overlay. It does not run the `route.estimate` command, which requires `placed` and reads the committed design. `WireModel` has a placed kind that names the timer wire source the provider uses (`trial` names `steiner`, `route` names `groute`); see [slack and wire models](/design/frontend-and-synthesis/timing-driven/slack-and-wire-models/#wire-models). Between trial refreshes the provider keeps the router and calls `reroute(dirty, estimate)` on the nets that synthesis edits changed; the exact replay keeps the result equal to a fresh estimate.

## Outputs and the congestion map

`Estimate` and the result of `route.estimate` are to hold the list below; today `route.estimate` gives per layer the wire length, the demand, the free track length and the overflow, and on the layers summed the overflow, the peak utilisation and the mean utilisation of the 0.5, 1, 2 and 5 percent of the GCells with the highest one, the total wire length, the length between GCell centres and the vias, and the map file (`map_out`):

- per layer and GCell, demand and capacity (fixed point), and their 2D sum;
- total and maximum overflow, the overflowed edge count, and ACE(0.5, 1, 2, 5) [@glare12];
- per net, layer lengths (DBU) and the via count, derived from the route records;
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

## The resource is the GCell on a layer

The capacity is the free track length of a GCell on a layer, as `CapacityMap` counts it ([grid and capacity](/design/routing/grid-and-capacity/)): CUGR's tracks per GCell [@cugr20]. A wire on a layer runs along the layer's tracks and puts its length inside each GCell it crosses into that GCell's demand, exact in DBU, so the demand of a route is its wire length and compares with the free track length directly, and the 2D sum compares with OpenROAD's usage per GCell without a conversion. Demand is a 32-bit count of DBU per GCell and layer (`RTE0005` beyond it).

**Decision: demand per GCell, not per edge between two GCells.** Our own choice. Evidence: one map serves the overflow of `place.congestion`, the estimate and the comparison with OpenROAD per GCell; an edge resource would need a second capacity model. Revisit when: the maze of the global router needs edge costs that a GCell resource cannot give (the edge between two GCells half in each is the form to compare).

What the estimate does not count yet: via demand on the wire capacity (CUGR's via model [@cugr20]), the pin-access reserve, and the demand of local edges (both ends in one GCell), whose length goes to the lowest horizontal and lowest vertical layer in the per-layer lengths, as does the part of a straight edge across its row or column.

## Cost

The cost model is the `CostModel` trait; its first implementation has the logistic form of CUGR's resource cost [@cugr20]: one DBU of wire costs `1 + w / (1 + exp(s f))`, where `f` is the free tracks left on the layer in the GCell (capacity minus demand, in tracks). The value is an integer in 1/256 from a table over `f` in quarter tracks from -64 to 64 tracks (beyond it the end value holds), built once with `libm` so its bits do not depend on the host. A via level costs `route.estimate.via_um` of wire at an empty GCell. With no demand (the first pass) the cost still depends on the capacity: a GCell with few free tracks costs more. The constants are our own:

| Knob | Default | Source |
|---|---|---|
| `route.estimate.congestion_weight` (`w`) | 4 | proposed; the sweep below does not separate it |
| `route.estimate.slope` (`s`, per track) | 1 | proposed; 0.25 lowers the correlation on two placements |
| `route.estimate.via_um` | 3 um | proposed; the sweep below does not separate it |
| `route.estimate.z` | on | the rip-up pass needs a third choice per tree edge |
| `route.estimate.coarsen` | 1 | the coarsening experiment |

Pins sit on the lowest routing layer of the library (`li1` on sky130), with the note `RTE0007`: the pin layer of each master pin is not read. The stack from there to the first wire is in the cost and in the via count.

## Crates

No crate was taken. Checked on crates.io on 2026-11-06: `libreda-pnr` 0.0.4 holds interface definitions only and is AGPL-3.0-or-later (fails cargo-deny); `physdes-rs` 0.1.9 and `iron-shapes` 0.1.1 are geometry types; no crate routes or assigns layers. The program is a few hundred lines on the arrays of the grid; `pathfinding` 4.16.0 (Apache-2.0 or MIT, already in the workspace) would hash states and allocate per search, and the brute force of the tests is a plain enumeration. The trees come from `sc-steiner`, the grid and capacity from `sc-grid`, the parallel building blocks from `sc-kernel`.

## Evidence

**Against OpenROAD's global route.** `cargo xtask bench place-eval --check-openroad` on the three serial_link sky130 placements of [placement scoring](/benchmarks/place-eval-method/): our flow (`placed.def` of `bench corpus pnr`), and the reference flow without and with repair (`bench ref-pnr`). GCells of 6.9 um over `met1` to `met5` on both sides; OpenROAD runs `global_route` with the platform setup [@orfs-sky130hd-fastroute], which derates every layer by 0.2 (not set to 0 here, recorded). Rank correlation is Spearman's over the GCells of the utilisation (ours: demand over free track length, summed over the layers; OpenROAD: usage over capacity); hotspots are the 5 % of the GCells with the highest utilisation on each side, and the share is the part of OpenROAD's that are ours (precision and recall at equal count). No placement overflows in OpenROAD, so the rank correlation of the overflow is not defined. Lengths in um; ours between GCell centres is the measure of a router that keeps GCell coordinates only. Times are the wall time of the step (`live.jsonl`) and of `global_route` in the OpenROAD script, at 8 threads, load average 41 to 44 on a 28-core host (other jobs).

| Placement | RUDY rho | Estimate rho | RUDY hotspots | Estimate hotspots | Our wire length | Ours between GCell centres | OpenROAD wire length | Nets ripped up | Estimate time | `place.congestion` time | OpenROAD `global_route` time |
|---|---|---|---|---|---|---|---|---|---|---|---|
| Our flow | 0.810 | 0.817 | 0.403 | 0.396 | 399 651 | 399 660 | 579 262 | 753 | 44 ms | 7 ms | 636 ms |
| ORFS without repair | 0.617 | 0.706 | 0.269 | 0.350 | 307 022 | 303 455 | 470 359 | 203 | 43 ms | 9 ms | 773 ms |
| ORFS with repair | 0.647 | 0.730 | 0.262 | 0.404 | 320 499 | 316 565 | 488 755 | 252 | 39 ms | 11 ms | 488 ms |

The estimate ranks the GCells closer to OpenROAD's global route than RUDY on the two reference placements (0.706 and 0.730 against 0.617 and 0.647) and shares more of its hotspots (0.350 and 0.404 against 0.269 and 0.262); on our own placement both are at 0.81 to 0.82. It takes 39 to 44 ms where `global_route` takes 488 to 773 ms. OpenROAD's per-net global route length (`report_wire_length -net * -global_route`) is 1.45 to 1.55 times ours between GCell centres; the reason is not established (our trees are the timer's Steiner trees and our routes have no detour beyond a Z), so the totals are recorded, not gated. Our own overflow is in GCells on `met1` and `met2`, where the via cost keeps most wire (on our placement 161 000 um on `met1`, 155 000 um on `met2`, 25 000 um above them), and on `met4` GCells that the power straps block; OpenROAD spreads over the layers.

**Knob sweep** (the same three placements, `bench place-eval` inputs, `sc run` of `lib.load`, `io.read_placed_def` and `route.estimate` with one knob changed, rank correlation and hotspot share against the OpenROAD maps above):

| Setting | Our flow | ORFS without repair | ORFS with repair |
|---|---|---|---|
| defaults | 0.817, 0.396 | 0.706, 0.350 | 0.730, 0.404 |
| `via_um = 1` | 0.817, 0.385 | 0.706, 0.354 | 0.729, 0.412 |
| `via_um = 0.5` | 0.818, 0.378 | 0.705, 0.350 | 0.731, 0.415 |
| `congestion_weight = 16` | 0.820, 0.385 | 0.704, 0.358 | 0.729, 0.415 |
| `z = false` | 0.823, 0.396 | 0.704, 0.350 | 0.731, 0.415 |
| `slope = 0.25` | 0.824, 0.396 | 0.670, 0.350 | 0.692, 0.377 |

No setting moves the 2D correlation by more than 0.01 except the lower slope, which costs 0.04 on the reference placements; the defaults stay `proposed`.

**Cost at 1 and 8 threads.** One `sc run` of `lib.load`, `io.read_placed_def` and the step, five runs each interleaved, median, at a load average of 28 to 41 on the 28-core host. serial_link is our flow's placement (12 554 cells, 13 159 nets, 75 by 76 GCells), Ibex is `ibex.minimal` of `bench corpus pnr` (17 229 cells, 17 792 nets; 17 232 routed, 61 830 tree edges, 4 198 ripped up). `place.congestion` (RUDY and the capacity) is the step the estimate is compared with; the peak resident set is that of the whole process.

| Design | Step | Threads | Step time | CPU (process) | Peak RSS |
|---|---|---|---|---|---|
| serial_link | `place.congestion` | 1 | 13 ms | 0.13 s | 68.1 MiB |
| serial_link | `place.congestion` | 8 | 9 ms | 0.14 s | 68.0 MiB |
| serial_link | `route.estimate` | 1 | 81 ms | 0.20 s | 73.4 MiB |
| serial_link | `route.estimate` | 8 | 48 ms | 0.22 s | 75.3 MiB |
| Ibex | `place.congestion` | 1 | 17 ms | 0.18 s | 83.6 MiB |
| Ibex | `place.congestion` | 8 | 12 ms | 0.18 s | 83.9 MiB |
| Ibex | `route.estimate` | 1 | 116 ms | 0.28 s | 84.1 MiB |
| Ibex | `route.estimate` | 8 | 66 ms | 0.29 s | 84.0 MiB |

The map files have the same bytes at 1 and 8 threads on the three placements. The speedup at 8 threads is 1.7 on these small designs: the step also builds the placement model and the capacity, and the rip-up pass of Ibex routes 4 198 nets in batches whose boxes overlap in the dense core. The serial parts are the batch formation (a scan of the window per batch) and the copy of `D1` into the current demand (one pass over the GCells and layers), both small next to routing the nets.

**Tests.** `sc-route` `tests/it/`: an L by hand (cost, record, demand per GCell, vias with the pin stacks, `an_l_costs_its_length_one_via_per_bend_and_the_pin_stacks`), the pin stack choosing the layer of a straight edge and the cross part on the lowest vertical layer, a local edge with no demand and its lengths, an L turning from a blocked GCell, a Z leaving when both L shapes are blocked (bend column, cost, demand by hand), the demand raising the cost of the rip-up pass, the program against brute force over every pattern and layer on 120 random cases (`the_program_finds_the_least_cost_of_every_pattern_and_layer`), the rip-up pass on two nets over one track by hand (and none at exactly full capacity), incremental reroutes against a full estimate after every move on 300 random nets, two move orders to one placement, batches against one net at a time, the estimate at 1, 2 and 8 threads, and the codes `RTE0004`, `RTE0006`, `RTE0008`. `sc-app` `tests/it/route_estimate.rs`: the 20-cell sky130 DEF (the note `RTE0007`, wire length against the half-perimeter, the map file and its sums, coarsening, `GRD0011` and `RTE0002`, the output and map at 1 and 8 threads).

Mutations that fail them: no pin stack in the program, no via at a bend, the whole GCell for every leg, the Z bend at an end column, the rip-up set from demand at or above capacity, an incremental call that keeps the old first-pass demand of a dirty net, an incremental call without the second-pass replay, and deferred nets that do not block later nets of a batch.

## Open defaults and the experiments that set them

Each experiment records its inputs and key numbers on this page when it runs, and the default changes in place.

| Default or choice | Experiment | Designs and kits |
|---|---|---|
| `route.estimate.coarsen` | Correlation and runtime against the coarsening factor | sky130, ASAP7, ISPD 2018 |
| Wire model for timing in loops | Per-net `groute` RC against calibrated tables and against `steiner` with one unit RC, against extraction; slack correlation per model | sky130, ASAP7 |
| `route.gcell.tracks` | Correlation, runtime and memory against tracks per GCell | sky130, ASAP7, 2 nm kit |
| `route.access.reserve` | Correlation against the reserve factor | sky130, ASAP7, 2 nm kit |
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
