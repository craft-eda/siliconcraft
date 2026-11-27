---
title: Congestion model
description: The resource model and the congestion estimator interface that placement and routing read their congestion maps through, the three providers, the memory bound and where the interface is hosted.
---

## Decision

**One resource model and one trait.** Capacity, charges, units and use are defined once, in `sc-grid`, and every congestion map reaches a consumer through one trait. `place.global` (the routability passes) and `route.estimate` read through it. A provider is a map of the demand of a placement; a consumer states what it needs and is refused a provider that cannot give it, with a code of its own and no fallback to a weaker map. The trait is our design: the published methods differ in the map they give (RUDY [@rudy07], the demand of a pattern router [@nthuroute2-08], the demand of a global router) and not in what a consumer does with it, which is the use over capacity and the mean of the highest shares (ACE [@glare12], RC [@replace19, p. 11]).

**The resource model** (`sc_grid::resource::ResourceModel`):

- The capacity the router plans with: free tracks per tile and layer after the reserve of the step (`plan`). The edge capacity, the smaller free tracks of two neighbouring GCells as NTHU-Route 2.0 [@nthuroute2-08] and CUGR [@cugr20] count it, is derived from the plan when asked (`edge`) and not kept: no consumer reads it per tile, and the router keeps the edge view it plans on.
- The share of each tile that blockages take (the track length before blockages, `nominal`), and the usable capacity that a wire ratio divides by (the sum of the tile capacities unless the caller gives another).
- Charges (`Charges`, empty) and the calibration (`Calibration`, empty). The reserve stays what it is, a derating of the plan before the model is built.
- A summed form, known by the free track length of each tile over all layers and without layers (`ResourceModel::summed`), for a consumer that has no layers.
- The one use function. `use_of` is the demand and charge of a tile on a layer over its free track length, with the rule of `capacity::overflow_stats` for a tile without capacity (infinite with demand, NaN without). `use_summed` and `use_scaled` are the use of a tile over all layers, with the operations in the order the placement passes always took (`scale * (demand * 2^f) / (capacity * 2^g)` in `f64`), so a pass reads the same bits through the model. ACE and RC are `ace_of`, `ace` and `rc_of` over the stable parallel sort of `rank_desc` and the fixed-tree sums of `top_shares`.
- `inputs_digest`: a BLAKE3 digest of the content of the model (grid edges, free tracks, share of blockages, usable capacity, charges, calibration), which stands for the declared input files of the model in the key of an analysis.

**Memory bound.** For `L` layers and `T` tiles a layered model holds `4 L T` bytes (the plan, one `u32` per tile and layer) and, with the share of blockages, `8 T` bytes more; the summed form holds `8 T` (and `8 T` with blockages); empty charges hold nothing. Nothing depends on the nets or the thread count. `memory_bound` states it, `bytes` counts it and a test keeps them equal. A design of 10 million nets has about 4 million GCells; on 8 layers the model is `4 * 8 * 4e6 = 128 MB` of plan and `32 MB` of blockage share, 160 MB, next to the demand maps of the `pattern` provider (`4 L T` for the first pass and as much for the current demand) and far below its trees and routes. A model that is not needed is not kept: the hard capacity before the reserve and the edge view are not stored, because nothing reads them per tile.

**The trait** (`sc_grid::congestion`):

| Item | What it is |
|---|---|
| `PlacedView` | The nets of a placement, pin positions per net. Moved from `sc-route`. `pins_doubled` gives every coordinate doubled so a pin on a half unit is exact (RUDY); the default is `pins` times 2. |
| `DirtySet` | `All` or `Nets(&[u32])`, ascending. Our own type; the analysis core of the pass infrastructure may name its own, and this one can become a re-export of it. |
| `EstimatorMeta` | The id, whether the demand is per layer or summed, whether an update is exactly incremental or rebuilds, and the cost class (`InLoop`, `PerStep`, `SignOff`). |
| `Need`, `admits` | What a consumer needs; a provider is admitted when it gives the detail and costs no more. |
| `DemandView` | The demand, read only: `get` per tile and `slice` per layer. A provider that stores the values lends them; one that keeps atomics (the router) copies one layer, `8 T` transient bytes. |
| `CongestionEstimator` | `update(view, dirty, res, job)`, `demand`, `state_digest`. After an update the state equals a fresh estimate of the view, at any thread count. |

**Providers.**

| Id | Crate | Layers | Update | Cost | Engine |
|---|---|---|---|---|---|
| `rudy` | `sc-grid` | summed | rebuild, O(pins + tiles) | in loop | RUDY on doubled coordinates, nine blocks per net into a difference array |
| `pattern` | `sc-route` | per layer | exactly incremental | in loop | `PatternRouter`, the estimate and the exact replay of the rip-up pass |
| `global` | `sc-route` | per layer | exactly incremental | sign-off | `PatternRouter`, the estimate and rip-up and reroute from empty history |

`GlobalRouter::reroute` stays the engine API; `pattern` and `global` are one thin adapter (`PatternEstimator`) over it. Whether `global` after a dirty update equals a fresh run was tested first: the update replays the second pass from the first-pass demand and negotiates from empty history and an empty maze store, so the state is a function of the placement, and the test (`the_global_provider_after_updates_equals_a_fresh_one`) holds it at 1, 8 and 16 threads.

**Defaults per consumer.** `place.global` reads `rudy` (the map of `place.rudy`, summed over the layers by the free track length) and `route.estimate` reads `pattern`. A consumer that is given another provider and needs other detail is refused when its step is prepared: `PLC0417` for the routability passes (they need a summed map at in-loop cost) and `RTE0048` for `route.estimate` (it needs the demand of every layer at the cost of a step). A provider that does not match the grid and the layers of its resource model is `RTE0047`.

**Where the interface is hosted.** A pass or an analysis lives in the crate of its domain on the contract of `sc-pass`, and `sc-app` only registers it. The adapter that makes a provider an analysis is therefore one generic type, `CongestionAnalysis<E: CongestionEstimator>`, in `sc-route` beside the `pattern` and `global` providers (`sc-route` may depend on `sc-pass`); `rudy` stays in `sc-grid` and its analysis instance is the same generic type. The provider id is the scope of the analysis and the knob values it reads its knobs, the declared inputs are the files the resource model was built from (the technology LEF, the tracks and, later, the calibration table), `sync` maps to `update(Nets)` where the database gives placement changes and to a rebuild otherwise, and charges go through the job of the step. `sc-place` reads only the trait from `sc-grid` and gets its estimator handed in, so it does not depend on `sc-route`. The analysis core of the pass infrastructure is not in the tree this page describes, so the adapter is not built yet.

**Crates.** Searches on crates.io for "congestion", "global routing", "routing estimate" and "rudy" (2026-11-27) found nothing to take: the first gives network congestion control, the last Judy arrays, and the one global-routing hit (`guide`, MIT, version 0.0.52) is a whole placement and routing engine for boards and FPGAs, not a map provider. The interface and the three providers are ours, over the grid, parallel and integer building blocks the workspace already has.

## Evidence

**No output changes.** The move to the interface changes no result. The boundary is the routability passes and `route.estimate`: RUDY arithmetic is moved unchanged (the tests of `place.rudy` pass on it, including the half-to-even tie), the use is computed in the same operation order, `rudy` charges no work to the job (the work metric and the budget of `place.global` stay what they were), and the router and its demand are the same objects behind the trait. `bench corpus identity` on the front points of `ibex.minimal` (8000 ps), `cvfpu.fp32_fma` (20000 ps) and `serial_link.default` (3500 ps), with the routability passes on, against the commit before the change: the digest of every step (checkpoint, step key, events and metrics) is equal at 1, 8 and 16 threads for all three, and the recorded outputs of the 123 help examples match.

**Cost.** The peak resident set of the whole front flows at 1 thread is 947 to 958 MiB against 948 (`ibex.minimal`), 369 to 371 against 370 (`cvfpu.fp32_fma`) and 357 to 358 against 357 (`serial_link.default`); `place.global` alone is 144 to 147 MiB against 144 on `ibex.minimal` at 1 thread. The model adds `4 L T` bytes while `route.estimate` runs (the plan next to the router's edge view) and one layer of `8 T` bytes for the copy of a demand layer; both are far below the per-net state. The CPU time could not be compared on the host of the measurement: the load average ran from 6 to 183 from other jobs, and two runs of the same commit differ by up to 60 % (the whole `ibex.minimal` front flow at 1 thread: 330 s before and 343 s and 423 s after, at load 23, 23 and 36). The changed code is the RUDY pass of each routability round (the same integer work as before plus a copy of one layer of `u64`) and the map of `route.estimate` (a copy of each layer), which are a small share of `place.global` and of the step; a timing comparison belongs on a quiet host.

**Update equals fresh.** `pattern` and `global`: after a random sequence of moves with the dirty nets given, the digest of the state (the first-pass and current demand, the ripped set in order and the route records, the maze routes) and every demand value equal a fresh provider on the final placement, with the digests equal at 1, 8 and 16 threads; dropping one dirty net from every update makes the state differ.

## Extension points

| Point | What it keeps open | The experiment | What would change the default |
|---|---|---|---|
| A probabilistic or learned map | A provider with the same trait | Correlation of its map with the global router's overflow against RUDY and `pattern` | A map that predicts the overflow as well on every pinned design at the cost of `rudy` |
| A coarse grid | `ResourceModel::coarsen`; a provider on a coarser model | Cost and overflow correlation against the fine grid | A coarse map that ranks the hotspots as well |
| A GPU provider | The same `update` and `DemandView` | Bits against the CPU provider | Not applicable until a device is a target |
| An external router | A provider that reads its guides or its congestion report | Overflow and runtime against `global` | An external map that is exact and cheaper than `global` |

The default of a consumer changes only with a commit that cites a correlation run of the providers against the global router.
