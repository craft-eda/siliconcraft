//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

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
/// The rule file has I/O tables and no `io` table.
pub const IO_NO_TABLE: Code = Code::error("PIN0044");
/// An I/O table names a guide that does not exist.
pub const IO_UNKNOWN_GUIDE: Code = Code::error("PIN0045");
/// A value of an I/O table is out of range or the table is malformed.
pub const IO_BAD_VALUE: Code = Code::error("PIN0046");
/// An `io_supply` places itself after something that cannot hold it.
pub const IO_BAD_REF: Code = Code::error("PIN0047");
/// A pad port is in two I/O rules.
pub const IO_PORT_TWICE: Code = Code::error("PIN0048");
/// A pad port is also in a pin rule.
pub const IO_PORT_RULE: Code = Code::error("PIN0049");
/// A supply pad has the name of an instance of the top module.
pub const IO_NAME_TAKEN: Code = Code::error("PIN0050");
/// `io_cells` names a cell that is not in the libraries, or a supply pad that is not an I/O cell.
pub const IO_UNKNOWN_CELL: Code = Code::error("PIN0051");
/// `io_cells` names a cell for a role outside the candidates the library gives it.
pub const IO_ROLE_MISMATCH: Code = Code::error("PIN0052");
/// The rule file and a decided library hint about a supply domain disagree.
pub const IO_HINT: Code = Code::warning("PIN0053");
/// A supply role has no cell to fill it.
pub const IO_NO_SUPPLY_CELL: Code = Code::error("PIN0054");
/// A supply role used by a supply pad has no net.
pub const IO_NO_SUPPLY_NET: Code = Code::error("PIN0055");
/// The nets of `io_supply_nets` contradict each other or a pad port.
pub const IO_SUPPLY_CLASH: Code = Code::error("PIN0056");
/// The position grid of the I/O cells cannot be derived.
pub const IO_NO_GRID: Code = Code::error("PIN0057");
/// The position grid is the width of the narrowest filler.
pub const IO_GRID_FILLER: Code = Code::note("PIN0058");
/// `slot_um` is not a multiple of the position grid of the I/O cells.
pub const IO_SLOT_GRID: Code = Code::error("PIN0059");
/// A pad position is not a multiple of the position grid.
pub const IO_OFF_GRID: Code = Code::error("PIN0060");
/// A supply pad has the name of a pad port.
pub const IO_SUPPLY_PORT_NAME: Code = Code::error("PIN0061");
/// The library's database unit is not valid.
pub const IO_LIB_DBU: Code = Code::error("PIN0062");
/// `io_cells` names no cell for a supply role the library cannot decide.
pub const IO_AMBIGUOUS_CELL: Code = Code::error("PIN0063");
/// A named I/O cell is not a whole number of grid steps wide.
pub const IO_CELL_OFF_GRID: Code = Code::error("PIN0064");

/// An absolute pad position was not a step of the grid and took the nearest step.
pub const IO_SNAPPED: Code = Code::note("PIN0065");
/// A supply role has no ring rail on its net.
pub const IO_ROLE_NOT_REACHED: Code = Code::error("PIN0066");
/// Two guides with rules meet and no corner cell is named or decided: the grid has no corner.
pub const IO_CORNER_UNDECIDED: Code = Code::note("PIN0067");
/// Two guides with rules meet and the library decides several corner cells.
pub const IO_CORNER_SEVERAL: Code = Code::error("PIN0068");

/// An `io_pad_cell` names a cell that cannot be a signal pad.
pub const IO_PAD_CELL_CELL: Code = Code::error("PIN0069");
/// An `io_pad_cell` names a pin the cell does not have or uses a pin twice.
pub const IO_PAD_CELL_PIN: Code = Code::error("PIN0070");
/// A cell is in two `io_pad_cell` entries.
pub const IO_PAD_CELL_TWICE: Code = Code::error("PIN0071");

/// An `io_pad_cell` names a pad pin that Liberty does not mark.
pub const IO_PAD_CELL_MARKED: Code = Code::error("PIN0072");
/// An `io_pad_cell` gives a pin the opposite supply use of its LEF.
pub const IO_PAD_CELL_USE: Code = Code::error("PIN0073");

/// Slots of the pin boundary lie behind macros and take no pin.
pub const BEHIND_MACROS: Code = Code::note("PIN0074");
/// The slots left in front of the macros are fewer than the ports to place.
pub const MACROS_SHORT: Code = Code::error("PIN0075");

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
        explanation: "The shape of a placed or fixed pin has less area than the minimum of its layer: the largest of `AREA` and every `LEF58_AREA` rule. The message gives the count and the first pins with their area and the area of the layer. A pin of `floorplan.init` or `floorplan.place_pins` meets it; a pin from a file or a step that does not may not. Severity: error.",
    },
    CodeInfo {
        code: SIZE_BELOW_AREA,
        summary: "the size given to a placed pin is below the minimum area of its layer",
        explanation: "`floorplan.place_pin` was given a `size_um` whose area is less than the minimum of the layer (the largest of `AREA` and every `LEF58_AREA` rule). The step never lengthens a size it was given. The message gives the size, the areas and the depth the pin needs at that size along the edge. Severity: error.",
    },
    CodeInfo {
        code: IO_NO_TABLE,
        summary: "the rule file has I/O tables and no `io` table",
        explanation: "The file has an `io_cells`, `io_supply_nets`, `io_group`, `io_pad` or `io_supply` table and no `io` table. The `io` table holds the offset of the ring, which every I/O table needs. Add `[io]` with `offset_um`. Severity: error.",
    },
    CodeInfo {
        code: IO_UNKNOWN_GUIDE,
        summary: "an I/O table names an unknown guide",
        explanation: "An `io_group`, `io_pad` or `io_supply` table names a guide that is not one of the guides of the design. The message lists the guides. Guides are named by a string, so a later kind of guide needs no new rule. Severity: error.",
    },
    CodeInfo {
        code: IO_BAD_VALUE,
        summary: "a value of an I/O table is out of range",
        explanation: "An I/O table has a value out of range or a malformed entry: an offset, grid, position, pitch or interval that is not a finite whole number of DBU, below 0 (or 0 where it must be above 0) or reversed; an empty or repeated name, an `io_group` without ports, a `pitch_um` with a spacing that is not `pitch` or `spacing = \"pitch\"` without it, an `io_supply` with both or neither of `after` and `at_um`, an `io_pad` pattern that matches more than one port, empty or repeated `fillers`, or an empty net name. The message names the table, the key and the value. Severity: error.",
    },
    CodeInfo {
        code: IO_BAD_REF,
        summary: "an io_supply is placed after a name that does not work",
        explanation: "The `after` key of an `io_supply` names itself, a name that is no pad port of the file and no supply pad, a pad on another guide, a pad port of an `io_group` that is not ordered, a pad that another supply pad already follows directly, or a chain of supply pads that leads back to it. The message names the supply pad and the cause. Severity: error.",
    },
    CodeInfo {
        code: IO_PORT_TWICE,
        summary: "a pad port is in two I/O rules",
        explanation: "A port is in two `io_group` tables, or in an `io_group` and an `io_pad`. A port has one pad. The message names both rules. Severity: error.",
    },
    CodeInfo {
        code: IO_PORT_RULE,
        summary: "a pad port is also in a pin rule",
        explanation: "A port that has a pad (an `io_group` or `io_pad`) is also in a `group`, `region`, `mirror` or `layer` table. The pin steps leave pad ports alone, so that rule would never apply. The message names both rules. Severity: error.",
    },
    CodeInfo {
        code: IO_NAME_TAKEN,
        summary: "a supply pad has the name of an existing instance",
        explanation: "An `io_supply` is a new instance, and the top module already has an instance of that name that the I/O steps did not make (an instance they made, listed in the pin rule record, is the pad of that row). The message names the supply pad. Severity: error.",
    },
    CodeInfo {
        code: IO_UNKNOWN_CELL,
        summary: "`io_cells` names a cell that is no I/O cell or is a core cell",
        explanation: "A cell named in `io_cells` is not in any library of the design, or is in one and is not an I/O cell (a cell with no pad, bond pad or corner marker) while the name is for a supply pad. A cell with no I/O marker at all may be named for the corner, the fillers or the bond pad (the file decides its role) when its LEF class is `PAD`, `BLOCK`, `ENDCAP`, `COVER` or `RING`; a cell of class `CORE` (logic, spacer, tap, antenna, tie or feed-through) is never a corner, filler or bond pad. The message says which. Severity: error.",
    },
    CodeInfo {
        code: IO_ROLE_MISMATCH,
        summary: "`io_cells` names a cell for a role it cannot fill",
        explanation: "A cell named in `io_cells` has a role that is decided by a library marker and is not the named one, has candidates that do not include it, or (for a supply role) has no pin of the polarity of the role. The message gives the named role and what the library says. Severity: error.",
    },
    CodeInfo {
        code: IO_HINT,
        summary: "the rule file overrides a decided domain hint of the library",
        explanation: "`io_cells` names a cell as a core supply pad, and the library puts every supply of that polarity of the cell in the I/O ring (the rail powers or references the pad pins of a signal pad). The domain of a library is a hint: the rule file decides which pad feeds which net. The message names the cell, the role and the hint. Severity: warning.",
    },
    CodeInfo {
        code: IO_NO_SUPPLY_CELL,
        summary: "a supply role has no cell",
        explanation: "An `io_supply` has a role for which `io_cells` names no cell and the library has no supply pad with a pin of the polarity of the role (outside the other domain, when the library decides it). Name the cell in `io_cells`. Severity: error.",
    },
    CodeInfo {
        code: IO_NO_SUPPLY_NET,
        summary: "a supply role has no net",
        explanation: "An `io_supply` has a role, and `io_supply_nets` gives no net for that role. The table decides which net each role feeds. Severity: error.",
    },
    CodeInfo {
        code: IO_SUPPLY_CLASH,
        summary: "the supply nets contradict each other",
        explanation: "A power role and a ground role of `io_supply_nets` have the same net, or a role has the name of a pad port. Two roles of one polarity may share a net (joined grounds). The message names the roles and the net. Severity: error.",
    },
    CodeInfo {
        code: IO_NO_GRID,
        summary: "the position grid is not known",
        explanation: "The pads name no site and no filler is named in `io_cells` or decided by the library, or the pads name sites of different widths. Give `slot_um` in the `io` table. Severity: error.",
    },
    CodeInfo {
        code: IO_GRID_FILLER,
        summary: "the position grid is the width of the narrowest filler",
        explanation: "The pads name no site (a macro `SITE` is optional in LEF), so the grid is the width of the narrowest filler, because fill must close every gap exactly. The message names the filler and the width. Give `slot_um` to set the grid. Severity: note.",
    },
    CodeInfo {
        code: IO_SLOT_GRID,
        summary: "`slot_um` is not a multiple of the position grid",
        explanation: "The `io` table gives a `slot_um` that is not a multiple of the width of every pad site (or of the narrowest filler when the pads name no site). The message gives the slot and the widths. Severity: error.",
    },
    CodeInfo {
        code: IO_OFF_GRID,
        summary: "a pad position is off the position grid",
        explanation: "The `at_um` of an `io_pad` or an `io_supply`, or the `from_um`, `to_um` or `pitch_um` of an `io_group`, is not a multiple of the position grid. The message names the rule, the key and both values. Severity: error.",
    },
    CodeInfo {
        code: IO_SUPPLY_PORT_NAME,
        summary: "a supply pad has the name of a pad port",
        explanation: "An `io_supply` is named like a pad port of an `io_group` or `io_pad`, so `after` could mean either. The message names the supply pad and the rule of the port. Severity: error.",
    },
    CodeInfo {
        code: IO_LIB_DBU,
        summary: "the library has a database unit that is not valid",
        explanation: "The library has a number of DBU per micron that cannot convert the microns of the I/O tables (0 or out of range). This is a fault of the library, not of the rule file. The message gives the value. Severity: error.",
    },
    CodeInfo {
        code: IO_AMBIGUOUS_CELL,
        summary: "a supply role has several cells and the file names none",
        explanation: "An `io_supply` has a role, `io_cells` names no cell for it, and the library has several supply pads that fit, or only pads with no Liberty supplies (a LEF power or ground pin is no proof of one role). The message lists the candidates. Name one in `io_cells`. Severity: error.",
    },
    CodeInfo {
        code: IO_CELL_OFF_GRID,
        summary: "a named I/O cell is not a multiple of the position grid wide",
        explanation: "A corner, filler or supply pad named in `io_cells` has a width that is not a multiple of the position grid, so the fill and the abutment along a guide could not close the gaps. The message names the cell, its width and the grid. Severity: error.",
    },
    CodeInfo {
        code: IO_CORNER_SEVERAL,
        summary: "the library decides several corner cells",
        explanation: "Two guides with rules meet, so the grid of each starts at the inner edge of the corner between them, and the library decides several corner cells while `io_cells corner` names none. The message lists them. Name the cell in `io_cells corner`. Severity: error.",
    },
    CodeInfo {
        code: IO_PAD_CELL_CELL,
        summary: "an `io_pad_cell` names a cell that cannot be a signal pad",
        explanation: "An `io_pad_cell` entry makes a cell a signal pad, with its outer pin and the use of its supply pins, for a cell whose files do not decide it (a LEF-only pad with no direction and no use on its pins, such as an analog pad). The cell must be an I/O cell of a library of the design (LEF class `PAD`) whose role is not decided as another role by a marker. The message names the cell and what the library says. Severity: error.",
    },
    CodeInfo {
        code: IO_PAD_CELL_PIN,
        summary: "an `io_pad_cell` names a pin that the cell does not have or uses a pin twice",
        explanation: "`pad_pin`, `power_pins` and `ground_pins` of an `io_pad_cell` name pins of the cell. The outer pin is no supply, a pin is power or ground and not both, and a list names a pin once. The message names the entry, the key and the pin. Severity: error.",
    },
    CodeInfo {
        code: IO_PAD_CELL_TWICE,
        summary: "a cell is in two `io_pad_cell` entries",
        explanation: "One `io_pad_cell` entry gives the outer pin and the supply pins of a cell; a second one for the same cell would say them twice. Merge the two. The message names the cell. Severity: error.",
    },
    CodeInfo {
        code: IO_PAD_CELL_MARKED,
        summary: "an `io_pad_cell` names a pad pin that Liberty does not mark",
        explanation: "The entry of an `io_pad_cell` fills only what the library leaves open. A cell whose Liberty file marks a pin as the pad (`is_pad`) has that pin as its outer pin, and `pad_pin` must be one of the marked pins. The message names the entry, the pin and the marked pins. Severity: error.",
    },
    CodeInfo {
        code: IO_PAD_CELL_USE,
        summary: "an `io_pad_cell` gives a pin the opposite supply use of its LEF",
        explanation: "The entry of an `io_pad_cell` fills only what the library leaves open. A pin whose LEF `USE` is ground cannot be in `power_pins`, and one whose `USE` is power cannot be in `ground_pins`; a pin with no supply use takes the use of the entry. The message names the entry, the key, the pin and its LEF use. Severity: error.",
    },
    CodeInfo {
        code: BEHIND_MACROS,
        summary: "slots of the pin boundary lie behind macros and take no pin",
        explanation: "`floorplan.place_pins` takes no slot whose way into the core a placed macro closes on the slot's layer: the macro, grown by its halo, spans the slot's position along the edge, and less than one site lies between it and the core edge on that side, so no cell fits between the macro and the pin. A layer on which the macro has no obstruction or pin shape routes over it, and its slots stay. The message gives the count of such slots per edge. Severity: note.",
    },
    CodeInfo {
        code: MACROS_SHORT,
        summary: "the slots left in front of the macros are fewer than the ports to place",
        explanation: "`floorplan.place_pins` takes no slot behind a macro (see `PIN0074`). Without those slots the free slots of the boundary are fewer than the ports to place. The message gives the ports, the free slots in front of the macros and the slots behind them per edge. Move the macros off the edges (or leave a row of cells between them and the core edge), add a pin layer that routes over the macros, or widen the boundary. Severity: error.",
    },
    CodeInfo {
        code: IO_SNAPPED,
        summary: "absolute pad positions took the nearest step of the grid",
        explanation: "The `io` table has `snap = \"nearest\"`, and some `at_um` of an `io_pad` or `io_supply` is not a step of the position grid of its guide (counted from the inner edge of its start corner). Each takes the nearest step; a position half way between two steps takes the step with the higher coordinate of the die, as the reference rounds its `-location`. The stored rules hold the steps. The tie rule is that of the reference only where the length of the guide between its corners is a multiple of the grid (the reference counts in the coordinates of the die, ours count from the far end on the top and left guides). The message counts the positions and names the first. Without `snap` the same position is `PIN0060`. Severity: note.",
    },
    CodeInfo {
        code: IO_ROLE_NOT_REACHED,
        summary: "a supply role has no ring rail on its net",
        explanation: "An `io_supply` has a role with a net in `io_supply_nets`, and no power or ground pin of the polarity of the role on its pad cell has a name that `io_ring_nets` puts on that net. The pad then feeds no ring rail. The message names the pad, the role, the net and the pins of the cell. Add the pin that carries the supply to `io_ring_nets`. Severity: error.",
    },
    CodeInfo {
        code: IO_CORNER_UNDECIDED,
        summary: "no corner cell anchors the grid of the guides that meet",
        explanation: "Two guides with rules meet, so the grid of each starts at the inner edge of the corner between them, and `io_cells corner` names no corner cell and the library decides none. The grid of each guide then starts at its start, with no corner extent (the default of this format); `floorplan.finish_io` with `corners = true` is `FLP0101`. The message says so. Severity: note.",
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
                IO_GRID_FILLER,
                IO_SNAPPED,
                IO_CORNER_UNDECIDED,
                BEHIND_MACROS,
            ]
            .contains(&c.code)
            {
                "Severity: note."
            } else if c.code == IO_HINT {
                "Severity: warning."
            } else {
                "Severity: error."
            };
            assert!(c.explanation.ends_with(want), "{}", c.code.as_str());
        }
        assert_eq!(CODES.len(), 74);
    }
}
