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
| SPRoute 2.0 [@spro22] | Bulk-synchronous batches of overlapping nets on frozen usage, nets dealt in space | Keeps its threads when nets overlap; 4.3x at 8 threads on its maze | Its batch sizes read the thread count and it picks an edge at random; 2D |

Negotiated congestion is a Lagrangian relaxation of the capacity constraints with the history term as the multiplier; FGR [@fgr08] makes this explicit. We use the PathFinder form because its schedule is published and simple, and because integer history fits the determinism contract.

**Decision: 3D routing with layer DP from the start.** Evidence: layer choice drives wire RC for timing, and CUGR [@cugr20] reports detailed-routability-aware 3D routing on ISPD 2018 and 2019. Risk: the 3D maze is slower; the multi-level maze and bounded boxes address it. Revisit when: the comparison of 3D DP against a 2D route plus layer assignment ([@cola08]; see [extension points](/design/routing/extension-points/)) shows the 2D form gives equal guide quality at lower cost on the pinned designs.

## The grid and the capacity model

**The grid is a type with one sorted coordinate array per axis**, GCell boundaries in DBU, not a pitch: `sc_grid::TileGrid` (page [grid and capacity](/design/routing/grid-and-capacity/)). A uniform grid is the common case; DEF `GCELLGRID` with several patterns and coarsened grids use the same type. A `coarsen(fx, fy)` view merges GCells; `CapacityMap::coarsen` and `coarsen_sum` carry capacity and demand onto it, so the estimate and the multi-level maze can run on a coarser grid of the same design. Distances in the A* heuristic come from the coordinate arrays (prefix sums), never from a constant pitch. A GCell is one index type, `sc_grid::Tile` (`u32`, row by row); a GCell coordinate in the `groute` record is `u16` per axis.

**The grid comes from the DEF if it has one, else it is uniform.** The pitch is `route.gcell.tracks` times the pitch of the lowest routing layer above the pin layer (`met1`, 0.34 um on sky130). No published default exists for our floorplans. The default is to be measured on the pinned sky130 design (wirelength, overflow and runtime against size) and recorded here. Revisit when: that measurement gives a different default.

The grid has one plane per routing layer. The resource is the edge between two neighbouring GCells along the layer's tracks, as in NTHU-Route 2.0 [@nthuroute2-10], FGR [@fgr08] and CUGR [@cugr20]; one value per GCell and layer holds the edge from the previous GCell. A wire puts one GCell length of demand on every edge it crosses, counted from centre to centre. Wrong-way wires are not routed in global routing. See [routing estimate](/design/routing/estimate/#the-resource-is-the-edge-between-two-gcells) for the decision.

- **Capacity** per edge is the number of tracks of the layer that cross the edge, minus tracks fully blocked by routing blockages, cell obstructions, special wiring and fixed wires, with partial blockage counted by the free length fraction. `sc_grid::CapacityMap` builds it per GCell and layer from tracks, blockages, obstructions and special wiring; fixed regular wires are not in it. `CapacityMap::edges` takes the smaller of the two GCells of an edge (`RouteGrid::new`), our own rule; the [span measurement](/design/routing/estimate/#the-resource-is-the-edge-between-two-gcells) is its evidence. The router plans with a share of that hard capacity that falls with the pins and the wire of the nets in the GCell (next section). Capacities are fixed point (`u32`, 1/256 track).
- **Demand** per edge is wires: one GCell length for every edge a wire crosses. Vias put no demand on an edge; a via costs `route.estimate.via_gcells` GCell sides in the search.
- **History** per edge is fixed point and grows with overflow each rip-up iteration [@pathfinder95].
- **Layout** is a struct of arrays per layer, row-major per layer plane, so a GPU backend can take it as a resident view. A 3D edge takes 12.1 bytes, within a budget of 16.

## The capacity the router plans with

**Decision: the router plans with a share of the free tracks of each GCell, and the share falls with the pins and the wire of the nets in that GCell.** This is the soft capacity of SPRoute 2.0 [@sproute2-22]: `soft = ratio(cong) * hard`, with `hard` the free tracks of `CapacityMap`, `cong = pin density + w * RUDY` and a logistic ratio `min + (max - min) / (1 + exp((cong - mid) * k))`. The router, its cost, its overflow and the overflow it reports are all counted against the soft capacity; `CapacityMap::derate` applies the ratio per tile and layer (page [grid and capacity](/design/routing/grid-and-capacity/)). Code: `sc_route::reserve` (`local_use`, `congestion`, `Reserve`, `reserve_capacity`), called by `route.estimate` and `route.global` after the capacity is built (and coarsened). The note `RTE0034` says when it is on. `reserve_min` above `reserve_max` is the error `RTE0036`. `place.congestion` counts against the hard capacity (the free tracks); only the router and its overflow use the soft one.

- **Pin density** of a GCell is its pins over its routing sites (the product of the tracks of the lowest horizontal and the lowest vertical layer in it). **RUDY** [@rudy07] is the wire of the nets (half-perimeter, spread over each net's box by overlap) over the free track length of all layers in the GCell. Both are pure numbers, so one setting fits a kit of any pitch. A net with one tile costs O(1); a net costs the tiles of its box, as RUDY does.
- **The knobs** (`route.estimate.reserve_*`): `max` is the share left where nothing is used locally, 0.9 by default, the soft capacity of SPRoute 2.0 at low congestion ("about 90 % of the hard capacity"); `min` is the bottom line under heavy use; `mid`, `slope` and `rudy_weight` shape the ratio; `layers` names the layers it applies to (all when empty). The published value is `max`. SPRoute 2.0 gives the form and says its parameters differ per layer and are the same for every benchmark, but the text states no other value, so `min`, `mid`, `slope` and `rudy_weight` are `proposed`. `min` defaults to `max`, so the default is the uniform 0.9 share without a shape. The default applies it on every layer; that is our choice, because the parameters of SPRoute 2.0 are per layer. The value 0.9 was measured on `ibex.minimal` only for wire and for the repair of the reference tool; on `ibex.full` only the first pass of our router was measured (+1.6 %). Both `max` and `min` at 1 plan with all free tracks, as before.
- **A kit chooses its own shape and layers** in `bench/reference/synth.toml` (`route_reserve`), which `bench corpus pnr` passes to the `route.global` step. The reference flow of the sky130 platform does the same in its own tool: it sets a capacity adjustment of 0.2 on every routing layer before its global route [@orfs-sky130hd-fastroute], that is a uniform share of 0.8. The sky130 kit plans with no reserve (`max = min = 1`): its capacity counts the power stack pads and the pin accesses, which the reserve stood for (see [the reserve](/design/routing/grid-and-capacity/#the-reserve) on the grid and capacity page). `bench place-eval` passes the kit reserve to `route.estimate` and `route.global`.
- **Parallel work.** The pins and the wire are integer sums (atomic adds of 8 fractional bits of wire from chunks of 1024 nets), the ratio is one `libm::exp` per tile and the derate is integer, so the capacity is the same at any thread count (`use_is_the_same_at_any_thread_count`; the guides of `ibex.minimal` and `ibex.full` have the same SHA-256 at 1 and 16 threads). The serial part is none. Memory on the shaped path is about 32 bytes per tile at the peak (12 for the pin and wire counts, 8 for the congestion, 4 for the ratios, the rest while the counts leave the atomics), on the coarsened grid. The uniform path (`min = max`, the default) takes no pin or wire counts and no congestion or ratio arrays: it scales each layer by the one share in place.

**Literature.** SPRoute 2.0 is the method read. CUGR [@cugr20] has no capacity reduction for pins: its pin-access handling is patching of the guides of hard-to-access pins after the route (read in the DAC 2020 text). GLARE [@glare12] counts pin density and local wires in a routability measure; its paper is paywalled and not read, so nothing here is taken from it. FastRoute 4.0 [@fastroute4-09], NCTU-GR 2.0 [@nctugr2-13] and NTHU-Route 2.0 [@nthuroute2-10] plan with the capacity they are given (the statement of SPRoute 2.0); none is read for a pin term.

**Evidence.** `ibex.minimal` sky130 placed DEF of the corpus run, GCells of 6.9 um over `met1` to `met5`, the corpus guides' flow (`route.global`, then `io.write_guides`). "Off" is `reserve_max = reserve_min = 1`, the capacity of main: its guides give OpenROAD 28733, 22546 and 11647 violations at the first, second and eighth iteration of `detailed_route`, the numbers of the stage-0 measurement, and our repair 65852 then 46350. Shape `(min, mid, slope)` with `max = 1` and `rudy_weight = 1`.

| Reserve | Wire (um) | Vias | Overflow on the soft capacity (um, GCell and layer pairs) | Our first pass (`sc-drc`) | OpenROAD, iterations 0 / 4 / 8 on these guides |
|---|---|---|---|---|---|
| off (main) | 603 583 | 116 276 | 0, 0 | 65 852 | 28 733 / 14 681 / 11 647 |
| uniform 0.9 | 607 072 (+0.6 %) | 114 699 | 0, 0 | 63 618 | 27 599 / 12 012 / 8 773 |
| uniform 0.85 | 610 778 (+1.2 %) | 113 851 | 0, 0 | 62 447 | not run |
| shape (0.8, 0.5, 4) | 609 482 (+1.0 %) | 114 900 | 0, 0 | 62 381 | 26 075 / 10 212 / 6 269 |
| shape (0.7, 0.5, 4) | 615 767 (+2.0 %) | 114 890 | 0, 0 | 60 250 | 26 397 / 8 164 / 3 812 |
| shape (0.5, 0.3, 8) | 696 890 (+15.5 %) | 128 345 | 6 182, 2 695 | 54 910 | 25 940 / 3 650 / 962 |

Our first routes (row 0) by rule on the same DEF, by `sc-drc` and by the checker of the reference tool (`drt::check_drc`, `cargo xtask bench route-detailed --set route.detailed.iterations=0`): off 65 852 and 68 472 (short 29 899, metal spacing 35 143, cut spacing 2 343, cut short 1 077); shape (0.8, 0.5, 4) 62 381 and 64 806 (short 26 829, metal spacing 34 738); the shape (0.7, 0.5, 4) 60 250 and 62 608 (short 25 398, metal spacing 34 056, cut spacing 2 209, cut short 936). Our own repair (a net is ripped in one window of a colour, see [detailed routing](/design/routing/detailed-routing/)) ends at 41 014 violations with the shape (0.7, 0.5, 4) and at 43 663 with the uniform 0.9, no net open in either; main's repair, before that rule, ended at 46 350 (48 803 by the checker of the reference tool). Before that rule the same run with the shape (0.7, 0.5, 4) ended with one open net (a net ripped in two windows of one colour), which the rule removes.

Reading. A reserve moves the wire by 0.6 to 15 % and the first routes of our router by 3 to 17 %; it moves the repair of the reference tool on these guides much more: the count at iteration 8 falls to 0.54, 0.33 and 0.08 of main's for the three shapes, against iteration 0, which falls by 8 to 10 %. The first pass is a poor measure of the guides, the repair is the measure. A uniform share gives the smallest change at the same wire; the local use matters more than the level (the shape (0.7, 0.5, 4) reaches 3 812 at +2.0 % wire, where 0.9 uniform at +0.6 % reaches 8 773). Capacity 0.8 on `met2` to `met4` only gave a first pass 6.5 % lower at +2.1 % wire (not run in OpenROAD), no better than the shape on all layers.

`ibex.full` sky130 (the same flow, 16 threads, load average 14 to 21 from other jobs, two runs each, global route and guides, one process):

| Reserve | Wire (um) | Vias | Overflow (um, GCell and layer pairs) | Wall (s) | CPU (s) | Peak RSS (MiB) | Our first pass (`sc-drc`) |
|---|---|---|---|---|---|---|---|
| off (main) | 14 671 198 | 2 131 380 | 1 085, 594 | 41 to 46 | 135 | 1 528 to 1 617 | 1 514 947 |
| uniform 0.9 | not run | not run | not run | not run | not run | not run | 1 539 760 (+1.6 %) |
| shape (0.8, 0.5, 4) | 15 537 077 (+5.9 %) | 2 235 571 | 33 784, 14 917 | 72 to 81 | 256 to 271 | 1 528 | 1 671 698 (+10.4 %) |
| shape (0.7, 0.5, 4) | 15 413 053 (+5.1 %) | 2 222 909 | 96 422, 26 085 | 99 to 103 | 342 to 347 | 1 533 to 1 535 | 1 554 673 (+2.6 %) |

`ibex.full` does not gain: it is a dense placement that overflows even on all the free tracks (1 085 um on 594 pairs), its first pass has 1.5 million violations, and a reserve makes the overflow and the detours larger without lowering the count (the three settings move it by +1.6 %, +2.6 % and +10.4 %, so the first pass of this design reads as noise to the reserve). The OpenROAD checker could not count it: a tile of its report is at the cap of 10 000 markers (`route-detailed` stops with that error). ibex.minimal, the design the reserve is for, is routable on its free tracks.

`ibex.minimal` global route, process total of `lib.load`, reading, `route.global`, writing the guides: at 16 threads off takes 0.49 to 0.58 s wall and 0.71 to 0.78 s CPU, the shape (0.8, 0.5, 4) 0.74 to 0.84 s and 1.56 to 1.63 s, the shape (0.7, 0.5, 4) 0.81 to 0.91 s and 2.00 to 2.13 s; at one thread off 0.60 to 0.68 s, the shape (0.7, 0.5, 4) 1.36 to 1.42 s; peak RSS 124 to 127 MiB, 129 and 131 MiB. The guides are the same at 1 and 16 threads for both designs (SHA-256 equal).

**Choice.** The tool default is the published uniform 0.9 share (`max = min = 0.9`); the sky130 kit data (`route_reserve` in `bench/reference/synth.toml`) sets none (`max = min = 1`). The shaped settings above are measurements, not the kit value, because `ibex.full` does not gain from them: its first pass is 2.6 % worse with (0.7, 0.5, 4) and 10.4 % worse with (0.8, 0.5, 4), and no setting lowers it; the wire grows by +5.1 % and +5.9 %. They did lower the repair of the reference tool on `ibex.minimal` (11 647 to 3 812, 6 269 and 962 at iteration 8) at +2.0 %, +1.0 % and +15.5 % wire, so the curve stays here for a later choice. Costs that go with the shaped settings: the global route takes 2 to 3 times the CPU, because the router works on the soft overflow until its stall rule stops it.

Revisit when: a shape lowers the first routes of `ibex.full` too, or a design that overflows on its free tracks (`ibex.full`) needs another rule, for example a reserve only where the free tracks are not already over-subscribed; the reference tool's repair on an ASAP7 design (not measured) points to another shape; the CPU of the global route on the soft capacity is cut; access-point counts replace pin counts.

## The ISPD 2008 contest gate

**Decision: the global router is judged on the ISPD 2008 benchmarks by the contest evaluator, with a gate against a pinned published table.** `cargo xtask bench ispd2008` (outside CI, `nix develop .#bench`) reads each benchmark with the reader of `sc_routefmt::ispd08`, routes it with the engine of `route.global`, writes the routes in the contest output format, runs the contest script `eval2008.pl` as a `perl` process and prints total overflow, maximum overflow and wirelength (vias count one tile each) against `bench/reference/ispd2008.toml`. The benchmarks and the script come from the contest page and are pinned by hash in `nix/ispd2008.nix` and `nix/ispd2008-eval.nix`; neither states a licence, neither is copied into the repository. The script decides the numbers; nothing in our code is trusted for them. The reference is NTHU-Route 2.0 [@nthuroute2-10] as the authors' page prints it (results of 10/20/2008, one source per row of the table); the results of NCTU-GR 2.0 [@nctugr2-13] and FastRoute 4.0 [@fastroute4-09] are not pinned because their tables were not read. The gate: total overflow 0 on every design the reference routes with 0 (12 of 16), and on those the wirelength within +5 % geometric mean and +10 % each. Nets of more than 1000 pins and nets inside one tile get no route, which the contest allows.

**The router's resource model is the contest's.** The contest counts capacity per edge between two tiles, in units of wire width plus spacing, with per-edge adjustments for blockages, and so does the router (see [the grid and the capacity model](#the-grid-and-the-capacity-model)). The adapter gives the edge from a tile to its next neighbour along the layer's direction its contest capacity in wires, held by the further tile (`RouteGrid::from_edges`). The contest charges a net `max(net width, layer width) + spacing` per edge; the adapter charges every net the layer width, so it refuses a problem with a net wider than a layer minimum (`IGR0006`). The benchmarks of this table have none. A wire from tile centre to tile centre puts one wire on each edge it crosses and a pin counts in its tile, so the overflow the router keeps is the evaluator's. A layer with capacity in neither direction takes the direction of its neighbour; an adjustment against the direction of its layer is counted and not used. The cost of a via is one tile side, the contest's own via cost.

**Measured** (`bench ispd2008 --only <design>`, one design per process, the default thread count on a 28-core host shared with other jobs, default `route.global` knobs; every route file accepted by `eval2008.pl`, which stops on a segment that is not a straight line, on segments that do not reach pin 0 ("disjoint") and on a net with pins in several tiles and no segment ("unrouted"), and prints `net N pin (...) not attached` for a pin that no segment reaches without stopping; the bench counts those lines and fails a design that has one). WL is the evaluator's, the reference is NTHU-Route 2.0. Each cell holds the alternative of stopping the main stage after 15 iterations without a better state, with no refinement and at most 100 iterations (`patience`), and then the stages of the default (the main stage to 0.0002 of the edge and layer pairs or 50 iterations, then at most 10 iterations of the refinement stage), run back to back on the same tree otherwise. CPU is the user time of the process, which includes reading:

| Design | Total overflow | Max overflow | WL ratio | Iterations | Route wall (s) | CPU (min) | Peak RSS (MiB) |
|---|---|---|---|---|---|---|---|
| adaptec1 | 104, 0 | 4, 0 | 1.282, 1.137 | 100, 52 | 2 402, 985 | 158, 84 | 1 299, 1 191 |
| adaptec2 | 14, 6 | 2, 2 | 1.090, 1.032 | 95, 37 | 632, 119 | 36.4, 8.9 | 1 170, 1 179 |
| bigblue1 | 572, 6 | 4, 2 | 1.319, 1.155 | 87, 60 | 4 285, 2 553 | 296, 169 | 1 174, 979 |
| newblue1 | 1 224, 684 | 4, 8 | 1.068, 1.055 | 65, 60 | 882, 471 | 51.4, 29.1 | 977, 1 080 |
| newblue2 | 0, 0 | 0, 0 | 1.021, 1.020 | 17, 9 | 26.6, 20.0 | 2.7, 2.5 | 1 068, 1 005 |

Pins not attached: 0 on every run. The load average at the start of a run was 14 to 27 for the patience rule and 5 to 12 for the default, and rose to 40 to 60 during some of the patience runs (the wall times carry it; the CPU times carry it less). The reference routes all five with overflow 0. With the default the overflow is 0 on adaptec1 and newblue2, 6 on adaptec2 and bigblue1 and 684 on newblue1, so the gate is met on two of the five; the other eleven designs are not run. The refinement stage ends adaptec1 clean from a state the main stage left with a few hundred pairs. CPU falls on all five (by 47 %, 76 %, 43 %, 43 % and 7 %), and the wire is 2 to 16 % above the reference. On newblue1 and bigblue1 the main stage runs to its bound of 50 iterations; the refinement stage takes bigblue1 from several hundred to 6 and newblue1 to 684. All 16 designs read without error (`bench ispd2008 --read-only`).

Reading. Two alternatives were not chosen. (1) The tile model: demand per tile (the mean of the two edges of a tile against the smaller edge capacity, a pattern route counted by its length from the pin), measured with the PathFinder-form cost of the earlier default (`(b + h) p`, present factor 0.5 growing by 1.5 per iteration, history growing by the overflow in tracks, stop when the least overflow fell by less than 3 % over 5 iterations; at most 30 iterations) against the edge model with the same cost, same designs (the evaluator's numbers):

| Design | Overflow, tile model | Overflow, edge model | Max, tile | Max, edge | Iterations, tile | Iterations, edge | WL ratio, tile | WL ratio, edge |
|---|---|---|---|---|---|---|---|---|
| adaptec1 | 104692 | 60362 | 14 | 4 | 11 | 10 | 1.103 | 1.125 |
| adaptec2 | 34666 | 7100 | 18 | 4 | 13 | 11 | 1.061 | 1.083 |
| bigblue1 | 145410 | 117126 | 18 | 6 | 11 | 10 | 1.118 | 1.162 |
| newblue1 | 52312 | 13174 | 12 | 6 | 13 | 11 | 1.047 | 1.064 |
| newblue2 | 62356 | 0 | 22 | 0 | 15 | 12 | 1.047 | 1.050 |

(2) That PathFinder-form cost on the edge model, the right half of the second table: overflow falls to iteration 5 or 6 on four designs and then rises while the present factor grows, and the patience rule keeps the best state (60 362, 7 100, 117 126 and 13 174 above, against 142, 22, 534 and 1 256 with the cost of NTHU-Route 2.0); on newblue2 the cost of NTHU-Route 2.0 gives 1.020 against 1.050 of wire. The NTHU cost alone on the tile model was measured on `adaptec2` in a probe at 15 904 against 34 666 and 7 048 on the edge model with the earlier cost: both the edge model and the cost are needed.

**The edge model on the corpus flow** (`bench corpus pnr`, sky130, `--threads 16`, against the tile model on the same placement, with the earlier PathFinder-form cost). `ibex.minimal`: overflow 0 on both; 13 iterations against 6; grid wire 574 184 um against 572 203; vias 113 754 against 112 737; first pass of `route.detailed` 61 386 violations against 63 699 (shorts 25 636 against 27 070); route stage CPU 1.1 s against 0.8 s. `ibex.full`: the router stops at 12 iterations on both (patience on the edge model, stall on the tile model); overflow 3 437 um in 2 569 pairs against 976 um in 810, which are different measures (an edge is counted only against its own demand); grid wire 13 857 860 um against 13 845 564; vias 2 101 193 against 2 070 110; first-pass violations 1 073 315 against 1 099 158; route stage CPU 97.6 s against 96.9 s. OpenROAD's detailed router (8 threads) on the guides of `ibex.minimal`: violations after the first iteration 25 243 on the edge model against 26 941 on the tile model, 21 162 against 21 975 after the second. Nets inside one GCell put no demand on the edge model; the first-pass violations do not rise for it on either design, so the reserve is not extended with a local-use term.


**The cost of NTHU-Route 2.0 on the corpus flow** (`bench corpus pnr`, sky130, `--threads 16`, against the edge model with the earlier cost above; the base is a run at a load average of 8 to 20). `ibex.minimal`: overflow 0; 17 iterations against 13; grid wire 569 850 um against 574 184 (-0.8 %); vias 114 060 against 113 754; first pass of `route.detailed` 61 113 violations against 61 386; `groute` step 1.8 s CPU against 1.1 s (load average 14). `ibex.full`: overflow 3.4 um in 1 pair against 3 437 um in 2 569, stopped by patience at 75 iterations (the state of iteration 60 kept) against 12; grid wire 14 099 456 um against 13 857 860 (+1.7 %); vias 2 148 071 against 2 101 193 (+2.2 %); first-pass violations 971 233 against 1 073 315 (-9.5 %); `groute` step 518.8 s CPU and 137 s wall against 97.6 s CPU and 24 s wall (load average 5 before the run and 19 after). The metric `route.global.saturated` of the route on its placement is 386 031 975 of 4 029 712 226 searched nodes (9.6 %); it counts a step at the cap, which includes edges of capacity 0, whose ratio is held at 16. OpenROAD's detailed router (8 threads, `-droute_end_iter 3`, load average 20 to 200) on the guides of `ibex.minimal` (ours from the earlier form of the cost, divided by `b(i)`), violations after iterations 0, 1, 2 and 3: ours 23 633, 20 026, 19 229, 14 286; the guides of the edge model with the earlier cost 25 243, 21 162, 21 032, 16 583; OpenROAD's own global route on the same placement 32 542, 25 645, 24 478, 14 054. The routed output of `ibex.minimal` is the same at 1 and 16 threads (`bench corpus pnr-determinism`).

**The refinement stage on the corpus flow** (`bench corpus pnr`, sky130, `--threads 16`; each pair is the patience rule, then the default, run on the same tree otherwise; the patience runs at load averages of 36 to 80, the default runs at 60 to 180 from other jobs, so the wall times of the `groute` steps are not comparable and the CPU times are only roughly). `ibex.minimal`: overflow 0 on both, 15 iterations against 14; grid wire 601 134 um against 601 003; vias 114 851 against 114 884; first pass of `route.detailed` 67 894 violations against 68 131 (+0.3 %); `groute` 2.2 s CPU on both. `ibex.full`: overflow 42.5 um in 15 pairs after 100 iterations (the state of iteration 94 kept) against 0 after 51 iterations; grid wire 14 711 802 um against 14 334 669 (-2.6 %); vias 2 346 198 against 2 214 160 (-5.6 %); first-pass violations 1 126 326 against 1 125 483 (-0.1 %); `groute` step 1 975 s CPU against 911 s, a cut of 54 % of the CPU with the overflow gone, peak RSS 751 MiB against 704. The CPU of the patience run is higher than the 519 s measured on an earlier placement of the same design at a lower load; the same tree measured twice differs with the load, so the two runs above are one pair, not a rate. The routed output of `ibex.minimal` is the same at 1 and 16 threads (`bench corpus pnr-determinism`).

Revisit when: the wire of the late iterations is brought back by a wirelength refinement, the threshold is swept on all 16 designs, or a bulk batch with a cost that rises with its own demand lets the refinement stage use threads.

## The global route result

`route.global` stores the global route as the extension `groute`, with two checkpoint sections, each a format byte and a canonical postcard encoding:

- `groute.grid`: the GCell boundaries per axis in DBU, the routing layers (name and direction), the pin layer as an index into them and, for a route of `route.global`, the inputs of its capacity (the side of a GCell, the layer range, the coarsening and the reserve settings of `route.estimate`, floats by their bits), which with the design give the capacity the router planned on again (`sc_route::host::usable_capacity`); a route read from guides has none;
- `groute.nets`: per routed net, by net row in ascending order, its wires (layer, row or column, first and last GCell, from GCell centre to GCell centre), its vias (lower layer, GCell) and the GCells of its pins, as offsets into three lists.

A pattern-routed net is stored in the same form: its pattern legs between GCell centres, merged per layer and line, and one via per layer crossed at each bend and in each stack (between routing layers; the levels from the pin layer up to the lowest routing layer follow from the pin GCells). Compaction renumbers the nets and drops the route of a dropped net. The command provides the fact `global_routed`; every command that moves or resizes a cell or changes a net invalidates it, so a stale route is never read as current. The reader checks the format byte, the canonical form, the offsets and that every layer and GCell lies inside the grid. A wire takes 8 bytes, a via 6 and a pin GCell 4, plus 12 bytes of offsets per net. The optional `groute.patterns` section (the pattern record of nets that the maze did not reroute, so their RC keeps the DBU geometry of the estimate) is not built.

**Decision: store the global route.** Evidence: resume between `route.global` and `route.detailed` needs no reroute, timing (`timing.wire = groute`) and the GUI read it, and it is the guide source; the size is bounded at about 128 bytes per net. Revisit when: at design A scale recomputing the global route costs less than holding and loading it.

## Topology and pattern routing

1. **Topology.** A `TopologySource`: FLUTE [@flute08] for nets below the criticality threshold `route.timing.pd_threshold`, Prim-Dijkstra [@pd18] for critical nets, and the stored topology for clock nets in `ctree`. The code is the existing port in `sc-steiner`. The tree is built on the DBU pin points and then mapped onto the grid: each node goes to the GCell that holds it, and a tree edge inside one GCell is a local edge with no wire demand. A net above `route.max_degree` uses net breaking. See [topology](/design/routing/estimate/#topology) on the estimate page.
2. **3D pattern routing.** Each tree edge is an L in the first pass; a pattern rip-up pass reroutes the nets on overflowed edges with L and Z shapes (FastRoute's pattern set [@fastroute06]), Z on by default (`route.estimate.z`). Layers are chosen by a bottom-up DP over the tree that minimises wire, via and congestion cost, with the via stack to each pin included [@cugr20]. Layer assignment happens in this pass.

**Decision: the Steiner code lives in `sc-steiner`.** Evidence: routing should not depend on the timer, and placement may need the trees; one implementation serves timing and routing. No maintained Rust crate for rectilinear Steiner minimal trees was found. Revisit when: a maintained crate with a published-algorithm match appears.

## Layer assignment stage

Layer choice is one implementation of a `LayerAssign` stage trait. A second implementation runs on stored `groute` after rip-up and reroute: a timing-driven incremental pass that moves wires of critical nets to lower-resistance layers under congestion and detour limits, as TILA [@tila15]. It is off by default until measured. The same trait lets a 2D route plus separate layer assignment ([@cola08]) run as a comparison, on a 2D view of the grid. The criticality provider has a `refresh` that the router calls between rip-up phases and before the post-pass, so slack computed on current global routes replaces the pre-route estimate.

## The layers of a wire

**Decision: wire on a layer costs more with its resistance, and a via costs GCell sides.** One DBU of wire on a layer costs `route.estimate.layer_r_weight` (`w`, 0.8) times `R / Rmax` more, with `R` the resistance per length of the layer and `Rmax` the largest of the routing layers; a via level costs `route.estimate.via_gcells` (0.435) GCell sides of wire. A wire pays for a via stack to a cheaper layer once it is long enough, so long nets go up and short nets stay low. The term depends on the layer only, so the first pass still depends on the capacity alone and the incremental replay stays exact. The resistance is the layer resistance of the timing cost of a segment in layer assignment [@cpla16, Eqn. (2)], for every net and without the capacitance. The weight is our own value. A routing layer without a resistance turns the term off, with the note `RTE0033`.

**What was wrong.** CUGR's cost [@cugr20, Eqn. (4)] has no term per layer: on an empty GCell every layer costs its length, and ours followed it. On our runs the logistic term stays at 1 until a GCell is nearly full: at the 14 free tracks of a mean `met1` GCell it adds 3e-6. The start costs read no demand either. So only the via stacks speak, and they say stay low; a net leaves the lowest layers only when a rip-up finds a GCell full, whatever its length. Capacity is not the cause: over the same GCells our mean free tracks and the capacity the reference global router reports agree within 6 % on `met1` to `met5` on sky130 and within 1 % on `M3` to `M7` on ASAP7 (`M2`: 11.1 against 14.7), and our `met1` is 27 % full on Ibex. The derating of the reference shows in its usage, not in that capacity. The via cost is not the cause: at a via cost of 0 the long nets stay as low (table). A via cost in microns was a second fault: 3 um is 0.43 GCell sides on sky130 and 5.3 on ASAP7, where it took the wire to +10 % against the reference and 15 iterations.

`ibex.minimal`, same placement. Wire by guide file between `GCell` centres, in mm, per net by the half perimeter of its box; share is the wire of the class above the two lowest routing layers, stacks to pins left out.

| Guides, sky130 | `met1` | `met2` | `met3` | `met4` | `met5` | Share at 1-4, 5-16, 17-48, 49+ `GCell`s | Cells on two adjacent layers |
|---|---|---|---|---|---|---|---|
| `w = 0`, via 3 um | 269.4 | 254.3 | 31.7 | 33.6 | 0.1 | 0.11, 0.19, 0.08, 0.06 | 45314 |
| `w = 0`, via 0 | 245.6 | 250.0 | 73.8 | 64.5 | 1.6 | 0.26, 0.37, 0.13, 0.09 | 76077 |
| `w = 0.4` | 182.7 | 203.8 | 115.6 | 80.8 | 0.3 | 0.02, 0.23, 0.44, 0.71 | 45966 |
| `w = 0.8` | 150.5 | 179.1 | 145.9 | 105.2 | 4.9 | 0.05, 0.31, 0.56, 0.85 | 53408 |
| Reference global router | 209.1 | 217.4 | 104.5 | 66.0 | 6.2 | 0.01, 0.23, 0.34, 0.58 | 46033 |

| Guides, ASAP7 | `M2` | `M3` | `M4` | `M5` | `M6` | `M7` | Share at 1-4, 5-16, 17-48, 49+ | Cells on two adjacent layers |
|---|---|---|---|---|---|---|---|---|
| `w = 0`, via 3 um | 19.3 | 44.5 | 18.2 | 1.3 | 0.0 | 0.0 | 0.19, 0.23, 0.22, 0.26 | 66389 |
| `w = 0.8` | 10.6 | 15.2 | 15.8 | 11.0 | 12.4 | 11.8 | 0.19, 0.60, 0.73, 0.85 | 93313 |
| Reference global router | 27.9 | 28.3 | 8.8 | 7.9 | 0.1 | 0.8 | 0.18, 0.14, 0.30, 0.39 | 48700 |

The guides decide detailed routing by a wide margin; the checker of the reference counts the first pass of each router on each guide file (`cargo xtask bench route-detailed` for the routers, `io.read_guides` and `grt::read_guides` for the guides, reference at commit `6556255d`, 16 threads, load average 40 to 160):

| Guides | `route.detailed` sky130 | Reference, first iteration, sky130 | `route.detailed` ASAP7 | Reference, first iteration, ASAP7 |
|---|---|---|---|---|
| `w = 0`, via 3 um | 145271 | 92246 | 72063 | 7376 |
| Reference global router | 122800 | 52891 | 61726 | 5882 |
| `w = 0.8` | 128300 | 52263 | 50459 | 2651 |

On sky130 the term takes the first iteration of the reference on our guides from 92246 to 52263, level with its own guides; on ASAP7 from 7376 to 2651, below them. `route.detailed` gains 12 % and 30 %, and its gap to the reference is then its own: 2.5 and 19 times on the same guides. On ASAP7 the reference still fills `M2` and `M3`, and our guides put much more wire up, which helps both routers on this design.

**Sweep of `w`** by `sc-drc` on the first routes of `route.detailed`, wire and vias stored by the pass:

| `w`, sky130 at via 3 um | Violations | Wire mm | Vias |
|---|---|---|---|
| 0 | 140965 | 708.3 | 230945 |
| 0.1 | 134830 | 703.3 | 227390 |
| 0.2 | 132617 | 705.3 | 225741 |
| 0.4 | 127673 | 704.6 | 223273 |
| 0.8 | 123840 | 705.1 | 222906 |
| 1.6 | 119882 | 703.0 | 224022 |
| 3.2 | 116247 | 703.0 | 226267 |

| `w`, ASAP7 at via 0.25 um | Violations | Wire mm | Vias |
|---|---|---|---|
| 0 | 64811 | 82.0 | 205548 |
| 0.4 | 53099 | 81.4 | 201090 |
| 0.8 | 49615 | 82.1 | 203786 |
| 1.6 | 49450 | 83.2 | 208704 |

Violations fall on with `w`, but `w = 1.6` puts more vias into the guides than the reference has on sky130 (67369 cells against 46033), so 0.8 is the default: on ASAP7 it holds nearly all of the gain.

**What it costs against the reference global router** (`bench route-eval`, table below). Wire stays below it on sky130 and within 1 % on ASAP7, overflow stays 0, and the routing takes fewer iterations. The via count rises: on sky130 from 17 % below the reference to 11 % below, on ASAP7 from 13 % below to 7 % above. Those low via counts came from wire left on the lowest layers.

| Design | Wire between centres, ours / reference | Vias, ours / reference | Iterations | Time ms |
|---|---|---|---|---|
| `ibex.minimal` sky130 | 576 426 / 596 505 (-3.4 %) | 118 469 / 133 352 | 3 | 907 |
| same, `w = 0`, via 3 um | 577 233 / 596 505 | 110 329 / 133 352 | 5 | 669 |
| `ibex.minimal` ASAP7 | 74 140 / 73 486 (+0.9 %) | 162 389 / 151 697 | 3 | 1 631 |
| same, `w = 0`, via 3 um | 80 834 / 73 486 (+10.0 %) | 132 178 / 151 697 | 15 | 12 569 |

On `cvfpu.full` sky130 at 16 threads (our side only, load average 40 to 120), overflow rises and the rest falls: 1 460.6 um in 437 pairs against 1 168.6 um in 367, the global route 47.6 s against 89.6 s, violations by `sc-drc` 3 288 808 against 3 656 847, wire 11 350 mm against 11 473 mm, vias 3 704 756 against 3 794 429. The guides and the routed DEF of both Ibex designs are the same at 1 and 16 threads by SHA-256.

**Literature.** CUGR [@cugr20] routes in 3D with a program over layers, and its cost has no term per layer. The layer assignment of NCTU-GR [@nctugr12] and FastRoute 4.0 [@fastroute4-09] are known here by their abstracts only: they run after a 2D route and aim at vias and congestion, so their objective is not stated. Among the papers read, none has a term per layer against length for all nets; the timing form above is the nearest. A second implementation is a target per layer: a price per layer from the fill of the layers. It needs the demand of all nets, so the first pass would no longer be a function of the capacity alone.

Revisit when: a design routes clean with fewer vias at a smaller `w`; overflow on the macro designs gets worse (cva6 is not measured with the term); via demand on the wire capacity is built, which may move the same wire; or the rip-up of `route.detailed` is built, since the sweep above measures its first pass.

## Cost model

Costs come from the `CostModel` trait, which returns integer multipliers per DBU of wire from the capacity, the demand and the history of a GCell on a layer, and a via cost; it reports the largest step (`max_step`) and the largest multiplier (`max_unit`). Two implementations exist: `LogisticCost`, CUGR's logistic resource cost [@cugr20] of the estimate, and `NthuCost` of rip-up and reroute.

**Decision: a GCell and layer with no track costs the largest multiplier (`BLOCKED_UNIT`, 2^32 - 1) in every cost, so a route leaves it for any detour and crosses it only when its pins leave no other way.** An obstruction (a macro view over `met1` to `met4`) gives a GCell and layer zero tracks. The published forms diverge there: the expected overflow of CUGR is demand over capacity (eq. (4b), [@cugr20]) and the penalty of NTHU-Route 2.0 is `((d + 1) / c)^5` (eq. (8), [@nthuroute2-10, p. 1935]), both unbounded as `c` goes to 0; NCTU-GR 2.0 sends a net round the grid edges that cross obstacles by a via to another layer ([@nctugr2-13, p. 717, Fig. 6]). None of the sources states a value for `c = 0`, nor how a net with a pin in such a region connects (the contest inputs of the ISPD 2008 gate have pins on free edges). The finite cap keeps the net connected: the search pays the cap for the GCells it cannot avoid and takes the route with the fewest. `NthuCost` held its cost at the cap there already; `LogisticCost`, which prices the first pass, charged a GCell with no track the same as a full one (3 times a free one with no demand), so the pattern route crossed a macro rather than take a Z through free GCells (`a_gcell_with_no_capacity_costs_more_than_a_detour_through_free_ones`). A pattern route stays inside the box of its tree edge, so a crossing it cannot avoid inside the box is left to the maze, whose box grows and covers the wall the route crossed (`nets_across_a_wall_leave_it_and_the_result_is_the_same_at_any_thread_count`, `a_net_across_a_wall_wider_than_the_largest_margin_goes_round_it_at_any_thread_count`). `RefineCost` prices it the same: the published test of the refinement stage counts it as one overflowed edge, so a path across a macro cost as many units as a detour over as many overflowed edges, and the stage put back over the macros the wire that the main stage had taken round them ([measured](#a-box-covers-the-wall-its-route-crossed)). A tile whose tracks the reserve takes to zero counts as one with no track.

Evidence (`route.global` from the placed DEF of the flow, 8 threads, reserve of the flow, `route.global` before and after on the same DEF, load average 20 to 250 from other jobs, so times are not comparable). cva6.default (328 000 cells, 24 macros, 238 453 GCells with no track on `met1` to `met4`): at iteration 0 the overflow over those GCells falls from 1 680 771 um to 1 220 776 um (-27 %) and the wire on `met1` to `met4` there from 1 648 893 um to 1 211 744 um, and the total rises from 6 730 379 um to 7 111 935 um (+5.7 %: the wire that left the macros lands on `met3` and `met4` of the free area). After 10 iterations the two are the same (4 837 945 um against 4 845 462 um in total, 867 399 um against 870 200 um over the macros, 737 000 um of wire left on `met4` over the macros in both); after 22 iterations (one hour) 3 365 672 um against 3 413 944 um at iteration 21 of the old cost. The wire that stays is forced: a pattern route stays in the box of its tree edge, and a net with its pins on the two sides of a macro whose view blocks the vertical layers has no vertical way across, so it crosses until a maze box holds the way round. The cost is therefore not what holds the overflow over the macros; the boxes and the placement are. `ibex.full` (no macros, 8 threads): 1 181 830 um to 1 174 412 um at iteration 0, 251 936 um (19 iterations) to 253 304 um (18 iterations) at the end, wire 14.600 m to 14.605 m, vias 2 069 185 to 2 070 889; `ibex.minimal`: 42 773 um to 41 781 um at iteration 0, 2 421 um (29 iterations) to 2 048 um (37 iterations) at the end, wire 0.691 m to 0.695 m. They have no macros, but met1 has GCells with no track (power rails and pin blockages), which the change now prices at the cap; the stall rule ends the runs at different iterations, so the end values differ by the noise of the stop. Revisit when: the maze box can hold a way round a macro (then the cost decides how much of the crossing wire leaves), or a kit leaves a vertical layer free over its macros.

**Decision: the cost of rip-up and reroute is that of NTHU-Route 2.0, with its published constants.** One unit of wire on an edge and layer costs `b + h p + vc` in iteration `i` (from 1) [@nthuroute2-10, p. 1935 to 1938]:

- `b(i) = 1 - exp(-5 exp(-0.1 i))`, the base cost (eq. (10), p. 1937), a Gompertz curve that falls with the iteration, so that late iterations take detours over overflow;
- `h`, the history: 1 in the first iteration and plus 1 for every earlier iteration that ended with the edge and layer overflowed (eq. (7), p. 1935). It never falls;
- `p = ((d + 1) / c)^5 f(h, i)`, with `d` the demand and `c` the capacity in tracks (eqs. (8), (11), p. 1935 and 1938);
- `f(h, i) = i (k2 + adj) / (i (k2 + adj) - (h - 1))`, `adj = k3 b(i)`, `k2 = 1.5`, `k3 = 3` (eqs. (13), (14), p. 1938);
- `vc`, the via cost.

The costs are in the units of the paper, in fixed point with 16 fraction bits (a multiplier of 65536 is 1 per DBU), and are not divided by `b(i)`. `b(i)` falls below one fixed point step (2^-16) from iteration 126 on and is held at that step, so it never reaches 0 and the cheapest step costs at least one step. The distance heuristic of the search prices a DBU at that least multiplier (`CostModel::min_unit`), so it stays a lower bound at every iteration. The via is `v c b` as in eq. (15), `v c` being `route.estimate.via_gcells` GCell sides of wire, as in the estimate. The term per layer of the base cost (above) multiplies `b`: a layer with the term `e` costs `b (1 + e)` where the penalty is nil, so it keeps its ratio to the empty wire, for which the paper has no term. A cost is held at 2^32 - 1, a paper cost of 65536 per DBU, which `h p` reaches at a ratio `(d + 1) / c` of about 3.6 at a history of 60 and iteration 90; an edge full by one wire and an edge over by 2 to 3 times its capacity still cost different amounts late in a run (`late_in_a_run_a_full_edge_and_one_far_over_cost_different_amounts`, at iteration 90). The maze counts the steps held at the cap (metric `route.global.saturated`). All terms are integers: the fifth power of the ratio `(d + 1) / c` is a table over the ratio in steps of 1/1024 up to 16 with linear interpolation, and the factor `h f` a table over the history count of the iteration, both built with `libm`, so a cost is the same on every host. The history of an edge and layer is stored per GCell and layer, 4 bytes, in units of 1/256 per overflowed iteration (held at 4096 iterations).

The paper gives no iteration bound or stop threshold ("a pre-defined threshold or a pre-defined number of iterations", p. 1934), so the bound `route.global.iterations`, the threshold `route.global.main_overflow_share` and the bound of the refinement stage are ours (see [when to stop](#when-to-stop)). Revisit when: ISPD 2018 guide quality or the corpus favours another form (NCTU-GR 2.0's cost [@nctugr2-13] is the published alternative, run only as an approximation in a probe), or the exact form of its skeleton term converges faster.

## The maze

Nets that cross an overflowed GCell and layer are ripped up and rerouted by 3D A* search [@astar68] inside a box: the box of their pin GCells grown by `route.global.margin` (2) plus `route.global.margin_growth` (4) GCells per earlier maze route of the net, at most `route.global.margin_max` (40), the bounded box of NTHU-Route, which starts at 10 and grows by 1 per iteration (reviewed as previous work in [@nthuroute2-10, p. 1935]), and of NCTU-GR 2.0 [@nctugr2-13]. A box above `route.maze.max_nodes` nodes (GCells times layers, 4 million) shrinks its margin; a net whose pin box alone is larger keeps its route (note `RTE0010`). The box also holds the box of the net's old maze route, so the old route lies inside it, and, when the route crossed a wall (an edge with no track, outside the GCells of its pins), the box of that wall grown by the margin, so it holds a way round ([decision](#a-box-covers-the-wall-its-route-crossed)). Each search of the net stays inside the box of its start nodes and its aim, grown by the net's margin plus `route.global.search_margin` (16), so a net of many pins pays for the searches between neighbouring pins and not for its whole box per pin; this is a bound per connection as in NCTU-GR [@nctugr10], which bounds the length of a two-pin path. A search area always holds a path. With `route.global.rip_connections` on (off by default, [measured](#ripping-up-by-connection-is-off-by-default)), from its second maze route on, a net is ripped up by connection, as NTHU-Route 2.0 rips up the two-pin nets of its Steiner tree [@nthuroute2-10, p. 1934]: the stored route is a graph of unit edges, a connection is a chain of edges between two terminals (a GCell with a pin, or a node where three edges meet or one ends), and only the connections with an edge on an overflowed edge and layer go, with the branches left ending in no pin (`route.global.rip_connections`, `connection.rs`). What stays is the kept parts: the groups of kept GCells and layers joined by kept edges. Two nodes in the GCell of one pin are not joined by the pin, since its stack of vias reaches only the lowest layer of the route there; a part with no wire or with no node in a pin GCell goes and its pin is searched for again. The tree of the search starts as the part of pin 0 and each search aims at the nearest pin in no part or at the nearest part (the heuristic aims at its box), stops at the first node of a part it reaches and takes the part in whole. A net on its first maze route (its route is a pattern route) and every net of the refinement stage is ripped up whole, and so is a net with a kept node outside its box. The demand of the whole old route is taken out and that of the new route added, so the kept parts change nothing in the accounting. The multi-level maze on a coarsened grid [@cugr20] is not built.

- **Graph.** The nodes are the GCells of the box on every routing layer; neighbours come from the node index and no graph is built. A wire step goes from GCell centre to GCell centre along the layer's direction and costs the length it puts into each of the two GCells times their multiplier; a via goes one layer up or down. Maze costs are the pattern costs shifted right so that a step through an empty GCell costs about 16.
- **Integer costs and the bucket queue.** A Dial bucket queue [@dial69]: a ring of buckets over the keys from the current one (a power of two above twice the largest step, at most 4096) and a heap for keys beyond the ring, so the order stays exact whatever the step. A reset clears only the buckets it used.
- **Heuristic.** The larger of two lower bounds ([decision](#the-estimate-of-the-cost-to-go)). The distance to the aimed pin GCell as the sum of the cheapest step costs along each axis, from prefix sums over the GCell centres, never a constant pitch; and the least cost to the GCell of any stop on the plane of the search area, which counts the overflowed edges a path must cross. Both are admissible and consistent, so the larger is; the tests check the cost of every two-pin route against an independent Dijkstra.
- **Multi-source, multi-sink.** The tree grows one pin at a time [@nthuroute2-10]. The first search starts at the GCell of pin 0 on every layer at the cost of the via stack from the pin layer; each later search starts from the tree nodes whose heuristic is within 8 cheapest steps of the least (the tree is indexed by blocks of 16 by 16 GCells, each with a lower bound of the heuristic, so a search looks at the blocks near its aim and its work grows with the blocks the tree covers, not with its nodes; a net of 54 276 pins, the clock net of the placed ibex.full before its tree is built, is routed in 0.5 s on a release build, 1.2 million pops), aims at the unconnected pin nearest to the pin connected last (above 1024 pins, at the first in column, row order), and stops at the first unconnected pin GCell it reaches, after the via stack down to the pin layer. A pin GCell a path crosses is connected. The stack of every pin from the lowest routing layer up to the route is stored as vias.
- **Search state** lives in per-task arrays of the box, 24 bytes per node (cost, parent, two epochs, tree mark), reset by epoch counters, never cleared. The index of the tree adds 4 bytes per tree node (its place in the list of tree nodes) and 24 bytes per block of 16 by 16 GCells of the box (one vector), emptied per net. No search looks at all pins or at the whole tree: the pin marks last for the net, the aim above 1024 pins is a cursor over the pins in column, row order, and the lowest layer of the route at a pin comes from a sorted list of the cells of its runs and vias (8 bytes per cell of the route, made once per net). With `route.global.rip_connections` a search still looks at the boxes of the kept parts left, and joining a part looks at the pins of that part only.
- **Tie rule.** Among equal costs a node keeps the parent with the smaller node index, and the queue pops the last pushed node of a bucket first, so the route is a pure function of the net, the box and the costs.

**Decision: an own A* with a bucket queue, not a graph crate.** Evidence: the grid is implicit and costs are small integers. Checked on crates.io on 2026-11-06: `bucket_queue` 2.0.0 was last released in 2018 and is generic over a `Vec` of queues, with no ring; `pathfinding` 4.16.0 (already in the workspace) hashes visited states and allocates per search; `petgraph` needs an explicit graph, which costs gigabytes for 160 million edges; `radix-heap` is unmaintained; `priority-queue` fails the licence check. The queue is about 80 lines. Revisit when: measurement shows the queue limits speed.

**Stages and best state.** The main stage runs the iterations above and ends when the share of edge and layer pairs with overflow is at most `route.global.main_overflow_share` (0.0002) or after `route.global.iterations` (50) iterations. The refinement stage of NTHU-Route 2.0 follows while overflow is left, for at most `route.global.refine_iterations` (10) iterations [@nthuroute2-10, p. 1934]. It differs from the main stage as the paper says: no region identification, every net on an overflowed edge is ripped up (the whole multi-pin net; the paper rips two-pin nets, and our main stage rips up the connections on overflow) in the order of the most overflowed edges it crosses first, the cost of an edge is 1 if it has overflow and 0 otherwise, and the box grows by 10 per iteration of the stage (the paper's value, against its 1 per iteration in the main stage; `route.global.refine_margin_growth`, p. 1935; our own main stage grows 4 per reroute). Five details are ours and `proposed`. An edge with no track costs the blocked cost of the other stages ([cost model](#cost-model)). The order of the paper holds only inside a region of the maze schedule: `schedule()` orders by level, phase, square and position, so across squares and phases the order is the schedule's. An edge "has overflow" for a net when one more wire would overflow it, the net's own old route being out of the demand; a path on free edges then costs one unit per DBU, a tie-break that the paper's 0 leaves open, and an overflowed edge costs 2^12 times that (`RefineCost`), so the search finds the path with the fewest overflowed edges and, among those, the shortest. The box grows on top of the margin the net had at the end of the main stage, and its cap (`route.global.margin_max`) grows by the same step, so the old route of a net stays inside its box; the reroutes of the stage do not add to the growth of the main stage. Every net of the stage runs in regions, never in a bulk batch (see [when to stop](#when-to-stop)). Overflow left at the end is the warning `RTE0009`; it names what ended each stage (the threshold, the stall rule or `route.global.iterations`, then `route.global.refine_iterations` or `route.global.refine_patience`), or that every net on overflow was too large for the maze (`RTE0010`) and none could be rerouted. The best state seen is kept: a copy of the demand and of the maze routes whenever an iteration improves on it, restored at the end. "Best" is the lexicographic order of total overflow, largest overflow of one GCell and layer, then demand plus the via cost times the vias. The order and the constants are our own, with no published numbers; the next section has the evidence.

## Determinism and the scheduler

The nets of a maze iteration are taken in the order search box half-perimeter (of the pin GCells) ascending, then net ID; the criticality bucket is not built. `sc_route::schedule` turns them into phases that run one after the other, from their boxes and three knobs only; it reads no thread count. The scheduler trait is not built.

```mermaid
flowchart TD
  rip["Nets on overflow, in order"] --> side{"Box side at most bulk_side?"}
  side -- yes --> lvl["Level by side, first shifted partition that holds the box"]
  lvl --> sq["Phase: disjoint squares in parallel, nets one by one in a square"]
  side -- no --> deal["Chunks by size, dealt by Morton order into batches"]
  deal --> bulk["Batch: rip up all, search on frozen demand, add in order"]
  bulk --> clash{"Would overflow a GCell with room that this round added to?"}
  clash -- yes --> bulk
  clash -- no --> done["Route kept"]
```

- **Regions.** A net whose box side is at most `route.global.bulk_side` (16) goes to the least level `l` with its side at most `C / 2`, `C = route.global.region << l` (region 32). A level has four phases, the partitions into squares of side `C` shifted by half a square in x, y or both. A box of side at most `C / 2` lies inside a square of at least one of them, and the net takes the first. A net reads and writes the demand inside its box only, so the squares of a phase are independent, and the phase equals routing its nets one by one in the order (level, phase, square, position). A task is a square, so the split follows the work in it and not a count of nets.
- **Bulk batches.** A larger net overlaps nearly every other one. These nets run in batches of at most `route.global.bulk_nets` (16): all are ripped up first and all search on the same frozen demand, the bulk-synchronous form of SPRoute 2.0 [@spro22]; the routes are then added in order. A route that would overflow a GCell and layer that had room at the start of the round, and to which an earlier route of the round added, is thrown away and searched again in the next round, which sees the routes kept before it. The first route of a round is always kept, so the rounds end. A GCell that was already full was in the view of every search and makes no route search again. The cut into chunks of 16 batches keeps nets of like size together, in ascending size; dealing a chunk by the Morton order of the box centres, rank modulo the batches, keeps like nets (the bits of a bus) apart, SPRoute's spatial dealing on a space-filling curve. Like sizes make the count of nets a split by cost. The SPRoute form reads the thread count for its batch size and draws an edge at random; here the batch size is a knob and nothing is drawn.
- **Serial parts.** Adding the routes of a round (linear in their length, about the size of the edit) and merging the new routes into the store after the iteration. The scans of an iteration (overflow and history, the nets to rip up) run in parallel over chunks. Demand is integer and added and taken with atomic operations; the history is read only during an iteration. The result is bit-identical at any thread count (tested at 1, 2 and 8 threads, and on the measured designs at 1 and 8).
- **Peak memory.** One search state per running thread for the largest box it routed, from a pool for the run, so the threads times the largest box plus its tree index (4 bytes per tree node and 24 per block, within the pooled state); 4 bytes per GCell and layer of marks for the bulk rounds.

**Decision: exact regions for small nets, conflict-repaired bulk batches for large ones.** Evidence: the profile and the tables under [Threads](#threads). Disjoint boxes in one fixed order, the form of NCTU-GR 2.0 and FastGR's conflict graph [@nctugr2-13; @fastgr22], collapse to one net at a time once long nets overlap: on cva6 95 % of the search work ran on one thread. Plain bulk batches [@spro22] run in parallel but lose quality on a hot spot: on Ibex on `met1` to `met3` batches above box side 16 ended with 85 um of overflow instead of none, and no route is ever thrown away there. Speculating a route and validating every GCell its search read against earlier routes, which equals one-by-one routing, is built for the refinement stage only, where all nets share one square (see [the refinement stage looks ahead](#the-refinement-stage-looks-ahead)); the main stage keeps the exact regions and the bulk batches. Revisit when: a measured scheduler gives the same quality on the hard case at the same speed, or the comparison against other partitions of [extension point E9](/design/routing/extension-points/) on ISPD 2024 scale designs says otherwise. `route.global.bulk_side` above the largest box routes every net in regions, one by one in a square, for the least overflow on a hard case at no speed-up.

**Decision: a search stays near its start and its aim, with 16 GCells to spare.** Evidence: on Ibex on `met1` and `met2` the overflow at a margin of 0, 4, 8, 16, 32 and no bound is 819, 589, 457, 437, 421 and 396 um; on cva6 the bound at 0 takes the first iteration from 1 813 to 767 million nodes, and at 16 to 1 358 million with the bulk batches. Revisit when: a bound by path length [@nctugr10] does the same at less work.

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

`io.write_guides` writes the stored route in the ISPD 2018 guide format [@ispd18dr], which detailed routers read: per routed net with two or more pins its name as the DEF writer writes it, `(`, one line `x1 y1 x2 y2 layer` per rectangle in DBU, and `)`. A net's guides are the GCells each of its wires runs through on the wire's layer, the GCell of each via on both of its layers and the GCell of each pin on the lowest routing layer, sorted by layer and corner without repeats. The writer does not read its output back; a hand test fixes the text. `io.read_guides` reads the same format and stores it as the global route, on the grid of its required `tile_um`, because the format does not state a grid; a rectangle that does not cover whole `GCell`s is `RTE0032`, rectangles below `min_layer` (the stack to a pin, which pin access makes itself) are the note `RTE0031`. The [route guides coverage](/coverage/guides/) page lists its constructs. Not built: CUGR's guide patching (pin regions, long single-layer runs, overflowed GCells get neighbours) [@cugr20] and the `GuideSource` with a stored override.

## Clock nets

Clock nets route in the same call as all other nets, with no priority and no routing rules of their own.

## GPU

The grid is a struct of arrays with integer costs. A later GPU backend of the pattern-routing kernel [@fastgr22; @ispd24gr] and of the maze [@gamer21] must be bit-identical to the CPU reference. The kernel trait exists from the first stage with the CPU backend only. Revisit when: the CPU gates pass.

## Budgets (targets)

At 16 threads on design S: the estimate is O(P log P) for topologies plus O(E L^2) for pattern DP (E tree edges, L layers), with a target under 60 s and under 5 s for an incremental call touching 1 percent of nets. `route.global` has a target under 15 minutes to zero overflow on a design the pinned table shows routable. Work-unit budgets per phase count pattern-routed edges, maze node pops and rip-up iterations; cancellation is checked at batch boundaries and a cancelled command commits nothing. These are targets, not gates, until a budget measurement sets gates.

## Evidence

### Against OpenROAD's global router

`cargo xtask bench route-eval` (`nix develop .#ref`) runs our `route.global` and OpenROAD's `global_route` on the same placed DEF, each under `measure` twice: reading its inputs only, and reading and routing, so the routing memory is the difference of the two peaks. Our side: `lib.load`, `io.read_placed_def`, `route.global` (GCells of 6.9 um, pins on `li1`, default knobs) and `io.write_guides`. OpenROAD's side: the platform LEF and Liberty files, the DEF, the SDC, then the platform setup [@orfs-sky130hd-fastroute] and `global_route -allow_congestion`. Wire length is between GCell centres and in OpenROAD's reported form (one GCell side added per straight run; see [the estimate](/design/routing/estimate/#wirelength-against-openroad)); rho is the per-net rank correlation of the length between GCell centres. Vias: ours count every via level, the stacks from the pin layer included; OpenROAD's are its final via count. Overflow is in tracks summed over GCells and layers (ours: demand over the GCell side less the free tracks). Times are the wall time of the routing step (`stream.jsonl`) and of `global_route` in the script; memory is the peak of the routing run less the reading run. 8 threads, load average 17 to 58 on a 28-core host. All placements are our flow on sky130. The table below is at `route.estimate.layer_r_weight = 0` with a via of 3 um; the [layers](#the-layers-of-a-wire) section has the defaults.

On `met1` to `met5` OpenROAD derates every layer by its platform adjustment (20 to 49 % of the tracks) and we do not, so the capacities differ. The congested Ibex cases route the same placement on fewer layers with OpenROAD's adjustment set to 0 (`--max-layer`, `--layer-adjustment 0`), so both routers see the full tracks. cva6 has 18 memory macros (`--macros`); OpenROAD does not finish its 50 default congestion iterations within two hours, so it runs 5 (`--openroad-iterations 5`).

| Placement, layers | Overflow, ours / OpenROAD | Wire between centres | Reported form | Vias | rho | Iterations | Time ms | Memory MiB |
|---|---|---|---|---|---|---|---|---|
| Ibex | 0 / 0 | 577 233 / 596 505 (-3.2 %) | 881 592 / 910 393 (-3.2 %) | 110 329 / 133 352 | 0.983 | 5 | 839 / 3 017 | 4 / 245 |
| Ibex, `met1` to `met3` | 0 / 0 | 615 431 / 621 235 (-0.9 %) | 939 441 / 932 742 (+0.7 %) | 102 005 / 123 224 | 0.968 | 7 | 1 664 / 2 092 | 5 / 221 |
| Ibex, `met1` and `met2` | 382 in 612 GCells / 2 045 in 1 042 GCells | 640 823 / 816 415 (-21.5 %) | 978 144 / 1 203 795 (-18.7 %) | 100 861 / 134 913 | 0.974 | 10 (kept 6) | 5 004 / 54 407 | 27 / 236 |
| cva6 | 3 902 250 in 276 006 GCells / 4 818 505 in 305 327 GCells | 57 457 127 / 66 412 286 (-13.5 %) | 64 734 799 / 78 409 006 (-17.4 %) | 2 843 775 / 3 975 830 | 0.993 | 5 (kept 0) | 745 650 / 644 957 | 841 / 4 314 |

On `met1` and `met2` Ibex cannot be routed without overflow by either router. cva6 as placed cannot be routed by either: see below. The margin of the quality kept: a placement that routes clean stays clean with the wire within 1 % of one-by-one routing, and on a placement no router clears the overflow stays below OpenROAD's.

**Decision: the margin stops growing at 40 GCells (`route.global.margin_max`).** Evidence: on Ibex on `met1` and `met2` without the cap the late iterations search ever larger boxes for the few nets that keep their overflow: 2 579 um of overflow and 75 million nodes; with a cap of 10 GCells 2 635 um and 40 million nodes (the first measurement; the default of 40 is the one of the sweep in [when to stop](#when-to-stop), where 10 is the smaller box that trades overflow for pops). Revisit when: a schedule that grows the box only for the nets on the remaining overflow keeps both.

### A box covers the wall its route crossed

**Decision: when a net's route crosses a wall (a GCell and layer with no track, outside the GCells of its pins), its next maze box also covers that wall, grown by the net's margin, and every box holds the box of the net's old maze route.** The wall is found by walking the wall edges along the row and the column of the crossing (`wall_of`), work in proportion to the wall, in the parallel scan of the nets; a crossing the box already covers adds nothing. The rule is ours and `proposed`; it has no constant of its own. A net whose pins lie on both sides of a macro otherwise has no box that holds a way round: the box grows by a margin around its pins, at most `route.global.margin_max` (40 GCells, 276 um), and a cva6 macro is 660 um tall. The published routers size the box by the net alone. NTHU-Route grows a margin of 10 by 1 per iteration [@nthuroute2-10, p. 1935]; the bounding-box router of NCTU-GR 2.0 grows it by 10 per failed iteration [@nctugr2-13, p. 717], and its bounded-length maze bounds the path at the Manhattan distance times `1 + arctan(k - 9) + 1.5` [@nctugr2-13, p. 712]; FastRoute 4.0 sizes its expanding box by the size, location and congestion of the net, with no formula [@fastroute4-09, p. 578]; CUGR plans the region of each net on a grid coarsened 5 by 5 over the whole design [@cugr20, p. 4]. A margin or a length bound large enough for a macro would grow the box of every net, which the [margin decision](#against-openroads-global-router) measured at twice the nodes on Ibex; the plan of CUGR is a stage we do not have. The cost of the refinement stage prices a wall as the other costs do (see [cost model](#cost-model)): with the published test, a wall is one overflowed edge, and the stage put the wire back over the macros.

Evidence: `route.global` alone on the placed DEF of `cva6.default` (24 memory macros whose views block `met1` to `met4`; `met5` is horizontal), GCells of 6.9 um, reserve 1, 8 threads, against main at the same inputs. Overflow over macros sums the GCells with no track on `met1` to `met4`.

| `cva6.default` | Main | This rule |
|---|---|---|
| Iteration 0: overflow, over macros, wire on `met1` to `met4` over macros (um) | 7 111 935, 1 220 776, 1 211 744 | the same |
| Iteration 10 (main stage only): overflow, over macros, wire over macros (um) | 4 845 462, 870 200, 737 651 | 5 589 909, 305 353 (288 372 on `met5`), 16 981 |
| Iteration 10: pops, CPU s | 11.0 G, 1 411 | 14.0 G, 2 638 |
| End at the defaults: iterations, overflow (um) | 24, 3 307 959 | 22, 3 681 489 |
| End: over macros, wire over macros (um) | 901 754, 899 470 | 0, 0 |
| End: wire (um), vias | 30 792 007, 2 575 321 | 31 649 479, 2 610 397 |
| End: pops, CPU s, wall s (load average) | 48.8 G, 4 177, 2 514 (13 to 79) | 47.7 G, 4 491, 2 499 (10 to 14) |

The overflow left moves from the macros, where no detailed route can place it, into the channels between them; the total at the end is 11 % higher, and the channel overflow is what the placement leaves. On Ibex, where a wall is rare, the kept state of `ibex.full` is the same (overflow 253 304 um, 14 746 279 um of wire, 2 070 889 vias, 18 iterations), and `ibex.minimal` ends at 2 046 against 2 048 um of overflow, 0.5 % more vias and 5 % fewer pops (32 iterations against 37). Revisit when: a coarse plan over the whole grid [@cugr20] is built, or a box rule that grows for the nets on walls only by a published bound.

### What cva6 costs

cva6 as placed: 328 000 cells, 333 347 routed nets, 18 macros on 12.0 of the 29.6 mm2 of the die, 789 by 789 GCells. The macro views block `met1` to `met4`, so a macro leaves 0.1 to 0.3 tracks per GCell there and 2 on `met5`, which is horizontal: nothing crosses a macro vertically. Two macros of 4 464 um by 661 um span most of the die width. The estimate puts 16.0 of its 26.9 million um of overflow over macros, 12.5 of them on the vertical layers, and 11.0 in the channels; the channels have 14.9 and 7.5 tracks per GCell on `met2` and `met4`. Overflow is therefore everywhere: 260 760 of the 333 347 nets are ripped up in the first iteration and about as many in every later one, and the overflow does not fall (table below), so iteration 0 is kept. OpenROAD ends with more overflow on the same placement, so this is a property of the placement.

Each iteration at the default knobs, at 8 threads:

| Iteration | Overflow, million um | Demand, million um | Vias, million | Nets ripped | Million nodes | Largest units, million nodes | Most speed-up | Routes searched again |
|---|---|---|---|---|---|---|---|---|
| 0 | 26.93 | 56.42 | 2.84 | | | | | |
| 1 | 28.46 | 61.44 | 4.65 | 260 760 | 1 358 | 282 | 4.8 | 3 755 |
| 2 | 27.84 | 61.91 | 4.88 | 274 437 | 1 570 | 316 | 5.0 | 4 086 |
| 3 | 28.10 | 62.97 | 5.22 | 270 941 | 1 799 | 355 | 5.1 | 4 784 |
| 4 | 28.40 | 64.05 | 5.54 | 271 893 | 1 995 | 386 | 5.2 | 5 743 |
| 5 | 28.68 | 65.02 | 5.82 | 273 099 | 2 232 | 426 | 5.2 | 6 504 |

### When to stop

NTHU-Route 2.0 ends its main stage at "a pre-defined threshold or a pre-defined number of iterations" of total overflow and gives neither [@nthuroute2-10, p. 1934]. OpenROAD's global router gives a largest count of iterations and says it stops earlier once they no longer reduce the congestion, with no threshold named [@openroad-grt]. SPRoute 2.0 stops at zero overflow or at its largest count [@spro22].

**Decision: the main stage ends at a threshold of overflowed edge and layer pairs (`route.global.main_overflow_share`, 0.0002 of all pairs) or at `route.global.iterations` (50); the refinement stage of the paper runs up to `route.global.refine_iterations` (10) iterations on the rest. Two stall rules end a stage that has stopped improving (below).** The cost schedule falls slowly and steadily over tens of iterations (the base cost decays by `exp(-0.1 i)`), and the last few hundred overflowed pairs cost most of the run: a search of a net with a large box, many of them, for a fall of a few pairs per iteration. The refinement stage takes a state with a few hundred pairs to zero or to a handful in a few iterations, and its iterations are cheap (a few thousand nets, flat costs). Evidence, ISPD 2008 on the edge model (`bench ispd2008`, default thread count; total overflow and WL ratio to NTHU-Route 2.0 from the contest script; CPU is user plus system time of the process; the patience rule is 15 iterations without a better state, no refinement, 100 iterations at most; load average 14 to 30 from other jobs, 20 to 50 during the later runs, so wall times differ by the load):

| Design | Setting | Total overflow | WL ratio | Iterations | Route wall (s) | CPU (min) |
|---|---|---|---|---|---|---|
| adaptec2 | patience rule | 14 | 1.090 | 95 | 632 | 36.4 |
| adaptec2 | main stage of 20 iterations, refinement | 84 | 1.025 | 30 | 112 | 7.2 |
| adaptec2 | main stage to 400 pairs (3.7e-4), refinement | 34 | 1.027 | 32 | 124 | 7.8 |
| adaptec2 | main stage to 150 pairs (1.4e-4), refinement | 4 | 1.033 | 38 | 147 | 9.5 |
| adaptec2 | the same with the box cap fixed at 40 | 6 | 1.033 | 38 | 150 | 9.6 |
| adaptec1 | patience rule | 104 | 1.282 | 100 | 2 402 | 158 |
| adaptec1 | main stage to 150 pairs (2.4e-4), refinement | 0 | 1.183 | 64 | 1 557 | 111 |
| adaptec1 | main stage to 500 pairs (7.9e-4), refinement | 2 | 1.083 | 42 | 1 474 | 74 |
| adaptec1 | the default with a bound of 100 | 0 | 1.196 | 68 | 1 708 | 116 |
| bigblue1 | the default with a bound of 100 | 0 | 1.331 | 102 | 6 289 | 398 |
| newblue1 | the default with a bound of 100 | 754 | 1.074 | 110 | 2 202 | 133 |

The refinement stage reaches a fixed point after a few iterations (the same few nets, the same overflow), so its bound of 10 is not binding; the remaining pairs are ones where no path in the box has less overflow. The bound of 50 is the default because the late iterations of the main stage cost most of the run on the designs that do not reach the threshold: newblue1 and bigblue1 at a bound of 100 take 133 and 398 CPU minutes and keep more wire, against 29 and 169 at 50 (the last two rows of the table above against the table of the gate). The threshold is not swept beyond these rows; the default 0.0002 lies between the rows (216 pairs on adaptec2, 126 on adaptec1). The threshold, the two bounds and the tie-break are ours.

**The refinement stage runs in regions.** A bulk batch searches its nets on the demand frozen at the start of a round, which is sound when the cost rises with the demand: nets avoid the full edges. The refinement cost is flat on free edges, so nets of one batch all take the same free edge and overflow it. Measured on `adaptec2` after 30 main iterations in bulk batches (168 pairs with overflow): the first refinement iteration, with its nets in bulk batches, ends at 1 308 pairs and the next at 2 611, with the demand rising. With every net in regions, which equal one-by-one routing, 60 pairs go to 1 after one iteration and to 0 after the third (a probe whose main stage also ran in regions). The stage therefore routes every net in regions. On cva6 (hand-placed macros) an iteration reroutes 39 000 to 54 000 nets in one square, so that stage is [the longest one](#the-refinement-stage-looks-ahead) and looks ahead inside the square. `the_refinement_stage_runs_in_regions_so_a_bulk_schedule_cannot_raise_the_overflow` holds it.

**Box.** The cap of 40 with growth 4 takes `adaptec2` from 188 to 68 at 60 iterations, for 1.4 % more wire and 1.9 times the time (the first two rows). NCTU-GR 2.0's bounded-length maze [@nctugr2-13] is the published alternative to a box; it is not built (the maze keeps no path length per node), so the choice is between boxes only. Revisit when: the bounded-length maze is built and measured against the box.

#### Ripping up by connection is off by default

**Decision: `route.global.rip_connections` is off; a net that crosses overflow is ripped up whole.** A kept connection keeps the route of its first pattern pass, so a long trunk can stay on a low layer through a dense pocket where a whole-net reroute would move it up (net n2535 of `ibex.minimal` stayed on `met2`; it moved to `met4` with the whole net ripped up). The cost of ripping up whole is a longer maze phase: 2 to 3 times the CPU on `ibex.minimal` (3 to 9 s) and on `cv32e40p.default` (30 to 54 s), and 1.7 times on `cvfpu.full` (350 against 594 s user time, 8 threads on a shared host), against thousands of seconds of the detailed route. Evidence, `ibex.minimal` (sky130, today's netlist, reserve 0.8, `route.detailed` with 64 rows, 8 threads on a shared host so CPU is good to 30 percent; the detailed route is stopped at the first row with 0 violations):

| Placement | `rip_connections` | Global route iterations | Rows to 0 violations | Detailed route CPU (s) |
| --- | --- | --- | --- | --- |
| alternative (`target_rc` 1.7, RUDY scale 1.6) | on | 15 | 2 violations at row 64 | 21 120 |
| alternative (`target_rc` 1.7, RUDY scale 1.6) | on, stall rule 8 over 1 percent | | 2 violations at row 64 | 19 163 |
| alternative (`target_rc` 1.7, RUDY scale 1.6) | off | 19 | 53 | 8 714 |
| default (`gpl` values) | on | 16 | 43 | 5 362 |
| default (`gpl` values) | off | 21 | 47 | 6 485 |

The stall rule is not the cause: with the window 8 and the share 1 percent (instead of 4 and 3 percent) and the connections kept the run ends in the same 2 violations. On the placement that follows `gpl` both close and the difference of 43 and 47 rows is inside the spread of single runs (about 10 rows on a small change of the input). Off wins where the two differ, and costs seconds. An earlier input of ibex.minimal (a placement with an RC of 1.24) showed the same: closed at row 35 with it off, 2 violations at row 64 with it on. On `cvfpu.full` placed with the passes of `gpl` the global route reaches overflow 0 either way (41 iterations on, 36 off; demand 12.298 and 12.357 m).

Revisit when: a design where the global route CPU is a large share of the flow with the connections ripped up whole, or a measurement over more designs that shows the kept connections close the detailed route faster.

**The stall rules.** The paper gives no rule for a state that stops improving. Two of ours end the stages early: the main stage ends when the least overflow seen fell by less than `route.global.stall_share` (3 %) of its value over the last `route.global.stall_window` (4) iterations, and the refinement stage ends after `route.global.refine_patience` (2) iterations that gave no better state. Neither sees the state of the pairs: they act on the least overflow, the figure the best state is kept by, so the state returned is the one the full run would return unless a later iteration would have beaten it by more than the share per window. Evidence, `cvfpu.full` of the corpus flow (sky130, about 200 000 cells, 167 318 routed nets, the capacity reserve 0.8 on every layer, 8 threads; `bench route-eval --ours-only` on the placed DEF with the reserve set as the flow sets it): the capacity is the limit here, as `met1` to `met4` are used to about 80 % of their free track length, and the overflow stops falling early.

| Iteration | Overflow, um | Pairs with overflow | Nets ripped | Million pops | Wall of the iteration, s |
|---|---|---|---|---|---|
| 1 | 409 138 | 41 498 | 62 353 | 84 | 1.5 |
| 4 | 312 297 | 46 104 | 53 769 | 184 | 3.4 |
| 8 | 270 158 | 49 367 | 54 713 | 328 | 6.7 |
| 12 | 253 397 | 51 172 | 56 746 | 463 | 9.4 |
| 16 | 244 450 | 51 649 | 57 148 | 512 | 10.7 |
| 20 | 243 804 | 53 282 | 57 512 | 583 | 12.2 |
| 24 | 243 799 | 54 200 | 58 186 | 648 | 15.6 |
| 36 | 246 792 | 58 434 | 61 754 | 700 | 19.9 |
| 50 | 250 229 | 60 642 | 63 536 | 715 | 32.4 |
| 52 to 60, refinement | 268 000 | 18 000 to 22 000 | 43 000 to 47 000 | 210 to 220 | 17 |

Without the rules the run took 60 iterations, 979 s wall and 3 474 s of CPU for a kept state of iteration 25 (overflow 241 878 um in 54 482 pairs, 1 460 536 vias); everything after iteration 25 cost three quarters of the run and returned no better state, since the cost of an iteration grows with the boxes of the nets, which grow with their reroutes (nodes per search to the cap of `route.global.margin_max`), while the overflow stays. The window and the share are ours and the sweep is an offline replay of the per-iteration overflow of three runs of `cvfpu.full` at the reserves 0.8, 0.9 and none (the table of the [reserve](#what-the-reserve-costs-on-large-designs) section), by the iteration the main stage ends at, the least overflow then and the pops until then:

| Window, share | Reserve 0.8: iteration, overflow (um), Gpops | Reserve 0.9: iteration, overflow, Gpops | No reserve: iteration |
|---|---|---|---|
| 8, 1 % | 25, 241 878, 10.6 | 33, 57 695, 12.5 | 50 (the bound) |
| 6, 2 % | 22, 241 992, 8.8 | 30, 57 875, 10.8 | 50 |
| 4, 2 % | 20, 241 992, 7.6 | 28, 57 875, 9.7 | 50 |
| 4, 3 % | 15, 247 335, 4.9 | 25, 57 875, 8.2 | 50 |
| 4, 5 % | 14, 247 426, 4.4 | 22, 59 572, 6.7 | 50 |

A window of 4 with 3 % ends the main stage of the 0.8 run at 46 % of the pops of the first row for 2.3 % more overflow and of the 0.9 run at 65 % for 0.3 % more, and leaves the run with no reserve alone, whose overflow falls by more than 3 % per 4 iterations to its end. The values are the defaults. The stage ends the run of the 0.8 reserve with the same kept state as the full run (241 815 um in the run of the final code, whose trajectory differs from the replayed one). `adaptec2` of ISPD 2008 ends with the same 6 of total overflow and the same wire (ratio 1.032) in 33 iterations with the rules of the earlier setting and 37 without (the main stage ends at its threshold or stalls near it). `ibex.minimal` as placed ends clean at iteration 18 with and without the rules (same wire and vias). Revisit when: a design where the overflow falls steadily by less than the share per window to a clean state shows up, or the cost of an iteration falls.

### Where the time of an iteration goes

On `cvfpu.full` at the reserve 0.8 (8 threads, `perf` at iteration 1 to 12): the search kernel takes 35 % of the cycles, the cost of a step (`NthuCost::wire_unit` and `DpCtx::unit`, a division and two table lookups per edge) 31 %, the bucket queue 19 % and the heuristic 5 %. The nets of 6 pins and more are 15 % of the nets ripped up and 50 % of the pops (26 000 pops a net against 2 200 for a two-pin net, 4 600 for three pins, 13 000 for four and five); nets of three pins and more take 85 %. By iteration 4 every net is a bulk net (its box is above `route.global.bulk_side`), so an iteration is some 3 000 batches of 16 nets, one after the other, each a barrier; the longest search of a batch is 20 % of the pops of the batch on average (the work of the largest unit over all work is the column span over pops of the run record), which bounds the speed-up at 5 and leaves the other threads waiting while it runs.

Three changes follow from it. **The cost of a tile is cached** (`MazeUnits::with_cache`): a step reads the multiplier of the tile it enters from a table of 4 bytes per tile and layer made at the start of the iteration (parallel over blocks of tiles) and made again for the tiles whose demand a take-out or an add changes; the route of every net is the same bit for bit and the CPU of the 12 iterations of `cvfpu.full` at 0.8 falls from 477 s to 342 s. **The units of a phase and the searches of a bulk round start by falling estimated work** (`try_map_costed`), and the bulk nets are cut into chunks by the pops of their last search, so the nets of a batch cost alike; the result of a unit is unchanged, the order in which the threads take units is. **A net can be ripped up by connection** (`route.global.rip_connections`, off by default: [the decision](#ripping-up-by-connection-is-off-by-default); the decision in [the maze](#the-maze) describes it): on `cvfpu.full` at the reserve 0.8 only a third of the rerouted nets have a connection to keep and 14 % of their wire stays (the overflow is everywhere on that setting), so the pops fall by a few percent; with no reserve, where the overflow thins out, by 17 % (6.8 against 5.7 Gpops over the 51 iterations) and the wire by 1 %, with overflow 0 in both. The gate of ISPD 2008 on the designs the change can touch (`bench ispd2008 --only`, the contest script): `newblue2` total overflow 0 and wire 1.031 of the reference in 7 iterations (25 s of routing), `adaptec2` 0 and 1.039 in 31 iterations (140 s; 6 and 1.032 before the change). `ibex.minimal` at the reserve 0.8: overflow 0 after 18 iterations against 17, wire 678 625 um against 681 873 and vias 105 457 against 104 188 with the whole net ripped up. The contest script found a route that the tests had not: two parts that meet in the GCell of a pin are not joined by the pin, and a kept stack of vias is part of its route (`two_parts_in_the_gcell_of_a_pin_stay_two_parts`).

Not chosen: a larger bulk batch (`route.global.bulk_nets` 32 and 64 raise the span over pops from 0.19 to 0.13 and 0.09 but throw routes away and raise the pops by 40 % and 100 %, and the overflow after 12 iterations from 252 000 to 261 000 and 267 000 um); a heuristic scaled by 2 or 4 (weighted A*; the same overflow per pop as the admissible one at 2, worse at 4); a smaller box (`margin_max` 10 and `search_margin` 4 trade overflow for pops along the same curve as the default: 278 000 um after 12 iterations at 1.8 Gpops against 270 000 at 1.6 for the default).

### What the reserve costs on large designs

The reserve (above) takes capacity away from the router. Whether the global route can reach zero overflow then depends on how much of the free capacity the nets need. `cvfpu.full` (sky130, 181 903 cells, GCells of 6.9 um over `met1` to `met5`, 8 threads, the code of this page), one setting of `route.estimate.reserve_max` and `reserve_min` at a time, the stall rule of the main stage and the refinement stage at their defaults:

| Reserve | Planned capacity (m) | Demand (m) | Overflow kept (um), pairs | Iterations | Wall (s), CPU (s) |
|---|---|---|---|---|---|
| 0.8 (the kit value) | 10.98 | 8.47 | 241 816, 51 159 | 20 | 194, 732 |
| 0.9 | 12.36 | 8.59 | 49 054, 4 896 | 33 | 440, 924 |
| none | 13.73 | 8.17 | 0 | 51 | 150, 577 |

The wall times carry load averages of 15 to 60 from other jobs. With the reserve at 0.8 the nets need 80 % of the planned capacity, and the overflow does not fall below 240 000 um however long the router runs: the iterations after the floor rip up 55 000 of the 167 000 nets each time and move none of the overflow. With no reserve the global route is clean (OpenROAD's `global_route` on the same placement ends with 144 392 tracks of overflow in 17 503 pairs). The demand over the hard capacity is 60 % on this design and 42 % on `ibex.minimal` (674 000 um over 1 588 000 um at the soft capacity 0.8), at the same utilisation 0.5 and placement density 0.6 and with the same pins per cell (3.14): the wire per cell is 45 um against 38, and the capacity per cell is lower on the larger die.

SPRoute 2.0 judges the overflow on the soft capacity as ours does ("the overflow computed in SPRoute 2.0 is based on the soft capacity", [@sproute2-22], section IV-A; the soft capacity "is used to compute the overflow for the termination of rip-up and reroute", section IV-B): a design whose demand exceeds the soft capacity does not converge there either. What differs is the shape: the share is about 0.9 only where the local congestion is low and falls where the pin density and the RUDY are high. A uniform 0.8 on every layer is ours.

The detailed router on the same inputs, `route.detailed` at its defaults after `io.write_guides`, 8 threads (cap of 45 minutes). `ibex.minimal` (17 863 cells), violations at the end of each row:

| Reserve | Global overflow | Row 0 | Row 1 | Row 4 | Row 8 | Row 16 | Row 24 | Row 32 | Row 46 | End |
|---|---|---|---|---|---|---|---|---|---|---|
| 0.8 | 0 after 18 iterations | 11 733 | 8 358 | 2 244 | 700 | 102 | 34 | 6 | 2 | 0 at row 53, 2 359 s wall |
| 0.9 | 0 after 17 | 12 187 | 9 531 | 3 488 | 1 330 | 192 | 45 | 6 | 2 | 2 at row 58, stopped at 2 700 s |
| none | 0 after 5 | 13 400 | 10 497 | 4 510 | 1 969 | 245 | 62 | 45 | 33 | 33 at row 46, stopped at 2 700 s |

The violations fall at every row with more reserve and only 0.8 reaches zero in the time, so the reserve of the kit stays at 0.8 for this design. `cvfpu.full` at the no-reserve route (overflow 8.7 um left after 35 iterations): row 0 has 985 490 violations (909 749 shorts, 75 143 spacing) after 612 s, row 1 has 1 073 696 after 874 s more; 7 times the violations per cell of `ibex.minimal` on the same flow. A route that is clean in global routing is therefore not a route that detailed routing can finish on this design: the cause is not the global router. cva6.narrow (328 000 cells, 18 macros): at the reserve 0.8 (the run of the corpus flow before the changes of this page) the overflow ends at 2.7 million um from iteration 20 to 48, ten times the floor of `cvfpu.full`; with no reserve it falls from 4.15 million um at iteration 0 to 1.0 million at iteration 8 and 590 000 um after 28 iterations (the stall rule ends the main stage at 19; the refinement stage then costs 350 s and 1 to 3 Gpops an iteration), 38 minutes wall at a load average of 15 to 30, not clean: the macros and their channels are the limit (see [what cva6 costs](#what-cva6-costs)).

### Threads

The results are identical at 1 and 8 threads (the net file by SHA-256). Times are the routing step, best of 3, load average 28 to 47; the process CPU includes reading.

| Placement | Route ms at 1 / 8 threads | Speed-up | Peak MiB at 1 / 8 | Process CPU s at 1 / 8 |
|---|---|---|---|---|
| Ibex, `met1` to `met3` | 1 105 / 599 | 1.8 | 90 / 92 | 1.2 / 1.6 |
| Ibex, `met1` and `met2` | 7 987 / 4 076 | 2.0 | 90 / 93 | 8.2 / 9.6 |

cva6 at 8 threads, load average 47 to 55: 674 s wall, 2 084 s CPU, 2 363 MiB peak. Parallel efficiency (CPU over wall times threads) is 39 %; 20 % of the samples of the running threads, every 0.2 s, show at most one running. The serial second pass of the estimate is part of that share (about 25 s). The rest is the wait for the largest net of a batch: the nets of a batch have a like box and pin count but not a like search, and the barrier at the end of a batch waits for its largest. The sum of the largest units leaves at most a speed-up of 5 at any thread count.

`route.global.bulk_side` above the largest box gives every net to the regions, which equal one-by-one routing. On Ibex on `met1` and `met2` that keeps 440 um of overflow in 174 GCell and layer pairs at 15.1 s, against 2 635 um in 713 pairs at about 3 s with the default, with 2 % more wire and the same vias; the box of a net there is a large part of the die of 80 by 80 GCells, so one square holds nearly all the work. On cva6 batches of 16 above a box side of 16 cost fewer nodes than batches of 64 above a side of 64, because fewer routes are searched again, and end the second iteration at 27.8 against 28.1 million um of overflow.

### The refinement stage looks ahead

**Decision: inside a region of the refinement stage the searches of the next 16 nets run in parallel, and the result is that of one net at a time.** A window of 16 nets (`Negotiation::spec_window`, a constant of the algorithm: every value from 1 gives the same routes) searches on the demand at the start of the window, each net with the multipliers of its own old route as they are with that route out. The nodes whose multiplier a search read are kept (a bit per node of its box). The nets are then taken in order: a net keeps its search when no node it read has another multiplier than it would have with the earlier nets of the window done, else it is searched again at its turn. A search is a function of the multipliers it reads, so the route of every net is that of routing one by one (`the_speculation_of_the_refinement_stage_gives_the_routes_of_one_net_at_a_time`). It is the form of the deterministic reservations of Blelloch et al. [@blelloch12] with the check on the cost a search read instead of on a reserved cell.

Evidence: `cva6.default` sky130 with the hand-placed macro layout of the hard case, 8 threads, the same checkpoint before `route.global`, the same main stage (14 iterations, 772 374 um of overflow). Routed one net at a time, the refinement stage (10 iterations, 54 104 to 38 941 nets each, 7.9 billion pops) is 67 % of the wall of `route.global` (1 712 of 2 543 s at load 100 to 300) and 98 % of that has one thread busy, because one square holds nearly all its nets (boxes of a mean side of 120 to 306 `GCell` of 626).

| | one net at a time | window 16 |
|---|---|---|
| Overflow after 24 iterations | 408 096 um | 408 096 um (the same routes) |
| Refinement iterations, wall (load 33 and 25 at the start) | 1 040 s | 598 s |
| One thread busy, refinement iterations | 1 032 s | 337 s |
| Pops, searches kept | 7.92 G | 7.92 G |
| Pops, searches thrown away | 0 | 2.45 G |
| Work on the longest chain at 8 lanes, `pops` over `bound` | 1.0 | 1.87 |

Per iteration the share of searches thrown away falls from 25 % of the nets (72 % of the pops) in the first iteration to 1.3 % (9 %) in the last: the nets that read a changed multiplier are the large ones, and the nets of one window cross the same most overflowed edges, so the stage gains 1.1 times in its first iteration and 2.8 times in its last. A probe on the first three refinement iterations (the nodes each search read against the changes of the earlier nets of a window, 8 / 16 / 32 nets) gave a conflict share of the nets after the first of 22 / 27 / 32 %, 14 / 18 / 22 % and 11 / 14 / 17 %; with every old route of the window out before the searches it was 52 to 66 %, which is why each search sees only its own route out. Window 8 gives 1.80 and window 48 gives 1.66 on the same measure. The stage was 1 040 s on one thread at the load of the run; the main stage is unchanged.

Not chosen, measured on the same input (refinement stage only; main stage the same):

- No growth of the box in the refinement stage (`route.global.refine_margin_growth` 0, the box stays at the margin of the main stage): pops per net flat at 9.7 thousand, 4.0 billion pops, and 583 661 um of overflow, 43 % more than the 408 096 um with the growth of 10 per iteration of [@nthuroute2-10]. The growth is what gives the stage its gain.
- Ripping up by connection in the refinement stage, as NTHU-Route 2.0 does: 7.8 billion pops (the same) and 404 100 um (1 % less). It cuts no work, because a net's cost is its searches in the margin, not the pins it keeps.
- A bound on each search from the cost of the old route under the current costs, the published path cost bound of NTHU-Route 2.0 [@nthuroute2-10] (there with the monotonic route): on the first refinement iteration 0.6 % of the new routes cost no less than the old one and 0.4 % of the pops had a key at or above the bound. A search never takes a node above the cost of the route it finds, so a bound above that cost cuts nothing.

Revisit when: the check keeps a search that read a changed multiplier only on nodes it never took from the queue.

### The estimate of the cost to go

**Decision: a search that takes more than 4 times the nodes of a straight path to its aim on every layer (`PATH_BUDGET`) gives up and runs again with the larger of two estimates: the distance to the aim at the cheapest step, and the least cost to the GCell of any stop on the plane of its search area. The plane has one node per GCell and an edge between neighbours that costs the cheapest wire step between them on any layer; vias are free. Its costs come from a search backward from the stops that grows only as far as the search asks.** The distance prices every step at the cheapest multiplier. In the refinement stage a free edge costs one unit and an edge that one more wire would overflow 4096 ([cost model](#cost-model)), so a search whose path must cross an overflowed edge takes every node whose cost so far plus its distance lies below the price of that crossing: the whole plateau of free edges of its area, on every layer. The published global routers use the same distance (Manhattan distance times the least step cost in FGR [@fgr08, p. 1072], the Manhattan bound of the bounded-length maze of NCTU-GR 2.0 [@nctugr2-13]), and none states a stronger bound. The plane is an abstraction of the search graph in the sense of hierarchical A* [@holte96]: every path of the box maps onto a path of the plane that costs no more, so its least cost to a stop is admissible and consistent. The backward search is the reverse resumable A* of [@silver05]: it aims at the box of the start nodes, a GCell is final when it leaves the queue, and it stops as soon as the GCell asked for is final. The larger of two consistent estimates is consistent. At a stop the plane gives 0, so a stop leaves the queue at the same key as with the distance alone (its cost plus the larger of its via stack and its distance to the aim), and a search ends at a stop of the same least key: routes differ from those of the distance alone only by ties (`the_maze_finds_the_least_cost_of_dijkstra_on_random_costs`, `the_estimate_counts_the_overflow_a_route_must_cross`). A search within the budget never asks for the plane, so its route is that of the distance alone.

The backward search reads its multipliers through the same reader as the search, so the nodes it read are in the read set of a speculative search of the refinement stage ([the look ahead](#the-refinement-stage-looks-ahead)); a GCell step of the plane reads the least multiplier of its tile over the layers of its direction (kept with the cache of multipliers and made again with it) and marks every one of those layers as read, or reads them one by one when one of them has a multiplier of the net's own old route. A check that leaves the reads of the plane out fails `the_speculation_of_the_refinement_stage_gives_the_routes_of_one_net_at_a_time`. Memory: 20 bytes per GCell of the box per task (16 for the backward search, 4 for its start list) and 8 bytes per tile for the least multipliers. The work of the backward searches is in the pops (`route.global.iter.<kind>.estimate_pops` is its part).

Evidence: `cva6.default` sky130 with the hand-placed macro layout of the hard case (die 1 % larger in area than the layout's own, so that the DEF fits the core of this netlist), one checkpoint before `route.global`, 8 threads, run back to back. Wall times at load 10 to 40 from other jobs; pops do not depend on the load.

| | distance alone | always the plane | plane after the budget of 4 |
|---|---|---|---|
| Pops, main stage (G) | 10.12 (13 iterations) | 5.13 (14) | 5.27 (13) |
| Pops, refinement stage, searches kept (G) | 9.52 | 6.63 | 5.46 |
| of which the backward searches (G) | 0 | 6.17 | 4.68 |
| Pops of searches thrown away (G) | 3.95 | 3.13 | 2.70 |
| Wall of the refinement stage (s) | 634 and 767 | 551 | 529 |
| Wall of `route.global` (s) | 888 and 1006 | 797 | 729 |
| CPU of the iterations (s) | 2509 and 2673 | 2090 | 1954 |
| Overflow at the end (um) | 579 985 | 567 632 | 570 499 |
| Wire, vias | 24.407 m, 2 315 537 | 24.358 m, 2 313 864 | 24.393 m, 2 304 080 |

With the plane always, the searches themselves take 20 times fewer nodes in the refinement stage (0.46 G against 9.52 G), but the backward searches take 6.17 G: a search whose path crosses no overflowed edge is cheap with the distance alone, and its backward search then doubles it. Giving up after a budget keeps those searches on the distance alone. A budget of the GCells of the area (the most the backward search can take) left 7.97 G in the refinement stage, because a search that needs the plane spends the whole budget first. Budgets of 2 and 8 straight paths gave 4.97 and 5.84 G in the main stage and 5.93 and 5.19 G in the refinement stage (10.90 and 11.03 G in all, against 10.73 G at 4), and 909 and 845 s of wall at load 18 to 24.

Revisit when: a search of many pins spends most of its backward work around pins far from its aim (the backward search starts at every stop of the area), or the regions of the refinement stage get more threads, which makes the wall follow the longest region and not the pops.

### Memory bound

Beyond the estimate (see [the estimate](/design/routing/estimate/#scale-and-hierarchy)): the history, 4 bytes per GCell and layer; the best state, one more demand map and maze store; 1 byte of reroute count per net; per maze-routed net 12 bytes of offsets, 8 per run and 6 per via; per thread one search state of at most `route.maze.max_nodes` nodes at 24 bytes each plus the queue and the tree index (4 bytes per tree node, 24 per block of 16 by 16 GCells), kept in a pool for the run; 4 bytes per GCell and layer of marks for the bulk rounds; 24 bytes per net of an iteration for the schedule. The stored `groute` adds 8 bytes per wire, 6 per via, 4 per pin GCell and 12 per net.

### Tests

`sc-route` `tests/it/maze.rs`: the units of the grid; a two-pin net on the lowest horizontal layer, history moving a route to an upper layer, a three-pin tree grown from the nearest pin, all by hand (runs, vias, lengths, via counts); the cost of 200 random two-pin routes against an independent Dijkstra on random demand, history and via costs; a search that stays in its area at a higher cost, and the work of a long net in its areas; 300 random multi-pin routes connected and reaching the lowest layer at every pin; a net across a wall of overflowed edges in the refinement cost, at the cost of Dijkstra and with few nodes once the estimate of the plane is on (an estimate of 0 fails it). `search.rs`: a search grown on demand settles each node at the least cost of an independent oracle in any order, and a search within a limit gives up at it. `tests/it/router.rs`: the negotiation resolving two nets on one row by hand, the warning `RTE0009` without iterations, a net at exactly full capacity not ripped up, the present factor of each iteration, overflow halved on a congested case, the best state restored, 1, 2 and 8 threads with regions and with bulk batches, a route of a bulk batch searched again by hand, a route over a full GCell that is not searched again, the span of an iteration, and a `full` reroute after moves equal to a fresh route with exactly the changed nets reported. `schedule.rs`: the squares of a net by hand, every net once and the squares of a phase disjoint on random boxes, like nets dealt apart, a chunk of like size, the Morton code. `cost.rs`: the negotiated multiplier by hand. `sc-app`: the `groute` record round trip and its rejections, compaction, the guide text of a hand route, and `route.global` with `io.write_guides` on the 20-cell sky130 DEF (iterations, metrics, undo, guide file, 1 and 8 threads).

The refinement stage has the cost of an edge (`RefineCost`: free, one more wire overflows, no capacity), the order of the nets (most overflowed edges first, smallest box first in the main stage), the bounds and the threshold (`the_main_stage_runs_to_its_bound_and_the_refinement_stage_after_it`, `a_main_stage_at_its_threshold_hands_over_to_the_refinement_stage`), its effect (`the_refinement_stage_clears_overflow_the_main_stage_left`) and its regions-only schedule (`the_refinement_stage_runs_in_regions_so_a_bulk_schedule_cannot_raise_the_overflow`) under test; the mutations that fail them are a cost that never reports an overflow, the order by box in the refinement stage, no threshold, and a bulk schedule in the refinement stage. Mutations that fail the other tests: no best-state restore, the history left out of the cost, a doubled (inadmissible) heuristic, pin stacks not stored as vias, the rip-up set at or above capacity, a merge that keeps the old maze route, regions smaller than their boxes, the shifted partitions left out, large nets in regions, no dealing, no check of a route in a bulk round, a route over a full GCell searched again, bulk nets not ripped up first, a span of the sum, a search area ignored or one-sided, a changed list that keeps unchanged maze nets, a present factor that never grows, a guide via on one layer, a compaction that keeps the old net rows, the reads of the plane left out of the read set, a step of the plane at the dearest layer, and a least multiplier of a tile not made again after a change of its demand.
