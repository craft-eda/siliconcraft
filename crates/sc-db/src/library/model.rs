//! The compiled library model.

use sc_core::geom::{Dbu, Point, Rect};
use sc_core::id::{FamilyId, FootprintId, LayerId, LibCellId, SiteId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A compiled library: the cells, layers and sites of one technology, ready for use.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Library {
    /// Library name, used in reports.
    pub name: String,
    /// Database units per micron. All coordinates in this library use this unit.
    pub dbu_per_micron: u32,
    /// Manufacturing grid in DBU. Placed geometry must be a multiple of it.
    pub manufacturing_grid: Dbu,
    /// How delays are computed for this library.
    pub delay: DelayKind,
    /// Digests of the inputs this library was built from, in build order.
    pub inputs: Vec<InputDigest>,
    /// Routing and other layers. A `LayerId` is an index into this list.
    pub layers: Vec<Layer>,
    /// Placement sites. A `SiteId` is an index into this list.
    pub sites: Vec<Site>,
    /// Cell masters, sorted by name. A `LibCellId` is an index into this list.
    pub masters: Vec<Master>,
    /// Cell families, sorted by first member. A `FamilyId` is an index into this list.
    pub families: Vec<Family>,
    /// Footprint classes, sorted by first member. A `FootprintId` is an index into this list.
    pub footprints: Vec<Footprint>,
}

/// How delays are computed for a library.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum DelayKind {
    /// Delays come from the table models in each arc (built from Liberty).
    Liberty,
    /// Every arc has the same fixed delay (synthetic library from Bookshelf).
    Unit {
        /// The delay of every arc, in ps.
        delay_ps: f64,
    },
}

/// The digest of one build input.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct InputDigest {
    /// What kind of file this input was.
    pub role: InputRole,
    /// blake3 of the input bytes.
    pub blake3: [u8; 32],
}

/// The kind of a build input file.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum InputRole {
    /// A Liberty file.
    Liberty = 0,
    /// A technology LEF file.
    TechLef = 1,
    /// A cell LEF file.
    CellLef = 2,
    /// A Bookshelf file set.
    Bookshelf = 3,
}

/// A layer from the technology LEF.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Layer {
    /// Layer name, as in the technology LEF.
    pub name: String,
    /// What the layer is used for.
    pub kind: LayerKind,
    /// Preferred routing direction. `None` for layers without one.
    pub direction: Option<Direction>,
    /// Track pitch in DBU, per axis.
    pub pitch: Point,
    /// Track offset in DBU, per axis.
    pub offset: Point,
    /// Default wire width in DBU.
    pub width: Dbu,
    /// Wire resistance in kOhm per micron, if the technology gives it.
    pub r_kohm_per_um: Option<f64>,
    /// Wire capacitance in fF per micron, if the technology gives it.
    pub c_ff_per_um: Option<f64>,
    /// Resistance of one cut in kOhm, for cut layers.
    pub via_r_kohm: Option<f64>,
}

/// The use of a layer.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerKind {
    /// A metal layer for wires.
    Routing,
    /// A via cut layer.
    Cut,
    /// A masterslice layer (poly, diffusion).
    Masterslice,
    /// An overlap layer.
    Overlap,
    /// An implant layer.
    Implant,
}

/// A preferred routing direction.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Wires run along x.
    Horizontal,
    /// Wires run along y.
    Vertical,
}

/// A placement site: the unit cell of a row.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Site {
    /// Site name, as in the technology LEF.
    pub name: String,
    /// Whether the site is for core cells or pads.
    pub class: SiteClass,
    /// Site width and height in DBU.
    pub size: Point,
    /// Orientations the site allows.
    pub symmetry: Symmetry,
}

/// The class of a site.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SiteClass {
    /// A core cell site.
    Core,
    /// A pad site.
    Pad,
}

/// Which mirror and rotation moves keep a site or cell valid.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Symmetry {
    /// Mirroring about the x axis is allowed.
    pub x: bool,
    /// Mirroring about the y axis is allowed.
    pub y: bool,
    /// Rotation by 90 degrees is allowed.
    pub r90: bool,
}

/// A cell master: one library cell with its geometry, pins and timing.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Master {
    /// Cell name.
    pub name: String,
    /// The class of the cell.
    pub class: MasterClass,
    /// Cell width and height in DBU.
    pub size: Point,
    /// The site the cell is placed on. `None` for blocks and pads.
    pub site: Option<SiteId>,
    /// Orientations the cell allows.
    pub symmetry: Symmetry,
    /// Cell area in square microns from Liberty, if given.
    pub area_um2: Option<f64>,
    /// Whether the optimizer must not use this cell.
    pub dont_use: bool,
    /// Whether the cell has a Liberty cell. `false` for cells made from LEF alone.
    pub has_liberty: bool,
    /// The Liberty `cell_footprint` string, if given.
    pub liberty_footprint: Option<String>,
    /// Pins, sorted by name. A pin index is a `u16` position in this list.
    pub pins: Vec<MasterPin>,
    /// Obstruction shapes, with the cell origin applied.
    pub obstructions: Vec<Shape>,
    /// Sequential behaviour. `None` for combinational and physical cells.
    pub seq: Option<Sequential>,
    /// Timing arcs between pins.
    pub arcs: Vec<Arc>,
    /// The family this cell belongs to. `None` if it has no logic function family.
    pub family: Option<FamilyId>,
    /// The footprint class of this cell.
    pub footprint: FootprintId,
}

/// The class of a cell master.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MasterClass {
    /// A logic cell.
    Core,
    /// A filler cell.
    CoreSpacer,
    /// A well tap cell.
    CoreWelltap,
    /// An antenna diode cell.
    CoreAntenna,
    /// A macro block.
    Block,
    /// An I/O pad.
    Pad,
    /// A row end cap.
    Endcap,
}

/// A pin of a cell master.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct MasterPin {
    /// Pin name.
    pub name: String,
    /// Signal direction.
    pub direction: PinDirection,
    /// What the pin carries.
    pub use_: PinUse,
    /// Input capacitance in fF (zero for outputs).
    pub cap_ff: f64,
    /// Input capacitance for a rising edge in fF, if given.
    pub rise_cap_ff: Option<f64>,
    /// Input capacitance for a falling edge in fF, if given.
    pub fall_cap_ff: Option<f64>,
    /// Largest allowed transition time in ps, if given.
    pub max_transition_ps: Option<f64>,
    /// Largest allowed load in fF, if given.
    pub max_cap_ff: Option<f64>,
    /// The logic function of an output pin, if given.
    pub function: Option<Function>,
    /// The three-state enable condition of an output pin, if given.
    pub three_state: Option<Function>,
    /// Pin geometry, with the cell origin applied.
    pub shapes: Vec<Shape>,
}

/// The signal direction of a pin.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinDirection {
    /// An input.
    Input,
    /// An output.
    Output,
    /// A bidirectional pin.
    Inout,
    /// A pin that is only used inside the cell.
    Internal,
}

/// What a pin carries.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinUse {
    /// A signal.
    Signal,
    /// A clock.
    Clock,
    /// Power supply.
    Power,
    /// Ground.
    Ground,
}

/// A rectangle on a layer.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    /// The layer of the rectangle.
    pub layer: LayerId,
    /// The rectangle in DBU, with the cell origin applied.
    pub rect: Rect,
}

/// A logic function.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum Function {
    /// A truth table over at most 6 variables.
    TruthTable {
        /// The variables. Variable `i` is bit `i` of the row index.
        vars: Vec<FnVar>,
        /// Bit `r` is the output for row `r`. Only the low `2^vars.len()` bits are used.
        bits: u64,
    },
    /// An and-inverter graph, for functions with more than 6 variables.
    Aig(Aig),
}

/// A variable of a logic function.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum FnVar {
    /// The value of the pin with this index in the master.
    Pin(u16),
    /// A state variable of a sequential cell. `State(0)` is the first, `State(1)` the second.
    State(u8),
}

/// An and-inverter graph.
///
/// A literal is `2 * node + negated`. Node 0 is constant false. Nodes `1..=vars.len()` are
/// the variables. After that comes one node per `ands` entry, in topological order.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Aig {
    /// The variables, in node order.
    pub vars: Vec<FnVar>,
    /// The two input literals of each and-node.
    pub ands: Vec<[u32; 2]>,
    /// The output literal.
    pub output: u32,
}

/// Sequential behaviour of a cell.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Sequential {
    /// Flop or latch.
    pub kind: SeqKind,
    /// The clock (flop) or enable (latch) condition.
    pub clocked_on: Function,
    /// The value stored on the next active edge.
    pub next_state: Function,
    /// Asynchronous clear condition, if any.
    pub clear: Option<Function>,
    /// Asynchronous preset condition, if any.
    pub preset: Option<Function>,
}

/// The kind of sequential cell.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqKind {
    /// Edge-triggered.
    Flop,
    /// Level-sensitive.
    Latch,
}

/// A timing arc between two pins of a master.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Arc {
    /// Index of the related (source) pin.
    pub from: u16,
    /// Index of the constrained (destination) pin.
    pub to: u16,
    /// The kind of arc.
    pub kind: ArcKind,
    /// How the output moves when the input rises.
    pub sense: Sense,
    /// The Liberty `when` condition, if any.
    pub when: Option<String>,
    /// The table delay model.
    pub tables: Nldm,
    /// The fitted delay model, if the arc has one.
    pub fit: Option<FittedDelay>,
}

/// The kind of a timing arc.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArcKind {
    /// Delay through combinational logic.
    Combinational,
    /// Clock to output on the rising edge.
    RisingEdge,
    /// Clock to output on the falling edge.
    FallingEdge,
    /// Setup check against the rising clock edge.
    SetupRising,
    /// Setup check against the falling clock edge.
    SetupFalling,
    /// Hold check against the rising clock edge.
    HoldRising,
    /// Hold check against the falling clock edge.
    HoldFalling,
    /// Recovery check against the rising clock edge.
    RecoveryRising,
    /// Recovery check against the falling clock edge.
    RecoveryFalling,
    /// Removal check against the rising clock edge.
    RemovalRising,
    /// Removal check against the falling clock edge.
    RemovalFalling,
    /// Non-sequential setup check against the rising edge.
    NonSeqSetupRising,
    /// Non-sequential hold check against the rising edge.
    NonSeqHoldRising,
    /// Minimum pulse width check.
    MinPulseWidth,
    /// Asynchronous clear to output.
    Clear,
    /// Asynchronous preset to output.
    Preset,
    /// Three-state enable.
    ThreeStateEnable,
    /// Three-state disable.
    ThreeStateDisable,
}

/// The unateness of an arc.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sense {
    /// Output moves the same way as the input.
    Positive,
    /// Output moves the opposite way.
    Negative,
    /// Output can move either way.
    Non,
}

/// Non-linear delay model tables of one arc. A table is `None` when the arc has none.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Default)]
pub struct Nldm {
    /// Delay of a rising output.
    pub cell_rise: Option<Table>,
    /// Delay of a falling output.
    pub cell_fall: Option<Table>,
    /// Transition time of a rising output.
    pub rise_transition: Option<Table>,
    /// Transition time of a falling output.
    pub fall_transition: Option<Table>,
    /// Constraint for a rising constrained pin (setup, hold and similar).
    pub rise_constraint: Option<Table>,
    /// Constraint for a falling constrained pin.
    pub fall_constraint: Option<Table>,
}

/// A lookup table with one or two axes, or a constant table with no axes.
///
/// A constant table has `var_1 == None`, empty `index_1` and `index_2`, no `var_2` and
/// exactly one value. Every other table has `var_1` and a non-empty `index_1`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Table {
    /// What the first axis is. `None` for a constant table.
    pub var_1: Option<TableVar>,
    /// First axis points, strictly increasing. Empty for a constant table.
    pub index_1: Vec<f64>,
    /// What the second axis is. `None` for a one-axis table.
    pub var_2: Option<TableVar>,
    /// Second axis points, strictly increasing. Empty for a one-axis table.
    pub index_2: Vec<f64>,
    /// Row-major values: `index_1.len() * max(1, index_2.len())` entries; one value for a
    /// constant table.
    pub values: Vec<f64>,
}

/// The meaning of a table axis.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableVar {
    /// Input transition time in ps.
    InputSlewPs,
    /// Output load in fF.
    LoadFf,
    /// Transition time of the related pin in ps.
    RelatedSlewPs,
    /// Transition time of the constrained pin in ps.
    ConstrainedSlewPs,
}

/// A fitted linear delay model for both output edges.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct FittedDelay {
    /// Fit for a rising output.
    pub rise: Fit,
    /// Fit for a falling output.
    pub fall: Fit,
}

/// One fit `d = a + b * h`.
///
/// The model is the linear form of logical effort, `d = p + g * h` (Sutherland, Sproull and
/// Harris, "Logical Effort: Designing Fast CMOS Circuits", 1999), with the process time
/// constant folded in: `d = a + b * h`, where `a` (ps) plays the role of `tau * p` and `b` (ps)
/// of `tau * g`. `h = C_load / C_in`, with `C_in` the `cap_ff` of the arc's `from` pin. For each
/// of `cell_rise` and `cell_fall` separately, every table point `(slew_i, load_j, d_ij)` gives
/// one sample `(h_j, d_ij)`; the slew axis is not a regressor, so its spread shows up in
/// `rms_ps`. Ordinary least squares over the `n` samples:
///
/// ```text
/// h_mean = sum(h) / n,  d_mean = sum(d) / n
/// b = sum((h - h_mean) * (d - d_mean)) / sum((h - h_mean)^2)
/// a = d_mean - b * h_mean
/// rms = sqrt(sum((d - a - b * h)^2) / n)
/// ```
///
/// With one distinct load, `b = 0` and `a = d_mean` (lib build warning `LB0009`). With
/// `C_in <= 0` there is no fit (`LB0010`). A constant table, a table without a load axis or a
/// missing `cell_rise` or `cell_fall` also gives no fit, with note `LB0027`. Sums run in table
/// order, so the result is deterministic.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Fit {
    /// Intercept in ps (parasitic delay).
    pub a_ps: f64,
    /// Slope in ps per unit of electrical effort.
    pub b_ps: f64,
    /// Root mean square of the residuals in ps.
    pub rms_ps: f64,
    /// Number of table points the fit used.
    pub points: u32,
}

/// A cell family: cells with the same logic function and pin map.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Family {
    /// Member cells, ascending by `LibCellId`.
    pub members: Vec<LibCellId>,
}

/// A footprint class: cells that can replace each other in place.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Footprint {
    /// Member cells, ascending by `LibCellId`.
    pub members: Vec<LibCellId>,
}
