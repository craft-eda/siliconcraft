//! The compiled library model.

use craft_core::geom::{Dbu, Orient, Point, Rect};
use craft_core::id::{FamilyId, FootprintId, LayerId, LibCellId, SiteId};
use std::sync::Arc;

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
    /// The reference slew: the slew samples of the delay fits are multiples of it. `None` for
    /// a library without table delays and for one whose delay tables have no slew axis.
    pub ref_slew: Option<RefSlew>,
    /// Digests of the inputs this library was built from: Liberty, technology LEF, then the cell
    /// LEF files sorted by digest.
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
    /// The Liberty thresholds that define the slews and delays of the tables. They are
    /// meaningful only for [`DelayKind::Liberty`]. A [`DelayKind::Unit`] library (Bookshelf) has
    /// no slews and stores the published defaults.
    pub thresholds: Thresholds,
    /// The time and capacitance units of the Liberty source, in ps and fF. `None` for a
    /// library without a Liberty source.
    pub source_units: Option<SourceUnits>,
    /// Vias, via rules and the routing rules of each layer, from the technology LEF. Empty
    /// for a library without one.
    pub route: super::route::RouteRules,
    /// The default design-rule limits of the Liberty source.
    pub design_rules: DesignRules,
    /// The wire-load models of the Liberty source. Empty for a library without any.
    pub wire_loads: WireLoads,
    /// The supply voltage of the library in volts (`nom_voltage` times the `voltage_unit`).
    /// `None` when the library gives none: nothing assumes one.
    pub nom_voltage_v: Option<f64>,
    /// The `operating_conditions` groups of the Liberty sources, in file order. A name that two
    /// files give with the same values is listed once.
    pub operating_conditions: Vec<OperatingCondition>,
    /// The `default_operating_conditions` name of the first Liberty file that gives one.
    pub default_operating_conditions: Option<String>,
    /// `FIXEDMASK` of a LEF file of the library: no mask shifting. Every macro keeps the masks
    /// of its shapes, except on the layers of a layer mask shift statement.
    pub fixed_mask: bool,
    /// The layer mask shift statements of the library (`LEF58_LAYERMASKSHIFT` in
    /// `PROPERTYDEFINITIONS`): the layers on which a mask may be shifted.
    pub mask_shift: Vec<LayerMaskShift>,
    /// The extraction pattern tables (`OpenRCX` rules) of the technology: the RC technology data
    /// of the kit, given to the build as an input and covered by its input hash. `None` for a
    /// library built without them. Read it with [`Library::rcx_rules`].
    pub rcx_rules: Option<Arc<craft_rcx_rules::Rules>>,
    /// The model of the wires and vias: the one source of their resistance and capacitance,
    /// which the values of [`Library::layers`] and of the vias come from too. `None` for a library
    /// built without one. It is stored after the rest of the body, so such a library has no byte
    /// for it.
    #[serde(skip)]
    #[schemars(skip)]
    pub rc_model: Option<Arc<super::RcModel>>,
    /// What only some technologies have. It is stored like [`Library::rc_model`].
    #[serde(skip)]
    #[schemars(skip)]
    pub extra: LibraryExtra,
}

/// Parts of a library that few technology files give. An empty one takes no byte in a file.
#[derive(Serialize, Deserialize, Debug, Clone, Default, PartialEq, Eq)]
pub struct LibraryExtra {
    /// `LEF58_MINWIDTH` with `WRONGDIRECTION`: the width of a wire against the direction of its
    /// layer that gives no width of its own, for the layers where it is more than the default
    /// width; ascending.
    pub wrong_way_widths: Vec<(LayerId, Dbu)>,
    /// The obstructions of a cell with the spacing 0, by cell, as places in
    /// [`Master::obstructions`]; both ascending. They keep the router out and are no metal.
    pub router_only: Vec<(LibCellId, Vec<u32>)>,
}

impl LibraryExtra {
    /// Whether there is nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The obstructions of `cell` that are for the router only, as places in its list.
    #[must_use]
    pub fn router_only(&self, cell: LibCellId) -> &[u32] {
        self.router_only
            .binary_search_by_key(&cell, |c| c.0)
            .map_or(&[], |i| &self.router_only[i].1)
    }
}

impl Library {
    /// The extraction tables of the library, parsed once at build or load; `None` when the
    /// library was built without them.
    #[must_use]
    pub fn rcx_rules(&self) -> Option<&craft_rcx_rules::Rules> {
        self.rcx_rules.as_deref()
    }
}

/// One library `LAYERMASKSHIFT layer... [MACROCLASS class...]` statement.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
pub struct LayerMaskShift {
    /// The layers on which a mask may be shifted, in the order written.
    pub layers: Vec<LayerId>,
    /// `MACROCLASS`: the macro classes the statement is for. Empty for every class.
    pub macro_classes: Vec<ShiftClass>,
}

/// A class of `MACROCLASS` in a `LAYERMASKSHIFT` statement.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShiftClass {
    /// `RING`.
    Ring,
    /// `BLOCK`.
    Block,
    /// `PAD`.
    Pad,
    /// `CORE`.
    Core,
    /// `ENDCAP`.
    EndCap,
}

/// One `operating_conditions` group of a Liberty file (Liberty Reference Manual R-2020.09,
/// p72). A value the group does not give is `None`: nothing assumes one.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct OperatingCondition {
    /// The group name.
    pub name: String,
    /// `process`: the process scaling factor.
    pub process: Option<f64>,
    /// `temperature` in degrees Celsius.
    pub temperature_c: Option<f64>,
    /// `voltage` in volts (the `voltage_unit` of its file applied).
    pub voltage_v: Option<f64>,
    /// `tree_type`, as written.
    pub tree_type: Option<String>,
    /// `process_label`, as written.
    pub process_label: Option<String>,
    /// `calc_mode`, as written.
    pub calc_mode: Option<String>,
}

/// The wire-load models of a library (`wire_load` groups, `default_wire_load`,
/// `default_wire_load_mode` and `wire_load_selection` groups; Liberty Reference Manual R-2020.09,
/// pp94 to 97).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq)]
pub struct WireLoads {
    /// The models, in file order.
    pub models: Vec<WireLoad>,
    /// `default_wire_load`: the name of the model that applies when nothing selects one.
    pub default: Option<String>,
    /// `default_wire_load_mode`, as written.
    pub default_mode: Option<String>,
    /// `pulling_resistance_unit` in ohm: our reading of the unit of the `resistance` of a
    /// model, since the reference gives that attribute no unit. `None` when the library gives
    /// none (the reference states no default).
    pub resistance_unit_ohm: Option<f64>,
    /// The `wire_load_selection` groups, in file order.
    pub selections: Vec<WireLoadSelection>,
}

impl WireLoads {
    /// The model named `name`: the first of that name.
    #[must_use]
    pub fn model(&self, name: &str) -> Option<&WireLoad> {
        self.models.iter().find(|m| m.name == name)
    }

    /// The model `default_wire_load` names, or `None` when there is no default or no model of
    /// that name.
    #[must_use]
    pub fn default_model(&self) -> Option<&WireLoad> {
        self.model(self.default.as_deref()?)
    }
}

/// One `wire_load` group. Lengths are in the distance unit of the file, which the library does
/// not convert; a value the group does not give is `None`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct WireLoad {
    /// The model name.
    pub name: String,
    /// `area`: the area per unit length of wire, as written.
    pub area: Option<f64>,
    /// `capacitance`: the capacitance in fF per unit length of wire.
    pub capacitance_ff: Option<f64>,
    /// `resistance`: the resistance per unit length of wire, as written, in
    /// [`WireLoads::resistance_unit_ohm`].
    pub resistance: Option<f64>,
    /// `slope`: the length added per fanout beyond the last `fanout_length`.
    pub slope: Option<f64>,
    /// The `(fanout, length)` pairs, with strictly increasing fanouts. The lengths are as
    /// published and need not increase.
    pub fanout_length: Vec<(u32, f64)>,
}

/// A `wire_load_selection` group.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct WireLoadSelection {
    /// The group name.
    pub name: String,
    /// The `wire_load_from_area (min, max, model)` entries, in file order.
    pub ranges: Vec<WireLoadRange>,
}

/// One `wire_load_from_area (min, max, model)` entry.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct WireLoadRange {
    /// The lower bound of the area.
    pub min: f64,
    /// The upper bound of the area, not below `min`.
    pub max: f64,
    /// The name of the model.
    pub model: String,
}

/// The default design-rule limits of a library: `default_max_transition` (ps),
/// `default_max_capacitance` (fF), `default_max_fanout` and `default_fanout_load`. A value the
/// library does not give is `None`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
pub struct DesignRules {
    /// `default_max_transition` in ps.
    pub max_transition_ps: Option<f64>,
    /// `default_max_capacitance` in fF.
    pub max_cap_ff: Option<f64>,
    /// `default_max_fanout`.
    pub max_fanout: Option<f64>,
    /// `default_fanout_load`: the fanout load of an input pin without `fanout_load`.
    pub fanout_load: Option<f64>,
}

/// The Liberty thresholds of a library, in percent of the supply swing, and the slew derate.
///
/// Each field holds the value the library gives, or the default that the Liberty Reference
/// Manual R-2020.09 publishes: 50 for the input and output thresholds (pp26 to 27, 29), 20 and
/// 80 for the lower and upper slew thresholds (pp31, 32) and 1.0 for the derate (pp30 to 31).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq)]
pub struct Thresholds {
    /// `input_threshold_pct_rise`.
    pub input_rise_pct: f64,
    /// `input_threshold_pct_fall`.
    pub input_fall_pct: f64,
    /// `output_threshold_pct_rise`.
    pub output_rise_pct: f64,
    /// `output_threshold_pct_fall`.
    pub output_fall_pct: f64,
    /// `slew_lower_threshold_pct_rise`.
    pub slew_lower_rise_pct: f64,
    /// `slew_lower_threshold_pct_fall`.
    pub slew_lower_fall_pct: f64,
    /// `slew_upper_threshold_pct_rise`.
    pub slew_upper_rise_pct: f64,
    /// `slew_upper_threshold_pct_fall`.
    pub slew_upper_fall_pct: f64,
    /// `slew_derate_from_library`.
    pub slew_derate: f64,
}

impl Default for Thresholds {
    /// The defaults of the Liberty Reference Manual R-2020.09 (pp26 to 32).
    fn default() -> Self {
        Self {
            input_rise_pct: 50.0,
            input_fall_pct: 50.0,
            output_rise_pct: 50.0,
            output_fall_pct: 50.0,
            slew_lower_rise_pct: 20.0,
            slew_lower_fall_pct: 20.0,
            slew_upper_rise_pct: 80.0,
            slew_upper_fall_pct: 80.0,
            slew_derate: 1.0,
        }
    }
}

/// The pin-level thresholds a pin sets. Each set value overrides that attribute of the library
/// only; the others come from [`Thresholds`]. The Liberty Reference Manual lists these six
/// attributes at the pin level (pp253, 276 to 278).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
pub struct PinThresholds {
    /// `input_threshold_pct_rise` of the pin.
    pub input_rise_pct: Option<f64>,
    /// `input_threshold_pct_fall` of the pin.
    pub input_fall_pct: Option<f64>,
    /// `slew_lower_threshold_pct_rise` of the pin.
    pub slew_lower_rise_pct: Option<f64>,
    /// `slew_lower_threshold_pct_fall` of the pin.
    pub slew_lower_fall_pct: Option<f64>,
    /// `slew_upper_threshold_pct_rise` of the pin.
    pub slew_upper_rise_pct: Option<f64>,
    /// `slew_upper_threshold_pct_fall` of the pin.
    pub slew_upper_fall_pct: Option<f64>,
    /// `output_threshold_pct_rise` of the Liberty file of the cell, when it differs from the
    /// library value (a pin has no such attribute of its own).
    pub output_rise_pct: Option<f64>,
    /// `output_threshold_pct_fall` of the Liberty file of the cell, when it differs.
    pub output_fall_pct: Option<f64>,
    /// `slew_derate_from_library` of the Liberty file of the cell, when it differs.
    pub slew_derate: Option<f64>,
}

/// The time and capacitance units of a Liberty source (`time_unit`, `capacitive_load_unit`),
/// in the units of the library: ps and fF.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq)]
pub struct SourceUnits {
    /// One Liberty time unit in ps.
    pub time_ps: f64,
    /// One Liberty capacitance unit in fF.
    pub cap_ff: f64,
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
    /// The library has no delay data and its cells have no arc (built from LEF alone).
    None,
}

/// The reference slew of a library: the input slew the delay fits are scaled by.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct RefSlew {
    /// The reference slew in ps.
    pub ps: f64,
    /// How the reference slew was found.
    pub source: RefSlewSource,
}

/// How a reference slew was found.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub enum RefSlewSource {
    /// The fixed point of the smallest inverter driving 4 times its input capacitance.
    Fo4Inverter {
        /// The name of that inverter.
        master: String,
    },
    /// The median input-slew axis value over all delay tables (library without an inverter).
    MedianSlewRow,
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
    /// `MASK maskNum`: the number of masks of the layer, at least 2. `None` for a layer
    /// without the statement, which has one mask.
    pub masks: Option<u32>,
}

impl Layer {
    /// The number of masks of the layer: the largest mask number a shape on it may have.
    #[must_use]
    pub fn mask_count(&self) -> u32 {
        self.masks.unwrap_or(1)
    }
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
    /// Wires run at 45 degrees.
    Diag45,
    /// Wires run at 135 degrees.
    Diag135,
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

/// A special purpose of a cell, from its Liberty attributes (Liberty Reference Manual R-2020.09:
/// `is_isolation_cell` p113, `is_clock_isolation_cell` p113, `is_level_shifter` and
/// `level_shifter_type` p114-115, `always_on` p100, `retention_cell` p118, `switch_cell_type`
/// p120, `pg_type` p210).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum SpecialRole {
    /// `is_isolation_cell : true`.
    Isolation,
    /// `is_clock_isolation_cell : true`.
    ClockIsolation,
    /// `is_level_shifter : true`, with the `level_shifter_type` as written, if given.
    LevelShifter(Option<String>),
    /// The cell has `always_on : true`.
    AlwaysOn,
    /// The cell has a `retention_cell` attribute, with its style text as written.
    Retention(Option<String>),
    /// The cell has a `switch_cell_type`, as written.
    Switch(String),
    /// A `pg_pin` with `pg_type` `backup_power`, `backup_ground`, `internal_power` or
    /// `internal_ground`: the cell has a supply other than the primary one.
    BackupSupply,
}

/// The layout structure of a master (LEF `FOREIGN`, LEF/DEF 6.0 p23, Macro).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
pub struct Foreign {
    /// The structure name.
    pub name: String,
    /// The offset of the macro origin (its lower left corner when it is north) from the foreign
    /// origin, in DBU.
    pub offset: Point,
    /// The orientation of the foreign cell when the macro is north.
    pub orient: Orient,
}

/// Where the geometry of a master sits: the LEF `ORIGIN` and the `FOREIGN` structure. The
/// shapes of the master carry the origin already (LEF/DEF 6.0 p23: the macro is shifted by the
/// `ORIGIN` values before it is aligned with the DEF placement point).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq, Eq)]
pub struct MasterFrame {
    /// The `ORIGIN` in DBU. The shapes of the master carry it; the box of the master runs from
    /// (0, 0) to its size.
    pub origin: Point,
    /// The first `FOREIGN` statement, if the macro has one.
    pub foreign: Option<Foreign>,
}

/// A cell master: one library cell with its geometry, pins and timing.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "independent facts of the cell"
)]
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
    /// The special purposes the Liberty cell declares, in the order of [`SpecialRole`]. A cell
    /// with any is not a general-purpose gate or flop and synthesis does not choose it.
    pub special: Vec<SpecialRole>,
    /// Whether the cell has a Liberty cell. `false` for cells made from LEF alone.
    pub has_liberty: bool,
    /// The Liberty `cell_footprint` string, if given.
    pub liberty_footprint: Option<String>,
    /// The Vt class the build input declares for the Liberty file the cell comes from (the
    /// label of `lib.build` `vt_classes`), if declared. The label is a name and says nothing
    /// about speed or leakage; consumers order classes by the data of the cells.
    pub vt_class: Option<String>,
    /// Whether the cell is an abstract, estimated view (a generated macro whose area and timing
    /// come from a fitted model, not from characterisation). Set from the LEF macro property
    /// `sc_abstract`; reports mark such cells.
    pub estimated: bool,
    /// The bus ports of the cell, from the Liberty `bus` groups, so that a netlist can connect
    /// a whole bus. Empty for a cell made from LEF alone.
    pub buses: Vec<MasterBus>,
    /// Pins, sorted by name. A pin index is a `u16` position in this list.
    pub pins: Vec<MasterPin>,
    /// Obstruction shapes, with the cell origin applied.
    pub obstructions: Vec<Shape>,
    /// Sequential behaviour. `None` for combinational and physical cells.
    pub seq: Option<Sequential>,
    /// Timing arcs between pins.
    pub arcs: Vec<TimingArc>,
    /// The family this cell belongs to. `None` if it has no logic function family.
    pub family: Option<FamilyId>,
    /// The footprint class of this cell.
    pub footprint: FootprintId,
    /// The LEF subclass and the Liberty pad flags. `None` for a cell with neither.
    pub io: Option<super::io::MasterIo>,
    /// The `ORIGIN` and the `FOREIGN` structure of the macro.
    pub frame: MasterFrame,
    /// The leakage of the cell in nW (`cell_leakage_power`, or the `default_cell_leakage_power`
    /// of the library when the cell gives none or a negative value), which holds for the states
    /// no entry of `leakage_states` covers. `None` when neither is given: not zero.
    pub leakage_nw: Option<f64>,
    /// The state-dependent leakage (`leakage_power` groups): the condition (`when`) as a
    /// function of the pins of the cell, the value in nW while it holds, and the supply pin it
    /// is drawn from. In file order; the conditions need not cover every state. Empty when the
    /// cell has none.
    pub leakage_states: Vec<LeakageState>,
    /// The low-power data of the cell that the pins do not carry.
    pub low_power: MasterLowPower,
    /// `FIXEDMASK` of the LEF macro: no mask shifting. [`Library::fixed_mask`] holds for every
    /// macro too.
    pub fixed_mask: bool,
    /// The layers of the `LEF58_LAYERMASKSHIFT` property of the macro, ascending: a mask may
    /// be shifted on them, also with `FIXEDMASK`.
    pub mask_shift: Vec<LayerId>,
}

/// The low-power data of a cell master (Liberty Reference Manual R-2020.09 and User Guide
/// Volume 1, R-2020.09). The role list of the cell is [`Master::special`]; the data of its pins
/// is in [`MasterPin::supply`], [`MasterPin::related`], [`MasterPin::power_down`] and
/// [`MasterPin::low_power`].
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq)]
pub struct MasterLowPower {
    /// `input_voltage_range (low, high)` of the cell in volts (UG1 p410). A pin that gives its
    /// own range overrides it for that pin (RM p122).
    pub input_range_v: Option<(f64, f64)>,
    /// `output_voltage_range (low, high)` of the cell in volts.
    pub output_range_v: Option<(f64, f64)>,
    /// The `retention_condition` group (RM p215).
    pub retention_condition: Option<RetentionCondition>,
    /// `power_cell_type`, as written (RM p117).
    pub power_cell_type: Option<String>,
    /// `power_gating_cell`, as written (RM p117).
    pub power_gating_cell: Option<String>,
    /// `is_macro_cell` (RM p114): `None` when the cell does not say.
    pub is_macro: Option<bool>,
    /// `is_decap_cell` (UG1 p112).
    pub is_decap: Option<bool>,
    /// `is_tap_cell` (UG1 p112).
    pub is_tap: Option<bool>,
    /// `antenna_diode_type` of the cell, as written (RM p101).
    pub antenna_diode_type: Option<String>,
}

/// The `retention_condition` group of a cell (RM p215): the conditions, as functions of the pins
/// of the master (supply pins included).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq)]
pub struct RetentionCondition {
    /// `power_down_function`.
    pub power_down_function: Option<Function>,
    /// `required_condition`.
    pub required_condition: Option<Function>,
}

/// The type of a supply pin (`pg_type`, Liberty Reference Manual R-2020.09, p210).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum PgType {
    /// `primary_power`.
    PrimaryPower,
    /// `primary_ground`.
    PrimaryGround,
    /// `backup_power`.
    BackupPower,
    /// `backup_ground`.
    BackupGround,
    /// `internal_power`.
    InternalPower,
    /// `internal_ground`.
    InternalGround,
    /// `nwell`.
    Nwell,
    /// `pwell`.
    Pwell,
    /// `deepnwell`.
    Deepnwell,
    /// `deeppwell`.
    Deeppwell,
}

impl PgType {
    /// The type of a Liberty `pg_type` value, `None` for a value the reference does not list.
    #[must_use]
    pub fn from_liberty(v: &str) -> Option<Self> {
        Some(match v {
            "primary_power" => Self::PrimaryPower,
            "primary_ground" => Self::PrimaryGround,
            "backup_power" => Self::BackupPower,
            "backup_ground" => Self::BackupGround,
            "internal_power" => Self::InternalPower,
            "internal_ground" => Self::InternalGround,
            "nwell" => Self::Nwell,
            "pwell" => Self::Pwell,
            "deepnwell" => Self::Deepnwell,
            "deeppwell" => Self::Deeppwell,
            _ => return None,
        })
    }

    /// The Liberty value.
    #[must_use]
    pub fn liberty(self) -> &'static str {
        match self {
            Self::PrimaryPower => "primary_power",
            Self::PrimaryGround => "primary_ground",
            Self::BackupPower => "backup_power",
            Self::BackupGround => "backup_ground",
            Self::InternalPower => "internal_power",
            Self::InternalGround => "internal_ground",
            Self::Nwell => "nwell",
            Self::Pwell => "pwell",
            Self::Deepnwell => "deepnwell",
            Self::Deeppwell => "deeppwell",
        }
    }

    /// A power supply (`primary_power`, `backup_power` or `internal_power`).
    #[must_use]
    pub fn is_power(self) -> bool {
        matches!(
            self,
            Self::PrimaryPower | Self::BackupPower | Self::InternalPower
        )
    }

    /// A ground supply (`primary_ground`, `backup_ground` or `internal_ground`).
    #[must_use]
    pub fn is_ground(self) -> bool {
        matches!(
            self,
            Self::PrimaryGround | Self::BackupGround | Self::InternalGround
        )
    }

    /// A well (`nwell`, `pwell`, `deepnwell` or `deeppwell`): a bias pin.
    #[must_use]
    pub fn is_bias(self) -> bool {
        matches!(
            self,
            Self::Nwell | Self::Pwell | Self::Deepnwell | Self::Deeppwell
        )
    }
}

/// A Liberty `pg_pin` of a cell, on the master pin of the same name (which the LEF `POWER` or
/// `GROUND` pin provides). Every supply pin of every cell has one, not only those of I/O cells.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct PinSupply {
    /// `pg_type`.
    pub pg_type: PgType,
    /// `voltage_name`: the supply name that `voltage_map` gives a voltage.
    pub voltage_name: Option<String>,
    /// The voltage of `voltage_name` in volts, from the `voltage_map` of the same Liberty file.
    pub volts: Option<f64>,
    /// `pg_function` of a virtual or derived supply pin, over the pins of the master (UG1 p469).
    pub pg_function: Option<Function>,
    /// `switch_function`, over the pins of the master (UG1 p469).
    pub switch_function: Option<Function>,
    /// `related_bias_pin`: the well pin that biases this supply pin, as a pin index of the
    /// master (RM p209).
    pub related_bias: Option<u16>,
    /// `std_cell_main_rail` (UG1 p416).
    pub std_cell_main_rail: bool,
    /// `direction` of the supply pin, if given: `Internal` for a pin that is not visible at the
    /// boundary of the cell (UG1 p473).
    pub direction: Option<PinDirection>,
    /// `permit_power_down` (UG1 p441).
    pub permit_power_down: Option<bool>,
}

/// The supply pins a pin names (`related_power_pin`, `related_ground_pin`, `related_bias_pin`),
/// as pin indices of the master. Each names a pin of the master with the matching `pg_type`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RelatedPins {
    /// `related_power_pin`.
    pub power: Option<u16>,
    /// `related_ground_pin`.
    pub ground: Option<u16>,
    /// `related_bias_pin`.
    pub bias: Option<u16>,
}

/// The role of a pin of an isolation, level shifter, retention or power gating cell.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
pub enum PinRole {
    /// `isolation_cell_enable_pin : true` (RM p259).
    IsolationEnable,
    /// `isolation_cell_data_pin : true`.
    IsolationData,
    /// `level_shifter_enable_pin : true` (RM p260).
    LevelShifterEnable,
    /// `level_shifter_data_pin : true`.
    LevelShifterData,
    /// `retention_pin (class, disable_value)` (RM p282), as written.
    Retention {
        /// `restore`, `save` or `save_restore`.
        class: String,
        /// The value of the pin in normal mode.
        disable_value: String,
    },
    /// `power_gating_pin (class, default_level)` (RM p281), as written.
    PowerGating {
        /// The pin class.
        class: String,
        /// The default level.
        default_level: String,
    },
}

/// The low-power data of a signal pin.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq)]
pub struct PinLowPower {
    /// The role of the pin, if it has one.
    pub role: Option<PinRole>,
    /// `always_on` of the pin (RM p230).
    pub always_on: bool,
    /// `input_voltage_range (low, high)` of the pin in volts (UG1 p410).
    pub input_range_v: Option<(f64, f64)>,
    /// `output_voltage_range (low, high)` of the pin in volts.
    pub output_range_v: Option<(f64, f64)>,
    /// `input_signal_level`: the supply name, as written (RM p252).
    pub input_signal_level: Option<String>,
    /// `output_signal_level`: the supply name, as written (RM p266).
    pub output_signal_level: Option<String>,
    /// `isolation_enable_condition`, over the pins of the master (RM p260).
    pub isolation_enable_condition: Option<Function>,
    /// `save_action`, as written (`L`, `H`, `R` or `F`; RM p273).
    pub save: Option<String>,
    /// `restore_action`, as written (RM p270).
    pub restore: Option<String>,
    /// `pg_function` of a pin, over the pins of the master (RM p266).
    pub pg_function: Option<Function>,
    /// `switch_function` of a pin, over the pins of the master (RM p279).
    pub switch_function: Option<Function>,
    /// `std_cell_main_rail` of the pin (RM p278).
    pub std_cell_main_rail: bool,
    /// `antenna_diode_type` of the pin, as written (RM p231).
    pub antenna_diode_type: Option<String>,
    /// `permit_power_down` (RM p209).
    pub permit_power_down: Option<bool>,
    /// `alive_during_power_up` (RM p230).
    pub alive_during_power_up: Option<bool>,
    /// `alive_during_partial_power_down` (RM p229).
    pub alive_during_partial_power_down: Option<bool>,
}

/// One `leakage_power` group of a cell.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct LeakageState {
    /// The state condition (`when`) as a function of the pins of the cell. A group without
    /// `when` is the constant true function.
    pub when: Function,
    /// The leakage in nW while the condition holds.
    pub value_nw: f64,
    /// The supply pin the leakage is drawn from (`related_pg_pin`), as a pin index of the
    /// master. `None` when the group names none.
    pub pg_pin: Option<u16>,
}

/// A bus port of a cell: the order of its bits as the Liberty `type` group declares it.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct MasterBus {
    /// The bus name, such as `din0`.
    pub name: String,
    /// The pin indices of the members from the most significant bit (`bit_from`, Liberty
    /// Reference Manual R-2020.09 p91) to the least significant (`bit_to`).
    pub pins: Vec<u16>,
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
    /// A cell that ties a net to logic one.
    CoreTieHigh,
    /// A cell that ties a net to logic zero.
    CoreTieLow,
    /// A feed-through cell.
    CoreFeedthru,
    /// A cover macro.
    Cover,
    /// A ring macro.
    Ring,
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
    /// For a pin with the LEF property `MUSTJOINALLPORTS` and two ports or more: the end of
    /// each port in [`MasterPin::shapes`], which then lists the shapes port by port. Every
    /// port is connected on its own. Empty for every other pin: its shapes are one pin that is
    /// connected inside the cell. A port can have no shape.
    pub must_join_ports: Vec<u32>,
    /// The LEF property `VIAINPINONLY`: the pin is reached by a via with a cut inside its
    /// shapes only; a planar connection to it is not allowed.
    pub via_in_pin_only: bool,
    /// The thresholds this pin sets, which override those of the library.
    pub thresholds: PinThresholds,
    /// Largest allowed fanout (`max_fanout`), if given.
    pub max_fanout: Option<f64>,
    /// The fanout load an input pin counts for (`fanout_load`), if given.
    pub fanout_load: Option<f64>,
    /// The Liberty pad data. `Some` only for a pin of a cell with [`super::io::MasterIo`].
    pub pad: Option<super::io::PinPad>,
    /// The antenna data of the LEF pin (areas in square microns, layers by ID).
    pub antenna: super::rules::PinAntenna,
    /// The internal power groups of the pin (`internal_power`), one entry per group, in file
    /// order. Empty when the pin has none.
    pub internal: Vec<InternalPowerArc>,
    /// The Liberty `pg_pin` data of a supply pin. `None` for a pin that is no Liberty `pg_pin`.
    pub supply: Option<PinSupply>,
    /// The supply pins this pin names (`related_power_pin`, `related_ground_pin`,
    /// `related_bias_pin`).
    pub related: RelatedPins,
    /// `power_down_function`: when the pin is off because a supply is off, as a function of the
    /// pins of the master, supply pins included (RM p267).
    pub power_down: Option<Function>,
    /// The low-power roles and levels of the pin.
    pub low_power: PinLowPower,
    /// The `min_pulse_width` and `minimum_period` groups of the pin.
    pub pulse: PinPulse,
}

impl MasterPin {
    /// The shapes that are connected inside the cell, one group each: the ports of a pin that
    /// must be joined, else all shapes.
    pub fn ports(&self) -> impl Iterator<Item = &[Shape]> {
        let ends = &self.must_join_ports;
        (0..ends.len().max(1)).map(move |k| {
            if ends.is_empty() {
                return self.shapes.as_slice();
            }
            let start = if k == 0 { 0 } else { ends[k - 1] as usize };
            &self.shapes[start..ends[k] as usize]
        })
    }
}

/// One `internal_power` group of a pin: the energy per transition of the pin, as tables over
/// the input slew and the output load.
///
/// The energy is in fJ, converted from the library units (capacitance unit, with its
/// multiplier, times the voltage unit squared). A `power` table (one table for both edges) is
/// stored as the same table in `rise` and in `fall`. Tables have one or two axes; a table with
/// three axes is not compiled. A group with several related pins is one entry with one table.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct InternalPowerArc {
    /// The related pins (`related_pin`), in file order, as pin indices of the master. Empty when
    /// the group has none: the power of a pin that is not tied to one input, or of an input pin.
    pub related: Vec<u16>,
    /// The state condition (`when`) as a function of the pins of the cell, if given.
    pub when: Option<Function>,
    /// The supply pin the power is drawn from (`related_pg_pin`), as a pin index of the master.
    /// `None` when the group names none.
    pub pg_pin: Option<u16>,
    /// The energy of a rising transition of the pin in fJ (`rise_power`, or `power`).
    pub rise: Option<Table>,
    /// The energy of a falling transition of the pin in fJ (`fall_power`, or `power`).
    pub fall: Option<Table>,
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
    /// An analog signal.
    Analog,
}

/// A rectangle on a layer.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    /// The layer of the rectangle.
    pub layer: LayerId,
    /// The rectangle in DBU, with the cell origin applied.
    pub rect: Rect,
    /// The mask of the shape (`MASK maskNum`), from 1 to the mask count of the layer. `None`
    /// when the source gives no mask: the shape has none, which is not mask 1.
    pub mask: Option<u32>,
}

impl Shape {
    /// A rectangle without a mask.
    #[must_use]
    pub const fn unmasked(layer: LayerId, rect: Rect) -> Self {
        Self {
            layer,
            rect,
            mask: None,
        }
    }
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

impl Aig {
    /// Folds the graph into one value of type `T`: `leaf(cx, k, v)` for variable `k` (named
    /// `v`), `and` and `not` for the nodes, `zero` for node 0. `cx` is the state the three
    /// closures share. A literal reads its node, negated by `not` when odd. `None` when
    /// `leaf` gives `None` or a literal (an input or the output) names a node that does not
    /// exist yet: the policy of `check_aig`, which refuses such a graph on load.
    pub fn fold<C, T: Clone>(
        &self,
        cx: &mut C,
        zero: T,
        leaf: impl Fn(&mut C, usize, FnVar) -> Option<T>,
        and: impl Fn(&mut C, &T, &T) -> T,
        not: impl Fn(&mut C, &T) -> T,
    ) -> Option<T> {
        let mut node: Vec<T> = Vec::with_capacity(1 + self.vars.len() + self.ands.len());
        node.push(zero);
        for (k, v) in self.vars.iter().enumerate() {
            node.push(leaf(cx, k, *v)?);
        }
        let lit = |cx: &mut C, node: &[T], l: u32| -> Option<T> {
            let v = node.get((l >> 1) as usize)?;
            Some(if l & 1 == 1 { not(cx, v) } else { v.clone() })
        };
        for [x, y] in &self.ands {
            let (x, y) = (lit(cx, &node, *x)?, lit(cx, &node, *y)?);
            let v = and(cx, &x, &y);
            node.push(v);
        }
        lit(cx, &node, self.output)
    }
}

/// The table `bits` over `n` variables with variable `at` fixed at `value`: a table over the
/// other `n - 1` variables, in the same order. The table has at most six variables, so
/// `1 <= n <= 6` and `at < n`.
#[must_use]
pub fn cofactor_bits(bits: u64, n: usize, at: usize, value: bool) -> u64 {
    debug_assert!((1..=6).contains(&n) && at < n, "n = {n}, at = {at}");
    let mut out = 0u64;
    for row in 0..(1usize << (n - 1)) {
        let low = row & ((1 << at) - 1);
        let high = (row >> at) << (at + 1);
        let source = high | (usize::from(value) << at) | low;
        out |= ((bits >> source) & 1) << row;
    }
    out
}

/// The most variables of a truth table that [`Function::table_words`] builds.
pub const MAX_TABLE_VARS: usize = 16;

impl Function {
    /// The variables of the function: of the table, or of the graph in node order.
    #[must_use]
    pub fn vars(&self) -> &[FnVar] {
        match self {
            Function::TruthTable { vars, .. } => vars,
            Function::Aig(a) => &a.vars,
        }
    }

    /// The value of the function when each variable `v` has the value `var(v)`. A table row
    /// beyond the 64 bits of `bits` and a graph literal that names a node the graph does not
    /// have read 0.
    #[must_use]
    pub fn eval(&self, var: &dyn Fn(FnVar) -> bool) -> bool {
        self.eval_partial(&|v| Some(var(v))).unwrap_or(false)
    }

    /// The value of the function when `env` gives the value of each variable, or `None` when
    /// `env` has none for a variable the function names, or a graph literal names a node the
    /// graph does not have. A table row beyond the 64 bits of `bits` reads 0.
    #[must_use]
    pub fn eval_partial(&self, env: &dyn Fn(FnVar) -> Option<bool>) -> Option<bool> {
        match self {
            Function::TruthTable { vars, bits } => {
                let mut row = 0u32;
                for (i, v) in vars.iter().enumerate() {
                    row |= u32::from(env(*v)?) << i.min(31);
                }
                Some(bits.checked_shr(row).is_some_and(|b| b & 1 == 1))
            }
            Function::Aig(a) => a.fold(
                &mut (),
                false,
                |(), _, v| env(v),
                |(), x, y| *x && *y,
                |(), x| !*x,
            ),
        }
    }

    /// The truth table over the variables of the function (variable `i` is bit `i` of the row,
    /// the output of row `r` is bit `r`), `None` for more than 6 variables or a bad graph
    /// literal. The bits beyond the rows are 0.
    #[must_use]
    pub fn truth_table(&self) -> Option<u64> {
        if self.vars().len() > 6 {
            return None;
        }
        self.table_words(self.vars())?.first().copied()
    }

    /// The truth table over the variable order `order`: row `r` has `order[k]` equal to bit `k`
    /// of `r`, and the output of row `r` is bit `r % 64` of word `r / 64`. The rows beyond
    /// `2^order.len()` are 0. `None` for more than [`MAX_TABLE_VARS`] variables in `order`, a
    /// variable of the function that is not in `order`, or a bad graph literal.
    #[must_use]
    pub fn table_words(&self, order: &[FnVar]) -> Option<Vec<u64>> {
        if order.len() > MAX_TABLE_VARS {
            return None;
        }
        let n = order.len();
        let rows = 1usize << n;
        let position = |v: &FnVar| order.iter().position(|x| x == v);
        let mut words = match self {
            Function::TruthTable { vars, bits } => {
                let pos: Vec<usize> = vars.iter().map(position).collect::<Option<_>>()?;
                let mut res = vec![0u64; rows.div_ceil(64)];
                for r in 0..rows {
                    let idx = pos
                        .iter()
                        .enumerate()
                        .fold(0usize, |acc, (j, &p)| acc | (((r >> p) & 1) << j));
                    if idx < 64 && (bits >> idx) & 1 == 1 {
                        res[r / 64] |= 1u64 << (r % 64);
                    }
                }
                res
            }
            Function::Aig(a) => {
                let nw = rows.div_ceil(64);
                let pos: Vec<usize> = a.vars.iter().map(position).collect::<Option<_>>()?;
                let var = |k: usize| -> Vec<u64> {
                    (0..nw)
                        .map(|w| match craft_core::tt::ONES.get(pos[k]) {
                            Some(m) => *m,
                            None if (w >> (pos[k] - 6)) & 1 == 1 => u64::MAX,
                            None => 0,
                        })
                        .collect()
                };
                let zip = |x: &[u64], y: &[u64], f: fn(u64, u64) -> u64| -> Vec<u64> {
                    x.iter().zip(y).map(|(a, b)| f(*a, *b)).collect()
                };
                a.fold(
                    &mut (),
                    vec![0; nw],
                    |(), k, _| Some(var(k)),
                    |(), x, y| zip(x, y, |p, q| p & q),
                    |(), x| x.iter().map(|w| !w).collect(),
                )?
            }
        };
        if n < 6 {
            words[0] &= (1u64 << rows) - 1;
        }
        Some(words)
    }

    /// Whether an output function shows the state of its cell: `Some(false)` for the first
    /// state variable, `Some(true)` for its complement. The second state variable is the
    /// complement of the first (`ff (IQ, IQN)`). `None` for a function that reads a pin or a
    /// later state variable, or that is neither.
    #[must_use]
    pub fn state_inversion(&self) -> Option<bool> {
        if self
            .vars()
            .iter()
            .any(|v| !matches!(v, FnVar::State(0 | 1)))
        {
            return None;
        }
        let at = |s: bool| self.eval(&|v| if v == FnVar::State(0) { s } else { !s });
        match (at(false), at(true)) {
            (false, true) => Some(false),
            (true, false) => Some(true),
            _ => None,
        }
    }
}

/// Sequential behaviour of a cell.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Sequential {
    /// Flop or latch.
    pub kind: SeqKind,
    /// The clock (flop) or enable (latch) condition. `None` only for a clock gate without an
    /// `ff` or `latch` group.
    pub clocked_on: Option<Function>,
    /// The value stored on the next active edge. `None` only for a clock gate without an `ff` or
    /// `latch` group.
    pub next_state: Option<Function>,
    /// Asynchronous clear condition, if any.
    pub clear: Option<Function>,
    /// Asynchronous preset condition, if any.
    pub preset: Option<Function>,
    /// The `clocked_on_also` condition of an `ff` (the slave clock of a two-stage flip-flop)
    /// or the `enable_also` condition of a latch (its second enable), if any. A cell that has
    /// it has two clock or enable conditions.
    pub clocked_on_also: Option<Function>,
    /// The `clear_preset_var1` value of an `ff` or `latch`: the value of the first state variable
    /// (`IQ`) while `clear` and `preset` are both active. `None` when the group gives none.
    pub clear_preset_var1: Option<ClearPresetValue>,
    /// The `clear_preset_var2` value: the same for the second state variable (`IQN`).
    pub clear_preset_var2: Option<ClearPresetValue>,
    /// The clock-gating description. `Some` exactly when `kind` is [`SeqKind::ClockGate`].
    pub clock_gate: Option<ClockGate>,
    /// The scan roles of a scan flop. `None` for a flop that is not a scan flop, and always for
    /// a latch or a clock gate.
    pub scan: Option<ScanRoles>,
}

/// The scan roles of a scan flop: the pins that shift a chain and the next state the flop has
/// when it does not shift. The pin indices are indices into the master's pins.
///
/// The flop shifts when the scan enable pin has its active level: it then stores the scan in
/// pin, or its complement when the flop is `inverted`. `functional_next_state` is the next
/// state at the other level of scan enable, so the flop as a plain flop is found by it.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct ScanRoles {
    /// Index of the scan in pin.
    pub scan_in: u16,
    /// Index of the scan enable pin.
    pub scan_enable: u16,
    /// The scan enable pin is active at 1 (false: active at 0).
    pub enable_active_high: bool,
    /// Index of the scan out pin: the output that shows the state (or its complement).
    pub scan_out: u16,
    /// The scan out pin shows the complement of the scan in value: a chain through it flips
    /// the value at this flop.
    pub inverted: bool,
    /// The next state with scan enable inactive: the function of the flop as a plain flop.
    pub functional_next_state: Function,
    /// Where the roles come from.
    pub source: ScanSource,
}

/// Where the [`ScanRoles`] of a flop come from.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScanSource {
    /// The `test_cell` group and the `signal_type` of the pins of the Liberty cell.
    TestCell,
    /// Found by simulating the next state of the flop: no `test_cell` group in the cell.
    Function,
}

/// The value of a state variable while `clear` and `preset` are both active: the Liberty
/// `clear_preset_var1` and `clear_preset_var2` (Liberty RM R-2020.09 p158, Table 10 for an `ff`
/// group; p184, Table 14 for a `latch` group).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClearPresetValue {
    /// `L`: the variable is 0.
    Low,
    /// `H`: the variable is 1.
    High,
    /// `N`: the variable keeps its value.
    NoChange,
    /// `T`: the variable toggles.
    Toggle,
    /// `X`: the variable is unknown.
    Unknown,
}

/// An integrated clock-gating cell: the `clock_gating_integrated_cell` value and the pin roles
/// (Liberty RM R-2020.09 p103 to p105 and p234 to p235).
///
/// The pin indices name the pins that carry the role attributes. The test and observability pins
/// are the tagged pins even when the value string does not announce them.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClockGate {
    /// Latch-based gating logic (`latch_*`); false for latch-free logic (`none_*`).
    pub latch_based: bool,
    /// The clock edge of the registers the cell suits (`posedge` or `negedge`).
    pub edge: GateEdge,
    /// Where the test control logic is.
    pub test: GateTest,
    /// The cell has observability logic (`obs`).
    pub observability: bool,
    /// Index of the `clock_gate_clock_pin` pin.
    pub clock: u16,
    /// Index of the `clock_gate_enable_pin` pin.
    pub enable: u16,
    /// Index of the `clock_gate_out_pin` pin.
    pub out: u16,
    /// Index of the `clock_gate_test_pin` pin, if any.
    pub test_pin: Option<u16>,
    /// Index of the `clock_gate_obs_pin` pin, if any.
    pub obs_pin: Option<u16>,
}

/// The clock edge a clock-gating cell suits.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GateEdge {
    /// `posedge`: rising-edge-triggered registers.
    Rising,
    /// `negedge`: falling-edge-triggered registers.
    Falling,
}

/// Where the test control logic of a clock-gating cell is.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GateTest {
    /// No test control logic.
    Absent,
    /// `precontrol`: before the latch.
    BeforeLatch,
    /// `postcontrol`: after the latch.
    AfterLatch,
    /// `control`: test control logic in a latch-free cell.
    Control,
}

/// The kind of sequential cell.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeqKind {
    /// Edge-triggered.
    Flop,
    /// Level-sensitive.
    Latch,
    /// Integrated clock gate.
    ClockGate,
}

/// A timing arc between two pins of a master.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct TimingArc {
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
    /// The table delay model. Arcs with equal tables may share one record (see
    /// [`ArcInterner`](super::intern::ArcInterner)); the `.sclib` bytes are the same either way.
    pub tables: Arc<Nldm>,
    /// The fitted delay model, if the arc has one. Shared like `tables`.
    pub fit: Option<Arc<FittedDelay>>,
    /// The Standard Delay Format conditions and edges of the Liberty timing group, as written.
    /// `None` when the group gives none of `sdf_cond`, `sdf_cond_start`, `sdf_cond_end` and
    /// `sdf_edges`. Every arc of a group with several related pins has the same value.
    pub sdf: Option<SdfCond>,
}

/// The SDF attributes of a Liberty timing group (Reference Manual R-2020.09, p320, p327 and
/// p328). The conditions are in the syntax of the Standard Delay Format and are kept as written;
/// the `when` condition of the arc is the Liberty Boolean expression and is a separate field of
/// the arc.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq, Eq)]
pub struct SdfCond {
    /// `sdf_cond`: the condition of the arc.
    pub cond: Option<String>,
    /// `sdf_cond_start`: the condition of the start event of a timing check.
    pub cond_start: Option<String>,
    /// `sdf_cond_end`: the condition of the end event of a timing check.
    pub cond_end: Option<String>,
    /// `sdf_edges`: the events of a timing check that carry an edge. `None` when the group does
    /// not give it; the published default is `noedge`.
    pub edges: Option<SdfEdges>,
}

/// The values of `sdf_edges` (Reference Manual R-2020.09, p328).
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum SdfEdges {
    /// `noedge`: no event has an edge.
    NoEdge,
    /// `start_edge`: the start event has an edge.
    StartEdge,
    /// `end_edge`: the end event has an edge.
    EndEdge,
    /// `both_edges`: both events have an edge.
    BothEdges,
}

/// The `min_pulse_width` and `minimum_period` groups of a pin, in file order (Reference Manual
/// R-2020.09, p311 to p315). The `mode` attribute of a group is not stored.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Default, PartialEq)]
pub struct PinPulse {
    /// The `min_pulse_width` groups.
    pub min_pulse_width: Vec<MinPulseWidth>,
    /// The `minimum_period` groups.
    pub minimum_period: Vec<MinPeriod>,
}

/// A `min_pulse_width` group of a pin: the least width of a pulse, in ps.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct MinPulseWidth {
    /// `constraint_high` in ps: the least width of a high pulse.
    pub high_ps: Option<f64>,
    /// `constraint_low` in ps: the least width of a low pulse.
    pub low_ps: Option<f64>,
    /// The Liberty `when` condition that enables the check, as written.
    pub when: Option<String>,
    /// `sdf_cond`: the enabling condition in SDF syntax, as written.
    pub sdf_cond: Option<String>,
}

/// A `minimum_period` group of a pin: the least period of the clock, in ps.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct MinPeriod {
    /// `constraint` in ps: the least period.
    pub period_ps: Option<f64>,
    /// The Liberty `when` condition that enables the check, as written.
    pub when: Option<String>,
    /// `sdf_cond`: the enabling condition in SDF syntax, as written.
    pub sdf_cond: Option<String>,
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

impl ArcKind {
    /// Whether the arc starts at a clock pin: a clock-to-output arc, or a setup, hold, recovery
    /// or removal check, whose related pin is the clock.
    #[must_use]
    pub fn leaves_clock_pin(self) -> bool {
        matches!(self, ArcKind::RisingEdge | ArcKind::FallingEdge) || self.is_clock_check()
    }

    /// Whether the arc is a check of a pin against a clock: setup, hold, recovery or removal.
    #[must_use]
    pub fn is_clock_check(self) -> bool {
        matches!(
            self,
            ArcKind::SetupRising
                | ArcKind::SetupFalling
                | ArcKind::HoldRising
                | ArcKind::HoldFalling
                | ArcKind::RecoveryRising
                | ArcKind::RecoveryFalling
                | ArcKind::RemovalRising
                | ArcKind::RemovalFalling
        )
    }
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
    /// Driver waveform of a rising output. `None` when the arc has none.
    pub rise_wave: Option<DriverWaves>,
    /// Driver waveform of a falling output.
    pub fall_wave: Option<DriverWaves>,
    /// Why the rising output has no waveform of the first choice: the waveform of its edge is
    /// then a fit (`rise_wave.source == Fit`), or absent.
    pub rise_wave_why: Option<WaveAbsent>,
    /// The same for the falling output.
    pub fall_wave_why: Option<WaveAbsent>,
}

/// The output of one arc and output edge as a current into the load, sampled at fixed
/// fractions of the swing, on a grid of input slew and load.
///
/// This is the one interface the timer reads a driver through; where the numbers come from is
/// only the tag `source`. Units: ps, fF, mA (fF V / ps) and V. Both grids are strictly
/// increasing. `time` and `current` are `[slew][load][level]`, row-major, so the entry of
/// slew `i`, load `j` and level `k` is at `(i * load.len() + j) * levels.len() + k`.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct DriverWaves {
    /// Input slew axis, ps, strictly increasing.
    pub slew: Vec<f64>,
    /// Load axis, fF, strictly increasing.
    pub load: Vec<f64>,
    /// Fractions of the swing the output has made, strictly increasing, all in (0, 1).
    pub levels: Vec<f64>,
    /// Time at which the output has made `levels[k]` of the swing, ps, on the time axis of the
    /// vector of its own point.
    pub time: Vec<f64>,
    /// Current into the load at that time, mA.
    pub current: Vec<f64>,
    /// Per input slew: the time at which the input crosses its input threshold, ps.
    pub reference: Vec<f64>,
    /// The swing in V that the levels are fractions of.
    pub swing: f64,
    /// Where the numbers come from.
    pub source: WaveSource,
}

/// Where the numbers of a [`DriverWaves`] come from.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveSource {
    /// Output current vectors of the library.
    Ccs,
    /// A current source fitted to the delay and slew tables.
    Fit,
}

/// Why an arc and edge has no waveform of the first choice.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveAbsent {
    /// The library has no current vectors for the arc.
    NoCcs,
    /// A current vector does not reach 95 % of the swing.
    CcsRail,
    /// The reference times differ across the loads of one slew, or one is negative.
    CcsReference,
    /// The axes of the vectors differ from the axes of the delay table.
    CcsAxes,
    /// The fit has no solution at a grid point of the delay table (the first one in row-major
    /// order that fails): the arc has no waveform at all. The indices are those of the input
    /// slew and of the load axis of the delay table.
    FitNoSolution {
        /// Index on the input slew axis.
        slew: u16,
        /// Index on the load axis.
        load: u16,
    },
}

impl DriverWaves {
    /// Number of values stored: the axes, the reference and both sample arrays.
    ///
    /// This is the number of `f64` the timer packs for the record. It saturates, so a crafted
    /// record cannot overflow it.
    #[must_use]
    pub fn elements(&self) -> usize {
        self.slew
            .len()
            .saturating_add(self.load.len())
            .saturating_add(self.levels.len())
            .saturating_add(self.reference.len())
            .saturating_add(self.time.len())
            .saturating_add(self.current.len())
    }

    /// Writes every `-0.0` as `0.0`, the canonical form the file requires.
    pub fn normalise_zeros(&mut self) {
        for v in [
            &mut self.slew,
            &mut self.load,
            &mut self.levels,
            &mut self.time,
            &mut self.current,
            &mut self.reference,
        ]
        .into_iter()
        .flatten()
        .chain(std::iter::once(&mut self.swing))
        {
            if *v == 0.0 {
                *v = 0.0;
            }
        }
    }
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

/// The fitted delay and output slew of an arc, for its output edges.
///
/// An arc has at least one edge. An asynchronous clear or preset arc has a delay table for one
/// output edge only; the other edge is `None`, and so is its slew fit.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct FittedDelay {
    /// Delay fit for a rising output. `None` when the arc has no `cell_rise` table.
    pub rise: Option<Fit>,
    /// Delay fit for a falling output. `None` when the arc has no `cell_fall` table.
    pub fall: Option<Fit>,
    /// Output slew fit for a rising output. `None` when the arc has no usable
    /// `rise_transition` table or no rising edge.
    pub rise_slew: Option<SlewFit>,
    /// Output slew fit for a falling output. `None` when the arc has no usable
    /// `fall_transition` table or no falling edge.
    pub fall_slew: Option<SlewFit>,
}

/// The delay plane `d = a + b*h + c*s + e*ln(s)` of one arc and output edge.
///
/// `h` is the gain (load over input pin capacitance), `s` the input slew in ps. See the fitted
/// delay model section of the format notes.
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct Fit {
    /// Intercept in ps (parasitic delay).
    pub a_ps: f64,
    /// Slope in ps per unit of gain.
    pub b_ps: f64,
    /// Slope in ps per ps of input slew.
    pub c: f64,
    /// Weight of `ln(s)` in ps, with `s` in ps. Zero when `log_term` is false.
    pub e_ps: f64,
    /// Root mean square of the residuals over the samples, in ps.
    pub rms_ps: f64,
    /// Largest absolute residual over the samples, in ps.
    pub max_ps: f64,
    /// Number of samples the fit used. Zero for a synthetic fit.
    pub samples: u16,
    /// Number of samples clipped to the table axes.
    pub clamped: u16,
    /// Smallest sampled input slew, after clipping, in ps. Zero when the table has no slew
    /// axis.
    pub slew_lo_ps: f64,
    /// Largest sampled input slew, after clipping, in ps. Zero when the table has no slew
    /// axis.
    pub slew_hi_ps: f64,
    /// Smallest sampled gain, after clipping.
    pub gain_lo: f64,
    /// Largest sampled gain, after clipping.
    pub gain_hi: f64,
    /// Whether the fit has the `ln(s)` term.
    pub log_term: bool,
}

/// The logical-effort line `d = p + g*h` of a delay plane at one slew.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    /// Parasitic delay in ps.
    pub p_ps: f64,
    /// Delay per unit of gain in ps.
    pub g_ps: f64,
}

/// The most buffer stages of an ideal tree; a gain above `target^MAX_TREE_STAGES` gets this
/// many.
pub const MAX_TREE_STAGES: u32 = 64;

/// The number of buffer stages of an ideal buffer tree at stage gain `target` (above 1) that a
/// driver needs for gain `gain` (load over the input capacitance it drives): 0 at or below the
/// target, else `k - 1` for the smallest `k` with `target^k >= gain`, at most
/// [`MAX_TREE_STAGES`]. With `C_in` the input capacitance of the tree root, these are the
/// `ceil(log_h(C / C_in))` stages of logical effort (Sutherland, Sproull and Harris, *Logical
/// Effort*, 1999). The powers are exact products, never a logarithm, so the count is the same
/// on every platform and a gain that is a power of the target gives the whole number. The
/// timer's gain mode and the mapper's fanout term share this function.
#[must_use]
pub fn ideal_tree_stages(gain: f64, target: f64) -> u32 {
    if gain.is_nan() || gain <= target {
        return 0;
    }
    let mut k = 1u32;
    let mut reach = target;
    while reach < gain && k < MAX_TREE_STAGES + 1 {
        reach *= target;
        k += 1;
    }
    k - 1
}

/// What a repeater cell does to its input: [`Master::repeater`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Repeater {
    /// The output follows the input.
    Buffer,
    /// The output is the complement of the input.
    Inverter,
}

/// How a clock passes a cell from an input pin to an output pin whatever the other inputs are:
/// [`Master::clock_pass`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClockPass {
    /// A buffer.
    Passes,
    /// An inverter.
    Inverts,
    /// The clock pin of a clock gate to its gated clock pin.
    GateInput,
}

/// A repeater cell and its two pins, as indices into [`Master::pins`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RepeaterPins {
    /// Buffer or inverter.
    pub kind: Repeater,
    /// The one signal input.
    pub input: u16,
    /// The one signal output.
    pub output: u16,
}

impl Master {
    /// The output pin of a cell without signal inputs that is constant `value`, as an index
    /// into `pins`: the one rule of a tie output. A cell with a signal or clock input, a
    /// sequential cell, a three-state output and any output that is not constant do not
    /// qualify.
    #[must_use]
    pub fn tie_output(&self, value: bool) -> Option<usize> {
        let has_input = self.pins.iter().any(|p| {
            matches!(p.direction, PinDirection::Input | PinDirection::Inout)
                && matches!(p.use_, PinUse::Signal | PinUse::Clock)
        });
        if has_input || self.seq.is_some() {
            return None;
        }
        self.pins.iter().position(|p| {
            p.direction == PinDirection::Output
                && p.use_ == PinUse::Signal
                && p.three_state.is_none()
                && matches!(
                    &p.function,
                    Some(Function::TruthTable { vars, bits }) if vars.is_empty() && (bits & 1 == 1) == value
                )
        })
    }

    /// The cell as a repeater: a core cell with no sequential part, one signal input and one
    /// signal output that is not three-state, whose function is the input (a buffer) or its
    /// complement (an inverter), with a combinational arc of the matching sense (positive or
    /// negative unate) from the input to the output. `None` for any other cell.
    #[must_use]
    pub fn repeater(&self) -> Option<RepeaterPins> {
        if self.seq.is_some() || self.class != MasterClass::Core {
            return None;
        }
        let mut ins = None;
        let mut outs = None;
        for (i, p) in self.pins.iter().enumerate() {
            if p.use_ != PinUse::Signal {
                continue;
            }
            let slot = match p.direction {
                PinDirection::Input => &mut ins,
                PinDirection::Output => &mut outs,
                PinDirection::Inout => return None,
                PinDirection::Internal => continue,
            };
            if slot.is_some() {
                return None;
            }
            *slot = Some(u16::try_from(i).ok()?);
        }
        let (a, y) = (ins?, outs?);
        let out = &self.pins[usize::from(y)];
        if out.three_state.is_some() {
            return None;
        }
        let (kind, sense) = match &out.function {
            Some(Function::TruthTable { vars, bits }) if vars.as_slice() == [FnVar::Pin(a)] => {
                match bits & 0b11 {
                    0b10 => (Repeater::Buffer, Sense::Positive),
                    0b01 => (Repeater::Inverter, Sense::Negative),
                    _ => return None,
                }
            }
            _ => return None,
        };
        self.arcs
            .iter()
            .any(|t| {
                t.kind == ArcKind::Combinational && t.sense == sense && t.from == a && t.to == y
            })
            .then_some(RepeaterPins {
                kind,
                input: a,
                output: y,
            })
    }

    /// How a clock passes from input pin `from` to output pin `to` (indices into `pins`) whatever
    /// the other inputs are: a repeater or a clock gate. `None` for any other pair.
    #[must_use]
    pub fn clock_pass(&self, from: u16, to: u16) -> Option<ClockPass> {
        if let Some(r) = self.repeater()
            && (r.input, r.output) == (from, to)
        {
            return Some(match r.kind {
                Repeater::Buffer => ClockPass::Passes,
                Repeater::Inverter => ClockPass::Inverts,
            });
        }
        let s = self.seq.as_ref().filter(|s| s.kind == SeqKind::ClockGate)?;
        let g = s.clock_gate?;
        ((g.clock, g.out) == (from, to)).then_some(ClockPass::GateInput)
    }

    /// Whether pin `pin` (its index in [`Master::pins`]) is a clock pin, as the timer has it: a
    /// clock-to-output arc or a setup, hold, recovery or removal check leaves it. The clock pin
    /// of a clock gate is one without arcs too.
    #[must_use]
    pub fn is_clock_pin(&self, pin: u16) -> bool {
        let gate = self.seq.as_ref().and_then(|s| s.clock_gate);
        gate.is_some_and(|g| g.clock == pin)
            || self
                .arcs
                .iter()
                .any(|a| a.from == pin && a.kind.leaves_clock_pin())
    }

    /// The output pins a clock at pin `pin` goes on to through the cell, as the timer follows it,
    /// ascending: those of its combinational arcs. None where the clock stops: at a pin of a
    /// latch, and at a pin that is no clock pin and has a check or an arc of another kind
    /// (asynchronous, three-state).
    #[must_use]
    pub fn clock_goes_to(&self, pin: u16) -> Vec<u16> {
        if self.seq.as_ref().is_some_and(|s| s.kind == SeqKind::Latch) {
            return Vec::new();
        }
        // A clock pin passes the clock on over its combinational arcs whatever else is there.
        let clock_pin = self.is_clock_pin(pin);
        if !clock_pin
            && self
                .arcs
                .iter()
                .any(|a| a.to == pin && a.kind.is_clock_check())
        {
            return Vec::new();
        }
        let mut out = Vec::new();
        for a in self.arcs.iter().filter(|a| a.from == pin) {
            match a.kind {
                ArcKind::Combinational => out.push(a.to),
                // The timer does not time these.
                ArcKind::NonSeqSetupRising | ArcKind::NonSeqHoldRising | ArcKind::MinPulseWidth => {
                }
                _ if clock_pin => {}
                _ => return Vec::new(),
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Where pin `pin` (its index in [`Master::pins`]) is when the cell sits at `at`, the
    /// lower-left corner of its bounding box after orientation, with orientation `orient`:
    /// the centre of the bounding box of the pin shapes, rounded down to whole database
    /// units. `None` for a pin without shapes or a point outside the `i32` range.
    #[must_use]
    pub fn pin_point(
        &self,
        pin: usize,
        at: Point,
        orient: craft_core::geom::Orient,
    ) -> Option<Point> {
        let mp = self.pins.get(pin)?;
        let c2 = craft_core::geom::centre2(mp.shapes.iter().map(|s| s.rect))?;
        let off = craft_core::geom::oriented2(c2, [self.size.x, self.size.y], orient);
        let f = |a: Dbu, o: i64| Dbu::try_from(i64::from(a) + o.div_euclid(2)).ok();
        Some(Point {
            x: f(at.x, off[0])?,
            y: f(at.y, off[1])?,
        })
    }

    /// The capacitance `C_in` in fF that the gain `h = C_load / C_in` of a delay fit of an arc
    /// from pin `from` is defined with.
    ///
    /// The `cap_ff` of the pin when it is an input or inout. A pin that only drives (an arc
    /// whose `related_pin` is an output, Liberty RM R-2020.09 p330) has none, so the gain takes
    /// the smallest positive input capacitance of the cell as its unit: a convention, since the
    /// arc has no input of its own. Zero when there is none, or `from` is not a pin.
    #[must_use]
    pub fn gain_cap_ff(&self, from: u16) -> f64 {
        let Some(pin) = self.pins.get(usize::from(from)) else {
            return 0.0;
        };
        if pin.direction != PinDirection::Output {
            return pin.cap_ff;
        }
        self.pins
            .iter()
            .filter(|p| matches!(p.direction, PinDirection::Input | PinDirection::Inout))
            .map(|p| p.cap_ff)
            .filter(|c| *c > 0.0)
            .fold(0.0, |m: f64, c| if m == 0.0 || c < m { c } else { m })
    }
}

impl Fit {
    /// The delay in ps at gain `h` and input slew `s_ps`.
    ///
    /// `s_ps` is the slew of the input transition that causes this output edge. For a
    /// negative-unate arc the rising output (`rise`) is caused by a falling input, so its
    /// slew is the input fall slew.
    ///
    /// The slew is clipped to `[slew_lo_ps, slew_hi_ps]`, the same clipping the fit samples
    /// use, so the result is always finite for finite `h`, whatever `s_ps` is. The gain is
    /// not clipped. The logarithm is `libm::log`, the same function the fit uses.
    #[must_use]
    pub fn delay_ps(&self, h: f64, s_ps: f64) -> f64 {
        self.a_ps + self.b_ps * h + self.plane_in_slew(s_ps)
    }

    /// The line in gain at a fixed input slew: `p = a + c*s + e*ln(s)` and `g = b`.
    ///
    /// `s_ps` means what it means in [`Fit::delay_ps`] and is clipped the same way.
    #[must_use]
    pub fn at_slew(&self, s_ps: f64) -> Line {
        Line {
            p_ps: self.a_ps + self.plane_in_slew(s_ps),
            g_ps: self.b_ps,
        }
    }

    /// The input slew `s_ps` clipped to the sampled range `[slew_lo_ps, slew_hi_ps]` of the fit;
    /// a NaN becomes the lower bound.
    #[must_use]
    pub fn clip_slew(&self, s_ps: f64) -> f64 {
        // `max` and `min` return the bound for a NaN input, so the slew is always a number.
        s_ps.max(self.slew_lo_ps).min(self.slew_hi_ps)
    }

    /// `c*s + e*ln(s)` at the clipped slew.
    fn plane_in_slew(&self, s_ps: f64) -> f64 {
        let s = self.clip_slew(s_ps);
        let ln = if self.log_term {
            // `Library::validate` rejects a log term with `slew_lo_ps <= 0`.
            debug_assert!(s > 0.0, "ln of a slew that is not positive");
            libm::log(s)
        } else {
            0.0
        };
        self.c * s + self.e_ps * ln
    }
}

/// The output slew plane `s_out = f + g*h + k*s_in` of one arc and output edge, fitted to the
/// transition table over the same samples as the delay. `s_in` is the slew of the input
/// transition that causes the output edge, as for [`Fit::delay_ps`].
#[derive(Serialize, Deserialize, JsonSchema, Debug, Clone, PartialEq)]
pub struct SlewFit {
    /// Intercept in ps.
    pub f_ps: f64,
    /// Slope in ps per unit of gain.
    pub g_ps: f64,
    /// Slope in ps per ps of input slew; 0 when the transition table has no input-slew axis.
    pub k: f64,
    /// Root mean square of the residuals in ps.
    pub rms_ps: f64,
}

impl SlewFit {
    /// The output slew in ps at gain `h` and input slew `s_in_ps`.
    ///
    /// `s_in_ps` is not clipped here; a caller that clips it to the sampled range of the delay
    /// fit uses [`Fit::clip_slew`].
    #[must_use]
    pub fn slew_ps(&self, h: f64, s_in_ps: f64) -> f64 {
        self.f_ps + self.g_ps * h + self.k * s_in_ps
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fit() -> Fit {
        Fit {
            a_ps: 10.0,
            b_ps: 3.0,
            c: 0.2,
            e_ps: 5.0,
            rms_ps: 0.0,
            max_ps: 0.0,
            samples: 112,
            clamped: 0,
            slew_lo_ps: 20.0,
            slew_hi_ps: 500.0,
            gain_lo: 0.5,
            gain_hi: 4.25,
            log_term: true,
        }
    }

    #[test]
    fn at_slew_projection() {
        let f = fit();
        for s in [20.0, 68.0, 300.0, 500.0] {
            for h in [0.5, 2.0, 4.25] {
                let l = f.at_slew(s);
                let d = f.delay_ps(h, s);
                assert!(
                    ((l.p_ps + l.g_ps * h) - d).abs() <= 1e-12 * d.abs(),
                    "{s} {h}"
                );
            }
        }
    }

    #[test]
    fn a_synthetic_fit_without_a_log_term_takes_slew_zero() {
        let synthetic = Fit {
            samples: 0,
            slew_lo_ps: 0.0,
            slew_hi_ps: 0.0,
            e_ps: 0.0,
            c: 0.0,
            log_term: false,
            ..fit()
        };
        assert!((synthetic.delay_ps(2.0, 0.0) - 16.0).abs() < 1e-12);
    }

    #[test]
    fn delay_at_zero_slew_is_finite() {
        let f = fit();
        let d = f.delay_ps(2.0, 0.0);
        assert!(d.is_finite());
        assert_eq!(d.to_bits(), f.delay_ps(2.0, 20.0).to_bits());
        assert!(f.at_slew(0.0).p_ps.is_finite());
        assert!(f.delay_ps(2.0, f64::NAN).is_finite());
        assert!(f.delay_ps(2.0, f64::NEG_INFINITY).is_finite());
    }

    #[test]
    fn slew_is_clipped_to_the_sampled_range() {
        let f = fit();
        for h in [0.5, 2.0] {
            assert_eq!(f.delay_ps(h, 1.0).to_bits(), f.delay_ps(h, 20.0).to_bits());
            assert_eq!(
                f.delay_ps(h, 9000.0).to_bits(),
                f.delay_ps(h, 500.0).to_bits()
            );
        }
        let (lo, hi) = (f.at_slew(0.5), f.at_slew(20.0));
        assert_eq!(lo.p_ps.to_bits(), hi.p_ps.to_bits());
        assert_eq!(
            f.at_slew(1e9).p_ps.to_bits(),
            f.at_slew(500.0).p_ps.to_bits()
        );
    }

    #[test]
    fn slew_fit_line() {
        let s = SlewFit {
            f_ps: 4.0,
            g_ps: 2.5,
            k: 0.5,
            rms_ps: 0.0,
        };
        assert!((s.slew_ps(2.0, 10.0) - 14.0).abs() < 1e-12);
    }
}
