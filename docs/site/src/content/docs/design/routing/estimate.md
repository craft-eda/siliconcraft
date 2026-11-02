---
title: Routing estimate
description: route.estimate and the engine behind it, the pass structure, the exact incremental replay, RC per net, and the wire sources it serves to timing and synthesis.
---

## Decision

`route.estimate` is one fast, deterministic, incremental routing estimate on a placed design, committed or a trial overlay. It gives a per-layer congestion map with ACE metrics [@glare12], and per net the length per layer, the vias and an RC tree. The same engine object, a `GlobalRouter`, stays alive across placement and optimisation moves. It shares the grid, the capacity model, the topology and the pattern code with `route.global`, so the global router adds the maze, not a second model. Nothing of it is built yet; this page is the design the code follows. Every default named "measured" is set by the experiment named in the table at the end of the page.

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

Both are implementations of one `CongestionEstimator` trait, selected by `route.estimate --model`. Probabilistic estimation over L and Z patterns and learned maps are further implementations of the same trait; neither is built.

**Pass structure.** It fixes the incremental semantics below.

1. Pass 1 routes every net with L patterns against the start costs, which depend on capacity only, not on demand. A net's pass-1 route is a pure function of its pins, its topology and the capacity. The pass-1 demand `D1` is the integer sum of all pass-1 routes, so the pass is parallel and its order does not matter.
2. Pass 2 takes the nets that cross an edge overflowed in `D1`, the set `R`, in the fixed net order and in batches of disjoint boxes (the scheduler contract of [global routing](/design/routing/global-routing/#determinism-and-the-scheduler)). Each net's pass-1 route is removed and the net is rerouted with L and Z patterns against the current demand.

**Decision: pattern routing with one rip-up pass, RUDY behind the same trait.** Evidence: CUGR uses 3D pattern routing with layer DP as its first stage on ISPD 2018 and 2019 [@cugr20]; ACE is the congestion metric of the ISPD contests [@glare12]. A probabilistic map gives no layer per net and no committed route, so it cannot feed per-layer RC or the global router; pattern routing gives both from the code the global router needs. Revisit when: RUDY or a probabilistic map predicts the global router's overflow as well at a fraction of the cost on every pinned design; the pattern model then stays for RC only.

**Decision: Z patterns in the rip-up pass, on by default.** A Z with one extra bend inside the net's box [@fastroute06] is what lets a pattern rip-up pass leave an overflowed edge at all; with L patterns only, a rerouted net has two choices per tree edge. The knob is `route.estimate.z` (`on` or `off`). Revisit when: the model comparison shows Z gives no gain in overflow correlation over L only.

## Grid and capacity

The grid is the [grid type](/design/routing/global-routing/#the-grid-and-the-capacity-model): DEF `GCELLGRID` from the GCell grid table, else uniform at `route.gcell.tracks` times the pitch of the lowest routing layer above the pin layer. `route.estimate.coarsen` (default 1) applies on top.

- **Capacity** per edge and layer: the tracks of the track table that cross the edge, minus blocked tracks (routing blockages, cell obstructions, special wiring, fixed wires), with partial blockage counted by the free length fraction, minus the pin-access reserve on the two lowest routing layers. Fixed point `u32`, 1/256 track. A routing layer in `route.layers` without tracks is a coded error.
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

The topology is a pure function of the pin positions, the topology kind and the knobs. The router stores the kind per net (1 byte), so the tree is rebuilt bit for bit. Evidence: the timer already builds Prim-Dijkstra trees on placed Ibex with measured `pd_degree` and `pd_alpha`; one code path in `sc-steiner` serves both. Revisit when: trees on snapped GCell points (CUGR's form [@cugr20]) give better congestion correlation; congestion then uses snapped trees and RC keeps the DBU tree, at the cost of two trees per net. Revisit the Prim-Dijkstra threshold when: Prim-Dijkstra on critical nets does not improve slack correlation against OpenROAD's routed timing.

## Layer assignment

The first `LayerAssign` implementation is CUGR's bottom-up DP over the tree [@cugr20]. It minimises wire, via (pin via stacks included) and congestion cost from the `CostModel`. The cost model has a criticality term, criticality times layer R times downstream C, as TILA [@tila15]; its weight is 0 by default. `CriticalityProvider::refresh` exists, and the estimate calls it once before it runs when a provider is given.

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
| Topology kind | 1 byte per net |
| Pass-1 route record, and the pass-2 record for nets in `R`: per tree edge the pattern, the Z bend (`GIdx`) and up to three leg layers | 6 bytes per tree edge, in a CSR with a 4-byte offset per net |
| Layer lengths and vias | Derived from the records on request, not stored |

The DBU tree is not stored. It is rebuilt from the pins and the stored kind by the same `TopologySource`, so a net's RC tree is reproducible from the router state and the view alone. At about 3.5 tree edges per net this is about 25 bytes per net, about 1.8 GB at 70 million nets, plus up to 2x for nets in `R`. Storing DBU trees (about 13 bytes per node, about 5 nodes per net) would add about 4.5 GB at that size. The rebuild costs one Steiner tree per net per timer read; the timer caches its RC tree per net, so it happens once per net per change.

**Decision: incremental updates are exact.** Because a pass-1 route depends only on the net and the capacity, an incremental call reproduces the full run:

1. Remove the old pass-1 records of the dirty nets from `D1` (integer subtraction, order-free, parallel). Route the dirty nets' pass 1 against the start costs. Add the new records to `D1`.
2. Recompute `R` from the overflowed edges of `D1` and a per-edge net list kept for overflowed edges only.
3. Replay pass 2 over all of `R` from `D1`, in net order and disjoint-box batches, as the full run does.

The result is bit-identical to a full estimate on the same placement and capacity, whatever moves led there. The cost is pass 1 on the dirty nets plus pass 2 on `R`. When `R` exceeds `route.estimate.replay_share` of all nets, the call reports a note and runs the full estimate: the same result at the plain cost. The approximate form (dirty nets rerouted against the current demand of all others) is cheaper when `R` is large but path-dependent: two move orders give different maps, and loop decisions and gates would depend on history. Evidence: placement and optimisation make many small moves; a full estimate costs O(nets), the replay O(dirty + `R`). Revisit when: `R` exceeds about 20 % of nets on the pinned routable designs, so that the replay misses the incremental target; the approximate mode then becomes an option for engine loops only, each loop ending with a full estimate before it reports or commits.

- **Dirty set.** Nets whose pins moved; nets created or removed by netlist edits (split and merge of a buffered net); nets whose topology kind changed (criticality bucket); nets whose box covers a GCell whose capacity changed (macro moved, power grid rebuilt, blockage edited). `sc-app` builds the set from the transaction delta; the router never polls.
- **Changed nets.** The router returns the nets whose final route changed, in pass 1 or pass 2, and `sc-app` passes them to the timer as wire-dirty nets.
- **Ownership.** The live router belongs to the `sc-app` command that runs a loop: the optimisation loop, routability-driven placement, the synthesis provider's trial, or a timing command with `timing.wire = groute`. It lives as long as that command and is never checkpointed or shared between commands. Every command starts from a full estimate, so a resumed flow sees the same values as an uninterrupted one by construction.
- **Determinism.** Pass 1 runs in parallel (`try_map`) and commits integer sums. Pass 2 runs the nets of `R` in the fixed net order in disjoint-box batches from `D1`. The pattern DP sits behind a kernel trait with the CPU backend only. Commands and gates read a full estimate, or an incremental state that equals it; the debug knob `route.estimate.check_full` checks this, as `timing.check_full` does for the timer.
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

`Estimate` and the result of `route.estimate` hold:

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

| Design | Full estimate | Incremental, 1 % of nets | Peak memory beyond netlist and placement |
|---|---|---|---|
| Design S (5M nets, sky130) | < 60 s | < 5 s | < 3 GB |
| `mempool.minpool` placed (1M cells) | < 15 s | < 1 s | < 1 GB |
| Largest ISPD 2024 design [@ispd24gr] | < 120 s | not run | < 6 GB |
| Synthetic, 70M nets, sky130 | < 15 min | < 60 s | < 12 GB |

Work is O(P log P) for topology plus O(E L^2) for the DP (P pins, E tree edges, L layers).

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
