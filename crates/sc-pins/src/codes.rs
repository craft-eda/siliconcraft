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
/// The pin rule file does not parse.
pub const RULE_FILE: Code = Code::error("PIN0008");
/// A pin rule or pin step names a port the top module does not have.
pub const UNKNOWN_PORT: Code = Code::error("PIN0009");
/// A port is named by two rules of one kind.
pub const PORT_TWICE: Code = Code::error("PIN0010");
/// A rule of the pin rule file has a value out of range.
pub const BAD_FILE_VALUE: Code = Code::error("PIN0011");
/// A rule names a group the rule file does not define.
pub const UNKNOWN_GROUP: Code = Code::error("PIN0012");
/// A layer rule names a layer that is not in the pin layer lists.
pub const LAYER_NOT_LISTED: Code = Code::error("PIN0013");
/// Two pin rules contradict each other.
pub const CONTRADICTION: Code = Code::error("PIN0014");
/// The design has no pin layer lists.
pub const NO_GEOMETRY: Code = Code::error("PIN0015");
/// An edge interval holds fewer slots than the ports it must take.
pub const REGION_SLOTS: Code = Code::error("PIN0016");
/// The even spread was asked for with port rules in the design.
pub const EVEN_WITH_RULES: Code = Code::error("PIN0017");
/// A pin point is not on an edge of the pin boundary.
pub const OFF_BOUNDARY: Code = Code::error("PIN0018");
/// The layer of a placed pin is not a routing layer.
pub const PLACE_LAYER: Code = Code::error("PIN0019");
/// A placed pin takes the shape of its layer width.
pub const SHAPE_DEFAULT: Code = Code::note("PIN0020");
/// The design has no pin boundary.
pub const NO_BOUNDARY: Code = Code::error("PIN0021");
/// A port has no placed pin.
pub const MISSING: Code = Code::error("PIN0022");
/// A pin is not on an edge of the pin boundary.
pub const NOT_ON_EDGE: Code = Code::error("PIN0023");
/// A pin layer is not in the list of its edge.
pub const WRONG_LAYER: Code = Code::error("PIN0024");
/// A pin is not on a track of its layer.
pub const OFF_TRACK: Code = Code::error("PIN0025");
/// Two pins of one layer are closer than the minimum spacing.
pub const SPACING: Code = Code::error("PIN0026");
/// A pin is inside a corner keep-out.
pub const CORNER: Code = Code::error("PIN0027");
/// A pin is outside its edge interval.
pub const OUTSIDE_REGION: Code = Code::error("PIN0028");
/// A pin is inside an excluded edge interval.
pub const IN_EXCLUSION: Code = Code::error("PIN0029");
/// The pins of a group are not together.
pub const GROUP_APART: Code = Code::error("PIN0030");
/// The pins of an ordered group are out of order.
pub const GROUP_ORDER: Code = Code::error("PIN0031");
/// The pins of a mirrored pair are not mirrored.
pub const MIRROR: Code = Code::error("PIN0032");
/// A pin is not on a layer of its layer rule.
pub const LAYER_RULE: Code = Code::error("PIN0033");
/// The counts of a pin check that reports.
pub const CHECK_REPORT: Code = Code::note("PIN0034");
/// A point or size of a placed pin is out of range.
pub const BAD_PLACE_VALUE: Code = Code::error("PIN0035");
/// `floorplan.init` was not given `pins` and spreads the pins evenly.
pub const PINS_DEFAULT: Code = Code::note("PIN0036");
/// A setting of `floorplan.place_pins` was not given and takes its default.
pub const ASSIGN_DEFAULT: Code = Code::note("PIN0037");
/// A port, group or mirrored pair has no free slot left that it may use.
pub const NO_SLOT: Code = Code::error("PIN0038");
/// A setting of `floorplan.place_pins` is out of range.
pub const BAD_ASSIGN_VALUE: Code = Code::error("PIN0039");
/// Ports whose net has no other placed pin take the boundary centre as their anchor.
pub const NO_NET_PINS: Code = Code::note("PIN0040");
/// Ports with no register in reach take the box of their net as their anchor.
pub const NO_REGISTERS: Code = Code::note("PIN0041");
/// A pin shape is below the minimum area of its layer.
pub const BELOW_AREA: Code = Code::error("PIN0042");
/// The size given to a placed pin is below the minimum area of its layer.
pub const SIZE_BELOW_AREA: Code = Code::error("PIN0043");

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
    CodeInfo {
        code: RULE_FILE,
        summary: "the pin rule file does not parse",
        explanation: "`floorplan.pin_rules` reads a TOML file of the tables `geometry`, `group`, `region`, `mirror`, `exclude` and `layer` (see the pin rule file reference). The file is not TOML, has a key or table that the format does not define, misses a required key or has a value of the wrong type. The message names the file and gives the position and the cause. Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_PORT,
        summary: "a pin rule or pin step names a port the top module does not have",
        explanation: "Each name or pattern (`*` any run, `?` one character) of a rule must match at least one live port of the top module, and `floorplan.place_pin` must name one. A stored rule whose port is gone (renamed or removed after the rules were set) is the same error when the rules are read. The message names the rule and the name. Severity: error.",
    },
    CodeInfo {
        code: PORT_TWICE,
        summary: "a port is named by two rules of one kind",
        explanation: "A port is in at most one group, one edge interval rule, one mirrored pair and one layer rule, and at most once in each. The message names the port, the kind and both rules; merge them or drop one. Severity: error.",
    },
    CodeInfo {
        code: BAD_FILE_VALUE,
        summary: "a rule of the pin rule file has a value out of range",
        explanation: "An interval needs `from_um` below `to_um`, both 0 or more, whole numbers of DBU and within the coordinate range; a group needs a name of its own and at least one port; an interval rule and a layer rule name at least one port or group; a mirrored pair names exactly two different ports; a layer rule names at least one layer and no layer twice. The message names the rule and the value. Severity: error.",
    },
    CodeInfo {
        code: UNKNOWN_GROUP,
        summary: "a rule names a group the rule file does not define",
        explanation: "The `groups` of an interval rule or a layer rule name groups of the `group` tables of the same file. The message names the rule and the group. Severity: error.",
    },
    CodeInfo {
        code: LAYER_NOT_LISTED,
        summary: "a layer rule names a layer that is not in the pin layer lists",
        explanation: "A layer rule chooses from the pin layer lists `io_layers_horizontal` and `io_layers_vertical` (of `floorplan.init` or of the `geometry` table of the rule file). The message names the layer and both lists; add it to a list or drop it from the rule. Severity: error.",
    },
    CodeInfo {
        code: CONTRADICTION,
        summary: "two pin rules contradict each other",
        explanation: "No placement can meet the rules: an edge interval whose edge has none of the layers of the port's layer rule, an edge interval that excluded intervals cover, members of one group in intervals on different edges, a mirrored pair in one group, or a mirrored pair whose intervals are not on opposite edges. The message names the rules and the port; change one of them. Severity: error.",
    },
    CodeInfo {
        code: NO_GEOMETRY,
        summary: "the design has no pin layer lists",
        explanation: "The step needs the pin layer lists, the boundary, the spacing and the keep-out of the I/O pins, which `floorplan.init` stores in the design and the `geometry` table of a rule file sets. The design has neither. Run `floorplan.init` first or give the `geometry` table. Severity: error.",
    },
    CodeInfo {
        code: REGION_SLOTS,
        summary: "an edge interval holds fewer slots than the ports it must take",
        explanation: "The slots of an edge interval (on the layers its ports may use, without the excluded intervals) are fewer than the ports of the rule. The message names the interval, the ports and the slots; widen the interval, add layers, lower the spacing or move ports to another rule. Severity: error.",
    },
    CodeInfo {
        code: EVEN_WITH_RULES,
        summary: "the even spread was asked for with port rules in the design",
        explanation: "`floorplan.init` with `pins = \"even\"` spreads the pins in port order and honours the excluded intervals and fixed pins, but not the rules of single ports (groups, edge intervals, mirrored pairs, layer rules), and the design has some. Use `pins = \"none\"` and place the pins with `floorplan.place_pin`, or remove the port rules. The message gives the count of each kind. Severity: error.",
    },
    CodeInfo {
        code: OFF_BOUNDARY,
        summary: "a pin point is not on an edge of the pin boundary",
        explanation: "`floorplan.place_pin` puts the pin point on an edge of the boundary (the die, or the core with `io_edge = \"core\"`), not on a corner and not inside or outside it. The message gives the point and the boundary. Severity: error.",
    },
    CodeInfo {
        code: PLACE_LAYER,
        summary: "the layer of a placed pin is not a routing layer",
        explanation: "`floorplan.place_pin` names the layer of the pin, which must be a routing layer of the library set. The message names the layer and the routing layers. Severity: error.",
    },
    CodeInfo {
        code: SHAPE_DEFAULT,
        summary: "a placed pin takes the shape of its layer",
        explanation: "`floorplan.place_pin` was not given `size_um`, so the pin shape is the layer width along the edge and the depth that meets the area of the layer into the boundary, the shape `floorplan.init` gives its pins. The message gives the width and the depth. Severity: note.",
    },
    CodeInfo {
        code: NO_BOUNDARY,
        summary: "the design has no pin boundary",
        explanation: "The pins sit on the die edge, or on the core edge (the bounding box of the rows), and the design has no die, or no rows for the core edge. Run `floorplan.init` or read a DEF with a die first. Severity: error.",
    },
    CodeInfo {
        code: MISSING,
        summary: "a port has no placed pin",
        explanation: "Every live port of the top module needs a placed or fixed I/O pin. The message gives the count and the first ports. Severity: error.",
    },
    CodeInfo {
        code: NOT_ON_EDGE,
        summary: "a pin is not on an edge of the pin boundary",
        explanation: "The point of a pin lies off the edges of the boundary, or on a corner. The message gives the count, the boundary and the first pins with their points. Severity: error.",
    },
    CodeInfo {
        code: WRONG_LAYER,
        summary: "a pin layer is not in the list of its edge",
        explanation: "The pins of the left and right edges use the layers of `io_layers_horizontal`, those of the bottom and top edges the layers of `io_layers_vertical`. The message gives the count and the first pins with their edge and layer. Severity: error.",
    },
    CodeInfo {
        code: OFF_TRACK,
        summary: "a pin is not on a track of its layer",
        explanation: "The position of a pin along its edge must be a track of its layer in the direction of the edge. The message gives the count and the first pins with their position. Severity: error.",
    },
    CodeInfo {
        code: SPACING,
        summary: "two pins of one layer are closer than the minimum spacing",
        explanation: "Two pins of one layer on one edge must be at least `io_min_spacing_tracks` tracks of the layer apart; pins of two layers may share a position. The message gives the count and the first pairs with their distance and the minimum. Severity: error.",
    },
    CodeInfo {
        code: CORNER,
        summary: "a pin is inside a corner keep-out",
        explanation: "A pin must be at least the corner keep-out of its layer (`io_corner_keepout_um`, or its default) from each end of its edge. The message gives the count and the first pins with their distance to the corner and the keep-out. Severity: error.",
    },
    CodeInfo {
        code: OUTSIDE_REGION,
        summary: "a pin is outside its edge interval",
        explanation: "A port of an edge interval rule must have its pin on that edge, between `from_um` and `to_um` from the lower or left end of the boundary. The message gives the count and the first pins with their edge, position and interval. Severity: error.",
    },
    CodeInfo {
        code: IN_EXCLUSION,
        summary: "a pin is inside an excluded edge interval",
        explanation: "No pin may sit inside an excluded interval of its edge, ends included. The message gives the count and the first pins with the interval. Severity: error.",
    },
    CodeInfo {
        code: GROUP_APART,
        summary: "the pins of a group are not together",
        explanation: "The pins of a group sit on one edge with no pin of another port between the first and the last of them. Only the members with a pin on an edge are compared; the others are `PIN0022` or `PIN0023`. The message gives the count of groups and the first ones with the edges or the pin between. Severity: error.",
    },
    CodeInfo {
        code: GROUP_ORDER,
        summary: "the pins of an ordered group are out of order",
        explanation: "The pins of a group with `ordered = true` follow the order of its port list counter-clockwise (the members with a pin on an edge): to the right on the bottom edge, up on the right edge, to the left on the top edge, down on the left edge. The message gives the count of groups and the first pair out of order. Severity: error.",
    },
    CodeInfo {
        code: MIRROR,
        summary: "the pins of a mirrored pair are not mirrored",
        explanation: "The two pins of a mirrored pair sit on opposite edges (bottom and top, or left and right) at the same position along the edge. A pair with a member without a pin on an edge is `PIN0022` or `PIN0023` only. The message gives the count of pairs and the first ones with both pins. Severity: error.",
    },
    CodeInfo {
        code: LAYER_RULE,
        summary: "a pin is not on a layer of its layer rule",
        explanation: "A port of a layer rule must have its pin on one of the layers of the rule. The message gives the count and the first pins with their layer and the layers of the rule. Severity: error.",
    },
    CodeInfo {
        code: CHECK_REPORT,
        summary: "the counts of a pin check that reports",
        explanation: "`floorplan.pin_check` with `require = \"report\"` found violations and gives the count of each kind instead of one error per kind. Severity: note.",
    },
    CodeInfo {
        code: BAD_PLACE_VALUE,
        summary: "a point or size of a placed pin is out of range",
        explanation: "`at_um` and `size_um` of `floorplan.place_pin` must be whole numbers of DBU within the coordinate range, and each size above 0. The message names the value. Severity: error.",
    },
    CodeInfo {
        code: PINS_DEFAULT,
        summary: "floorplan.init spreads the pins evenly because `pins` is not given",
        explanation: "`floorplan.init` was not given `pins`, so it takes `even`, the default its reference documents: one pin per port without a fixed pin, spread evenly over the free slots in port order. Give `pins = \"even\"` to state it, or `pins = \"none\"` to place the pins with the pin steps. Severity: note.",
    },
    CodeInfo {
        code: ASSIGN_DEFAULT,
        summary: "a setting of floorplan.place_pins takes its default",
        explanation: "`floorplan.place_pins` was not given `anchor`, `section_slots` or `max_move_um`. `anchor` takes `net` (the cost of a slot is the HPWL of the port's net with the pin in it, as in the reference pin placer), `section_slots` takes 200 (the section size of the reference pin placer) and without `max_move_um` a pin may move any distance. The message names the setting and the value used. Severity: note.",
    },
    CodeInfo {
        code: NO_SLOT,
        summary: "a port, group or mirrored pair has no free slot left that it may use",
        explanation: "`floorplan.place_pins` places groups first, then mirrored pairs, then the other ports, and each takes free slots that its rules allow: outside the excluded intervals and fixed pins, inside its edge interval, on a layer of its layer rule and within `max_move_um` of its pin. A group needs a run of free slots on one edge with no pin between its ends, a pair two free slots across the boundary from each other. The slots left do not fit the named group, pair or port. The message names it and what it needs. Widen its edge interval, add layers, raise `max_move_um` or remove fixed pins in the way. Severity: error.",
    },
    CodeInfo {
        code: BAD_ASSIGN_VALUE,
        summary: "a setting of floorplan.place_pins is out of range",
        explanation: "`section_slots` must be above 0 and `max_move_um` a finite number, 0 or more, that fits the coordinate range. The message names the setting and its value. Severity: error.",
    },
    CodeInfo {
        code: NO_NET_PINS,
        summary: "ports whose net has no other placed pin take the boundary centre as their anchor",
        explanation: "The cost of a slot is measured from the other pins of the port's net. A port without a net, or whose net has no instance pin and no fixed pin, has none; its anchor is the centre of the pin boundary, the rule of the reference pin placer for pins without a placed cell. The message gives the count and the first ports. Severity: note.",
    },
    CodeInfo {
        code: NO_REGISTERS,
        summary: "ports with no register in reach take the box of their net as their anchor",
        explanation: "With `anchor = \"registers\"`, the anchor of a port is the box of the registers that its net reaches through combinational cells (the registers it loads for an input, those that drive it for an output). A port whose net reaches no register takes the box of the other pins of its net instead. The message gives the count and the first ports. Severity: note.",
    },
    CodeInfo {
        code: BELOW_AREA,
        summary: "a pin shape is below the minimum area of its layer",
        explanation: "The shape of a placed or fixed pin has less area than `AREA` of its layer. The message gives the count and the first pins with their area and the area of the layer. A pin of `floorplan.init` or `floorplan.place_pins` meets it; a pin from a file or a step that does not may not. Severity: error.",
    },
    CodeInfo {
        code: SIZE_BELOW_AREA,
        summary: "the size given to a placed pin is below the minimum area of its layer",
        explanation: "`floorplan.place_pin` was given a `size_um` whose area is less than `AREA` of the layer. The step never lengthens a size it was given. The message gives the size, the areas and the depth the pin needs at that size along the edge. Severity: error.",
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
        for c in CODES {
            let want = if [
                DEFAULT,
                SHAPE_DEFAULT,
                CHECK_REPORT,
                PINS_DEFAULT,
                ASSIGN_DEFAULT,
                NO_NET_PINS,
                NO_REGISTERS,
            ]
            .contains(&c.code)
            {
                "Severity: note."
            } else {
                "Severity: error."
            };
            assert!(c.explanation.ends_with(want), "{}", c.code.as_str());
        }
        assert_eq!(CODES.len(), 42);
    }
}
