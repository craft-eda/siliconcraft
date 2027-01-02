---
title: sc-route
description: The routing estimate and the global router, Steiner trees routed as 3D patterns with layers on the GCell grid, then rip-up and reroute by maze.
---

Layer 3. It may use any crate of a lower layer.

`sc-route` owns the routing engine. It holds:

- the router's view of the GCell grid and capacity of `sc-grid`, the legs of a route and the demand per edge and layer,
- the `CostModel` trait with integer lookup tables, the logistic cost of the estimate and the negotiated cost of rip-up and reroute,
- the `TopologySource` trait and the Steiner trees of `sc-steiner`,
- the `LayerAssign` trait and the pattern dynamic program (L and Z shapes, layers, via stacks),
- the 3D maze search of one net with an integer bucket queue,
- the `PlacedView` and `GlobalRouter` traits and `PatternRouter`: the estimate with its rip-up pass and exact incremental replay, and the `full` mode, rip-up and reroute by maze under negotiated congestion with the best state kept,
- pin access analysis (`access`): unique instances, access points per pin, conflict graphs, access patterns and the choice per cluster by a dynamic program or incremental SAT, behind the `AccessRules` trait, answered by `sc-drc`, and the stored `AccessData`,
- the search kernel over a graph trait (`search.rs`) and detailed routing (`detailed/`: the guide of a net, the clip graph, the search of a clip, row 0, the repair and its ECO start),
- the knobs `route.estimate.*`, `route.global.*`, `route.maze.*`, `route.pin_access.*` and `route.detailed.*` and the codes (prefix `RTE`).

It depends on `craft-api`, `craft-core`, `craft-db` (the track patterns), `sc-drc`, `sc-grid`, `craft-kernel`, `craft-sat` and `sc-steiner`, not on the timer or the placement crate. The commands `route.estimate`, `route.global` and `io.write_guides` in `sc-app` read the design through `PlacedView`; `route.pin_access` fills `AccessInput`; `sc-app` stores the global route as the `groute` extension.

Design pages: [Routing estimate](/design/routing/estimate/), [Global routing](/design/routing/global-routing/).
