---
title: Detailed routing
description: Pin access, track assignment, the sparse graph, windows, the rule checker and repair.
---

## Decision

Detailed routing follows TritonRoute [@tritonroute21] with pin access from the pin access oracle [@pao20] and a sparse track grid with off-track access points as in Dr. CU [@drcu20]. Negotiation uses a rule-type cost with history. The rule checker, pin access, the first routing pass and the repair driven by the violations (`route.detailed`) are built; track assignment and the repairs of antennas, ECO and redundant vias are the design the code follows.

```mermaid
flowchart TD
  gs["Guide source"] --> ta["Track assignment, iterated"]
  pa["Pin access: unique instances, access points"] --> dr
  ta --> dr["Windowed detailed routing"]
  drc["sc-drc: costs and rule queries"] --> dr
  dr -->|"violations by window"| esc["Escalation: wider and cluster windows"]
  esc --> dr
  dr --> best["Best state restored"]
  best --> rep["Repair: antenna, ECO, redundant vias"]
```

| Router | Method | Note |
|---|---|---|
| TritonRoute [@tritonroute21] | Guide preprocessing, pin access, track assignment, clip-based 3D maze with DRC cost and history, alternating clip offsets, multithreaded | Open source; the router of a widely used open flow |
| Dr. CU and Dr. CU 2.0 [@drcu19; @drcu20; @drcu2-19] | Sparse grid graph (track crossings and access points only), minimum-area-captured path search, correct-by-construction rules | Strong on ISPD 2018 and 2019; the sparse graph keeps memory small |
| Track assignment [@ta02] | Assign global segments to tracks per panel | A cheap good start |

`route.detailed nets=clock` routes the clock nets alone, with their routing rules, before the data nets; a later call routes the rest around them. See [clock-first routing](/design/routing/global-routing/#clock-first-routing).

## Pin access

`route.pin_access` is a query in `sc_route::access`. It follows PAO [@pao20] and FastPass [@fastpass24]:

1. **Unique instances.** Instances with the same master, orientation and offset to the tracks the analysis reads share one analysis [@pao20, p. 1]. We add to the signature the fixed shapes of the design (special wiring, routing blockages) that span the window of an instance, clipped to it, because a via must clear a rail and most instances of a row see the same one. A fixed shape that ends inside the window (a via of a power stack) does not split a unique instance and is checked per instance in step 4.
2. **Access points per pin.** For each pair of coordinate types in order of cost, all points of that pair on the maximal rectangles of the pin are tried. Across the preferred direction: on-track, half-track, shape centre, enclosure boundary. Along it: on-track, half-track, shape centre, with the tracks of the layer above so an on-track via lands on both layers [@pao20, p. 2]. A shape centre is skipped when the span touches two tracks. A point is valid when a via, or a planar stub on a layer of the routing range, breaks no rule against the shapes of the frame. The search ends after the first pair at which the pin has `route.pin_access.points` (`k = 3` [@pao20, p. 3]) points. A point has its valid vias and its primary via: default vias first, then those whose top metal runs along its layer [@fastpass24, p. 1569], then the vias of the generate rules. Off-track points are allowed; the router adds them as extra grid nodes.
3. **Conflict graph and patterns.** Pairs of points of different pins within reach are checked with both vias placed [@fastpass24, p. 1570]. Patterns come from the dynamic program over pins in the order `x + alpha * y` (`alpha = 0.3`), with a penalty on boundary points an earlier pattern used, and each is kept after a check of all its vias together [@pao20, pp. 3-4]; up to `route.pin_access.patterns` (3 [@pao20, p. 5]). The costs add up here, where the paper takes the first case that applies, so a penalised edge still sees a violation.
4. **Choice per cluster.** Instances of one row form a cluster while the gap between neighbours is within what a via and its rules reach; the paper asks for no empty site [@pao20, p. 4], but a gap within reach can still conflict. As in the paper, only instances of one row are compared: a cell next to a macro or an I/O pin at another y, and cells of abutting rows, are not. What neighbours do to each other depends only on their unique instances and distance, so it is computed once per such key: points blocked by the fixed metal of the neighbour and conflicting pairs [@fastpass24, p. 1570]. `route.pin_access.selection` then chooses one point per pin. `sat` is the incremental SAT of FastPass [@fastpass24, pp. 1571-1572]: connected components of the conflict graph, the cheapest route per pin enabled by assumptions, one more route for each pin of the UNSAT core; a component whose cheapest routes do not conflict needs no solver. After a model each pin moves to its cheapest route free of conflicts, a step of our own. `dp` is the program of PAO over patterns, which sees direct neighbours only. Both end with one check of the choice against every conflict within reach.
5. **Reports.** A pin with a net and no access is the error `RTE0012`, one without a net the note `RTE0013`; both name the instance, master, pin and reason. A conflict left is `RTE0014`, a chosen point blocked by a fixed shape `RTE0016`, a cell without a clean pattern `RTE0017`, pins with off-track points only `RTE0018`. The rules the engine does not check are its note `DRC0101`.

The result is `AccessData`: per unique instance the points of each pin (20 bytes each) and the patterns; per instance its unique instance, corner and chosen point per pin. `access_out` writes it as a format byte and canonical postcard; the reader checks every index (`RTE0015`). It is not part of a checkpoint.

**Rule checks.** Every question goes through the trait `AccessRules`: `first_violation` over a few shapes with owners, routed or fixed, and `reach`. `DrcRules` answers it with one `sc_drc::Engine` per check over a shared `Tech`: a region check in `Scope::Routed`, so pin access has no rule of its own and sees the `LEF58_*` rules of the library. Minimum area and minimum enclosed area are left out, because the router meets them and they are not among the rules FastPass checks for pin access [@fastpass24, p. 1567]; the manufacturing grid is left out because a check runs in the frame of a cell and points are snapped to the grid of the design when they are made. Against a shape near one instance and against a neighbour only the primary via or first stub of a point is tried.

**Crates.** `rstar` indexes the fixed shapes (already in the workspace). Maximal rectangles come from `sc_drc::poly`. SAT is `sc-sat` (batsat), one solver per component. The other papers read for this work are not followed: concurrent routing of the access part by ILP after track assignment [@pacdr23], escape routing by multicommodity flow [@ozdal09], and upper-layer access points reached by off-track vias marked as obstacles during routing [@drcu2-19, p. 3].

**Parallel work.** The signature pass in fixed chunks of instances, one task per unique instance, one per neighbour key, chunks of clusters sized by their points (`CLUSTER_GRAIN`). Serial: merging the distinct signatures and neighbour keys, finding the rows, one copy of the choices per chunk. The output is the same at any thread count (`the_result_is_the_same_at_any_thread_count`). Peak memory is the tables per unique instance and per neighbour key, 16 bytes per instance and 2 per pin, plus threads times the largest unit (one unique instance, or one chunk with its largest cluster).

**Decision: PAO structure, SAT selection by default.** Evidence, on the placed DEFs of the corpus with the library LEF read by both tools, OpenROAD `pin_access` at commit `6556255d` back to back with `route.pin_access` on a loaded host, 16 threads:

| Design | Tool | Time | Unique | Pins with a net | Without access |
|---|---|---|---|---|---|
| `ibex.minimal` sky130 | reference | 31.7 s | 185 | 64587 | 0 |
| | `route.pin_access` | 91 ms | 191 | 64587 | 0 |
| `ibex.minimal` ASAP7 | reference | 45.7 s | 179 | 68750 | 0 |
| | `route.pin_access` | 289 ms | 185 | 68818 | 0 |
| `cvfpu.full` sky130 | reference | 433 s | 268 | 1061609 | 0 |
| | `route.pin_access` | 195 ms | 274 | 1061609 | 0 |
| `cvfpu.full` ASAP7 | reference | 514 s | 215 | 1082863 | 0 |
| | `route.pin_access` | 664 ms | 221 | 1083122 | 0 |

The time of `route.pin_access` runs from the start of the command to the end of the analysis, best of three; the load average was 24 to 125 and the reference peak was 198 to 1932 MB. Parallel efficiency (busy time over wall time times threads) on `cvfpu.full` ASAP7 is 0.96 at 8 threads with 4 % of the wall time at most one task running, 0.91 and 7 % at 16; on sky130 0.85 and 11 %, 0.85 and 13 %.

SAT and the program give the same cost, no conflict and no pin without access on all four. SAT costs more on ASAP7, where the keep-out and corner rules make real conflicts: 306355 calls and 71 to 134 ms of selection on `cvfpu.full` against 30 ms for the program, under 20 % of the run either way. SAT stays the default because it needs no patterns and sees conflicts across a narrow cell, which the program leaves (`only_sat_sees_a_conflict_across_a_narrow_cell`).

A via on each chosen point of all four designs, checked by the reference checker (`drt::check_drc`) with no wires, leaves minimum area only (it caps each kind at 10000): no end-of-line keep-out, corner spacing, metal or cut spacing. `cvfpu.full` sky130 first gave 39 `NS Metal` and 10 `Metal Spacing` markers on `li1`; with another `GCELLGRID` in the DEF they are gone, so they come from the worker boxes of the checker, as on the [rule checker page](/design/routing/rule-checker/). Minimum area is what the router patches. FastPass reports DRC-clean access on ASAP7 after adding keep-out and off-grid checks [@fastpass24, p. 1575, footnote 4].

Revisit when: the program beats SAT on cost on a pinned design; a pinned master has a pin with no access under the external checker; the one-engine-per-check cost shows up against a larger cell library, where a reusable engine for small checks would pay.

## Track assignment

Panel by panel (one GCell row on a horizontal layer, one column on a vertical layer), each global segment gets a track by a greedy that orders segments by criticality, then length, and picks the cheapest track (overlap with other segments, distance to pins, blockages) [@ta02]. Panels are independent: they run in parallel and commit in panel order. The assignment is iterated: overlapping segments are ripped up and reassigned with an overlap cost that rises each iteration (negotiation as in [@pathfinder95]), until no overlap remains or `route.ta.iterations` is reached. The result is a starting solution; detailed routing may change everything.

**Decision: iterated track assignment with a rising overlap cost.** Evidence: [@ta02] gives the panel greedy; the negotiation is the PathFinder machinery of global routing. The rule weights and the rise are schedules, not constants, so a rising penalty can be compared with a fixed one. Revisit when: the schedule comparison on violations favours a fixed penalty.

## The first pass

`route.detailed` routes every net once, on the stored global route, and stores regular wiring. It runs pin access itself and reads the layers and the grid of `route.global`. Without a stored route it stops with `RTE0022`, on a routed design with `RTE0025`, without a via between two layers with `RTE0020`, on layers that do not alternate with `RTE0021`, on a layer without tracks with `RTE0024`. Nets it leaves open are the warning `RTE0023`. The [repair](#repair-of-violations) follows; `sc-drc` counts what is left and the output and `DRC0090` report it.

- **Graph.** One graph per window, shared by its nets [@drcu20, pp. 5-6]. Per layer the kept tracks cross the kept tracks of the two neighbouring layers and the window edges. A track is kept when a guide (with `route.detailed.margin`) lies in its `GCell` row or column on that layer or on one within two layers, or a terminal needs it, so memory follows the tracks in use and a node is a dense index local to the window: 16 bytes of marks per node, 16 of search state per state. A point of a terminal that is no crossing is an extra node with its own edges: along its line, by a wrong-way stub to the nearest lines if it is off-track, by a via to a line above or below. Dr. CU builds such a graph per net from its guide; a window graph is built once and read by all its nets. Its long edges are left out.
- **Wrong-way steps.** On a layer that allows it, a path may step against the layer's direction to the neighbouring kept track, at coordinates that are tracks of the layer above (of the layer below at the top), as in TritonRoute, where a non-preferred edge lies on a grid line of the neighbouring layer [@tritonroute21, pp. 6-7]. They are dense near terminals and sparse elsewhere, as in Dr. CU, which puts them densely near pins and at every tenth vertex otherwise [@drcu20, p. 6]: `route.detailed.wrong_way_every` (5) and `wrong_way_near` (4, coordinates and tracks around a terminal). A step costs its length times `route.detailed.wrong_way_factor` (12; 0 switches the steps off, and the stub from an off-track point takes the same factor). The factor is at least 1, so the heuristic stays a lower bound and the search stays exact. Per site the marks hold the short, the spacing and the same-net gap of the step's metal (12 bytes per site; sites are the track pairs times the wrong-way coordinates of the layer); no search state is added. A step is no search state of its own, so with `gap_hops` a jog ends a run like a via. A layer with `LEF58_RECTONLY` (ASAP7 `M2` to `M7`) has no steps, because the format forbids a polygon that is no rectangle; a layer with line-end rules has none either (a step would need its own arrival class for the end rules) and the pass says so with `RTE0037`; a layer with a `LEF58_WIDTHTABLE` or a `LEF58_SPACING` with `WRONGDIRECTION` has none (neither `sc-drc` nor the marks check those rules), with `RTE0038`; both notes name the layer. The minimum-area fix grows wire along the layer only, never a step. The factor, `every` and `near` are our own values, measured (see the next point): Dr. CU takes the factor as 1 plus the ratio of the weights of wrong-way and preferred wire in the ISPD 2018 score, 3 [@drcu20, p. 9], every tenth vertex and 2 tracks around a pin. A one-track jog between two pins on neighbouring rows replaces two vias and a stub on the next layer whose pads face each other under the spacing (`a_jog_to_the_neighbouring_track_leaves_no_gap_under_the_spacing_with_the_defaults`). Revisit when: a measurement on another design or kit favours another factor, density or sparse spacing, or `gap_hops` pays.
- **Search.** The kernel is `sc_route::search`, generic over the trait `SearchGraph` (nodes, edges, heuristic, stops), A* on integer costs with a bucket queue and ties by node index, tested against an independent Bellman-Ford. The maze of global routing runs on it too, on a graph of `GCell`s, with its results unchanged.
- **State layout.** The kernel keeps one 16-byte record per state: the cost (`u64`), the parent (`u32`) and the number of the search that last saw it, with the closed flag in the top bit. A relaxed neighbour touches one cache line. The number wraps after 2^31 searches by clearing the records (a test seeds stale records of the same number and checks the route and parents after the wrap). `SearchGraph::edges` hands the heuristic of each neighbour with the edge: the graph knows the line and coordinate it names, and the part of the heuristic that belongs to the line and the layer is computed once per pop; a debug build checks each handed value against `heuristic`. A state is decoded without a division instruction: the quotients by the states per node and by the coordinates per line are the high half of a product with a reciprocal rounded up to 64 bits [@lemire19], exact for every `u32` (tested up to `u32::MAX` and for large divisors); a zero divisor panics. The state numbering, the push order and the ties do not depend on the layout, and the DEF is byte-identical also with `gap_hops` and with the repair loop. The memory of the search comes from a pool: a window takes one and gives it back, so it allocates and clears nothing, and the pool is emptied when the step ends. The peak is the threads times the largest window during the step, and nothing stays after it.

  Measured on `ibex.full` sky130 (density 0.7), `route.detailed` alone from the stored global route, first pass, 16 threads, on a host at load 20 to 96, two runs each, the DEF byte-identical: instructions of the step 20.4 and 20.1 e12 with 20-byte states, 16.9 and 16.5 e12 with 16-byte records (17 % fewer; in the search symbols of `ibex.minimal` at one thread 20 % fewer, about 1280 to 1000 per pop); peak RSS 30.0 and 29.5 GB with 20-byte states, 30.2 and 30.5 GB with 16-byte records. Wall time and CPU time moved with the load of the host more than with the change (116 to 277 s), so the instruction count is the figure. The search stays limited by cache misses on the records of the neighbours, so fewer instructions bought little time.
- **Costs.** A step costs its length, again its length times `route.detailed.outside_guide` outside the guide, and `short_cost` or `spacing_cost` when a shape of another owner is that close [@drcu20, p. 6]; a via costs `via_cost` and the same prices at its site. The marks are per step and via site: empty, one owner (its own shapes are free to it) or several. They come from the maximal rectangles of `sc-drc` and its spacing queries. With `route.detailed.line_ends` the regions beyond a line end and a corner of another owner's metal are spacing marks too: end-of-line spacing, `LEF58_SPACING` end of line and end-of-line keep-out ahead of an edge shorter than the rule's width, and the square of a convex corner spacing at each corner of a maximal rectangle. A wire step is marked only by the regions a passing wire can break (end-of-line spacing and the keep-out without `CORNERONLY`), since a keep-out that counts corners and a corner spacing need a wire end or a bend, which in a path is always a via pad. Pads and wire ends face a line end at the `ENDTOEND` spacing (and the `ENDPRLSPACING` one, with the wider `WITHIN`), a wire passing at the plain spacing. A via pad ends the metal of its layer on the side the path does not use: after a via both sides, after a run along the line the side away from the run, and a path that stops by a via ends in its pad. Per node the marks keep the end regions of the pad of the via above, of the via below and of a wire end on their low and high side along the wires against other owners' metal (six marks, 24 bytes per node). The price of leaving a pad depends on how the node was reached, so the state names it on every layer with end rules: five classes (start, via from below, via from above, along from the low side, along from the high side), 5 times the states of a layer without rules, so paths from opposite sides do not merge and the search is exact. Memory is the 16-byte record per state: a window of an end-rule layer holds 5 times the states, a technology without end rules none more. A via up pays for its bottom pad's regions, a via down for the other pad's, the stub grown for the minimum area and the extension after the window for the wire end at their tip (the node nearest it). The spacing between two ends applies when the facing edge of the other shape is an end too, the rule's own spacing when it is not, and the parallel-edge spacing is the box of every edge as in the checker. The per-side corner squares assume a pad as wide across the tracks as the wire. The pad's regions across the wires, and the regions of another owner's ends that reach a pad, are via-site marks as before. A path that starts at a node of the tree or at a terminal has no price for its first pad. Dr. CU 2.0 handles end-of-line spacing in its maze search too, pessimistically, and corner spacing of vias by lookup tables [@drcu2-19, p. 5]; here the corner regions are per pad side and no table is stored, and the price is one `spacing_cost` per pad however many regions it breaks. The search stays inside the box of the piece and the window.
- **Wrong-way pricing, measured.** `route.detailed` alone from `route.global`, 16 threads,; violations counted by `sc-drc` and by the reference checker on our DEF; the load is the one-minute average of the host (5 to 20 in the sweep, 35 to 160 in the 8-iteration rows, so their times are rough). `wrong_way_factor=0` is the router without wrong-way steps. The deciding input is the placed DEF of `bench corpus pnr --kit sky130 --variant ibex.minimal --threads 8` of the current flow, the pairs run back to back:

  | `ibex.minimal` sky130, current placement | sc-drc | reference | metal spacing | short | vias | wire um | wall s | load (1 min) | DEF digest |
  |---|---|---|---|---|---|---|---|---|---|
  | first pass, factor 0 | 68 244 | 68 570 | 37 279 | 29 574 | 216 299 | 725 490 | 28.2 | 121 | `5a32a103e5c8` |
  | first pass, chosen | 31 143 | 31 256 | 11 312 | 19 337 | 160 318 | 709 164 | 20.4 | 75 | `744b28e3b671` |
  | 8 iterations, factor 0 | 22 812 | 23 013 | 13 007 | 9 765 | 220 027 | 749 339 | 1 081 | 150 | `3c0316f809cc` |
  | 8 iterations, chosen | 8 512 | 8 568 | 3 671 | 4 813 | 164 770 | 719 560 | 1 052 | 158 | `96215a797497` |

  The chosen setting takes the first pass from 68 244 to 31 143 violations (-54 %), the 8 iterations from 22 812 to 8 512 (-63 %), with 26 % fewer vias and 2.3 % less wire in the first pass, 4.0 % after 8 iterations. The sweep below was run on a more congested placement of the same design, which is why its factor 0 baseline is higher (110 037 in the first pass); it picked the setting and is kept for the shape of the dependence. `ibex.minimal` sky130 on that placement, first pass (`iterations=0`, every 10, near 2 unless named):

  | setting | sc-drc | reference | metal spacing | short | vias | wire um | detailed ms |
  |---|---|---|---|---|---|---|---|
  | factor 0 | 110 037 | 110 681 | 44 749 | 63 048 | 223 477 | 708 974 | 14 416 |
  | factor 2 | 81 124 | 81 298 | 16 888 | 63 486 | 176 041 | 713 078 | 15 406 |
  | factor 3 | 71 292 | 71 463 | 15 414 | 55 232 | 172 145 | 707 230 | 14 695 |
  | factor 5 | 67 337 | 67 533 | 15 703 | 51 016 | 171 624 | 703 219 | 13 740 |
  | factor 8 | 63 652 | 63 850 | 15 810 | 47 187 | 171 728 | 700 126 | 14 526 |
  | factor 12 | 62 342 | 62 555 | 16 127 | 45 593 | 172 531 | 697 183 | 15 264 |
  | factor 20 | 63 158 | 63 419 | 19 871 | 42 631 | 174 438 | 693 982 | 15 034 |
  | factor 5, every 5 | 66 279 | 66 424 | 14 729 | 50 898 | 169 161 | 702 178 | 14 172 |
  | factor 5, every 20 | 68 417 | 68 598 | 16 375 | 51 271 | 173 733 | 702 593 | 15 232 |
  | factor 5, near 1 | 74 643 | 74 870 | 17 683 | 56 150 | 175 198 | 709 408 | 15 335 |
  | factor 5, near 4 | 66 593 | 66 751 | 15 178 | 50 758 | 170 978 | 703 182 | 12 409 |
  | factor 8, every 5, near 4 | 62 128 | 62 268 | 14 652 | 46 854 | 168 753 | 698 806 | 15 609 |
  | **factor 12, every 5, near 4** | **59 728** | **59 956** | 15 260 | 43 950 | 169 972 | 696 382 | 14 584 |
  | factor 5, `gap_hops` | 67 773 | 67 971 | 15 553 | 51 519 | 171 505 | 703 996 | 26 337 |
  | factor 0, `gap_hops` | 100 301 | 101 050 | 32 382 | 65 677 | 223 609 | 717 177 | 33 674 |

  The factor takes most of the metal-spacing and cut violations out of the first pass (110 037 to about 62 000, vias 223 477 to about 172 000, wire 2 % shorter) and levels off from 8 on; at 20 the metal spacing grows again. Denser steps help a little (`every` 5, `near` 4; `near` 1 hurts), the differences between the neighbouring settings are about 1 to 6 % and the run-to-run noise of the counts is not measured, so the chosen setting is the best of the sweep and not a sharp optimum. `gap_hops` costs 1.8 times the detailed time with the steps on, and gains nothing (67 773 against 67 337 at factor 5; the reference checker counts 67 971 against 67 533), so it stays off. The default is factor 12, every 5, near 4.

  The chosen setting against factor 0 on the other inputs (the more congested placement of `ibex.minimal`, the same placement of `ibex.full` and `ibex.minimal` on ASAP7, back to back, the load noted):

  | input | setting | sc-drc | reference | vias | wire um | wall s | load (1 min) | DEF digest |
  |---|---|---|---|---|---|---|---|---|
  | `ibex.minimal` sky130, 8 iterations | factor 0 | 48 726 | 49 245 | 227 328 | 731 312 | 1 209 | 36.9 | `8c365dd14cc7` |
  | `ibex.minimal` sky130, 8 iterations | chosen | 24 641 | 24 850 | 174 045 | 708 762 | 1 148 | 11.6 | `854c719cadb9` |
  | `ibex.full` sky130, first pass | factor 0 | 3 675 163 | not run | 4 446 525 | 19 831 902 | 1 530 | 49 | `ea0287518c49` |
  | `ibex.full` sky130, first pass | chosen | 2 857 338 | not run | 3 504 108 | 19 707 666 | 1 172 | 57 | `7d540351117b` |
  | `ibex.minimal` ASAP7, first pass | factor 0 | 27 571 | 27 754 | 221 534 | 87 062 | 20.1 | 9.7 | `5412482a427e` |
  | `ibex.minimal` ASAP7, first pass | chosen | 27 571 | 27 754 | 221 534 | 87 062 | 17.8 | 20.7 | `5412482a427e` |

  Every ASAP7 layer is `LEF58_RECTONLY`, so the setting changes nothing there and the DEF is byte-identical, as the page requires. The DEF of `ibex.minimal` sky130 with the chosen setting is the same at 1 and 16 threads in every run below (digests `744b28e3b671` and `4cd895e194c6` on the two placements). On `ibex.full` and the 8-iteration rows the reference checker was not run on the full design (its tile-by-tile count took over an hour); the counts of `sc-drc` and the reference agree within 1.5 % on every row where both ran. The wall time of a row includes `route.global`, the DEF read and write and moves with the load of the host.

  The cost of the steps, first pass, factor 0 against the chosen setting, back to back, twice on `ibex.minimal` (current placement; wall time, CPU time and peak RSS are of the whole run, which includes `route.global` and the DEF read and write; the efficiency, CPU time over wall time times threads, and the share of the wall time with one thread busy are of the detailed step):

  | run | setting | threads | wall s | CPU s | peak RSS MiB | efficiency | one thread busy | load (1 min) |
  |---|---|---|---|---|---|---|---|---|
  | 1 | factor 0 | 16 | 21.9 | 81.1 | 736 | 0.32 | 28 % | 53 |
  | 1 | chosen | 16 | 10.8 | 44.5 | 735 | 0.25 | 35 % | 36 |
  | 1 | factor 0 | 1 | 59.2 | 54.5 | 265 | 1.00 | 100 % | 48 |
  | 1 | chosen | 1 | 32.3 | 32.0 | 265 | 1.00 | 100 % | 32 |
  | 2 | factor 0 | 16 | 16.8 | 73.0 | 724 | 0.33 | 16 % | 23 |
  | 2 | chosen | 16 | 17.9 | 57.2 | 723 | 0.23 | 41 % | 41 |
  | 2 | factor 0 | 1 | 88.5 | 77.6 | 266 | 1.00 | 100 % | 27 |
  | 2 | chosen | 1 | 67.7 | 66.2 | 252 | 1.00 | 100 % | 42 |

  The chosen setting needs less CPU in all four pairs (the busy time of the five colour rounds of the route phase falls from 90.8 s to 34.5 s in run 1 and from 78.4 s to 59.3 s in run 2, summed over the threads), and the same memory. The parallel efficiency is lower because the work that is left is less and the serial parts of the step (guides, tidy, the start of each round) are the same size, so it does not point at a serial part that grows. On `ibex.full` (16 threads, the same two settings, twice, `route.detailed` alone from `route.global`; peak RSS 5.2 GB with factor 0 and 5.1 GB chosen; efficiency 0.87 and 0.87; one thread busy 5 % and 6 % of the step):

  | run | setting | wall s | CPU s | detailed step s | load (1 min) |
  |---|---|---|---|---|---|
  | 1 | factor 0 | 1 366 | 5 360 | 237 | 36 |
  | 1 | chosen | 1 752 | 6 361 | 271 | 36 |
  | 2 | factor 0 | 1 530 | 5 688 | 246 | 49 |
  | 2 | chosen | 1 172 | 5 082 | 215 | 57 |

  The two pairs disagree: in run 1 the chosen setting took 14 % longer in the detailed step and 22 % in all, at the same load average, in run 2 it took 12 % less in the step and 23 % less in all. The load average does not tell the share of the box the job got, so a difference of 15 % either way on this design is inside the noise of the host. The busy time of the route phase in run 2 is 2.97e6 ms with factor 0 and 2.62e6 ms chosen. No setting of the sweep changed the detailed time of `ibex.minimal` by more than the same noise (12 to 16 s at load 5 to 20), except `gap_hops`, which costs 1.8 times. The steps are not measured to cost time on `ibex.full`, so no profile of the graph build, the search and the marks was taken; a repeat of the pair on a quiet host would settle the sign.

- **Line-end pricing, measured.** An ASAP7 placed design (`ibex.minimal`, DEF read only, global route with M2 to M7 and 0.57 um tiles), `route.detailed` alone, 16 threads, violations counted by the reference checker on our DEF. First pass: 29 725 violations with the marks of the whole pad (both sides, the plain end-of-line spacing between two ends), 22 126 with the side of the pad the path ends on and the `ENDTOEND` spacing: keep-out 14 040 to 10 407, corner spacing 7 279 to 4 984, end-of-line spacing 2 744 to 2 503, metal spacing 3 038 to 2 080; wire length 102 546 um to 101 944 um, vias 240 573 to 229 152. After 8 repair iterations: 7 278 to 6 228 (keep-out 2 835 to 2 764, corner spacing 3 072 to 2 279, end-of-line spacing 886 to 874). A higher price trades wire and vias for violations: at `spacing_cost` 48 the rule checker of `sc-drc` counts 19 268 in the first pass against 21 998 at 16, with 4.9 % more wire and 11.8 % more vias. A hand-made layout asserts both the end-to-end and the side-of-a-wide-shape case (`a_via_pad_keeps_the_end_to_end_spacing_from_the_end_of_another_wire`, `the_end_of_a_via_pad_keeps_the_end_of_line_spacing_from_the_side_of_a_wide_shape`).
- **Via choice.** One via per pair of layers: an `ENCLOSURE` that holds, then `DEFAULT`, then the narrowest pads across the wires. Dr. CU 2.0 chooses per via among several [@drcu2-19]; that goes with negotiation.
- **Same-net gaps.** Two shapes of one net on a layer that are apart and closer than the spacing a layer asks of one owner (`Tech::spacing` with the owners equal) are a spacing violation of the checks, even when a wire joins them: the gap is a notch of the polygon. Two via pads on neighbouring tracks of one column, and the pad at each end of a one-track wire between two vias, face each other this way. The marks above skip a net's own shapes, so the search prices them apart. A via site is marked when its pad would face metal of the same owner across a gap under the spacing and costs `gap_cost` (shapes that overlap or abut are one shape and are not marked). With `route.detailed.gap_hops` the same rule is read inside a path: the vias at the two ends of a run shorter than the pads and the spacing reach, with the wire between them not filling the gap, cost `gap_cost` per layer in violation. That price depends on the path, so a node keeps two more states (after a short run from a via, and at the end of a via), the search reads the best path found to a node, and a path may not step back on its line or return by a via. The rule values come from `sc-drc` queries, none are fixed here. The price is the conflict cost of Dr. CU, which charges a wire step or via site that comes closer than the spacing to another owner's metal [@drcu20, p. 6]; its spacing rule skips shapes of one net, so it never prices a net's own, and the checks used here count them.
- **Minimum area.** Dr. CU searches over paths with a lower and an upper cost [@drcu20, pp. 6-7]. Here the same choice is an index on the node: up to seven states per node of a layer with an area rule, the wire length since the last via. Leaving by a via from a short state costs the missing wire, or `min_area_cost` when the track has no room. It is a shortest path on a larger graph, so the kernel needs nothing for it. A path may step along a line and back for that wire when the price without room is higher, so a wire spans all the points of its run and every node of a path has metal. After a window the exact area of each polygon is read (`sc_drc::poly`) and what the states rounded grows a wire end.
- **Fixed shapes per window.** The first pass holds the fixed shapes and access vias in a shape store (`sc_drc::Store`: the shapes, the polygon of each, a bin index; no polygon geometry), not in one engine. A window builds a local engine (`Store::local_engine`) of the polygons that have a shape within the window grown by the halo, whole, and reads its marks from it; the engine is dropped when the window ends. The maximal rectangles of a polygon come from the whole polygon, so the marks equal those of one engine of every shape (`a_local_engine_gives_the_pieces_of_the_engine_of_every_shape`). The cost per `GCell` counts polygons at their anchors, which the store gives without geometry: the anchor of an engine polygon is the least lower left corner of its shapes (`the_anchor_of_a_polygon_is_the_least_lower_left_corner_of_its_shapes`, on cut layers and on polygons with holes). One engine of every shape is built only for the repair, after the first pass, from the shapes of the store and the routes. Parallel: the windows of a colour; memory: the store plus, per running window, the polygons that meet it and its halo. The warnings of polygons too large to build (`DRC0102`) come out of the check of the result.

  Measured against the configuration with one design-wide engine of every shape for the first pass, `sky130` placed DEFs of `bench corpus pnr` at density 0.7, `bench route-detailed --ours-only` (`route.global` and `route.detailed`, DEF read to DEF written), 16 threads, built one after the other on a shared host (load average 20 to 105 at the start of a run, so the times are indicative). `ibex.full`, first pass: peak RSS 12.9 GB before, 5.2 GB after; wall 293 s before, 225 s after; CPU 2178 s before, 2106 s after; parallel efficiency of the detailed step 0.84 before, 0.89 after; share of the step's wall time with one thread busy 0.05 before, 0.04 after. `ibex.minimal`, first pass: peak RSS 824 MB before, 733 MB after; CPU 61.9 s and 64.2 s; wall 19.1 s and 19.8 s. `ibex.minimal` with 8 repair iterations: peak RSS 5619 MB and 5597 MB, wall 1863 s and 1399 s, CPU 5125 s and 4327 s (the repair builds one engine in both). The DEF and the violation count are identical in every pair (`ibex.full` first pass 3 246 852 violations, `ibex.minimal` first pass 113 169 and with 8 iterations 47 582), and identical at 1 and 16 threads.
- **Order.** In a window the pieces that only pass through first, then by half perimeter, small first [@drcu20, p. 9].

- **Check and reroute in the window (`route.detailed.first_inner`, off by default).** The queue of the [repair](#repair-of-violations) can also run inside each first-pass window, as TritonRoute does in every clip already in its first iteration [@tritonroute21, Alg. 1]. After a window routed its pieces, an engine of the fixed shapes, the metal of the earlier windows within reach and the metal of the pieces is checked; the pieces that own a violation of the window form the queue, and each is ripped up and routed again among the current metal of the others, with the same markers, edits, acceptance and aggressor rule as the repair (one implementation, `run_queue`). The violations of the first routes are the first markers. `run_queue` takes its limit as an argument: the repair passes `inner`, the first pass `first_inner`, so a piece of the first pass is routed at most `first_inner` times; the published first iteration uses 1 (`maxIter` 1 [@tritonroute21, p. 9]). Departures from the paper: the crossings the window chose stay fixed so the windows of later colours still meet them; a piece whose first search failed, or whose chosen crossing has no node, stays as it is; the box of a reroute is the box of the piece grown by `margin`, not the box of its terminals. Each try starts from a copy of the base marks (as the repair does), because the extension for the minimum area reads the marks out to the whole window; the metal of the other pieces within reach of the box is marked again. Parallel: the windows of a colour; the queue of a window is serial and ordered by its own results. Memory per running window beyond the first pass: one copy of the marks and the engine of its shapes with the dead shapes of its edits, up to `first_inner` x 2 x the pieces' metal.

  Measured, `ibex.minimal` (placed DEF of `cargo xtask bench corpus pnr`, ORFS LEFs), first pass (`iterations = 0`), 16 threads, one run per row on a shared host (load 8 to 37 at the start of a row), no open net, DEF byte-identical at 1 and 16 threads in every row. CPU and wall are those of the router step; the reference is `OpenROAD` `detailed_route -droute_end_iter 0` on the same placed DEF (its own global route), counted by its checker. Searches are all path searches of the pass, of which the loop does `queue`; changed is the number of pieces the loop gave new metal:

  | Design | `first_inner` | `sc-drc` | Reference checker | Wall (s) | CPU (s) | CPU 1 thread (s) | Peak RSS (MiB) | Searches | Queue | Changed |
  |---|---|---|---|---|---|---|---|---|---|---|
  | sky130 | 0 | 63901 | 64172 | 10.4 | 38.6 | 24.1 | 1148 | 56219 | 0 | 0 |
  | sky130 | 1 | 49551 | 49776 | 31.5 | 111.1 | 88.9 | 1729 | 96415 | 40194 | 5994 |
  | sky130 | 2 | 44331 | 44541 | 53.1 | 180.5 | 161.3 | 1869 | 127473 | 71253 | 6857 |
  | ASAP7 | 0 | 29601 | 29725 | 25.4 | 101.9 | 68.0 | 1363 | 65890 | 0 | 0 |
  | ASAP7 | 1 | 18431 | 18580 | 127.8 | 599.8 | 366.3 | 2521 | 104998 | 39107 | 6188 |
  | ASAP7 | 2 | 16613 | 16760 | 100.7 | 536.0 | 530.5 | 2643 | 127872 | 61983 | 6866 |

  The reference's first iteration gives 28242 violations by its checker on sky130 and 5438 on ASAP7, in 134 to 257 s wall and 1090 to 1500 CPU seconds (sky130, three runs at load 2 to 16) and 57 to 66 s wall and 670 to 780 CPU seconds (ASAP7). Our first pass with the loop is below that in CPU but not in violations: 49551 against 28242 on sky130, 18431 against 5438 on ASAP7. A second try removes 5200 more on sky130 and 1800 more on ASAP7 for about as much CPU again as the first. The loop takes 3 to 6 times the CPU of the first pass without it.

  With `first_inner` 1 and eight repair iterations (`patience` 10, no stall test) sky130 ends at 18337 (18488 by the reference checker) in 990 s wall, 2576 CPU seconds, 4964 MiB peak RSS, at load 12 to 21; the same run with `first_inner` 0 ends at 18610 (18767) and gives the same DEF as the branch's parent (digest 3d7f54ec7f3c), at 868 s wall and 2522 CPU seconds under a load of 61 to 100 (the parent: 1644 s and 3597 CPU seconds at load 130 to 240, so timings of these two rows are not comparable). The reference's repair on the same guides reaches 11647 after eight iterations. ASAP7 with `first_inner` 1 and eight iterations ends at 7153 (7259 by the reference checker) in 828 s wall, 3670 CPU seconds and 5477 MiB peak RSS at a load of 277 (not a clean timing). The loop buys little once the repair runs, so the default stays 0. Revisit when: a reroute re-marks only what changed (marks that can be undone), or the loop reroutes only the aggressor of a violation.

| Crate | Version, date, licence | Fit | Decision |
|---|---|---|---|
| `pathfinding` | 4.16.0, September 2026, MIT or Apache-2.0, passes `cargo-deny`, in the workspace through `sc-pins` | `astar` takes one start node and a success test with no cost of stopping; it keeps its state in a new hash map and a binary heap per call | Not used: a tree grows from many start nodes, and a pin costs its via stack to stop at. A search runs millions of times on dense indexes with buffers reset by epoch |
| `petgraph` | 0.8.3, September 2025, MIT or Apache-2.0, passes `cargo-deny`, in the lock file only through a dependency | `astar` takes one start node over a graph type with edge references; a hash map of scores per call | Not used, for the same reasons, and a window graph has implicit edges |

**Decision: price same-net gaps against the net's earlier shapes, `gap_cost` 128; the price inside a path (`gap_hops`) is off.** Evidence, `ibex.minimal` at density 0.7, first pass (`route.detailed.iterations = 0`), 16 threads on a shared host, violations by `sc-drc` and by the reference checker (`drt::check_drc`, 8 by 8 tiles, no tile at the cap):

| Run | `sc-drc` | Reference | Metal spacing | Short | Wire (um) | Vias |
|---|---|---|---|---|---|---|
| sky130 before | 72789 | 75372 | 44698 | 27342 | 717170 | 212932 |
| sky130 marks (default) | 65852 | 68472 | 35143 | 29899 | 724409 | 215306 |
| sky130 `gap_hops` | 55892 | 58580 | 23333 | 31699 | 733819 | 216263 |
| ASAP7 `gap_cost` 0 | 30321 | 30710 | 3625 | 287 | 101485 | 238567 |
| ASAP7 marks (default) | 29700 | 29970 | 3043 | 421 | 102549 | 240634 |
| ASAP7 `gap_hops` | 29508 | 29744 | 3043 | 401 | 102530 | 240484 |

The DEF is byte-identical at 1 and 16 threads in all rows. Metal spacing violations of one net on sky130 (reference checker) fall from about 20000 (`met1` 10509, `met2` 9652) to 433 and 409 with `gap_hops`. What the price costs is shorts (27342 to 31699 with `gap_hops`), wire 2.3 % and vias 1.6 %. The sweep of `gap_cost` with `gap_hops` on sky130 by `sc-drc`: 0: 71691, 16: 60544, 48: 56973, 80: 56434, 128: 55833, 256: 56789, 512: 57211. The price inside a path costs search time: on `ibex.full` sky130 from the placed DEF of the corpus flow at density 0.7 (`route.global` and `route.detailed`, first pass, 16 threads), instructions of the whole run are 21.4 and 20.5 (times 10^12) for the version before (two runs), 22.8 with the marks only and 37.2 with `gap_hops`; violations by `sc-drc` are 1632232, 1514947 and 1366529. The user time on the shared host (load average 30 to 100) is too noisy to compare: 1306 s and 1104 s before, 1847 s with the marks, 2465 s with `gap_hops`. Revisit when: the search is cheaper per node (the extra states cost memory and the pops of a node reached two ways), which would let `gap_hops` be the default; or the via is chosen among several pad shapes per site [@drcu2-19].

**Decision: one kernel, generic over the graph.** Evidence: a window graph and a `GCell` grid differ in nodes and edges only; minimum area fits as more nodes. Revisit when: a graph needs labels that do not fit in a dense index.

**Decision: no rounds inside a window in this pass.** Evidence, `ibex.minimal` sky130, windows of cost 100000 and at least 16 `GCell`s, rip-up of the nets with a conflict and those they conflict with, with a history price: 119694 violations with one round, 121738 with three, at 2.8 times the time; on smaller windows three rounds gave 223593 against 229508. Moving conflicts without negotiation does not remove them. Revisit when: negotiation is built.

**Decision: `first_inner` 0, `gap_hops` off and `window_min` 8 stay the defaults.** Evidence, sky130 `ibex.minimal` (placed DEF of `bench corpus pnr`, 17639 cells), `bench route-detailed`, 16 threads, violations by the reference checker (`drt::check_drc`, 8 by 8 tiles) with `sc-drc` beside it, one run per row on a shared host. Config A is the defaults, B is `first_inner` 3 with `window_min` 16, C is `gap_hops`, D is all three. Wall and CPU are those of the whole run (`route.global`, `route.detailed`, DEF read and written); the detailed step is given on its own. Load is the one-minute load average when the run began.

| Config | Iterations | Reference | `sc-drc` | Detailed step wall (s) | Run CPU (s) | Peak RSS (MiB) | Efficiency | One-thread share | Wire (um) | Vias | Load |
|---|---|---|---|---|---|---|---|---|---|---|---|
| A | 0 | 68343 | 68025 | 11.1 | 49.7 | 738 | 0.26 | 0.34 | 725006 | 216319 | 29 |
| B | 0 | 40958 | 40732 | 264.9 | 524.8 | 1621 | 0.13 | 0.50 | 726172 | 212749 | 38 |
| C | 0 | 58762 | 58400 | 15.8 | 65.3 | 828 | 0.28 | 0.30 | 737083 | 218137 | 66 |
| D | 0 | 34865 | 34625 | 239.9 | 449.9 | 1356 | 0.12 | 0.56 | 733636 | 215680 | 35 |
| A | 8 | 23060 | 22845 | 1628.7 | 3474.7 | 5301 | 0.21 | 0.37 | 748905 | 220190 | 24 |
| B | 8 | 21732 | 21540 | 2917.1 | 4184.8 | 5108 | 0.21 | 0.41 | 741517 | 217493 | 52 |

Config B gives the same DEF at 1 and 16 threads (1 thread: 469 s CPU, 611 s wall). Config B at 16 threads reaches an efficiency of 0.13 to 0.14: with 16 windows of at least 16 `GCell`s the step is a few long windows, so the wall time is about half the CPU time of one thread. On `ibex.full` config A in the first pass (reference checker 1139537, `sc-drc` 1134136, wire 16631784 um, vias 3862941): detailed step 146.8 s wall, 1054 windows, efficiency 0.92, one-thread share 0.02, run CPU 3830 s, peak RSS 4803 MiB, load 52; the same run in the corpus flow reaches its route CPU budget of 1847 s before the first pass ends. Configs B to D were not run on `ibex.full` or on ASAP7.

On sky130 `ibex.minimal` the first pass falls by 40 % with B and 15 % with C, at 24 times the step wall time with B and 1.4 times with C. After 8 repair iterations B ends 6 % below A (21732 against 23060) at 1.8 times the wall time and 1.2 times the CPU time, so the gain of the first pass is mostly regained by the repair. The defaults stay. Revisit when: the window loop is cheaper (a reroute that re-marks only what changed) or a window minimum of 16 keeps the parallelism, and the numbers are measured again on `ibex.full` and ASAP7.


## Windows and parallelism

A pass runs an explicit list of windows, rectangles of `GCell`s that tile the die. The cost of a `GCell` is the guide cells of the nets on it, 4 per terminal and one per fixed polygon. A k-d split [@bentley75] cuts a box across its longer side at the cost median until its cost is at most `route.detailed.window_cost` or a side would drop below `route.detailed.window_min`, so windows are small where the design is dense and their number grows with the design. Windows, colours and results read no thread count.

Two windows conflict when they come closer than `2 * overhang + halo`, with `overhang` the largest via pad and `halo` the reach of a rule. The conflict graph is coloured greedily in the order of the lower-left `GCell`. One colour at a time its windows run in parallel, each on its own graph; a window reads the fixed shapes and the results of the earlier colours within reach, so nothing is copied or merged per colour. The output of a window lands in its slot.

**Crossings.** A guide wire that crosses a window edge cuts its net into pieces, one connected part per window. The window of the earlier colour chooses the point: every track of the wire's panel at the edge is a stop of its search, priced by the distance from the mean pin of the net, so the windows along a long wire choose one track without knowing each other. The window of the later colour reads the point and ends there. Two windows sharing an edge never share a colour, so this needs no barrier beyond the colours.

**Serial parts.** The k-d split and the colouring, in the window count; the sort of pieces into windows, the storing of routes in the transaction and the extraction of access via shapes, in the design but small beside routing. Peak memory beyond the design: the guides and pieces (freed before routing where possible), the routed wires, and threads times the largest window graph.

**Decision: an explicit window list with colours, split by cost.** Evidence: the checkerboard of [@tritonroute21] is one generator; an explicit list keeps hotspot and flat final windows possible with the same determinism. Batches of nets with disjoint boxes [@drcu20, p. 8] and the shifted squares of rip-up and reroute in `route.global` schedule nets, not regions: a net's whole box is one unit, and a clock net then holds a thread alone. They share no code with this list.

**Decision: crossings chosen by the earlier window, not assigned before.** Evidence, `ibex.minimal` sky130, windows of cost 2000 and at least 3 `GCell`s, via cost 32: tracks assigned per panel before routing, as in track assignment [@ta02], 268000 violations; chosen in the search, 229508. Revisit when: track assignment is built, which assigns the long wires of a panel together.

**Decision: `window_cost` 20000, `window_min` 8.** Evidence, `ibex.minimal` sky130, violations by `sc-drc` and wall time of the step at 16 threads on a loaded host:

| Window | Violations | Time |
|---|---|---|
| 2000, 3 | 229508 | 7.5 s |
| 20000, 8 | 146711 | 18 s |
| 100000, 16 | 119694 | 59 s |
| One window | 95681 | 266 s |

Small windows lose most to their edges. Revisit when: negotiation and shifted windows repair those edges, which should allow smaller windows.

**Measured against the reference.** `cargo xtask bench route-detailed`: the placed DEF of `bench corpus pnr`, reference at commit `6556255d`, each with its own global route, back to back at 16 threads, load average 9 to 30 on a shared host. Violations by the reference checker on both routed DEFs, summed over 8 by 8 tiles; the reference's first iteration is `-droute_end_iter 0`, and the count of its own log is in brackets. Time and memory are the whole run: ours reads, routes globally, runs pin access, routes and checks.

| Design | Tool | Violations | Time | CPU | Peak | Opens |
|---|---|---|---|---|---|---|
| `ibex.minimal` sky130 | reference | 52891 (56187) | 345 s | 1968 s | 2508 MB | |
| | `route.detailed` | 145271 | 18.5 s | 58 s | 1539 MB | 0 |
| `ibex.minimal` ASAP7 | reference | 5882 (8900) | 89 s | 1054 s | 2979 MB | |
| | `route.detailed` | 72063 | 26.5 s | 101 s | 1295 MB | 0 |
| `serial_link.default` ASAP7 | reference | 1702 (4901) | 105 s | 981 s | 2537 MB | |
| | `route.detailed` | 38784 | 11 s | 46 s | 1193 MB | 0 |

The table is at `route.estimate.layer_r_weight = 0` with a via of 3 um. With the [default layers](/design/routing/global-routing/#the-layers-of-a-wire) `ibex.minimal` has 128300 on sky130 and 50459 on ASAP7, and the reference on our guides 52263 and 2651. The target, at most the violations of the first iteration of the reference, is not met: 2.7 times on sky130, 12 and 23 times on ASAP7 in the table, 2.5 and 19 times on the same guides with the defaults. On sky130 the violations are shorts and spacing. On ASAP7 they are end-of-line keep-out, corner spacing and `LEF58` end of line at wire ends, which the search does not see. Minimum area is down to 5, 133 and 76. The opens are the check of `route.detailed` on the shapes, not an external tool. The DEF is byte-identical at 1, 8 and 16 threads on all three.

Parallel work of the `route` phases, ours only, 16 threads on the same host:

| Design | Windows | Colours | Time | Peak | Efficiency | One thread | Opens |
|---|---|---|---|---|---|---|---|
| `ibex.minimal` sky130 | 35 | 4 | 18.5 s | 1539 MB | 0.18 | 0.54 | 0 |
| `ibex.minimal` ASAP7 | 66 | 6 | 26.5 s | 1295 MB | 0.42 | 0.20 | 0 |
| `serial_link.default` ASAP7 | 59 | 5 | 11 s | 1193 MB | 0.37 | 0.23 | 0 |
| `cv32e40p.default` sky130 | 70 | 5 | 41.2 s | 2975 MB | 0.37 | 0.17 | 0 |
| `cvfpu.full` ASAP7 | 945 | 6 | 249 s | 15302 MB | 0.90 | 0.04 | 0 |
| `cvfpu.full` sky130 | 477 | 6 | 215 s | 21276 MB | 0.81 | 0.08 | 0 |

A small design has few windows per colour at the fixed `window_cost`, so a colour ends with one window running.

## Repair of violations

After the first pass `route.detailed` repairs what `sc-drc` finds, in iterations of search and repair after TritonRoute [@tritonroute21]: windows around the violations, the nets that own them ripped up inside a window and routed again, with prices on the places of the violations and their history [@pathfinder95; @drcu20, p. 8]. `route.detailed.iterations = 0` runs the first pass only.

- **Engine.** One `sc_drc::Engine` holds the fixed shapes, the access vias and the routes; each wire and via of a route keeps its shapes in it. Edits remove and add shapes and build the polygons they touch again (in parallel per owner and layer); the regions of the full check whose shapes changed are checked again, the others keep their violations.
- **Window engine bins.** The engine of a repair window is built with the window grown by the reach as its area (`Engine::build_in`), and `compact` keeps the area it was given, so a power rail that crosses the die does not stretch the bins; shapes outside the area lie in the edge bins and every query stays exact. The bins per layer follow the existing rule of the index (about 8 shapes per bin, at least the layer's bin floor, at most 2^20 per axis); no further cap is set. Measured on sky130 `ibex.minimal` (placed DEF of `bench corpus pnr`, `bench route-detailed --ours-only`, 8 repair iterations, 16 threads, 54 windows): the DEF digest is `c3d16999b2ee` before, after, and at 1 thread. Before: wall 1305 s, CPU 2260 s, peak RSS 4219 MiB, efficiency 0.13, one thread busy 0.59 (load 22). After: wall 1830 s, CPU 2443 s, peak RSS 4372 MiB, efficiency 0.12, one thread busy 0.62 (load 41); a first run after at load 130 took 1842 s wall and 2599 s CPU; 1 thread: wall 2379 s, CPU 2056 s, peak RSS 2827 MiB. The host was shared and the loads differ, so the pairs do not show a gain; the time of the repair is not in the bins.
- **Windows.** Squares of `repair_window` `GCell`s (7 [@tritonroute21]) on a grid whose offset moves by about half a side each iteration through every value, so a violation at a window edge lies inside a window later. A window holds the violations whose centre lies in it. A violation seen in `stuck` iterations in a row escalates its window: half a side more on every side, and the nets with metal next to a violation ripped too. Ripping every net of a window, the mode of TritonRoute's first iterations, gave no window a better try on `ibex.minimal` ASAP7 (iterations 7 and 8 below: about 108000 nets ripped, all of them kept) at many times the work, so it is not used. Windows are coloured as in the first pass, greedily, overlapping ones apart.
- **Rip-up.** A ripped net keeps its metal outside the window. Its terminals are the points where kept metal or a pin meets the metal it loses; terminals already joined by the kept metal form one terminal of several points, so a window adds no loop. A net is ripped in one window of a colour (a window where it owns a violation first, then the first from a start window that moves with the iteration, so no net is kept from a window for good): the join of its terminals through kept metal outside a window holds only if no other window of the colour rips that metal, and two windows that each leave the join to the other open the net (seen on `ibex.minimal` with a reserve of 0.7 on the global capacity). The graph is that of the first pass over the guide tracks of the ripped nets; each search stays in the box of its terminals grown by `repair_margin` `GCell`s.
- **Prices.** Those of the first pass, with `short_cost` and `spacing_cost` growing by `growth_short` and `growth_spacing` per iteration. Each violation is a marker on its rectangle with the price of its rule group (short, spacing, line end and corner, one shape; `marker_*` growing by `growth_*`) plus its history, `history_step` per iteration it was there; it never decays. A step or via site pays the largest marker over it, not their sum: summed markers make a crowd of violations dearer than a short, and the routes then fled into shorts (window (28, 28) of `ibex.minimal` sky130 below: 11101 violations after one try with summed markers, 9334 with the largest, 7101 with none).
- **Queue.** A window works through a queue of its ripped nets one at a time, as the clips of TritonRoute-WXL [@tritonroutewxl22, Alg. 11 and 12]. The queue starts with the nets ordered by the distance of their metal to the nearest violation [@tritonroute21, Sec. V-C], then in the order of the first pass. A net taken from the queue is ripped up and routed again among the current metal of the other nets of the window (their old metal until they are routed), and only the region around its old and new metal is checked, by one engine of the shapes around the window that stays for the window and is edited in place. The new metal stays when that region has no more violations than before, otherwise the old metal goes back. The other owners of the violations at the new metal, the aggressors, go to the end of the queue, and so does the net itself when it owns one; those violations are more markers for the later searches of the window. The violations at the new metal are more markers whether the metal stays or not. A net is routed again at most `inner` times (4: the `maxIter` of [@tritonroute21, p. 9] for the iterations after the first, where it uses 1; here it holds for every iteration). The window keeps its result when it owns fewer violations than before, else its old metal. A net whose search fails keeps its old metal. Both checks, the one around a net and the one of the window, count only the violations owned inside the window: a violation belongs to the window that holds the lower left corner of its marker. The region of the first check holds the old and new shapes and the boxes of the polygons the edit removed or built (a polygon's shape rules, minimum area among them, are owned at its anchor, which can lie away from the edited shapes), per layer the edit can change by the pairing of the checker (a cut layer and the metals next to it), each grown by the halo of its own layer.
- **Departures from the queue of [@tritonroutewxl22, Alg. 11 and 12].** The metal of a reroute that leaves more violations in the checked region is dropped and the old metal goes back, where they keep every reroute; a reroute with as many violations as before stays; the markers of a dropped reroute stay for the later searches; the window ends with a full check and gives its old metal back unless it owns fewer violations than before; a net is ripped in one window of a colour; the markers do not decay inside a window; the aggressors are all the other owners of the violations at the new metal, and the net itself goes back to the queue when it owns one, where they queue aggressors for a reroute and victims for a check only.
- **Stop.** No violation left, `iterations` done, `patience` iterations without fewer violations than the best state, or the fewest fell by less than `stall_fraction` of themselves over the last `patience` iterations (`stalled` of global routing). The best state is restored.

**Parallel work.** Per colour: the plans per window in parallel, one edit per window in window order, the routes per window in parallel with the costly windows (by terminals) started first, one edit per window in order; the check per region in parallel. A window reads the engine as its colour began, so the result is the same at any thread count (`the_repair_is_the_same_at_any_thread_count`). Inside a window the queue is serial: each net is routed among the results of the nets before it, which is the method; the windows of a colour are the parallel units and their cost differs, so the largest ones start first. The steps between the rounds cost in proportion to their own work: the regions to check again come from a bin index of the regions (built once) queried by the dirty rectangles; the violation list, its count per rule and the age of each violation change by the lists of the regions checked again (one sort of that change and one block copy of the entries that stay), and the level and the price of each violation are computed in parallel; the marker index and the colouring bin only the `GCell`s and blocks that hold a marker or a window; the flags of the nets a colour rips are one array allocated once; the parts of a net that a plan joins come from a grid of its items, so a long wire is not compared with every item along it; a ripped net's shapes are found by id in the net's list, and the best state copies the nets whose metal changed since it was last taken. Serial: the windows and colours (in the windows), the queue of a window, the index items of the edits (in the shapes changed), the move of the entries behind the first shape a ripped net loses, the walk over the metal of a net once per window that rips it (the size of a net, not of the design), and the copy of the best state when an iteration improves (in the nets changed). The markers grow with the history: every place that ever held a violation stays a marker with its history price, so the sorted merge of the new violations into the history and the sort of the marker index cost in proportion to the places seen so far, at most the violations of all iterations. That is the set the windows read, both are sorted in parallel, and keeping it incrementally would need an index that survives the change of every price per iteration; the cost stays small against the routing of the iteration. Peak memory beyond the first pass: the engine with the routes, the routes of the best state, the history, and per running window its graph, two copies of its marks, the search memory and the engine of the shapes around it with the metal of its nets; that engine keeps the dead shapes of its edits (each try adds the new metal and, when it is dropped, the old metal again), up to `inner` times 2 times the metal of the nets of the window.

**Measured, work between the rounds.** Sky130 placed DEFs of `bench corpus pnr` (`ibex.minimal` at 8 threads), `bench route-detailed --ours-only`, 16 threads, `route.detailed.iterations` 4 (`ibex.minimal`) and 2 (`ibex.full`). The alternative is the same repair with whole-design steps between the rounds (a loop over every check region per dirty rectangle, ordered maps rebuilt from every violation, a copy of every net for the best state). The between-round time is the wall time of `route.detailed` less the pass timers of the parallel and edit phases, so it is the serial code that no timer covers. DEF digest, violation count, wire and vias are identical for both (`ibex.minimal` `6f54b150ebb8`, 11812 violations; `ibex.full` `67b531984e60`, 384105 violations) and identical at 1 and 16 threads (`ibex.minimal`). The runs were one after the other on a shared host at a 1-minute load average of 33 to 340, so wall and CPU time moved with the load by more than the steps do and only the between-round time is a comparison:

| Design | Version | Wall (s) | CPU (s) | Peak RSS (MiB) | Between rounds (s) | Load at start and end |
|---|---|---|---|---|---|---|
| `ibex.minimal` | whole-design steps | 636.6 | 1115 | 3407 | 9.0 | 344, 88 |
| `ibex.minimal` | sized by work | 585.4 | 1056 | 3437 | 8.3 | 88, 113 |
| `ibex.minimal` | whole-design steps | 427.8 | 911 | 3380 | 6.6 | 113, 77 |
| `ibex.minimal` | sized by work | 736.3 | 1176 | 3086 | 4.0 | 77, 270 |
| `ibex.full` | whole-design steps | 2589.9 | 12472 | 22406 | 49.0 | 236, 66 |
| `ibex.full` | sized by work | 3062.6 | 13452 | 21922 | 33.6 | 66, 33 |

The between-round time is lower in each of the three pairs, which at this spread of load is a direction and not a measured size.

**Decision: a queue of single nets per window, each checked on its own.** A window batch, the alternative, rips every net that owns a violation in a window at once, routes them in first-pass order and checks the window twice; in a dense window the nets met the same conflict again, most windows found no better try and kept their old metal, and the failed nets grew with the iterations. The queue [@tritonroutewxl22, Table III: 33.5 % less run time and convergence on all 20 ISPD cases against the batch scheme] gives the space to the net that needs it: the aggressor of a new violation is routed again among the metal that is there now. Evidence, `ibex.minimal` from the placed DEF of `bench corpus pnr` (sky130 density 0.7; ASAP7), our own global route with the default reserve, `route.detailed.iterations = 8`, 16 threads, the per-net queue against a window-batch repair (same commit otherwise), built from one base and run back to back on a shared host (load 3 to 28), violations by `sc-drc`. The reference column is OpenROAD's own count per iteration, measured before the reserve: on our guides of that time for sky130, from its own global route for ASAP7 (it stops at iteration 4 with none); it was not measured again on the guides of the reserve. CPU is the sum over the iteration's colours:

sky130:

| Iteration | Window batch | Queue | Reference | Repair wall batch (s) | Repair wall queue (s) | CPU batch (s) | CPU queue (s) |
|---|---|---|---|---|---|---|---|
| 0 (first pass) | 63618 | 63618 | 28733 | | | | |
| 1 | 57984 | 42156 | 22546 | 7 | 24 | 53 | 137 |
| 2 | 54463 | 34677 | 21001 | 9 | 27 | 55 | 118 |
| 3 | 53048 | 31026 | 17116 | 10 | 17 | 59 | 97 |
| 4 | 49951 | 25884 | 14681 | 79 | 106 | 276 | 314 |
| 5 | 47741 | 22812 | 13653 | 86 | 96 | 292 | 262 |
| 6 | 46639 | 21042 | 12849 | 89 | 92 | 321 | 260 |
| 7 | 45787 | 19783 | 12534 | 113 | 84 | 345 | 229 |
| 8 | 44889 | 18952 | 11647 | 126 | 80 | 384 | 251 |

ASAP7:

| Iteration | Window batch | Queue | Reference | Repair wall batch (s) | Repair wall queue (s) | CPU batch (s) | CPU queue (s) |
|---|---|---|---|---|---|---|---|
| 0 (first pass) | 29601 | 29601 | 7709 | | | | |
| 1 | 19935 | 14550 | 1352 | 12 | 25 | 169 | 196 |
| 2 | 16692 | 10977 | 971 | 13 | 19 | 186 | 146 |
| 3 | 14691 | 9385 | 79 | 14 | 15 | 199 | 130 |
| 4 | 13226 | 8493 | 0 | 45 | 47 | 442 | 335 |
| 5 | 12329 | 7971 |  | 50 | 47 | 479 | 332 |
| 6 | 11804 | 7607 |  | 51 | 42 | 464 | 300 |
| 7 | 11456 | 7360 |  | 58 | 46 | 520 | 318 |
| 8 | 11112 | 7147 |  | 68 | 42 | 591 | 333 |

After 8 iterations sky130 is 70 % below the first pass (the window batch: 29 %) and 1.6 times the reference, 1.8 times at iteration 3; ASAP7 is 7147, the window batch 11112, the reference 0. Of the 7147 on ASAP7, about 6900 are keep-out, corner, end-of-line and cut-class violations, which the search only prices as spacing marks (see the line-end decision below); shorts and spacing are 231. Over the 8 iterations the repair takes 526 s wall and 1667 s CPU on sky130 (window batch 519 s and 1785 s) and 283 s and 2090 s on ASAP7 (310 s and 3049 s). The queue costs more CPU than the window batch in the early iterations (137, 118, 97 and 314 s against 53, 55, 59 and 276 s in iterations 1 to 4 of sky130; 196 s against 169 s in the first of ASAP7) and less from the fifth on. Peak memory of the whole run is 4.3 GB on sky130 (window batch 4.2 GB) and 5.7 GB on ASAP7 (4.7 GB); no net opens (`RTE0023` does not occur). The DEF is byte-identical at 1 and 16 threads (3 iterations, both kits).

Two measurements decided the cost of a check. A check of the region around the new metal costs the pair and edge queries of every layer, 90 % of the run time of the repair: the check runs on the layers of the changed shapes and their cut layers only (`Engine::check_layers`) and in cells of twice the halo of each layer, which cut the CPU of the first repair iteration to a third on sky130 and to a fifteenth on ASAP7. The index of the window engine gets one item per edit that every query reads, so the engine builds it again once the added items are an eighth of the built ones. The window counts its violations from a list it keeps (the ones owned inside it), so a reroute costs one check, not two.

**Decision: line-end and corner marks on by default.** Evidence, `ibex.minimal` ASAP7, first pass by `sc-drc`: 49976 violations without them (24075 end-of-line keep-out, 12636 corner spacing, 6478 `LEF58` end of line), 39979 with them (18831, 9695, 3417), at 5 % more wire and 15 % more vias. Revisit when: the first pass sees the keep-out exactly.

**Measured: the price of line ends by side, exact in the state.** `ibex.minimal` ASAP7 from the placed DEF, 16 threads on a shared host (load average 20 to 220 while running), violations by the reference checker, against the commit before this change (main), back to back:

| ASAP7 | main it 0 | this it 0 | main it 8 | this it 8 |
| --- | --- | --- | --- | --- |
| violations | 30029 | 22066 | 7232 | 6138 |
| end-of-line keep-out | 14168 | 10356 | 2851 | 2794 |
| corner spacing | 7422 | 4912 | 3005 | 2151 |
| `LEF58` end of line | 2746 | 2555 | 882 | 878 |
| metal spacing | 3025 | 2074 | 203 | 136 |
| short | 402 | 373 | 46 | 47 |
| wire (um) | 102825 | 102428 | 104570 | 103958 |
| vias | 241310 | 229541 | 248582 | 231595 |
| wall (s), CPU (s) | 34.5, 87.8 | 40.9, 223.3 | 768.6, 3141 | 635.8, 4060 |
| peak RSS (MiB) | 1390 | 2042 | 5016 | 6077 |
| opens | 0 | 0 | 0 | 0 |

At iteration 0 on one thread: wall 78.3 s and CPU 68.9 s on main, 155.4 s and 132.8 s here (RSS 1076 and 1050 MiB). The DEF is identical at 1 and 16 threads at iteration 0 (digest `38330f2a47e0`). The cost is the states: a layer with end rules holds 5 times the states, which is the CPU and the memory above. sky130 has no end rules: the DEF digest is the same as main at iteration 0 (`983ce8a8be39`) and at iteration 8 (`5c5526faffff`), and its run time and memory are within the load noise of main (iteration 8: 1134 s and 4960 MiB on main, 1328 s and 5224 MiB here at a load average of 67 and 39).

**Measured against the reference.** `cargo xtask bench route-detailed --reference-full` runs the reference (`detailed_route`, commit `6556255d`) from its own global route and ours from the same placed DEF, back to back, and checks both final DEFs with the reference checker (summed over 8 by 8 tiles). The reference needs 4 to 30 minutes per iteration on sky130 (56187, 51700, 49198, 39653, 35817, 34265 violations by its own count after iterations 0 to 5 from its own global route) and reaches 3130 after 8 iterations; on ASAP7 it counts 7709, 1352, 971, 79 and 0 after iterations 0 to 4, and its checker finds 116 on the final DEF. On our guides it takes sky130 `ibex.minimal` from 28733 to 11647 in 8 iterations. Our final DEFs after 8 iterations have 20991 violations by the reference checker on sky130 (18952 by `sc-drc`) and 7331 on ASAP7 (7147 by `sc-drc`). The reference counts its own vias and ours count the access vias.

The target, zero violations by the reference checker with wire and vias within 2 % of the reference and no more time, is not met. What is missing on sky130: a first pass that leaves fewer violations (2.2 times the reference's first iteration measured before the reserve, 63618 against 28733), which the later iterations only narrow; on ASAP7 the line-end, corner and keep-out rules exactly in the search rather than as spacing marks.

The windows, levels, the queue and the best-state restore are engineering choices; their defaults (`iterations` 16, `patience` 3, `stall_fraction` 0.05, `repair_margin` 1, `stuck` 3, the markers and growths) are our own and measured here; `inner` 4 is the published `maxIter`. Revisit when: a design repairs to zero, which sets a run-time budget per iteration.

## The rule checker (sc-drc)

The router asks [`sc-drc`](/design/routing/rule-checker/) for rule values during the search and for violations of a region after each pass; there is no second implementation of a rule. It also runs alone, as `route.check`, and its page has its rules, windows and gate.

**Decision: `sc-drc` is its own crate, with queries as well as checks.** Evidence: the checker serves `route.check`, extraction tests and ECO without the router, and a single rule implementation cannot drift from the router's view. Revisit when: the crate boundary costs more than it gives.

Rules that only the sign-off deck of a PDK has (rules not expressible in LEF) are checked by the external tool only. The list is kept here with the deck version when the deck is pinned.

## sky130

Pins of the sky130 high-density cells sit on `li1`; access is by `mcon` vias to `met1`. `li1` serves pin access only, not routing between cells, unless `route.layers.min` says otherwise. Routing uses `met1` to `met5`.

**Decision: `li1` for pin access only.** Evidence: it matches how the cells are drawn. The technology LEF has 6 routing layers, width-based spacing tables per layer, area rules, cut spacing and enclosure pairs, and no end-of-line or minimum-step rule; the ISPD 2018 and 2019 LEFs add those [@ispd18dr; @ispd19dr]. Revisit when: routing on `li1` gives a measured gain in wirelength or violations on the pinned designs.

## Repair

- **Antenna.** Checked by the LEF antenna model (cumulative area ratio per layer, piecewise tables for diffusion) [@lefdef58]. Repair first by layer hopping in the router (jump to a higher layer near the gate), then by diode insertion at the gate with an ECO legalisation step.
- **ECO routing.** Reroute only nets whose pins moved or whose net changed. Their old shapes are removed, the windows around them rerouted, other nets fixed unless a violation forces a rip-up.
- **Redundant vias.** After detailed routing, single-cut vias are replaced by double-cut vias where the rules allow, for yield and via resistance. The published basis is cited when the work starts.
- **Filler cells** follow routing in a flow; they are a placement-side command.

## Budgets (targets)

Pin access works per unique instance, per neighbour key and per cluster, about linear in instances. Track assignment is O(segments log segments) per panel. Detailed routing on design S at 16 threads targets under 4 hours to zero violations from our checker, on a design whose global route has zero overflow. A later budget measurement sets the gate.
