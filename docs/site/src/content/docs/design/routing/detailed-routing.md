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

- **Graph.** One graph per window, shared by its nets [@drcu20, pp. 5-6]. Per layer the kept tracks cross the kept tracks of the two neighbouring layers and the window edges. A track is kept when a guide (with `route.detailed.margin`) lies in its `GCell` row or column on that layer or on one within two layers, or a terminal needs it, so memory follows the tracks in use and a node is a dense index local to the window: 16 bytes of marks per node, 16 of search state per state. A point of a terminal that is no crossing is an extra node with its own edges: along its line, by a wrong-way stub to the nearest lines if it is off-track, by a via to a line above or below. Dr. CU builds such a graph per net from its guide; a window graph is built once and read by all its nets. Dr. CU's wrong-way edges away from pins [@drcu20, p. 6] and its long edges are left out.
- **Search.** The kernel is `sc_route::search`, generic over the trait `SearchGraph` (nodes, edges, heuristic, stops), A* on integer costs with a bucket queue and ties by node index, tested against an independent Bellman-Ford. The maze of global routing runs on it too, on a graph of `GCell`s, with its results unchanged.
- **State layout.** The kernel keeps one 16-byte record per state: the cost (`u64`), the parent (`u32`) and the number of the search that last saw it, with the closed flag in the top bit. A relaxed neighbour touches one cache line. The number wraps after 2^31 searches by clearing the records (a test seeds stale records of the same number and checks the route and parents after the wrap). `SearchGraph::edges` hands the heuristic of each neighbour with the edge: the graph knows the line and coordinate it names, and the part of the heuristic that belongs to the line and the layer is computed once per pop; a debug build checks each handed value against `heuristic`. A state is decoded without a division instruction: the quotients by the states per node and by the coordinates per line are the high half of a product with a reciprocal rounded up to 64 bits [@lemire19], exact for every `u32` (tested up to `u32::MAX` and for large divisors); a zero divisor panics. The state numbering, the push order and the ties do not depend on the layout, and the DEF is byte-identical also with `gap_hops` and with the repair loop. The memory of the search comes from a pool: a window takes one and gives it back, so it allocates and clears nothing, and the pool is emptied when the step ends. The peak is the threads times the largest window during the step, and nothing stays after it.

  Measured on `ibex.full` sky130 (density 0.7), `route.detailed` alone from the stored global route, first pass, 16 threads, on a host at load 20 to 96, two runs each, the DEF byte-identical: instructions of the step 20.4 and 20.1 e12 with 20-byte states, 16.9 and 16.5 e12 with 16-byte records (17 % fewer; in the search symbols of `ibex.minimal` at one thread 20 % fewer, about 1280 to 1000 per pop); peak RSS 30.0 and 29.5 GB with 20-byte states, 30.2 and 30.5 GB with 16-byte records. Wall time and CPU time moved with the load of the host more than with the change (116 to 277 s), so the instruction count is the figure. The search stays limited by cache misses on the records of the neighbours, so fewer instructions bought little time.
- **Costs.** A step costs its length, again its length times `route.detailed.outside_guide` outside the guide, and `short_cost` or `spacing_cost` when a shape of another owner is that close [@drcu20, p. 6]; a via costs `via_cost` and the same prices at its site. The marks are per step and via site: empty, one owner (its own shapes are free to it) or several. They come from the maximal rectangles of `sc-drc` and its spacing queries. With `route.detailed.line_ends` the regions beyond a line end and a corner of another owner's metal (end-of-line spacing, `LEF58_SPACING` end of line and end-of-line keep-out ahead of an edge shorter than the rule's width, and the square of a convex corner spacing at each corner of a maximal rectangle) are spacing marks too, for wire steps and via pads in them and for via pads whose own end regions reach the metal; Dr. CU 2.0 handles end-of-line spacing in its maze search too, pessimistically, and corner spacing of vias by lookup tables [@drcu2-19, p. 5]. The search stays inside the box of the piece and the window.
- **Via choice.** One via per pair of layers: an `ENCLOSURE` that holds, then `DEFAULT`, then the narrowest pads across the wires. Dr. CU 2.0 chooses per via among several [@drcu2-19]; that goes with negotiation.
- **Same-net gaps.** Two shapes of one net on a layer that are apart and closer than the spacing a layer asks of one owner (`Tech::spacing` with the owners equal) are a spacing violation of the checks, even when a wire joins them: the gap is a notch of the polygon. Two via pads on neighbouring tracks of one column, and the pad at each end of a one-track wire between two vias, face each other this way. The marks above skip a net's own shapes, so the search prices them apart. A via site is marked when its pad would face metal of the same owner across a gap under the spacing and costs `gap_cost` (shapes that overlap or abut are one shape and are not marked). With `route.detailed.gap_hops` the same rule is read inside a path: the vias at the two ends of a run shorter than the pads and the spacing reach, with the wire between them not filling the gap, cost `gap_cost` per layer in violation. That price depends on the path, so a node keeps two more states (after a short run from a via, and at the end of a via), the search reads the best path found to a node, and a path may not step back on its line or return by a via. The rule values come from `sc-drc` queries, none are fixed here. The price is the conflict cost of Dr. CU, which charges a wire step or via site that comes closer than the spacing to another owner's metal [@drcu20, p. 6]; its spacing rule skips shapes of one net, so it never prices a net's own, and the checks used here count them.
- **Minimum area.** Dr. CU searches over paths with a lower and an upper cost [@drcu20, pp. 6-7]. Here the same choice is an index on the node: up to seven states per node of a layer with an area rule, the wire length since the last via. Leaving by a via from a short state costs the missing wire, or `min_area_cost` when the track has no room. It is a shortest path on a larger graph, so the kernel needs nothing for it. A path may step along a line and back for that wire when the price without room is higher, so a wire spans all the points of its run and every node of a path has metal. After a window the exact area of each polygon is read (`sc_drc::poly`) and what the states rounded grows a wire end.
- **Order.** In a window the pieces that only pass through first, then by half perimeter, small first [@drcu20, p. 9].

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
- **Windows.** Squares of `repair_window` `GCell`s (7 [@tritonroute21]) on a grid whose offset moves by about half a side each iteration through every value, so a violation at a window edge lies inside a window later. A window holds the violations whose centre lies in it. A violation seen in `stuck` iterations in a row escalates its window: half a side more on every side, and the nets with metal next to a violation ripped too. Ripping every net of a window, the mode of TritonRoute's first iterations, gave no window a better try on `ibex.minimal` ASAP7 (iterations 7 and 8 below: about 108000 nets ripped, all of them kept) at many times the work, so it is not used. Windows are coloured as in the first pass, greedily, overlapping ones apart.
- **Rip-up.** A ripped net keeps its metal outside the window. Its terminals are the points where kept metal or a pin meets the metal it loses; terminals already joined by the kept metal form one terminal of several points, so a window adds no loop. A net is ripped in one window of a colour (a window where it owns a violation first, then the first from a start window that moves with the iteration, so no net is kept from a window for good): the join of its terminals through kept metal outside a window holds only if no other window of the colour rips that metal, and two windows that each leave the join to the other open the net (seen on `ibex.minimal` with a reserve of 0.7 on the global capacity). The graph is that of the first pass over the guide tracks of the ripped nets; each search stays in the box of its terminals grown by `repair_margin` `GCell`s.
- **Prices.** Those of the first pass, with `short_cost` and `spacing_cost` growing by `growth_short` and `growth_spacing` per iteration. Each violation is a marker on its rectangle with the price of its rule group (short, spacing, line end and corner, one shape; `marker_*` growing by `growth_*`) plus its history, `history_step` per iteration it was there; it never decays. A step or via site pays the largest marker over it, not their sum: summed markers make a crowd of violations dearer than a short, and the routes then fled into shorts (window (28, 28) of `ibex.minimal` sky130 below: 11101 violations after one try with summed markers, 9334 with the largest, 7101 with none).
- **Queue.** A window works through a queue of its ripped nets one at a time, as the clips of TritonRoute-WXL [@tritonroutewxl22, Alg. 11 and 12]. The queue starts with the nets ordered by the distance of their metal to the nearest violation [@tritonroute21, Sec. V-C], then in the order of the first pass. A net taken from the queue is ripped up and routed again among the current metal of the other nets of the window (their old metal until they are routed), and only the region around its old and new metal is checked, by one engine of the shapes around the window that stays for the window and is edited in place. The new metal stays when that region has no more violations than before, otherwise the old metal goes back. The other owners of the violations at the new metal, the aggressors, go to the end of the queue, and so does the net itself when it owns one; those violations are more markers for the later searches of the window. A net is routed again at most `inner` times (4 [@tritonroute21]). The window keeps its result when it owns fewer violations than before, else its old metal. A net whose search fails keeps its old metal.
- **Stop.** No violation left, `iterations` done, `patience` iterations without fewer violations than the best state, or the fewest fell by less than `stall_fraction` of themselves over the last `patience` iterations (`stalled` of global routing). The best state is restored.

**Parallel work.** Per colour: the plans per window in parallel, one edit per window in window order, the routes per window in parallel with the costly windows (by terminals) started first, one edit per window in order; the check per region in parallel. A window reads the engine as its colour began, so the result is the same at any thread count (`the_repair_is_the_same_at_any_thread_count`). Inside a window the queue is serial: each net is routed among the results of the nets before it, which is the method; the windows of a colour are the parallel units and their cost differs, so the largest ones start first. Serial: the windows and colours (in the windows), the queue of a window, the index items of the edits (in the shapes changed) and the copy of the best state when an iteration improves (in the routes). Peak memory beyond the first pass: the engine with the routes, one copy of the routes, the history, and per running window its graph, two copies of its marks, the search memory and the engine of the shapes around it with the metal of its nets.

**Decision: violation-driven windows with tries that keep their best.** Evidence, `ibex.minimal` sky130 from the stored global route, 12 threads on a shared host, violations by `sc-drc`:

| Variant | After the first pass | After iteration 1 | Repair wall time per iteration |
|---|---|---|---|
| One try, every window keeps its result | 124128 | 239176 | not timed |
| One try, no marker, no history | 124128 | 164954 | not timed |
| Window keeps its best of three tries, each routing every net | 124128 | 123054 | not timed |
| Tries route only the nets of their violations, eight tries | 124128 | 117742 | 107 s |
| The same, two tries, `repair_margin` 1 | 124128 | 122368 | 24 s |

A reroute of a window with the prices of the first pass makes it worse wherever it is dense: the nets keep their order, the boundary points stay, and the cheapest path is a short again. Keeping the best try makes every iteration a gain, and routing only the nets of the violations again is what lets a try improve. Raising the short price helps neither the first pass (`short_cost` 64: 124128; 256: 144884; 1024: 164284, more wire and vias) nor the repair much: the search does not see a large part of what it breaks, and a dearer short moves nets into places that are worse.

**Decision: line-end and corner marks on by default.** Evidence, `ibex.minimal` ASAP7, first pass by `sc-drc`: 49976 violations without them (24075 end-of-line keep-out, 12636 corner spacing, 6478 `LEF58` end of line), 39979 with them (18831, 9695, 3417), at 5 % more wire and 15 % more vias. Revisit when: the first pass sees the keep-out exactly.

**Measured against the reference.** `cargo xtask bench route-detailed --reference-full`: the placed DEF of `bench corpus pnr`, our flow from its own global route, the reference (`detailed_route` to its end, commit `6556255d`) from its own, back to back at 16 threads; violations by our checker per iteration, and of both final DEFs by the reference checker. Per iteration on `ibex.minimal` sky130 (default knobs; the repair stopped on the stall test):

| Iteration | Violations | Short | Metal spacing | Cut short | Cut spacing | Minimum area | Wire (um) | Vias | Windows | Kept |
|---|---|---|---|---|---|---|---|---|---|---|
| 0 (first pass) | 124128 | 62702 | 58423 | 2529 | 459 | 15 | 709490 | 171083 | | |
| 1 | 122166 | 61217 | 58038 | 2395 | 472 | 44 | 715426 | 173669 | 83 | 47 |
| 2 | 120812 | 60680 | 57232 | 2379 | 473 | 48 | 720114 | 175349 | 91 | 57 |
| 3 | 119815 | 60428 | 56479 | 2375 | 476 | 57 | 723546 | 176793 | 85 | 56 |

Vias are those of the routes, the access vias left out; wire is centre lines. Kept counts the windows that kept their old metal.

On `ibex.minimal` ASAP7 (stopped on the stall test):

| Iteration | Violations | Keep-out | Corner | `LEF58` end of line | Cut class spacing | Metal spacing | Minimum area | Short | Wire (um) | Vias | Windows | Kept |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 0 (first pass) | 39979 | 18831 | 9695 | 3417 | 2705 | 4562 | 191 | 562 | 86305 | 178317 | | |
| 1 | 29037 | 13147 | 8162 | 2510 | 2019 | 2734 | 260 | 196 | 86897 | 179923 | 212 | 15 |
| 2 | 25926 | 11264 | 7657 | 2205 | 1921 | 2449 | 253 | 168 | 87489 | 183377 | 216 | 74 |
| 3 | 24188 | 10295 | 7355 | 2091 | 1860 | 2145 | 277 | 157 | 88039 | 187072 | 208 | 95 |
| 4 | 21482 | 8787 | 6992 | 1829 | 1859 | 1745 | 212 | 57 | 88612 | 192159 | 211 | 109 |
| 5 | 20361 | 8034 | 6909 | 1713 | 1930 | 1531 | 202 | 41 | 89341 | 197098 | 207 | 127 |
| 6 | 19419 | 7431 | 6723 | 1607 | 2009 | 1420 | 190 | 38 | 90179 | 200874 | 209 | 145 |
| 7 | 19012 | 7227 | 6649 | 1566 | 1998 | 1346 | 191 | 34 | 90596 | 202754 | 211 | 161 |
| 8 | 18837 | 7077 | 6617 | 1539 | 2040 | 1334 | 196 | 33 | 91110 | 204767 | 209 | 173 |
| 9 | 18684 | 7023 | 6540 | 1534 | 2065 | 1294 | 194 | 33 | 91712 | 206395 | 214 | 180 |

Windows above level 0 start at iteration 4 (about 200 per iteration).

The whole runs on the reference checker (summed over 8 by 8 tiles; our time is the `route.detailed` step, pin access and checks included):

| Design | Tool | Violations | Wire (um) | Vias | Time | CPU | Peak | Load |
|---|---|---|---|---|---|---|---|---|
| `ibex.minimal` sky130 | `route.detailed` | 123931 | 716767 | 228684 | 84 s | 505 s | 3751 MB | 17 to 31 |
| | reference, after iteration 4 | 35817 | 641063 | 149790 | stopped at 7200 s in iteration 6 | 24488 s | 3165 MB | 18 to 40 |
| `ibex.minimal` ASAP7 | `route.detailed` | 19122 | 90883 | 255693 | 1145 s | 6879 s | 5471 MB | 13 to 40 |
| | reference | 174 | 77258 | 203948 | 659 s | 3170 s | 4067 MB | 27 to 40 |

The reference counts its own vias and ours count the access vias. The reference ran its iterations at 4 to 30 minutes each on the shared host (56187, 51700, 49198, 39653, 35817, 34265 violations by its own count after iterations 0 to 5) and the bound of the bench stopped it in iteration 6; the row gives its last report of wire and vias. On ASAP7 it counts 8900, 1172, 955, 58, 6, 5, 5 and 0 after iterations 0 to 7; the 174 of its checker over tiles are markers at the tile edges. Our first pass there has 40436 by the reference checker. Our run on ASAP7 spends 1079 s in the repair at a parallel efficiency of 0.42 with 21 % of the time one thread busy; on sky130 54 s, 0.46 and 13 %, and 10 s of each are the serial index items of the edits. The DEF is byte-identical at 1 and 16 threads: `ibex.minimal` sky130 with the default knobs (84 s and 495 s), `serial_link.default` ASAP7 with two iterations (42 s and 294 s; 22868 violations by our checker after the first pass, 13238 after two iterations).

The target, zero violations by the reference checker with wire and vias within 2 % of the reference and no more time, is not met: on sky130 the repair takes 3 % off a first pass that leaves 2.4 times the violations of the first iteration of the reference, and on ASAP7 it halves them but stays at 19122 after 1145 s. What is missing: a first pass the repair can work from (the search does not see a large part of what it breaks, so a dearer short does not cut shorts), line-end and keep-out rules exactly in the search rather than as spacing marks, fewer and cheaper tries per window, and an edit with parallel index items.

The windows, levels, tries and the best-state restore are engineering choices; their defaults (`iterations` 16, `patience` 3, `stall_fraction` 0.05, `inner` 4, `repair_margin` 1, `stuck` 3, the markers and growths) are our own and measured here. Revisit when: a design repairs to zero, which sets a run-time budget per iteration.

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
