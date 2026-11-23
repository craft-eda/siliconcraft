# sc-grid

## Purpose

Layer 2, see `xtask/layers.toml`; may use `sc-kernel`, its same-layer exception. Owns the tile grid that placement and routing share and the routing capacity on it: the grid with one edge array per axis, uniform, from edges or coarsened, and the index type `Tile` (`tiles.rs`), free tracks per tile and layer from track patterns and blocking shapes, `CapacityMap` with its per-layer queries, coarsened views, the edge view `edges` and `derate` (a share of the free tracks per tile, 10 fractional bits, never above one), `coarsen_sum`, and the overflow of a demand map over it (`capacity.rs`), the routing layers of a design with their tracks and the shapes that block them (`layers.rs`), the ranking of tiles and the mean of the highest shares (`rank.rs`) and the codes (`codes.rs`). RUDY is in `sc-place`; the command `place.congestion` is in `sc-app`; the router (`sc-route`) builds on this crate.

- Depends on `sc-api`, `sc-core`, `sc-db` and `sc-kernel`. No engine and no timer.
- Codes use the prefix `GRD`, in `CODES`: `GRD0001` to `GRD0007` grid and track capacity, `GRD0011` to `GRD0017` routing layers and tracks from the design; later work takes more of `000x` and `001x`.
- Design page: `design/routing/grid-and-capacity.md`.

## Invariants

- Every algorithm cites a publication in its doc comment and on the design page (CUGR for the capacity per GCell, RUDY and ACE for the demand and the shares). A default comes from a publication or a named measurement; the tile size and the layer range are always the caller's.
- A coordinate belongs to the tile whose half-open span holds it, the upper edge of the area to the last tile. A uniform axis finds it by division, other axes by binary search; both agree (`the_axes_of_a_uniform_grid_match_the_search`).
- Capacity is integer: track positions and pieces in DBU, free length per tile exact in DBU, tracks in 1/256 (`TRACK_FRAC_BITS`) rounded down. `MAX_TRACKS` (2^23) keeps a tile's tracks in a `u32`; `MAX_PIECES` (2^28) bounds the pieces.
- A shape blocks a track where the shape grown by `bloat` holds the track line strictly inside; `layers.rs` sets `bloat = p - ceil(w / 2)` from the smallest pattern step (else the pitch) and the LEF width. Overlapping pieces of a track merge before they are subtracted.
- `CapacityMap::edges` is the edge view: tile `t` holds the smaller free tracks of `t` and the previous tile along the layer's tracks, 0 for the first of a row or column; one value per edge, same size as the map (`an_edge_holds_the_smaller_free_tracks_of_its_two_tiles`).
- Parallel work uses only `sc-kernel` building blocks, with fixed chunks; sums are integer or `tree_reduce`, ranking is `sort_by` (stable), so every map, statistic and shape list is the same at any thread count. Layers are built one at a time; the working memory of the capacity is that of one layer plus one row array per task. The serial parts are the track positions of a layer and the first track of each row of tiles (die side over the pitch and over the tile).
- `layer_use` is the use of one layer (demand over free track length per tile, tiles with capacity only): the peak and the 95th percentile, the smallest value that at least 95 percent of those tiles do not exceed. One value per tile in parallel, ranked with `rank_desc`, so it does not depend on the thread count (`layer_use_is_the_percentile_and_the_peak_over_the_tiles_with_capacity`).
- The shapes of `layers::blockers` are routing blockages, obstructions of placed instances and the metal of special segments and special vias, in table and row order per layer; pins and regular wiring do not block.
- `GRD0001` (no area), `GRD0002` (tile size or edges), `GRD0003` (too many tiles), `GRD0004` (track step), `GRD0005` (too many tracks), `GRD0006` (too many pieces), `GRD0007` (a layer of `CapacityMap::from_layers` of the wrong size), `GRD0011` (not a routing layer), `GRD0012` (layer range), `GRD0013` (no direction), `GRD0014` (note: tracks from the pitch), `GRD0015` (no tracks or pitch), `GRD0016` (note: special vias without shapes) and `GRD0017` (no tracks and the LEF pitch and offset make none) each mean one thing.
- The tracks of a layer come from `sc_db::tracks::tracks_of` (the design's patterns, else the floorplan's track rule on the LEF pitch and offset); never a second copy of the rule.
