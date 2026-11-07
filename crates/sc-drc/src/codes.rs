//! The diagnostic codes of this crate. Ranges: `DRC00xx` one code per rule kind (a violation
//! found), `DRC01xx` the rules and shapes the checker reads, `DRC0090` the report note.

use sc_api::diag::{Code, CodeInfo};

/// Metal of two owners overlaps or abuts on a routing layer.
pub const SHORT: Code = Code::error("DRC0001");
/// Two cuts overlap or abut on a cut layer.
pub const CUT_SHORT: Code = Code::error("DRC0002");
/// Metal narrower than the minimum width.
pub const MIN_WIDTH: Code = Code::error("DRC0003");
/// Metal closer than the spacing rule allows.
pub const METAL_SPACING: Code = Code::error("DRC0004");
/// Metal closer to a line end than the end-of-line rule allows.
pub const EOL_SPACING: Code = Code::error("DRC0005");
/// Cuts closer than the cut spacing rule allows.
pub const CUT_SPACING: Code = Code::error("DRC0006");
/// A cut not enclosed by the metal above or below as an enclosure rule asks.
pub const ENCLOSURE: Code = Code::error("DRC0007");
/// A metal polygon smaller than the minimum area.
pub const MIN_AREA: Code = Code::error("DRC0008");
/// A hole in a metal polygon smaller than the minimum enclosed area.
pub const MIN_ENCLOSED_AREA: Code = Code::error("DRC0009");
/// Too many short edges in a row on a metal polygon.
pub const MIN_STEP: Code = Code::error("DRC0010");
/// A metal rectangle off the manufacturing grid.
pub const OFF_GRID: Code = Code::error("DRC0011");
/// Two rectangles of one polygon that overlap too little.
pub const NS_METAL: Code = Code::error("DRC0012");
/// The counts of a check that reports instead of failing.
pub const REPORT: Code = Code::note("DRC0090");
/// A stored rule that the checker does not check.
pub const RULE_NOT_CHECKED: Code = Code::note("DRC0101");
/// A polygon too large for the exact union.
pub const POLYGON_TOO_LARGE: Code = Code::warning("DRC0102");
/// Vias without rectangles.
pub const VIA_WITHOUT_SHAPES: Code = Code::note("DRC0103");
/// A shape outside the coordinate range.
pub const SHAPE_OUT_OF_RANGE: Code = Code::error("DRC0104");

/// A check of a design without a library set.
pub const NO_LIBRARY: Code = Code::error("DRC0105");

/// Every code of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: SHORT,
        summary: "short on a routing layer",
        explanation: "Two shapes of different owners (nets, obstructions of an instance, routing blockages, unconnected pins) overlap or touch on a routing layer. The rectangle is their common part, one unit wider in a direction where it has no extent. A pair of an obstruction and a shape that only touch is not a short when the layer needs no spacing between them. Severity: error.",
    },
    CodeInfo {
        code: CUT_SHORT,
        summary: "cuts that overlap or touch",
        explanation: "Two cuts overlap or touch on a cut layer: of different owners, or two different cuts of one owner (equal cuts of one owner count once). The rectangle is their common part. Severity: error.",
    },
    CodeInfo {
        code: MIN_WIDTH,
        summary: "metal narrower than the minimum width",
        explanation: "A metal polygon cut into horizontal or vertical slices has a slice narrower than the `WIDTH` of the layer, measured across the slicing direction. The rectangle is the slice. Severity: error.",
    },
    CodeInfo {
        code: METAL_SPACING,
        summary: "metal spacing",
        explanation: "Two maximal rectangles of metal on a routing layer are closer than the layer's spacing: the `SPACINGTABLE PARALLELRUNLENGTH` entry for the wider of the two widths and their parallel run length, a plain `SPACING`, or a `SPACING RANGE` that one of the widths falls in (different owners only). The distance is Euclidean at corners. The rectangle is the space between them. Severity: error.",
    },
    CodeInfo {
        code: EOL_SPACING,
        summary: "end-of-line spacing",
        explanation: "A line end (an edge shorter than the `ENDOFLINE` width between two convex corners) has metal of another owner within the end-of-line spacing in front of it, within the `WITHIN` distance on either side, and, when the rule has `PARALLELEDGE`, a parallel edge beside it as the clause says. The rectangle is the space between the line end and the metal. Severity: error.",
    },
    CodeInfo {
        code: CUT_SPACING,
        summary: "cut spacing",
        explanation: "Two cuts on a cut layer are closer than a cut `SPACING` rule: edge to edge, or centre to centre with `CENTERTOCENTER`. A `SAMENET` rule applies to cuts of one owner, a rule without it to cuts of different owners and, when the layer has no `SAMENET` rule, to cuts of one owner too. The rectangle is the space between them. Severity: error.",
    },
    CodeInfo {
        code: ENCLOSURE,
        summary: "via enclosure",
        explanation: "A cut is not enclosed by the metal of its owner on the layer above or below as an `ENCLOSURE` rule of the cut layer for that side asks: one overhang on two opposite sides and the other on the remaining two, in either orientation, by one maximal rectangle of metal. Rules with `WIDTH` replace the others when the metal is at least that wide. The rectangle is the cut. Severity: error.",
    },
    CodeInfo {
        code: MIN_AREA,
        summary: "minimum area",
        explanation: "A metal polygon has less area than the `AREA` of its layer. The rectangle is the bounding box of the polygon. A polygon with an edge on a fixed shape (a shape outside the checked scope, such as a pin) is not checked. Severity: error.",
    },
    CodeInfo {
        code: MIN_ENCLOSED_AREA,
        summary: "minimum enclosed area",
        explanation: "A hole of a metal polygon has less area than the `MINENCLOSEDAREA` of its layer. The rectangle is the bounding box of the hole. Severity: error.",
    },
    CodeInfo {
        code: MIN_STEP,
        summary: "minimum step",
        explanation: "Walking the boundary of a metal polygon, a run of consecutive edges shorter than the `MINSTEP` length is longer than the rule allows: more edges than `MAXEDGES`, or any such edge when the rule has no `MAXEDGES`. The rectangle is the box of the end points of the short edges. Severity: error.",
    },
    CodeInfo {
        code: OFF_GRID,
        summary: "off the manufacturing grid",
        explanation: "A maximal rectangle of metal has a corner that is not on the `MANUFACTURINGGRID` of the library. The rectangle is the maximal rectangle. Severity: error.",
    },
    CodeInfo {
        code: NS_METAL,
        summary: "non-sufficient metal overlap",
        explanation: "Two maximal rectangles of metal of one owner, each at least the minimum width, overlap in a rectangle whose diagonal is shorter than the minimum width, and no third rectangle of the owner bridges them with enough overlap. It is the rule of the reference checker for a neck that the slices of the width rule do not see. The rectangle is the overlap. Severity: error.",
    },
    CodeInfo {
        code: REPORT,
        summary: "rule check counts",
        explanation: "The rule check ran with `require = report`: the message gives the number of violations of each rule kind; the step succeeds. Severity: note.",
    },
    CodeInfo {
        code: RULE_NOT_CHECKED,
        summary: "rule not checked",
        explanation: "The library holds a rule of a layer that the checker does not check. The message names the layer and the LEF statement. Severity: note.",
    },
    CodeInfo {
        code: POLYGON_TOO_LARGE,
        summary: "polygon too large for the exact union",
        explanation: "The union of the shapes of one owner on one layer that touch each other needs more grid cells than the cap (`poly::MAX_CELLS`). Its shapes are used as its maximal rectangles, and its width, area, step and grid rules are not checked. The message names the owner, the layer and the cell count. Severity: warning.",
    },
    CodeInfo {
        code: VIA_WITHOUT_SHAPES,
        summary: "vias without rectangles",
        explanation: "Some vias use a definition that has no rectangles (a cut pattern or an odd-sized cut array) and add no shapes to the check. The message gives the count and the first definition. Severity: note.",
    },
    CodeInfo {
        code: SHAPE_OUT_OF_RANGE,
        summary: "shape outside the coordinate range",
        explanation: "A shape placed by its instance or via leaves the 32-bit coordinate range, so it cannot be checked. The message names the object. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "no library set",
        explanation: "The rules and the cell shapes come from the library set, and the design has none. Load one with `lib.load`. Severity: error.",
    },
];
