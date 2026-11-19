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
/// A pin touches no wire or via pad of its net on its layers.
pub const EXT0109: Code = Code::warning("EXT0109");
/// The shapes of a net form more than one piece.
pub const EXT0110: Code = Code::warning("EXT0110");
/// A wire is narrower than the narrowest table.
pub const EXT0111: Code = Code::note("EXT0111");
/// A power or ground net is not extracted.
pub const EXT0112: Code = Code::note("EXT0112");
/// A pin or I/O pin has no shape.
pub const EXT0113: Code = Code::warning("EXT0113");
/// A metal layer has no horizontal or vertical preferred direction.
pub const EXT0114: Code = Code::warning("EXT0114");
/// A metal layer has no pitch or no width.
pub const EXT0115: Code = Code::warning("EXT0115");
/// A metal has no resistance table in the rules.
pub const EXT0116: Code = Code::warning("EXT0116");
/// A metal layer has no pitch, so it has no diagonal capacitance.
pub const EXT0117: Code = Code::warning("EXT0117");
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
    CodeInfo {
        code: EXT0109,
        summary: "pin touches no wire of its net",
        explanation: "An instance pin or an I/O pin touches no wire and no via pad of its net on the layers of its shapes, so it is not a node of the network and its net is not joined to it. The wire may be on another layer, or end short of the pin, or the net may be unrouted. The message names the net (the first one and how many more) and the first pin. Severity: warning.",
    },
    CodeInfo {
        code: EXT0113,
        summary: "pin without a shape",
        explanation: "An instance pin or an I/O pin has no shape (the cell has no geometry for the pin, or the I/O pin has no layer), so there is nothing that can touch a wire and it is not a node of the network. The message names the net (the first one and how many more) and the first pin. Severity: warning.",
    },
    CodeInfo {
        code: EXT0110,
        summary: "shapes of a net in more than one piece",
        explanation: "The wires, vias and connections of a net do not touch into one piece: two groups of shapes have no shape of one layer that touches the other and no via between them. The network then has more than one tree, and the timer cannot use it as the wiring of one net. The message names the net (the first one and how many more) and the number of pieces of the first. Severity: warning.",
    },
    CodeInfo {
        code: EXT0111,
        summary: "wire narrower than the narrowest table",
        explanation: "A wire is narrower than the narrowest table of the rules file for its metal and neighbourhood, so that table is used and the capacitance per length is the one of a wider wire. The message names the net (the first one and how many more), the metal, the neighbourhood and the width. Severity: note.",
    },
    CodeInfo {
        code: EXT0114,
        summary: "layer without a preferred direction",
        explanation: "The metal above and below a wire is found on a grid whose cell is the pitch across the tracks of the layer and its width along them, and a layer with no horizontal or vertical preferred direction has no across or along. Its grid takes the smaller of its two pitches on both axes. The message names the layer. Severity: warning.",
    },
    CodeInfo {
        code: EXT0115,
        summary: "layer without a pitch or a width",
        explanation: "The metal above and below a wire is found on a grid whose cell is the pitch of the layer across the tracks and its width along them, and the library gives the layer no pitch or no width. Its metal is taken as it is, not rounded to a grid, so it counts less metal above and below than the reference extraction would. The message names the layer. Severity: warning.",
    },
    CodeInfo {
        code: EXT0117,
        summary: "layer without a pitch has no diagonal capacitance",
        explanation: "The diagonal capacitance is measured between wires on the tracks of a layer and the tracks of the layers above it, and a layer with no pitch in the library has no tracks. Its wires are neither the source nor the target of a diagonal capacitance, so the diagonal term of the nets on it is 0 or lower than the reference extraction gives. The neighbours of such a layer are searched within the largest spacing of the tables, not within ten tracks. The message names the layer. Severity: warning.",
    },
    CodeInfo {
        code: EXT0116,
        summary: "metal without a resistance table",
        explanation: "The resistance of a wire comes from the table `RESOVER 0` of the rules file for its metal at the default width of its layer, and the rules have none, or an empty one. The wires of that layer take the resistance per micron of the library, scaled by the default width over the width of the wire. The message names the layer and the width. Severity: warning.",
    },
    CodeInfo {
        code: EXT0112,
        summary: "power or ground net not extracted",
        explanation: "A net with a power or ground pin of a cell, or with special wiring only, is the supply grid, which is not a signal wire: it is not extracted and has no network. Its shapes still count as neighbours of the wires of other nets. The message names the net (the first one and how many more). Severity: note.",
    },
];
