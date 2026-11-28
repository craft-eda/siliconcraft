---
title: Grid and capacity
description: The tile grid that placement and routing share, the routing capacity per tile and layer from tracks and blockages, and the overflow of a wire demand over it.
---

## Decision

**One crate for the grid and the capacity.** `sc-grid` (layer 2, on `sc-db` and `sc-kernel`) holds the tile grid, the routing capacity per tile and layer, the resource model over it, the overflow of a demand map over it, the ranking of tiles, RUDY and the congestion estimator interface. Placement (`sc-place`, RUDY on the grid) and routing (`sc-route`, the GCells of `route.estimate` and `route.global`) are both layer 3 and may not depend on each other, so the grid they share is below them. The reading of routing layers, tracks and blocking shapes from the database is in the crate too, so the estimate and the router read them the same way.

**The grid** (`TileGrid`) is one sorted array of tile edges per axis, in DBU, as the [global routing](/design/routing/global-routing/) page asks: a uniform grid (tiles of one size from the lower-left corner of the die, the last column and row clipped), a grid from edges (DEF `GCELLGRID` with several patterns) and a coarsened grid (`coarsen(fx, fy)` merges every `fx` columns and `fy` rows, the last group taking what is left) are one type. A coordinate belongs to the tile whose half-open span holds it, the upper die edge to the last tile; a uniform axis finds it by division, other axes by binary search on the edges. Distances are differences of edges. A tile is one index type, `Tile` (`u32`, row by row), at most 2^24 tiles. RUDY [@rudy07] needs tiles of one size (its nine blocks per net have one share each), so `place.rudy` refuses a grid that is not uniform (`PLC0906`).

**Capacity.** The capacity of a tile on a layer is the number of the layer's tracks in its preferred direction that cross the tile, each counted by the part of its length in the tile that no shape blocks: the free track length over the tile's length along the tracks, in fixed point of 1/256 track (`u32`). This is the GCell capacity of CUGR [@cugr20]: tracks per GCell, with blockages taking away what they cover, and the fixed point of the global routing page.

- **Tracks** are those of the one query of the tracks of a layer (`sc_db::tracks::tracks_of`, see [routing tracks](/design/floorplan/routing-tracks/)) in the layer's preferred direction, clipped to the die, each position once: the design's track patterns (DEF `TRACKS`, or those of `floorplan.init` and `floorplan.tracks`), else the patterns the floorplan's track rule makes from the `PITCH` and `OFFSET` of the technology LEF over the die, with the note `GRD0014`. A layer whose LEF values make none is `GRD0017`, one without a pitch `GRD0015`, a layer without a horizontal or vertical direction `GRD0013`.
- **Layers** are the routing layers from `min_layer` to `max_layer` in library order (no default: `bench place-eval` passes the routing layers of the platform). A name that is not a routing layer is `GRD0011`, a range in the wrong order `GRD0012`.
- **Blocking shapes** are the routing blockages on the layer, the obstruction shapes of every placed instance (with its orientation), and the special wiring: the metal of special segments (a path is its centre line widened by half the width, with no default end extension) and of special vias (the shapes of the via definition, turned about the via origin), which are pads (below). Pins and regular wiring do not block; the router derates the capacity for them (`derate`).
- **The blocking rule.** A wire of the layer's default width `w` on a track of pitch `p` keeps `p - w` from the wire on the next track, so it keeps that distance from a shape when its centre line is at least `p - w / 2` from the shape. A shape blocks a track over the part of the track where the shape, grown by `p - ceil(w / 2)` on every side, holds the track's line strictly inside. `p` is the smallest step of the layer's patterns, else the pitch. The rule comes from the LEF definitions of `PITCH` and `WIDTH`; no spacing table is read.
- **The pad rule.** The metal shapes of special vias (the landing pads of the power stacks) do not take the free-length fraction. A wire cannot cross a pad, and a stack recurs along the track (every 5.44 um on the sky130 grid), so a track within the reach of a pad is dead for through traffic in the whole tile, not only over the pad's length. A pad therefore blocks a track in a tile whole when the pad grown by the same `p - ceil(w / 2)` holds the track's line strictly inside, over the span along the tracks that the grown pad reaches: every tile that span touches loses the track over its full length. The rule is applied to the tiles of the grid it is built on, so the same pad takes a track over a length that depends on the tile size (a coarsened view is built from the fine map and keeps the fine tiles' result). This replaces the fraction rule for these shapes; blockages, obstructions and special segments keep the fraction rule. The source is the supply rule of TritonRoute-WXL [@tritonroutewxl22, p. 3, section III-A, "Supply"]: a via with a wide enclosure blocks its neighbouring tracks, so the supply is adjusted by the track-to-via pitch, the least spacing between the enclosure and a neighbouring wire. The paper gives no equation and speaks of vias only, so the rule is applied to the via pads and to nothing else: a special segment or an obstruction is a long object that the fraction already follows, and no measurement shows a loss there. The shapes are parallel lists per layer (`Blockers::pads`), each pad a task of the track pass; the pieces are 12 bytes each as for any shape, bounded by `MAX_PIECES`.
- **Pin access** is static demand: half a track per pin of the placement in its tile, taken out of the free tracks of the layer above the pin layer, which takes no reserve (see [pin access as static demand](#pin-access-as-static-demand)). The unit is that of the unified resource model of TritonRoute-WXL [@tritonroutewxl22, Sec. IV-A2, Fig. 4].

**Overflow** is the demand of a tile above its free track length summed over the layers, in um. The demand is RUDY [@rudy07], which spreads each net's half-perimeter wirelength over its box; it is one map for all layers, so it is compared with the sum of the layers. `place.congestion` reports the capacity per layer (tracks, shapes, free and blocked length), the total and peak overflow, the overflowed tiles, the peak utilisation (demand over capacity) and the mean utilisation of the 0.5, 1, 2 and 5 percent of the tiles with the highest one (the shares of ACE [@glare12], over utilisation here). A tile with demand and no capacity is counted apart and left out of the utilisation. `map_out` writes every tile (corner, demand, capacity, free tracks per layer) as tab-separated text.

**Wire against capacity.** One definition serves every step that prints it. The raw capacity of a layer is the tracks inside the core times the core length along them (the core area over the track pitch). The usable capacity is the free track length of the capacity that `route.global` works on: blockers taken out, `route.estimate.coarsen`, the reserve of `route.estimate.reserve_*`, counted on the edges between GCells as the router counts it (`usable_capacity` in `route/estimate.rs`, `Capacities` in `place/wire_ratio.rs`). The wire ratio is the half-perimeter wirelength over the usable capacity, for all wire and for the widths of the net boxes over the horizontal layers and the heights over the vertical layers. The HPWL is the one of `place.check` (`sc_place::hpwl_split`); `route.global` reads the same function. The demand ratio is the demand of the routes over the usable capacity and the detour factor is the demand over the HPWL. The use of a layer is demand over free track length of its GCell edges with capacity, given as the 95th percentile and the peak (`sc_grid::capacity::layer_use`). The checks of the corpus flow take the reserve of the kit as step knobs, so `place.check`, the passes of `place.global` and `route.global` divide by one number.

**Interfaces for routing.** `CapacityMap` answers per layer and tile: free tracks (`tracks`), the tile's length along them (`along`) and the free length (`length`), and the free length of a tile over all layers (`lengths`). `CapacityMap::edges` gives the edge view the router plans on: tile `t` of each layer holds the smaller free tracks of `t` and the previous tile along the layer's tracks (the edge between their centres), and the first tile of a row or column holds 0; it is exact where blockage is uniform along a tile and never above the free tracks otherwise, and has the memory of the map ([routing estimate](/design/routing/estimate/#the-resource-is-the-edge-between-two-gcells) has the measurement against the span between the centres). `CapacityMap::coarsen` gives the capacity on the coarse grid: a coarse tile holds the free length of its fine tiles, counted again in tracks of its own length, so merging across the tracks adds tracks and merging along them averages the free fraction. `coarsen_sum` sums a map whose values add (demand, overflow) onto the same coarse grid. `CapacityMap::derate` keeps a share (`ratio / RATIO_ONE`, 10 fractional bits, rounded down, never above one) of the free tracks of each tile of a layer: the soft capacity of SPRoute 2.0 [@sproute2-22]; the router decides the ratio per tile (see [global routing](/design/routing/global-routing/#the-capacity-the-router-plans-with)). `Demand` is any fixed-point map in DBU of wire with its fractional bits, so a per-layer wire demand of a router is compared the same way as RUDY.

**Resource model.** `ResourceModel` (see [congestion model](/design/routing/congestion-model/)) holds the tile capacity, the edge capacity derived from it on first use (the map the router plans on, shared with it), the share of each tile that blockages take and the usable capacity, and is the one place that defines use: demand over free track length, on the edge capacity for a demand on edges and the tile capacity for a demand of tiles, with a tile without capacity infinite with demand and NaN without. The model is `4 L T` bytes for `L` layers and `T` tiles, `4 L T` more for the edge capacity and `8 T` for the share of blockages, whatever the nets and the thread count.

**Arithmetic and parallel work.** Every value is an integer: track positions, pieces, free length per tile in DBU, then tracks in 1/256, rounded down (at most 1/256 track per tile and layer is lost). Per layer, one parallel pass over the shapes finds the tracks each one covers by binary search; a scan over chunks of shapes gives each shape's offset, and the pieces (track, span along it) are written by index in parallel and sorted with the stable parallel sort. Then the tiles are filled one row of tiles across the tracks at a time, in parallel chunks of rows: a row reads its tracks and their pieces, merges the pieces of each track (overlapping shapes block once), and subtracts each merged piece from its first and last tile directly and from the whole tiles between them through a difference array along the row, so a piece costs O(1) whatever its length. A layer with vertical tracks is filled by tile columns and transposed in parallel. The shapes come from one parallel pass per table in fixed chunks, joined in chunk order and grouped by layer with the stable sort, so they are in table and row order at any thread count. The map, the statistics and the map file have the same bytes at any thread count. Expanding the track positions and finding the first track of each row of tiles are serial: linear in the tracks of one layer and the rows of the grid (the die side over the pitch and over the tile), small next to the shapes and the tiles.

Memory: the map is 4 bytes per tile and layer. A layer is built at a time and takes the track positions (4 bytes each, at most 2^23), 24 bytes per shape for its covered tracks and offset, 12 bytes per piece (at most 2^28), 8 bytes per tile for the free length (16 for a vertical layer, with the transpose) and one row array of 8 bytes per tile column per running task. The shapes of all layers are 20 bytes each while they are grouped and 16 after. Only the row arrays grow with the thread count.

**No crate was taken.** The grid is index arithmetic on two edge arrays, and the capacity is interval merging and prefix sums over integer arrays, which the parallel building blocks of `sc-kernel` already give. A grid crate (`grid`, `ndarray`) gives a dense 2-D array but neither the clipped and coarsened tile geometry nor the integer capacity model; an interval-tree crate would replace the sort and merge of each track's pieces at a higher cost per piece.

## Evidence

The four serial_link sky130 placements of [placement scoring](/benchmarks/place-eval-method/), scored by `bench place-eval --check-openroad` on tiles of 6.9 um over `met1` to `met5`. Lengths are in um, utilisation is demand over free track length; OpenROAD's numbers are its `global_route` usage and capacity per GCell with the platform setup [@orfs-sky130hd-fastroute], summed over the same layers, and the rank correlation is over the GCells, our tiles summed onto them.

| Placement | Demand | Capacity | Overflow (tiles) | Peak utilisation | Top 1 % | OpenROAD overflow | OpenROAD peak | Rank correlation |
|---|---|---|---|---|---|---|---|---|
| Our flow | 303 866.1 | 2 083 805.3 | 10.3 (1) | 1.029 | 0.755 | 0 | 0.926 | 0.810 |
| ORFS without repair | 191 365.9 | 1 616 504.8 | 0 (0) | 0.514 | 0.375 | 0 | 0.857 | 0.617 |
| ORFS with repair | 215 521.1 | 1 616 477.3 | 0 (0) | 0.527 | 0.396 | 0 | 0.836 | 0.647 |
| Our placer on the ORFS design | 212 226.3 | 1 616 517.1 | 0 (0) | 0.640 | 0.523 | 0 | 0.907 | 0.873 |

Our flow's capacity counts the tracks `floorplan.init` writes, those of the reference rule (see [routing tracks](/design/floorplan/routing-tracks/)); the three ORFS placements carry the reference flow's own `TRACKS`. None of the four overflows in OpenROAD's global route; ours has one tile of 10.3 um at the bottom edge of our floorplan, where its I/O pins sit and RUDY puts the densest demand (page [wire demand](/design/placement/wire-demand/)). The rank correlation is limited by the demand, not by the capacity: over the same GCells, our demand alone against OpenROAD's usage ranks at 0.81, 0.56, 0.59 and 0.86, close to the utilisation, while our capacity against OpenROAD's ranks at only 0.25 to 0.46, because OpenROAD derates every layer by the same 20 % and its capacity varies little over the die (coefficient of variation 0.014 against our 0.08 on the ORFS placements, where the power stripes and rails block). The ORFS placements are the least congested (OpenROAD peak usage 0.84 to 0.86 of capacity, our peak utilisation about 0.52), where RUDY's box spreading ranks worst against routed wires.

**Cost at 1 and N threads.** `orfs-repair` (15 229 cells, 72 by 72 tiles, five layers, the power grid in its special nets), each step one `sc run --from S --to S` from the placed run under `bench corpus measure`, five runs each interleaved, median, main (`1f47bc4e`) against this change back to back on a 28-core host at a load average of 81 to 86 (other jobs on the host).

| Run | Threads | Step (ms, `stream.jsonl`) | CPU (s, process) | Peak RSS (MiB) |
|---|---|---|---|---|
| main `place.check` | 1 | 27 | 0.067 | 41.0 |
| branch `place.check` | 1 | 26 | 0.064 | 41.0 |
| main `place.rudy` | 1 | 25 | 0.062 | 41.4 |
| branch `place.rudy` | 1 | 30 | 0.068 | 41.2 |
| branch `place.congestion` | 1 | 43 | 0.079 | 41.3 |
| main `place.check` | 28 | 27 | 0.073 | 41.0 |
| branch `place.check` | 28 | 26 | 0.074 | 41.3 |
| main `place.rudy` | 28 | 23 | 0.073 | 41.1 |
| branch `place.rudy` | 28 | 19 | 0.070 | 41.1 |
| branch `place.congestion` | 28 | 37 | 0.101 | 41.2 |

`place.congestion` costs about the placement model plus RUDY plus 13 to 18 ms for the shapes and five layers; the peak resident set is the checkpoint read in every run. The map and the output are equal at 1 and 8 threads (`the_map_does_not_depend_on_the_thread_count`) and against a brute-force count at 1, 2 and 8 threads (`capacity_matches_a_brute_force_count_at_any_thread_count`).

**Tests.** `sc-grid` `tests/it/`: track counting and clipping (`tracks_are_clipped_to_the_die_and_counted_once`, errors `GRD0004` and `GRD0005`), free length by tile length (`free_tracks_fill_each_tile_by_its_length`, a track on a tile edge in the tile above), the pad rule (`a_pad_takes_the_track_whole_in_each_tile_it_reaches`, `a_pad_within_the_spacing_blocks_and_one_at_the_spacing_does_not`, `a_pad_reaching_across_a_tile_edge_blocks_both_tiles`, `a_wide_pad_blocks_the_neighbouring_tracks`, `pads_on_vertical_tracks_block_whole_tiles_along_y`), the blocking rule (`a_shape_blocks_the_tracks_inside_it_grown_by_the_bloat`: edge on the track, exactly the bloat away), whole tiles, the narrow last tile and clipping (`long_shapes_cross_whole_tiles_and_the_narrow_last_one`), merging (`overlapping_shapes_block_a_track_once`), vertical layers (`vertical_tracks_fill_tile_columns`), the map in tracks (`the_map_counts_free_tracks_per_layer`, rounding down to 1/256), coarsening (`coarse_views_keep_the_free_length`), overflow and its statistics (`overflow_is_demand_above_the_free_length`, ties), the brute-force count at any thread count, the grid (uniform, from edges, coarsened, the search against the arithmetic), the ranking, and the tracks from the pitch. `sc-app` `tests/it/place_congestion.rs`: the 20-cell sky130 DEF with a routing blockage, a power stripe and a via, by hand (`tracks_minus_blockage_and_stripe_by_hand`, 30 and 32 free `met2` tracks less the three a via pad takes whole, 14 of 16 `met3` tracks from the pitch with the note), cell obstructions, the layer errors, the map at 1 and 8 threads.

Mutations that fail them: a pad counted by the fraction (no snap to the tiles), the first track inside the die rounded down, a track on the grown edge taken as blocked, no whole-tile count, a merge that drops a contained piece, 7 fractional bits, overflow without the floor at 0, the coarse length along the wrong axis, a tile without capacity ranked, the first track of a row by `<=`, the edge search by `<=`, no closing edge of a coarse axis, shares rounded down, no bloat, no special segments, no special vias, no obstructions, no blockages, the first pitch track always one pitch on.

**Wire against capacity.** `cargo xtask bench corpus pnr --variant cvfpu.fp32_fma --threads 8` (sky130, main plus this change, 10k cells, tiles of 6.9 um over `met1` to `met5`, kit reserve 0.8) gives: raw capacity 532 450 um over the five routing layers (677 671 um with `li1`), usable capacity 374 014 um in `place.check` and in `route.global`, HPWL 105 066 um, so wire ratio 0.281 (horizontal 0.237, vertical 0.335), demand 118 479 um, so demand ratio 0.317 and detour factor 1.128. The busiest layers are `met3` and `met2` at use 0.354 and 0.345 of their usable capacity, with the 95th percentile of the GCell use at 0.81 and 0.82 and the peak at 0.99. The three routability passes of `place.global` give wire ratios 0.2455, 0.2489 and 0.2495 against a capacity of 374 489 um (the build of the placement, before legalisation).

**Power stack pads.** The rule is measured as two arms of one build: the fraction rule for every shape, and the pad rule for the metal of special vias. The base commit of the arms is `431cdf321f`. Inputs: ibex.full (269 353 cells, sky130, a post-CTS placement), ibex.minimal and cv32e40p.default (sky130, the placements of the flow with the fraction rule), tiles of 6.9 um over `met1` to `met5`, reserve 0.8, 8 threads. The cause it addresses: 99.96 % of the violations on a supply net sit on the `met2` and `met3` landing pads of the 56 400 stacks (a pad every 5.44 um along a rail); the fraction rule takes 1.16 `met2` tracks per tile with pads, while a wire cannot cross a pad, so 4.5 tracks per tile are dead for through traffic (15.0 % of the `met2` and 12.5 % of the `met3` tracks, against 3.9 % and 4.8 % modelled).

*ibex.full, one placement.* `route.global` on the placed DEF, then the first pass of `route.detailed` (iteration 0) with the violations listed.

| ibex.full | fraction rule | pad rule |
|---|---|---|
| usable capacity `met1` / `met2` / `met3` (um) | 6 347 465 / 6 971 196 / 4 510 898 | 6 347 465 / 5 952 619 / 3 663 331 |
| `route.global` overflow kept (um) | 8.6 (60 iterations) | 58 653.9 (26 iterations, stopped on no gain) |
| demand (m), detour factor, vias | 14.400, 1.320, 1 807 244 | 14.667, 1.344, 1 895 058 |
| demand `met1` / `met2` / `met3` (um) | 3 821 792 / 4 955 975 / 3 342 352 | 4 578 754 / 4 737 630 / 2 887 313 |
| iteration 0 violations (this pipeline) | 371 265 | 375 239 |
| iteration 0 violations (`bench place-eval --route 2`) | 322 569 | 335 164 |
| supply violations (`met2`, `met3`; place-eval) | 65 081 | 45 560 (-30 %) |
| `met1` violations (this pipeline) | 231 816 | 270 906 (+16.9 %) |

The supply violations fall by 30 %, the `met3` ones by 48 %, and the design is over-subscribed once the pads count. The global router puts 0.76 m of wire more on `met1`, the one layer whose usable capacity the rule leaves as it was, and the `met1` shorts rise by more than the supply violations fall.

*Fixed placement, small designs.* The same placement (the one made with the fraction rule) routed with each rule, `route.global` and `route.detailed` to zero violations. Timing after the route is the same in both arms (setup 239.6 and 307.7 ps, the timer reads placement wire estimates, not the routed shapes), so the placement, not the capacity, moves the timing of a flow.

| Design | Rule | usable capacity (um) | `route.global` iterations, demand (um), detour | `route.detailed` first pass, passes to zero | final wire (mm), vias |
|---|---|---|---|---|---|
| ibex.minimal | fraction | 1 164 534 | 20, 639 368, 1.217 | 16 694, 37 | 679.4, 129 628 |
| ibex.minimal | pad | 1 066 952 | 40, 678 580, 1.292 | 17 932, 28 | 708.2, 134 541 |
| cv32e40p.default | fraction | 1 649 215 | 19, 834 506, 1.250 | 19 885, 33 | 883.4, 178 095 |
| cv32e40p.default | pad | 1 510 626 | 31, 870 295, 1.304 | 22 616, 16 | 907.3, 183 595 |

The capacity alone grows the global route demand by 6.1 % and 4.3 % and the final detailed wire by 4.2 % and 2.7 %. Both close to zero violations in fewer passes. By layer, the final wire of ibex.minimal (cv32e40p.default) changes on `met1` by +15.1 % (+10.8 %), `met2` by +3.1 % (+1.9 %), `met3` by -3.0 % (-3.3 %), `met4` by -1.5 % (-0.7 %): the wire moves to `met1` from the layers whose usable capacity fell by 14 to 18 % (the global route demand of `met1` rises by 32.6 % and 27.7 %, that of `met3` falls by 12 %). The nets that grow are the long ones: nets above 100 um grow by 3 to 6 % and the shorter ones by about 1 %; the 1 000 nets that grow most give 85 % (78 %) of the added wire, and among the five largest are high-fanout buffer nets (`sc_hfn*`). In a flow that also places with the rule (`place.global` reads the same capacity), ibex.minimal needs 54 passes and cv32e40p.default 13, with 8 to 9 % more global route wire than the fraction flow; that mixes the effect of the capacity on the placement with its effect on the route.

## Pin access as static demand

The capacity charges each pin access as static demand in the tile that holds the pin, as the unified resource model of TritonRoute-WXL does: a pin access creates half a unit of demand, one unit being one track across the tile, on the layer its via lands on [@tritonroutewxl22, Sec. IV-A2, Fig. 4]. The model takes the half unit as the share of the track that a pin and the virtual boundary pin of its connection use together. Here the layer is the routing layer above the pin layer (the second routing layer of the library, `met1` on sky130, whose pins are on `li1`) when it is a layer of the step. The tile takes `0.5 * pins` tracks out of its free tracks on that layer, down to none (`CapacityMap::charge`). The pins are the cell pins of the placement (`PlacedView::access_pins`: a cell pin that is not a supply pin and has a shape on the pin layer, at the centre of its shapes, on a net of two pins or more), so I/O ports, pins of macros on other layers and nets of one pin are not charged. They are charged on the fine grid before `route.estimate.coarsen` merges tiles, so the capacity of the coarse grid does not count a pin k times. The placement maps (`place.congestion` and the capacity of `place.global`) count the pads by free length, as shapes, and do not read the usable capacity yet; the router capacity blocks them whole. The constant 0.5 is the paper's [@tritonroutewxl22, Sec. IV-A2]: one unit is one track, and a pin access adds half of it, as the pin and the virtual boundary pin of its connection use one track together. Two parts are ours: the paper adds one unit for each track a pin shape on the layer overlaps, and the pins of this library are not on a layer of the step, so no pin shape is charged; and the layer takes no uniform reserve, because the reserve stands for the same pins and would charge them twice. The sums are integer adds in fixed chunks, the same at any thread count, and the count array is 4 bytes per tile.

Why `met1` and not a whole track per pad. The 752 844 access vias of ibex.full have a `met1` pad of 0.29 by 0.23 um. A whole-track rule for the pads would block 47.6 % of the `met1` tracks and the fraction rule 13.2 % of the raw length, but the pins are not spread evenly (9.0 per tile on the average, 17 at the 90th percentile, 42 at most) and the uniform reserve of 0.8 is the same in every tile. Of the `met1` violations 47 % lie within 0.1 um of an access pad (short 40 %, spacing 7 %), 0.5 % at an obstruction, none at a rail, and tiles with 16 or more pins have 12.8 violations on the average at a use of 0.8 to 0.9 against 0.8 for tiles with up to three pins (pad rule only: 10.0 against 0.5).

The rule is measured as four arms of one build base: the fraction rule (`431cdf321f`), the pad rule, the pad rule with the static demand, and the pad rule with the static demand and no reserve on any layer (the first three plan with the reserve 0.8 on the layers that take one). Inputs: ibex.minimal and cv32e40p.default routed from one fixed placement (the one made with the fraction rule), sky130, tiles of 6.9 um over `met1` to `met5`, 8 threads; `route.global` and `route.detailed` to the end.

| Design | Arm | `route.global` iterations, demand (um), detour, overflow kept (um) | first pass, passes to zero | final wire (mm), vias | wire per layer `met1` / `met2` / `met3` / `met4` (mm) |
|---|---|---|---|---|---|
| ibex.minimal | fraction | 20, 639 368, 1.217, 0 | 16 344, 62 | 680, 131 680 | 191 / 236 / 149 / 100 |
| ibex.minimal | pad | 40, 678 580, 1.292, 0 | 18 033, 16 | 709, 136 949 | 219 / 243 / 145 / 99 |
| ibex.minimal | pad and static demand | 18, 697 872, 1.329, 7 339 | 13 200, 13 | 723, 139 151 | 211 / 255 / 151 / 104 |
| ibex.minimal | pad, static demand, no reserve | 22, 643 822, 1.226, 0 | 12 606, 23 | 680, 132 571 | 179 / 229 / 151 / 113 |
| cv32e40p.default | fraction | 19, 834 506, 1.250, 0 | 19 659, 22 | 884, 181 860 | 247 / 308 / 196 / 130 |
| cv32e40p.default | pad | 31, 870 295, 1.304, 0 | 22 407, 14 | 909, 187 511 | 276 / 314 / 187 / 128 |
| cv32e40p.default | pad and static demand | 16, 889 025, 1.332, 8 328 | 16 521, 10 | 921, 189 447 | 265 / 329 / 190 / 134 |
| cv32e40p.default | pad, static demand, no reserve | 20, 837 908, 1.255, 0 | 14 866, 27 | 884, 182 343 | 230 / 299 / 199 / 147 |

With the reserve 0.8 the static demand takes the first pass of the detailed router down by 27 % and 26 % against the pad rule and the passes to zero from 16 to 13 and from 14 to 10. It does not bring the final wire back to the fraction rule's: against the pad rule the wire grows by 1.9 % and 1.3 %, against the fraction rule by 6.4 % and 4.1 %. By layer the wire leaves `met1` (-3.8 % and -3.9 % against the pad rule) for `met2` to `met4` (+4 to +5 %). The cause is the capacity itself: the `met1` usable capacity of ibex.minimal falls from 358 098 to 242 409 um (the pins take 3.45 um of a track each, the fraction rule on the real pad footprint 2.15 um), the global router leaves 7 339 um of overflow spread over all five layers, not on tiles without capacity (100 `met1` edges have none and carry no demand), and the wire that cannot use `met1` near the pins goes up and detours (detour factor 1.292 to 1.329). A smaller unit shows the trade (ibex.minimal, cv32e40p.default; the reserve left off `met1` as above):

| Unit (tracks per pin) | first pass | passes to zero | final wire (mm) | `route.global` overflow kept |
|---|---|---|---|---|
| 0.125 | 17 659, 22 852 | 20, 27 | 701, 907 | 0 |
| 0.25 | 16 351, 21 262 | 14, 14 | 723, 927 | 0 |
| 0.5 (the paper's) | 13 200, 16 521 | 13, 10 | 723, 921 | 7 339 and 8 328 um |

The first pass falls as the unit grows and the wire does not fall with it, so no unit reaches the wire of the fraction rule (680 and 884 mm). The unit is the paper's 0.5: it gives the lowest first pass and the fewest passes, at the same wire as 0.25. With the static demand on top of the 0.8 reserve of `met1` (no reserve removed) the capacity of `met1` is 155 338 um, the final wire of ibex.minimal 747 mm and 24 563 um of overflow is left, so the reserve is not kept on that layer.

### The reserve

The sky130 kit plans without a capacity reserve (`route_reserve` of `bench/reference/synth.toml` is 1.0). A uniform reserve of 0.8 is the reference flow's capacity adjustment of 0.2 on every layer [@orfs-sky130hd-fastroute], and SPRoute 2.0 gives about 0.9 as the share left at low congestion [@sproute2-22]; neither derives the value from what it covers. A reserve measured on a capacity that counts neither the power stack pads nor the pins (ibex.minimal: first pass of the detailed router after 32 repair iterations from 3 009 to 2 413 violations at 0.4 % more global wire) does not carry over: with the pads blocked whole on `met2` and `met3` and the pins charged on `met1`, a reserve charges the same objects again, and the arms without it route with the wire of the fraction rule:

| Design | Reserve on the other layers | first pass, passes to zero | final wire (mm), vias | `route.global` iterations, overflow kept (um) |
|---|---|---|---|---|
| ibex.minimal | 0.8 | 13 200, 13 | 723, 139 151 | 18, 7 339 |
| ibex.minimal | 0.76 | 14 433, 14 | 748, 141 598 | 29, 11 168 |
| ibex.minimal | none | 12 606, 23 | 680, 132 571 | 22, 0 |
| cv32e40p.default | 0.8 | 16 521, 10 | 921, 189 447 | 16, 8 328 |
| cv32e40p.default | none | 14 866, 27 | 884, 182 343 | 20, 0 |

The arms with a reserve and the unit sweep above charge every pin of every net; the arms without a reserve charge the cell pins that need access only. Against the fraction rule (680 and 884 mm) the final wire is the same (680.0 against 679.9 mm, 883.9 against 884.4 mm) and the first pass of the detailed router 23 % and 24 % lower (16 344 and 19 659 for the fraction rule). The passes to zero are 23 and 27 (62 and 22 for the fraction rule, 16 and 14 for the pad rule): the first rows leave few violations and the last passes clear a tail of a few shorts and spacing violations between two nets, 140 nm squares of via metal, one of them with a supply net on `met2` at pass 30 of this arm; the fraction rule's tail is the same kind (nine of them from pass 34 to 55, four on nets of high fanout, `sc_hfn*`). ibex.full on the post-CTS placement, `route.global` only: overflow kept 6.9 um after 54 iterations against 58 654 um (pad rule, 26 iterations) and 254 422 um (pad and static demand with 0.8); demand 14.063 m and detour 1.289 against 14.667 m and 1.344 (pad rule) and 14.400 m and 1.320 (fraction rule); `met1` to `met5` use p95 0.953, 1.000, 1.000, 1.000, 1.000; iteration 0 violations of the pipeline 271 368 against 375 239 (pad rule) and 267 371 (pad and static demand with 0.8).

The metal of the signal vias does not give a value for it. In the routed DEF of ibex.minimal the metal pads of the signal vias, taken with the blocking rule of the capacity (a track is blocked where the pad grown by the bloat holds it strictly inside; the track a via sits on is not counted), block 32 % of the `met2`, 23 % of the `met3` and 12 % of the `met4` free track length of the capacity before the reserve (130 902 of 406 206 um, 58 175 of 251 212, 22 626 of 194 561); in the DEF after iteration 0 of ibex.full 31 %, 24 % and 14 % (2.30, 1.09 and 0.49 m of 7.44, 4.58 and 3.57 m). That is the share of 0.75 left on `met2` to `met4` and it is more than the reserve of 0.8, but a reserve of 0.76 gave the worst wire of the arms above (748 mm) and 11 168 um of overflow: the global router counts no via demand, and a reserve that stands for it spends the capacity before the wire needs it, where the detailed router moves its wire and vias together.

The whole flow (`bench corpus pnr`, sky130, 8 threads) with this capacity in the router against the flow without it, ibex.minimal and cv32e40p.default, final DRC zero in all four:

| Flow | place.global HPWL (DBU) | final wire (mm), vias | first pass, pass at zero | setup / hold WNS after route (ps) | route CPU / wall (s) |
|---|---|---|---|---|---|
| ibex.minimal, without | 479 412 952 | 679.4, 129 628 | 16 694, 37 | 239.6 / 131.2 | 2 062 / 644 |
| ibex.minimal, with | 479 412 952 | 678.5, 130 002 | 12 611, 30 | 239.6 / 131.2 | 1 573 / 497 |
| cv32e40p.default, without | 633 454 840 | 883.4, 178 095 | 19 885, 33 | 696.8 / 268.3 | 1 788 / 484 |
| cv32e40p.default, with | 633 454 840 | 882.0, 178 562 | 14 807, 36 | 696.8 / 268.3 | 1 563 / 320 |

The placement is the same bit for bit: `bench corpus identity` on ibex.minimal gives the same events and metrics at every step of the flow before the route, at 1 and 8 threads, but for the notes that name the reserve and the usable capacity of the router (`RTE0034`, `PLC0416`), and the routability passes of `place.global` are the same (13 inflation passes, RC 1.569 to 1.023, 15.55 % added area). The placement maps count the pads as shapes, so the routability passes read the capacity as they did; with the pads blocked whole there, they start at RC 1.679 and 2.166 (1.491 and 1.926 here), inflate by 21.2 % and 29.2 % of the movable area (9.4 % and 20.6 % here) and the HPWL rises by 7.1 % and 1.0 %.

On asap7 (cvfpu.fp32_fma, 6 218 cells, the placement of the flow, routed from `M2` to `M7`; the pins are on `M1`, so the charge lands on `M2`) the route of the build without the pin charge and the build with it give final DRC zero, a first pass of 4 226 and 4 275, 7 and 5 iterations, a final wire of 18 955 827 and 18 936 957 DBU and 58 661 and 58 472 vias. The evidence covers sky130 (three designs) and asap7 (one small design).

How well the map agrees with the violations (`bench place-eval --route 2` on the ibex.full placement: the Spearman rank correlation of the violations of the first pass per GCell with the use of the provider, and the band error, see the [global routing](/design/routing/global-routing/) page). The first three rows are scored with the reserve 0.9, the last with the kit's 1.0 (`bench place-eval` gives the kit reserve to `route.estimate` and `route.global`):

| Arm | iteration 0 violations | `route.global` Spearman, band error | `route.estimate` Spearman, band error | `place.rudy` Spearman, band error |
|---|---|---|---|---|
| fraction | 322 569 | 0.450, 1.070 | 0.434, 1.103 | 0.401, 1.303 |
| pad | 335 164 | 0.451, 1.072 | 0.401, 1.132 | 0.370, 1.258 |
| pad and static demand | 258 911 | 0.497, 1.005 | 0.403, 1.066 | 0.374, 1.157 |
| pad, static demand, no reserve (final: cell pins only, placement maps as before) | 274 117 | 0.520, 0.975 | 0.448, 1.058 | 0.398, 1.256 |

The map of the global route ranks the GCells best without the reserve (the last row is the baseline of the placement maps), and the violations per GCell at a global use below 0.6, 0.6 to 0.7, 0.7 to 0.8, 0.8 to 0.85 and above are 0.58, 1.37, 3.19, 6.54 and 12.75 (0.99, 2.28, 5.17, 9.91 and 18.65 for the pad rule). The iteration 0 violations by rule and layer in the last row: `met1` shorts 99 083 and spacing 24 791, `met2` 84 852 and 20 308, `met3` 13 045 and 9 680, `met4` 14 017 and 6 569: the `met1` shorts are the fewest of the arms, the upper layers have more of them than with the reserve, as the wire is freer to go up. The rows before the last are scored with the pin set of their time (every pin of every net) and, as said above, the first three with the reserve 0.9.

*ibex.full, one placement, the first three arms of the scorer.* `route.global` on the post-CTS placed DEF, then `bench place-eval --route 2` (iteration 0 of `route.detailed`) for the pad rule and for the pad rule with the static demand (reserve 0.8 in the pipeline, 0.9 in the scorer).

| ibex.full | pad | pad and static demand |
|---|---|---|
| usable capacity `met1` (um) | 6 347 465 | 4 900 953 |
| `route.global` overflow kept (um) | 58 653.9 (26 iterations) | 254 422.1 (17 iterations, stopped on no gain) |
| overflow `met1` / `met2` / `met3` / `met4` / `met5` (um) | 14 355 / 13 852 / 12 791 / 14 710 / 2 946 | 65 893 / 70 812 / 57 368 / 47 740 / 12 610 |
| use p95 `met1` / `met2` / `met3` / `met4` / `met5` | 1.000 / 1.000 / 0.973 / 1.042 / 0.626 | 1.111 / 1.112 / 1.094 / 1.094 / 1.255 |
| demand (m), detour factor | 14.667, 1.344 | 14.553, 1.334 |
| iteration 0 violations (`place-eval`) | 335 164 | 258 911 (-22.8 %) |
| `met1` shorts / spacing | 197 442 / 33 082 | 114 101 / 25 865 |
| `met2` shorts / spacing | 68 686 / 17 717 | 73 321 / 20 497 |
| `met3` shorts / spacing | 5 867 / 6 100 | 7 906 / 8 308 |
| `met4` shorts / spacing | 3 170 / 1 385 | 5 525 / 2 163 |
| violations per GCell at global use below 0.6, 0.6 to 0.7, 0.7 to 0.8, 0.8 to 0.85, from 0.85 | 0.99, 2.28, 5.17, 9.91, 18.65 | 0.44, 0.87, 1.75, 3.11, 6.46 |
| iteration 0 violations (this pipeline), `met1` | 375 239, 270 906 | 267 371, 157 729 |

The `met1` shorts fall by 42 % and the `met1` spacing by 22 %, and the violations of a GCell at a given global use fall to a third. The upper layers get 7 to 74 % more violations, as the wire that left `met1` lands there.

Mean `met1` violations per tile by pins per tile, at a `met1` use (demand over the tile's usable capacity) from 0.9 to 1.0 and above 1.0 (the tiles with 16 or more pins; fewer than 4 pins in brackets):

| | pad | pad and static demand |
|---|---|---|
| use 0.9 to 1.0, 16 or more pins (up to 3 pins) | 15.6 (0.8) | 3.1 (0.8) |
| use above 1.0, 16 or more pins (up to 3 pins) | 21.0 (1.1) | 7.0 (1.4) |
| use 0.8 to 0.9, 16 or more pins (up to 3 pins) | 10.0 (0.5) | 2.9 (0.4) |

The rise of the violations with the pins at equal use is gone for the tiles up to 1.0 and a third as steep above it. The overflow of the global router is four times that of the pad rule (the use of the global router goes above 1 on every layer at the 95th percentile), and the demand of `met5` rises on its own: the wire that has left `met1` and `met2` goes up as far as it can.

## What would change it

- Access points per tile in place of pin counts in the reserve of the router (`route.estimate.reserve_*`), if they predict the detailed router's shorts better.
- A per-layer demand from pattern routing (`route.estimate`), compared layer by layer with this capacity; RUDY stays the baseline.
- A measurement on more designs that shows the pad rule costing the detailed router more than it saves (more `met1` shorts as on ibex.full, more passes as on ibex.minimal); the rule is then limited to the layers or the tiles where the stacks leave no pass, or the stacks themselves change (every second rail, narrower pads).
- A grid whose tiles are much larger than the pad recurrence: one lone pad in a tile of 100 um takes the track over 100 um, so the rule over-blocks wherever pads are rare or the tile is big. A measurement on such a grid (a coarse tile size, a design with few stacks) that shows this would limit the rule to the pad density per tile, or count the pad span instead of the tile.
- A unit between 0.125 and 0.5 of a track per pin, or a pin shape charge on the layers of the step, if a measurement shows a unit that keeps the first pass of the detailed router as low and the global router at zero overflow; or the shaped reserve of SPRoute 2.0 [@sproute2-22] (`route.estimate.reserve_min` below `reserve_max`, the kit sets both to 0.8) on the other layers, if it follows the pin density better than the uniform reserve.
- A spacing rule from the LEF spacing tables that matches the router's blocked tracks better than `p - w / 2`.
- A GCell size from the DEF or the measurement of the global routing page; the grid takes it unchanged.
