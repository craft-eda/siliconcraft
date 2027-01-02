//! The diagnostic codes of this crate. Ranges: `GRD000x` tile grid and track capacity,
//! `GRD001x` routing layers and tracks from the design, `GRD002x` the resource model and RUDY.

use craft_api::diag::{Code, CodeInfo};

/// There is no area to lay a tile grid on.
pub const NO_TILE_AREA: Code = Code::error("GRD0001");
/// The tile size is out of range.
pub const TILE_SIZE: Code = Code::error("GRD0002");
/// The tile grid would have more tiles than the cap.
pub const TOO_MANY_TILES: Code = Code::error("GRD0003");
/// A track pattern of several tracks has a step below 1.
pub const BAD_TRACK_PATTERN: Code = Code::error("GRD0004");
/// A layer has more tracks in the area than the cap.
pub const TOO_MANY_TRACKS: Code = Code::error("GRD0005");
/// The blocking shapes of a layer cover more track pieces than the cap.
pub const TOO_MANY_PIECES: Code = Code::error("GRD0006");
/// A layer given to `CapacityMap::from_layers` does not have one value per tile.
pub const LAYER_SIZE: Code = Code::error("GRD0007");
/// A layer named for the capacity is not a routing layer of the library.
pub const NOT_A_ROUTING_LAYER: Code = Code::error("GRD0011");
/// The lowest routing layer of the capacity is above the highest.
pub const EMPTY_LAYER_RANGE: Code = Code::error("GRD0012");
/// A routing layer of the capacity has no horizontal or vertical preferred direction.
pub const NO_LAYER_DIRECTION: Code = Code::error("GRD0013");
/// A routing layer has no tracks in its preferred direction; its tracks come from the pitch.
pub const TRACKS_FROM_PITCH: Code = Code::note("GRD0014");
/// A routing layer has no tracks in its preferred direction and no pitch.
pub const NO_TRACKS: Code = Code::error("GRD0015");
/// Some special vias have no shapes to block with.
pub const VIA_WITHOUT_SHAPES: Code = Code::note("GRD0016");
/// A routing layer has no tracks in its preferred direction and its LEF pitch and offset make
/// none over the area.
pub const NO_DEFAULT_TRACKS: Code = Code::error("GRD0017");

/// A per-tile array given to the resource model does not have one value per tile.
pub const MODEL_SIZE: Code = Code::error("GRD0021");
/// A coarsening factor of the resource model is 0.
pub const COARSEN_FACTOR: Code = Code::error("GRD0022");
/// A net box of the RUDY provider leaves the tile grid.
pub const RUDY_OUTSIDE: Code = Code::error("GRD0023");
/// The wire of the nets is beyond the fixed-point range of the RUDY demand.
pub const RUDY_TOO_LARGE: Code = Code::error("GRD0024");
/// The RUDY provider is given a grid that is not uniform.
pub const RUDY_NOT_UNIFORM: Code = Code::error("GRD0025");

/// Every code of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: LAYER_SIZE,
        summary: "capacity layer of the wrong size",
        explanation: "A layer handed to `CapacityMap::from_layers` has another number of values than the grid has tiles. Severity: error.",
    },
    CodeInfo {
        code: NO_TILE_AREA,
        summary: "no area for the tile grid",
        explanation: "A tile grid covers the die, and the design has no die area or its die area is empty. Make one with `floorplan.init` or read a DEF with `DIEAREA`. Severity: error.",
    },
    CodeInfo {
        code: TILE_SIZE,
        summary: "tile size out of range",
        explanation: "The tile width and height must be whole database units of at least 1 that fit 32 bits. A size in microns is rounded to the nearest unit, half to even, and the message gives the size asked for and the size it rounds to. Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_TILES,
        summary: "too many tiles",
        explanation: "The die divided by the tile size gives more tiles than the cap of 2^24 (`tiles::MAX_TILES`), which bounds the memory of a map. The message gives the columns and rows. Use larger tiles. Severity: error.",
    },
    CodeInfo {
        code: BAD_TRACK_PATTERN,
        summary: "track pattern with a step below 1",
        explanation: "A track pattern of more than one track needs a step of at least one database unit between its tracks. The message gives the pattern. Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_TRACKS,
        summary: "too many tracks on a layer",
        explanation: "The track patterns of one routing layer put more tracks inside the die than the cap of 2^24 (`capacity::MAX_TRACKS`), which bounds the memory of the track positions. Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_PIECES,
        summary: "too many blocked track pieces on a layer",
        explanation: "Every blocking shape covers some tracks of its layer, one piece per track, and the shapes of one layer cover more pieces than the cap of 2^28 (`capacity::MAX_PIECES`), which bounds the memory of the capacity map. Severity: error.",
    },
    CodeInfo {
        code: NOT_A_ROUTING_LAYER,
        summary: "not a routing layer",
        explanation: "The lowest and highest layers of the capacity must name routing layers of the loaded library. The message gives the name and, when the library has it, its kind. Severity: error.",
    },
    CodeInfo {
        code: EMPTY_LAYER_RANGE,
        summary: "lowest routing layer above the highest",
        explanation: "The capacity takes the routing layers from the lowest to the highest in library order, and the lowest given comes after the highest. Severity: error.",
    },
    CodeInfo {
        code: NO_LAYER_DIRECTION,
        summary: "routing layer without a horizontal or vertical direction",
        explanation: "The capacity of a layer counts its tracks in the preferred direction, and the layer has no `DIRECTION`, or a diagonal one. Severity: error.",
    },
    CodeInfo {
        code: TRACKS_FROM_PITCH,
        summary: "tracks from the layer pitch",
        explanation: "The design has no track pattern on a routing layer in the layer's preferred direction (DEF `TRACKS`), so its tracks are taken from the layer's `PITCH` and `OFFSET` of the technology LEF over the die, by the track rule of the floorplan (the rule of `floorplan.tracks` without `tracks`). The message names the layer, the pitch and the offset. Severity: note.",
    },
    CodeInfo {
        code: NO_TRACKS,
        summary: "routing layer without tracks or pitch",
        explanation: "The design has no track pattern on a routing layer in its preferred direction and the layer has no pitch in that direction, so its capacity is unknown. Severity: error.",
    },
    CodeInfo {
        code: VIA_WITHOUT_SHAPES,
        summary: "special vias without shapes",
        explanation: "A via of the special wiring blocks the tracks under its metal shapes, and some vias have a definition without rectangles (a cut pattern, or an odd cut array whose centre is off the grid), so they block nothing. The message gives the count and the first via definition. Severity: note.",
    },
    CodeInfo {
        code: NO_DEFAULT_TRACKS,
        summary: "a routing layer has no tracks and its LEF pitch and offset make none",
        explanation: "The design has no track pattern on a routing layer in its preferred direction, and the track rule of the floorplan on the layer's `PITCH` and `OFFSET` makes none over the die: the offset is negative, past the die side, or no track whose half width stays inside fits. The message names the layer and the cause. Give the layer tracks with `floorplan.tracks`. Severity: error.",
    },
    CodeInfo {
        code: MODEL_SIZE,
        summary: "a per-tile array of the resource model has the wrong size",
        explanation: "The resource model holds the free track length of each tile over all layers (summed form) or the track length before blockages, and the array given has not one value per tile of the grid (or the fractional bits are above 30). The message gives the sizes. Severity: error.",
    },
    CodeInfo {
        code: COARSEN_FACTOR,
        summary: "a coarsening factor of the resource model is 0",
        explanation: "A coarser grid merges `fx` by `fy` tiles of the grid, and a factor of 0 merges none. The message gives both factors. Severity: error.",
    },
    CodeInfo {
        code: RUDY_OUTSIDE,
        summary: "a net box of the RUDY provider is outside the tile grid",
        explanation: "The RUDY demand of a net is spread over the box of its pins, and the box leaves the tile grid, so part of its wire would have no tile. The message gives the count of such nets and the first one by index. Severity: error.",
    },
    CodeInfo {
        code: RUDY_TOO_LARGE,
        summary: "wire demand of the RUDY provider beyond its fixed-point range",
        explanation: "The demand of a tile is kept in fixed point in 63 bits and the total wire of the nets is beyond that range, so a tile could overflow. Severity: error.",
    },
    CodeInfo {
        code: RUDY_NOT_UNIFORM,
        summary: "the RUDY provider needs a uniform tile grid",
        explanation: "RUDY adds each net as at most nine blocks of tiles with one share each, which needs tiles of one size (the last column and row may be narrower). The grid given has tiles of several sizes. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_valid_and_matches_its_severity_sentence() {
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(c.code.as_str().starts_with("GRD"));
            let sev = c.code.severity().expect("constant has a severity");
            let want = format!("Severity: {}.", format!("{sev:?}").to_lowercase());
            assert!(c.explanation.ends_with(&want), "{}", c.code.as_str());
        }
    }

    #[test]
    fn codes_are_unique() {
        let mut seen: Vec<&str> = CODES.iter().map(|c| c.code.as_str()).collect();
        let n = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), n);
    }
}
