# sc-blocks

## Purpose

Layer 2, see `xtask/layers.toml`; may use `craft-kernel`, its same-layer exception (`try_map_costed`, the parallel passes). Owns the floorplan constraint model over a hierarchy and its resolve into a floorplan part of the placement bundle, with no design database: the constraint file (`model.rs` types in microns, `file.rs` reading, format `sc.blocks` version 1, `dbu.rs` the form in database units), what fits a shape (`fit.rs`), the area of shapes under fixed nodes (`cover.rs`), the checked model (`check.rs`: block tree, placed shapes, orientations, routing, macro rules and arrays, every refused case with its own code), block shapes (`shape.rs`), macro arrays (`arrays.rs`) and `resolve` (`resolve.rs`: node boxes, moves with blocks, anchors, arrays, mirrored pin offsets, blockages, utilisation per block).

- Depends on `craft-api` (diagnostics), `sc-bundle` (the parts; `BlockKind`, `Routing` and the orientation codes are its types), `craft-core` (geometry, orientation maps, `hier_name` for every path test), `craft-kernel`, `serde` and `toml`.
- Codes use the prefix `BLK`, in `CODES`: `BLK0001` to `BLK0006` reading, `BLK0010` to `BLK0034` the model, `BLK0041` to `BLK0052` resolve, `BLK0060` to `BLK0072` notes and warnings.
- Format page: `formats/blocks.md`. Design page: `design/placement/blocks.md`.
- Test: `./dev cargo nextest run -p sc-blocks`.

## Invariants

- The reader classifies every key of every table (`model::keys`): an unknown key is `BLK0004` with its place. It reads at most `file::CAP` bytes and never sizes an allocation by a number of the file; macro array offsets are computed per place.
- No silent defaults: the three defaults of the format (block orientation `N`, island `count`, island orientation from the base part) are notes `BLK0060` to `BLK0062`. Absent `routing`, `density_cap` and `max_utilisation` state nothing and add nothing.
- Lengths of the file are microns in `_um` keys, as in the pin rule file, each a whole number of database units of the netlist part (`BLK0034`); the checks and resolve work in database units (`dbu.rs`). Areas are exact `u128` sums.
- Blocks and islands take the mirror set (`N`, `FN`, `FS`, `S`; `BLK0020` otherwise); nodes take any of the eight orientations, composed with `craft_core::geom::compose`, the one composition of the workspace, with a footprint swapped when turned. The maps are those of `craft_core::geom`.
- Paths are compared with `craft_core::hier_name` (`below`, `scopes`), never by string prefix.
- Parallel work grows with the design (clusters, nodes, pins) and runs through `craft_kernel::try_map_costed` over fixed chunks; results join in chunk order, so the output is the same at any thread count. The checks of the file are serial: they grow with the file.
- Resolve returns nothing when an error is found; the notes and warnings come with the result.
