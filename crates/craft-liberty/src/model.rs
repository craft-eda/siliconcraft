//! The Liberty model. Values are in the file's own units; nothing is converted.

use craft_format::{Span, Spanned};
use craft_text::num::Num;

/// A Liberty library.
#[derive(Clone, Debug, PartialEq)]
pub struct Library {
    /// The library name.
    pub name: String,
    /// `time_unit`, such as `1ns`.
    pub time_unit: Option<Spanned<String>>,
    /// `capacitive_load_unit (value, unit)`.
    pub capacitive_load_unit: Option<Spanned<(Num, String)>>,
    /// `delay_model`.
    pub delay_model: Option<Spanned<String>>,
    /// The threshold attributes and `slew_derate_from_library`.
    pub thresholds: Thresholds,
    /// `default_max_transition`, in time units.
    pub default_max_transition: Option<Spanned<Num>>,
    /// `default_max_capacitance`, in capacitance units.
    pub default_max_capacitance: Option<Spanned<Num>>,
    /// `default_max_fanout`.
    pub default_max_fanout: Option<Spanned<Num>>,
    /// `default_fanout_load`.
    pub default_fanout_load: Option<Spanned<Num>>,
    /// The `lu_table_template` groups.
    pub templates: Vec<Template>,
    /// `bus_naming_style`: how a bus member is named. `None` means the default `%s[%d]`.
    pub bus_naming_style: Option<Spanned<String>>,
    /// The bus `type` groups.
    pub types: Vec<BusType>,
    /// The cells.
    pub cells: Vec<Cell>,
    /// The `wire_load` groups, in file order.
    pub wire_loads: Vec<WireLoad>,
    /// `default_wire_load`: the name of the model that applies when nothing selects one.
    pub default_wire_load: Option<Spanned<String>>,
    /// `default_wire_load_mode`, as written.
    pub default_wire_load_mode: Option<Spanned<String>>,
    /// The `wire_load_selection` groups, in file order.
    pub wire_load_selections: Vec<WireLoadSelection>,
    /// `pulling_resistance_unit`, as written (`1ohm`, `10ohm`, `100ohm` or `1kohm`).
    pub pulling_resistance_unit: Option<Spanned<String>>,
    /// `voltage_unit`, as written (`1mV`, `10mV`, `100mV` or `1V`).
    pub voltage_unit: Option<Spanned<String>>,
    /// `current_unit`, as written (`1uA`, `10uA`, `100uA`, `1mA`, `10mA`, `100mA` or `1A`).
    pub current_unit: Option<Spanned<String>>,
    /// `nom_voltage`: the supply voltage of the operating point, in the voltage unit of the
    /// file (Reference Manual R-2020.09, p20).
    pub nom_voltage: Option<Spanned<Num>>,
    /// `nom_temperature`: the temperature of the operating point in degrees Celsius (Reference
    /// Manual R-2020.09, p17).
    pub nom_temperature: Option<Spanned<Num>>,
    /// `default_cell_leakage_power`: the leakage of a cell that gives no `cell_leakage_power` or
    /// a negative one, in the leakage power unit of the file (User Guide Volume 1, R-2020.09,
    /// p304 and p307).
    pub default_cell_leakage_power: Option<Spanned<Num>>,
    /// `leakage_power_unit` as a pair `(value, unit)`, such as `(1, "nW")`: the unit of every
    /// leakage and internal power value of the file (Reference Manual R-2020.09, p17).
    pub leakage_power_unit: Option<Spanned<(Num, String)>>,
    /// The `define_cell_area` attributes, in file order.
    pub cell_areas: Vec<CellAreaDef>,
    /// The `voltage_map` attributes, in file order.
    pub voltage_maps: Vec<VoltageMap>,
    /// The `input_voltage` groups, in file order.
    pub input_voltages: Vec<InputVoltage>,
    /// The `output_voltage` groups, in file order.
    pub output_voltages: Vec<OutputVoltage>,
    /// The `operating_conditions` groups, in file order (Reference Manual R-2020.09, p72).
    pub operating_conditions: Vec<OperatingConditions>,
    /// `default_operating_conditions`: the name of the `operating_conditions` group that
    /// applies when nothing selects one (Reference Manual R-2020.09, p17).
    pub default_operating_conditions: Option<Spanned<String>>,
    /// The `power_supply` group (User Guide Volume 1, R-2020.09, p51).
    pub power_supply: Option<PowerSupply>,
    /// The `voltage_state_range_list` groups, in file order (Reference Manual R-2020.09, p93).
    pub voltage_state_range_lists: Vec<VoltageStateRangeList>,
    /// The `pg_current_template` groups, in file order (Reference Manual R-2020.09, p82).
    pub pg_current_templates: Vec<PgCurrentTemplate>,
    /// The `output_current_template` groups, in file order (Reference Manual R-2020.09, p74).
    pub output_current_templates: Vec<OutputCurrentTemplate>,
    /// The `base_curves` groups, in file order (Reference Manual R-2020.09, p39).
    pub base_curves: Vec<BaseCurves>,
    /// The `compact_lut_template` groups, in file order (Reference Manual R-2020.09, p41).
    pub compact_lut_templates: Vec<CompactLutTemplate>,
    /// The `dc_current_template` groups, in file order (Reference Manual R-2020.09, p56).
    pub dc_current_templates: Vec<DcCurrentTemplate>,
    /// The `ocv_table_template` groups, in file order (User Guide Volume 1, R-2020.09, p697).
    pub ocv_table_templates: Vec<OcvTableTemplate>,
    /// The `ocv_derate` groups, in file order; when two have one name the last one applies
    /// (User Guide Volume 1, R-2020.09, p698).
    pub ocv_derates: Vec<OcvDerate>,
    /// `default_ocv_derate_group`: the `ocv_derate` group of a cell that names none (User Guide
    /// Volume 1, R-2020.09, p699).
    pub default_ocv_derate_group: Option<Spanned<String>>,
    /// `default_ocv_derate_distance_group` (User Guide Volume 1, R-2020.09, p707).
    pub default_ocv_derate_distance_group: Option<Spanned<String>>,
    /// `ocv_arc_depth` of the library; 1.0 when no group gives one (User Guide Volume 1,
    /// R-2020.09, p699).
    pub ocv_arc_depth: Option<Num>,
    /// The files read through `include_file`, in the order they were opened. A span of the
    /// model is an offset into one text made of the main file and then the included files in
    /// the order they were opened: `Library::locate` gives the file and the span in it.
    pub includes: Vec<Include>,
    /// The `library` group.
    pub span: Span,
}

/// A file read through an `include_file` statement (User Guide Volume 1, R-2020.09, p31).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Include {
    /// The name as written in the statement.
    pub name: String,
    /// The path the resolver opened: the file name in the locations of its diagnostics.
    pub path: String,
    /// The file the statement stands in (the path the including read was given, or the path
    /// of the include that holds it).
    pub from: String,
    /// The `include_file` statement in `from`, in the offsets of the model (see
    /// [`Library::locate`]).
    pub span: Span,
    /// The offset of the first byte of this file in the offsets of the model: the length of
    /// the main file plus the lengths of the includes opened before it.
    pub base: u32,
    /// The length of the file in bytes.
    pub len: u32,
}

/// Where a span of a read with includes lies: the include whose file holds it and the span in
/// that file, or `None` for the main file (the span is already in its offsets). Spans of the
/// main file are below the base of every include, so the main file needs no entry.
#[must_use]
pub fn locate(includes: &[Include], span: Span) -> Option<(&Include, Span)> {
    let i = includes.partition_point(|i| u64::from(i.base) <= span.start);
    let inc = includes.get(i.checked_sub(1)?)?;
    Some((
        inc,
        Span {
            start: span.start - u64::from(inc.base),
            end: span.end.saturating_sub(inc.base.into()),
        },
    ))
}

impl Library {
    /// The file and the span in it for a span of the model: `main` and `span` itself for a
    /// span of the main file, else the path of the include and the span in it.
    #[must_use]
    pub fn locate<'a>(&'a self, main: &'a str, span: Span) -> (&'a str, Span) {
        match locate(&self.includes, span) {
            Some((inc, local)) => (inc.path.as_str(), local),
            None => (main, span),
        }
    }
}

/// An `operating_conditions` group (Reference Manual R-2020.09, p72 to p73). A value the group
/// does not give is `None`. `voltage` is in the voltage unit of the file, `temperature` in the
/// unit of the file.
#[derive(Clone, Debug, PartialEq)]
pub struct OperatingConditions {
    /// The group name.
    pub name: String,
    /// `process`: the process scaling factor.
    pub process: Option<Num>,
    /// `temperature`.
    pub temperature: Option<Num>,
    /// `voltage`: the operating voltage.
    pub voltage: Option<Num>,
    /// `tree_type`, as written (`best_case_tree`, `balanced_tree` or `worst_case_tree`).
    pub tree_type: Option<Spanned<String>>,
    /// `process_label`: the name of the process.
    pub process_label: Option<Spanned<String>>,
    /// `calc_mode`: the name of the associated process mode.
    pub calc_mode: Option<Spanned<String>>,
    /// The group.
    pub span: Span,
}

/// The `power_supply` group (User Guide Volume 1, R-2020.09, p51): the supply rails of the
/// library and their nominal voltages, in the voltage unit of the file.
#[derive(Clone, Debug, PartialEq)]
pub struct PowerSupply {
    /// `default_power_rail`: the rail that applies to a pin without a supply name.
    pub default_power_rail: Option<Spanned<String>>,
    /// The `power_rail (name, voltage)` attributes, in file order.
    pub power_rails: Vec<PowerRail>,
    /// The group.
    pub span: Span,
}

/// A `power_rail (name, voltage)` attribute of a `power_supply` group.
#[derive(Clone, Debug, PartialEq)]
pub struct PowerRail {
    /// The rail name.
    pub name: String,
    /// The nominal voltage.
    pub voltage: Num,
    /// The statement.
    pub span: Span,
}

/// A `voltage_state_range_list` group (Reference Manual R-2020.09, p93): the voltage ranges of
/// the states of one power rail.
#[derive(Clone, Debug, PartialEq)]
pub struct VoltageStateRangeList {
    /// The group name: a supply name that a `voltage_map` gives a voltage.
    pub name: String,
    /// The `voltage_state_range` attributes, in file order.
    pub ranges: Vec<VoltageStateRange>,
    /// The group.
    pub span: Span,
}

/// A `voltage_state_range (pg_state, ...)` attribute: it takes the nominal voltage, the minimum
/// and the maximum, or all three (Reference Manual R-2020.09, p93). A value the statement does
/// not give is `None`.
#[derive(Clone, Debug, PartialEq)]
pub struct VoltageStateRange {
    /// The state name of the power rail.
    pub state: String,
    /// The minimum operating voltage.
    pub min: Option<Num>,
    /// The nominal operating voltage.
    pub nom: Option<Num>,
    /// The maximum operating voltage.
    pub max: Option<Num>,
    /// The statement.
    pub span: Span,
}

/// A `pg_current_template` group (Reference Manual R-2020.09, p82 to p83): the shape of the
/// current waveforms of power and ground pins.
#[derive(Clone, Debug, PartialEq)]
pub struct PgCurrentTemplate {
    /// The template name.
    pub name: String,
    /// `variable_1` to `variable_4`, in order.
    pub variables: Vec<String>,
    /// `index_1` to `index_4`, in order.
    pub index: Vec<Vec<Num>>,
    /// The group.
    pub span: Span,
}

/// An `output_current_template` group (Reference Manual R-2020.09, p74; User Guide Volume 1,
/// R-2020.09, p533): the axes of the current vectors of a CCS driver model.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputCurrentTemplate {
    /// The template name.
    pub name: String,
    /// `variable_1` to `variable_3`, in order.
    pub variables: Vec<String>,
    /// `index_1` to `index_3`, in order.
    pub index: Vec<Vec<Num>>,
    /// The group.
    pub span: Span,
}

/// A `base_curves` group (Reference Manual R-2020.09, p39 to p41): the normalised curves of a
/// compact CCS model.
#[derive(Clone, Debug, PartialEq)]
pub struct BaseCurves {
    /// The group name.
    pub name: String,
    /// `base_curve_type`: `ccs_half_curve` or `ccs_timing_half_curve`, in the order given.
    pub curve_type: Vec<Spanned<String>>,
    /// `curve_x`: the x axis shared by the curves of the group.
    pub curve_x: Option<Vec<Num>>,
    /// The `curve_y` attributes, in file order.
    pub curve_y: Vec<CurveY>,
    /// The group.
    pub span: Span,
}

/// A `curve_y (curve_id, "float, ...")` attribute of a `base_curves` group.
#[derive(Clone, Debug, PartialEq)]
pub struct CurveY {
    /// The curve identifier.
    pub id: u32,
    /// The y values.
    pub values: Vec<Num>,
}

/// A `compact_lut_template` group (Reference Manual R-2020.09, p41 to p43): the axes of a
/// compact CCS table. `index_3` holds the names of the curve parameters, not numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactLutTemplate {
    /// The template name.
    pub name: String,
    /// `base_curves_group`: the name of the `base_curves` group.
    pub base_curves_group: Option<Spanned<String>>,
    /// `variable_1` to `variable_3`, in order.
    pub variables: Vec<String>,
    /// `index_1`.
    pub index_1: Option<Vec<Num>>,
    /// `index_2`.
    pub index_2: Option<Vec<Num>>,
    /// `index_3`: the parameter names.
    pub index_3: Option<Vec<String>>,
    /// The group.
    pub span: Span,
}

/// A `define_cell_area (area_name, resource_type)` attribute (Reference Manual R-2020.09, p35):
/// the name a cell uses for a resource, and the resource type, one of `pad_slots`,
/// `pad_input_driver_sites`, `pad_output_driver_sites` and `pad_driver_sites`.
#[derive(Clone, Debug, PartialEq)]
pub struct CellAreaDef {
    /// The attribute name that cells use.
    pub name: String,
    /// The resource type.
    pub resource: String,
    /// The statement.
    pub span: Span,
}

/// A cell attribute that names a `pad_slots` resource of `define_cell_area`.
#[derive(Clone, Debug, PartialEq)]
pub struct PadSlots {
    /// The attribute name.
    pub name: String,
    /// The value.
    pub value: Num,
    /// The statement.
    pub span: Span,
}

/// A `voltage_map (name, value)` attribute (Reference Manual R-2020.09, p39): the voltage of a
/// supply name, in the voltage unit of the file.
#[derive(Clone, Debug, PartialEq)]
pub struct VoltageMap {
    /// The supply name.
    pub name: String,
    /// The voltage.
    pub value: Num,
    /// The statement.
    pub span: Span,
}

/// An `input_voltage` group (Reference Manual R-2020.09, p61): the input levels a pin refers to
/// by name. A value the group does not give is `None`. Voltages are in the voltage unit of the
/// file.
#[derive(Clone, Debug, PartialEq)]
pub struct InputVoltage {
    /// The group name.
    pub name: String,
    /// `vil`: the highest voltage read as low.
    pub vil: Option<Num>,
    /// `vih`: the lowest voltage read as high.
    pub vih: Option<Num>,
    /// `vimin`: the lowest voltage the input accepts.
    pub vimin: Option<Num>,
    /// `vimax`: the highest voltage the input accepts.
    pub vimax: Option<Num>,
    /// The group.
    pub span: Span,
}

/// An `output_voltage` group (Reference Manual R-2020.09, p75): the output levels a pin refers
/// to by name. A value the group does not give is `None`. Voltages are in the voltage unit of
/// the file.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputVoltage {
    /// The group name.
    pub name: String,
    /// `vol`: the highest voltage of a low output.
    pub vol: Option<Num>,
    /// `voh`: the lowest voltage of a high output.
    pub voh: Option<Num>,
    /// `vomin`: the lowest voltage the output reaches.
    pub vomin: Option<Num>,
    /// `vomax`: the highest voltage the output reaches.
    pub vomax: Option<Num>,
    /// The group.
    pub span: Span,
}

/// A `wire_load` group (Reference Manual R-2020.09, p94 to 96). Lengths and capacitances are in
/// the file's own units; a value the group does not give is `None`.
#[derive(Clone, Debug, PartialEq)]
pub struct WireLoad {
    /// The model name.
    pub name: String,
    /// `area`: the area per unit length of wire.
    pub area: Option<Num>,
    /// `capacitance`: the capacitance per unit length of wire.
    pub capacitance: Option<Num>,
    /// `resistance`: the resistance per unit length of wire.
    pub resistance: Option<Num>,
    /// `slope`: the length added per fanout beyond the last `fanout_length`.
    pub slope: Option<Num>,
    /// The `fanout_length` pairs `(fanout, length)`, in file order. The fanouts increase
    /// (`LIB0013`); the lengths are kept as written, so they need not.
    pub fanout_length: Vec<(u32, Num)>,
    /// The group.
    pub span: Span,
}

/// A `wire_load_selection` group: which model applies to which design area.
#[derive(Clone, Debug, PartialEq)]
pub struct WireLoadSelection {
    /// The group name.
    pub name: String,
    /// The `wire_load_from_area` entries, in file order.
    pub ranges: Vec<WireLoadRange>,
    /// The group.
    pub span: Span,
}

/// One `wire_load_from_area (min, max, model)` entry.
#[derive(Clone, Debug, PartialEq)]
pub struct WireLoadRange {
    /// The lower bound of the area.
    pub min: Num,
    /// The upper bound of the area.
    pub max: Num,
    /// The name of the `wire_load` model.
    pub model: String,
}

/// The library-level threshold attributes, in percent of the supply swing, and
/// `slew_derate_from_library`. A value not given is `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Thresholds {
    /// `input_threshold_pct_rise`.
    pub input_rise: Option<Spanned<Num>>,
    /// `input_threshold_pct_fall`.
    pub input_fall: Option<Spanned<Num>>,
    /// `output_threshold_pct_rise`.
    pub output_rise: Option<Spanned<Num>>,
    /// `output_threshold_pct_fall`.
    pub output_fall: Option<Spanned<Num>>,
    /// `slew_lower_threshold_pct_rise`.
    pub slew_lower_rise: Option<Spanned<Num>>,
    /// `slew_lower_threshold_pct_fall`.
    pub slew_lower_fall: Option<Spanned<Num>>,
    /// `slew_upper_threshold_pct_rise`.
    pub slew_upper_rise: Option<Spanned<Num>>,
    /// `slew_upper_threshold_pct_fall`.
    pub slew_upper_fall: Option<Spanned<Num>>,
    /// `slew_derate_from_library`.
    pub slew_derate: Option<Spanned<Num>>,
}

/// The pin-level threshold attributes. A value not given is `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PinThresholds {
    /// `input_threshold_pct_rise`.
    pub input_rise: Option<Spanned<Num>>,
    /// `input_threshold_pct_fall`.
    pub input_fall: Option<Spanned<Num>>,
    /// `slew_lower_threshold_pct_rise`.
    pub slew_lower_rise: Option<Spanned<Num>>,
    /// `slew_lower_threshold_pct_fall`.
    pub slew_lower_fall: Option<Spanned<Num>>,
    /// `slew_upper_threshold_pct_rise`.
    pub slew_upper_rise: Option<Spanned<Num>>,
    /// `slew_upper_threshold_pct_fall`.
    pub slew_upper_fall: Option<Spanned<Num>>,
}

/// A `lu_table_template` or `power_lut_template` group.
#[derive(Clone, Debug, PartialEq)]
pub struct Template {
    /// True for a `power_lut_template` group, false for a `lu_table_template` group.
    pub power: bool,
    /// The template name.
    pub name: String,
    /// `variable_1`, `variable_2`, in order.
    pub variables: Vec<String>,
    /// `index_1`, `index_2`, in order.
    pub index: Vec<Vec<Num>>,
    /// The group.
    pub span: Span,
}

/// A cell.
#[derive(Clone, Debug, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each Liberty cell attribute"
)]
pub struct Cell {
    /// The cell name.
    pub name: String,
    /// `area`.
    pub area: Option<Num>,
    /// `cell_footprint`.
    pub footprint: Option<String>,
    /// `dont_use`.
    pub dont_use: bool,
    /// `clock_gating_integrated_cell`, the value text.
    pub clock_gating_integrated_cell: Option<Spanned<String>>,
    /// `is_clock_gating_cell`.
    pub is_clock_gating_cell: Option<bool>,
    /// `is_isolation_cell`.
    pub is_isolation_cell: bool,
    /// `is_clock_isolation_cell`.
    pub is_clock_isolation_cell: bool,
    /// `is_level_shifter`.
    pub is_level_shifter: bool,
    /// `level_shifter_type`, as written.
    pub level_shifter_type: Option<String>,
    /// `always_on` of the cell.
    pub always_on: bool,
    /// `retention_cell`, the style name.
    pub retention_cell: Option<String>,
    /// `switch_cell_type`, as written.
    pub switch_cell_type: Option<String>,
    /// `pad_cell`: the cell is an I/O pad cell (Reference Manual R-2020.09, p116).
    pub pad_cell: bool,
    /// `is_filler_cell` (User Guide Volume 1, R-2020.09, p112).
    pub is_filler_cell: bool,
    /// `dont_touch` (Reference Manual R-2020.09, p106).
    pub dont_touch: bool,
    /// The cell area resources the cell uses, by the names that `define_cell_area` gives
    /// (Reference Manual R-2020.09, p35): the attribute `name : value` of a cell. Only the
    /// resource type `pad_slots` is read (the bond pads of User Guide Volume 1, p743).
    pub pad_slots: Vec<PadSlots>,
    /// `cell_leakage_power`: the leakage of the cell when no `leakage_power` group applies, in
    /// the leakage power unit of the file. `None` when the cell does not give it.
    pub cell_leakage_power: Option<Num>,
    /// The `leakage_power` groups, in file order.
    pub leakage: Vec<LeakageGroup>,
    /// The pins.
    pub pins: Vec<Pin>,
    /// `bus_naming_style` of the cell, which overrides the library's.
    pub bus_naming_style: Option<Spanned<String>>,
    /// The `type` groups of the cell, which hide those of the library of the same name.
    pub types: Vec<BusType>,
    /// The `bus` and `bundle` groups, in file order.
    pub buses: Vec<Bus>,
    /// The power and ground pins.
    pub pg_pins: Vec<PgPin>,
    /// The `ff` or `latch` group.
    pub seq: Option<Seq>,
    /// The cell has a `statetable` group (ignored, but recorded).
    pub has_statetable: bool,
    /// The cell has an `ff_bank`, `latch_bank` or `memory` group (ignored, but recorded).
    pub has_state_group: bool,
    /// The `test_cell` group: the cell as it works in test mode, with the roles of its test
    /// pins (Reference Manual R-2020.09, p218 to p222).
    pub test_cell: Option<TestCell>,
    /// `input_voltage_range (low, high)`: the voltage range the input pins of the cell accept
    /// (Reference Manual R-2020.09, p122), in the voltage unit of the file.
    pub input_voltage_range: Option<(Num, Num)>,
    /// `output_voltage_range (low, high)`: the voltage range of the output pins (Reference
    /// Manual R-2020.09, p122).
    pub output_voltage_range: Option<(Num, Num)>,
    /// The `retention_condition` group (Reference Manual R-2020.09, p215).
    pub retention_condition: Option<RetentionCondition>,
    /// `power_cell_type`, as written (`stdcell` or `macro`; Reference Manual R-2020.09, p117).
    pub power_cell_type: Option<Spanned<String>>,
    /// `power_gating_cell`: the name of the power-switch cell (Reference Manual R-2020.09,
    /// p117).
    pub power_gating_cell: Option<Spanned<String>>,
    /// `is_macro_cell` (Reference Manual R-2020.09, p114).
    pub is_macro_cell: Option<bool>,
    /// `is_decap_cell` (User Guide Volume 1, R-2020.09, p112).
    pub is_decap_cell: Option<bool>,
    /// `is_tap_cell` (User Guide Volume 1, R-2020.09, p112).
    pub is_tap_cell: Option<bool>,
    /// `antenna_diode_type`, as written (`power`, `ground` or `power_and_ground`; Reference
    /// Manual R-2020.09, p101).
    pub antenna_diode_type: Option<Spanned<String>>,
    /// The cell-level `dc_current` groups, in file order (User Guide Volume 1, R-2020.09, p475).
    pub dc_current: Vec<DcCurrent>,
    /// The `dynamic_current` groups, in file order (Reference Manual R-2020.09, p147).
    pub dynamic_current: Vec<DynamicCurrent>,
    /// The `intrinsic_parasitic` groups, in file order (Reference Manual R-2020.09, p176).
    pub intrinsic_parasitic: Vec<IntrinsicParasitic>,
    /// The `leakage_current` groups, in file order (Reference Manual R-2020.09, p194).
    pub leakage_current: Vec<LeakageCurrent>,
    /// The `ocv_derate` groups of the cell, in file order (User Guide Volume 1, R-2020.09,
    /// p697).
    pub ocv_derates: Vec<OcvDerate>,
    /// `ocv_derate_group`: the `ocv_derate` group that applies to the cell (User Guide
    /// Volume 1, R-2020.09, p699).
    pub ocv_derate_group: Option<Spanned<String>>,
    /// `ocv_derate_distance_group` (User Guide Volume 1, R-2020.09, p707).
    pub ocv_derate_distance_group: Option<Spanned<String>>,
    /// `ocv_arc_depth` of the cell (User Guide Volume 1, R-2020.09, p699).
    pub ocv_arc_depth: Option<Num>,
    /// The cell group.
    pub span: Span,
}

/// A `retention_condition` group (Reference Manual R-2020.09, p215): when the primary supply is
/// off (`power_down_function`), the control pins must hold `required_condition` for the cell to
/// keep its state. Both are Boolean expressions, as written.
#[derive(Clone, Debug, PartialEq)]
pub struct RetentionCondition {
    /// `power_down_function`.
    pub power_down_function: Option<Spanned<String>>,
    /// `required_condition`.
    pub required_condition: Option<Spanned<String>>,
    /// The group.
    pub span: Span,
}

/// A cell-level `dc_current` group (User Guide Volume 1, R-2020.09, p469 to p471): the steady
/// state current of a coarse-grain switch cell, in the current unit of the file. The table has
/// the local `index_1` and `index_2` when the group gives them.
#[derive(Clone, Debug, PartialEq)]
pub struct DcCurrent {
    /// `related_switch_pin`: the switch pin of the cell.
    pub related_switch_pin: Option<Spanned<String>>,
    /// `related_pg_pin`: the supply pin the current comes from.
    pub related_pg_pin: Option<Spanned<String>>,
    /// `related_internal_pg_pin`: the virtual supply pin that carries the current.
    pub related_internal_pg_pin: Option<Spanned<String>>,
    /// `index_1`, `index_2` and `values`; its template name is the group argument.
    pub table: Table,
    /// The group.
    pub span: Span,
}

/// A `leakage_power` group of a cell (Reference Manual R-2020.09, p141): the leakage while the
/// `when` condition holds, in the leakage power unit of the file.
#[derive(Clone, Debug, PartialEq)]
pub struct LeakageGroup {
    /// The group has a `mode` attribute: it holds for one mode of the cell only.
    pub has_mode: bool,
    /// `when`: the condition on the input pins, as written. `None` when the group has none.
    pub when: Option<String>,
    /// `value`: the leakage power.
    pub value: Num,
    /// `related_pg_pin`: the supply pin the leakage is drawn from.
    pub related_pg_pin: Option<String>,
}

/// A `type` group: the shape of a bus (Reference Manual R-2020.09, p91).
#[derive(Clone, Debug, PartialEq)]
pub struct BusType {
    /// The type name.
    pub name: String,
    /// `base_type`, as written.
    pub base_type: Option<String>,
    /// `data_type`, as written.
    pub data_type: Option<String>,
    /// `bit_width`.
    pub bit_width: Option<Num>,
    /// `bit_from`.
    pub bit_from: Option<Num>,
    /// `bit_to`.
    pub bit_to: Option<Num>,
    /// `downto`.
    pub downto: Option<bool>,
    /// The group.
    pub span: Span,
}

/// Whether a [`Bus`] is a `bus` or a `bundle` group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BusKind {
    /// A `bus` group: its members come from a `type` group.
    Bus,
    /// A `bundle` group: its members are listed in `members`.
    Bundle,
}

/// A `bus` or `bundle` group. Its pin attributes and timing groups are the defaults of every
/// member (`attrs`); a `pin` group inside it holds the values of one member or of a range
/// (`pins`).
#[derive(Clone, Debug, PartialEq)]
pub struct Bus {
    /// Bus or bundle.
    pub kind: BusKind,
    /// The pin attributes and timing groups written directly in the group. Its name is the
    /// bus name.
    pub attrs: Pin,
    /// `bus_type`, for a bus.
    pub bus_type: Option<Spanned<String>>,
    /// `members`, for a bundle.
    pub members: Vec<String>,
    /// The `pin` groups inside, in file order. A name may be a range such as `d[7:0]`.
    pub pins: Vec<Pin>,
    /// The group.
    pub span: Span,
}

/// A `pg_pin` group.
#[derive(Clone, Debug, PartialEq)]
pub struct PgPin {
    /// The pin name.
    pub name: String,
    /// `pg_type`.
    pub pg_type: String,
    /// `voltage_name`: the supply name that `voltage_map` gives a voltage.
    pub voltage_name: Option<String>,
    /// `is_pad`: the supply pin is the pad (Reference Manual R-2020.09, p111).
    pub is_pad: bool,
    /// `pg_function`: the Boolean expression of a virtual or derived supply pin over supply
    /// pins and signal pins, as written (User Guide Volume 1, R-2020.09, p469).
    pub pg_function: Option<Spanned<String>>,
    /// `switch_function`: when a virtual supply pin is switched off, as written (User Guide
    /// Volume 1, R-2020.09, p469).
    pub switch_function: Option<Spanned<String>>,
    /// `related_bias_pin`: the well pin that biases this supply pin (Reference Manual
    /// R-2020.09, p209).
    pub related_bias_pin: Option<Spanned<String>>,
    /// `std_cell_main_rail` (User Guide Volume 1, R-2020.09, p416).
    pub std_cell_main_rail: Option<bool>,
    /// `direction`, as written (`internal` for a supply pin not visible at the cell boundary;
    /// User Guide Volume 1, R-2020.09, p473).
    pub direction: Option<Spanned<String>>,
    /// `permit_power_down`: the supply pin of an isolation cell may be powered down (User
    /// Guide Volume 1, R-2020.09, p441).
    pub permit_power_down: Option<bool>,
    /// The group.
    pub span: Span,
}

/// Whether a [`Seq`] is a flip-flop or a latch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeqKind {
    /// An `ff` group.
    Ff,
    /// A `latch` group.
    Latch,
}

/// An `ff` or `latch` group. For a latch, `enable` fills `clocked_on` and `data_in` fills
/// `next_state`.
#[derive(Clone, Debug, PartialEq)]
pub struct Seq {
    /// Flip-flop or latch.
    pub kind: SeqKind,
    /// The two state variable names.
    pub state: (String, String),
    /// `clocked_on` or `enable`.
    pub clocked_on: Option<Spanned<String>>,
    /// `next_state` or `data_in`.
    pub next_state: Option<Spanned<String>>,
    /// `clear`.
    pub clear: Option<Spanned<String>>,
    /// `preset`.
    pub preset: Option<Spanned<String>>,
    /// `clocked_on_also` of an `ff` (the slave clock of a two-stage flip-flop) or
    /// `enable_also` of a latch (its second enable).
    pub clocked_on_also: Option<Spanned<String>>,
    /// `clear_preset_var1` of an `ff`: the value of the first state variable while `clear` and
    /// `preset` are both active, as written (`L`, `H`, `N`, `T` or `X`).
    pub clear_preset_var1: Option<Spanned<String>>,
    /// `clear_preset_var2` of an `ff`: the same for the second state variable.
    pub clear_preset_var2: Option<Spanned<String>>,
    /// `power_down_function`: when the supply of the state element is off, as written (User
    /// Guide Volume 1, R-2020.09, p487).
    pub power_down_function: Option<Spanned<String>>,
    /// The group.
    pub span: Span,
}

/// A `test_cell` group (Reference Manual R-2020.09, p218 to p222): the `ff` group the cell has
/// in test mode and the test role of its pins. Groups the reader does not use (`ff_bank`,
/// `latch`, `latch_bank`, `statetable`, `bus`, `bundle`) are ignored with a note.
#[derive(Clone, Debug, PartialEq)]
pub struct TestCell {
    /// The `ff` group of the test cell.
    pub ff: Option<Seq>,
    /// The `pin` groups, in file order.
    pub pins: Vec<TestPin>,
    /// The group.
    pub span: Span,
}

/// A `pin` group of a [`TestCell`] (Reference Manual R-2020.09, p219 to p222).
#[derive(Clone, Debug, PartialEq)]
pub struct TestPin {
    /// The pin name.
    pub name: String,
    /// `direction`.
    pub direction: Option<String>,
    /// `function`: for an output, the state variable it shows (`IQ`, `IQ_N`).
    pub function: Option<Spanned<String>>,
    /// `signal_type`.
    pub signal_type: Option<Spanned<SignalType>>,
    /// The group.
    pub span: Span,
}

/// A value of `signal_type` (Reference Manual R-2020.09, p274): the test role of a pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalType {
    /// `test_scan_in`.
    TestScanIn,
    /// `test_scan_in_inverted`.
    TestScanInInverted,
    /// `test_scan_out`.
    TestScanOut,
    /// `test_scan_out_inverted`.
    TestScanOutInverted,
    /// `test_scan_enable`.
    TestScanEnable,
    /// `test_scan_enable_inverted`.
    TestScanEnableInverted,
    /// `test_scan_clock`.
    TestScanClock,
    /// `test_scan_clock_a`.
    TestScanClockA,
    /// `test_scan_clock_b`.
    TestScanClockB,
    /// `test_clock`.
    TestClock,
}

impl SignalType {
    /// The value for the text of a Liberty file, `None` when it is not a value of the reference.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "test_scan_in" => Self::TestScanIn,
            "test_scan_in_inverted" => Self::TestScanInInverted,
            "test_scan_out" => Self::TestScanOut,
            "test_scan_out_inverted" => Self::TestScanOutInverted,
            "test_scan_enable" => Self::TestScanEnable,
            "test_scan_enable_inverted" => Self::TestScanEnableInverted,
            "test_scan_clock" => Self::TestScanClock,
            "test_scan_clock_a" => Self::TestScanClockA,
            "test_scan_clock_b" => Self::TestScanClockB,
            "test_clock" => Self::TestClock,
            _ => return None,
        })
    }
}

/// The attribute of an output pin or bus that our stub views give (`cargo xtask bench corpus`): the
/// inputs that the output reads in the same step. It is no attribute of Liberty: a file that uses
/// it defines it (`define (sc_comb_inputs, pin, string);`), and one that does not has an unknown
/// attribute.
pub const COMB_INPUTS: &str = "sc_comb_inputs";

/// A pin.
#[derive(Clone, Debug, PartialEq)]
pub struct Pin {
    /// The pin name.
    pub name: String,
    /// `direction`.
    pub direction: Option<String>,
    /// `capacitance`.
    pub capacitance: Option<Num>,
    /// `rise_capacitance`.
    pub rise_capacitance: Option<Num>,
    /// `fall_capacitance`.
    pub fall_capacitance: Option<Num>,
    /// `max_transition`.
    pub max_transition: Option<Num>,
    /// `max_capacitance`.
    pub max_capacitance: Option<Num>,
    /// `max_fanout`.
    pub max_fanout: Option<Num>,
    /// `fanout_load`.
    pub fanout_load: Option<Num>,
    /// `clock`.
    pub clock: bool,
    /// `clock_gate_clock_pin`.
    pub clock_gate_clock_pin: Option<bool>,
    /// `clock_gate_enable_pin`.
    pub clock_gate_enable_pin: Option<bool>,
    /// `clock_gate_test_pin`.
    pub clock_gate_test_pin: Option<bool>,
    /// `clock_gate_obs_pin`.
    pub clock_gate_obs_pin: Option<bool>,
    /// `clock_gate_out_pin`.
    pub clock_gate_out_pin: Option<bool>,
    /// `function`.
    pub function: Option<Spanned<String>>,
    /// `signal_type`: the test role of the pin (Reference Manual R-2020.09, p274).
    pub signal_type: Option<Spanned<SignalType>>,
    /// `three_state`.
    pub three_state: Option<Spanned<String>>,
    /// [`COMB_INPUTS`]: the input pins and buses that the output reads in the same step,
    /// separated by white space; empty for an output that reads none.
    pub comb_inputs: Option<Spanned<String>>,
    /// `is_pad`: the pin is the pad (Reference Manual R-2020.09, p255).
    pub is_pad: bool,
    /// `drive_current`, in the current unit of the file (Reference Manual R-2020.09, p238).
    pub drive_current: Option<Num>,
    /// `related_power_pin`: the supply pin that powers this pin.
    pub related_power_pin: Option<String>,
    /// `related_ground_pin`: the ground pin that this pin is referenced to.
    pub related_ground_pin: Option<String>,
    /// `input_voltage`: the name of an `input_voltage` group.
    pub input_voltage: Option<String>,
    /// `output_voltage`: the name of an `output_voltage` group.
    pub output_voltage: Option<String>,
    /// The pin-level threshold attributes.
    pub thresholds: PinThresholds,
    /// `related_bias_pin`: the well pin that biases this pin (Reference Manual R-2020.09,
    /// p213).
    pub related_bias_pin: Option<Spanned<String>>,
    /// `power_down_function`: when the output is off because a supply is off, as written
    /// (Reference Manual R-2020.09, p267). It names supply pins as variables.
    pub power_down_function: Option<Spanned<String>>,
    /// `pg_function` of a virtual supply pin, as written (Reference Manual R-2020.09, p266).
    pub pg_function: Option<Spanned<String>>,
    /// `switch_function`, as written (Reference Manual R-2020.09, p279).
    pub switch_function: Option<Spanned<String>>,
    /// `isolation_cell_enable_pin` (Reference Manual R-2020.09, p259).
    pub isolation_cell_enable_pin: Option<bool>,
    /// `isolation_cell_data_pin` (Reference Manual R-2020.09, p259).
    pub isolation_cell_data_pin: Option<bool>,
    /// `isolation_enable_condition`, as written (Reference Manual R-2020.09, p260).
    pub isolation_enable_condition: Option<Spanned<String>>,
    /// `level_shifter_enable_pin` (Reference Manual R-2020.09, p260).
    pub level_shifter_enable_pin: Option<bool>,
    /// `level_shifter_data_pin` (Reference Manual R-2020.09, p260).
    pub level_shifter_data_pin: Option<bool>,
    /// `input_voltage_range (low, high)` of the pin (User Guide Volume 1, R-2020.09, p410), in
    /// the voltage unit of the file.
    pub input_voltage_range: Option<(Num, Num)>,
    /// `output_voltage_range (low, high)` of the pin (User Guide Volume 1, R-2020.09, p410).
    pub output_voltage_range: Option<(Num, Num)>,
    /// `input_signal_level`: the name of a supply of the library (Reference Manual R-2020.09,
    /// p252).
    pub input_signal_level: Option<Spanned<String>>,
    /// `output_signal_level`: the name of a supply of the library (Reference Manual R-2020.09,
    /// p266).
    pub output_signal_level: Option<Spanned<String>>,
    /// `always_on` of the pin (Reference Manual R-2020.09, p230).
    pub always_on: Option<bool>,
    /// `retention_pin (pin_class, disable_value)`: the class (`restore`, `save` or
    /// `save_restore`) and the value of the pin in normal mode, as written (Reference Manual
    /// R-2020.09, p282).
    pub retention_pin: Option<(Spanned<String>, Spanned<String>)>,
    /// `save_action`, as written (`L`, `H`, `R` or `F`; Reference Manual R-2020.09, p273).
    pub save_action: Option<Spanned<String>>,
    /// `restore_action`, as written (Reference Manual R-2020.09, p270).
    pub restore_action: Option<Spanned<String>>,
    /// `std_cell_main_rail` (Reference Manual R-2020.09, p278).
    pub std_cell_main_rail: Option<bool>,
    /// `antenna_diode_type` of the pin, as written (Reference Manual R-2020.09, p231).
    pub antenna_diode_type: Option<Spanned<String>>,
    /// `power_gating_pin (class, default_level)`, as written (Reference Manual R-2020.09,
    /// p281).
    pub power_gating_pin: Option<(Spanned<String>, Spanned<String>)>,
    /// `permit_power_down` (Reference Manual R-2020.09, p209).
    pub permit_power_down: Option<bool>,
    /// `alive_during_power_up` (Reference Manual R-2020.09, p230).
    pub alive_during_power_up: Option<bool>,
    /// `alive_during_partial_power_down` (Reference Manual R-2020.09, p229).
    pub alive_during_partial_power_down: Option<bool>,
    /// The timing groups.
    pub timing: Vec<Timing>,
    /// The `internal_power` groups, in file order.
    pub internal_power: Vec<InternalPower>,
    /// The `min_pulse_width` groups, in file order.
    pub min_pulse_width: Vec<MinPulseWidth>,
    /// The `minimum_period` groups, in file order.
    pub minimum_period: Vec<MinPeriod>,
    /// The pin-level `receiver_capacitance` groups, in file order (Reference Manual R-2020.09,
    /// p316).
    pub receiver_capacitance: Vec<ReceiverCapacitance>,
    /// The `ccsn_first_stage` groups of an input or inout pin, in file order (Reference Manual
    /// R-2020.09, p283).
    pub ccsn_first_stage: Vec<CcsnStage>,
    /// The `ccsn_last_stage` groups of an output or inout pin (or of a bus), in file order
    /// (Reference Manual R-2020.09, p290).
    pub ccsn_last_stage: Vec<CcsnStage>,
    /// The pin group.
    pub span: Span,
}

/// Which table a timing group holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableKind {
    /// `cell_rise`.
    CellRise,
    /// `cell_fall`.
    CellFall,
    /// `rise_transition`.
    RiseTransition,
    /// `fall_transition`.
    FallTransition,
    /// `rise_constraint`.
    RiseConstraint,
    /// `fall_constraint`.
    FallConstraint,
}

/// A timing group.
#[derive(Clone, Debug, PartialEq)]
pub struct Timing {
    /// `related_pin`, split at white space.
    pub related_pin: Vec<String>,
    /// `timing_type`.
    pub timing_type: Option<String>,
    /// `timing_sense`.
    pub timing_sense: Option<String>,
    /// `when`.
    pub when: Option<String>,
    /// The tables, in file order.
    pub tables: Vec<(TableKind, Table)>,
    /// `output_current_rise`: the current vectors of a rising output.
    pub output_current_rise: Option<OutputCurrent>,
    /// `output_current_fall`: the current vectors of a falling output.
    pub output_current_fall: Option<OutputCurrent>,
    /// `compact_ccs_rise`.
    pub compact_ccs_rise: Option<CompactCcs>,
    /// `compact_ccs_fall`.
    pub compact_ccs_fall: Option<CompactCcs>,
    /// `compact_ccs_retain_rise`.
    pub compact_ccs_retain_rise: Option<CompactCcs>,
    /// `compact_ccs_retain_fall`.
    pub compact_ccs_retain_fall: Option<CompactCcs>,
    /// The `receiver_capacitance1_*` and `receiver_capacitance2_*` groups given directly in the
    /// timing group (Reference Manual R-2020.09, p365).
    pub receiver_tables: ReceiverTables,
    /// The `receiver_capacitance` groups of the timing group, in file order (User Guide
    /// Volume 1, R-2020.09, p538).
    pub receiver_capacitance: Vec<ReceiverCapacitance>,
    /// The `ccsn_first_stage` groups of the timing group, in file order (User Guide Volume 1,
    /// R-2020.09, p642).
    pub ccsn_first_stage: Vec<CcsnStage>,
    /// The `ccsn_last_stage` groups of the timing group, in file order (User Guide Volume 1,
    /// R-2020.09, p652).
    pub ccsn_last_stage: Vec<CcsnStage>,
    /// The statistical tables (`ocv_sigma_*`, `ocv_mean_shift_*`, `ocv_skewness_*`,
    /// `ocv_std_dev_*`) of the timing group, in file order (User Guide Volume 1, R-2020.09,
    /// p705 and p722).
    pub ocv_tables: Vec<OcvTable>,
    /// `ocv_arc_depth` of the timing group; it overrides the cell and library value (User Guide
    /// Volume 1, R-2020.09, p699).
    pub ocv_arc_depth: Option<Num>,
    /// `sdf_cond`: the condition of the arc in the syntax of the Standard Delay Format, as
    /// written (Reference Manual R-2020.09, p320 and p327).
    pub sdf_cond: Option<Spanned<String>>,
    /// `sdf_cond_start`: the timing-check condition of the start event, as written (Reference
    /// Manual R-2020.09, p320 and p327).
    pub sdf_cond_start: Option<Spanned<String>>,
    /// `sdf_cond_end`: the timing-check condition of the end event, as written (Reference
    /// Manual R-2020.09, p320 and p327).
    pub sdf_cond_end: Option<Spanned<String>>,
    /// `sdf_edges`: which events of a timing check carry an edge (Reference Manual R-2020.09,
    /// p320 and p328). `None` when the group does not give it; the published default is
    /// `noedge`.
    pub sdf_edges: Option<Spanned<SdfEdges>>,
    /// The timing group.
    pub span: Span,
}

/// The values of `sdf_edges` (Reference Manual R-2020.09, p328): the events of a timing check
/// that carry an edge specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SdfEdges {
    /// `noedge`: no event has an edge (the published default).
    NoEdge,
    /// `start_edge`: the start event has an edge.
    StartEdge,
    /// `end_edge`: the end event has an edge.
    EndEdge,
    /// `both_edges`: both events have an edge.
    BothEdges,
}

impl SdfEdges {
    /// Every value, in the order of the reference.
    pub const ALL: [SdfEdges; 4] = [
        SdfEdges::NoEdge,
        SdfEdges::StartEdge,
        SdfEdges::EndEdge,
        SdfEdges::BothEdges,
    ];

    /// The value of a word of the reference; `None` for any other word.
    #[must_use]
    pub fn parse(word: &str) -> Option<SdfEdges> {
        Some(match word {
            "noedge" => SdfEdges::NoEdge,
            "start_edge" => SdfEdges::StartEdge,
            "end_edge" => SdfEdges::EndEdge,
            "both_edges" => SdfEdges::BothEdges,
            _ => return None,
        })
    }

    /// The word of the reference.
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            SdfEdges::NoEdge => "noedge",
            SdfEdges::StartEdge => "start_edge",
            SdfEdges::EndEdge => "end_edge",
            SdfEdges::BothEdges => "both_edges",
        }
    }
}

/// A `min_pulse_width` group of a pin (Reference Manual R-2020.09, p311 to p313): the least
/// width of a pulse on the pin, in the time unit of the file, with the condition that enables
/// the check. The `mode` attribute is not read.
#[derive(Clone, Debug, PartialEq)]
pub struct MinPulseWidth {
    /// `constraint_high`: the least width of a high pulse.
    pub constraint_high: Option<Num>,
    /// `constraint_low`: the least width of a low pulse.
    pub constraint_low: Option<Num>,
    /// `when`: the enabling condition, as written.
    pub when: Option<Spanned<String>>,
    /// `sdf_cond`: the enabling condition in SDF syntax, as written (p313).
    pub sdf_cond: Option<Spanned<String>>,
    /// The group.
    pub span: Span,
}

/// A `minimum_period` group of a pin (Reference Manual R-2020.09, p314 and p315): the least
/// period of the clock on the pin, in the time unit of the file, with the condition that
/// enables the check. The `mode` attribute is not read.
#[derive(Clone, Debug, PartialEq)]
pub struct MinPeriod {
    /// `constraint`: the least period.
    pub constraint: Option<Num>,
    /// `when`: the enabling condition, as written.
    pub when: Option<Spanned<String>>,
    /// `sdf_cond`: the enabling condition in SDF syntax, as written (p315).
    pub sdf_cond: Option<Spanned<String>>,
    /// The group.
    pub span: Span,
}

/// An `output_current_rise` or `output_current_fall` group (Reference Manual R-2020.09, p363):
/// the current vectors of a CCS driver model, in file order.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputCurrent {
    /// The group argument, when the group has one.
    pub name: Option<String>,
    /// The `vector` groups.
    pub vectors: Vec<CurrentVector>,
    /// The group.
    pub span: Span,
}

/// A `vector` group of a CCS group (Reference Manual R-2020.09, p155, p284 and p364; User Guide
/// Volume 1, R-2020.09, p534): `output_current_rise` and `output_current_fall` (the current for
/// one input slew and one output load), `output_voltage_rise` and `output_voltage_fall`,
/// `propagated_noise_low` and `propagated_noise_high` (the voltage of a noise stage) and
/// `pg_current` (the current of a supply pin). Each index holds one number, except the one for
/// the time, which holds the times; the units are those of the file.
#[derive(Clone, Debug, PartialEq)]
pub struct CurrentVector {
    /// The group argument: the name of the template.
    pub template: Option<String>,
    /// `reference_time`: the time the input crosses its delay threshold.
    pub reference_time: Option<Spanned<Num>>,
    /// `index_1`.
    pub index_1: Option<Vec<Num>>,
    /// `index_2`.
    pub index_2: Option<Vec<Num>>,
    /// `index_3`.
    pub index_3: Option<Vec<Num>>,
    /// `index_4`, given by the vectors of `propagated_noise_*` and `pg_current`.
    pub index_4: Option<Vec<Num>>,
    /// `index_output`: the output pin whose load is swept, in a sparse table of `pg_current`
    /// (Reference Manual R-2020.09, p156).
    pub index_output: Option<Spanned<String>>,
    /// `values`.
    pub values: Vec<Num>,
    /// The group.
    pub span: Span,
}

/// A `compact_ccs_rise`, `compact_ccs_fall`, `compact_ccs_retain_rise` or
/// `compact_ccs_retain_fall` group (Reference Manual R-2020.09, p352 to p354). `values` holds
/// one row for each argument of the attribute; the curve parameters of a row are named by
/// `index_3` of the template. `index_1` to `index_3` are given by the retain groups only.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactCcs {
    /// The group argument: the name of a `compact_lut_template`.
    pub template: String,
    /// `base_curves_group`.
    pub base_curves_group: Option<Spanned<String>>,
    /// `index_1`.
    pub index_1: Option<Vec<Num>>,
    /// `index_2`.
    pub index_2: Option<Vec<Num>>,
    /// `index_3`: the parameter names.
    pub index_3: Option<Vec<String>>,
    /// `values`, one row for each argument.
    pub values: Vec<Vec<Num>>,
    /// The group.
    pub span: Span,
}

/// A `receiver_capacitance` group of a pin or a timing group (User Guide Volume 1, R-2020.09,
/// p537 to p541): the receiver capacitance of the two-segment model for one input state.
#[derive(Clone, Debug, PartialEq)]
pub struct ReceiverCapacitance {
    /// `when`: the input state the group holds for.
    pub when: Option<Spanned<String>>,
    /// `char_when`: the input state it was characterized at.
    pub char_when: Option<Spanned<String>>,
    /// `char_when_rise`.
    pub char_when_rise: Option<Spanned<String>>,
    /// `char_when_fall`.
    pub char_when_fall: Option<Spanned<String>>,
    /// `mode (mode_name, mode_value)`.
    pub mode: Option<(Spanned<String>, Spanned<String>)>,
    /// The four tables.
    pub tables: ReceiverTables,
    /// The group.
    pub span: Span,
}

/// The four tables of the two-segment receiver model: the capacitance of the first and the
/// second segment of a rising and of a falling input.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReceiverTables {
    /// `receiver_capacitance1_rise`.
    pub rise1: Option<ReceiverTable>,
    /// `receiver_capacitance1_fall`.
    pub fall1: Option<ReceiverTable>,
    /// `receiver_capacitance2_rise`.
    pub rise2: Option<ReceiverTable>,
    /// `receiver_capacitance2_fall`.
    pub fall2: Option<ReceiverTable>,
}

/// One table of the receiver model: zero, one or two axes (User Guide Volume 1, R-2020.09,
/// p539), in the capacitance unit of the file.
#[derive(Clone, Debug, PartialEq)]
pub struct ReceiverTable {
    /// The group argument: the name of a `lu_table_template`, when the group has one.
    pub template: Option<String>,
    /// `index_1`.
    pub index_1: Option<Vec<Num>>,
    /// `index_2`.
    pub index_2: Option<Vec<Num>>,
    /// `values`.
    pub values: Vec<Num>,
    /// The group.
    pub span: Span,
}

/// An `internal_power` group of a pin (Reference Manual R-2020.09, p296). The tables hold the file's
/// numbers as written; the unit is not converted here. A table the group does not have is
/// `None`.
#[derive(Clone, Debug, PartialEq)]
pub struct InternalPower {
    /// `related_pin`, split at white space. Empty when the group has none; the group is kept.
    pub related_pin: Vec<String>,
    /// `when`: the condition, as written.
    pub when: Option<String>,
    /// `related_pg_pin`: the supply pin the power is drawn from.
    pub related_pg_pin: Option<String>,
    /// `rise_power`: the energy of a rising output.
    pub rise: Option<Table>,
    /// `fall_power`: the energy of a falling output.
    pub fall: Option<Table>,
    /// `power`: the table that holds for both edges.
    pub power: Option<Table>,
    /// The group.
    pub span: Span,
}

/// A lookup table.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    /// The template name (the group argument).
    pub template: String,
    /// The local `index_1`, `index_2`; empty when the table uses its template's indices.
    pub index: Vec<Vec<Num>>,
    /// `values`, row-major.
    pub values: Vec<Num>,
    /// The table group.
    pub span: Span,
}

/// A `dc_current_template` group (Reference Manual R-2020.09, p56): the axes of the DC current
/// table of a noise stage.
#[derive(Clone, Debug, PartialEq)]
pub struct DcCurrentTemplate {
    /// The template name.
    pub name: String,
    /// `variable_1` to `variable_3`, in order.
    pub variables: Vec<String>,
    /// `index_1` to `index_3`, in order.
    pub index: Vec<Vec<Num>>,
    /// The group.
    pub span: Span,
}

/// A `ccsn_first_stage` or `ccsn_last_stage` group (Reference Manual R-2020.09, p283 to p290;
/// User Guide Volume 1, R-2020.09, p641): the CCS noise model of one stage of a
/// channel-connected block. A value the group does not give is `None`; the references give
/// defaults for `is_needed` and `is_pass_gate` that the reader does not apply.
#[derive(Clone, Debug, PartialEq)]
pub struct CcsnStage {
    /// `is_needed`.
    pub is_needed: Option<bool>,
    /// `is_inverting`.
    pub is_inverting: Option<bool>,
    /// `is_pass_gate` (User Guide Volume 1, R-2020.09, p656).
    pub is_pass_gate: Option<bool>,
    /// `stage_type`: `pull_up`, `pull_down` or `both`.
    pub stage_type: Option<Spanned<String>>,
    /// `miller_cap_rise`, in the capacitance unit of the file.
    pub miller_cap_rise: Option<Num>,
    /// `miller_cap_fall`.
    pub miller_cap_fall: Option<Num>,
    /// `related_ccb_node`: the circuit node of the characterization.
    pub related_ccb_node: Option<Spanned<String>>,
    /// `when`: the condition the data holds for.
    pub when: Option<Spanned<String>>,
    /// `mode (mode_name, mode_value)`.
    pub mode: Option<(Spanned<String>, Spanned<String>)>,
    /// `input_signal_level`, in a last stage.
    pub input_signal_level: Option<Spanned<String>>,
    /// `output_signal_level`, in a first stage.
    pub output_signal_level: Option<Spanned<String>>,
    /// `dc_current`: the table of the current over the input and the output voltage; its
    /// template name is the group argument.
    pub dc_current: Option<Table>,
    /// `output_voltage_rise`.
    pub output_voltage_rise: Option<VectorGroup>,
    /// `output_voltage_fall`.
    pub output_voltage_fall: Option<VectorGroup>,
    /// `propagated_noise_low`.
    pub propagated_noise_low: Option<VectorGroup>,
    /// `propagated_noise_high`.
    pub propagated_noise_high: Option<VectorGroup>,
    /// The group.
    pub span: Span,
}

/// A group that holds `vector` groups only: `output_voltage_rise`, `output_voltage_fall`,
/// `propagated_noise_low` or `propagated_noise_high` (Reference Manual R-2020.09, p289).
#[derive(Clone, Debug, PartialEq)]
pub struct VectorGroup {
    /// The `vector` groups, in file order.
    pub vectors: Vec<CurrentVector>,
    /// The group.
    pub span: Span,
}

/// A `dynamic_current` group (Reference Manual R-2020.09, p147 to p157; CCS power guide): the
/// supply current waveforms of the cell while the inputs given by `related_inputs` switch.
#[derive(Clone, Debug, PartialEq)]
pub struct DynamicCurrent {
    /// `when`: the state of the cell the data holds for.
    pub when: Option<Spanned<String>>,
    /// `related_inputs`: the input pins, as written.
    pub related_inputs: Option<Spanned<String>>,
    /// `related_outputs`: the output pins, as written. Without it the group describes an event
    /// that does not reach an output.
    pub related_outputs: Option<Spanned<String>>,
    /// `typical_capacitances`: the fixed load of each pin of `related_outputs`, in the
    /// capacitance unit of the file.
    pub typical_capacitances: Option<Vec<Num>>,
    /// The `switching_group` groups, in file order.
    pub switching_groups: Vec<SwitchingGroup>,
    /// The group.
    pub span: Span,
}

/// A `switching_group` group of a `dynamic_current` group (Reference Manual R-2020.09, p150).
#[derive(Clone, Debug, PartialEq)]
pub struct SwitchingGroup {
    /// `input_switching_condition`: `rise` or `fall`.
    pub input_switching_condition: Option<Spanned<String>>,
    /// `output_switching_condition`: `rise` or `fall` for each output of `related_outputs`.
    pub output_switching_condition: Vec<Spanned<String>>,
    /// `min_input_switching_count`.
    pub min_input_switching_count: Option<u32>,
    /// `max_input_switching_count`.
    pub max_input_switching_count: Option<u32>,
    /// The `pg_current` groups, in file order.
    pub pg_currents: Vec<PgCurrent>,
    /// The group.
    pub span: Span,
}

/// A `pg_current` group of a `switching_group` (Reference Manual R-2020.09, p153): the current
/// waveforms of one supply pin, in the current unit of the file.
#[derive(Clone, Debug, PartialEq)]
pub struct PgCurrent {
    /// The group argument: the supply pin.
    pub pg_pin: String,
    /// The `vector` groups, in file order.
    pub vectors: Vec<CurrentVector>,
    /// The `compact_ccs_power` groups, in file order.
    pub compact_ccs_power: Vec<CompactCcsPower>,
    /// The group.
    pub span: Span,
}

/// An index of a `compact_ccs_power` group: numbers, or the names of the curve parameters
/// (Reference Manual R-2020.09, p154).
#[derive(Clone, Debug, PartialEq)]
pub enum IndexList {
    /// Numbers.
    Numbers(Vec<Num>),
    /// Names, such as `init_time, init_current`.
    Names(Vec<String>),
}

/// A `compact_ccs_power` group (Reference Manual R-2020.09, p153 to p155). `values` holds one
/// row for each argument; the rows may differ in length. The index of the curve parameters is
/// the one that holds names.
#[derive(Clone, Debug, PartialEq)]
pub struct CompactCcsPower {
    /// The group argument: the name of a `pg_current_template`.
    pub template: String,
    /// `base_curves_group`.
    pub base_curves_group: Option<Spanned<String>>,
    /// `index_output`.
    pub index_output: Option<Spanned<String>>,
    /// `index_1`.
    pub index_1: Option<IndexList>,
    /// `index_2`.
    pub index_2: Option<IndexList>,
    /// `index_3`.
    pub index_3: Option<IndexList>,
    /// `index_4`.
    pub index_4: Option<IndexList>,
    /// `values`, one row for each argument.
    pub values: Vec<Vec<Num>>,
    /// The group.
    pub span: Span,
}

/// An `intrinsic_parasitic` group (Reference Manual R-2020.09, p176 to p182; CCS power guide
/// p13): the state-dependent intrinsic capacitance and resistance of a cell. A group without
/// `when` is the default state.
#[derive(Clone, Debug, PartialEq)]
pub struct IntrinsicParasitic {
    /// `when`.
    pub when: Option<Spanned<String>>,
    /// `reference_pg_pin`.
    pub reference_pg_pin: Option<Spanned<String>>,
    /// `mode (mode_name, mode_value)`.
    pub mode: Option<(Spanned<String>, Spanned<String>)>,
    /// The `intrinsic_capacitance` groups, in file order.
    pub intrinsic_capacitance: Vec<IntrinsicCapacitance>,
    /// The `intrinsic_resistance` groups, in file order.
    pub intrinsic_resistance: Vec<IntrinsicResistance>,
    /// The `total_capacitance` groups, in file order.
    pub total_capacitance: Vec<TotalCapacitance>,
    /// The group.
    pub span: Span,
}

/// An `intrinsic_capacitance` group (Reference Manual R-2020.09, p178).
#[derive(Clone, Debug, PartialEq)]
pub struct IntrinsicCapacitance {
    /// The group argument: the supply pin.
    pub pg_pin: String,
    /// `value`.
    pub value: Option<Num>,
    /// `reference_pg_pin`.
    pub reference_pg_pin: Option<Spanned<String>>,
    /// `lut_values`: the value over the supply voltage.
    pub lut_values: Option<LutValues>,
    /// The group.
    pub span: Span,
}

/// An `intrinsic_resistance` group (Reference Manual R-2020.09, p180).
#[derive(Clone, Debug, PartialEq)]
pub struct IntrinsicResistance {
    /// The group argument: the supply pin.
    pub pg_pin: String,
    /// `related_output`: the output pin.
    pub related_output: Option<Spanned<String>>,
    /// `value`.
    pub value: Option<Num>,
    /// `reference_pg_pin`.
    pub reference_pg_pin: Option<Spanned<String>>,
    /// `lut_values`: the value over the supply voltage.
    pub lut_values: Option<LutValues>,
    /// The group.
    pub span: Span,
}

/// A `total_capacitance` group (Reference Manual R-2020.09, p182): the capacitance of a macro
/// cell on one supply net.
#[derive(Clone, Debug, PartialEq)]
pub struct TotalCapacitance {
    /// The group argument: the supply pin.
    pub pg_pin: String,
    /// `value`.
    pub value: Option<Num>,
    /// The group.
    pub span: Span,
}

/// A `lut_values` group (Reference Manual R-2020.09, p179; CCS power guide p13): values over the
/// supply voltages of `index_1`.
#[derive(Clone, Debug, PartialEq)]
pub struct LutValues {
    /// The group argument: the template name.
    pub template: String,
    /// `index_1`.
    pub index_1: Option<Vec<Num>>,
    /// `values`.
    pub values: Vec<Num>,
    /// The group.
    pub span: Span,
}

/// A `leakage_current` group (Reference Manual R-2020.09, p194; CCS power guide p10): the
/// steady state current of a cell in one state, in the current unit of the file. A group
/// without `when` is the default state.
#[derive(Clone, Debug, PartialEq)]
pub struct LeakageCurrent {
    /// `when`.
    pub when: Option<Spanned<String>>,
    /// `value`: the current of a cell with one supply pin.
    pub value: Option<Num>,
    /// `mode (mode_name, mode_value)`.
    pub mode: Option<(Spanned<String>, Spanned<String>)>,
    /// The `pg_current` groups, in file order.
    pub pg_currents: Vec<LeakagePgCurrent>,
    /// The `gate_leakage` groups, in file order.
    pub gate_leakage: Vec<GateLeakage>,
    /// The group.
    pub span: Span,
}

/// A `pg_current` group of a `leakage_current` group (Reference Manual R-2020.09, p196).
#[derive(Clone, Debug, PartialEq)]
pub struct LeakagePgCurrent {
    /// The group argument: the supply pin.
    pub pg_pin: String,
    /// `value`.
    pub value: Option<Num>,
    /// The group.
    pub span: Span,
}

/// A `gate_leakage` group (Reference Manual R-2020.09, p197; CCS power guide p10): the current
/// into one input pin, in the current unit of the file. `input_low_value` and `input_high_value`
/// are the attributes of the Reference Manual; `zero_value` and `one_value` are those of the CCS
/// power guide, for an input pulled low and for an input driven high.
#[derive(Clone, Debug, PartialEq)]
pub struct GateLeakage {
    /// The group argument: the input pin.
    pub pin: String,
    /// `input_low_value`.
    pub input_low_value: Option<Num>,
    /// `input_high_value`.
    pub input_high_value: Option<Num>,
    /// `zero_value`.
    pub zero_value: Option<Num>,
    /// `one_value`.
    pub one_value: Option<Num>,
    /// The group.
    pub span: Span,
}

/// A variable of an `ocv_table_template` group (User Guide Volume 1, R-2020.09, p697).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OcvVariable {
    /// `path_depth`: the number of cells in a path.
    PathDepth,
    /// `path_distance`: the distance a path spans, in the distance unit of the library.
    PathDistance,
}

/// An `ocv_table_template` group (User Guide Volume 1, R-2020.09, p697 and p707): the axes of an
/// `ocv_derate_factors` table.
#[derive(Clone, Debug, PartialEq)]
pub struct OcvTableTemplate {
    /// The template name.
    pub name: String,
    /// `variable_1`; always given in a library that reads without errors (`LIB0018`).
    pub variable_1: Option<OcvVariable>,
    /// `variable_2`, optional.
    pub variable_2: Option<OcvVariable>,
    /// `index_1`.
    pub index_1: Option<Vec<Num>>,
    /// `index_2`.
    pub index_2: Option<Vec<Num>>,
    /// The group.
    pub span: Span,
}

/// An `ocv_derate` group (User Guide Volume 1, R-2020.09, p697): a set of derating tables.
#[derive(Clone, Debug, PartialEq)]
pub struct OcvDerate {
    /// The group name.
    pub name: String,
    /// The `ocv_derate_factors` groups, in file order; at least one.
    pub factors: Vec<OcvDerateFactors>,
    /// The group.
    pub span: Span,
}

/// `rf_type` of an `ocv_derate_factors` group (User Guide Volume 1, R-2020.09, p698).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OcvRf {
    /// `rise`.
    Rise,
    /// `fall`.
    Fall,
    /// `rise_and_fall`.
    RiseAndFall,
}

/// `derate_type` of an `ocv_derate_factors` group (User Guide Volume 1, R-2020.09, p698).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OcvDerateType {
    /// `early`.
    Early,
    /// `late`.
    Late,
}

/// `path_type` of an `ocv_derate_factors` group (User Guide Volume 1, R-2020.09, p698).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OcvPath {
    /// `clock`.
    Clock,
    /// `data`.
    Data,
    /// `clock_and_data`.
    ClockAndData,
}

/// An `ocv_derate_factors` group (User Guide Volume 1, R-2020.09, p698): a table of derating
/// factors. The group argument names an `ocv_table_template`; it may name none that exists (the
/// manual's scalar tables are written `ocv_derate_factors (scalar)`), so the reader does not look
/// it up. A group that gives indices has its value count checked (`LIB0009`).
#[derive(Clone, Debug, PartialEq)]
pub struct OcvDerateFactors {
    /// The group argument.
    pub template: String,
    /// `rf_type`; always given in a library that reads without errors (`LIB0018`).
    pub rf_type: Option<OcvRf>,
    /// `derate_type`; always given in a library that reads without errors.
    pub derate_type: Option<OcvDerateType>,
    /// `path_type`; always given in a library that reads without errors.
    pub path_type: Option<OcvPath>,
    /// `index_1`.
    pub index_1: Option<Vec<Num>>,
    /// `index_2`.
    pub index_2: Option<Vec<Num>>,
    /// `values`, row-major.
    pub values: Vec<Num>,
    /// The group.
    pub span: Span,
}

/// The kind of statistic of a variation table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OcvStat {
    /// `ocv_sigma_*`: the variation at one sigma (User Guide Volume 1, R-2020.09, p708).
    Sigma,
    /// `ocv_mean_shift_*`: the offset of the mean from the nominal value (p722 to p725).
    MeanShift,
    /// `ocv_skewness_*`: the skewness of the distribution (p722 to p725).
    Skewness,
    /// `ocv_std_dev_*`: the standard deviation of the distribution (p722 to p725).
    StdDev,
}

/// The nominal table a variation table belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OcvArc {
    /// `*_cell_rise`.
    CellRise,
    /// `*_cell_fall`.
    CellFall,
    /// `*_rise_transition`.
    RiseTransition,
    /// `*_fall_transition`.
    FallTransition,
    /// `*_rise_constraint`.
    RiseConstraint,
    /// `*_fall_constraint`.
    FallConstraint,
    /// `*_retaining_rise`.
    RetainingRise,
    /// `*_retaining_fall`.
    RetainingFall,
    /// `*_retain_rise_slew`.
    RetainRiseSlew,
    /// `*_retain_fall_slew`.
    RetainFallSlew,
}

/// `sigma_type` of a sigma table (Reference Manual R-2020.09, p357): the arrival time the table
/// applies to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SigmaType {
    /// `early`.
    Early,
    /// `late`.
    Late,
    /// `early_and_late`.
    EarlyAndLate,
}

/// A variation table of a timing group (`ocv_sigma_*`, `ocv_mean_shift_*`, `ocv_skewness_*` or
/// `ocv_std_dev_*`): a lookup table of one to three indices or a scalar (User Guide Volume 1,
/// R-2020.09, p705 to p708 and p722 to p725). The axes come from the template named by the group argument or
/// from the indices the group gives; a group with its own indices has its value count checked
/// (`LIB0009`).
#[derive(Clone, Debug, PartialEq)]
pub struct OcvTable {
    /// Which statistic.
    pub stat: OcvStat,
    /// Which nominal table it belongs to.
    pub arc: OcvArc,
    /// `sigma_type`; `None` means `early_and_late`, the published default (Reference Manual
    /// R-2020.09, p357). Only the sigma tables of delays, transitions and retain arcs have it.
    pub sigma_type: Option<Spanned<SigmaType>>,
    /// The template name, the local indices, the values and the span.
    pub table: Table,
}
