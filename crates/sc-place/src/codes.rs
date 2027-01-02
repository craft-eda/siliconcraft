//! The diagnostic codes of this crate. Ranges: `PLC00xx` model, `PLC01xx` legality checker,
//! `PLC020x` wirelength model, `PLC030x` spectral transforms, `PLC031x` density model,
//! `PLC040x` global placement solver, `PLC050x` mixed size, `PLC06xx` legalisation, `PLC070x`
//! detailed placement (swap and re-ordering), `PLC075x` matching, `PLC080x` timing-driven
//! weights, `PLC090x` wire demand, `PLC10xx` row filling (`finish.fillers`). `PLC0404`, `PLC0801`, `PLC0901` to `PLC0903` and `PLC1002` are retired and never
//! reused.

use craft_api::diag::{Code, CodeInfo};

/// The design has no placement rows.
pub const NO_ROWS: Code = Code::error("PLC0001");
/// An instance whose master is fixed by nature is not placed.
pub const UNPLACED_FIXED: Code = Code::error("PLC0002");
/// A fence, guide or inclusive region has members.
pub const REGION_MEMBERS: Code = Code::error("PLC0004");
/// Rows differ in site, height or pitch.
pub const MIXED_ROWS: Code = Code::error("PLC0005");
/// Ports without a placed I/O pin are left out.
pub const PORT_NO_IO_PIN: Code = Code::note("PLC0006");
/// A placement blockage that is not hard is ignored.
pub const BLOCKAGE_IGNORED: Code = Code::note("PLC0007");
/// The design has no movable object.
pub const NO_MOVABLE: Code = Code::note("PLC0009");
/// A row is not a left-to-right horizontal row in range.
pub const ROW_SHAPE: Code = Code::error("PLC0010");
/// The site of a row is not in the library.
pub const ROW_SITE: Code = Code::error("PLC0011");
/// A pin has no usable position.
pub const PIN_POSITION: Code = Code::error("PLC0012");
/// The site of a row has no positive size.
pub const SITE_SIZE: Code = Code::error("PLC0013");
/// A placement overlay does not belong to the design.
pub const OVERLAY_STALE: Code = Code::error("PLC0014");
/// Committed placement blockages are left out of a model on an overlay.
pub const OVERLAY_BLOCKAGES: Code = Code::note("PLC0015");
/// The design has no library set.
pub const NO_LIBRARY_SET: Code = Code::error("PLC0016");
/// The design has no top module.
pub const NO_TOP: Code = Code::error("PLC0017");
/// The database units per micron of the library set are not usable.
pub const BAD_DBU: Code = Code::error("PLC0018");
/// An instance of a block has no frame in a trial that keeps each block instance as one macro.
pub const BLOCK_NO_FRAME: Code = Code::error("PLC0019");

/// A fixed object moved.
pub const FIXED_MOVED: Code = Code::error("PLC0101");
/// A movable object is outside the rows.
pub const OUTSIDE_ROWS: Code = Code::error("PLC0102");
/// A movable object is not on a row or not on a site.
pub const OFF_GRID: Code = Code::error("PLC0103");
/// Two objects overlap, or an object overlaps a blockage.
pub const OVERLAP: Code = Code::error("PLC0104");
/// A movable object does not have the orientation of its row.
pub const ORIENTATION: Code = Code::error("PLC0105");
/// The overlap count is a lower bound.
pub const OVERLAP_TRUNCATED: Code = Code::note("PLC0106");
/// The placement is not legal yet, reported by `place.check` with `require: report`.
pub const NOT_LEGAL_YET: Code = Code::note("PLC0107");
/// A row site is covered by no cell.
pub const ROW_GAP: Code = Code::error("PLC0108");
/// A row site is covered by more than one cell.
pub const ROW_DOUBLE: Code = Code::error("PLC0109");
/// A standard cell has no well tap cell within the tap distance.
pub const TAP_FAR: Code = Code::error("PLC0110");
/// `tap_distance_um` is not a positive length.
pub const TAP_DISTANCE: Code = Code::error("PLC0111");
/// `place.check` has no tap distance, so it makes no tap check.
pub const NO_TAP_DISTANCE: Code = Code::note("PLC0112");
/// The wirelength of the placement: length, length per area and per net, utilisation with taps.
pub const WIRE_SUMMARY: Code = Code::note("PLC0113");
/// The wire ratio of the placement: its wirelength over the usable routing capacity.
pub const WIRE_RATIO: Code = Code::note("PLC0114");
/// `place.check` has no routing layer range, so it gives no wire ratio.
pub const NO_WIRE_RATIO: Code = Code::note("PLC0115");
/// A cell of an even number of rows starts on a row whose supply rail is not its own.
pub const RAIL: Code = Code::error("PLC0116");

/// A filler or decap master cannot fill the rows.
pub const FILL_MASTER: Code = Code::error("PLC1001");
/// Gaps narrower than the smallest filler stay empty.
pub const FILL_GAP_LEFT: Code = Code::warning("PLC1003");
/// Two rows have the same name, so their filler instances would too.
pub const FILL_ROW_NAME: Code = Code::error("PLC1004");

/// The wirelength or gradient of a net is not finite.
pub const NON_FINITE_WL: Code = Code::error("PLC0201");
/// The smoothing parameter of the wirelength model is not positive and finite.
pub const BAD_GAMMA: Code = Code::error("PLC0202");
/// A position given to the wirelength model is not finite.
pub const NON_FINITE_POS: Code = Code::error("PLC0203");
/// A movable cell fits in no segment.
pub const NO_SEGMENT: Code = Code::error("PLC0601");
/// A movable object taller than a row is not legal.
pub const MULTI_ROW_NOT_LEGAL: Code = Code::error("PLC0602");
/// Rows overlap, or are less than a row height apart.
pub const ROWS_OVERLAP: Code = Code::error("PLC0603");
/// The legalised placement is not legal.
pub const ILLEGAL_RESULT: Code = Code::error("PLC0604");

/// The window scope grew windows.
pub const WINDOW_GREW: Code = Code::note("PLC0605");
/// The window scope took a default for a parameter that was not set.
pub const WINDOW_DEFAULTS: Code = Code::note("PLC0606");
/// The parameters of the window scope are wrong.
pub const WINDOW_PARAMS: Code = Code::error("PLC0607");
/// The window scope put changed cells on the nearest free site.
pub const WINDOW_FALLBACK: Code = Code::note("PLC0608");
/// The cells that are not named are not legal.
pub const WINDOW_NOT_LEGAL: Code = Code::error("PLC0609");
/// The rows a cell of several rows may start on cannot be derived from its supply rails.
pub const NO_ROW_FIT: Code = Code::error("PLC0610");
/// A movable cell of several rows fits nowhere.
pub const NO_STACKED_ROWS: Code = Code::error("PLC0611");

/// The bin count of the spectral transforms is not a power of two in range.
pub const BAD_BINS: Code = Code::error("PLC0301");

/// The movable area is more than the target density times the whitespace.
pub const OVER_CAPACITY: Code = Code::error("PLC0311");
/// A density knob is out of range.
pub const BAD_DENSITY_KNOB: Code = Code::error("PLC0312");
/// A position given to the density model is not finite.
pub const NON_FINITE_DENSITY_POS: Code = Code::error("PLC0313");
/// The objects and fillers are more than the charge map can add.
pub const TOO_MANY_CHARGES: Code = Code::error("PLC0314");
/// The filler count is above the bound tied to the input.
pub const TOO_MANY_FILLERS: Code = Code::error("PLC0315");

/// Global placement stopped at its iteration limit above the target overflow.
pub const MAX_ITERS: Code = Code::warning("PLC0401");
/// Steplength backtracking stopped at its limit.
pub const MAX_BACKTRACKS: Code = Code::warning("PLC0402");
/// The state of the global placement solver is not finite.
pub const NON_FINITE_STATE: Code = Code::error("PLC0403");
/// The net weights are not one finite value of at least 1 per net.
pub const BAD_WEIGHTS: Code = Code::error("PLC0405");
/// A solver knob is out of range.
pub const BAD_SOLVER_KNOB: Code = Code::error("PLC0406");
/// The model has no DBU per micron, the unit of the reference HPWL change.
pub const NO_DBU_PER_UM: Code = Code::error("PLC0407");
/// Global placement stopped at its work budget above the target overflow.
pub const WORK_BUDGET: Code = Code::note("PLC0408");
/// A knob of routability-driven placement is out of range.
pub const BAD_ROUTABILITY_KNOB: Code = Code::error("PLC0409");
/// Routability-driven placement was asked for and cannot run.
pub const ROUTABILITY_UNSUPPORTED: Code = Code::error("PLC0410");
/// What the inflation rounds of routability-driven placement did.
pub const ROUTABILITY_ROUNDS: Code = Code::note("PLC0412");
/// Routability-driven placement was asked for and the design has no library.
pub const ROUTABILITY_NO_LIBRARY: Code = Code::error("PLC0413");
/// What the pin density area adjustment did to the cells of a global placement.
pub const PIN_DENSITY_ADJUST: Code = Code::note("PLC0414");
/// The pin density area adjustment was asked for and left out: the grown area is over capacity.
pub const PIN_DENSITY_SKIPPED: Code = Code::note("PLC0415");
/// The wire ratio of each routability pass.
pub const ROUTABILITY_WIRE_RATIO: Code = Code::note("PLC0416");
/// The estimator given to the routability passes does not give what they read.
pub const ROUTABILITY_ESTIMATOR: Code = Code::error("PLC0417");
/// The target density was not given and the rule of the default gave a value.
pub const DENSITY_DEFAULT: Code = Code::note("PLC0418");
/// The routability passes are on by default and this run cannot take them.
pub const ROUTABILITY_DEFAULT_OFF: Code = Code::note("PLC0419");
/// Global placement from the committed positions had nothing to do.
pub const START_SPREAD: Code = Code::note("PLC0420");
/// What the incremental start of a global placement did.
pub const INCREMENTAL_START: Code = Code::note("PLC0421");
/// An incremental start was asked for a design with a movable block.
pub const INCREMENTAL_MACRO: Code = Code::error("PLC0422");

/// A knob of mixed-size placement is out of range.
pub const BAD_MIXED_KNOB: Code = Code::error("PLC0501");
/// Macro legalisation left macros overlapping.
pub const MACROS_OVERLAP: Code = Code::error("PLC0502");
/// A movable macro cannot sit on the rows.
pub const MACRO_OFF_ROWS: Code = Code::error("PLC0503");
/// The second global placement stopped at its iteration limit above its target overflow.
pub const CGP_MAX_ITERS: Code = Code::warning("PLC0504");
/// Timing-driven placement found no constrained endpoint: the weights stay 1.
pub const TIMING_NO_ENDPOINT: Code = Code::warning("PLC0802");
/// Global placement ended before the first timing update.
pub const TIMING_NEVER_RAN: Code = Code::warning("PLC0803");
/// Timing-driven placement times with the Steiner wire model, not the `none` that `timing.wire` names.
pub const TIMING_WIRE_OVERRIDDEN: Code = Code::note("PLC0804");
/// Global placement reached the first timing iteration but never the overflow of the first
/// timing update.
pub const TIMING_OVERFLOW_NOT_REACHED: Code = Code::warning("PLC0805");
/// Every timing update of global placement saw a non-negative worst slack, so no net was weighted.
pub const TIMING_NO_NEGATIVE_SLACK: Code = Code::warning("PLC0806");
/// Timing-driven placement is on and the design has no timing constraints: placed without weights.
pub const TIMING_UNCONSTRAINED: Code = Code::note("PLC0807");
/// Timing-driven placement is on and connected ports have no placed I/O pin: placed without weights.
pub const TIMING_PORTS_UNPLACED: Code = Code::note("PLC0808");
/// Timing weights of legalisation or detailed placement are on and the design has no timing
/// constraints: the step runs without weights.
pub const STEP_TIMING_UNCONSTRAINED: Code = Code::note("PLC0809");
/// Timing weights of legalisation or detailed placement are on and connected ports have no
/// placed I/O pin: the step runs without weights.
pub const STEP_TIMING_PORTS_UNPLACED: Code = Code::note("PLC0810");
/// The timer of legalisation or detailed placement saw no negative slack: every weight is 1.
pub const STEP_TIMING_NO_NEGATIVE_SLACK: Code = Code::warning("PLC0811");
/// `place.lg.timing` is on and the scope of legalisation is not `all`: it is not read.
pub const LG_TIMING_SCOPE: Code = Code::note("PLC0812");
/// The timer of legalisation or detailed placement found no constrained endpoint: every weight
/// is 1.
pub const STEP_TIMING_NO_ENDPOINT: Code = Code::warning("PLC0813");
/// A net has a pin outside the tile grid.
pub const PIN_OUTSIDE_TILES: Code = Code::error("PLC0904");
/// The wire demand does not fit its fixed-point range.
pub const DEMAND_TOO_LARGE: Code = Code::error("PLC0905");
/// The wire demand needs a uniform tile grid.
pub const NOT_UNIFORM: Code = Code::error("PLC0906");

/// A kind of violation: its code and the name used in metrics (`place.violations.<name>`).
pub struct Kind {
    /// The code, `PLC0101` to `PLC0105` or `PLC0116`.
    pub code: Code,
    /// The metric name.
    pub name: &'static str,
}

/// The kinds of violation of the checker, in the order of the codes.
pub static KINDS: [Kind; 6] = [
    Kind {
        code: FIXED_MOVED,
        name: "fixed_moved",
    },
    Kind {
        code: OUTSIDE_ROWS,
        name: "outside_rows",
    },
    Kind {
        code: OFF_GRID,
        name: "off_grid",
    },
    Kind {
        code: OVERLAP,
        name: "overlap",
    },
    Kind {
        code: ORIENTATION,
        name: "orientation",
    },
    Kind {
        code: RAIL,
        name: "rail",
    },
];

/// The placement given to detailed placement is not legal.
pub const DP_INPUT_NOT_LEGAL: Code = Code::error("PLC0701");
/// The result of detailed placement is not legal.
pub const DP_ILLEGAL_RESULT: Code = Code::error("PLC0702");
/// A detailed placement knob is out of range.
pub const BAD_DP_KNOB: Code = Code::error("PLC0703");
/// An independent set is larger than `place.dp.ism_size` allows.
pub const ISM_SET_TOO_LARGE: Code = Code::error("PLC0751");
/// Independent-set matching left sets unmatched because a gain was too large to sum.
pub const ISM_SETS_SKIPPED: Code = Code::note("PLC0752");

/// The codes of this crate.
pub const CODES: &[CodeInfo] = &[
    CodeInfo {
        code: NO_ROWS,
        summary: "no placement rows",
        explanation: "The design has no placement row with a site, so there is nowhere to place a cell. Add rows with `floorplan.init` or read a design that has them. Severity: error.",
    },
    CodeInfo {
        code: UNPLACED_FIXED,
        summary: "pad, cover or ring instance is not placed",
        explanation: "An instance of a pad, cover or ring master has no location. Placement does not place these; give each a fixed location before placing. An unplaced block is not this error: it is a movable macro. The message names the first one and the total. Severity: error.",
    },
    CodeInfo {
        code: REGION_MEMBERS,
        summary: "region with members is not supported",
        explanation: "A fence, guide or inclusive region has member instances. Placement does not support regions yet, so the result would break the region. Remove the group binding or the region. The message names the region and a member. Severity: error.",
    },
    CodeInfo {
        code: MIXED_ROWS,
        summary: "rows differ in site, height or pitch",
        explanation: "Two rows use different sites, heights or site pitches. Placement supports rows of one height and one site only. The message names the two rows. Severity: error.",
    },
    CodeInfo {
        code: PORT_NO_IO_PIN,
        summary: "ports without a placed I/O pin are left out",
        explanation: "Some top-module ports that are connected to a net have no I/O pin with a location. They are left out of the wirelength. The message gives the count. Place the I/O pins to include them. Severity: note.",
    },
    CodeInfo {
        code: BLOCKAGE_IGNORED,
        summary: "placement blockage that is not hard is ignored",
        explanation: "A soft or partial placement blockage does not remove row space. Placement ignores it. The message names the kind and the count. Severity: note.",
    },
    CodeInfo {
        code: NO_MOVABLE,
        summary: "no movable object",
        explanation: "Every object of the design is fixed, so there is nothing to place. A placement command commits nothing. Severity: note.",
    },
    CodeInfo {
        code: ROW_SHAPE,
        summary: "row is not horizontal, to the right and in range",
        explanation: "A row runs vertically, runs right to left, or ends beyond the coordinate range. Placement supports horizontal rows that run to the right. The message names the row. Severity: error.",
    },
    CodeInfo {
        code: ROW_SITE,
        summary: "row site is not in the library",
        explanation: "The site named by a row is not a site of the loaded library set, so the row height is unknown. The message names the row and the site. Severity: error.",
    },
    CodeInfo {
        code: PIN_POSITION,
        summary: "pin has no usable position",
        explanation: "A pin that is connected to a net has no position: the port is not on the master, the master pin has no shape, or the position is outside the 32-bit range. For a port the position is the centre of its I/O pin shape. The message names the instance and the port, or the port. Severity: error.",
    },
    CodeInfo {
        code: SITE_SIZE,
        summary: "row site has no positive size",
        explanation: "The site of a row has a width or a height that is zero or negative, so the row height and the site pitch are unknown. The message names the row and the site. Severity: error.",
    },
    CodeInfo {
        code: OVERLAY_STALE,
        summary: "placement overlay does not belong to the design",
        explanation: "A placement overlay is made for one generation of a design and holds one place per instance slot. The one given was made for another generation (compaction renumbers instances) or has more instance slots than the design. The message gives both. Make the overlay again from the current snapshot. Severity: error.",
    },
    CodeInfo {
        code: OVERLAY_BLOCKAGES,
        summary: "committed blockages are left out of a model on an overlay",
        explanation: "A model built on a placement overlay takes its rows from the overlay, so the placement blockages of the design, which belong to the committed floorplan, are left out. The message counts them. Severity: note.",
    },
    CodeInfo {
        code: FIXED_MOVED,
        summary: "fixed object moved",
        explanation: "A fixed object is not at its fixed location, or has another orientation. The orientation test is ours; the contest script tests the location only. The report gives the count and the first ten names. Severity: error.",
    },
    CodeInfo {
        code: OUTSIDE_ROWS,
        summary: "movable object outside the rows",
        explanation: "Part of a movable object lies outside the rows: beyond a row end, or on a row that does not exist. The report gives the count and the first ten names. Severity: error.",
    },
    CodeInfo {
        code: OFF_GRID,
        summary: "movable object not on a row or not on a site",
        explanation: "The lower edge of a movable object is not on a row boundary, or its left edge is not on a site of the row. The site test is ours; the contest script tests the row boundaries only. The report gives the count and the first ten names. Severity: error.",
    },
    CodeInfo {
        code: OVERLAP,
        summary: "objects overlap, or an object overlaps a blockage",
        explanation: "A movable object overlaps another object or a hard placement blockage with positive area. Two fixed objects are not compared. The report gives the count and the first ten pairs. Severity: error.",
    },
    CodeInfo {
        code: ORIENTATION,
        summary: "orientation is not the orientation of the row",
        explanation: "A movable object does not have the orientation of its row. An object taller than a row takes the orientation of its bottom row. This test is ours; the contest script has none. The report gives the count and the first ten names. Severity: error.",
    },
    CodeInfo {
        code: OVERLAP_TRUNCATED,
        summary: "overlap count is a lower bound",
        explanation: "The overlap search stopped at its pair cap, so the number of overlaps is at least the reported count. Severity: note.",
    },
    CodeInfo {
        code: NOT_LEGAL_YET,
        summary: "placement not legal yet",
        explanation: "`place.check` ran with `require: report` on a placement with violations, as for an intermediate placement before legalisation. The message gives the count of each kind of violation that was found (and `tap_far`, the cells too far from a tap, when the tap check ran), and a lower bound where the overlap search stopped at its pair cap. The step succeeds. With `require: legal` the same violations are the errors `PLC0101` to `PLC0105` and `PLC0116`. Severity: note.",
    },
    CodeInfo {
        code: RAIL,
        summary: "cell of an even number of rows is on a row of the other supply rail",
        explanation: "A movable cell whose height is an even number of rows has the same supply rail (power or ground) at its lower and upper edge, so it fits every second row only. The cell starts on a row whose lower rail is the other one. The rail of a cell edge is the use of the supply pin whose shape lies on that edge; the rail of a row is that of the core cells of one row of the row site, turned with the row orientation. A cell whose rails cannot be derived is not tested. The report gives the count and the first ten names. Severity: error.",
    },
    CodeInfo {
        code: NO_LIBRARY_SET,
        summary: "no library set",
        explanation: "The design has no library set, so rows, sites and masters have no sizes: `place.check` with a row check and `finish.fillers` stop before any work. Load a library with `lib.load`. Severity: error.",
    },
    CodeInfo {
        code: NO_TOP,
        summary: "no top module",
        explanation: "The design has no top module, so there is no module to add filler cells to. Read a netlist or set the top first. Severity: error.",
    },
    CodeInfo {
        code: BAD_DBU,
        summary: "database units of the library set not usable",
        explanation: "The library set gives no usable number of database units per micron, so a length in microns (`tap_distance_um` of `place.check`) cannot be turned into database units. The message gives the reason. Severity: error.",
    },
    CodeInfo {
        code: BLOCK_NO_FRAME,
        summary: "a block instance has no frame",
        explanation: "A trial placement that keeps each instance of a block (`design.block`) as one macro takes its footprint and pin offsets from the frame of the block module. The instance named in the message is of a block with no frame. Give every block a frame (`sc_opt::trial::block_frame`) before the trial. Severity: error.",
    },
    CodeInfo {
        code: ROW_GAP,
        summary: "row site covered by no cell",
        explanation: "`place.check` with `require_filled` found row sites that no placed instance covers, so a row has a gap that `finish.fillers` has not filled. The message gives the count of sites and the first locations. Severity: error.",
    },
    CodeInfo {
        code: ROW_DOUBLE,
        summary: "row site covered more than once",
        explanation: "`place.check` with `require_filled` found row sites that more than one placed instance covers, for example a filler over a logic cell. The message gives the count of sites and the first locations. Severity: error.",
    },
    CodeInfo {
        code: TAP_FAR,
        summary: "standard cell far from a well tap cell",
        explanation: "`place.check` found standard cells with no well tap cell (class CORE WELLTAP) in their row level or an adjacent one within the tap distance, taken as the horizontal distance between cell centres. The distance is the one `floorplan.tapcells` recorded in the design, or `tap_distance_um` when that is given. A tap does not count across a fixed macro or a hard placement blockage on the level of the cell or of the tap. The message gives the count and the first cells. With `require: report` the count is part of the note `PLC0107` and the step succeeds. Severity: error.",
    },
    CodeInfo {
        code: TAP_DISTANCE,
        summary: "tap distance is not a positive length",
        explanation: "`tap_distance_um` of `place.check` is not a finite positive number, or does not fit the coordinates in database units. Give the distance `floorplan.tapcells` used. Severity: error.",
    },
    CodeInfo {
        code: NO_TAP_DISTANCE,
        summary: "no tap distance to check",
        explanation: "`place.check` has no tap distance for a design that has tap cells: `floorplan.tapcells` recorded none in the design (the taps were read from a DEF) and `tap_distance_um` is not given. The step makes no tap check. Give `tap_distance_um` to check taps that came from elsewhere. Severity: note.",
    },
    CodeInfo {
        code: WIRE_SUMMARY,
        summary: "wirelength of the placement",
        explanation: "`place.check` measured the half-perimeter wirelength of the committed placement (the one HPWL that the step reports). The message gives it in metres and in metres per square millimetre of core, the mean length of the nets with two pins or more in microns, and the utilisation of the core with every instance counted, taps included. Severity: note.",
    },
    CodeInfo {
        code: WIRE_RATIO,
        summary: "wire ratio of the placement",
        explanation: "`place.check` divided its half-perimeter wirelength by the usable routing capacity: the free track length of the routing layers of `min_layer` to `max_layer` on the grid of `tile_um` GCells, as the global router counts it (blockers taken out, the pin accesses charged as static demand, `route.estimate.coarsen` and the reserve of `route.estimate.reserve_*` applied). The message gives the ratio for all wire, for the horizontal wire against the horizontal layers and for the vertical wire against the vertical layers, with the usable and the raw capacity (the track length of the core, before blockers and reserve). Severity: note.",
    },
    CodeInfo {
        code: NO_WIRE_RATIO,
        summary: "no routing layers for the wire ratio",
        explanation: "`place.check` has no wire ratio because the step does not give all of `tile_um`, `min_layer` and `max_layer`. Give them to count the usable routing capacity. Severity: note.",
    },
    CodeInfo {
        code: FILL_MASTER,
        summary: "filler or decap master cannot fill the rows",
        explanation: "A master named in `finish.fillers` is not a cell of the library set, is not of class CORE SPACER, has no width that is a whole number of sites, is not a cell of the site of every row, or does not allow the orientation of a row. The message names the master and the reason. Severity: error.",
    },
    CodeInfo {
        code: FILL_GAP_LEFT,
        summary: "gap narrower than the smallest filler",
        explanation: "`finish.fillers` left row sites empty because the gap is narrower than the smallest filler master. The message gives the count of sites and the first locations; a filler master of one site closes every gap. Severity: warning.",
    },
    CodeInfo {
        code: FILL_ROW_NAME,
        summary: "two rows have the same name",
        explanation: "Two rows that need filler cells have the same name, so their instances `FILL_<row>_<k>` and `DECAP_<row>_<k>` would get the same names. The message names the row. Give the rows distinct names. Severity: error.",
    },
    CodeInfo {
        code: NON_FINITE_WL,
        summary: "wirelength or gradient of a net is not finite",
        explanation: "The weighted-average wirelength or its gradient is not finite for a net: the net weight is NaN or infinite, or a sum overflowed. Placement stops instead of continuing with it. The message names the lowest such net by its number, its pin count and the object of its first pin. Check the net weights and the coordinate range. Severity: error.",
    },
    CodeInfo {
        code: BAD_GAMMA,
        summary: "wirelength smoothing parameter is not positive and finite",
        explanation: "The smoothing parameter of the weighted-average wirelength must be positive and finite. The message gives the value. Severity: error.",
    },
    CodeInfo {
        code: NON_FINITE_POS,
        summary: "object position is not finite",
        explanation: "A position given to the weighted-average wirelength is NaN or infinite. It is refused for every object, also one without a live net. The message names the lowest such object and its position. Severity: error.",
    },
    CodeInfo {
        code: NO_SEGMENT,
        summary: "movable cell fits in no row segment",
        explanation: "Legalisation found no row segment with enough free sites for a movable cell: it is wider than every segment, or the space that is left in each segment is smaller than the cell. A cell takes whole sites. The message names the cell and its width in DBU. Add rows, lower the utilisation or remove obstacles. Severity: error.",
    },
    CodeInfo {
        code: MULTI_ROW_NOT_LEGAL,
        summary: "movable object taller than a row that the run does not place is not legal",
        explanation: "A movable object taller than a row that the legalisation run does not place is not on a row boundary and a site of rows of its orientation and supply rail, not inside the rows, or overlaps a fixed object, a blockage or another such object. Legalisation never places a block, a master whose height is not a whole number of rows, or a master without a supply pin shape on its lower and its upper edge (its rows cannot be read from it), and the scopes `illegal` and `changed` and the placement of named cells do not place a cell of several rows outside their scope. It keeps a legal one as an obstacle. The message names the object and its location. Legalise such objects before this step: a block by the macro legalisation of `place.global`, a cell of several rows by `place.legalize` with scope `all`. Severity: error.",
    },
    CodeInfo {
        code: ROWS_OVERLAP,
        summary: "rows overlap or are less than a row height apart",
        explanation: "Two placement rows at one y share x, or two rows less than one row height apart in y share x. Legalisation needs rows that are disjoint and on row boundaries. The message names the two rows by y and x range. Severity: error.",
    },
    CodeInfo {
        code: ILLEGAL_RESULT,
        summary: "legalised placement is not legal",
        explanation: "The legality check of the result of legalisation reports violations, which the algorithm should never leave. Nothing is committed. The message gives the count of each kind and the first one. Report it with the input design. Severity: error.",
    },
    CodeInfo {
        code: WINDOW_GREW,
        summary: "window legalisation grew windows",
        explanation: "The window scope of legalisation places the changed cells and their neighbours by Abacus. A changed cell whose move was over the limit, or that fitted no segment of its window, got a window of twice the width once. The message gives the number of cells. A large count means the window is too small for the density, or the limit too tight. Severity: note.",
    },
    CodeInfo {
        code: WINDOW_FALLBACK,
        summary: "window legalisation used the nearest free site",
        explanation: "A changed cell was still over the limit on the grown window of the window scope, or still fitted no segment of it, so it went to the nearest free site, with the other cells where the windows left them. The message gives the number of cells. A large count means the window is too small for the density, or the limit too tight. Severity: note.",
    },
    CodeInfo {
        code: WINDOW_NOT_LEGAL,
        summary: "cells that are not named are not legal",
        explanation: "Scope `changed` of `place.legalize` places the named cells and the cells in a window around them, and leaves every other cell where it is, so the placement is legal only when the cells that are not named are legal. The check of the result found a violation. The message gives the count of each kind and the first one. Nothing is committed. Legalise the design with another scope first. Severity: error.",
    },
    CodeInfo {
        code: NO_ROW_FIT,
        summary: "rows of a cell of several rows cannot be derived from its supply rails",
        explanation: "Legalisation must place a movable standard cell of several rows that has supply pin shapes on its lower and upper edge, and the rows it may start on could not be derived from them. An edge must have supply pin shapes of one kind, power or ground, not both. A cell of an even number of rows needs the same rail on both edges and fits the rows with that rail at their lower edge; which rows those are comes from the core cells of one row of the row site that have one rail on the lower edge and the other on the upper edge, and there is none, or they disagree. A cell of one row with the same rail on both edges, or with power and ground on one edge, is left out of this. A cell of an odd number of rows needs unlike rails on its two edges. Nothing is placed on a guessed row. The message names the cell and its height in rows. Give the supply pins of the LEF macros their shapes and `USE POWER` or `USE GROUND`. Severity: error.",
    },
    CodeInfo {
        code: NO_STACKED_ROWS,
        summary: "movable cell of several rows fits nowhere",
        explanation: "Legalisation found no place for a movable standard cell of several rows. Such a cell needs as many row positions as it has rows, one above the other at one row height, on one site grid, the lowest a row that its supply rails fit (a cell of an even number of rows fits every second row only), with enough sites that all of them share and that the cells placed before it can leave free. A design with room for its area can still have no such place: the only rows of its rail are the last rows of the core, or fixed objects and blockages leave no run of sites common to its rows. The message names the cell, its width in DBU and its rows. Add rows (an even number of them when the cell needs one rail), lower the utilisation or remove obstacles. Severity: error.",
    },
    CodeInfo {
        code: WINDOW_DEFAULTS,
        summary: "window legalisation took a default",
        explanation: "A size of the window of the window scope was not set, so the published default applies: half width 10 um, 1 row above and below, weight 4 for a changed cell, and a limit on the move equal to the half width. The message lists the values taken. Set them to silence the note. Severity: note.",
    },
    CodeInfo {
        code: WINDOW_PARAMS,
        summary: "window legalisation parameters are wrong",
        explanation: "Scope `changed` of `place.legalize` needs the instance names of the changed cells in `cells`, each a movable cell of the design (one row tall, or a standard cell of a whole number of rows), and its sizes must be a positive length (`window_um`, `limit_um`), a weight of 1 or more and at most 64 rows (`window_rows`). The message names the parameter. Severity: error.",
    },
    CodeInfo {
        code: BAD_BINS,
        summary: "bin count is not a power of two in range",
        explanation: "The bin count of the electrostatic grid, the side of the map the cosine transforms work on, is not a power of two from 2 to 4096. The message gives the count. Choose a power of two in that range. Severity: error.",
    },
    CodeInfo {
        code: OVER_CAPACITY,
        summary: "movable area is over the capacity of the whitespace",
        explanation: "The total area of the movable objects is larger than the target density times the whitespace (the row space free of fixed objects and blockages), so no placement can meet the target density and no filler area is left. The message gives the movable area, the whitespace, the target density and their product, all in square DBU. Lower the utilisation, or raise the target density. Severity: error.",
    },
    CodeInfo {
        code: BAD_DENSITY_KNOB,
        summary: "density knob out of range",
        explanation: "A density knob is outside its range: the target density must be above 0 and at most 1, the filler trim must be from 0 up to but not including 0.5, and the bin cap `bins_max` must be a power of two from 2 to 4096; none may be NaN. The message names the knob and its value. Severity: error.",
    },
    CodeInfo {
        code: NON_FINITE_DENSITY_POS,
        summary: "density model position is not finite",
        explanation: "A position given to the density model is NaN or infinite, so its bins cannot be found. The message names the lowest such object and its position. Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_CHARGES,
        summary: "too many charged objects for the fixed-point map",
        explanation: "The movable objects and the fillers are more than the charge map can add without overflow in fixed point. The message gives the count and the limit. Severity: error.",
    },
    CodeInfo {
        code: TOO_MANY_FILLERS,
        summary: "filler count is above its bound",
        explanation: "Filling the whitespace to the target density takes more fillers of the average cell size than the memory guard allows, 64 per object of the design (movable and fixed). The message gives the number requested, the filler size, the whitespace in square DBU, the target density and the bound. Check the rows (a core far larger than the design, or sites of the wrong size) and the cell sizes. Severity: error.",
    },
    CodeInfo {
        code: MAX_ITERS,
        summary: "global placement stopped at the iteration limit",
        explanation: "Global placement ran `max_iters` iterations and the density overflow is still above `overflow_stop`. The positions of the last iteration are committed; they spread the cells less than asked, so legalisation moves cells further. The message gives the iteration count, the final overflow and the target. Raise `place.global.max_iters`, or check the utilisation. Severity: warning.",
    },
    CodeInfo {
        code: START_SPREAD,
        summary: "global placement started at its stop and moved nothing",
        explanation: "Global placement started from the committed positions (`init` is `current` or `incremental`), whose density overflow is already at most `place.global.overflow_stop`, so it ran no iteration: no cell moved, whatever changed since the placement before (I/O pins, net weights). To place again with the new pins, stop the placement before the pins early (`place.global.overflow_stop` 0.5 for that call), or start with `init` `center`. The message gives the overflow and the stop. Severity: note.",
    },
    CodeInfo {
        code: INCREMENTAL_START,
        summary: "what the incremental start of global placement did",
        explanation: "Global placement started from the committed positions with `init` `incremental`. The fillers fill the whole whitespace (density 1) and the cells keep their sizes, so `place.global.target_density` and the routability passes of `place.routability` are not read. The message gives the density overflow of the committed positions, the stop, the iterations of the fillers alone and of the cells, how many cells gave the first penalty factor (the cells in bins that are not over-full, or all cells when those have no wirelength force or no density force), and the mean and the largest distance a cell moved in DBU. A movable standard cell of several rows is placed like any cell, with its area as its charge. With an overflow at or below `place.global.overflow_stop` no cell moved. Severity: note.",
    },
    CodeInfo {
        code: INCREMENTAL_MACRO,
        summary: "an incremental start cannot place a movable block",
        explanation: "`place.global` was started with `init` `incremental` on a design that has a movable object taller than a row that is not a standard cell (a block, such as a memory macro). Mixed-size placement legalises such objects by annealing, which does not keep a placement. A movable standard cell of several rows is not refused: it is placed like any cell. Nothing is placed. The message gives the number of movable blocks. Fix the blocks first (`floorplan.place_macros`, or a first `place.global` and then status fixed), or start with `init` `current`. Severity: error.",
    },
    CodeInfo {
        code: MAX_BACKTRACKS,
        summary: "steplength backtracking stopped at its limit",
        explanation: "In some iterations of global placement the backtracking of the steplength (ePlace-MS Algorithm 2) did not settle within `max_backtracks` tries, and the last try was taken. The run goes on. The message gives the number of such iterations, the limit and the first iteration. A count that grows from run to run points to a gradient that changes sharply; raise `place.global.max_backtracks` to compare. Severity: warning.",
    },
    CodeInfo {
        code: NON_FINITE_STATE,
        summary: "global placement state is not finite",
        explanation: "A position, a gradient, the steplength or the penalty factor of global placement became NaN or infinite, so the solver cannot go on. Nothing is committed. The message names the iteration and the quantity. Report it with the input design. Severity: error.",
    },
    CodeInfo {
        code: BAD_WEIGHTS,
        summary: "net weights are not valid",
        explanation: "The net weights given to global placement are not one finite value of at least 1 for every net. Nothing is committed. The message gives the count expected and found, or the first bad net and its weight. Severity: error.",
    },
    CodeInfo {
        code: BAD_SOLVER_KNOB,
        summary: "global placement solver knob out of range",
        explanation: "A knob of the global placement solver is outside its range: `init_noise` from 0 to 1, `overflow_stop` from 0 to 1, `backtrack_eps` above 0 and at most 1, `mu_min` above 0 and at most 1, `mu_max` at least 1, `mu_decay` above 0 and at most 1, `mu_floor` above 0 and at most 1, `hpwl_ref_um` (a length in microns) and `z_step` above 0, `max_iters` and `max_backtracks` not negative; none may be NaN. The message names the knob and its value. Severity: error.",
    },
    CodeInfo {
        code: WORK_BUDGET,
        summary: "global placement stopped at its work budget",
        explanation: "Global placement used the work budget it was given (solver work units: per iteration the nets, the objects and fillers, and the squared bin count) and the density overflow is still above the stop. The positions of the last iteration are kept. The message gives the budget (with the units per cell when it was set per cell), the iteration count and the overflow reached against the target. With movable macros the filler iterations and macro legalisation run outside the budget. The trial placement behind the wire model `trial` takes the budget from `synth.wire.work_per_cell` times its cells; a note means the trial is coarser than `synth.wire.overflow_stop` asked. Severity: note.",
    },
    CodeInfo {
        code: BAD_ROUTABILITY_KNOB,
        summary: "routability knob out of range",
        explanation: "A knob of `place.routability` is outside its range: `check_overflow` from 0 to 1, `target_rc` above 0, `momentum` from 0 to 1, `ratio_min` from 0.01 to 1, `ratio_max` at least 1, `pass_area`, `budget` and `max_density` above 0 and at most 1, `stall_rounds` at least 1, `stall_gain` from 0 to 1, none NaN. The message names the knob and its value. Severity: error.",
    },
    CodeInfo {
        code: ROUTABILITY_UNSUPPORTED,
        summary: "routability-driven placement cannot run here",
        explanation: "`place.routability.enabled` is on and the run cannot inflate cells by congestion: the design has a movable macro (mixed-size placement) or the step gave no routing grid (`tile_um`, `min_layer`, `max_layer`). The message names the cause. Nothing is placed. Turn the knob off or change the step. Severity: error.",
    },
    CodeInfo {
        code: ROUTABILITY_ROUNDS,
        summary: "routability-driven placement passes",
        explanation: "The summary of the inflation passes of one global placement: the passes run, the pass kept (the one with the lowest routing cost among those with an RC near the lowest one, whose state the last run uses) with its routing cost, the congestion measure RC of the first pass and of the kept one, the area added as a share of the movable area, the target density, why the passes ended (`target`, `max_rounds`, `stall`, `budget`, `max_density`, `nothing to inflate` or `max_iters`) the RC of every pass and the routing cost of every pass (in square DBU: the overflow of an edge in DBU of wire times the width of its layer in DBU). A run that ended before the check overflow has no passes; the message says so and gives the overflow it ended at. Severity: note.",
    },
    CodeInfo {
        code: ROUTABILITY_NO_LIBRARY,
        summary: "routability-driven placement needs a library",
        explanation: "`place.routability.enabled` is on, `place.global.overflow_stop` is below `place.routability.check_overflow` (so rounds would run), and no library is loaded, so the design has no routing layers to take the free track length from. The message names the cause. Nothing is placed. Load a library or turn the knob off. Severity: error.",
    },
    CodeInfo {
        code: PIN_DENSITY_ADJUST,
        summary: "pin density area adjustment",
        explanation: "The routability passes run (`place.routability.enabled`): the cells with more than two signal pins grew or shrank to the area their pins ask for at the mean pin density of the movable cells (linear scale from 0.95 to 1.2, as `gpl`). The message gives the number of cells changed and the area added as a share of the movable area. The grown size counts in the density model and the fillers only. Severity: note.",
    },
    CodeInfo {
        code: PIN_DENSITY_SKIPPED,
        summary: "pin density area adjustment left out",
        explanation: "The routability passes are enabled for this run (`place.routability.enabled` and a stop below `check_overflow`) and the movable area with the pin density adjustment would be over the target density times the whitespace, so no cell is changed and placement goes on at the true sizes. The message gives the area with the adjustment and the capacity. Raise the target density to fit it. Severity: note.",
    },
    CodeInfo {
        code: ROUTABILITY_ESTIMATOR,
        summary: "the congestion estimator does not fit the routability passes",
        explanation: "The routability passes read a summed demand map at a cost a placement loop can afford, and the estimator given gives per-layer demand or costs more per update. The message names the estimator, what it gives and what the passes need. Choose a provider that gives it; there is no fallback to another map. Severity: error.",
    },
    CodeInfo {
        code: DENSITY_DEFAULT,
        summary: "the target density was taken from the default rule",
        explanation: "`place.global.target_density` was not given (0), so the run took the density of the open reference flows for sky130 HD and ASAP7, 0.60, raised to the uniform density of the design plus 0.01 when the movable cells would not fit at 0.60 (the lower bound of the reference flow script), and at most 1. The message gives the density taken and the uniform density, the movable area over the whitespace. Give a value to silence the note. Severity: note.",
    },
    CodeInfo {
        code: ROUTABILITY_DEFAULT_OFF,
        summary: "the routability passes are off for this run",
        explanation: "`place.routability.enabled` was not given, so its default (on) applies, and this run cannot take the passes: the step gives no `tile_um`, `min_layer` and `max_layer` for the congestion map, no library is loaded, or the design has a movable macro. The message names the reason and the run goes on without the passes. A value given to the knob is never resolved this way: `PLC0410` or `PLC0413` follows. Severity: note.",
    },
    CodeInfo {
        code: ROUTABILITY_WIRE_RATIO,
        summary: "wire ratio of each routability pass",
        explanation: "The wirelength of each inflation pass of routability-driven placement over the usable routing capacity of the map that the pass measured (the sum of the free track length of its tiles), one value per pass in pass order, and the one of the final placement. The wirelength is the exact HPWL of the positions of the pass. Severity: note.",
    },
    CodeInfo {
        code: NO_DBU_PER_UM,
        summary: "no database units per micron for global placement",
        explanation: "The design has movable objects but no database units per micron (it has no library), so the reference HPWL change of the penalty schedule, `place.global.hpwl_ref_um` in microns, has no length in DBU. Global placement stops before any iteration and nothing is committed. Severity: error.",
    },
    CodeInfo {
        code: DP_INPUT_NOT_LEGAL,
        summary: "detailed placement input is not legal",
        explanation: "Detailed placement keeps a placement legal, so it needs a legal one to start from, and the placement it was given has violations: an object off the rows or the sites, an overlap, an object with the wrong orientation or a fixed object that moved. The message gives the count of each kind of violation and the first one. Run `place.legalize` first. Severity: error.",
    },
    CodeInfo {
        code: DP_ILLEGAL_RESULT,
        summary: "detailed placement result is not legal",
        explanation: "The legality check of the result of detailed placement reports violations, which the moves should never leave. Nothing is committed. The message gives the count of each kind and the first one. Report it with the input design. Severity: error.",
    },
    CodeInfo {
        code: BAD_DP_KNOB,
        summary: "detailed placement knob out of range",
        explanation: "A knob of `place.dp` is outside its range: `rounds` must be from 0 to 1000, `candidates` from 1 to 4096, `min_gain` from 0 to 1 (not NaN), `net_degree_max` from 2 to 1000000000, `window` 2, 3 or 4, `ism_size` from 2 to 1024 and `ism_window` from 1 to 1000. The message names the knob and its value. Severity: error.",
    },
    CodeInfo {
        code: ISM_SET_TOO_LARGE,
        summary: "independent set larger than the knob allows",
        explanation: "An internal guard that only a unit test reaches: independent-set matching was given a set of cells with more cells than `place.dp.ism_size` allows, which the builder of the sets never makes. The matrix of the assignment has the square of the set size in entries, so a set above the limit is refused before it is built. Nothing is committed. The message gives the size of the set and the limit. Report it with the input design. Severity: error.",
    },
    CodeInfo {
        code: ISM_SETS_SKIPPED,
        summary: "independent-set matching left sets unmatched",
        explanation: "Independent-set matching did not match some sets of cells because the gain of one cell at one place was larger than 2^52 (twice the DBU), which would let a sum of gains overflow; this takes a cell with more than 2^18 nets at the largest die. Those sets keep their places and the rest of the run is unchanged. The message gives the number of sets. Severity: note.",
    },
    CodeInfo {
        code: BAD_MIXED_KNOB,
        summary: "mixed-size placement knob out of range",
        explanation: "A knob of mixed-size global placement is outside its range: `place.global.cgp_overflow_stop` from 0 to 1, `place.global.lambda_boost` at least 1, `place.global.buffer_div` at least 1, `place.mlg.outer_iters` and `place.mlg.sa_iters` at least 1, `place.mlg.beta` at least 1, `place.mlg.radius`, `place.mlg.dfmax_start` and `place.mlg.dfmax_end` above 0; none may be NaN or infinite. It is checked only when the design has a movable macro. The message names the knob and its value. Severity: error.",
    },
    CodeInfo {
        code: MACROS_OVERLAP,
        summary: "macro legalisation left macros overlapping",
        explanation: "Macro legalisation (simulated annealing, ePlace-MS section VII) ran `place.mlg.outer_iters` iterations and some movable macros still overlap each other, or cover space outside the row segments (a fixed object, a blockage, a gap between rows or the outside of the core). Nothing is committed. The message gives the remaining overlap area in square DBU, the number of such macros and the first ten names. Raise `place.mlg.outer_iters` or `place.mlg.sa_iters`, or lower the macro area. Severity: error.",
    },
    CodeInfo {
        code: MACRO_OFF_ROWS,
        summary: "movable macro cannot sit on the rows",
        explanation: "A movable object taller than a row cannot be legal anywhere: it is wider or taller than the rows, or no row has its orientation. Nothing is committed. The message names the macro, its size and orientation, and the row height. Make the core larger, or mark the macro fixed. Severity: error.",
    },
    CodeInfo {
        code: CGP_MAX_ITERS,
        summary: "second global placement stopped at the iteration limit",
        explanation: "In mixed-size placement, the global placement of the standard cells after macro legalisation (cGP) ran `place.global.max_iters` iterations and the density overflow is still above `place.global.cgp_overflow_stop`. The positions of the last iteration are committed; legalisation moves cells further. The message gives the iteration count, the final overflow and the target. Severity: warning.",
    },
    CodeInfo {
        code: TIMING_NO_ENDPOINT,
        summary: "timing-driven placement found no constrained endpoint",
        explanation: "`place.timing.enabled` is set and the constraints leave no endpoint with a check and a launch, so the timer has no slack. Every net weight stays 1 and the run equals one with the knob off. The message gives the number of endpoints the timer found. Severity: warning.",
    },
    CodeInfo {
        code: TIMING_NEVER_RAN,
        summary: "global placement ended before place.timing.start_iter",
        explanation: "`place.timing.enabled` is set, but no phase of global placement reached iteration `place.timing.start_iter`, so no net was weighted and the run equals one with the knob off. The message gives the iterations each phase ran (one phase, or mGP and cGP in mixed size, each counted from 1) and `start_iter`. Lower `place.timing.start_iter`. Severity: warning.",
    },
    CodeInfo {
        code: TIMING_WIRE_OVERRIDDEN,
        summary: "timing-driven placement uses the Steiner wire model",
        explanation: "`place.timing.enabled` is set and `timing.wire` is set to `none`. A timer with no wire model gives slacks that do not depend on the positions, so the weights could not follow the placement; `place.global` times with the Steiner wire model instead and leaves the knob as it is. The message names the value of `timing.wire`. Leave `timing.wire` unset or set it to `steiner` to silence it. Severity: note.",
    },
    CodeInfo {
        code: TIMING_OVERFLOW_NOT_REACHED,
        summary: "global placement never reached the overflow of the first timing update",
        explanation: "`place.timing.enabled` is set and a phase of global placement reached iteration `place.timing.start_iter`, but no iteration from there on started at a density overflow of at most `place.timing.start_overflow`, so no net was weighted and the run equals one with the knob off. A phase stops once its overflow is at most `place.global.overflow_stop` (`place.global.cgp_overflow_stop` in cGP), so a start overflow at or below the stop is never reached. The message gives the iterations each phase ran, `start_iter`, `start_overflow` and the lowest overflow an iteration from `start_iter` on started at. Raise `place.timing.start_overflow`. Severity: warning.",
    },
    CodeInfo {
        code: TIMING_NO_NEGATIVE_SLACK,
        summary: "timing-driven placement saw no negative slack",
        explanation: "`place.timing.enabled` is set and every timing update of global placement found a worst setup slack of zero or more, so no net was weighted and the run equals one with the knob off. Either the design meets timing at that placement, or the timer sees shorter delays than the steps that judge the placement: it times with the `timing` and `wire` knobs of the step (the Steiner wire model whatever `timing.wire` says), so a step without the wire resistance and capacitance of the kit times the nets with other wires. The message gives the number of updates and the lowest worst slack. Severity: warning.",
    },
    CodeInfo {
        code: TIMING_UNCONSTRAINED,
        summary: "timing-driven placement is on but the design has no timing constraints",
        explanation: "`place.timing.enabled` is on (the default) and the design has no constraints, so there are no slacks to weight nets by. `place.global` places without timing weights, as with the knob off. Read an SDC file with `io.read_sdc` before `place.global` to weight the nets, or switch `place.timing.enabled` off to silence this. Severity: note.",
    },
    CodeInfo {
        code: TIMING_PORTS_UNPLACED,
        summary: "timing-driven placement is on but connected ports have no placed I/O pin",
        explanation: "`place.timing.enabled` is on (the default) and some connected ports have no placed I/O pin (`PLC0006`), so the timer has no place for the pins of those ports and no slacks to weight nets by. `place.global` places without timing weights, as with the knob off. Place the I/O pins (`floorplan.place_pins`, or read a placed DEF) before `place.global` to weight the nets, or switch `place.timing.enabled` off to silence this. Severity: note.",
    },
    CodeInfo {
        code: STEP_TIMING_UNCONSTRAINED,
        summary: "timing weights of legalisation or detailed placement are on but the design has no constraints",
        explanation: "`place.lg.timing` (for `place.legalize`) or `place.dp.timing` (for `place.detailed`) is on and the design has no timing constraints, so the timer has no slack to weight by. The step runs without weights, as with the knob off. Read an SDC file with `io.read_sdc` first, or switch the knob off to silence this. Severity: note.",
    },
    CodeInfo {
        code: STEP_TIMING_PORTS_UNPLACED,
        summary: "timing weights of legalisation or detailed placement are on but connected ports have no placed I/O pin",
        explanation: "`place.lg.timing` (for `place.legalize`) or `place.dp.timing` (for `place.detailed`) is on and some connected ports have no placed I/O pin (`PLC0006`), so the timer has no place for them. The step runs without weights, as with the knob off. Place the I/O pins (`floorplan.place_pins`) first, or switch the knob off to silence this. Severity: note.",
    },
    CodeInfo {
        code: STEP_TIMING_NO_NEGATIVE_SLACK,
        summary: "the timer of legalisation or detailed placement saw no negative slack",
        explanation: "`place.lg.timing` or `place.dp.timing` is on and the worst setup slack the timer of the step found is zero or more, so every weight is 1 and the step runs as with the knob off. The message gives the slack. Severity: warning.",
    },
    CodeInfo {
        code: STEP_TIMING_NO_ENDPOINT,
        summary: "the timer of legalisation or detailed placement found no constrained endpoint",
        explanation: "`place.lg.timing` or `place.dp.timing` is on and the constraints leave no endpoint with a check and a launch, so the timer of the step has no slack. Every weight is 1 and the step runs as with the knob off. The message gives the number of endpoints the timer found. Severity: warning.",
    },
    CodeInfo {
        code: LG_TIMING_SCOPE,
        summary: "the timing weights of legalisation are not read with this scope",
        explanation: "`place.lg.timing` is on and `place.legalize` runs with a scope other than `all`. Only `scope = all` weights the cells by timing; the other scopes run as with the knob off. Severity: note.",
    },
    CodeInfo {
        code: PIN_OUTSIDE_TILES,
        summary: "a net has a pin outside the tile grid",
        explanation: "The wire demand of a net is spread over its pin box, and that box leaves the tile grid, so part of its wire would have no tile. The grid covers the die, edges included, so a pin outside it is a pin outside the die. The message gives the count of such nets and the first one with the pin and its place. Severity: error.",
    },
    CodeInfo {
        code: DEMAND_TOO_LARGE,
        summary: "wire demand beyond its fixed-point range",
        explanation: "The demand of a tile is kept in fixed point (`rudy::DEMAND_FRAC_BITS` fractional bits of a database unit) in 63 bits, and the total wire length of the nets is beyond that range, so a tile could overflow. Severity: error.",
    },
    CodeInfo {
        code: NOT_UNIFORM,
        summary: "wire demand on a grid that is not uniform",
        explanation: "RUDY adds each net as at most nine blocks of tiles with one share each, which needs tiles of one size (the last column and row may be narrower). The grid given has tiles of several sizes. Severity: error.",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_code_is_valid_and_matches_its_severity_sentence() {
        for c in CODES {
            assert!(c.code.is_valid(), "{}", c.code.as_str());
            assert!(c.code.as_str().starts_with("PLC"));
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

    #[test]
    fn kinds_are_the_checker_codes_in_order() {
        let codes: Vec<&str> = KINDS.iter().map(|k| k.code.as_str()).collect();
        assert_eq!(
            codes,
            [
                "PLC0101", "PLC0102", "PLC0103", "PLC0104", "PLC0105", "PLC0116"
            ]
        );
        for k in &KINDS {
            assert_eq!(k.code.severity(), Some(craft_api::diag::Severity::Error));
        }
    }
}
