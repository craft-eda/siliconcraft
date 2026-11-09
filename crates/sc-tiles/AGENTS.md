# sc-tiles

## Purpose

Layer 3. The tile pyramid of a placed design: the grid (`grid.rs`), the tile encoding (`encode.rs`, `decode.rs`), the projection of a design to rectangles (`geometry.rs`), the parallel builder (`build.rs`) and the `.sctiles` archive (`container.rs`).

## Invariants

- A decoder never panics on input and never allocates by a count read from input: counts are checked against the bytes left and against `Limits`.
- Output is identical at any thread count: entries sort on a total key, tasks merge in child order.
- Coordinates are exact DBU (i32). Rasters are coverage, row 0 is the lowest y.
- Each (level, layer) is vector in every tile or raster in every tile, decided once for the whole design. At the finest level every layer is vector; a tile over the feature cap is reported, never truncated.
- Rasters are stored as 4-bit levels (two per byte) and read back as multiples of 17.
- Omitted data (no die, unplaced instance, missing master) is counted in `BuildReport::notes`.
