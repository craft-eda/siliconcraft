---
title: sc-route
description: The routing estimate, Steiner trees routed as 3D patterns with layers on the GCell grid.
---

Layer 3. It may use any crate of a lower layer.

`sc-route` owns the routing engine. It holds:

- the router's view of the GCell grid and capacity of `sc-grid`, the legs of a route and the demand per GCell and layer,
- the `CostModel` trait with integer lookup tables and its logistic implementation,
- the `TopologySource` trait and the Steiner trees of `sc-steiner`,
- the `LayerAssign` trait and the pattern dynamic program (L and Z shapes, layers, via stacks),
- the `PlacedView` and `GlobalRouter` traits and `PatternRouter`, the estimate with its rip-up pass and exact incremental replay,
- the knobs `route.estimate.*` and the codes (prefix `RTE`).

It depends on `sc-api`, `sc-core`, `sc-grid`, `sc-kernel` and `sc-steiner`, not on the timer or the database. The command `route.estimate` in `sc-app` reads the design through `PlacedView`.

Design page: [Routing estimate](/design/routing/estimate/).
