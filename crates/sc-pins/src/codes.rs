//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// A pin rule was not given and takes the published default.
pub const DEFAULT: Code = Code::note("PIN0001");
/// The pin layer of the other edge direction cannot be found.
pub const LAYER_PAIR: Code = Code::error("PIN0002");
/// A pin layer has no track pitch along the edges it serves.
pub const PITCH: Code = Code::error("PIN0003");
/// The edges hold fewer pin slots than there are pins.
pub const SLOTS: Code = Code::error("PIN0004");
/// A pin rule value is out of range.
pub const BAD_RULE: Code = Code::error("PIN0005");

/// Every code of this crate, for the registry.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: DEFAULT,
        summary: "a pin rule takes the published default",
        explanation: "A step that places I/O pins was not given `io_edge`, `io_min_spacing_tracks` or `io_corner_keepout_um`, and that rule takes the default of the reference pin placer: pins on the die edge, a minimum spacing of two tracks, and a corner keep-out of 15 tracks of the edge layer, at most 1 micron. The message names the parameter and the value used. Severity: note.",
    },
    CodeInfo {
        code: LAYER_PAIR,
        summary: "the pin layer of the other edge direction cannot be found",
        explanation: "The pins of the bottom and top edges are on a layer whose tracks run vertically, those of the left and right edges on one whose tracks run horizontally. `io_layer` gives one of them; the other is the next routing layer above it, which must have the other preferred direction. The message names the layer and why: `io_layer` has no horizontal or vertical direction, no routing layer is above it, or the layer above has the same direction. Severity: error.",
    },
    CodeInfo {
        code: PITCH,
        summary: "a pin layer has no track pitch along its edges",
        explanation: "Pin slots are tracks of the edge layer, so the layer needs a track pitch above 0 along the edge: along x for the layer of the bottom and top edges, along y for the layer of the left and right edges. The message names the layer and its pitch. Severity: error.",
    },
    CodeInfo {
        code: SLOTS,
        summary: "the edges hold fewer pin slots than there are ports",
        explanation: "Each port needs its own slot. The message gives the number of ports, the slots on the bottom and top edges and on the left and right edges, the spacing in tracks and the corner keep-outs. Lower `io_min_spacing_tracks` or `io_corner_keepout_um`, or make the boundary larger. Severity: error.",
    },
    CodeInfo {
        code: BAD_RULE,
        summary: "a pin rule value is out of range",
        explanation: "`io_min_spacing_tracks` must be above 0 and `io_corner_keepout_um` a finite number, 0 or more, that fits the coordinate range. The message names the parameter and its value. Severity: error.",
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
        assert_eq!(CODES.len(), 5);
    }
}
