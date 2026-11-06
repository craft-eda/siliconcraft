# sc-route

## Purpose

Layer 3, see `xtask/layers.toml`. Owns the routing engine. Today the routing estimate: the router's view of the grid and capacity of `sc-grid` with the index type `GIdx` (16 bits per axis), the legs of a route and the demand per GCell and layer (`grid.rs`); the `CostModel` trait with integer lookup tables and `LogisticCost` (`cost.rs`); the `TopologySource` trait and `SteinerTopology` over `sc-steiner` (`topology.rs`); the `LayerAssign` trait and the pattern dynamic program `PatternDp`, the route records and the cost, demand, lengths, straight runs and via count of a routed net (`pattern.rs`: `merged_legs`, `net_lengths`); `PlacedView`, the `GlobalRouter` trait and `PatternRouter` with its two passes, batches and exact incremental replay (`router.rs`); the knobs `route.estimate.*` (`knobs.rs`) and the codes (`codes.rs`). The command `route.estimate` is in `sc-app` (`route/`).

- Depends on `sc-api`, `sc-core`, `sc-grid`, `sc-kernel`, `sc-steiner` and `libm` (the cost table). No timer, no database, no placement crate: the design comes in through `PlacedView`, which `sc-app` implements.
- Codes use the prefix `RTE`, in `CODES`: `RTE0001` to `RTE0008` the estimate; later work takes more of `000x`.
- Design pages: `design/routing/estimate.md` (the estimate), `design/routing/global-routing.md`, `design/routing/extension-points.md`; crate page `crates/sc-route.md`.

## Invariants

- Every algorithm cites a publication in its doc comment and on the design page: CUGR for the GCell resource, the layer program and the logistic cost form, FastRoute for the L and Z pattern set, FLUTE and Prim-Dijkstra through `sc-steiner`. The constants of the cost (`route.estimate.via_um`, `congestion_weight`, `slope`) are our own and `proposed`.
- No second copy of the grid, the capacity or a Steiner tree: the grid is `sc_grid::TileGrid` with `CapacityMap` (coarsened by `CapacityMap::coarsen`), the trees come from `sc_steiner::steiner`.
- Costs are integers: a multiplier in 1/256 per DBU of wire from a table built once with `libm::exp`, a via cost in the same unit; sums saturate below `u64::MAX / 4` (`INF`). The program's minimum equals brute force over every pattern and layer (`the_program_finds_the_least_cost_of_every_pattern_and_layer`); ties go to the first pattern in the order local, straight, `L_HV`, `L_VH`, `Z_HVH`, `Z_VHV`, then the lowest layer.
- The demand and the lengths of a net come from its merged legs (`merged_legs`: legs on one layer and line that overlap or touch become one), so wire that two tree edges share counts once; the cost of the program does not merge. The length between GCell centres and the straight runs (`net_lengths`) are the union of the pieces per layer and line, a run split where a via of the net meets its layer inside it, the form OpenROAD's global route reports.
- Demand is a `u32` count of DBU per GCell and layer, added and taken with atomic integer operations, so its sum does not depend on order or threads. Additions that pass 32 bits mark the map (`RTE0005`); subtractions of the dirty nets run before any addition of an incremental call, so the check sees additions only.
- The first pass depends on the capacity only (no demand), in parallel over chunks of `NET_GRAIN` nets. The second pass routes the nets of `R` (first-pass route crossing an overflowed GCell and layer of `D1`) in the order (box half-perimeter, net), in batches of nets whose boxes (in blocks of `BLOCK` GCells) are disjoint from each other and from every earlier unrouted net; a batch equals one-by-one routing (`batches_route_as_one_net_at_a_time_does`). Batch formation reads no thread count; `RouterParts::window` changes how much runs at once, never the result.
- An incremental `reroute` takes the dirty nets out of `D1`, routes them again on the start costs, finds `R` again and replays the whole second pass from `D1`, so the state equals a full estimate (`incremental_reroutes_equal_a_full_estimate_after_every_move`). The trees are kept per net so that the old demand of a moved net can be taken out.
- `Mode::Full` is `RTE0006` until the maze router exists. A reroute with another net count is `RTE0008`.
- `GRD`, `STN` and `RTE` codes each mean one thing; this crate raises `RTE` only (and passes on `STN0001` from the tables).

## Recurring mistakes

- A test of the program that builds a grid by hand must keep the layer directions alternating from horizontal, and blockages strictly around the tracks they should block (the blocking rule of `sc-grid`).
