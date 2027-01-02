---
title: Routing
description: Global routing, pin access, detailed routing, repair and how they are verified.
---

This group covers the routing design: the stages, the crates, the commands, the decisions behind them and the interfaces that keep other strategies possible. The tile grid and its capacity model are built ([grid and capacity](/design/routing/grid-and-capacity/), `place.congestion`), and so is the routing estimate (`route.estimate` in `sc-route`, [routing estimate](/design/routing/estimate/)); so are the maze router (`route.global`) and pin access (`route.pin_access`); track assignment and detailed routing are not. The pages state the design the code follows; the [capability matrix](/overview/capabilities/) holds the status of each part.

Routing turns a legal placement into wires and vias. It has two jobs. As an estimator it gives placement and timing a congestion map and per-net layer lengths in seconds. As a router it produces routed, rule-clean wiring that an external checker accepts.

## Stages

| Stage | Delivers |
|---|---|
| Data | Vias, via rules and routing rules in the library; via tables, segment extensions and the GCell grid table in the database; DEF wiring and guide readers and writers; tracks from `floorplan.init`; the power grid commands |
| Estimate | The GCell grid with its capacity model, Steiner topology and 3D pattern routing; `route.estimate`; the congestion map and per-net layer lengths |
| Global | Maze rip-up and reroute under negotiated congestion, batch-parallel, best-state restore, guides; `route.global` |
| Pin access | Access points per unique instance and pattern selection per cell cluster; `route.pin_access` |
| Detailed | Track assignment, clipped detailed routing, the rule checker; `route.detailed`, `route.check` |
| Repair | Antenna check and repair, ECO routing of changed nets, redundant vias |

```mermaid
flowchart TD
  lib["Library: vias and rules"] --> data["Route data in the database"]
  def["DEF wiring, guides"] --> data
  data --> est["Estimate: topology, pattern routing"]
  est -->|"congestion map"| plc["Placement"]
  est -->|"layer lengths"| tim["Timing"]
  est --> glb["Global routing: rip-up and reroute"]
  glb -->|"groute extension"| gs["Guide source"]
  pa["Pin access"] --> dr
  gs --> dr["Track assignment and detailed routing"]
  drc["sc-drc: checks and rule queries"] --> dr
  dr -->|"segments and vias"| rep["Repair: antenna, ECO, redundant vias"]
  rep --> ver["External verdicts"]
```

Placement and timing read the estimate; the detailed router reads the global route through its guides.

## Crates

| Crate | Layer | Holds |
|---|---|---|
| `sc-steiner` | L2 | The FLUTE port, Prim-Dijkstra trees and the Steiner oracle, shared by timing and routing |
| `sc-grid` | L2 | The GCell (tile) grid, the routing capacity per tile and layer from tracks and blockages, coarsened views and overflow; shared by placement and routing |
| `sc-drc` | L3 | The design-rule checks and the rule queries; usable without the router |
| `sc-route` | L3 | The routing estimate today; global routing, pin access, track assignment, detailed routing and repair join it, on the grid and capacity of `sc-grid`; depends on `sc-grid`, `sc-steiner`, `sc-drc` and `craft-sat`, not on `sc-timing` |

`sc-route` reaches the timer through a criticality provider trait that `sc-app` implements, the same way placement does. It serves the timer the other way through the timer's `NetWireSource` trait, which `sc-app` implements over the router, and it reads the design through a `PlacedView` trait that `sc-app` implements for the committed design and for the trial placement overlay.

## Commands and facts

| Command | Kind | Requires | Provides | Invalidates |
|---|---|---|---|---|
| `floorplan.tracks` | mutation | library, floorplan | tracks in the track table | global_routed, routed |
| `route.estimate` | query, cancellable | library, netlist, floorplan, placed | | |
| `route.global` | mutation | library, netlist, floorplan, placed | global_routed | |
| `route.pin_access` | query, cancellable | library, netlist, floorplan, placed | | |
| `route.detailed` | mutation, cancellable | as `route.global`, plus global_routed | routed | parasitics |
| `route.check` | query, cancellable | library, netlist, floorplan | | |
| `route.antenna` | mutation | library, netlist, floorplan | | parasitics |
| `route.diodes` | mutation | routed, legal | | routed, parasitics |
| `route.eco` | mutation | global_routed | routed | parasitics |
| `route.repair_antennas` | mutation | library, netlist, floorplan, placed (and the `groute` data of `route.global`, for the ECO) | routed | parasitics |
| `io.write_guides` | query | global_routed | | |

The power grid is a floorplan step; its commands are on the [power grid](/design/floorplan/power-grid/) page of the Floorplan group. The routers treat its special wiring as fixed obstacles.

- `route.global` provides the fact `global_routed` and stores the route in the `groute` extension; every command that moves or resizes a cell, changes a net or changes the tracks invalidates it. The fact `Routed` is not built.
- `route.detailed` without `global_routed` is a contract error. There is no implicit global route.
- A routing layer in range with no tracks is a coded error at the start of the route commands, naming the layer. Zero capacity would otherwise route nothing there without a word.
- `route.estimate` is a query. It returns the congestion map and metrics and changes nothing. A mutation commits once, so undo restores the old chunks; engines never commit per iteration.
- `route.diodes` adds instances and connections and legalises them, so the equivalence and LVS gates run after it. It leaves the affected nets to `route.eco`.
- `route.repair_antennas` runs `route.antenna`, `route.diodes` and `route.eco` in rounds until no antenna violation is left, taking back a round that does not lower the violations or leaves rule violations or open nets. The corpus flow runs it after `route.detailed` and before the fillers.

## Pages, in reading order

1. [Global routing](/design/routing/global-routing/): the grid, capacity, pattern routing, the maze, determinism, estimate mode, and guides.
2. [Routing estimate](/design/routing/estimate/): `route.estimate`, the pass structure, the exact incremental replay, RC per net and the wire sources for timing and synthesis.
3. [Detailed routing](/design/routing/detailed-routing/): pin access, track assignment, windows, the rule checker and repair.
4. [Verification](/design/routing/verification/): the external verdicts, the benchmarks and the determinism tests.
5. [Antenna check](/design/routing/antenna-check/): `route.antenna_check`, the partial net, the ratios and limits, and the differences from the reference checker.
6. [Antenna repair](/design/routing/antenna-repair/): `route.antenna`, tree cutting with jumpers, the adaptation to ratio rules, and the measurements.
7. [Post-route setup repair](/design/routing/post-route-setup-repair/): `route.repair_setup`, the rounds, the rule that keeps a round and the measurements.
8. [Extension points](/design/routing/extension-points/): the interfaces that keep other strategies possible and the experiments that compare them.

## Data model

The library gains via definitions, via rules and per-layer routing rules from the technology LEF [@lefdef58; @lefdef60]. Each rule is classified in the construct table; a rule the router does not honour is a warning at the start of a route command that names the rule and the layer.

| Table | Content |
|---|---|
| Segment table (extended) | net, layer, end points, width, plus end extensions, a kind (regular or special), a status (routed, fixed, cover) and the DEF special shape |
| Via definition table | design-level vias: DEF `VIAS` and vias generated from via rules; library vias are referenced, not copied |
| Via table | one row per via instance: net, via reference, point, kind, status |
| GCell grid table | the DEF `GCELLGRID`, read and written |

The new tables follow the rules of the existing ones: IDs in creation order, tombstones, content equality over every column, compaction that remaps them, and loaders that never allocate by a count read from a file. The per-layer segment arrays stay derived.

**Decision: connectivity is derived, not stored.** Segments and vias are a set of shapes per net. Opens, shorts and extraction derive connectivity with a union-find over shapes that touch on a layer or through a via. Evidence: storing a tree needs a writer discipline for every edit; deriving it is one pass over a net's shapes. Revisit when: a consumer needs connectivity faster than one pass per net.

**Decision: the new tables stay in checkpoint schema version 1.** The format is unstable, so new sections change the golden bytes and do not bump the version. Revisit when: the format is declared stable.

DEF wiring is read and written from these tables: `ROUTED`, `FIXED`, `COVER`, `NOSHIELD`, points with `*`, `EXT`, vias with orientation, `SHAPE`, the `VIAS` section and `GCELLGRID`. Non-Manhattan `STYLE` and `MASK` are errors. The round trip is exact for routed designs: read, write, read gives an equal design. The ISPD 2018 guide format is read and written, and the ISPD 2008 global routing input and output formats are read and written [@ispd18dr; @ispd08gr]. Each is a format reader with a construct table; contest files are inputs and outputs only, never authoritative.

## Decisions

Every decision below has its evidence and its revisit condition on the page named in the last column, or here.

| Decision | Evidence | Revisit when | Page |
|---|---|---|---|
| The estimate ships before the full global router | It gives placement and the optimisation loop a congestion map early and builds the grid, capacity model and topology that the router needs | The estimate and the router cannot share the grid | [Global routing](/design/routing/global-routing/) |
| Global routing is 3D with layer assignment by dynamic programming | CUGR [@cugr20]: layer choice drives RC, and detailed-routability-aware 3D routing gave the best guides on ISPD 2018 and 2019 | The 2D plus layer assignment comparison wins on the pinned designs | [Global routing](/design/routing/global-routing/) |
| The global route is stored as a checkpointed extension | Resume and the GUI need it; its size is bounded (about 128 bytes per net) | Recomputing costs less than storing at scale | [Global routing](/design/routing/global-routing/) |
| The estimate is pattern routing with one L and Z rip-up pass; RUDY is a second implementation of the same trait | Pattern routing gives a layer per net and a committed route from the code the router needs [@cugr20] | RUDY or a probabilistic map predicts the router's overflow as well at a fraction of the cost | [Routing estimate](/design/routing/estimate/) |
| Incremental estimates are exact: the first pass depends on capacity only, and the rip-up pass is replayed over every net on an overflowed edge | Loop decisions and gates must not depend on the order of moves | The replay set is too large for the incremental target on the pinned designs | [Routing estimate](/design/routing/estimate/) |
| Trees are built on DBU pin points, then mapped onto the grid | `steiner` and `groute` then differ only in layers and detours | Trees on snapped points correlate better for congestion | [Routing estimate](/design/routing/estimate/) |
| One RC geometry rule per route source: DBU legs for pattern routes, GCell centres plus pin stubs for stored maze routes | Pin offsets of up to half a GCell dominate the length of most nets | GCell-centre geometry correlates better with extraction | [Routing estimate](/design/routing/estimate/) |
| RC per layer through an `RcModel`; a per-technology table with provenance overrides LEF RC | LEF C has no coupling term; the reference flow uses its own per-layer values | Every kit's LEF RC equals the reference values | [Routing estimate](/design/routing/estimate/) |
| `groute` is a `NetWireSource` of the timer, wire only, with a pin-to-node map and a fixed precedence after `ctree` | One wire path in the timer for every source | The trait cannot carry per-segment RC with a pin map | [Routing estimate](/design/routing/estimate/) |
| The scale run of the estimate uses a synthetic `PlacedView` with Rent-like locality [@landman71; @donath79] | The netlist of the largest design does not fit beside the estimate on the host | The flat path cannot hold the state even without the netlist | [Routing estimate](/design/routing/estimate/) |
| Steiner code moves to `sc-steiner` | Routing must not depend on the timer; placement may need the trees | A second crate edge costs less than the move | This page |
| Via, via definition and GCell grid tables live in the database, within schema version 1 | The route data must round-trip through DEF and checkpoints | The format is declared stable | This page |
| The rule checker is its own crate, `sc-drc` | Used by `route.check`, extraction tests and ECO without the router | The two never diverge in use | [Detailed routing](/design/routing/detailed-routing/) |
| ISPD 2018 and 2019 violation counts are not compared with published counts | The contests counted violations with a tool we cannot run; we gate on zero violations from our external checker and compare wirelength and vias only | A published count from the external checker appears | [Verification](/design/routing/verification/) |
| Benchmarks: ISPD 2007 and 2008 global, ISPD 2018 and 2019 detailed, ISPD 2024 for scale, sky130 designs for a real PDK | Each set has published tables to pin or an external verdict | A set becomes unavailable | [Verification](/design/routing/verification/) |
| The GCell size comes from the DEF grid, else is measured | No published default exists for our sky130 floorplans | The measurement on the pinned sky130 design | [Global routing](/design/routing/global-routing/) |
| The power grid is a minimal generator with plan and execution apart | Rings, macros and IR-driven grids become new data, not new commands | A flow needs a pattern the executor cannot express | [Power grid](/design/floorplan/power-grid/) |
| sky130 routes `met1` to `met5`; `li1` serves pin access | The cell pins sit on `li1`; `li1` routing stays a knob | Measurement shows gain from `li1` routing | [Detailed routing](/design/routing/detailed-routing/) |
| The optimisation loop calls the router through an engine API and a trait | No command per loop iteration | The loop needs a different cut | [Global routing](/design/routing/global-routing/) |
| GPU kernels wait until the CPU gates pass; the kernel trait exists from the first stage | The CPU result is the reference; integer costs make a GPU backend bit-identical | The CPU gates pass | [Global routing](/design/routing/global-routing/) |
| The `instantgr` engine is GPU-only, with no CPU backend and no fallback | It is there to compare with the published router; a CPU copy would be a second pattern router | The engine becomes a default of a flow | [Global routing](/design/routing/global-routing/) |
| Time and memory figures are targets, not gates | They are sizes and estimates, not measurements of our code | A budget gate sets numbers from measurements | [Verification](/design/routing/verification/) |
| Verdicts come from external tools run by `cargo xtask` | Independent code from ours: the OpenROAD checkers, Magic and Netgen | A packaging problem blocks a tool | [Verification](/design/routing/verification/) |
| Parts with no published source use simple engineering choices with measured defaults | The method is published where a source exists; the rest (stuck-violation escalation, hotspot windows, best-state restore) carry no numbers from unpublished sources | A published method appears | [Detailed routing](/design/routing/detailed-routing/) |
| The global routing verdict uses the contest definitions in an `xtask` evaluator when no archived script is found | The contest page is offline and the script was not found; the definitions are published [@ispd08gr] | An archived script turns up | [Verification](/design/routing/verification/) |

## Memory budgets

Two reference designs give the sizes. Design S is a large sky130 design: 5 million instances and nets, 18 million pins, a core of about 7 mm by 7 mm, about 1.9 million GCells of 15 `met1` pitches, 6 layers and 11 million 3D edges. Design A is a large advanced design: 10 million nets, 10 layers, 4000 by 4000 GCells and 160 million 3D edges. The figures are sizes, not measurements of our code.

| Data | Bound | S | A |
|---|---|---|---|
| GCell grid | at most 16 bytes per 3D edge | 0.2 GB | 2.6 GB |
| Maze search arrays | per thread, capped at a node count times 12 bytes | 0.8 GB at 16 threads | same |
| Global routes | at most 128 bytes per net on average | 0.7 GB | 1.4 GB |
| Detailed routes in the database | about 40 bytes per segment, 20 per via | 2.8 GB | 5.6 GB |
| Static shape index | about 50 bytes per rectangle | 2.5 GB | about 5 GB |
| Derived arrays and union-find | 4 bytes per segment or via each, 8 per shape | 0.6 GB | 1.2 GB |

Peak for `route.detailed` is the snapshot, the new route columns, the static shape index and one clip per thread. The engine never builds a second full copy of the routes. That is about 7 GB beyond the netlist on design S and about 15 GB on design A; the figures assume a server.
