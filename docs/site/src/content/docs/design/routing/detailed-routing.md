---
title: Detailed routing
description: Pin access, track assignment, the sparse graph, windows, the rule checker and repair.
---

## Decision

Detailed routing follows TritonRoute [@tritonroute21] with pin access from the pin access oracle [@pao20] and a sparse track grid with off-track access points as in Dr. CU [@drcu20]. Negotiation uses a rule-type cost with history. The rule checker, pin access and the first routing pass (`route.detailed`) are built; track assignment, negotiation, escalation and repair are the design the code follows.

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

`route.detailed` routes every net once, on the stored global route, and stores regular wiring. It runs pin access itself and reads the layers and the grid of `route.global`. Without a stored route it stops with `RTE0022`, on a routed design with `RTE0025`, without a via between two layers with `RTE0020`, on layers that do not alternate with `RTE0021`, on a layer without tracks with `RTE0024`. Nets it leaves open are the warning `RTE0023`. There is no rip-up: `sc-drc` counts what is left and the output and `DRC0090` report it.

- **Graph.** One graph per window, shared by its nets [@drcu20, pp. 5-6]. Per layer the kept tracks cross the kept tracks of the two neighbouring layers and the window edges. A track is kept when a guide (with `route.detailed.margin`) lies in its `GCell` row or column on that layer or on one within two layers, or a terminal needs it, so memory follows the tracks in use and a node is a dense index local to the window: 16 bytes of marks per node, 20 of search state per state. A point of a terminal that is no crossing is an extra node with its own edges: along its line, by a wrong-way stub to the nearest lines if it is off-track, by a via to a line above or below. Dr. CU builds such a graph per net from its guide; a window graph is built once and read by all its nets. Dr. CU's wrong-way edges away from pins [@drcu20, p. 6] and its long edges are left out.
- **Search.** The kernel is `sc_route::search`, generic over the trait `SearchGraph` (nodes, edges, heuristic, stops), A* on integer costs with a bucket queue and ties by node index, tested against an independent Bellman-Ford. The maze of global routing runs on it too, on a graph of `GCell`s, with its results unchanged.
- **Costs.** A step costs its length, again its length times `route.detailed.outside_guide` outside the guide, and `short_cost` or `spacing_cost` when a shape of another owner is that close [@drcu20, p. 6]; a via costs `via_cost` and the same prices at its site. The marks are per step and via site: empty, one owner (its own shapes are free to it) or several. They come from the maximal rectangles of `sc-drc` and its spacing queries. The search stays inside the box of the piece and the window.
- **Via choice.** One via per pair of layers: an `ENCLOSURE` that holds, then `DEFAULT`, then the narrowest pads across the wires. Dr. CU 2.0 chooses per via among several [@drcu2-19]; that goes with negotiation.
- **Minimum area.** Dr. CU searches over paths with a lower and an upper cost [@drcu20, pp. 6-7]. Here the same choice is an index on the node: up to seven states per node of a layer with an area rule, the wire length since the last via. Leaving by a via from a short state costs the missing wire, or `min_area_cost` when the track has no room. It is a shortest path on a larger graph, so the kernel needs nothing for it. A path may step along a line and back for that wire when the price without room is higher, so a wire spans all the points of its run and every node of a path has metal. After a window the exact area of each polygon is read (`sc_drc::poly`) and what the states rounded grows a wire end.
- **Order.** In a window the pieces that only pass through first, then by half perimeter, small first [@drcu20, p. 9].

| Crate | Version, date, licence | Fit | Decision |
|---|---|---|---|
| `pathfinding` | 4.16.0, September 2026, MIT or Apache-2.0, passes `cargo-deny`, in the workspace through `sc-pins` | `astar` takes one start node and a success test with no cost of stopping; it keeps its state in a new hash map and a binary heap per call | Not used: a tree grows from many start nodes, and a pin costs its via stack to stop at. A search runs millions of times on dense indexes with buffers reset by epoch |
| `petgraph` | 0.8.3, September 2025, MIT or Apache-2.0, passes `cargo-deny`, in the lock file only through a dependency | `astar` takes one start node over a graph type with edge references; a hash map of scores per call | Not used, for the same reasons, and a window graph has implicit edges |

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

## Later iterations

These are the design the code follows; nothing of them is built.

- **DRC cost.** A node or edge near a shape of another net costs the sum over the rule types it would break, each with a weight, plus a history per node (TritonRoute's marker cost and history [@tritonroute21], negotiation as PathFinder [@pathfinder95]). History only accumulates in PathFinder; a decay is our own choice, off by default, with a measured schedule. Rule weights are schedules (a start and an end value ramped over the iterations).
- **Window and iteration.** Windows shift each iteration [@tritonroute21], so a violation at a window edge lands inside a window in the next one.
- **Rip-up and reroute.** Later iterations rip up only the part inside the window of nets with a violation there. A violation that survives `route.dr.stuck` iterations escalates: a wider window, then rip-up of the cheapest neighbouring net that would clear it. Clusters of violations get a dedicated window centred on them, in a separate phase after the coloured windows, packed greedily into independent sets by the gap rule.
- **Stop.** Zero violations, `route.dr.iterations` reached, or no improvement for `route.dr.patience` iterations. The best state is restored.

The stuck-violation escalation, the hotspot windows and the best-state restore are engineering choices with no published source. Their defaults are measured and recorded here, not taken from unpublished sources.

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
