# sc-tiles

## Purpose

Layer 3. The tile pyramid of a placed design: the grid (`grid.rs`), the tile encoding (`encode.rs`, `decode.rs`), the projection of a design to rectangles (`geometry.rs`), the parallel builder (`build.rs`) and the `.sctiles` archive (`container.rs`).

## Invariants

- A decoder never panics on input and never allocates by a count read from input: counts are checked against the bytes left and against `Limits`.
- Output is identical at any thread count: entries sort on a total key, tasks merge in child order.
- Coordinates are exact DBU (i32). Rasters are coverage, row 0 is the lowest y.
- Each (level, layer) is vector in every tile or raster in every tile, decided once for the whole design. At the finest level every layer is vector; a tile over the feature cap is reported, never truncated.
- Rasters are stored as 4-bit levels (two per byte), decoded as they are stored (`Raster`, never one byte a sample) and read back as multiples of 17. The builder keeps its own full coverage for the levels above.
- A layer is a kind and a technology index (`Layer { kind, tech }`, `Layer::NONE` for the placement kinds); the archive lists the technology layers of the library and the layers with content, and the archive checks its layer list against the technology table. Wires and vias use `sc_db::route_tables::seg_rect` rules and the shared `place_rect` and `turn_rect` transforms, never a transform of their own. A shape on a layer the library does not list keeps its index (`L<index>`) and is noted.
- A tile is stored as one blob per group (`Layer::group`: the technology layer for pins, obstructions, wires and vias, `PLACEMENT` for the rest); the directory is keyed by `(z, x, y, group)`, each blob has its own hash, `frames` holds the body of the batch route (strict group list, frames checked against the body, never sized by a length from input), the content id covers all, and the server serves `/v1/t/{cid}/{group}/{z}/{x}/{y}` (`group_name`/`parse_group`: `p` or the layer index, one spelling each). The representation rule and the deepening are per layer; the byte budget applies per blob.
- `zmax` grows (up to 16) while a tile holds more rectangles of a layer than the cap and each level lowers the largest tile; nothing is cut and no layer is a raster at the finest level.
- Omitted data (no die, unplaced instance, missing master, virtual segment, via without rectangles) is counted in `BuildReport::notes`.
- `hier.rs` is the hierarchy colour layer of a tile (format v1): the cells and macros with a class (bits 0 to 3 the hue plus one, bit 4 a cell of a selected hierarchy, bit 5 a cell outside a selection, bit 7 a macro) or the bins of a raster of 256 by 256 with the class that owns most of each bin and its cover. It is made on request by `sc-app`, never stored in the archive; the decoder never panics and never allocates by a count from the input.
- `heat.rs` is the route map layer of a tile (format v1): the capacity and the demand of the routing grid per `GCell` and layer, as the blocks of `factor` by `factor` `GCell`s (`factor` is one number for a level, set by the server, aligned to column and row 0) whose lower left corner is in the tile, with summed values and the overflow carried per `GCell` and layer and summed (the edges of the span are in the tile). `value_of` is the one definition of use (thousandths, at most `USE_CAP_PERMILLE`), overflow and demand. It is made on request by `sc-app` (`route_map`), never stored in the archive; the decoder never panics and never allocates by a count from the input (`malformed_input_is_an_error_and_never_a_panic`).
