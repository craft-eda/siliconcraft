---
title: Routing extension points
description: The interfaces that keep other published strategies possible, and the experiments that compare them.
---

## Decision

No routing decision may make another published strategy hard to adopt or to compare by experiment. Each point below is an interface added from the start: its cost is small now and large later. The table is the record of what each interface keeps open, the experiment that compares the alternatives, and what would change the default. The routing estimate and the global router are built with these interfaces as traits in `sc-route`: E1 (`sc_grid::TileGrid` with `coarsen`, `CapacityMap::coarsen`, the index alias `GIdx`), E2 (`LayerAssign`, implemented by the pattern dynamic program; the criticality provider is not built), E3 (`CostModel` with integer tables, `max_step` and `max_unit`, implemented by the logistic cost of the estimate and the negotiated cost of rip-up and reroute), E5 (`GlobalRouter::reroute(view, dirty, mode)`; `full` runs rip-up and reroute by maze after the exact estimate replay), E9 (the batch scheduler of disjoint boxes, shared by the estimate and the maze; not yet behind a trait), E13 (`TopologySource`, the trees of `sc-steiner`) and E15 (`PlacedView`, implemented in `sc-app` over the placement model). The guides are written from the stored route directly; E6 (`GuideSource` with an override) is not built. E4 (the window list of `route.detailed`, one generator: a k-d split by cost) and E7 (`sc-drc` queries) are built for the first pass. The other interfaces are the design the code follows. The comparisons of the table have not been run.

```mermaid
flowchart TD
  grid["E1 Grid type"] --> gr["Global router"]
  la["E2 LayerAssign"] --> gr
  cost["E3 CostModel"] --> gr
  sch["E9 Scheduler"] --> gr
  api["E5 reroute API"] --> gr
  gr --> gs["E6 GuideSource"]
  gs --> dr["Detailed router"]
  win["E4 Window list"] --> dr
  sched["E8 Schedules"] --> dr
  q["E7 Rule queries"] --> dr
  pdn["E10 PDN split"]
  sub["E11 Net subset"] --> gr
  ce["E12 CongestionEstimator"] --> gr
  ts["E13 TopologySource"] --> gr
  pv["E15 PlacedView"] --> gr
  ad["E17 AccessDemand"] --> gr
  gr --> rc["E14 RcModel"]
  rc --> nws["E16 NetWireSource groute"]
  nws --> tim["Timer"]
```

## Table

| ID | Interface | Keeps open | Comparison experiment | What would change the default |
|---|---|---|---|---|
| E1 | Grid type with per-axis coordinate arrays and `coarsen(factor)`; heuristic from prefix sums; one index type alias | Non-uniform and coarsened grids; estimate on a coarse grid; larger grids | Estimate accuracy and runtime against the coarsening factor, on ISPD 2018 and 2019 and the sky130 designs | A factor above 1 that keeps the rank correlation of the congestion map within the gate threshold at lower runtime |
| E2 | `LayerAssign` stage trait (in-pass DP, post-pass on `groute`); criticality refresh | Timing-driven incremental layer assignment [@tila15]; 2D route plus layer assignment [@cola08] | 3D DP against 2D plus layer assignment; slack-driven post-pass on and off, on ISPD 2018 guides and sky130 timing | The post-pass improves slack at no cost in overflow or violations; or the 2D form gives equal guide quality at lower cost |
| E3 | `CostModel` trait with integer lookup tables and `max_step` | PathFinder [@pathfinder95], NTHU-Route 2.0 [@nthuroute2-10] and CUGR [@cugr20] schedules; timing terms without clipping | Cost schedules compared on ISPD 2008 overflow and ISPD 2018 guide quality | A schedule that wins overflow and wirelength on the pinned designs |
| E4 | Explicit window list plus conflict-graph colouring | Shifted grid [@tritonroute21], non-uniform, hotspot and final flat windows | Window strategies compared on ISPD 2018 and 2019 violations and runtime | A generator that reaches zero violations in fewer iterations at equal runtime |
| E5 | `GlobalRouter::reroute(view, dirty, mode)` with `estimate` and `full`, exact replay in `estimate`; optional RC statistics in `Estimate` | Full incremental global routing in the optimisation loop; ECO routing; calibrated wire tables for timing | Per-net `groute` RC against calibrated tables for timing correlation with post-route extraction; size of the replay set on move traces | A calibrated table matching per-net RC within the timing gate at lower cost; a replay set too large for the incremental target |
| E6 | `GuideSource` with an optional stored override | User and hotspot guides | Guide patching variants [@cugr20] compared on detailed routing violations | A patching variant that lowers violations with no loss in wirelength |
| E7 | `sc-drc` rule queries as well as checks; pin access asks through `AccessRules`, answered by `DrcRules` | One rule implementation for the router and the checker | None; correctness | Not applicable |
| E8 | Track assignment iterated with negotiation; rule weights and history decay as schedules | Fixed against ramped penalties [@ta02; @pathfinder95] | Schedules compared on violations | A ramped schedule that reaches zero violations in fewer iterations |
| E9 | Global routing scheduler behind a trait, with the determinism contract on the trait (disjoint squares and bulk batches today [@spro22]) | Overlapping-partition parallelism | Batches against partitions on ISPD 2024 scale designs [@ispd24gr] | A partition scheme with the same bit-identical result and a faster runtime |
| E10 | PDN patterns, strategies and execution kept apart | Rings, macro connections, IR-driven grids | Strap pitch against routability and IR drop | A pitch that lowers IR drop with no routability loss |
| E11 | Net subset (`nets`) on `route.global` and `route.detailed`; clock nets read their guides and routing rules from `ctree` | Clock-first routing; other staged orders (critical nets first, buses) | Post-route clock skew with and without clock-first routing, on the sky130 designs | Clock-first routing gives no skew gain, or costs data-net routability |
| E12 | `CongestionEstimator` trait: `pattern` and `rudy` [@rudy07] | Probabilistic pattern estimates, learned congestion maps, a full router's map as one more implementation | RUDY, L only and L with Z rip-up: utilisation and overflow correlation and hotspot precision and recall against the global router | A cheaper estimator that predicts the router's overflow as well on every pinned design |
| E13 | `TopologySource` trait: FLUTE [@flute08], Prim-Dijkstra [@pd18], `given`; trees on DBU pin points | Timing-driven and delay-oriented trees, clock trees from `ctree`, imported topologies, trees on snapped points | DBU against snapped tree points; Prim-Dijkstra threshold against slack correlation; `given` against FLUTE for clock nets | Snapped trees correlate better for congestion; another tree kind wins slack correlation |
| E14 | `RcModel` trait: LEF unit RC and a per-technology table with provenance | C from extraction rules with neighbour density; per-layer, per-length-bin calibration; learned RC | LEF against the reference table per technology; per-net RC against calibrated tables, against extraction | Another source correlates better with extraction at equal cost |
| E15 | `PlacedView` trait (sc-route), implemented in sc-app for the committed design and the trial overlay | Hierarchical instance contexts without uniquify or flatten; synthetic views for scale runs | Scale run on a synthetic view against the flat view | The flat path cannot hold the state of the largest design |
| E16 | `NetWireSource` `groute` implementation in sc-app: wire-only segments with a pin-to-node map, changed-net push, fixed precedence after `ctree`, SPEF written through the active source | SPEF read as a source, extraction, learned residuals on RC | Slack correlation of `groute` against `steiner` and extraction | Not applicable |
| E17 | `AccessDemand` trait: pin counts today (`AccessData` holds the access points) | Access-point counts from pin access analysis feeding capacity | Reserve factor against correlation on sky130 and the advanced kits | Access-point counts correlate better than pin counts |
| E18 | `BlockAbstract`: obstruction per layer, port pins with access, port RC | Hardened replicated blocks, top-level estimation, virtual flat routing | Top-level estimate with abstracts against the flat estimate | Not applicable until blocks are hardened |
| E19 | Per-net route record (pattern, bend, leg layers) and an optional `groute.patterns` section | Rule P geometry on stored routes; exact pattern nets in the global router | RC geometry rules against extraction after detailed routing | GCell-centre geometry correlates better |
| E20 | Per-net demand weight in tracks | Non-default rule wires, shielding | Not applicable | Not applicable |
| E21 | Feature dump of `route.estimate`: per GCell RUDY, pin density, pattern demand, blockage; per net features | Training data for learned congestion and RC estimators | Not applicable | Not applicable |
| E22 | Pattern DP kernel trait, CPU backend only | A GPU kernel, bit-identical [@fastgr22] | GPU against CPU, bit for bit | Not applicable |

## How the points are used

- Each interface is an acceptance criterion of the work that builds the stage, not a separate task.
- An experiment records its inputs (design, library, corner, knob values) and the key numbers on the page of the stage, as the placement sweeps do. When an alternative wins, the default changes and the page is rewritten in place.
- The determinism contract holds for every implementation of a point: the same result at any thread count.
