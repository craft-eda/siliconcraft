//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// A pin rule was not given and takes the published default.
pub const DEFAULT: Code = Code::note("PIN0001");
/// A pin layer has the wrong preferred direction for its list.
pub const DIRECTION: Code = Code::error("PIN0002");
// `PIN0003` (a pin layer has no track pitch along its edges) is retired and never reused: the
// slots are the layer's tracks, and a layer without tracks along its edges is `PIN0007`.
/// The edges hold fewer pin slots than there are pins.
pub const SLOTS: Code = Code::error("PIN0004");
/// A pin rule value is out of range.
pub const BAD_RULE: Code = Code::error("PIN0005");
/// A pin layer name is not a routing layer of the library set.
pub const UNKNOWN_LAYER: Code = Code::error("PIN0006");
/// A pin layer has no tracks along the edges it serves.
pub const NO_TRACKS: Code = Code::error("PIN0007");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: DEFAULT,
        summary: "a pin rule takes the published default",
        explanation: "A step that places I/O pins was not given `io_edge`, `io_min_spacing_tracks` or `io_corner_keepout_um`, and that rule takes the default of the reference pin placer: pins on the die edge, a minimum spacing of two tracks, and a corner keep-out of 15 tracks of the edge layer, at most 1 micron. The message names the parameter and the value used. Severity: note.",
    },
    CodeInfo {
        code: DIRECTION,
        summary: "a pin layer has the wrong preferred direction for its list",
        explanation: "The pins of the left and right edges are on the layers of `io_layers_horizontal`, which must each have a horizontal preferred direction; those of the bottom and top edges on the layers of `io_layers_vertical`, which must each be vertical. The message names the list, the layer, its direction and the direction the list needs. Severity: error.",
    },
    CodeInfo {
        code: SLOTS,
        summary: "the edges hold fewer pin slots than there are ports",
        explanation: "Each port needs its own slot, and the step does not change the pin rules or the boundary to make room. The message gives the number of ports, the slots of the boundary and how many are missing, the slots of the bottom and top edges and of the left and right edges with the slots of each layer, the spacing in tracks and the corner keep-out of each layer, and the ways to make room: more layers in `io_layers_horizontal` or `io_layers_vertical`, a larger boundary (a lower utilisation or another aspect ratio), or a lower `io_min_spacing_tracks` or `io_corner_keepout_um`. Severity: error.",
    },
    CodeInfo {
        code: BAD_RULE,
        summary: "a pin rule value is out of range",
        explanation: "`io_layers_horizontal` and `io_layers_vertical` must each name at least one layer and no layer twice, `io_min_spacing_tracks` must be above 0 and `io_corner_keepout_um` a finite number, 0 or more, that fits the coordinate range. The message names the parameter and its value. Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_LAYER,
        summary: "a pin layer name is not a routing layer",
        explanation: "Each name of `io_layers_horizontal` and `io_layers_vertical` must be a routing layer of the loaded library set. The message names the list, the name and the routing layers. Severity: error.",
    },
    CodeInfo {
        code: NO_TRACKS,
        summary: "a pin layer has no tracks along its edges",
        explanation: "Pin slots are tracks of the edge layer: vertical tracks (positions along x) for the layers of the bottom and top edges, horizontal tracks (positions along y) for the layers of the left and right edges. The layer has no track pattern in that direction: the design has none and its track rule makes none, or the floorplan step makes none for it. The message names the layer and the direction. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_have_the_prefix_and_end_with_their_severity() {
        for c in CODES {
            let name = c.code.as_str();
            assert!(c.code.is_valid(), "{name}");
            assert!(name.starts_with("PIN"), "{name}");
        }
        assert!(CODES[0].explanation.ends_with("Severity: note."));
        for c in &CODES[1..] {
            assert!(
                c.explanation.ends_with("Severity: error."),
                "{}",
                c.code.as_str()
            );
        }
        assert_eq!(CODES.len(), 6);
    }
}
