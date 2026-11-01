---
title: Detailed routing
description: Pin access, track assignment, the sparse graph, windows, the rule checker and repair.
---

## Decision

Detailed routing follows TritonRoute [@tritonroute21] with pin access from the pin access oracle [@pao20] and a sparse track grid with off-track access points as in Dr. CU [@drcu20]. Negotiation uses a rule-type cost with history. Nothing of it is built yet; this page is the design the code follows.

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

Following PAO [@pao20]:

1. **Unique instances.** Instances with the same master, orientation and offset against the track grids share one analysis.
2. **Access points per pin.** Candidate coordinates on the pin's layer from on-track, half-track, shape-centre and enclosed-boundary positions, in that order of preference. A point is kept if a via (default vias of the layer pair, then generated vias) or a planar exit fits with no rule violation against the cell's own shapes. Off-track points are allowed and the router adds them as extra grid nodes.
3. **Pattern selection.** For a cluster of abutting instances in a row, one access point per pin is chosen by DP over the row, so that neighbouring vias do not conflict.
4. **Reports.** A pin with no access point is an error naming the pin, master and layer. A pin with points only from a lower preference class is a note.

Results are cached per unique instance in memory and, keyed by the library body digest plus the track grids, on disk. The cache is not part of a checkpoint. Cost: O(pins of unique instances), under 64 bytes per access point, target under 1 minute on design S.

**Decision: PAO pin access.** Evidence: [@pao20] reports it for the same rule sets as ISPD 2018 and 2019. Dense advanced cells are harder than sky130; the full pattern DP may be needed early for them. Revisit when: a pin of a pinned master has no access point under the external checker.

## Track assignment

Panel by panel (one GCell row on a horizontal layer, one column on a vertical layer), each global segment gets a track by a greedy that orders segments by criticality, then length, and picks the cheapest track (overlap with other segments, distance to pins, blockages) [@ta02]. Panels are independent: they run in parallel and commit in panel order. The assignment is iterated: overlapping segments are ripped up and reassigned with an overlap cost that rises each iteration (negotiation as in [@pathfinder95]), until no overlap remains or `route.ta.iterations` is reached. The result is a starting solution; detailed routing may change everything.

**Decision: iterated track assignment with a rising overlap cost.** Evidence: [@ta02] gives the panel greedy; the negotiation is the PathFinder machinery of global routing. The rule weights and the rise are schedules, not constants, so a rising penalty can be compared with a fixed one. Revisit when: the schedule comparison on violations favours a fixed penalty.

## The detailed router

- **Graph.** Per window, a sparse 3D grid of track crossings on each layer plus the access points [@drcu20]. Wrong-way edges exist with a high cost. Guides bound the search: nodes outside a net's guides cost `route.dr.outside_guide` extra (soft), and the search never leaves the window.
- **Search.** The same A* bucket-queue maze as global routing, on the window graph, with costs for wire length, vias, wrong-way, outside-guide and DRC markers.
- **DRC cost.** A node or edge near a shape of another net costs the sum over the rule types it would break, each with a weight, plus a history per node (TritonRoute's marker cost and history [@tritonroute21], negotiation as PathFinder [@pathfinder95]). History only accumulates in PathFinder; a decay is our own choice, off by default, with a measured schedule. Rule weights are schedules (a start and an end value ramped over the iterations). Minimum area is captured in the path search [@drcu19]: a path segment shorter than the area rule allows gets a patch or extension in the search itself.
- **Window and iteration.** Windows of `route.dr.window` GCells on a side, shifted by `route.dr.shift` GCells in x and y each iteration [@tritonroute21], so a violation at a window edge lands inside a window in the next one. Both values are measured on the pinned designs.
- **Rip-up and reroute.** Iteration 0 routes all nets. Later iterations rip up only the part inside the window of nets with a violation there. A violation that survives `route.dr.stuck` iterations escalates: a wider window, then rip-up of the cheapest neighbouring net that would clear it. Clusters of violations get a dedicated window centred on them. Escalated and cluster windows are not on the colour grid; they run in a separate phase after the coloured windows, packed greedily into independent sets of non-interacting windows by the gap rule below, each set routed in parallel and committed in key order.
- **Stop.** Zero violations, `route.dr.iterations` reached, or no improvement for `route.dr.patience` iterations. The best state is restored.

The stuck-violation escalation, the hotspot windows and the best-state restore are engineering choices with no published source. Their defaults are measured and recorded here, not taken from unpublished sources.

## Windows and parallelism

An iteration's windows are an explicit list of rectangles. Two windows conflict when their halos come closer than the gap rule. The conflict graph is coloured greedily in key order (lower-left GCell, then size). The regular 2 by 2 checkerboard of a shifted grid is one generator of that list. Non-uniform windows cut along congestion, hotspot windows and a final pass over the remaining violations with large windows are other generators. All share one scheduler and one commit order.

A window routes its interior and may write shapes up to `overhang` past its edge (via enclosure, minimum-area patches, end extensions); it reads shapes up to `halo` past its edge. Two windows of one colour are one window apart, so the gap between them is a window width `w`. The condition is `w >= 2 * overhang + halo + s_max` with `halo >= overhang + s_max`, where `s_max` is the largest spacing or cut-spacing rule. It is checked at start with a coded error naming the rule. A net's shapes outside the window are fixed for that window; rip-up never removes them.

One colour at a time, its windows route in parallel (`try_map`), each on a private copy of its window's shapes, and results commit in window index order. The result is deterministic at any thread count. Distributed workers reuse the same window jobs through worker processes.

**Decision: explicit window list with conflict colouring.** Evidence: the checkerboard of [@tritonroute21] is one generator; an explicit list keeps hotspot and flat final windows possible with the same determinism. Revisit when: the window strategy comparison on ISPD 2018 and 2019 violations and runtime favours one generator.

## The rule checker (sc-drc)

Rules, in this order, each a separate check with its own diagnostic code:

1. Shorts (different nets overlap on a layer or through a cut) and opens (net shapes not connected, by union-find).
2. Minimum width.
3. Spacing from the width and parallel-run-length table, and plain spacing.
4. Cut spacing and via enclosure.
5. Minimum area and minimum enclosed area.
6. End-of-line spacing (ISPD 2018 and 2019 [@ispd18dr; @ispd19dr]).
7. Minimum step (ISPD 2018 and 2019).
8. Off manufacturing grid, and off track for wires the router claims are on track.
9. Antenna, in the repair stage.

Geometry is Manhattan rectangles. A LEF polygon is an error until the polygon reader lands; then polygons are split into rectangles at read time. Shapes per layer are merged per net by a scanline into maximal rectangles for the width, area and step checks. Region queries use a uniform bin grid per layer per window (windows are small and rebuilt often) and a static R*-tree [@rstar90] (crate `rstar`, bulk-loaded in a fixed input order) for pins, obstructions and special wiring over the whole design.

The checker has two uses with one code path: incremental inside the router (shapes in the window) and full in `route.check` (windows in parallel, each violation reported once by the window that owns its lower-left corner). `route.check` is a self-check; the verdict comes from external tools.

**Rule queries.** Besides checks, `sc-drc` answers the queries the router needs during the search: the required spacing for a width and parallel run length, end-of-line spacing, and cut spacing and enclosure for a via. The router never copies rule logic; both use the same tables.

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

Pin access is O(pins of unique instances). Track assignment is O(segments log segments) per panel. Detailed routing on design S at 16 threads targets under 4 hours to zero violations from our checker, on a design whose global route has zero overflow. A later budget measurement sets the gate.
