//! The diagnostic codes of this crate.

use sc_api::diag::{Code, CodeInfo};

/// A line of a route guide file that fits no form of the format.
pub const GDE0001: Code = Code::error("GDE0001");
/// A rectangle of a route guide file with bad corners.
pub const GDE0002: Code = Code::error("GDE0002");
/// A net with two guides in one route guide file.
pub const GDE0003: Code = Code::error("GDE0003");
/// A line of an ISPD 2008 global routing problem file that fits no form of the format.
pub const IGR0001: Code = Code::error("IGR0001");
/// A value of an ISPD 2008 problem file that the format cannot hold.
pub const IGR0002: Code = Code::error("IGR0002");
/// A capacity adjustment that does not join two adjacent tiles of one layer.
pub const IGR0003: Code = Code::error("IGR0003");
/// A net name used twice in an ISPD 2008 problem file.
pub const IGR0004: Code = Code::error("IGR0004");
/// An ISPD 2008 problem file without the capacity adjustment count.
pub const IGR0005: Code = Code::note("IGR0005");
/// Nets of an ISPD 2008 problem file that are wider than the minimum width of a layer.
pub const IGR0006: Code = Code::note("IGR0006");
/// A line of an ISPD 2008 route file that fits no form of the format.
pub const IGR0101: Code = Code::error("IGR0101");
/// A segment of an ISPD 2008 route that is not a straight line.
pub const IGR0102: Code = Code::error("IGR0102");
/// A segment of an ISPD 2008 route on layer 0.
pub const IGR0104: Code = Code::error("IGR0104");
/// An ISPD 2008 route net whose segment count does not match its segments.
pub const IGR0103: Code = Code::note("IGR0103");

/// The codes of this crate, with their explanations.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: GDE0001,
        summary: "route guide syntax error",
        explanation: "A line of a route guide file fits no form of the format: a net name alone on a line, `(`, `x1 y1 x2 y2 layer`, `)`. Or the file ends inside a net. The location is the line. Severity: error.",
    },
    CodeInfo {
        code: GDE0002,
        summary: "route guide rectangle with bad corners",
        explanation: "A rectangle of a route guide file has a coordinate beyond 32 bits, or its second corner is not above and to the right of the first. The location is the line. Severity: error.",
    },
    CodeInfo {
        code: GDE0003,
        summary: "net with two route guides",
        explanation: "A net name appears twice in a route guide file, so the file does not say which guide it has. The message names the net. Severity: error.",
    },
    CodeInfo {
        code: IGR0001,
        summary: "ISPD 2008 problem syntax error",
        explanation: "A line of an ISPD 2008 global routing problem file fits no form of the format (`grid`, the five per-layer lines, the origin and tile size, `num net`, net headers, pins, the adjustment count and the adjustments), or the file ends before the lines that a count announces, or a line where a capacity adjustment count is due fits no count. The location is the line, or the end of the file. Severity: error.",
    },
    CodeInfo {
        code: IGR0002,
        summary: "ISPD 2008 problem value out of range",
        explanation: "A value of an ISPD 2008 problem file cannot be held: a grid beyond 65535 tiles per axis or with none, no layers or more than 255, a per-layer line with another count than the layers, a tile without width or height, a region beyond 2^31 database units, a pin on a layer the file does not have, or a pin outside the routing region. The message names the value. Severity: error.",
    },
    CodeInfo {
        code: IGR0003,
        summary: "ISPD 2008 capacity adjustment between tiles that are not adjacent",
        explanation: "A capacity adjustment of an ISPD 2008 problem file does not name two tiles of the grid that are adjacent on one layer. The location is the line. Severity: error.",
    },
    CodeInfo {
        code: IGR0004,
        summary: "ISPD 2008 net name used twice",
        explanation: "Two nets of an ISPD 2008 problem file have the same name. The route output names its nets, so the file would not say which one a route belongs to. The message names the net. Severity: error.",
    },
    CodeInfo {
        code: IGR0005,
        summary: "ISPD 2008 problem without capacity adjustments",
        explanation: "An ISPD 2008 problem file ends after its nets with no capacity adjustment count. The evaluation script accepts such a file; the reader takes it as a problem with no adjustments. Severity: note.",
    },
    CodeInfo {
        code: IGR0006,
        summary: "ISPD 2008 nets wider than the layer minimum",
        explanation: "Some nets of an ISPD 2008 problem file have a minimum width above the minimum width of a layer. The evaluation script charges each edge of such a net its own width plus the layer spacing, so a model that charges the layer width under-counts them. The message gives the count and the first net. Severity: note.",
    },
    CodeInfo {
        code: IGR0101,
        summary: "ISPD 2008 route syntax error",
        explanation: "A line of an ISPD 2008 route file fits no form of the format (`name id [segments]`, `(x,y,layer)-(x,y,layer)`, `!`), or the file ends inside a net. The location is the line. Severity: error.",
    },
    CodeInfo {
        code: IGR0102,
        summary: "ISPD 2008 route segment is not a straight line",
        explanation: "A segment of an ISPD 2008 route is diagonal or has length zero. A segment runs along x, along y or between layers. The reader gives it with the line; the writer refuses it before writing it. Severity: error.",
    },
    CodeInfo {
        code: IGR0104,
        summary: "ISPD 2008 route segment on layer 0",
        explanation: "A segment of an ISPD 2008 route names layer 0; layers count from 1. The reader gives it with the line; the writer refuses it before writing it. Severity: error.",
    },
    CodeInfo {
        code: IGR0103,
        summary: "ISPD 2008 route segment count differs from the segments",
        explanation: "A net of an ISPD 2008 route file announces a number of segments that differs from the segment lines before its `!`. The count is optional in the format and the evaluation script ignores it unless verbose; the reader takes the segments that are there. The location is the net line. Severity: note.",
    },
];

#[cfg(test)]
mod tests {
    use super::CODES;

    #[test]
    fn route_format_codes_are_valid() {
        let mut seen = std::collections::BTreeSet::new();
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            let s = c.code.as_str();
            assert!(s.starts_with("GDE") || s.starts_with("IGR"), "{s}");
            assert!(seen.insert(s.to_owned()), "duplicate {s}");
            assert!(!c.summary.is_empty() && !c.explanation.is_empty());
            assert!(c.explanation.contains("Severity: "), "{s}");
        }
        assert_eq!(CODES.len(), 13);
    }
}
