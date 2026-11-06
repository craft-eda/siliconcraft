---
title: Grid and capacity
description: The tile grid that placement and routing share, the routing capacity per tile and layer from tracks and blockages, and the overflow of a wire demand over it.
---

## Decision

**One crate for the grid and the capacity.** `sc-grid` (layer 2, on `sc-db` and `sc-kernel`) holds the tile grid, the routing capacity per tile and layer, the overflow of a demand map over it, and the ranking of tiles. Placement (`sc-place`, RUDY on the grid) and routing (`sc-route`, the GCells of `route.estimate` and `route.global`) are both layer 3 and may not depend on each other, so the grid they share is below them. The reading of routing layers, tracks and blocking shapes from the database is in the crate too, so the estimate and the router read them the same way.

**The grid** (`TileGrid`) is one sorted array of tile edges per axis, in DBU, as the [global routing](/design/routing/global-routing/) page asks: a uniform grid (tiles of one size from the lower-left corner of the die, the last column and row clipped), a grid from edges (DEF `GCELLGRID` with several patterns) and a coarsened grid (`coarsen(fx, fy)` merges every `fx` columns and `fy` rows, the last group taking what is left) are one type. A coordinate belongs to the tile whose half-open span holds it, the upper die edge to the last tile; a uniform axis finds it by division, other axes by binary search on the edges. Distances are differences of edges. A tile is one index type, `Tile` (`u32`, row by row), at most 2^24 tiles. RUDY [@rudy07] needs tiles of one size (its nine blocks per net have one share each), so `place.rudy` refuses a grid that is not uniform (`PLC0906`).

**Capacity.** The capacity of a tile on a layer is the number of the layer's tracks in its preferred direction that cross the tile, each counted by the part of its length in the tile that no shape blocks: the free track length over the tile's length along the tracks, in fixed point of 1/256 track (`u32`). This is the GCell capacity of CUGR [@cugr20]: tracks per GCell, with blockages taking away what they cover, and the fixed point of the global routing page.

- **Tracks** are the design's track patterns (DEF `TRACKS`) on the layer in its preferred direction, clipped to the die, each position once. A layer without them takes tracks every `PITCH` from `OFFSET` of the technology LEF over the die, with the note `GRD0014`. A layer with neither is `GRD0015`, a layer without a horizontal or vertical direction `GRD0013`.
- **Layers** are the routing layers from `min_layer` to `max_layer` in library order (no default: `bench place-eval` passes the routing layers of the platform). A name that is not a routing layer is `GRD0011`, a range in the wrong order `GRD0012`.
- **Blocking shapes** are the routing blockages on the layer, the obstruction shapes of every placed instance (with its orientation), and the special wiring: the metal of special segments (a path is its centre line widened by half the width, with no default end extension) and of special vias (the shapes of the via definition, turned about the via origin). Pins and regular wiring do not block; pin access is a separate reserve.
- **The blocking rule.** A wire of the layer's default width `w` on a track of pitch `p` keeps `p - w` from the wire on the next track, so it keeps that distance from a shape when its centre line is at least `p - w / 2` from the shape. A shape blocks a track over the part of the track where the shape, grown by `p - ceil(w / 2)` on every side, holds the track's line strictly inside. `p` is the smallest step of the layer's patterns, else the pitch. The rule comes from the LEF definitions of `PITCH` and `WIDTH`; no spacing table is read.

**Overflow** is the demand of a tile above its free track length summed over the layers, in um. The demand is RUDY [@rudy07], which spreads each net's half-perimeter wirelength over its box; it is one map for all layers, so it is compared with the sum of the layers. `place.congestion` reports the capacity per layer (tracks, shapes, free and blocked length), the total and peak overflow, the overflowed tiles, the peak utilisation (demand over capacity) and the mean utilisation of the 0.5, 1, 2 and 5 percent of the tiles with the highest one (the shares of ACE [@glare12], over utilisation here). A tile with demand and no capacity is counted apart and left out of the utilisation. `map_out` writes every tile (corner, demand, capacity, free tracks per layer) as tab-separated text.

**Interfaces for routing.** `CapacityMap` answers per layer and tile: free tracks (`tracks`), the tile's length along them (`along`) and the free length (`length`), and the free length of a tile over all layers (`lengths`). `CapacityMap::coarsen` gives the capacity on the coarse grid: a coarse tile holds the free length of its fine tiles, counted again in tracks of its own length, so merging across the tracks adds tracks and merging along them averages the free fraction. `coarsen_sum` sums a map whose values add (demand, overflow) onto the same coarse grid. `Demand` is any fixed-point map in DBU of wire with its fractional bits, so a per-layer wire demand of a router is compared the same way as RUDY.

**Arithmetic and parallel work.** Every value is an integer: track positions, pieces, free length per tile in DBU, then tracks in 1/256, rounded down (at most 1/256 track per tile and layer is lost). Per layer, one parallel pass over the shapes finds the tracks each one covers by binary search; a scan over chunks of shapes gives each shape's offset, and the pieces (track, span along it) are written by index in parallel and sorted with the stable parallel sort. Then the tiles are filled one row of tiles across the tracks at a time, in parallel chunks of rows: a row reads its tracks and their pieces, merges the pieces of each track (overlapping shapes block once), and subtracts each merged piece from its first and last tile directly and from the whole tiles between them through a difference array along the row, so a piece costs O(1) whatever its length. A layer with vertical tracks is filled by tile columns and transposed in parallel. The shapes come from one parallel pass per table in fixed chunks, joined in chunk order and grouped by layer with the stable sort, so they are in table and row order at any thread count. The map, the statistics and the map file have the same bytes at any thread count. Expanding the track positions and finding the first track of each row of tiles are serial: linear in the tracks of one layer and the rows of the grid (the die side over the pitch and over the tile), small next to the shapes and the tiles.

Memory: the map is 4 bytes per tile and layer. A layer is built at a time and takes the track positions (4 bytes each, at most 2^23), 24 bytes per shape for its covered tracks and offset, 12 bytes per piece (at most 2^28), 8 bytes per tile for the free length (16 for a vertical layer, with the transpose) and one row array of 8 bytes per tile column per running task. The shapes of all layers are 20 bytes each while they are grouped and 16 after. Only the row arrays grow with the thread count.

**No crate was taken.** The grid is index arithmetic on two edge arrays, and the capacity is interval merging and prefix sums over integer arrays, which the parallel building blocks of `sc-kernel` already give. A grid crate (`grid`, `ndarray`) gives a dense 2-D array but neither the clipped and coarsened tile geometry nor the integer capacity model; an interval-tree crate would replace the sort and merge of each track's pieces at a higher cost per piece.

## Evidence

The four serial_link sky130 placements of [placement scoring](/benchmarks/place-eval-method/), scored by `bench place-eval --check-openroad` on tiles of 6.9 um over `met1` to `met5`. Lengths are in um, utilisation is demand over free track length; OpenROAD's numbers are its `global_route` usage and capacity per GCell with the platform setup [@orfs-sky130hd-fastroute], summed over the same layers, and the rank correlation is over the GCells, our tiles summed onto them.

| Placement | Demand | Capacity | Overflow (tiles) | Peak utilisation | Top 1 % | OpenROAD overflow | OpenROAD peak | Rank correlation |
|---|---|---|---|---|---|---|---|---|
| Our flow | 303 866.1 | 2 084 324.8 | 10.3 (1) | 1.029 | 0.755 | 0 | 0.926 | 0.810 |
| ORFS without repair | 191 365.9 | 1 616 504.8 | 0 (0) | 0.514 | 0.375 | 0 | 0.857 | 0.617 |
| ORFS with repair | 215 521.1 | 1 616 477.3 | 0 (0) | 0.527 | 0.396 | 0 | 0.836 | 0.647 |
| Our placer on the ORFS design | 212 226.3 | 1 616 517.1 | 0 (0) | 0.640 | 0.523 | 0 | 0.907 | 0.873 |

None of the four overflows in OpenROAD's global route; ours has one tile of 10.3 um at the bottom edge of our floorplan, where its I/O pins sit and RUDY puts the densest demand (page [wire demand](/design/placement/wire-demand/)). The rank correlation is limited by the demand, not by the capacity: over the same GCells, our demand alone against OpenROAD's usage ranks at 0.81, 0.56, 0.59 and 0.86, close to the utilisation, while our capacity against OpenROAD's ranks at only 0.25 to 0.46, because OpenROAD derates every layer by the same 20 % and its capacity varies little over the die (coefficient of variation 0.014 against our 0.08 on the ORFS placements, where the power stripes and rails block). The ORFS placements are the least congested (OpenROAD peak usage 0.84 to 0.86 of capacity, our peak utilisation about 0.52), where RUDY's box spreading ranks worst against routed wires.

**Cost at 1 and N threads.** `orfs-repair` (15 229 cells, 72 by 72 tiles, five layers, the power grid in its special nets), each step one `sc run --from S --to S` from the placed run under `bench corpus measure`, five runs each interleaved, median, main (`1f47bc4e`) against this change back to back on a 28-core host at a load average of 81 to 86 (other jobs on the host).

| Run | Threads | Step (ms, `live.jsonl`) | CPU (s, process) | Peak RSS (MiB) |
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

**Tests.** `sc-grid` `tests/it/`: track counting and clipping (`tracks_are_clipped_to_the_die_and_counted_once`, errors `GRD0004` and `GRD0005`), free length by tile length (`free_tracks_fill_each_tile_by_its_length`, a track on a tile edge in the tile above), the blocking rule (`a_shape_blocks_the_tracks_inside_it_grown_by_the_bloat`: edge on the track, exactly the bloat away), whole tiles, the narrow last tile and clipping (`long_shapes_cross_whole_tiles_and_the_narrow_last_one`), merging (`overlapping_shapes_block_a_track_once`), vertical layers (`vertical_tracks_fill_tile_columns`), the map in tracks (`the_map_counts_free_tracks_per_layer`, rounding down to 1/256), coarsening (`coarse_views_keep_the_free_length`), overflow and its statistics (`overflow_is_demand_above_the_free_length`, ties), the brute-force count at any thread count, the grid (uniform, from edges, coarsened, the search against the arithmetic), the ranking, and the tracks from the pitch. `sc-app` `tests/it/place_congestion.rs`: the 20-cell sky130 DEF with a routing blockage, a power stripe and a via, by hand (`tracks_minus_blockage_and_stripe_by_hand`, 30 and 32 free `met2` tracks less a via, 14 of 16 `met3` tracks from the pitch with the note), cell obstructions, the layer errors, the map at 1 and 8 threads.

Mutations that fail them: the first track inside the die rounded down, a track on the grown edge taken as blocked, no whole-tile count, a merge that drops a contained piece, 7 fractional bits, overflow without the floor at 0, the coarse length along the wrong axis, a tile without capacity ranked, the first track of a row by `<=`, the edge search by `<=`, no closing edge of a coarse axis, shares rounded down, no bloat, no special segments, no special vias, no obstructions, no blockages, the first pitch track always one pitch on.

## What would change it

- A measured pin-access reserve (pin counts or access points per tile) that raises the rank correlation with the router on the pinned designs: it joins as one more deduction.
- A per-layer demand from pattern routing (`route.estimate`), compared layer by layer with this capacity; RUDY stays the baseline.
- A spacing rule from the LEF spacing tables that matches the router's blocked tracks better than `p - w / 2`.
- A GCell size from the DEF or the measurement of the global routing page; the grid takes it unchanged.
