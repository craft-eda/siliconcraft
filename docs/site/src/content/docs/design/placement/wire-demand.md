---
title: Wire demand
description: place.rudy, the RUDY wire-demand map of a placed design on a tile grid over the die, and the density summary it reports.
---

## Decision

`place.rudy` measures the wire demand of the committed placement on a grid of square tiles over the die, by RUDY [@rudy07]. It is a first routability signal: demand only; `place.congestion` sets it against the routing capacity (page [grid and capacity](/design/routing/grid-and-capacity/)). A routing estimate (`route.estimate`, page [routing estimate](/design/routing/estimate/)) replaces it as the signal once it exists; RUDY then stays as its baseline.

**The model.** Each net spreads its wire evenly over the bounding box of its pins. A net with box width `w` and height `h` has the wire density `(w + h) / (w h)` inside the box, its half-perimeter wirelength over the box area [@rudy07]. The demand of a tile is the integral of the summed densities over the tile, in length of wire:

`D(t) = sum over nets n of (w_n + h_n) * area(box_n ∩ t) / (w_n h_n)`

So the demand of all tiles is the half-perimeter wirelength, and `total_um` of the output equals `place.check`'s `place.hpwl.um` up to rounding. A pin sits where `place.check` puts it (the centre of the master pin shapes, with the orientation applied).

- **Flat boxes.** The paper's density has no value when all pins lie on one line (`w = 0` or `h = 0`). The overlap area splits by axis, `area(box ∩ t) / (w h) = (overlap in x / w) (overlap in y / h)`, and each share has a limit as its side goes to 0: 1 in the column that holds the line, 0 elsewhere. So the wire of a flat net lies along its line. A line on a tile edge belongs to the tile above it (or to the right), the side the limit comes from; a line on the upper or right edge of the die belongs to the last row or column. A net with one pin, or all pins on one point, has no wire.
- **Tiles.** Square tiles of `tile_um` microns, rounded half to even to whole database units, from the lower-left corner of the die. The last column and row are clipped to the die, so they can be narrower. `tile_um` has no default: no published source gives a tile size for our floorplans, and the GCell size of the routing estimate (`route.gcell.tracks` tracks, page [global routing](/design/routing/global-routing/)) is not measured yet. The grid type is `sc_grid::TileGrid`, which the capacity map shares (page [grid and capacity](/design/routing/grid-and-capacity/)); RUDY needs tiles of one size and refuses a grid that is not uniform (`PLC0906`).
- **Summary.** Tiles are ranked by density, demand over tile area, in um of wire per square um, so a narrow edge tile is not ranked low for its size (the ranking and the shares are `sc_grid::rank`, shared with the overflow statistics). The output gives the peak density and its tile, and the mean density of the densest 0.5, 1, 2 and 5 percent of the tiles (the shares of ACE [@glare12], taken over demand density here, not over congestion; a share is rounded up to whole tiles, at least one). Metrics: `place.rudy.peak`, `place.rudy.top_0_5`, `place.rudy.top_1`, `place.rudy.top_2`, `place.rudy.top_5` and `place.rudy.total_um`.
- **Errors.** No die (`GRD0001`), a tile below one unit (`GRD0002`), a grid of more than 2^24 tiles (`GRD0003`), a pin outside the die (`PLC0904`, the box would leave the grid) and a demand beyond fixed point (`PLC0905`).

**Arithmetic and parallel work.** Coordinates are doubled, as for the exact wirelength, so a pin on a half unit is exact. Along each axis a box covers a first column, a run of whole columns and a last column, with a constant share on each (only the last column of the grid is narrower, and it can only be the last column of a box). So a net adds at most nine constant blocks of tiles. Each block value is the exact rational `(w + h) ox oy / (w h)`, rounded half to even to 2^-16 of a database unit, and goes into a two-dimensional difference array in four integer additions. The nets are processed in parallel chunks (`for_chunks_mut`) that add into one `FixedAccum`. Two prefix passes, whole rows then whole columns, each in parallel chunks, and a transpose give the map. Integer addition does not depend on order, so the map has the same bits at any thread count. The density summary sorts the tiles with the stable parallel sort and averages each share with the fixed-tree reduction. The cost is O(pins) for the boxes plus O(tiles) for the sums, whatever the box sizes: a net over the whole die costs as much as a net of two neighbours.

Memory: the boxes (32 bytes per net), the per-net lengths (8 bytes per net) and two arrays of 8 bytes per tile at a time (the difference array of `(nx + 1)(ny + 1)` entries and one of the prefix passes), on top of the placement model. None of it depends on the thread count.

**Where it lives.** In `sc-place` (`rudy.rs`) on the grid of `sc-grid`, next to the placement model that gives the pin positions with orientations, and the exact wirelength it shares its conventions with. There is no routing crate yet, and `sc-steiner` has no database or pin model. The command is in `sc-app` (`place/rudy.rs`). No crate was taken: RUDY is a sum over boxes and needs nothing beyond the parallel building blocks of `craft-kernel`.

## Evidence

The serial_link sky130 placements (die about 500 um square). `orfs-3_2` is the reference flow's own placement; `ours` is our flow on our netlist; `orfs` is our flow on the reference netlist; `pins` is our flow on the reference floorplan and pins. HPWL is `place.check`; densities are um of wire per square um.

Release build of `01f9e974` plus this change; each DEF read with `io.read_placed_def`, then `place.check` (`require = report`) and `place.rudy`.

| Placement | HPWL (um) | Tile (um) | Grid | Peak | Peak tile (um) | Top 0.5 % | Top 1 % | Top 2 % | Top 5 % |
|---|---|---|---|---|---|---|---|---|---|
| `orfs-3_2` | 233 406.4 | 10 | 50 x 50 | 3.77 | (280, 480) | 3.09 | 2.83 | 2.55 | 2.22 |
| `orfs-3_2` | | 5 | 100 x 100 | 4.23 | (280, 485) | 3.25 | 2.98 | 2.71 | 2.36 |
| `ours` | 304 069.4 | 10 | 52 x 52 | 6.75 | (210, 0) | 6.02 | 5.41 | 4.55 | 3.63 |
| `ours` | | 5 | 104 x 104 | 13.76 | (210, 5) | 10.87 | 8.16 | 6.05 | 4.23 |
| `orfs` | 291 439.4 | 10 | 50 x 50 | 4.98 | (370, 130) | 4.12 | 3.85 | 3.53 | 3.13 |
| `orfs` | | 5 | 100 x 100 | 5.63 | (370, 135) | 4.28 | 4.00 | 3.67 | 3.22 |
| `pins` | 219 064.9 | 10 | 50 x 50 | 5.25 | (490, 350) | 4.55 | 4.30 | 3.94 | 3.28 |
| `pins` | | 5 | 100 x 100 | 5.67 | (490, 350) | 4.58 | 4.28 | 3.92 | 3.31 |

`total_um` equals the HPWL of `place.check` to 0.01 um on every row. The reference placement has the lowest densities of the four. The peak of `ours` is at the bottom edge of the die, where the I/O pins of our floorplan sit, and doubles from 10 to 5 um tiles, so it is a few tiles of dense pin wiring; the peaks of `orfs` and `pins` are inside the core or at the right edge and change little with the tile.

**Cost at 1 and N threads.** bigblue4 of ISPD 2005 (2 177 353 objects, 2 229 886 nets) after `place.global`, the largest placement this build can resume (the placed corpus checkpoints of other builds fail the step hash). Each step is one `siliconcraft run --from S --to S` from the placed checkpoint, under `bench corpus measure` (process tree CPU time and `ru_maxrss`), tiles of 10 um (3219 x 3233 = 10.4 million tiles), 28 cores, back to back: `place.check` on main (`01f9e974`) and on the branch, then `place.rudy` on the branch, first at 1 then at 28 threads.

| Run | Threads | Wall (s) | CPU (s) | Peak RSS (GiB) | Step (s, `stream.jsonl`) | Load average before |
|---|---|---|---|---|---|---|
| main `place.check` | 1 | 18.0 | 16.8 | 7.81 | 3.57 | 39.96 30.93 24.22 |
| branch `place.check` | 1 | 23.0 | 20.8 | 7.80 | 3.33 | 46.66 32.90 25.01 |
| branch `place.rudy` | 1 | 19.5 | 18.0 | 7.81 | 3.44 | 67.90 39.00 27.20 |
| main `place.check` | 28 | 14.7 | 14.6 | 7.80 | 2.03 | 77.41 43.35 28.90 |
| branch `place.check` | 28 | 13.6 | 13.3 | 7.81 | 2.41 | 64.18 42.14 28.74 |
| branch `place.rudy` | 28 | 15.4 | 17.6 | 7.81 | 2.33 | 52.58 40.64 28.46 |

The process time is the read of the checkpoint (about 12 to 20 s of it) and the step is mostly the placement model, which both steps build: `place.rudy` costs what `place.check` costs within the noise of a host at load 40 to 78, at 1 and at 28 threads, and the peak resident set is the same in all six runs (the checkpoint read sets it; the map's own arrays are about 170 MB and the boxes about 90 MB). The map and every number of the output are equal at 1 and 28 threads. `total_um` is 758 118 112.6 against an HPWL of 758 118 277 (2e-7 apart). On the serial_link `orfs-3_2` flow (load, DEF, check, and `place.rudy` at 5 um on the branch) all six runs take 0.31 to 0.41 s and 83 to 84 MB at load 40.6.

**Tests.** `sc-place` `tests/it/rudy.rs`:

- Hand-computed nets: a box over four tiles (`a_box_over_four_tiles_splits_by_area`), the whole die (`the_whole_die_spreads_evenly_and_rounds_half_to_even`), whole middle columns and a narrow last column (`the_middle_tiles_and_a_narrow_last_tile`), a box ending on a tile edge (`a_box_ending_on_a_tile_edge_leaves_the_next_tile`), flat boxes on edges, a point and a missing box (`a_flat_box_is_a_line_in_the_upper_tile`), sums (`nets_add_up`), ties rounding to even (`a_tie_rounds_to_even`), pins at their centres in a model (`the_model_puts_pins_at_their_centres`).
- Errors: `grid_refuses_bad_sizes`, `a_box_outside_the_grid_is_an_error`, `a_pin_outside_the_die_names_its_object`.
- Summary: `statistics_take_the_densest_tiles` (shares of 1, 2, 4 and 10 of 200 tiles), `a_narrow_tile_is_denser`, `ties_take_the_first_tile`.
- `rudy_is_thread_invariant_and_keeps_the_wirelength`: 20 000 cells at fixed pseudo-random places on tiles of 13 by 9, the same map at 1, 2 and 8 threads, and the total within 1e-4 of the HPWL.
- Mutations that fail them: the tile of a coordinate on an edge taken from below, no middle run, ties rounded up, one fractional bit too many, ties in the summary taken from the last tile, no check of the upper die edge (boxes and pins), the outside count fixed at 1, shares rounded down, last tile not clipped, a missing corner of the difference array. The last column of a box taken as `floor` instead of `ceil - 1` is equivalent (it adds empty blocks only).
- `sc-app` `place/rudy.rs`: the tiny Bookshelf design by hand (18 and 35 DBU of wire on two tiles of 10, peak 0.35), the rounding of `tile_um`, `GRD0001`, `GRD0002` and the contract. A grid that is not uniform is `PLC0906` (`a_grid_that_is_not_uniform_is_refused`).

## What would change it

- A routing estimate whose overflow map predicts the global router's overflow better than RUDY on the pinned designs: it then becomes the routability signal and RUDY stays as its baseline.
- A tile size from the GCell grid of the routing estimate, once it exists; demand and capacity are already on one grid type.
- A published refinement of RUDY (for example pin density or a Steiner-based length per net in place of the half perimeter) that correlates better with routed congestion on the same designs.
