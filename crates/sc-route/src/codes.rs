//! The diagnostic codes of this crate. Range: `RTE0001` to `RTE0008` the routing estimate
//! (`RTE0006` is retired and never reused), `RTE0009` to `RTE0011` rip-up and reroute,
//! `RTE0012` to `RTE0018` pin access (`RTE0019` is retired and never reused), `RTE0020` to
//! `RTE0025` detailed routing.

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

/// A pin with a net has no access point.
pub const NO_ACCESS: Code = Code::error("RTE0012");
/// A pin without a net has no access point.
pub const NO_ACCESS_UNCONNECTED: Code = Code::note("RTE0013");
/// Two chosen access points break a rule together.
pub const ACCESS_CONFLICT: Code = Code::warning("RTE0014");
/// An access data file cannot be read or written.
pub const ACCESS_FILE: Code = Code::error("RTE0015");
/// A chosen access point is blocked by a fixed shape while the pin has another one.
pub const ACCESS_BLOCKED: Code = Code::warning("RTE0016");
/// A master has no access pattern without a violation.
pub const NO_CLEAN_PATTERN: Code = Code::warning("RTE0017");
/// Master pins with off-track access points only.
pub const OFF_TRACK_ONLY: Code = Code::note("RTE0018");

/// A pair of neighbouring routing layers has no via.
pub const NO_LAYER_VIA: Code = Code::error("RTE0020");
/// Two neighbouring routing layers run in one direction.
pub const NOT_ALTERNATING: Code = Code::error("RTE0021");
/// The detailed router has no global route to read.
pub const NO_GUIDES: Code = Code::error("RTE0022");
/// Nets are not connected after detailed routing.
pub const OPEN_NETS: Code = Code::warning("RTE0023");
/// A routing layer has no tracks in the design.
pub const NO_TRACKS: Code = Code::error("RTE0024");
/// The design already has regular wiring.
pub const WIRED_ALREADY: Code = Code::error("RTE0025");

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
        explanation: "Rip-up and reroute stopped before every GCell had its demand within its free track length on every layer: it reached `route.global.iterations`, `route.global.patience` iterations in a row gave no better state, or the least overflow fell by less than `route.global.stall_fraction` over them. The best state seen is kept. The message gives the overflow, the GCell and layer pairs with overflow, the iterations and why it stopped. More iterations, a larger margin, more layers or a placement with less local density may remove it. Severity: warning.",
    },
    CodeInfo {
        code: MAZE_TOO_LARGE,
        summary: "nets too large for the maze kept their route",
        explanation: "A maze search covers the box of a net's pins, grown by a margin, on every routing layer, and takes at most `route.maze.max_nodes` nodes. The pins of the nets counted in the message alone span more, so they kept their pattern route though it crosses overflow. Raise `route.maze.max_nodes` to route them by maze, at 24 bytes per node per task. Severity: note.",
    },
    CodeInfo {
        code: SCHEDULE,
        summary: "the negotiation schedule of global routing",
        explanation: "Rip-up and reroute prices wire by the negotiated congestion cost of PathFinder: base plus history, times the present factor. The message gives the values in use: the iteration bound, the patience, the stall fraction, the present factor of the first iteration and its growth, the history step, the box margin and its growth, the node bound and the margin of a search and the schedule of regions and bulk batches. They are our own proposed values (`route.global.*`, `route.maze.max_nodes`). Severity: note.",
    },
    CodeInfo {
        code: NO_ACCESS,
        summary: "pin without an access point",
        explanation: "A pin that has a net has no access point the detailed router could end on: no via or planar stub fits at any coordinate of the pin, or every point is blocked by a fixed shape or a neighbour at this instance. The message names the pin, the instance, the master and the reason. Severity: error.",
    },
    CodeInfo {
        code: NO_ACCESS_UNCONNECTED,
        summary: "unconnected pin without an access point",
        explanation: "A pin without a net has no access point. The router does not need one until the pin gets a net. The message names the pin, the instance, the master and the reason. Severity: note.",
    },
    CodeInfo {
        code: ACCESS_CONFLICT,
        summary: "chosen access points conflict",
        explanation: "The selection left two chosen access points of different pins that break a rule when both have their vias: no choice without a conflict exists, or the program over patterns of `route.pin_access.selection` could not see the pair. The message names both pins. Severity: warning.",
    },
    CodeInfo {
        code: ACCESS_FILE,
        summary: "access data file not readable",
        explanation: "An access data file of `route.pin_access` could not be written or read: a format other than the one this build writes, a malformed body or an index out of range. The message says which. Severity: error.",
    },
    CodeInfo {
        code: ACCESS_BLOCKED,
        summary: "chosen access point blocked",
        explanation: "The chosen access point of a pin is blocked by a fixed shape near this instance, or by the fixed metal of a neighbour, while the pin has another point: the patterns of the instance offered no other choice. The message names the pin. Severity: warning.",
    },
    CodeInfo {
        code: NO_CLEAN_PATTERN,
        summary: "no clean access pattern",
        explanation: "The access pattern program found no pattern of a master, in an orientation and track offset, whose vias together break no rule; the instances use the pattern with the least violation found. The message names the master. Severity: warning.",
    },
    CodeInfo {
        code: OFF_TRACK_ONLY,
        summary: "pins with off-track access points only",
        explanation: "Some master pins have only access points off the tracks in some orientation and offset, so the detailed router needs extra grid nodes for them. The message gives the count and the first pin; the report file of `route.pin_access` has the point types of each. Severity: note.",
    },
    CodeInfo {
        code: NO_LAYER_VIA,
        summary: "a layer pair has no via",
        explanation: "The technology lists no via and no generate rule between two neighbouring layers of the routing range, so no route can change between them. Add one to the technology LEF or change `min_layer` and `max_layer` of `route.global`. Severity: error.",
    },
    CodeInfo {
        code: NOT_ALTERNATING,
        summary: "routing layers are not alternating",
        explanation: "The graph of the detailed router crosses the tracks of neighbouring layers, so they must run in different directions. Change the routing range of `route.global`. Severity: error.",
    },
    CodeInfo {
        code: NO_GUIDES,
        summary: "no global route",
        explanation: "The detailed router follows the stored global route of a design and there is none. Run `route.global` first. Severity: error.",
    },
    CodeInfo {
        code: OPEN_NETS,
        summary: "nets left open",
        explanation: "After the pass the shapes of these nets do not connect all their pins, read from the shapes alone. The message gives the count and the first names; a pin without access counts. Severity: warning.",
    },
    CodeInfo {
        code: NO_TRACKS,
        summary: "a routing layer has no tracks",
        explanation: "The router needs the tracks of each layer of the range. Set them with `floorplan.init` or `TRACKS` in the DEF. Severity: error.",
    },
    CodeInfo {
        code: WIRED_ALREADY,
        summary: "the design already has regular wiring",
        explanation: "The first pass routes a design without regular wiring and removes none. Read the placed DEF without `NETS` wiring. Severity: error.",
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
