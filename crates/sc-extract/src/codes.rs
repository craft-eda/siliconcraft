//! The diagnostic codes of the extractor (`EXT`).

use sc_api::diag::{Code, CodeInfo};

/// No library set is loaded.
pub const EXT0001: Code = Code::error("EXT0001");
/// The library has other than 1000 database units per micron.
pub const EXT0002: Code = Code::error("EXT0002");
/// A layer of a wire has no metal number.
pub const EXT0101: Code = Code::warning("EXT0101");
/// No pattern table row for the neighbourhood of a wire piece.
pub const EXT0102: Code = Code::warning("EXT0102");
/// A simpler table stood in for the table of a neighbourhood.
pub const EXT0103: Code = Code::note("EXT0103");
/// A routing layer has no resistance in the library.
pub const EXT0104: Code = Code::warning("EXT0104");
/// A via has no resistance in the library.
pub const EXT0105: Code = Code::warning("EXT0105");
/// A route segment that cannot be used was left out.
pub const EXT0106: Code = Code::warning("EXT0106");
/// A pin or I/O pin has no point and was left out of the network.
pub const EXT0107: Code = Code::note("EXT0107");
/// Coupling capacitance is added to the capacitance to ground.
pub const EXT0108: Code = Code::note("EXT0108");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: EXT0001,
        summary: "no library set for the extraction",
        explanation: "The extraction takes the layers, the via resistances and the database unit from the library set of the design, and none is loaded. Load the libraries first. Severity: error.",
    },
    CodeInfo {
        code: EXT0002,
        summary: "database unit other than 1000 per micron",
        explanation: "The pattern tables of the rules file give their values per database unit of 1 nm, which the rules reader converts as 1000 units per micron. A library with another unit cannot use them. The message names the unit. Severity: error.",
    },
    CodeInfo {
        code: EXT0101,
        summary: "layer without a metal number",
        explanation: "A wire is on a layer that the mapping of routing layers to metals of the rules file does not number, so no table applies and the wires of that layer get no capacitance. Their resistance is still extracted. The message names the net (the first one and how many more), and the layer. Severity: warning.",
    },
    CodeInfo {
        code: EXT0102,
        summary: "no pattern table row for a wire piece",
        explanation: "The rules file has no table, or an empty one, for the metal and the neighbourhood (the metal below and above) of a wire piece, and no simpler table stands in. The capacitance of those pieces is 0. The message names the net (the first one and how many more), the metal and the neighbourhood. Severity: warning.",
    },
    CodeInfo {
        code: EXT0103,
        summary: "simpler pattern table used",
        explanation: "The rules file has no table for the metal below and above a wire piece together, so the table with the metal below only, the one with the metal above only or the one over the substrate is used. The message names the net (the first one and how many more) and both neighbourhoods. Severity: note.",
    },
    CodeInfo {
        code: EXT0104,
        summary: "routing layer without a resistance",
        explanation: "The library gives no resistance per micron for a routing layer that has wires, so those wires get a resistance of 0. The message names the net (the first one and how many more) and the layer. Severity: warning.",
    },
    CodeInfo {
        code: EXT0105,
        summary: "via without a resistance",
        explanation: "The library gives no resistance for a via, neither its own nor one per cut of its cut layer, so the via gets a resistance of 0. The message names the net (the first one and how many more) and the via. Severity: warning.",
    },
    CodeInfo {
        code: EXT0106,
        summary: "route segment left out of the extraction",
        explanation: "A segment is neither horizontal nor vertical, or is on a layer the library set lacks, or a via has a definition that is not there. It is left out of its network. The message names the net (the first one and how many more). Severity: warning.",
    },
    CodeInfo {
        code: EXT0107,
        summary: "pin without a point left out of a network",
        explanation: "An instance pin or an I/O pin has no point (the instance is unplaced, the cell has no shape for the pin, the I/O pin is unplaced), so it is not a node of the network of its net. The message names the net (the first one and how many more). Severity: note.",
    },
    CodeInfo {
        code: EXT0108,
        summary: "coupling folded into ground capacitance",
        explanation: "The extraction adds the coupling capacitance between wires to the capacitance to ground of the node, so the networks have no coupling capacitors and the total capacitance of a net counts each coupling in full. Severity: note.",
    },
];
