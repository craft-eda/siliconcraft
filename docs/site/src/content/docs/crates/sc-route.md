---
title: sc-route
description: The routing estimate and the global router, Steiner trees routed as 3D patterns with layers on the GCell grid, then rip-up and reroute by maze.
---

Layer 3. It may use any crate of a lower layer.

`sc-route` owns the routing engine. It holds:

- the router's view of the GCell grid and capacity of `sc-grid`, the legs of a route and the demand per GCell and layer,
- the `CostModel` trait with integer lookup tables, the logistic cost of the estimate and the negotiated cost of rip-up and reroute,
- the `TopologySource` trait and the Steiner trees of `sc-steiner`,
- the `LayerAssign` trait and the pattern dynamic program (L and Z shapes, layers, via stacks),
- the 3D maze search of one net with an integer bucket queue,
- the `PlacedView` and `GlobalRouter` traits and `PatternRouter`: the estimate with its rip-up pass and exact incremental replay, and the `full` mode, rip-up and reroute by maze under negotiated congestion with the best state kept,
- the knobs `route.estimate.*`, `route.global.*` and `route.maze.*` and the codes (prefix `RTE`).

It depends on `sc-api`, `sc-core`, `sc-grid`, `sc-kernel` and `sc-steiner`, not on the timer or the database. The commands `route.estimate`, `route.global` and `io.write_guides` in `sc-app` read the design through `PlacedView`; `sc-app` stores the global route as the `groute` extension.

Design pages: [Routing estimate](/design/routing/estimate/), [Global routing](/design/routing/global-routing/).
