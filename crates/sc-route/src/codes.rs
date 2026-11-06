//! The diagnostic codes of this crate. Range: `RTE000x` the routing estimate.

use sc_api::diag::{Code, CodeInfo};

/// The `GCell` grid has more columns or rows than a [`crate::GIdx`] holds.
pub const GRID_TOO_LARGE: Code = Code::error("RTE0001");
/// The routing layers lack a horizontal or a vertical layer.
pub const NO_LAYER_PAIR: Code = Code::error("RTE0002");
/// More routing layers than the layer assignment takes.
pub const TOO_MANY_LAYERS: Code = Code::error("RTE0003");
/// A pin of a net lies outside the grid.
pub const PIN_OUTSIDE_GRID: Code = Code::error("RTE0004");
/// The wire demand of a `GCell` on a layer is beyond its 32-bit range.
pub const DEMAND_RANGE: Code = Code::error("RTE0005");
/// The `full` mode of a reroute needs the maze router, which is not built.
pub const FULL_MODE: Code = Code::error("RTE0006");
/// The pins of the estimate are taken on one layer of the library.
pub const PIN_LAYER: Code = Code::note("RTE0007");
/// A reroute names a net the router does not have.
pub const NET_COUNT: Code = Code::error("RTE0008");

/// Every code of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: GRID_TOO_LARGE,
        summary: "GCell grid too large for the router",
        explanation: "The router keeps a GCell column or row in 16 bits, so a grid may have at most 65535 columns and 65535 rows. The message gives the columns and rows. Use larger tiles or `route.estimate.coarsen`. Severity: error.",
    },
    CodeInfo {
        code: NO_LAYER_PAIR,
        summary: "no horizontal or no vertical routing layer",
        explanation: "Pattern routing needs at least one routing layer with horizontal tracks and one with vertical tracks in the layer range, so that an L shape can turn. The message names the direction that is missing. Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_LAYERS,
        summary: "too many routing layers",
        explanation: "The layer assignment keeps a layer in 8 bits and its tables grow with the square of the layer count; it takes at most 32 routing layers. The message gives the count. Severity: error.",
    },
    CodeInfo {
        code: PIN_OUTSIDE_GRID,
        summary: "pin outside the GCell grid",
        explanation: "A pin of a net lies outside the area of the GCell grid (the die), so it has no GCell. The message gives the net and the pin position in database units. Severity: error.",
    },
    CodeInfo {
        code: DEMAND_RANGE,
        summary: "wire demand of a GCell beyond its range",
        explanation: "The router keeps the wire demand of a GCell on a layer as a 32-bit count of database units, and the routes put more wire than that into one GCell. Use smaller tiles. Severity: error.",
    },
    CodeInfo {
        code: FULL_MODE,
        summary: "full reroute mode not built",
        explanation: "A reroute in `full` mode adds maze rip-up and reroute of the dirty nets. The maze router is not built, so only the `estimate` mode runs. Severity: error.",
    },
    CodeInfo {
        code: PIN_LAYER,
        summary: "pins taken on one layer",
        explanation: "The routing estimate puts every pin on the lowest routing layer of the library and counts a via stack from there to the first wire of the net. The pin layer of each master pin is not read yet. The message names the layer. Severity: note.",
    },
    CodeInfo {
        code: NET_COUNT,
        summary: "reroute names a net the router does not have",
        explanation: "An incremental reroute takes the nets of the view the router was built on. A dirty net beyond them, or a view with another net count, needs a new router and a full estimate. The message gives both counts. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn every_code_is_valid_and_matches_its_severity_sentence() {
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(c.code.as_str().starts_with("RTE"));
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
