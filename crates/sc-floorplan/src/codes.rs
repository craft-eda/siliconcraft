//! The diagnostic codes of this crate.

use craft_api::diag::{Code, CodeInfo};

/// A floorplan parameter is out of range.
pub const BAD_PARAM: Code = Code::error("FLP0001");
/// The site cannot be chosen.
pub const SITE: Code = Code::error("FLP0002");
// `FLP0003` (the I/O layer is not a routing layer) is retired and never reused: the pin layer
// lists are checked by `sc-pins` (`PIN0006`).
/// The design already has a die, rows or I/O pins.
pub const EXISTING: Code = Code::error("FLP0004");
/// The design has an instance of a master that is not a row-based standard cell.
pub const MACRO: Code = Code::error("FLP0005");
/// The top module has an instance of a module.
pub const HIERARCHICAL: Code = Code::error("FLP0006");
/// The top module has no cell instance.
pub const NO_AREA: Code = Code::error("FLP0007");
/// The die does not fit the database coordinate range.
pub const TOO_LARGE: Code = Code::error("FLP0008");
/// The design has no library set.
pub const NO_LIBRARY: Code = Code::error("FLP0009");
/// The design has no top module.
pub const NO_TOP: Code = Code::error("FLP0010");
// `FLP0011` (two I/O pins land on the same point) is retired and never reused: a layer serves
// edges of one direction only, so the slots of one layer never meet.
/// The core has more rows than the cap.
pub const TOO_MANY_ROWS: Code = Code::error("FLP0012");
/// The site has no positive size.
pub const SITE_SIZE: Code = Code::error("FLP0013");
/// The core margin does not fit the database coordinate range.
pub const MARGIN_RANGE: Code = Code::error("FLP0014");
// `FLP0015` (I/O pins on an edge with no track keep the unsnapped location) is retired and
// never reused: pins take slots on tracks, and too few slots is `PIN0004` of `sc-pins`.

/// A block does not fit the core, or the fixed blocks do not fit together.
pub const MACRO_FIT: Code = Code::error("FLP0016");
/// The design has instances of abstract estimated block views (note).
pub const ESTIMATED_MACROS: Code = Code::note("FLP0017");
/// The top module has an instance of a module whose definition is kept.
pub const KEPT: Code = Code::error("FLP0018");

/// A supply net declaration is not valid.
pub const SUPPLY_DECL: Code = Code::error("FLP0019");
/// Instances have PG pins that no supply net connects.
pub const UNCONNECTED_PG: Code = Code::warning("FLP0020");
/// A power net pattern matches a ground pin, or the reverse.
pub const PG_USE: Code = Code::error("FLP0021");
/// The power grid plan is not valid.
pub const PLAN: Code = Code::error("FLP0022");
/// The design has no supply nets.
pub const NO_SUPPLY: Code = Code::error("FLP0023");
/// The grid has built strategies.
pub const BUILT: Code = Code::error("FLP0024");
/// A strategy cannot be built or removed.
pub const STRATEGY: Code = Code::error("FLP0025");
/// The rails cannot be taken from the cells.
pub const RAIL_PINS: Code = Code::error("FLP0026");
/// No via can be made at a crossing.
pub const VIA: Code = Code::error("FLP0027");
/// PG pins do not reach the power grid.
pub const PIN_OFF_GRID: Code = Code::error("FLP0028");
/// Crossings of the power grid have no via.
pub const MISSING_VIA: Code = Code::error("FLP0029");
/// Shapes of the power grid are floating.
pub const FLOATING: Code = Code::error("FLP0030");
/// Recorded shapes of a strategy are no longer in the design.
pub const STALE: Code = Code::note("FLP0031");
/// The tap or end cap parameters are not valid.
pub const TAP_PARAM: Code = Code::error("FLP0032");
/// An instance name of a tap or end cap is taken.
pub const NAME_TAKEN: Code = Code::error("FLP0033");
/// Some tap positions have no free site.
pub const TAP_SKIPPED: Code = Code::note("FLP0034");
/// The power grid plan is the default plan from the knobs.
pub const DEFAULT_PLAN: Code = Code::note("FLP0035");
/// The design has no rows.
pub const NO_ROWS: Code = Code::error("FLP0036");
/// Crossings without a via because a blockage covers them.
pub const BLOCKED: Code = Code::note("FLP0037");
/// The counts of the power grid check.
pub const CHECK_REPORT: Code = Code::note("FLP0038");

/// The design has no power grid plan.
pub const NO_PLAN: Code = Code::error("FLP0039");
/// A supply net of the plan is not a net of the top module.
pub const SUPPLY_NET_MISSING: Code = Code::error("FLP0040");
/// `floorplan.pdn_remove` was given both strategies and a use.
pub const REMOVE_PARAMS: Code = Code::error("FLP0041");
/// Crossings where no cut of the via rule fits the overlap get no via (note).
pub const VIA_SKIPPED: Code = Code::note("FLP0042");
/// Declaring the supply nets again dropped strategies that name a net no longer declared.
pub const STRATEGY_DROPPED: Code = Code::warning("FLP0043");
/// The tracks take the default rule: the LEF pitch and offset of every routing layer (note).
pub const DEFAULT_TRACKS: Code = Code::note("FLP0045");
/// A track rule names a layer that is not a routing layer of the library set.
pub const TRACK_LAYER: Code = Code::error("FLP0046");
/// A track rule value is out of range.
pub const BAD_TRACK_RULE: Code = Code::error("FLP0047");
/// A track rule leaves a layer, or one axis of it, without tracks.
pub const NO_LAYER_TRACKS: Code = Code::warning("FLP0048");
/// Tracks need a die.
pub const NO_DIE: Code = Code::error("FLP0049");
/// A macro halo is not a length.
pub const HALO_PARAM: Code = Code::error("FLP0050");
/// A macro is not placed, so it has no halo.
pub const HALO_UNPLACED: Code = Code::error("FLP0051");
/// A macro or its halo does not fit the database units where it is placed.
pub const HALO_DBU: Code = Code::error("FLP0052");
/// A via of the power grid connects nothing on one of its layers, or is tied to no wire.
pub const UNCONNECTED_VIA: Code = Code::error("FLP0053");
/// The first findings of the power grid check, by shape.
pub const CHECK_LIST: Code = Code::note("FLP0054");
/// A via array of the plan does not fit the wires of a crossing.
pub const VIA_ARRAY_MISFIT: Code = Code::note("FLP0055");
/// A macro to place names no instance of the design.
pub const MACRO_UNKNOWN: Code = Code::error("FLP0056");
/// A macro to place names an instance that is not a block.
pub const MACRO_NOT_BLOCK: Code = Code::error("FLP0057");
/// A macro is given twice.
pub const MACRO_TWICE: Code = Code::error("FLP0058");
/// A macro is given an orientation its symmetry does not allow.
pub const MACRO_ORIENT: Code = Code::error("FLP0059");
/// A macro corner is off the manufacturing grid.
pub const MACRO_OFF_GRID: Code = Code::error("FLP0060");
/// A macro is placed in a design without rows.
pub const MACRO_NO_CORE: Code = Code::error("FLP0061");
/// A macro is not inside the core.
pub const MACRO_OFF_CORE: Code = Code::error("FLP0062");
/// A macro outline leaves the coordinate range.
pub const MACRO_DBU: Code = Code::error("FLP0063");
/// Two macros overlap.
pub const MACRO_OVERLAP: Code = Code::error("FLP0064");
/// A macro position is not a whole number of DBU.
pub const MACRO_VALUE: Code = Code::error("FLP0065");
/// The macro placement file cannot be read as its format.
pub const MACRO_FILE: Code = Code::error("FLP0066");
/// The macro placement step has no source or more than one.
pub const MACRO_SOURCE: Code = Code::error("FLP0067");
/// A block component of the placed DEF has no position.
pub const MACRO_DEF_UNPLACED: Code = Code::error("FLP0068");
/// `die_um` and `core_um` are given together with the area values.
pub const BOTH_SIZES: Code = Code::error("FLP0069");
/// `die_um` or `core_um` is given without the other.
pub const DIE_CORE_PAIR: Code = Code::error("FLP0070");
/// Neither the area values nor `die_um` and `core_um` are complete.
pub const NO_SIZE: Code = Code::error("FLP0071");
/// A value of `die_um` or `core_um` is not a valid length.
pub const DIE_VALUE: Code = Code::error("FLP0072");
/// The core is not inside the die.
pub const CORE_OUTSIDE_DIE: Code = Code::error("FLP0073");
/// The core is not on the site and row grid.
pub const CORE_OFF_GRID: Code = Code::error("FLP0074");
/// The core is smaller than the cells it must hold.
pub const CORE_TOO_SMALL: Code = Code::error("FLP0075");
/// A placed pad instance overlaps the core.
pub const PAD_IN_CORE: Code = Code::error("FLP0076");
/// The design has pad instances that the plan leaves outside the core.
pub const PADS: Code = Code::note("FLP0077");
/// A trial placement places the pad instances as movable points of zero area.
pub const PADS_TRIAL: Code = Code::note("FLP0078");
/// A placed pad instance is not inside the die.
pub const PAD_OUTSIDE_DIE: Code = Code::error("FLP0079");
/// A port with an I/O rule has no pad.
pub const PAD_NO_PAD: Code = Code::error("FLP0080");
/// A pad port has no I/O rule.
pub const PAD_NO_RULE: Code = Code::error("FLP0081");
/// A signal pad cell has no outer pin that can be named.
pub const PAD_NO_OUTER_PIN: Code = Code::error("FLP0082");
/// A pad has two ports, or a port reaches two pads.
pub const PAD_AMBIGUOUS: Code = Code::error("FLP0083");
/// An I/O group of pad ports is not ordered.
pub const PAD_UNORDERED: Code = Code::error("FLP0084");
/// The pads of a group do not fit their interval of the guide.
pub const PAD_NO_FIT: Code = Code::error("FLP0085");
/// Two pads of a guide overlap.
pub const PAD_OVERLAP: Code = Code::error("FLP0086");
/// A pad is not inside its guide.
pub const PAD_OUTSIDE_GUIDE: Code = Code::error("FLP0087");
/// `floorplan.place_pads` with `require = "report"` leaves guides that cannot hold their pads.
pub const PADS_REPORT: Code = Code::note("FLP0088");
/// A setting of `floorplan.place_pads` was not given and takes its default.
pub const PADS_DEFAULT: Code = Code::note("FLP0089");
/// The design has no I/O rules.
pub const NO_IO_RULES: Code = Code::error("FLP0090");
/// `guides` of `floorplan.place_pads` names something that is not a guide with rules.
pub const PAD_BAD_GUIDES: Code = Code::error("FLP0091");
/// The pads need a die.
pub const PADS_NO_DIE: Code = Code::error("FLP0092");
/// The side of the bond pad of a pad cell cannot be told.
pub const PAD_NO_SIDE: Code = Code::error("FLP0093");
/// A pad placed now overlaps a pad of another guide, or a pad that stays where it is.
pub const PAD_OVERLAP_ACROSS: Code = Code::error("FLP0094");
/// The length of a pad along its guide is not a whole number of grid steps.
pub const PAD_LENGTH_OFF_GRID: Code = Code::error("FLP0095");
/// The stored I/O rules contradict themselves.
pub const PAD_RULES_INCONSISTENT: Code = Code::error("FLP0096");
/// A pad that the plan places would lie outside the die.
pub const PAD_OFFSET_OUT_OF_DIE: Code = Code::error("FLP0097");
/// A pad of the ring is not placed or not made.
pub const IO_NOT_PLACED: Code = Code::error("FLP0098");
/// An I/O cell is not on its guide or not on the position grid.
pub const IO_OFF_GUIDE: Code = Code::error("FLP0099");
/// A pad is inside a corner square.
pub const PAD_IN_CORNER: Code = Code::error("FLP0100");
/// The ring needs a corner cell and the rules and the libraries give none.
pub const IO_NO_CORNER: Code = Code::error("FLP0101");
/// The sides on which a corner cell abuts cannot be told.
pub const IO_CORNER_SIDES: Code = Code::error("FLP0102");
/// The guides need fillers and the rules and the libraries give none.
pub const IO_NO_FILLER: Code = Code::error("FLP0103");
/// A gap of a guide does not fill exactly.
pub const IO_GAP_UNFILLED: Code = Code::error("FLP0104");
/// Two I/O cells overlap.
pub const IO_OVERLAP: Code = Code::error("FLP0105");
/// The name of a cell the finish makes is taken.
pub const IO_FINISH_NAME_TAKEN: Code = Code::error("FLP0106");
/// A guide that is filled has a gap.
pub const IO_GAP: Code = Code::error("FLP0110");
/// Two cells of a run touch but do not abut.
pub const IO_NOT_ABUTTING: Code = Code::error("FLP0111");
/// A supply pin of a run is not on the net of its role.
pub const IO_PIN_NOT_ON_NET: Code = Code::error("FLP0112");
/// A run has no supply pad of a role it needs.
pub const IO_RUN_NO_SUPPLY: Code = Code::error("FLP0113");
/// An I/O group is out of order or outside its interval.
pub const IO_GROUP: Code = Code::error("FLP0114");
/// The terminal of a pad port is not on its pad.
pub const IO_TERMINAL_OFF_PAD: Code = Code::error("FLP0115");
/// A signal pad has no port.
pub const IO_PAD_NO_PORT: Code = Code::error("FLP0116");
/// A port has no pad on a chip with pads.
pub const IO_PORT_NO_PAD: Code = Code::note("FLP0117");
/// A pad has no shape for its terminal.
pub const IO_NO_PIN_SHAPE: Code = Code::error("FLP0118");
/// Bond pads are asked for and no bond pad cell is named.
pub const IO_NO_BOND_CELL: Code = Code::note("FLP0119");
/// The I/O checks of `floorplan.pin_check` found violations.
pub const IO_CHECK_REPORT: Code = Code::note("FLP0120");
/// A setting of `floorplan.finish_io` was not given and takes its default.
pub const IO_FINISH_DEFAULT: Code = Code::note("FLP0121");
/// A supply pad of an `io_supply` row is not made.
pub const IO_SUPPLY_NOT_MADE: Code = Code::error("FLP0122");
/// A pad is not at a step of the position grid of its guide.
pub const IO_PAD_OFF_GRID: Code = Code::error("FLP0123");
/// A filler is on no guide.
pub const IO_FILLER_OFF_GUIDE: Code = Code::error("FLP0124");
/// A corner is not on a corner square.
pub const IO_CORNER_OFF_SQUARE: Code = Code::error("FLP0125");
/// The bond pad cell has no single pin with shapes.
pub const IO_BOND_PINS: Code = Code::error("FLP0126");
/// The side of a filler that faces the die edge cannot be told.
pub const IO_FILLER_SIDE: Code = Code::error("FLP0127");
/// Ring rails that no `io_ring_nets` entry names are on ring nets of their run.
pub const IO_RING_NET_DEFAULT: Code = Code::note("FLP0128");
/// The stored ring nets are not the ring of the cells and rules now.
pub const IO_RING_STALE: Code = Code::error("FLP0129");
/// A ring net has a power pin and a ground pin.
pub const IO_RING_USE: Code = Code::error("FLP0130");
/// A ring net has the name of a signal net of the netlist.
pub const IO_RING_NET_SIGNAL: Code = Code::error("FLP0131");
/// A ring net is a supply net of the power grid of the other polarity.
pub const IO_RING_NET_POLARITY: Code = Code::error("FLP0132");
/// A side of the core ring leaves the die or the coordinate range.
pub const RING_OFF_DIE: Code = Code::error("FLP0133");
/// A side of the core ring meets a blockage or a cell.
pub const RING_BLOCKED: Code = Code::error("FLP0134");
/// The strategy of pad straps has no core supply pad of its nets.
pub const PAD_STRAP_NO_PADS: Code = Code::error("FLP0135");
// `FLP0136` (a core supply pad has no pin on the net of its role) is retired and never reused:
// the rules refuse a role whose pad cell has no pin on its net when they are read (`PIN0066`).
/// A pin of a core supply pad has no shape a strap can start on.
pub const PAD_NO_SHAPE: Code = Code::error("FLP0137");
/// There is no core ring band of the net on the side of the pad.
pub const PAD_STRAP_NO_RING: Code = Code::error("FLP0138");
/// A pad strap meets a blockage or a shape of another net.
pub const PAD_STRAP_BLOCKED: Code = Code::error("FLP0139");
/// A core supply pad does not reach the core grid.
pub const PAD_UNREACHED: Code = Code::error("FLP0140");
/// A pad strap touches no pad pin or no ring of its net.
pub const PAD_STRAP_OPEN: Code = Code::error("FLP0141");
/// A core ring does not close.
pub const RING_OPEN: Code = Code::error("FLP0142");
/// The net of a core supply pad is not a supply net of the right polarity.
pub const PAD_NET_POLARITY: Code = Code::error("FLP0143");
/// A new shape of the power grid overlaps a special shape of another net on its layer.
pub const SHAPE_ON_OTHER_NET: Code = Code::error("FLP0144");
/// A via stack lands on a special shape of another net on a layer it passes.
pub const STACK_ON_OTHER_NET: Code = Code::error("FLP0145");
/// Special shapes or via metal of different nets overlap or touch on a layer.
pub const SHORT: Code = Code::error("FLP0146");
/// A side of the core ring overlaps a shape of an I/O cell on its layer.
pub const RING_ON_CELL: Code = Code::error("FLP0147");
/// A pad strap is not in one piece with a ring band of its net.
pub const PAD_STRAP_OFF_RING: Code = Code::error("FLP0148");
/// The bands of a core ring are not one connected piece.
pub const RING_PIECES: Code = Code::error("FLP0149");
// `FLP0150` (the two patterns of one core ring do not agree) is retired and never reused: a core
// ring is one pattern with both layers and widths, so there is nothing to agree.
/// A strategy with several nets has a gap of 0 between their shapes.
pub const SPACING_ZERO: Code = Code::error("FLP0151");
/// A pin shape of a core supply pad gets no strap.
pub const PAD_STRAP_DROPPED: Code = Code::note("FLP0152");
/// Crossings without a stack of vias because its metal would touch a macro pin of another net.
pub const PIN_STACKS: Code = Code::note("FLP0153");
/// Sites that no tap reaches and that have no free site for one.
pub const TAP_UNSERVED: Code = Code::note("FLP0154");
/// A supply net of the power grid or the pad rules that the power intent does not declare.
pub const SUPPLY_NET_UNDECLARED: Code = Code::error("FLP0155");
/// A supply port of the power intent that no net of the power grid carries.
pub const SUPPLY_PORT_NO_NET: Code = Code::error("FLP0156");
/// One supply rule serves every domain although the domains of the power intent differ in the nets of that use.
pub const SUPPLY_RULE_ONE_FOR_ALL: Code = Code::error("FLP0157");
/// A power domain whose primary supply has no supply net of the top scope: the grid rules are not compared for it.
pub const DOMAIN_NO_TOP_SUPPLY: Code = Code::note("FLP0158");
/// The utilisation of the standard cells without the macro area, next to the utilisation.
pub const CELL_UTILISATION: Code = Code::note("FLP0159");
/// The raw routing capacity of each layer: the track length inside the core.
pub const RAW_CAPACITY: Code = Code::note("FLP0160");
/// `floorplan.blockage` is given no rectangle.
pub const BLOCKAGE_NONE: Code = Code::error("FLP0161");
/// A rectangle of `floorplan.blockage` has a value that is not finite, or is not a box.
pub const BLOCKAGE_RECT: Code = Code::error("FLP0162");
/// A rectangle of `floorplan.blockage` is not inside the die.
pub const BLOCKAGE_OUTSIDE: Code = Code::error("FLP0163");
/// A rectangle of `floorplan.blockage` does not fit the database units.
pub const BLOCKAGE_DBU: Code = Code::error("FLP0164");
/// `floorplan.blockage` needs a die.
pub const BLOCKAGE_NO_DIE: Code = Code::error("FLP0165");
/// The top module has an instance of a block with no frame in the trial.
pub const BLOCK_NO_FRAME: Code = Code::error("FLP0166");
/// A PG pin touches only wires that are not joined to the main power grid of its net.
pub const PIN_DISJOINT: Code = Code::error("FLP0167");
/// The named tap master is of class `CORE`.
pub const TAP_CORE_CLASS: Code = Code::note("FLP0168");
/// Channels of rail pieces that get no repair strap because none fits.
pub const CHANNEL_NO_STRAP: Code = Code::warning("FLP0169");
/// Strap pieces that touch no shape of their net.
pub const STRAP_NO_CROSSING: Code = Code::note("FLP0170");
/// A vertical strap strategy is built before the rails: no repair straps are made.
pub const CHANNEL_NO_RAILS: Code = Code::note("FLP0171");
/// Strap pieces overlap their net only where no via fits and are not made (note).
pub const STRAP_NO_VIA_FITS: Code = Code::note("FLP0172");
/// The file of a trial placement has no tracks on a layer whose LEF gives no default rule (warning).
pub const TRIAL_NO_TRACKS: Code = Code::warning("FLP0173");
/// The mask of a track rule is not one the layer has.
pub const BAD_TRACK_MASK: Code = Code::error("FLP0174");
/// No first mask of the tracks of a layer agrees with the cell pins.
pub const NO_TRACK_MASK: Code = Code::error("FLP0175");
/// The first track masks chosen from the cell pins.
pub const CHOSEN_TRACK_MASKS: Code = Code::note("FLP0176");
/// Several track patterns of a layer with several masks and no mask given.
pub const TRACK_MASK_PATTERNS: Code = Code::error("FLP0177");
/// The file of a trial placement has no tracks on a layer whose masks cannot be chosen (warning).
pub const TRIAL_NO_TRACK_MASK: Code = Code::warning("FLP0178");
/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: BOTH_SIZES,
        summary: "the die is given and also sized from the cell area",
        explanation: "`floorplan.init` sizes the core in one of two ways: from the cell area (`utilisation`, `aspect_ratio` and `core_margin_um`) or as given (`die_um` and `core_um`). Both at once would leave one of them unused, so it is an error. The message names the area values that were given. Severity: error.",
    },
    CodeInfo {
        code: DIE_CORE_PAIR,
        summary: "die_um and core_um are given without each other",
        explanation: "`die_um` and `core_um` fix the die and the core together; the core is placed inside the die, so one without the other has no meaning, and neither has a default. Severity: error.",
    },
    CodeInfo {
        code: NO_SIZE,
        summary: "the floorplan has no size",
        explanation: "`floorplan.init` needs `utilisation`, `aspect_ratio` and `core_margin_um` (none has a default: no published default exists), or `die_um` and `core_um`. The message names the area values that are missing. Severity: error.",
    },
    CodeInfo {
        code: DIE_VALUE,
        summary: "a value of die_um or core_um is not a valid length",
        explanation: "Each value of `die_um` (`[width, height]`) and `core_um` (`[x0, y0, x1, y1]`) must be finite and a whole number of DBU inside the coordinate range. The die has a positive width and height; the core has `0 <= x0 < x1` and `0 <= y0 < y1`. The message names the value. Severity: error.",
    },
    CodeInfo {
        code: CORE_OUTSIDE_DIE,
        summary: "the core is not inside the die",
        explanation: "The die starts at (0, 0) and has the size of `die_um`; the core of `core_um` must lie inside it (it may touch the die edge). The message gives both in DBU. Severity: error.",
    },
    CodeInfo {
        code: CORE_OFF_GRID,
        summary: "the core is not on the site and row grid",
        explanation: "The rows of a given core start at its lower-left corner, so the corner and the width must be whole sites in x and the corner and the height whole rows in y. Nothing is rounded. The message gives the site and the nearest core inside the one given. Severity: error.",
    },
    CodeInfo {
        code: CORE_TOO_SMALL,
        summary: "the core is smaller than the cells it must hold",
        explanation: "The sum of the areas of the standard cells and blocks is larger than the area of the core of `core_um`. The message gives both in square DBU. Severity: error.",
    },
    CodeInfo {
        code: PAD_IN_CORE,
        summary: "a placed pad instance overlaps the core",
        explanation: "Pad instances are fixed outside the core. A pad that is already placed (for example by a DEF) must not overlap the core, which the rows would otherwise run under. The message names the first pad, the core and the number of such pads. Severity: error.",
    },
    CodeInfo {
        code: PADS_TRIAL,
        summary: "a trial placement places the pad instances as movable points of zero area",
        explanation: "The trial floorplan of `place.trial` and the wire model `trial` has no pad ring: the pad instances of the design are movable points of zero area of the trial placement: they are no macro of the legaliser and add no density, however large the pad is, and their pins are in the nets and have the location of the point for the wire model. Their area is no part of the core area, and the trial positions are not kept: `floorplan.place_pads` places the pads. The message gives the number. Severity: note.",
    },
    CodeInfo {
        code: PAD_OUTSIDE_DIE,
        summary: "a placed pad instance is not inside the die",
        explanation: "A pad instance that is already placed (for example by a DEF) must lie inside the die with its whole outline, turned as it is placed. The message names the pad, its outline and the die. Severity: error.",
    },
    CodeInfo {
        code: PADS,
        summary: "pad instances stay outside the core",
        explanation: "The design has instances of pad masters. `floorplan.init` adds nothing of them to the area of the core and does not place them; a pad must be placed before placement, which never moves it and refuses an unplaced one (`PLC0002`). The message gives the number. Severity: note.",
    },
    CodeInfo {
        code: MACRO_UNKNOWN,
        summary: "a macro to place names no instance of the design",
        explanation: "`floorplan.place_macro` names each macro by its instance name, and the design has no live instance of that name. A placed DEF names such an instance when its component has the master of a block of the library set. The message names the instance. Check the name against the netlist; hierarchical names use `/`. Severity: error.",
    },
    CodeInfo {
        code: MACRO_NOT_BLOCK,
        summary: "a macro to place names an instance that is not a block",
        explanation: "`floorplan.place_macro` places block instances (LEF `CLASS BLOCK`) only. The named instance is a standard cell, another class or an instance of a module. The message names the instance and its master. Severity: error.",
    },
    CodeInfo {
        code: MACRO_TWICE,
        summary: "a macro is given twice",
        explanation: "One `floorplan.place_macro` step gives the same instance two positions. Give each macro once. The message names the instance. Severity: error.",
    },
    CodeInfo {
        code: MACRO_ORIENT,
        summary: "a macro is given an orientation its symmetry does not allow",
        explanation: "A macro may take `N` and the orientations that the `SYMMETRY` of its LEF master reaches from `N`: `X` mirrors about the x axis (`FS`), `Y` about the y axis (`FN`), `R90` turns by 90 degrees (`W`), and their combinations. The message names the macro, its master, its symmetry and the orientations it allows. Severity: error.",
    },
    CodeInfo {
        code: MACRO_OFF_GRID,
        summary: "a macro corner is off the manufacturing grid",
        explanation: "The lower-left corner of the placed outline of a macro must be a multiple of the manufacturing grid of the technology (LEF `MANUFACTURINGGRID`). A library set without a grid has no such check. The message gives the corner and the grid in DBU. Severity: error.",
    },
    CodeInfo {
        code: MACRO_NO_CORE,
        summary: "a macro is placed in a design without rows",
        explanation: "`floorplan.place_macro` checks that each macro lies inside the core, the box of the placement rows, and the design has no row. Run `floorplan.init` first. Severity: error.",
    },
    CodeInfo {
        code: MACRO_OFF_CORE,
        summary: "a macro is not inside the core",
        explanation: "The placed outline of a macro, its master size in its orientation from the given corner, must lie inside the core, the box of the placement rows. The message gives the outline and the core in DBU. Severity: error.",
    },
    CodeInfo {
        code: MACRO_DBU,
        summary: "a macro outline leaves the coordinate range",
        explanation: "The given corner plus the size of the master passes the largest coordinate of the database units. The message names the macro and the corner. Severity: error.",
    },
    CodeInfo {
        code: MACRO_OVERLAP,
        summary: "two macros overlap",
        explanation: "After `floorplan.place_macro` two macro outlines would share area: two given macros, or a given one and a macro already placed. Outlines that only touch do not overlap. The message names the pair that comes first in instance order and the shared rectangle in DBU. Severity: error.",
    },
    CodeInfo {
        code: MACRO_VALUE,
        summary: "a macro position is not a whole number of DBU",
        explanation: "A position of `floorplan.place_macro` in microns must be finite and a whole number of database units within the coordinate range; a placed DEF must have database units per micron that the library's are a whole multiple of. The message names the macro or the file and the value. Severity: error.",
    },
    CodeInfo {
        code: MACRO_FILE,
        summary: "the macro placement file cannot be read as its format",
        explanation: "The `file` of `floorplan.place_macro` is not a TOML file of `[[macro]]` tables with `instance`, `at_um` and `orient` and nothing else. The message gives the parser's reason. Severity: error.",
    },
    CodeInfo {
        code: MACRO_SOURCE,
        summary: "the macro placement step has no source or more than one",
        explanation: "`floorplan.place_macro` takes its macros from exactly one of `macros`, `file` and `def`. Severity: error.",
    },
    CodeInfo {
        code: MACRO_DEF_UNPLACED,
        summary: "a block component of the placed DEF has no position",
        explanation: "`floorplan.place_macro` with `def` takes the position of every component that is a block instance of the design, and the component is `UNPLACED` or has no status. The message names the component. Severity: error.",
    },
    CodeInfo {
        code: HALO_PARAM,
        summary: "a macro halo is not a length",
        explanation: "The halo of `floorplan.macro_halos` must be a finite number of microns that is 0 or more and fits the database units. The message gives the value. Severity: error.",
    },
    CodeInfo {
        code: HALO_DBU,
        summary: "a macro or its halo does not fit the database units",
        explanation: "`floorplan.macro_halos` grows the outline of each placed macro by the halo, and the outline or the grown rectangle of a macro passes the largest coordinate of the database units where the macro is placed. The message names the macro. Severity: error.",
    },
    CodeInfo {
        code: HALO_UNPLACED,
        summary: "a macro is not placed, so it has no halo",
        explanation: "`floorplan.macro_halos` puts a blockage around each macro where it is placed, so every block instance must be placed first, by the placement steps or by `floorplan.init` with `macros = \"fixed\"`. The message names the macro. Severity: error.",
    },
    CodeInfo {
        code: BAD_PARAM,
        summary: "a floorplan parameter is out of range",
        explanation: "Utilisation must be a number above 0 and at most 1, the aspect ratio (height over width) a number above 0, and the core margin a number of microns that is 0 or more. The message names the parameter. No parameter has a default. Severity: error.",
    },
    CodeInfo {
        code: SITE,
        summary: "the placement site cannot be chosen",
        explanation: "Rows need one site of class CORE. Without a `site` parameter the library set must have exactly one such site; with one, the name must be one of them. The message lists the candidates. Name the site in the `site` parameter. Severity: error.",
    },
    CodeInfo {
        code: EXISTING,
        summary: "the design already has a floorplan",
        explanation: "The design has a die area, placement rows or I/O pins that are not fixed (fixed pins stay where they are). The command does not overwrite them. Remove them first or skip the step. Severity: error.",
    },
    CodeInfo {
        code: MACRO,
        summary: "the design has an instance of a master that is not a row-based standard cell and not accepted",
        explanation: "An instance of a cover or ring master is not a row-based cell and is not accepted, and an instance of a block master needs the `macros` parameter (`movable` or `fixed`). Their area is not left out silently. Remove such instances from the netlist before this step, or set `macros` for blocks. Instances of pad masters are accepted (`FLP0077`). Severity: error.",
    },
    CodeInfo {
        code: HIERARCHICAL,
        summary: "the top module has an instance of a module",
        explanation: "The area of an instance of a module of the design is not known to this command. Flatten the design first. Severity: error.",
    },
    CodeInfo {
        code: NO_AREA,
        summary: "the top module has no cell instance",
        explanation: "The core area is the cell area over the utilisation, so a design without cells has no core. Severity: error.",
    },
    CodeInfo {
        code: TOO_LARGE,
        summary: "the die does not fit the coordinate range",
        explanation: "The die computed from the area, utilisation, aspect ratio and margin has a coordinate above the largest database unit value. Raise the utilisation or lower the margin. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY,
        summary: "the design has no library set",
        explanation: "Rows and cell areas come from the library set. Load a library first. Severity: error.",
    },
    CodeInfo {
        code: NO_TOP,
        summary: "the design has no top module",
        explanation: "The I/O pins belong to the ports of the top module. Load a netlist first. Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_ROWS,
        summary: "the core has more rows than the cap",
        explanation: "The aspect ratio and the utilisation give a core with more rows than `MAX_ROWS` (the message names both numbers). A plan with that many rows costs memory in proportion, and no die of a real design comes near the cap. Check the aspect ratio: it is height over width. Severity: error.",
    },
    CodeInfo {
        code: SITE_SIZE,
        summary: "the site has no positive size",
        explanation: "A row needs a site whose width and height are above 0 DBU. The library set holds a site with another size. Severity: error.",
    },
    CodeInfo {
        code: MARGIN_RANGE,
        summary: "the core margin does not fit the coordinate range",
        explanation: "The core margin in microns, converted to database units, is above the largest coordinate. Lower `core_margin_um`. Severity: error.",
    },
    CodeInfo {
        code: MACRO_FIT,
        summary: "a block does not fit the core",
        explanation: "With `macros` set, a block instance is wider or taller than the core, or, with `fixed`, the blocks packed along the bottom edge of the core do not fit in it together. The message names the block, its master and the sizes. Lower the utilisation, change the aspect ratio or use `movable`. Severity: error.",
    },
    CodeInfo {
        code: ESTIMATED_MACROS,
        summary: "the design has instances of abstract estimated block views",
        explanation: "Some block instances have a master with the `sc_abstract` property: a generated view whose area and timing come from a fitted model, not from a layout. The core area counts their model area. The message gives the count and the masters. Severity: note.",
    },
    CodeInfo {
        code: KEPT,
        summary: "the top module has an instance of a kept definition",
        explanation: "An instance in the top module is of a module whose definition is a block (`design.block`). Flatten leaves such an instance as one unit, and a floorplan needs a block master with a size for it, which a module does not have. The message names the instance and the module. Give the module a library block master. Severity: error.",
    },
    CodeInfo {
        code: SUPPLY_DECL,
        summary: "a supply net declaration is not valid",
        explanation: "The `nets` of `floorplan.supply_nets` must be a non-empty list. Each entry needs a name that no other entry has and at least one pin name pattern, and no pattern may be empty. The message names the entry. Severity: error.",
    },
    CodeInfo {
        code: UNCONNECTED_PG,
        summary: "instances have PG pins that no supply net connects",
        explanation: "A power or ground pin of the master of an instance matches the pin patterns of no supply net. The pin is left without a supply, and `floorplan.pdn_check` reports it. The message gives the number of such pins and the first ones as `instance/pin`. Add a pattern for the pin. Severity: warning.",
    },
    CodeInfo {
        code: PG_USE,
        summary: "a power net pattern matches a ground pin, or the reverse",
        explanation: "The first supply net whose patterns match a PG pin name connects it, and its use (power or ground) must be the use of the pin in the library. The message names the net, the pin and the master. Severity: error.",
    },
    CodeInfo {
        code: PLAN,
        summary: "the power grid plan is not valid",
        explanation: "A pattern or strategy of `floorplan.pdn_plan` breaks a rule: the plan has no strategy, a name is empty or repeated, a layer is not a routing layer of the library, a straps pattern lacks a field (layer, direction, width, spacing, pitch, offset), a width or pitch is not above 0 or a spacing or offset is below 0, a strap width is odd (the centre line must be on the DBU grid), a group of straps is wider than the pitch, a strategy names an unknown pattern, a net that is not a supply net or a net twice, a region is empty, a via rule is not a generate rule of the two adjacent layers it is given for, or the knob `pdn.layers` does not name three layers for the default plan. The message names the pattern, strategy or knob and the rule. Severity: error.",
    },
    CodeInfo {
        code: NO_SUPPLY,
        summary: "the design has no supply nets",
        explanation: "The power grid commands need the supply nets that `floorplan.supply_nets` declares. Run it first. Severity: error.",
    },
    CodeInfo {
        code: BUILT,
        summary: "the grid has built strategies",
        explanation: "The command would change the supply nets or the plan of strategies that have shapes in the design. Remove the shapes with `floorplan.pdn_remove` first. Severity: error.",
    },
    CodeInfo {
        code: STRATEGY,
        summary: "a strategy cannot be built or removed",
        explanation: "`floorplan.pdn` builds strategies that are in the plan and not built yet; `floorplan.pdn_remove` removes strategies that are built. The message names the strategy and why. Severity: error.",
    },
    CodeInfo {
        code: RAIL_PINS,
        summary: "the rails cannot be taken from the cells",
        explanation: "A rails pattern takes the position and width of each rail from the power and ground pins of the cells in the rows: a pin shape on the rail layer that spans the whole cell width. No cell of the row site has such a pin for a net of the strategy, two masters place the rail of one net differently, or the centre of the rail is half a DBU off the grid. The message names the site, the net and the masters. Severity: error.",
    },
    CodeInfo {
        code: VIA,
        summary: "no via can be made at a crossing",
        explanation: "A crossing of two shapes of one net on different layers needs a via between each pair of adjacent routing layers between them, from a generate via rule of the library, and the library has no generate rule for one of the pairs (or none whose width ranges admit the wires), or a layer index of the stored plan is not a layer of the library. The message names the layers. Severity: error.",
    },
    CodeInfo {
        code: PIN_OFF_GRID,
        summary: "PG pins do not reach the power grid",
        explanation: "A power or ground pin of a placed instance, with a shape on a routing layer, touches no special wiring of its supply net on that layer, or matches no supply net. The message gives the number of such pins and the first ones as `instance/pin`. Pins without a shape on a routing layer (well and substrate pins) are not checked. Severity: error.",
    },
    CodeInfo {
        code: MISSING_VIA,
        summary: "crossings of the power grid have no via",
        explanation: "A horizontal and a vertical shape of special wiring of one supply net on different layers overlap, the plan connects the two layers (a plan without connections connects every pair), no blockage covers the stack, and some pair of adjacent routing layers between them has no via of the net inside the overlap. The message gives the number of such crossings and the first ones. Severity: error.",
    },
    CodeInfo {
        code: FLOATING,
        summary: "shapes of the power grid are floating",
        explanation: "The wires of a supply net are not one connected piece: wires that touch on a layer and vias whose metal touches them join; every piece but the largest is floating. Only wires are counted; a via without a connection is `FLP0053`. The message gives the number of floating shapes per net and the first ones. Severity: error.",
    },
    CodeInfo {
        code: STALE,
        summary: "recorded shapes of a strategy are no longer in the design",
        explanation: "`floorplan.pdn_remove` removes the shapes recorded for a strategy. Some of them were deleted by other means, so there was nothing to remove for them. The message gives the counts. Severity: note.",
    },
    CodeInfo {
        code: TAP_PARAM,
        summary: "the tap or end cap parameters are not valid",
        explanation: "The tap master must be a cell of class `CORE WELLTAP` or `CORE` (a `CORE` master with only power and ground pins is taken when it is named, see `FLP0168`; one with a signal pin is refused; a pad, a block, a filler and the other classes are refused) of the row site, the end cap master a cell of the row site, both must allow the orientation of every row, and `distance_um` must be above 0 and at least the tap width. The message names the master or the parameter. Severity: error.",
    },
    CodeInfo {
        code: NAME_TAKEN,
        summary: "an instance name of a tap or end cap is taken",
        explanation: "Tap cells are named `TAP_<row>_<k>` and end caps `ENDCAP_<row>_L` and `ENDCAP_<row>_R`. An instance of the top module has one of these names, for example from an earlier run. Severity: error.",
    },
    CodeInfo {
        code: TAP_CORE_CLASS,
        summary: "the named tap master is of class CORE",
        explanation: "The tap master given to `floorplan.tapcells` has the LEF class `CORE`, not `CORE WELLTAP`. A kit's LEF can class its tap cell this way. The master is named explicitly, so it is used as a tap cell. The message names the master and its class. Severity: note.",
    },
    CodeInfo {
        code: TAP_SKIPPED,
        summary: "some tap positions have no free site",
        explanation: "A tap position is covered by a placed instance, a placement blockage or an end cap, and no free site was found before the next position. The message gives the number of skipped positions. Severity: note.",
    },
    CodeInfo {
        code: DEFAULT_PLAN,
        summary: "the power grid plan is the default plan from the knobs",
        explanation: "`floorplan.pdn_plan` was given no patterns and no strategies, so it stores the default plan that the `pdn` knobs describe: rails and two strap layers over all supply nets, and the macro pins pattern when a placed macro has a supply pin that matches a supply net. The message lists the values. Severity: note.",
    },
    CodeInfo {
        code: NO_ROWS,
        summary: "the design has no rows",
        explanation: "Rails, the default region and tap cells need placement rows. Run `floorplan.init` first. Severity: error.",
    },
    CodeInfo {
        code: TAP_UNSERVED,
        summary: "some sites have no well tap cell within the distance and no free site for one",
        explanation: "After the tap positions, `floorplan.tapcells` adds taps where a fixed macro or a hard placement blockage leaves sites with no tap in reach. A site stays unserved when no free site for a tap lies within the distance of it on its row. The message gives the number of sites; `place.check` reports the cells on them as `PLC0110`. Severity: note.",
    },
    CodeInfo {
        code: PIN_STACKS,
        summary: "crossings without a stack of vias because it would touch a macro pin of another net",
        explanation: "The metal of the stack of vias of a crossing of two shapes of one net, on a layer it passes, would touch a pin of a placed macro that is not of the net, so the build left the stack out and recorded the crossing in the strategy. `floorplan.pdn_check` does not ask for a via at the recorded crossings, counts them in `left_out_stacks` and still reports every other crossing without a via. The message gives the number. Severity: note.",
    },
    CodeInfo {
        code: BLOCKED,
        summary: "crossings without a via because a blockage covers them",
        explanation: "A crossing of two shapes of one net has a blockage or a macro shape on a layer of its via stack, so no via was made. `floorplan.pdn_check` does not count it as missing. The message gives the number. Severity: note.",
    },
    CodeInfo {
        code: CHECK_REPORT,
        summary: "the counts of the power grid check",
        explanation: "With `require` set to `report`, `floorplan.pdn_check` reports the pins that do not reach the grid, the crossings without a via and the floating shapes in one note instead of errors. Severity: note.",
    },
    CodeInfo {
        code: NO_PLAN,
        summary: "the design has no power grid plan",
        explanation: "`floorplan.pdn` and `floorplan.pdn_remove` work on the plan that `floorplan.pdn_plan` stores. Run it first. Severity: error.",
    },
    CodeInfo {
        code: SUPPLY_NET_MISSING,
        summary: "a supply net of the plan is not a net of the top module",
        explanation: "The plan names a supply net that the top module no longer has, for example because it was deleted after `floorplan.supply_nets` made it. Declare the supply nets again. Severity: error.",
    },
    CodeInfo {
        code: REMOVE_PARAMS,
        summary: "`floorplan.pdn_remove` was given both strategies and a use",
        explanation: "The shapes to remove are chosen by tag (`strategies`) or by use (`use`), not both. Severity: error.",
    },
    CodeInfo {
        code: VIA_SKIPPED,
        summary: "crossings where no via fits get none",
        explanation: "A crossing of two shapes of one net on different layers overlaps too little for one cut of the via rule with its enclosures (for example a strap that ends inside a rail), or the cut array cannot be centred on the DBU grid, so no via was made. `floorplan.pdn_check` counts such a crossing as missing. The message gives the number and the first one. Severity: note.",
    },
    CodeInfo {
        code: STRATEGY_DROPPED,
        summary: "strategies of nets no longer declared are dropped",
        explanation: "`floorplan.supply_nets` replaces the list of supply nets. A strategy of the power grid plan that names a net the new list does not declare cannot be built, so it is removed from the plan; its pattern stays. The message names each dropped strategy with its missing nets. Declare the strategies again with `floorplan.pdn_plan`. Severity: warning.",
    },
    CodeInfo {
        code: DEFAULT_TRACKS,
        summary: "the tracks take the LEF pitch and offset of every routing layer",
        explanation: "`floorplan.init` or `floorplan.tracks` was not given `tracks`, so every routing layer gets tracks from its pitch and offset of the technology LEF, in both directions, by the rule of the reference floorplanner (`make_tracks` without arguments). The message lists the layers with their offsets and pitches. Severity: note.",
    },
    CodeInfo {
        code: TRACK_LAYER,
        summary: "a track rule names a layer that is not a routing layer",
        explanation: "Each rule of `tracks` names a routing layer of the loaded library set. The message names the rule, the name and the routing layers. Severity: error.",
    },
    CodeInfo {
        code: BAD_TRACK_RULE,
        summary: "a track rule value is out of range",
        explanation: "`tracks` must hold at least one rule, and each offset must be a finite number, 0 or more, and each pitch above 0, each a whole number of DBU in the coordinate range. A layer without a rule takes its LEF pitch and offset when `tracks` is not given, and those must meet the same ranges (a negative LEF offset needs a rule). The message names the layer, the value and where it comes from. Severity: error.",
    },
    CodeInfo {
        code: NO_LAYER_TRACKS,
        summary: "a track rule leaves a layer without tracks",
        explanation: "A rule makes no tracks on a layer, or on one axis of it: the offset of an axis is past the die side (the layer then gets no tracks, as in the reference), the die leaves no room for a track whose half width stays inside, or, for the default rule, the layer has no LEF pitch. The message names the layer, the axis and the cause. Severity: warning.",
    },
    CodeInfo {
        code: NO_DIE,
        summary: "tracks need a die",
        explanation: "Tracks run over the die, so `floorplan.tracks` needs a design with a die: run `floorplan.init` or read a DEF with a `DIEAREA` first. Severity: error.",
    },
    CodeInfo {
        code: UNCONNECTED_VIA,
        summary: "a via of the power grid is not connected",
        explanation: "A via of special wiring of a supply net does not connect: its metal, on its lower or upper layer, touches no wire and no other via of the net, or it and the vias it touches reach no wire at all. Pins are not wires here, so a via that lands only on a cell or macro pin counts too. The message gives the number of such vias and the first ones with the layer. Severity: error.",
    },
    CodeInfo {
        code: VIA_ARRAY_MISFIT,
        summary: "a via array of the plan does not fit the wires of a crossing",
        explanation: "A stack at a crossing uses a via array of the plan whose cuts, centred on the crossing, leave a wire it lands on, so the crossing gets no stack. `floorplan.pdn_check` counts such a crossing as missing. The message gives the number and the first one. Severity: note.",
    },
    CodeInfo {
        code: CHECK_LIST,
        summary: "the first findings of the power grid check, by shape",
        explanation: "With `require` set to `report`, `floorplan.pdn_check` lists the first floating shapes, crossings without a via and unconnected vias, and counts the unconnected vias. `FLP0038` gives the other counts. Severity: note.",
    },
    CodeInfo {
        code: PAD_NO_PAD,
        summary: "a port with an I/O rule has no pad",
        explanation: "An `io_group` or `io_pad` of the stored I/O rules names a port, and the net of that port reaches no outer pin of a signal pad instance of the top module. The outer pin of a pad cell is its only non-supply pin that Liberty marks `is_pad`, or its only non-supply pin. The message names the port and its guide. Add the pad to the netlist or drop the port from the rules. Severity: error.",
    },
    CodeInfo {
        code: PAD_NO_RULE,
        summary: "a pad port has no I/O rule",
        explanation: "A top port whose net reaches the outer pin of a signal pad is in no `io_group` and no `io_pad`. The order of the pads is the user's: no automatic order is built, so every pad port needs a rule. The message counts the ports and names the first. Severity: error.",
    },
    CodeInfo {
        code: PAD_NO_OUTER_PIN,
        summary: "a signal pad cell has no outer pin that can be named",
        explanation: "The top module has an instance of a signal pad whose cell has several pins that Liberty marks as the pad, or none marked and not exactly one signal pin, so the port of the pad cannot be found. The message names the instance, the cell and the reason. Nothing is guessed from the pin name. Severity: error.",
    },
    CodeInfo {
        code: PAD_AMBIGUOUS,
        summary: "a pad has two ports or a port reaches two pads",
        explanation: "The net of the outer pin of a signal pad has more than one top port, or one top port reaches the outer pins of two pads. A pad port has one pad. The message names both sides. Severity: error.",
    },
    CodeInfo {
        code: PAD_UNORDERED,
        summary: "an I/O group of pad ports is not ordered",
        explanation: "`floorplan.place_pads` lays the pads of a group out in the order of its list; with `ordered = false` the order is free, and no automatic order is built. Set `ordered = true`. Severity: error.",
    },
    CodeInfo {
        code: PAD_NO_FIT,
        summary: "the pads of a group do not fit their interval of the guide",
        explanation: "The pads of an `io_group` (with the supply pads that follow them, each at the next grid position) need more length than the interval of the group (`from_um` to `to_um`, else the whole guide), or the pitch of the group puts the last pad past its end. The message gives the length needed and the length available in microns. With `require = \"report\"` the guide keeps its pads. Severity: error.",
    },
    CodeInfo {
        code: PAD_OVERLAP,
        summary: "two pads of a guide overlap",
        explanation: "Two pads on one guide share a stretch of the guide: pads at absolute positions, a group, or supply pads placed by `after`. The message names the first pair with their positions and the number of overlaps. Pads that only touch do not overlap. Severity: error.",
    },
    CodeInfo {
        code: PAD_OUTSIDE_GUIDE,
        summary: "a pad is not inside its guide",
        explanation: "A pad at an absolute position, a supply pad after a pad, or a pad of a group with an interval beyond the guide starts before 0 or ends after the length of the guide (the die side). The message names the first pad, the guide length and the number of such pads. Severity: error.",
    },
    CodeInfo {
        code: PADS_REPORT,
        summary: "guides that cannot hold their pads are left as they are",
        explanation: "With `require = \"report\"`, `floorplan.place_pads` places the guides that hold their pads and leaves the others unchanged. This note counts the findings (`FLP0085` to `FLP0087`) and gives the first. Severity: note.",
    },
    CodeInfo {
        code: PADS_DEFAULT,
        summary: "a setting of floorplan.place_pads takes its default",
        explanation: "`require` was not given: `clean`, the guides that cannot hold their pads are errors. Severity: note.",
    },
    CodeInfo {
        code: NO_IO_RULES,
        summary: "the design has no I/O rules",
        explanation: "`floorplan.place_pads` places the pads of the I/O tables of the pin rule file, which `floorplan.pin_rules` stores. Without them there is nothing to place. Severity: error.",
    },
    CodeInfo {
        code: PAD_BAD_GUIDES,
        summary: "guides names something that is not a guide with rules",
        explanation: "`guides` of `floorplan.place_pads` lists guide names; each must be one of the guides (`bottom`, `right`, `top`, `left`) and have at least one I/O rule. The message names the entry and the guides that have rules. Severity: error.",
    },
    CodeInfo {
        code: PADS_NO_DIE,
        summary: "the pads need a die",
        explanation: "The guides are the sides of the die, so the design needs one: run `floorplan.init` or read a DEF with a `DIEAREA` first. Severity: error.",
    },
    CodeInfo {
        code: PAD_NO_SIDE,
        summary: "the bond pad side of a pad cell cannot be told",
        explanation: "A pad is turned so that its bond pad faces the die edge. The side of the drawn cell that holds the bond pad is where the shapes of its pad pin lie (the pin Liberty marks `is_pad`, else the outer pin of a signal pad). The cell has no such shape, or the box of the shapes is as far from the cell centre in x as in y, so no side is clear. The message names the cell. Nothing is guessed from the cell name. Severity: error.",
    },
    CodeInfo {
        code: PAD_OVERLAP_ACROSS,
        summary: "a pad overlaps a pad of another guide or a pad that stays",
        explanation: "Every guide is a full die side, so a pad near the end of one guide can overlap a pad near the start of the next, and a guide that is not placed keeps its pads. After the layout one rectangle check covers the pads placed now and the pads that stay where they are; two that overlap, one at least placed now, are this error, and the message names both with their guide and corner. The guide of the pad placed now is left out of the plan with `require = \"report\"`. Pads that only touch do not overlap. Severity: error.",
    },
    CodeInfo {
        code: PAD_LENGTH_OFF_GRID,
        summary: "the length of a pad along its guide is off the position grid",
        explanation: "Fill closes every gap of a guide with fillers of whole grid steps, so each pad, as it is turned for its guide, must be a whole number of steps of the position grid long. The message names the cell, its length along the guide and the grid. Give `slot_um` as a divisor of the length. Severity: error.",
    },
    CodeInfo {
        code: PAD_RULES_INCONSISTENT,
        summary: "the stored I/O rules contradict themselves",
        explanation: "The stored I/O rules have a supply pad that follows a pad that no rule of its guide places, or an `after` chain that leads back to itself. The checks at read time rule this out, so it means a record that other code made. The message names the supply pad. Set the rules again with `floorplan.pin_rules`. Severity: error.",
    },
    CodeInfo {
        code: PAD_OFFSET_OUT_OF_DIE,
        summary: "a pad the plan places would lie outside the die",
        explanation: "The offset of the ring plus the depth of a pad, or the length of the guide, puts a pad that `floorplan.place_pads` would place partly or wholly outside the die. The message gives the number of pads, the guide, the die and the offset. A pad instance that is placed already is `FLP0079`. Severity: error.",
    },
    CodeInfo {
        code: IO_NOT_PLACED,
        summary: "a pad of the ring is not placed",
        explanation: "`floorplan.finish_io` completes the ring from the pads as they are, so every signal pad of a pad port and every supply pad of an `io_supply` row must be placed. The message names the pad. Run `floorplan.place_pads` first. A supply pad that does not exist is `FLP0122`. Severity: error.",
    },
    CodeInfo {
        code: IO_OFF_GUIDE,
        summary: "a pad is not on the strip of its guide",
        explanation: "A pad does not sit on the strip of its guide: its outer edge is not at the offset inside the die edge, or it is not inside the guide along the die side (before its start or past its end). The message names the pad, the guide, its box and what is wrong. A pad off the position grid is `FLP0123`. Severity: error.",
    },
    CodeInfo {
        code: PAD_IN_CORNER,
        summary: "a pad is inside a corner square",
        explanation: "A corner cell is placed where two guides with pads meet, and its square is reserved. A pad that overlaps that square cannot stay. The message names the pad, its guide, the corner and the square. Move the pad along its guide or set `corners = false`. Severity: error.",
    },
    CodeInfo {
        code: IO_NO_CORNER,
        summary: "no corner cell is decided",
        explanation: "Two guides with pads meet, and `floorplan.finish_io` has no corner cell: `io_cells` names none and the libraries decide none (or several). The message lists the candidates. Name the cell in `io_cells corner`, or set `corners = false`. Severity: error.",
    },
    CodeInfo {
        code: IO_CORNER_SIDES,
        summary: "the abutting sides of a corner cell cannot be told",
        explanation: "A corner cell is turned so that the two sides on which it abuts its neighbours face the two guides. Those sides come from the LEF corner subclass (`ENDCAP TOPLEFT` and the others) or, without one, from the two sides whose edges carry pin shapes. The cell has neither, or pins on other sides than two adjacent ones. The message names the cell and the sides found. Nothing is guessed from the name. Severity: error.",
    },
    CodeInfo {
        code: IO_NO_FILLER,
        summary: "no filler cell is decided",
        explanation: "`floorplan.finish_io` fills the gaps of the guides, and `io_cells` names no fillers and the libraries decide none. Name the fillers in `io_cells fillers`, or set `fill = false`. Severity: error.",
    },
    CodeInfo {
        code: IO_GAP_UNFILLED,
        summary: "a gap does not fill exactly",
        explanation: "Fill closes each gap of a guide with the fewest fillers, the widest first, and finds an exact fill whenever the filler widths have one. No combination of the fillers closes the gap given: it is not a whole number of steps of their common divisor, or the widths do not add up to it. The message gives the guide, the position of the gap along the guide, its length and each filler with its length along the guide. Move a pad by a multiple of the grid, or add a filler. Severity: error.",
    },
    CodeInfo {
        code: IO_OVERLAP,
        summary: "two I/O cells overlap",
        explanation: "Two cells of the ring (pads, supply pads, corners, fillers) share area. Cells that only touch do not overlap. The message names the two cells, their guides and positions. Severity: error.",
    },
    CodeInfo {
        code: IO_FINISH_NAME_TAKEN,
        summary: "the name of a cell the finish makes is taken",
        explanation: "`floorplan.finish_io` names the cells it makes by position (`io_corner_<corner>`, `io_fill_<guide>_<position>`, `io_bond_<pad>`). An instance of the top module has such a name and is not one the finish made, so it is neither replaced nor deleted. Rename that instance. Severity: error.",
    },
    CodeInfo {
        code: IO_GAP,
        summary: "a filled guide has a gap",
        explanation: "A guide with fillers is one chain from corner to corner, but the gap shown is not covered by a cell. The message gives the guide, the position along it and the length. Run `floorplan.finish_io` again. Severity: error.",
    },
    CodeInfo {
        code: IO_NOT_ABUTTING,
        summary: "two cells of a run do not abut",
        explanation: "Two cells of the ring share an edge, but the shared stretch is shorter than the shorter cell is deep, so their outer edges are not in line and their rails do not meet. The message names the two cells and the length shared. Severity: error.",
    },
    CodeInfo {
        code: IO_PIN_NOT_ON_NET,
        summary: "a rail of a ring cell is on another net than io_ring_nets gives",
        explanation: "A rail of a segment in the stored ring nets has a pin name that `io_ring_nets` lists, and the net of the segment is not the net listed for the name. The message names the cell, the pin and the net it should be on. A stored ring that differs from the cells in any other way is `FLP0129`. Severity: error.",
    },
    CodeInfo {
        code: IO_RUN_NO_SUPPLY,
        summary: "a run has no supply pad of a net it needs",
        explanation: "A run is a maximal chain of abutting I/O cells. A rail of its cells that `io_ring_nets` puts on a net that `io_supply_nets` gives to a role needs a supply pad of that role in the same run, or the rail is not fed. The message names the run by its first and last cell and the missing nets. Severity: error.",
    },
    CodeInfo {
        code: IO_GROUP,
        summary: "an I/O group is out of order or outside its interval",
        explanation: "The pads of an ordered `io_group` must follow the order of its list along the guide, and every pad of a group must lie inside its interval (`from_um` to `to_um`). The message names the group and the first pad that breaks the rule. Severity: error.",
    },
    CodeInfo {
        code: IO_TERMINAL_OFF_PAD,
        summary: "a pad terminal is not on its pad",
        explanation: "The terminal of a pad port must lie inside a pin shape of its pad (or of the bond pad on it). The message names the port, the terminal and the pad. Run `floorplan.finish_io`. Severity: error.",
    },
    CodeInfo {
        code: IO_PAD_NO_PORT,
        summary: "a signal pad has no port",
        explanation: "The outer pin of a signal pad instance of the top module is on no net with a top port. The pad is not a pad port, so no rule places it. The message names the instance and its cell. Severity: error.",
    },
    CodeInfo {
        code: IO_PORT_NO_PAD,
        summary: "a port has no pad on a chip with pads",
        explanation: "The design has pad ports, and this top port reaches no signal pad. It keeps a pin on the die edge (`floorplan.place_pins`). The message counts the ports and names the first. Severity: note.",
    },
    CodeInfo {
        code: IO_NO_PIN_SHAPE,
        summary: "a pad pin has no terminal shape",
        explanation: "The terminal of a pad port is the shape of its outer pin, or of the pin of the bond pad on it. The pad pin, or the pin of the bond pad cell, has no shape. The message names the cell. A bond pad cell with no single pin with shapes is `FLP0126`. Severity: error.",
    },
    CodeInfo {
        code: IO_NO_BOND_CELL,
        summary: "no bond pad cell is named",
        explanation: "`bond_pads` is true, but `io_cells bond_pad` names no cell, and no library marker decides a bond pad alone, so none is made. Severity: note.",
    },
    CodeInfo {
        code: IO_CHECK_REPORT,
        summary: "the I/O checks found violations",
        explanation: "With `require = \"report\"`, `floorplan.pin_check` reports the findings of the I/O cells in one note with the count of each kind of violation, the codes `FLP0080`, `FLP0081`, `FLP0098`, `FLP0099`, `FLP0105`, `FLP0110` to `FLP0117`, `FLP0122` to `FLP0125`, `FLP0129`. Severity: note.",
    },
    CodeInfo {
        code: IO_FINISH_DEFAULT,
        summary: "a setting of floorplan.finish_io takes its default",
        explanation: "A setting of `fill`, `corners`, `bond_pads` or `connect` was not given and is true. The message names the settings. Severity: note.",
    },
    CodeInfo {
        code: IO_SUPPLY_NOT_MADE,
        summary: "a supply pad of an io_supply row is not made",
        explanation: "Every `io_supply` row has a pad instance that `floorplan.place_pads` makes. The instance of the row does not exist. The message names the supply pad. Run `floorplan.place_pads` first. Severity: error.",
    },
    CodeInfo {
        code: IO_PAD_OFF_GRID,
        summary: "a pad is off the position grid of its guide",
        explanation: "The position of a pad along its guide, counted from the inner edge of its start corner (`sc_pins::io::guide_ends`), is not a whole number of steps of the position grid. The message names the pad, its position and the grid. Severity: error.",
    },
    CodeInfo {
        code: IO_FILLER_OFF_GUIDE,
        summary: "a filler is on no guide",
        explanation: "A filler made by `floorplan.finish_io` does not sit on the strip of any guide: its outer edge is not at the offset inside the die edge, or it is not inside the die side. The message names the filler and its box. Severity: error.",
    },
    CodeInfo {
        code: IO_CORNER_OFF_SQUARE,
        summary: "a corner is not on a corner square",
        explanation: "A corner made by `floorplan.finish_io` is not at one of the four corner squares of the ring, as its size gives them. The message names the corner and its box. Severity: error.",
    },
    CodeInfo {
        code: IO_BOND_PINS,
        summary: "the bond pad cell has no single pin with shapes",
        explanation: "A bond pad carries the terminal of its pad port on its one pin. The bond pad cell named in `io_cells bond_pad` has no pin with shapes or several. The message names the cell and the count. Severity: error.",
    },
    CodeInfo {
        code: IO_FILLER_SIDE,
        summary: "the side of a filler that faces the die edge cannot be told",
        explanation: "A filler is turned like a pad so that the side of the drawn cell that holds its bond pad faces the die edge. The side comes from the pad pins Liberty marks, else `io_cells bond_side`, else the shapes of all its pins. None gives a side, and the rails of the cell are not the same when it is turned, so its orientation would be a guess. The message names the cell. Name the side in `io_cells bond_side`. Severity: error.",
    },
    CodeInfo {
        code: IO_RING_NET_DEFAULT,
        summary: "ring rails that no io_ring_nets entry names are on ring nets",
        explanation: "A power or ground pin of the ring cells is in no entry of `io_ring_nets`. Its cells of one run are joined by abutment into the ring net `<first cell>.<pin>_RING` of the run, as the reference pad tool names the nets of pins it joins by abutment, and it is on no chip net. The message counts the pins and names them. Severity: note.",
    },
    CodeInfo {
        code: IO_RING_STALE,
        summary: "the stored ring nets are not the ring of the cells and rules now",
        explanation: "The ring nets that `floorplan.finish_io` stored are compared with the ring that the cells (pads, and the corners and fillers the finish made) and the rules give now: the runs, their cells, and the segment and net of each rail. A pad that moved or was added, a cell that is gone, or a change of `io_ring_nets` makes them differ, and the writers and `floorplan.pin_check` refuse the old rule. The message names the first difference. Run `floorplan.finish_io` again. Severity: error.",
    },
    CodeInfo {
        code: IO_RING_USE,
        summary: "a ring net has a power pin and a ground pin",
        explanation: "A ring net joins pins by name, and `+ USE` of the net in `SPECIALNETS` names one use. A net with a power pin and a ground pin has none (a pin drawn as a signal, as a corner draws its ring pins, takes the use of the other pins). A chip net of `io_ring_nets` that a power pin and a ground pin are on is this error. The message names the net and the two pins. Severity: error.",
    },
    CodeInfo {
        code: IO_RING_NET_SIGNAL,
        summary: "a ring net has the name of a net of the top module that is no supply net",
        explanation: "The DEF writer states the ring nets in `SPECIALNETS` by name, and a net of that name in `NETS` is the same net to a reader. A ring net (a chip net of `io_ring_nets`, or `<cell>.<pin>_RING`) is also a net of the top module that `floorplan.supply_nets` does not declare, so the ring would join that signal net. The message names the net. Rename the net or the chip net. Severity: error.",
    },
    CodeInfo {
        code: IO_RING_NET_POLARITY,
        summary: "a ring net is a supply net of the power grid of the other polarity",
        explanation: "A ring net with power pins is the ground net of `floorplan.supply_nets`, or the reverse; the writers join by name, so the power grid and the ring would short a power rail and a ground rail. The message names the net and both polarities. Severity: error.",
    },
    CodeInfo {
        code: RING_OFF_DIE,
        summary: "a side of the core ring leaves the die or the coordinate range",
        explanation: "A band of the core ring (pattern `ring`) lies at the offset and the widths of its pattern round the region of its strategy. A band, with the bands of the other nets outside it, is not inside the die, or its coordinates do not fit the database units. The message names the net, the layer and the band. Make the offset or the widths smaller. Severity: error.",
    },
    CodeInfo {
        code: RING_BLOCKED,
        summary: "a side of the core ring meets a blockage or a cell",
        explanation: "A band of the core ring is cut by a routing blockage of the design, a blockage of the strategy (its `blockages_um`) or a shape of a placed block on its layer, so the ring would not close. The message names the net, the layer, the band and the blockage. A band on a shape of an I/O cell is `FLP0147`. Severity: error.",
    },
    CodeInfo {
        code: PAD_STRAP_NO_PADS,
        summary: "the strategy of pad straps has no core supply pad of its nets",
        explanation: "A strategy of pattern `pad_straps` straps the core supply pads (supply pads of the role core power or core ground, by `io_supply` rows) whose net, `io_supply_nets` of the role, is one of the nets of the strategy. The design has no such placed pad, or no I/O rules. The message names the nets. Run `floorplan.pin_rules` and `floorplan.place_pads` first. Severity: error.",
    },
    CodeInfo {
        code: PAD_NO_SHAPE,
        summary: "a pin of a core supply pad has no shape a strap can start on",
        explanation: "A pad strap starts on a shape of a pin of the core supply pad on the layer of the strap that reaches the side of the pad that faces the core and is at least as wide as the strap (the strap is centred on the shape; shapes of a pin that lie in one another are one shape). None of the shapes does. The message names the pad, its cell, the layer, the width and the counts. Choose the layer and width of the pattern from the pin shapes. Severity: error.",
    },
    CodeInfo {
        code: PAD_STRAP_NO_RING,
        summary: "there is no core ring band of the net on the side of the pad",
        explanation: "A pad strap runs from the pad to the band of the core ring of its net on the side of the core where the pad is, and ends at the far edge of the band. No band of the net, built by a strategy of pattern `ring`, covers the strap on that side. The message names the pad and the net. Build the ring first: strategies are built in plan order. Severity: error.",
    },
    CodeInfo {
        code: PAD_STRAP_BLOCKED,
        summary: "a pad strap meets a blockage or a macro shape",
        explanation: "The path of a pad strap on its layer overlaps a routing blockage of the design, a blockage of the strategy (its `blockages_um`) or a shape of a placed block, at every place inside its pin shape. The message names the pad, the strap and the layer. A strap that touches a special shape or via metal of another net is `FLP0144`. Choose another layer for the strap. Severity: error.",
    },
    CodeInfo {
        code: PAD_UNREACHED,
        summary: "a core supply pad does not reach the core grid",
        explanation: "The pin of a core supply pad on the net of its role must touch, on a layer, a special shape of that net that is in the largest connected piece of the net, the core grid. The message counts the pads and names the first ones. Build the ring and the pad straps with `floorplan.pdn`. Severity: error.",
    },
    CodeInfo {
        code: PAD_STRAP_OPEN,
        summary: "a pad strap touches no pad pin of its net",
        explanation: "A strap of pattern `pad_straps` must touch, on its layer, a pin shape of a core supply pad of its net. The message counts the straps and names the first ones. A strap that is not in one piece with the ring is `FLP0148`. Severity: error.",
    },
    CodeInfo {
        code: RING_OPEN,
        summary: "a side of a core ring is missing or cut",
        explanation: "The bands of one core ring (the strategies of pattern `ring` of one net and one region; one strategy builds all four sides) must be four sides, each one band that runs the full length of the ring. A side is missing or was cut. The message names the net, the region and the sides. Bands that are not one piece are `FLP0149`. Severity: error.",
    },
    CodeInfo {
        code: PAD_NET_POLARITY,
        summary: "the net of a core supply pad is not a supply net of the right polarity",
        explanation: "The net `io_supply_nets` gives to the role core power must be a power net of `floorplan.supply_nets`, and the net of the role core ground a ground net. The net is no supply net, or has the other polarity. The message names the role, the net and what it is. Severity: error.",
    },
    CodeInfo {
        code: SHAPE_ON_OTHER_NET,
        summary: "a new shape of the power grid overlaps a shape of another net",
        explanation: "A shape that a strategy builds touches, on its layer, a special shape or the metal of a via of another net that is in the design, or a shape of the same strategy that belongs to another net: for example the band of the core ring of another net on the layer of a strap that runs to the ring, a strap over a rail of another net, or two nets with no gap (`spacing_um` above 0 is checked when the plan is stored). The two nets would be shorted. The message names the strategy, the layer, both nets and the position. Choose layers that cross, or the offset, so that a shape meets only shapes of its own net on its layer. Severity: error.",
    },
    CodeInfo {
        code: STACK_ON_OTHER_NET,
        summary: "a via stack lands on a shape of another net",
        explanation: "A stack of vias that a strategy makes at a crossing has metal (the enclosure of its cuts) on a layer it uses, the two wires' layers included, that touches a special shape or the metal of a via of another net there, and for a core supply pad no place inside its pin shapes gives a strap whose stack is free. The nets would be shorted. The message names the strategy, the net, the layer, the other net and the position. Move the crossing or choose layers so that no wire of another net lies where the stack has its metal. Severity: error.",
    },
    CodeInfo {
        code: SHORT,
        summary: "special shapes of different nets overlap or touch",
        explanation: "The special shapes and the metal of the special vias of two different supply nets overlap or touch on a routing layer, as the short rule of the design rule engine (`sc-drc`, `DRC0001`) finds them over the shapes in the design, whatever the build meant. The message counts the pairs and names the first ones by both nets, the layer and the position. Severity: error.",
    },
    CodeInfo {
        code: RING_ON_CELL,
        summary: "a side of the core ring overlaps a shape of an I/O cell",
        explanation: "A band of the core ring overlaps, on its layer, a pin or obstruction shape of a pad, corner or filler of the I/O ring. Cells of the standard library draw no wire on the layers of a ring and the shapes of macros are blockers (`FLP0134`). The message names the net, the layer, the band and the cell. Make the offset or the widths smaller, or move the core. Severity: error.",
    },
    CodeInfo {
        code: PAD_STRAP_OFF_RING,
        summary: "a pad strap is not in one piece with a core ring band of its net",
        explanation: "A strap of pattern `pad_straps` must be in one connected piece, through the metal of its vias, with a band of the core ring of its net. The message counts the straps and names the first ones by net, layer and position. A strap that touches no pad pin is `FLP0141`. Severity: error.",
    },
    CodeInfo {
        code: RING_PIECES,
        summary: "the bands of a core ring are not one connected piece",
        explanation: "The bands of one core ring (the strategies of pattern `ring` of one net and one region; one strategy builds all four sides) must be one connected piece through the metal of the ring and its own vias at the corners. The connection is counted over the bands and the vias of the ring only, so the straps of the grid do not join them. The message names the net, the region, the number of pieces and the corner that has no via. A missing or cut side is `FLP0142`. Severity: error.",
    },
    CodeInfo {
        code: SPACING_ZERO,
        summary: "a strategy with several nets has no gap between their shapes",
        explanation: "A pattern of straps or of a core ring puts the shapes of the nets of its strategy side by side with `spacing_um` between them. With two nets or more and a spacing of 0 the shapes of different nets touch, which is a short. The message names the strategy and the pattern. Severity: error.",
    },
    CodeInfo {
        code: PAD_STRAP_DROPPED,
        summary: "a pin shape of a core supply pad gets no strap",
        explanation: "A pad strap is placed where it and its stack of vias to the ring band touch nothing of another net on any layer; it starts in the middle of its pin shape and slides inside the shape, to either side, in steps of a quarter of its width, to the nearest such place. This pin shape has none, so it gets no strap, and the pad is connected by its other pin shapes (a pad that keeps none is `FLP0145`). The message names the pad, the shape and the layer. Severity: note.",
    },
    CodeInfo {
        code: SUPPLY_NET_UNDECLARED,
        summary: "a supply net of the grid or the pad rules is not in the power intent",
        explanation: "The power intent declares the supply nets of the design. A supply net of the power grid (`floorplan.supply_nets`) or of the pad rules (the net of a supply role, a chip net of `io_ring_nets`) that it does not declare would be wired with no meaning in the intent. The message names the net and where it is used. Severity: error.",
    },
    CodeInfo {
        code: SUPPLY_PORT_NO_NET,
        summary: "a supply port of the power intent has no net in the power grid",
        explanation: "A supply port of the power intent has to be fed by a supply net of the power grid. This port connects to no net, or to a net the grid does not have, so no wire reaches it. The message names the port and the net, if any. Severity: error.",
    },
    CodeInfo {
        code: SUPPLY_RULE_ONE_FOR_ALL,
        summary: "one supply rule connects a pin name to one net in every domain",
        explanation: "A supply rule of the power grid connects the PG pins with its names to one net everywhere. The domains of the power intent have different nets for that use (power or ground), which need a different net for the same pin name per domain, and the grid has no per-domain rule. A net that all domains share passes. The message names the rule and the nets of each domain. Severity: error.",
    },
    CodeInfo {
        code: DOMAIN_NO_TOP_SUPPLY,
        summary: "a power domain has no supply net of the top scope for its primary supply",
        explanation: "The grid names nets of the top module, so only the nets of the top scope in the power and ground functions of the primary supply set of a domain count. The primary supply set of this domain gives none: it has no supply set, or its nets are in a lower scope. The check of the supply rules against the domains (`FLP0157`) leaves the domain out. The message names the domain. Severity: note.",
    },
    CodeInfo {
        code: CELL_UTILISATION,
        summary: "utilisation of the standard cells",
        explanation: "`floorplan.init` planned a core. The message gives the utilisation as built (cell and block area over core area) and the utilisation of the standard cells: their area over the core area without the area of the blocks. Both are at most the requested utilisation, since the core is rounded up to whole sites and rows. Severity: note.",
    },
    CodeInfo {
        code: RAW_CAPACITY,
        summary: "raw routing capacity of the layers",
        explanation: "`floorplan.tracks` made the tracks. The message gives, for each routing layer with tracks, its direction and its raw capacity in um: the tracks that lie inside the core times the core length along them, which is the core area over the track pitch. It is the capacity before blockers and the reserve of the global router; the usable capacity is counted by `place.check` and `route.global`. Severity: note.",
    },
    CodeInfo {
        code: BLOCKAGE_NONE,
        summary: "no rectangle for the blockage step",
        explanation: "`floorplan.blockage` adds one placement blockage per rectangle of `rects_um`, so the list must hold at least one rectangle. Severity: error.",
    },
    CodeInfo {
        code: BLOCKAGE_RECT,
        summary: "a blockage rectangle is not a box",
        explanation: "A rectangle of `rects_um` is `[xlo, ylo, xhi, yhi]` in microns. Every value must be finite, and after rounding to database units `xlo` must be below `xhi` and `ylo` below `yhi`. The message gives the index of the rectangle and its values. Severity: error.",
    },
    CodeInfo {
        code: BLOCKAGE_OUTSIDE,
        summary: "a blockage rectangle is not inside the die",
        explanation: "`floorplan.blockage` does not clip: every rectangle of `rects_um` must lie inside the die. The message gives the index of the rectangle, its corners and the die in database units. Severity: error.",
    },
    CodeInfo {
        code: BLOCKAGE_DBU,
        summary: "a blockage value does not fit the database units",
        explanation: "A value of a rectangle of `rects_um` is not a whole number of database units that fits the coordinate range, or the library set has no valid database unit. The message gives the index of the rectangle and the unit error. Severity: error.",
    },
    CodeInfo {
        code: BLOCKAGE_NO_DIE,
        summary: "the blockage step needs a die",
        explanation: "`floorplan.blockage` checks each rectangle against the die, so the design needs one: run `floorplan.init` or read a DEF with a `DIEAREA` first. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_NO_FRAME,
        summary: "an instance of a block has no frame",
        explanation: "A trial floorplan that keeps each instance of a block (`design.block`) as one movable macro takes its footprint from the frame of the block, and the frames given have none for the module of this instance. The message names the instance and the module. Give the trial a frame for the block. Severity: error.",
    },
    CodeInfo {
        code: PIN_DISJOINT,
        summary: "PG pins touch only wires that are not joined to the power grid",
        explanation: "A power or ground pin of a placed instance, with a shape on a routing layer, touches wires of its supply net, but none of them is in the main piece of the net: the wires that touch each other on a layer or through the metal of vias form pieces, and the largest piece of a net is its grid. The pin has no path to the grid, so the cell is not powered. The message gives the number of such pins and the first ones as `instance/pin`. A pin that touches no wire at all is `FLP0028`. Severity: error.",
    },
    CodeInfo {
        code: CHANNEL_NO_STRAP,
        summary: "channels of rail pieces get no strap",
        explanation: "Rail pieces that no strap of the vertical layer serves (a gap between macros narrower than the pitch of the straps) are grouped into channels, and the build adds the straps of the nets of a channel as one group in the middle of the first free gap that takes it, at the width of the straps and then at smaller widths down to the minimum width of the layer. Where no group fits, the nets take a place one at a time. A channel stays without a strap when no column of the layer is free of blockers, of macro shapes and of other straps at the spacing of the layer, when the stack of vias to a strap would stand too near a macro, or when no strap of the layer above can be reached from it by a stack of vias that the rules allow at that width. The message gives the number of such channels and the first one with its nets, layer, box and number of rail pieces. The cells on those rails have no power: `floorplan.pdn_check` counts their pins (`FLP0167`). Severity: warning.",
    },
    CodeInfo {
        code: STRAP_NO_CROSSING,
        summary: "strap pieces touch nothing of their net",
        explanation: "A strap that blockages, macro shapes and macro pins cut into pieces can leave a piece that overlaps no rail, no strap of another direction, no ring band and no pin of a macro of its net, and touches no shape of its net on its own layer. No via can join it to the grid, so it would be a floating shape (`FLP0030`); it is not made. The message gives the number of such pieces. Severity: note.",
    },
    CodeInfo {
        code: CHANNEL_NO_RAILS,
        summary: "straps built before the rails get no repair straps",
        explanation: "The repair of channels (`FLP0169`) works from the rails that exist when the vertical straps are built. A strategy of vertical straps that is built while the plan has rails that are not built yet sees none, so it makes no repair strap for a gap between macros. The message names the strategy. Build the rails first. Severity: note.",
    },
    CodeInfo {
        code: STRAP_NO_VIA_FITS,
        summary: "strap pieces overlap their net only where no via fits",
        explanation: "A strap that blockages, macro shapes and macro pins cut into pieces can leave a piece whose every overlap with a rail, a strap of another direction, a ring band or a pin of a macro of its net is too small for one cut of the via rule with its enclosures (for example a piece that ends just inside a pin of a macro). No via can join it to the grid, so it would be a floating shape (`FLP0030`) with missing vias (`FLP0029`); it is not made. The message gives the number of such pieces and the first one. Severity: note.",
    },
    CodeInfo {
        code: TRIAL_NO_TRACKS,
        summary: "the file of a trial placement has no tracks on a layer",
        explanation: "The DEF file of the trial placement (`def_out` of the stage `buffer`) gets the default tracks of each routing layer, from its LEF pitch and offset. A layer whose LEF offset is below 0 or whose LEF pitch is below 0 has no default rule: `floorplan.init` needs `tracks` for it (`FLP0047`), and the stage takes none. The file is written without tracks on that layer; a tool that routes on it must make them. The message names the layer, the value and its amount. Severity: warning.",
    },
    CodeInfo {
        code: BAD_TRACK_MASK,
        summary: "the mask of a track rule is not valid",
        explanation: "A track rule gives `x_mask` or `y_mask` of 0 or above the number of masks of its layer (the `MASK` statement of the technology LEF, one mask without it), or `x_same_mask` or `y_same_mask` without the mask, or two rules give the same tracks of a layer different masks. The message names the layer. Severity: error.",
    },
    CodeInfo {
        code: NO_TRACK_MASK,
        summary: "no first track mask agrees with the cell pins",
        explanation: "The tracks of a layer with several masks cycle through them, and the floorplan chooses the mask of the first track so that every cell pin shape that is centred on a track has the mask of that track, at every row and site where the cell can be. No choice does: the site width or the row height does not hold a whole number of mask cycles, flipped rows reverse the order, or two cells disagree. Every cell of the library set with a site of the rows counts, and no cell mask is shifted. The message names the layer, the axis and the first cells that disagree. Change the die, the core margin or the pitch, or give the masks in the track rules (`x_mask`, `y_mask`). Severity: error.",
    },
    CodeInfo {
        code: CHOSEN_TRACK_MASKS,
        summary: "the first track masks chosen by the floorplan",
        explanation: "The track rules give no mask on a layer with several masks, so the floorplan chose the mask of the first track of each axis and the tracks cycle through the masks from there. The note lists each layer, axis and mask, and says when no cell pin lies on the tracks, so that any mask agrees and mask 1 is taken. Severity: note.",
    },
    CodeInfo {
        code: TRACK_MASK_PATTERNS,
        summary: "several track patterns of a layer with several masks need masks",
        explanation: "A layer with several masks has more than one track pattern along an axis and a rule among them gives no mask. The floorplan chooses a mask for one pattern only: with several it would have to order the masks across them. Give `x_mask` or `y_mask` (with `x_same_mask` or `y_same_mask` where a pattern keeps one mask) in every rule of the layer. Severity: error.",
    },
    CodeInfo {
        code: TRIAL_NO_TRACK_MASK,
        summary: "the file of a trial placement has no tracks on a layer for its masks",
        explanation: "The DEF file of the trial placement (`def_out` of the stage `buffer`) gets the default tracks of each routing layer, with masks chosen from the cell pins on a layer with several masks. On the layer named here no first mask agrees (`FLP0175`), so the file is written without tracks on that layer and axis; a tool that routes on it must make them. The message gives the reason. Severity: warning.",
    },
];
