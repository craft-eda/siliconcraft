//! The diagnostic codes of this crate. Range: `RTE0001` to `RTE0008` the routing estimate
//! (`RTE0006` is retired and never reused), `RTE0009` to `RTE0011` rip-up and reroute.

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
/// The pins of the estimate are taken on one layer of the library.
pub const PIN_LAYER: Code = Code::note("RTE0007");
/// A reroute names a net the router does not have.
pub const NET_COUNT: Code = Code::error("RTE0008");
/// Rip-up and reroute stopped with overflow left.
pub const OVERFLOW_LEFT: Code = Code::warning("RTE0009");
/// Nets whose pins span more nodes than one maze search takes kept their route.
pub const MAZE_TOO_LARGE: Code = Code::note("RTE0010");
/// The negotiation schedule of rip-up and reroute.
pub const SCHEDULE: Code = Code::note("RTE0011");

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
        code: PIN_LAYER,
        summary: "pins taken on one layer",
        explanation: "The routing estimate puts every pin on the lowest routing layer of the library and counts a via stack from there to the first wire of the net. The pin layer of each master pin is not read yet. The message names the layer. Severity: note.",
    },
    CodeInfo {
        code: NET_COUNT,
        summary: "reroute names a net the router does not have",
        explanation: "An incremental reroute takes the nets of the view the router was built on. A dirty net beyond them, or a view with another net count, needs a new router and a full estimate. The message gives both counts. Severity: error.",
    },
    CodeInfo {
        code: OVERFLOW_LEFT,
        summary: "global routing left overflow",
        explanation: "Rip-up and reroute stopped before every GCell had its demand within its free track length on every layer: it reached `route.global.iterations`, or `route.global.patience` iterations in a row gave no better state. The best state seen is kept. The message gives the overflow, the GCell and layer pairs with overflow, the iterations and why it stopped. More iterations, a larger margin, more layers or a placement with less local density may remove it. Severity: warning.",
    },
    CodeInfo {
        code: MAZE_TOO_LARGE,
        summary: "nets too large for the maze kept their route",
        explanation: "A maze search covers the box of a net's pins, grown by a margin, on every routing layer, and takes at most `route.maze.max_nodes` nodes. The pins of the nets counted in the message alone span more, so they kept their pattern route though it crosses overflow. Raise `route.maze.max_nodes` to route them by maze, at 24 bytes per node per task. Severity: note.",
    },
    CodeInfo {
        code: SCHEDULE,
        summary: "the negotiation schedule of global routing",
        explanation: "Rip-up and reroute prices wire by the negotiated congestion cost of PathFinder: base plus history, times the present factor. The message gives the values in use: the iteration bound, the patience, the present factor of the first iteration and its growth, the history step, the box margin and its growth and the node bound of a search. They are our own proposed values (`route.global.*`, `route.maze.max_nodes`). Severity: note.",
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
