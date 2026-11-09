//! The diagnostic codes of this crate. Ranges: `GRD000x` tile grid and track capacity,
//! `GRD001x` routing layers and tracks from the design.

use sc_api::diag::{Code, CodeInfo};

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
