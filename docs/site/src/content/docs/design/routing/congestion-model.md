---
title: Congestion model
description: The resource model and the congestion estimator interface that placement and routing read their congestion maps through, the three providers, the memory bound and where the interface is hosted.
---

## Decision

**One resource model and one trait.** Capacity and use are defined once, in `sc-grid`, and every congestion map reaches a consumer through one trait. `place.global` (the routability passes) and `route.estimate` read through it. A provider is a map of the demand of a placement; a consumer states what it needs and is refused a provider that cannot give it, with a code of its own and no fallback to a weaker map. The trait is our design: the published methods differ in the map they give (RUDY [@rudy07], the demand of a pattern router [@nthuroute2-08], the demand of a global router) and not in what a consumer does with it, which is the use over capacity and the mean of the highest shares (ACE [@glare12], RC [@replace19, p. 11]).

**The resource model** (`sc_grid::resource::ResourceModel`):

- The free tracks per tile and layer after the reserve of the step (the tile capacity, CUGR [@cugr20]), and the edge capacity derived from it on first use and kept: the smaller free tracks of two neighbouring GCells, as NTHU-Route 2.0 [@nthuroute2-08] and CUGR count it. The router plans on that edge capacity (`RouteGrid::from_model` shares the map, it does not copy it), so the capacity of the router and the capacity of the use function are one object. A provider refuses a model whose capacity is not the one it plans on (`RTE0047`).
- The share of each tile that blockages take (the track length before blockages) and the usable capacity that a wire ratio divides by (the sum of the tile capacities unless the caller gives another).
- A summed form, known by the free track length of each tile over all layers and without layers (`ResourceModel::summed`), for a consumer that has no layers.
- One rule for use. A demand says what it is counted on (`DemandView::basis`): a demand on edges (a router) is divided by the edge capacity of its layer (`use_of`, `layer_use`, the per-layer figure of `route.estimate`), a demand of tiles (RUDY) by the tile capacity (`use_summed`, `use_scaled`, ACE and RC). A tile without capacity is infinite with demand and NaN without. `use_scaled` keeps the operation order the placement passes always had, `scale * (demand * 2^f) / (capacity * 2^g)` in `f64`, so a pass reads the same bits through the model. ACE and RC are `ace_of`, `ace` and `rc_of` over the stable parallel sort of `rank_desc` and the fixed-tree sums of `top_shares`.
- `inputs_digest`: a BLAKE3 digest of the content of the model (grid edges, free tracks, share of blockages, usable capacity), which stands for the declared input files of the model in the key of an analysis.

**Memory bound.** For `L` layers and `T` tiles a layered model holds `4 L T` bytes (the tile capacity, one `u32` per tile and layer), `4 L T` more once the edge capacity is derived (shared with the router) and `8 T` bytes with the share of blockages; the summed form holds `8 T` (and `8 T` with blockages). Nothing depends on the nets or the thread count. `memory_bound` states it, `bytes` counts it and a test keeps them equal. A design of 10 million nets has about 4 million GCells; on 8 layers the model is 128 MB of tile capacity, 128 MB of edge capacity and 32 MB of blockage share, 288 MB, next to the demand maps of the `pattern` provider (`4 L T` for the first pass and as much for the current demand) and far below its trees and routes. The hard capacity before the reserve is not kept: nothing reads it per tile.

**The trait** (`sc_grid::congestion`):

| Item | What it is |
|---|---|
| `PlacedView` | The nets of a placement, pin positions per net. `pins_doubled` gives every coordinate doubled so a pin on a half unit is exact (RUDY); the default is `pins` times 2 and allocates nothing per net. |
| `DirtySet` | `All` or `Nets(&[u32])`, ascending. A dirty net may have another pin count. A view with another net count needs `All`: an incremental provider refuses `Nets` for it (`RTE0049`). |
| `EstimatorMeta` | The id, whether the demand is per layer or summed, whether an update is exactly incremental or rebuilds, the cost class (`InLoop`, `PerStep`, `SignOff`) and the phase a consumer opens around an update (`congestion.estimate.<id>`). |
| `Need`, `admits` | What a consumer needs. A summed need is met by either detail (the layers are summed), a per-layer need only by a per-layer provider, and the cost is at most the need's. |
| `DemandView` | The demand, read only: `get` per tile and `slice` per layer, its basis and fractional bits. A provider that stores the values lends them; one that keeps atomics (the router) copies one layer, `8 T` transient bytes. |
| `CongestionEstimator` | `update(view, dirty, res, job)`, `demand`, `state_digest`. After an update the state equals a fresh estimate of the view, at any thread count. |

**Providers.**

| Id | Crate | Layers | Update | Cost | Engine |
|---|---|---|---|---|---|
| `rudy` | `sc-grid` | summed | rebuild, O(pins + tiles) | in loop | RUDY on doubled coordinates, nine blocks per net into a difference array |
| `pattern` | `sc-route` | per layer | exactly incremental | in loop | `PatternRouter`, the estimate and the exact replay of the rip-up pass |
| `global` | `sc-route` | per layer | exactly incremental | sign-off | `PatternRouter`, the estimate and rip-up and reroute from empty history |

`GlobalRouter::reroute` stays the engine API; `pattern` and `global` are one thin adapter (`PatternEstimator`) over it. `global` after any updates equals a fresh run: the update replays the second pass from the first-pass demand and negotiates from empty history and an empty maze store, so the state is a function of the placement. `rudy` charges no work to the job.

**Defaults per consumer.** `place.global` reads `rudy` (the map of `place.rudy`, summed over the layers by the free track length) and `route.estimate` reads `pattern`. A consumer that is given a provider it cannot read is refused when its step is prepared: `PLC0417` for the routability passes (a summed need at in-loop cost) and `RTE0048` for `route.estimate` (the demand of every layer at the cost of a step). The map errors of RUDY reach `place.global` as `PLC0904` to `PLC0906` with the pin and its object named, as `place.rudy` raises them; the provider itself raises `GRD0023` to `GRD0025` for any other consumer.

**Where an analysis lives.** An analysis over a provider lives in the crate of its domain on the contract of `craft-pass`; `sc-app` only registers it. `sc-place` reads only the trait from `sc-grid` and is handed its estimator, so it does not depend on `sc-route`.

`CongestionAnalysis<H>` in `sc-grid` is the one analysis type for every provider, `rudy` included. `H` is a `Host`: a marker type that builds the provider, its `ResourceModel`, a `PlacementSource` (the pins of every net as a `PlacedView`, the number of a net, the nets of an instance) and what its readers need beside the provider (`Extra`). The estimator type cannot carry this, because the crate that registers a host owns neither the trait nor the estimator. The scope is a type of the host (the provider and the grid and layers of the step), the knobs are the knob values, and the input files are those the host declares, digested once per step.

A sync maps the dirty records of the database onto what the value does. The host decides first (`Host::rebuild_on`): what it builds from the design besides the pins, such as the capacity, forces a build again. Then a rebuild follows a changed floorplan, library or whole netlist; every net follows a bulk placement change, a connectivity change, an added or removed instance, a net the source does not know, a source that cannot map an instance to nets, or a net count that differs from the last update; otherwise only the nets named and the nets of the instances that moved or changed their footprint are estimated again. For a provider that is exactly incremental, the value after a sync of that last kind equals a fresh estimate; the analysis does not check that, the provider's own tests do. The provider's phase is open around every update the analysis makes, and the notes of a build are kept with the value so a reader that is served it emits them again.

A holder of a lease that updates the provider with a view of its own (`update_with`) takes it off the database. The next request estimates every net of the database again, so after `back_to` the state equals the one at the mark bit for bit and no copy of the provider is kept per mark; the hooks of a mark do nothing.

The pieces sit where their dependencies are. `sc-grid` has the analysis, the `SourceFactory` that opens a source from a snapshot, the reserve (`reserve.rs`) and the usable capacity of a step (`usable.rs`: layers, blockers, merge, reserve, over a `PlacedView`; it reports what a caller names with its own codes). `sc-place` has `ModelSource`, the factory over the placement model, with the nets of an instance from the pin tables. `sc-route` has `PatternHost<S: SourceFactory>`: the capacity, the grid, the costs and the trees of a step. `sc-app` names `CongestionAnalysis<PatternHost<ModelSource>>` and reads it. The capacity depends on the placement (the obstructions of the instances, the pins the reserve counts) and on the special wiring, so `PatternHost` asks to be built again for either, and its model is built again with it.

`route.estimate` reads its provider `pattern` through this store. `place.global` keeps its own `RudyEstimator`: its passes update the provider with trial positions of the solver at every round, never with the placement of the database, so the value would be off the database from its first use, and a lease would first estimate the committed placement only to discard it.

**Crates.** Searches on crates.io for "congestion", "global routing", "routing estimate" and "rudy" (2026-11-27) found nothing to take: the first gives network congestion control, the last Judy arrays, and the one global-routing hit (`guide`, MIT, version 0.0.52) is a whole placement and routing engine for boards and FPGAs, not a map provider. The interface and the three providers are ours, over the grid, parallel and integer building blocks the workspace already has.

## Evidence

**No output changes.** The move to the interface changes no result. The boundary is the routability passes and `route.estimate`: RUDY arithmetic is moved unchanged (the tests of `place.rudy` pass on it, including the half-to-even tie), the use is computed in the same operation order, `rudy` charges no work to the job (the work metric and the budget of `place.global` stay what they were), and the router and its demand are the same objects behind the trait. `bench corpus identity` on the front points of `ibex.minimal` (8000 ps), `cvfpu.fp32_fma` (20000 ps) and `serial_link.default` (3500 ps), with the routability passes on, against the commit before the change: the digest of every step (checkpoint, step key, events and metrics) is equal at 1, 8 and 16 threads for all three, and the recorded outputs of the 123 help examples match.

**Cost.** The peak resident set of the whole front flows at 1 thread is 947 to 958 MiB against 948 (`ibex.minimal`), 369 to 371 against 370 (`cvfpu.fp32_fma`) and 357 to 358 against 357 (`serial_link.default`); `place.global` alone is 144 to 147 MiB against 144 on `ibex.minimal` at 1 thread. The model adds `4 L T` bytes while `route.estimate` runs (the plan next to the router's edge view) and one layer of `8 T` bytes for the copy of a demand layer; both are far below the per-net state. The CPU time could not be compared on the host of the measurement: the load average ran from 6 to 183 from other jobs, and two runs of the same commit differ by up to 60 % (the whole `ibex.minimal` front flow at 1 thread: 330 s before and 343 s and 423 s after, at load 23, 23 and 36). The changed code is the RUDY pass of each routability round (the same integer work as before plus a copy of one layer of `u64`) and the map of `route.estimate` (a copy of each layer), which are a small share of `place.global` and of the step; a timing comparison belongs on a quiet host.

**Update equals fresh.** `pattern` and `global`: after random rounds that move pins, add or take away a pin of a net and leave a net with one pin, with the dirty nets given, the digest of the state (the first-pass and current demand, the ripped set in order and the route records, the maze routes) and every demand value equal a fresh provider on the final placement, with the digests equal at 1, 8 and 16 threads. The case for `global` is a congested grid on which the maze routes nets. Nets added or taken away come through `All` and equal a fresh provider; dirty nets for another net count are refused. Dropping one dirty net from every update makes the state differ. The use of the model over the demand of `pattern` equals the per-layer figure of `route.estimate`.

## Extension points

| Point | What it keeps open | The experiment | What would change the default |
|---|---|---|---|
| A probabilistic or learned map | A provider with the same trait | Correlation of its map with the global router's overflow against RUDY and `pattern` | A map that predicts the overflow as well on every pinned design at the cost of `rudy` |
| A coarse grid | `ResourceModel::coarsen`; a provider on a coarser model | Cost and overflow correlation against the fine grid | A coarse map that ranks the hotspots as well |
| A GPU provider | The same `update` and `DemandView` | Bits against the CPU provider | Not applicable until a device is a target |
| An external router | A provider that reads its guides or its congestion report | Overflow and runtime against `global` | An external map that is exact and cheaper than `global` |

The default of a consumer changes only with a commit that cites a correlation run of the providers against the global router.
