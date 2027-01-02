//! The diagnostic codes of this crate. Ranges: `DRC00xx` one code per rule kind (a violation
//! found), `DRC01xx` the rules and shapes the checker reads, `DRC0090` the report note.

use craft_api::diag::{Code, CodeInfo};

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
/// Metal in front of a line end, by the `LEF58_SPACING` rule.
pub const LEF58_EOL: Code = Code::error("DRC0013");
/// Metal in the keep-out region of a line end.
pub const EOL_KEEPOUT: Code = Code::error("DRC0014");
/// A corner too close to a corner of other metal.
pub const CORNER_SPACING: Code = Code::error("DRC0015");
/// A polygon of a rectangles-only layer with a concave corner.
pub const RECT_ONLY: Code = Code::error("DRC0016");
/// Cuts closer than the spacing table of their cut classes.
pub const CUT_CLASS_SPACING: Code = Code::error("DRC0017");
/// A cut without the overhang the enclosure rule of its class asks.
pub const CUT_CLASS_ENCLOSURE: Code = Code::error("DRC0018");
/// A via on wide metal under a `MINIMUMCUT` rule.
pub const MINIMUM_CUT: Code = Code::error("DRC0019");
/// A wire in the preferred direction off the tracks of a layer with `RIGHTWAYONGRIDONLY`.
pub const RIGHT_WAY_ON_GRID: Code = Code::error("DRC0020");
/// A cut of an obstruction joins the metal of two owners.
pub const CUT_JOIN: Code = Code::error("DRC0021");
/// A cut without the enclosure at a line end that `LEF58_ENCLOSUREWITHEOL` asks.
pub const LINE_END_ENCLOSURE: Code = Code::error("DRC0022");
/// Cuts of two cut layers closer than the spacing table between the layers asks.
pub const CUT_LAYER_SPACING: Code = Code::error("DRC0023");
/// An adjacent cut spacing.
pub const ADJACENT_CUT_SPACING: Code = Code::error("DRC0024");
/// A shape without a mask on a layer with several masks.
pub const NO_MASK: Code = Code::error("DRC0025");
/// A wire of another mask than its track on a layer with `CHECKMASK`.
pub const TRACK_MASK: Code = Code::error("DRC0026");
/// A port of a pin that must be joined with no connection to the rest of its net.
pub const OPEN_PORT: Code = Code::error("DRC0112");
/// A pin that is reached by a via inside it only, with a planar connection or a via outside.
pub const VIA_IN_PIN: Code = Code::error("DRC0113");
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

/// A gate on a routing layer whose partial area ratio is above its limit.
pub const ANTENNA_PARTIAL_AREA: Code = Code::error("DRC0201");
/// A gate on a routing layer whose partial side area ratio is above its limit.
pub const ANTENNA_PARTIAL_SIDE: Code = Code::error("DRC0202");
/// A gate on a routing layer whose cumulative area ratio is above its limit.
pub const ANTENNA_CUMULATIVE_AREA: Code = Code::error("DRC0203");
/// A gate on a routing layer whose cumulative side area ratio is above its limit.
pub const ANTENNA_CUMULATIVE_SIDE: Code = Code::error("DRC0204");
/// A gate on a cut layer whose partial area ratio is above its limit.
pub const ANTENNA_CUT_PARTIAL: Code = Code::error("DRC0205");
/// A gate on a cut layer whose cumulative area ratio is above its limit.
pub const ANTENNA_CUT_CUMULATIVE: Code = Code::error("DRC0206");
/// Input pins on routed nets without a gate area.
pub const INPUT_WITHOUT_GATE_AREA: Code = Code::note("DRC0210");
/// A routing layer with a side area antenna rule and no thickness.
pub const SIDE_RULE_WITHOUT_THICKNESS: Code = Code::warning("DRC0211");
/// Routed nets that reach top-level pins.
pub const IO_PIN_NOT_A_GATE: Code = Code::note("DRC0212");
/// A library without antenna rules.
pub const ANTENNA_NO_RULES: Code = Code::note("DRC0213");
/// More shapes in the nets of a design than the check can count.
pub const ANTENNA_TOO_MANY_SHAPES: Code = Code::error("DRC0214");
/// Pins of routed nets whose instance is not placed.
pub const PIN_UNPLACED: Code = Code::note("DRC0215");
/// Pins of routed nets that their master does not have.
pub const PIN_NOT_IN_MASTER: Code = Code::warning("DRC0216");
/// Pin shapes outside the coordinate range.
pub const PIN_SHAPE_OUT_OF_RANGE: Code = Code::warning("DRC0217");
/// The counts of an antenna check that reports instead of failing.
pub const ANTENNA_REPORT: Code = Code::note("DRC0290");

/// A layer with `RIGHTWAYONGRIDONLY` that has no tracks.
pub const RIGHT_WAY_NO_TRACKS: Code = Code::note("DRC0106");
/// Area rules with `MASK` are checked as the strictest mask.
pub const AREA_MASK_UNKNOWN: Code = Code::note("DRC0107");
/// Line end enclosure rules with `MASK` are checked on metal of every mask.
pub const ENCLOSURE_MASK_UNKNOWN: Code = Code::note("DRC0108");
/// `METALMASK` of an adjacent cut rule is not read off the metal.
pub const ADJACENT_MASK_UNKNOWN: Code = Code::note("DRC0109");
/// I/O pin shapes on a layer with several masks: the database keeps no mask of theirs.
pub const IO_PIN_MASK_UNKNOWN: Code = Code::note("DRC0110");
/// `CHECKMASK` on a layer whose tracks have no mask.
pub const TRACKS_WITHOUT_MASK: Code = Code::note("DRC0111");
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
        explanation: "A metal polygon has less area than its layer asks for: `AREA`, or a `LEF58_AREA` rule that applies to the polygon. The measure is the largest area asked for and the rectangle is the bounding box of the polygon. A polygon with an edge on a fixed shape (a shape outside the checked scope, such as a pin) is not checked. Severity: error.",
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
        code: LEF58_EOL,
        summary: "end-of-line spacing of `LEF58_SPACING`",
        explanation: "An edge shorter than the rule's width between two convex corners faces an opposite edge of another polygon, in the box of `SPACING` in front and `WITHIN` beside (or `ENDTOEND` with its extension when that edge is a line end too), with the `PARALLELEDGE` clause when it has one, and nothing lies between them. The rectangle is the space between the two edges. Severity: error.",
    },
    CodeInfo {
        code: EOL_KEEPOUT,
        summary: "end-of-line keep-out",
        explanation: "Metal of another polygon lies in the region that `LEF58_EOLKEEPOUT` extends from a line end: forward, beside and behind it. With `CORNERONLY` it counts a corner of the metal. The clauses of the rule limit the line ends and the metal it judges, and `EXACTALIGNED` sets the gap between two aligned line ends. The rectangle is the space between the line end and the metal in the region. Severity: error.",
    },
    CodeInfo {
        code: CORNER_SPACING,
        summary: "corner spacing",
        explanation: "A convex corner of a polygon faces a corner of another maximal rectangle along its diagonal, closer than the `LEF58_CORNERSPACING` row for the width of the rectangle that has the corner; the longer side of the box between them counts, the diagonal with `CORNERTOCORNER`. A row is for rectangles wider than its `WIDTH`, so a rectangle not wider than the first `WIDTH` has none. The rectangle is the box between the corners. Severity: error.",
    },
    CodeInfo {
        code: RECT_ONLY,
        summary: "shape that is not a rectangle",
        explanation: "On a layer with `LEF58_RECTONLY` a polygon has a concave corner. One violation per maximal rectangle of the polygon within the minimum width of the corner, unless all of it there is fixed. The rectangle is that maximal rectangle. Severity: error.",
    },
    CodeInfo {
        code: CUT_CLASS_SPACING,
        summary: "cut spacing of a cut class table",
        explanation: "Two cuts are closer than the `LEF58_SPACINGTABLE` entry of their cut classes and sides, or its `DEFAULT` for an entry `-`. The first spacing of an entry applies without a parallel run above `PRL`, the second with one. The rectangle is the space between the cuts. Severity: error.",
    },
    CodeInfo {
        code: CUT_CLASS_ENCLOSURE,
        summary: "enclosure of a cut class",
        explanation: "A cut has less overhang than a `LEF58_ENCLOSURE` rule of its class for that side asks in every metal rectangle of its owner that holds it. The rules are those of the largest `WIDTH` at most the width of the widest such rectangle; with none, no rule applies. The rectangle is the cut, on the metal layer. Severity: error.",
    },
    CodeInfo {
        code: MINIMUM_CUT,
        summary: "via on wide metal under a minimum cut rule",
        explanation: "A via of the owner lands on a maximal rectangle at least as wide as a `MINIMUMCUT` rule for that side, as the reference checker flags it. The rectangle is the space or common part of the two. Severity: error.",
    },
    CodeInfo {
        code: RIGHT_WAY_ON_GRID,
        summary: "wire in the preferred direction off the tracks",
        explanation: "A regular wire segment of a layer with `LEF58_RIGHTWAYONGRIDONLY` runs in the preferred direction of the layer and its centre line is not on a track of the layer (the `TRACKS` of the design, else the default track rule of the floorplan). A segment against the preferred direction, a segment of no length, a rectangle segment, special wiring and vias are not checked. The rectangle is the wire. The mask part of `CHECKMASK` is `DRC0026`. Severity: error.",
    },
    CodeInfo {
        code: CUT_JOIN,
        summary: "obstruction cut that joins two nets",
        explanation: "A cut of an obstruction (LEF `OBS`) overlaps metal of two owners on the routing layers below and above it, so the cut joins them: a short through the cut. The owners are nets, supplies or unconnected pins, never obstructions or blockages. Only a shape of the size of a cut of the layer is read as a cut: that of one of its cut classes, in either orientation, or on a layer without classes its `WIDTH` on both sides. Any other shape blocks the layer and joins nothing. The rectangle is the cut and the two owners are named; with more than two owners there is one violation for each further one. A cut whose metal is all outside the scope of the check is not reported. Severity: error.",
    },
    CodeInfo {
        code: LINE_END_ENCLOSURE,
        summary: "enclosure of a cut at a line end",
        explanation: "A cut on the layer below or above a routing layer is closer to a line end of its metal than a `LEF58_ENCLOSUREWITHEOL` rule of the layer allows: an edge between two convex corners, shorter than the rule's `eolWidth`, ends the metal beyond the cut, and the spacing in front of it and the exceptions of the rule ask for the enclosure. The measure is the enclosure asked for and the one found, and the rectangle is the cut, on the routing layer. Severity: error.",
    },
    CodeInfo {
        code: CUT_LAYER_SPACING,
        summary: "spacing between the cuts of two cut layers",
        explanation: "A cut of a cut layer is closer to a cut of the cut layer below than a `LEF58_SPACINGTABLE` with `LAYER` of the upper layer asks: the entry of the two cut classes, the second spacing when the cuts have the run length of its `PRL` clause. A table without `SAMENET` or `SAMEMETAL` is for cuts of two nets; one with them is for cuts of one net, or in one metal between the layers, which may still be a stack of a cut that covers the other unless the table has `NOSTACK`. A table with `NONZEROENCLOSURE` or `EXCEPTENCLOSURE` holds the spacing to cuts with a parallel run length only, and only where the metal of the upper cut reaches far enough past its edges: the facing edge above 0 on the layer above, or every edge above the value of the clause on the layer it names. The violation is on the upper layer and its rectangle is the one between the two cuts, their overlap when they overlap. It has no measure. Severity: error.",
    },
    CodeInfo {
        code: ADJACENT_CUT_SPACING,
        summary: "spacing of a cut with adjacent cuts",
        explanation: "A cut that has at least the number of adjacent cuts of an `ADJACENTCUTS` rule of its layer, the classic `SPACING` statement or `LEF58_SPACING`, is closer to another cut than the spacing of the rule. The clauses `ENCLOSURE`, `CUTCLASS`, `PRL` and `EXCEPTSAMEPGNET` narrow which cuts it holds for. The violation is on the cut layer and its rectangle is the one between the two cuts; between two fixed cuts that routed cuts make adjacent, it is the one between the first cut and a routed adjacent cut. It has no measure. Severity: error.",
    },
    CodeInfo {
        code: NO_MASK,
        summary: "shape without a mask on a layer with several masks",
        explanation: "A layer has several masks (`MASK` of the layer) and a shape on it has none: a regular or special wire, a via rectangle (the digit of its `MASK` for the layer is 0 or left out), a pin or an obstruction of a cell. A routing blockage, and a shape of a cut obstruction that is not of the size of a cut, are keep-outs and not reported; neither are I/O pins (`DRC0110`). A rule with a mask clause says nothing about such a shape. The rectangle is the shape. The detailed router gives its wires masks on the routing layers whose tracks have them, and counts this kind for regular wiring there only. Severity: error.",
    },
    CodeInfo {
        code: TRACK_MASK,
        summary: "wire of another mask than its track",
        explanation: "A regular wire of the default width, in the preferred direction of a layer with `LEF58_RIGHTWAYONGRIDONLY CHECKMASK`, lies on a track with another mask than its own. A wire without a mask is `DRC0025`, a wire off the tracks `DRC0020`. The rectangle is the wire. Severity: error.",
    },
    CodeInfo {
        code: OPEN_PORT,
        summary: "port of a must-join pin with no connection",
        explanation: "A pin has the LEF property `LEF58_MUSTJOINALLPORTS` and several ports, and it has a net, but no routed metal (regular or special wires and vias) joins this port to the other ports and pins of the net. The shapes of two ports are no connection. The port is open when no routed metal joins it to the piece of the net that holds the most ports and pins, or when that piece holds the port alone. The rectangle is the bounding box of the shapes of the port on its first layer, and the net is named. A pin without a net is not reported. Severity: error.",
    },
    CodeInfo {
        code: VIA_IN_PIN,
        summary: "planar connection to a via-in-pin-only pin",
        explanation: "A pin has the LEF property `LEF58_VIAINPINONLY` and routed metal (regular or special wires and vias) on a layer of the pin touches it and connects it otherwise than by a via with a cut inside its shapes: the metal on that layer leads to a via whose cuts are all outside the pin, or to another pin of the net. The pad of a via with a cut inside the pin and a wire patch from such a pad are no connection. A cut is inside when the shapes of the pin cover it; a square cut wider than the minimum width of the layer is inside when they cover the cut size along one axis and the minimum width along the other, about its centre. Each port of a pin with `LEF58_MUSTJOINALLPORTS` is a pin here. The rectangle is the bounding box of the shapes of the pin on the layer, and the net is named. Severity: error.",
    },
    CodeInfo {
        code: REPORT,
        summary: "rule check counts",
        explanation: "The rule check ran with `require = report`: the message gives the number of violations of each rule kind; the step succeeds. Severity: note.",
    },
    CodeInfo {
        code: RULE_NOT_CHECKED,
        summary: "rule not checked",
        explanation: "The library holds a rule of a layer, or a clause of one, that the checker does not check. The message names the layer and the LEF statement. Severity: note.",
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
        code: RIGHT_WAY_NO_TRACKS,
        summary: "no tracks for a layer that asks for wires on tracks",
        explanation: "A layer with `LEF58_RIGHTWAYONGRIDONLY` has no tracks in the design and the default track rule of the floorplan makes none over the die (or the design has no die), so `DRC0020` is not checked on it. The message names the layer. Severity: note.",
    },
    CodeInfo {
        code: AREA_MASK_UNKNOWN,
        summary: "area rules with a mask checked as the strictest mask",
        explanation: "A layer has `LEF58_AREA` rules with `MASK`, and masks are not read for it: pin access and the antenna repair give their shapes none, so does the router on a routing layer whose tracks have no masks, and a layer with one mask has no other to tell apart. A polygon may be on any of the masks: each mask is evaluated with its rules and the largest area counts. No rule is dropped; a polygon that is legal on its own mask only may be reported. The message names the layer. Severity: note.",
    },
    CodeInfo {
        code: ENCLOSURE_MASK_UNKNOWN,
        summary: "line end enclosure rules with a mask checked on every mask",
        explanation: "A layer has `LEF58_ENCLOSUREWITHEOL` rules with `MASK`, and masks are not read for it: pin access and the antenna repair give their shapes none, so does the router on a routing layer whose tracks have no masks, and a layer with one mask has no other to tell apart. Each such rule holds for metal of every mask. No rule is dropped; metal that is legal on its own mask only may be reported. The message names the layer. Severity: note.",
    },
    CodeInfo {
        code: ADJACENT_MASK_UNKNOWN,
        summary: "adjacent cut rules of a mask held for every mask",
        explanation: "A layer has an `ADJACENTCUTS` rule with `METALMASK`, and the masks of the metal beside it are not read: pin access and the antenna repair give their shapes none, so does the router on a routing layer whose tracks have no masks, and a layer with one mask has no other to tell apart. The rule holds whatever the mask of the metal is, which is stricter than the reference. The message names the layer. Severity: note.",
    },
    CodeInfo {
        code: IO_PIN_MASK_UNKNOWN,
        summary: "I/O pin shapes without a recorded mask",
        explanation: "The design has I/O pin shapes on a layer with several masks. The database keeps no `MASK` of `PINS`, so these shapes are checked as shapes without a mask and are not reported as `DRC0025`: no same-mask rule holds against them. The message gives the number of shapes. Severity: note.",
    },
    CodeInfo {
        code: TRACKS_WITHOUT_MASK,
        summary: "tracks without a mask on a layer that checks the mask of a wire",
        explanation: "A layer with `LEF58_RIGHTWAYONGRIDONLY CHECKMASK` and several masks has tracks without `MASK`, so a wire on one of them has no mask to compare with and `DRC0026` is not checked there. The message names the layer. Severity: note.",
    },
    CodeInfo {
        code: ANTENNA_PARTIAL_AREA,
        summary: "partial area ratio of a gate above its limit",
        explanation: "The partial net of a gate at a routing layer (its metal and cuts up to that layer, with the pins it touches) has a partial area ratio above the limit of the layer: the area of its metal on the layer, with the partial areas of its pins, times the area factor, over the gate area; with diffusion the ratio is reduced as the layer rules say and compared with the limit at the diffusion area. The message names the net, the layer, the oxide model, the gate, the ratio and the limit. Severity: error.",
    },
    CodeInfo {
        code: ANTENNA_PARTIAL_SIDE,
        summary: "partial side area ratio of a gate above its limit",
        explanation: "As `DRC0201` for the side area, the perimeter of the metal on the layer times the layer thickness. Severity: error.",
    },
    CodeInfo {
        code: ANTENNA_CUMULATIVE_AREA,
        summary: "cumulative area ratio of a gate above its limit",
        explanation: "The sum of the partial area ratios of a gate on its layers up to a routing layer (cuts only when the layer rule says `ANTENNACUMROUTINGPLUSCUT`) is above the cumulative limit of the layer. The message names the net, the layer, the oxide model, the gate, the ratio and the limit. Severity: error.",
    },
    CodeInfo {
        code: ANTENNA_CUMULATIVE_SIDE,
        summary: "cumulative side area ratio of a gate above its limit",
        explanation: "As `DRC0203` for the side area. Severity: error.",
    },
    CodeInfo {
        code: ANTENNA_CUT_PARTIAL,
        summary: "partial area ratio of a gate on a cut layer above its limit",
        explanation: "As `DRC0201` on a cut layer: the area of the cuts of the partial net. Severity: error.",
    },
    CodeInfo {
        code: ANTENNA_CUT_CUMULATIVE,
        summary: "cumulative area ratio of a gate on a cut layer above its limit",
        explanation: "As `DRC0203` on a cut layer. Severity: error.",
    },
    CodeInfo {
        code: INPUT_WITHOUT_GATE_AREA,
        summary: "input pin without a gate area",
        explanation: "Input pins of cells on routed nets have no `ANTENNAGATEAREA` for any oxide model, so they are not gates and the nets they are on are not checked through them. The message gives the count and the first pin. Severity: note.",
    },
    CodeInfo {
        code: SIDE_RULE_WITHOUT_THICKNESS,
        summary: "side area rule on a layer without thickness",
        explanation: "A routing layer has a side area antenna ratio and no `THICKNESS`, so its side area is unknown and its side ratios are not checked. The message names the layer. Severity: warning.",
    },
    CodeInfo {
        code: IO_PIN_NOT_A_GATE,
        summary: "routed nets that reach top-level pins",
        explanation: "Top-level pins are not gates (the library says nothing about the cell behind them), so they add no gate area to the nets they are on. The message gives the count of routed nets with a top-level pin and the first. Severity: note.",
    },
    CodeInfo {
        code: ANTENNA_NO_RULES,
        summary: "no antenna rules in the library",
        explanation: "No routing or cut layer of the library has an antenna rule, so the antenna check has nothing to compare with and finds no violation. Severity: note.",
    },
    CodeInfo {
        code: ANTENNA_TOO_MANY_SHAPES,
        summary: "too many shapes for the antenna check",
        explanation: "The shapes and pins of the routed nets are more than the 32-bit offsets of the check can count, so it stops. Severity: error.",
    },
    CodeInfo {
        code: PIN_UNPLACED,
        summary: "pins of unplaced instances left out of the antenna check",
        explanation: "A pin on a routed net belongs to an instance that is not placed, so it has no shape and is not a gate of the check. The message gives the count and the first pin. Severity: note.",
    },
    CodeInfo {
        code: PIN_NOT_IN_MASTER,
        summary: "pins that their master does not have",
        explanation: "A pin on a routed net has a name that the master of its instance does not have, or its instance is not a library cell, so it has no shape and is not a gate of the check. The message gives the count and the first pin. Severity: warning.",
    },
    CodeInfo {
        code: PIN_SHAPE_OUT_OF_RANGE,
        summary: "pin shapes outside the coordinate range",
        explanation: "A shape of a cell pin, placed by its instance, leaves the 32-bit coordinate range, so the shape is left out of its net. The message gives the number of pins and the first. Severity: warning.",
    },
    CodeInfo {
        code: ANTENNA_REPORT,
        summary: "antenna check counts",
        explanation: "The antenna check ran with `require = report`: the message gives the number of violations of each kind; the step succeeds. Severity: note.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "no library set",
        explanation: "The rules and the cell shapes come from the library set, and the design has none. Load one with `lib.load`. Severity: error.",
    },
];
