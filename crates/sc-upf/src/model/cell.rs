//! The power-management cell definitions of Clause 7 (7.2 to 7.7). They only say what a library
//! cell is; the cell and its pins are not checked against the library here (the library is read
//! elsewhere). Pin and cell names are kept as written. The expressions are kept as text, see
//! [`Expr`].

use super::strategy::Trigger;
use super::supply::Real;
use crate::expr::Expr;

/// `{input_pin output_pin [enable_pin]}` of `-pin_groups` (7.4, 7.5).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PinGroup {
    /// The data input pin.
    pub input: String,
    /// The data output pin.
    pub output: String,
    /// The enable pin of the path, if it has one.
    pub enable: Option<String>,
}

/// `define_always_on_cell` (7.2).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AlwaysOnCell {
    /// `-cells`.
    pub cells: Vec<String>,
    /// `-power`.
    pub power: String,
    /// `-ground`.
    pub ground: String,
    /// `-power_switchable`.
    pub power_switchable: Option<String>,
    /// `-ground_switchable`.
    pub ground_switchable: Option<String>,
    /// `-isolated_pins`: the pin lists, in order.
    pub isolated_pins: Option<Vec<Vec<String>>>,
    /// `-enable`: one entry per pin list; `None` for the empty string (no control signal).
    pub enable: Option<Vec<Option<Expr>>>,
}

/// `-type` of `define_diode_clamp`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClampType {
    /// A power clamp diode (the default).
    Power,
    /// A ground clamp diode.
    Ground,
    /// Both.
    Both,
}

/// `define_diode_clamp` (7.3).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DiodeClamp {
    /// `-cells`.
    pub cells: Vec<String>,
    /// `-data_pins`.
    pub data_pins: Vec<String>,
    /// `-type`; the default is power.
    pub clamp_type: Option<ClampType>,
    /// `-power`.
    pub power: Option<String>,
    /// `-ground`.
    pub ground: Option<String>,
}

impl DiodeClamp {
    /// The type with the default of 7.3.
    #[must_use]
    pub fn clamp_type(&self) -> ClampType {
        self.clamp_type.unwrap_or(ClampType::Power)
    }
}

/// `high` or `low`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// `high`.
    High,
    /// `low`.
    Low,
}

/// `-no_enable <high | low | hold>`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoEnable {
    /// The output is 1 when the supply is down.
    High,
    /// The output is 0.
    Low,
    /// The output holds its value.
    Hold,
}

/// `-valid_location` of `define_isolation_cell`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum IsolationLocation {
    /// `source`.
    Source,
    /// `sink` (the default).
    Sink,
    /// `on`.
    On,
    /// `off`.
    Off,
    /// `any`.
    Any,
}

/// `define_isolation_cell` (7.4).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct IsolationCell {
    /// `-cells`.
    pub cells: Vec<String>,
    /// `-power`.
    pub power: Option<String>,
    /// `-ground`.
    pub ground: Option<String>,
    /// `-enable`.
    pub enable: Option<String>,
    /// `-clamp_cell`.
    pub clamp_cell: Option<Level>,
    /// `-pin_groups`.
    pub pin_groups: Option<Vec<PinGroup>>,
    /// `-no_enable`.
    pub no_enable: Option<NoEnable>,
    /// `-always_on_pins`.
    pub always_on_pins: Option<Vec<String>>,
    /// `-aux_enables`, in order.
    pub aux_enables: Option<Vec<String>>,
    /// `-power_switchable`.
    pub power_switchable: Option<String>,
    /// `-ground_switchable`.
    pub ground_switchable: Option<String>,
    /// `-valid_location`; the default is sink.
    pub valid_location: Option<IsolationLocation>,
    /// `-non_dedicated`.
    pub non_dedicated: bool,
}

impl IsolationCell {
    /// The location with the default of 7.4.
    #[must_use]
    pub fn valid_location(&self) -> IsolationLocation {
        self.valid_location.unwrap_or(IsolationLocation::Sink)
    }
}

/// `-direction` of `define_level_shifter_cell`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShiftDirection {
    /// `low_to_high` (the default).
    LowToHigh,
    /// `high_to_low`.
    HighToLow,
    /// `both`.
    Both,
}

/// `-valid_location` of `define_level_shifter_cell`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShifterLocation {
    /// `source`.
    Source,
    /// `sink` (the default).
    Sink,
    /// `either`.
    Either,
    /// `any`.
    Any,
}

/// `{lower upper}` of a voltage range.
pub type Range = (Real, Real);

/// `define_level_shifter_cell` (7.5).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LevelShifterCell {
    /// `-cells`.
    pub cells: Vec<String>,
    /// `-input_voltage_range`.
    pub input_voltage_range: Option<Vec<Range>>,
    /// `-output_voltage_range`.
    pub output_voltage_range: Option<Vec<Range>>,
    /// `-ground_input_voltage_range`.
    pub ground_input_voltage_range: Option<Vec<Range>>,
    /// `-ground_output_voltage_range`.
    pub ground_output_voltage_range: Option<Vec<Range>>,
    /// `-direction`; the default is low to high.
    pub direction: Option<ShiftDirection>,
    /// `-input_power_pin`.
    pub input_power_pin: Option<String>,
    /// `-output_power_pin`.
    pub output_power_pin: Option<String>,
    /// `-input_ground_pin`.
    pub input_ground_pin: Option<String>,
    /// `-output_ground_pin`.
    pub output_ground_pin: Option<String>,
    /// `-ground`.
    pub ground: Option<String>,
    /// `-power`.
    pub power: Option<String>,
    /// `-enable`.
    pub enable: Option<String>,
    /// `-pin_groups`.
    pub pin_groups: Option<Vec<PinGroup>>,
    /// `-valid_location`; the default is sink.
    pub valid_location: Option<ShifterLocation>,
    /// `-bypass_enable`.
    pub bypass_enable: Option<Expr>,
    /// `-multi_stage`: the stage this definition is for, from 1.
    pub multi_stage: Option<u32>,
}

impl LevelShifterCell {
    /// The direction with the default of 7.5.
    #[must_use]
    pub fn direction(&self) -> ShiftDirection {
        self.direction.unwrap_or(ShiftDirection::LowToHigh)
    }

    /// The location with the default of 7.5.
    #[must_use]
    pub fn valid_location(&self) -> ShifterLocation {
        self.valid_location.unwrap_or(ShifterLocation::Sink)
    }
}

/// `-type` of `define_power_switch_cell`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchType {
    /// `footer`: cuts the ground side.
    Footer,
    /// `header`: cuts the power side.
    Header,
}

/// `define_power_switch_cell` (7.6).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PowerSwitchCell {
    /// `-cells`.
    pub cells: Vec<String>,
    /// `-type`.
    pub switch_type: SwitchType,
    /// `-stage_1_enable`.
    pub stage_1_enable: Expr,
    /// `-stage_1_output`.
    pub stage_1_output: Option<Expr>,
    /// `-power_switchable`.
    pub power_switchable: Option<String>,
    /// `-power`.
    pub power: Option<String>,
    /// `-ground_switchable`.
    pub ground_switchable: Option<String>,
    /// `-ground`.
    pub ground: Option<String>,
    /// `-stage_2_enable`.
    pub stage_2_enable: Option<Expr>,
    /// `-stage_2_output`.
    pub stage_2_output: Option<Expr>,
    /// `-always_on_pins`, in order.
    pub always_on_pins: Option<Vec<String>>,
    /// `-gate_bias_pin`.
    pub gate_bias_pin: Option<String>,
}

/// `define_retention_cell` (7.7).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct RetentionCell {
    /// `-cells`.
    pub cells: Vec<String>,
    /// `-power`.
    pub power: String,
    /// `-ground`.
    pub ground: String,
    /// `-cell_type`.
    pub cell_type: Option<String>,
    /// `-always_on_pins`.
    pub always_on_pins: Option<Vec<String>>,
    /// `-restore_function {pin level}`.
    pub restore_function: Option<(String, Trigger)>,
    /// `-save_function {pin level}`.
    pub save_function: Option<(String, Trigger)>,
    /// `-restore_check`.
    pub restore_check: Option<Expr>,
    /// `-save_check`.
    pub save_check: Option<Expr>,
    /// `-retention_check`.
    pub retention_check: Option<Expr>,
    /// `-hold_check`.
    pub hold_check: Option<Vec<String>>,
    /// `-always_on_components`.
    pub always_on_components: Option<Vec<String>>,
    /// `-power_switchable`.
    pub power_switchable: Option<String>,
    /// `-ground_switchable`.
    pub ground_switchable: Option<String>,
}

/// A cell definition command of Clause 7.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum CellDef {
    /// `define_always_on_cell`.
    AlwaysOn(AlwaysOnCell),
    /// `define_diode_clamp`.
    DiodeClamp(DiodeClamp),
    /// `define_isolation_cell`.
    Isolation(IsolationCell),
    /// `define_level_shifter_cell`.
    LevelShifter(LevelShifterCell),
    /// `define_power_switch_cell`.
    PowerSwitch(PowerSwitchCell),
    /// `define_retention_cell`.
    Retention(RetentionCell),
}

impl CellDef {
    /// The name of the command.
    #[must_use]
    pub fn command(&self) -> &'static str {
        match self {
            CellDef::AlwaysOn(_) => "define_always_on_cell",
            CellDef::DiodeClamp(_) => "define_diode_clamp",
            CellDef::Isolation(_) => "define_isolation_cell",
            CellDef::LevelShifter(_) => "define_level_shifter_cell",
            CellDef::PowerSwitch(_) => "define_power_switch_cell",
            CellDef::Retention(_) => "define_retention_cell",
        }
    }

    /// The library cells the command is for.
    #[must_use]
    pub fn cells(&self) -> &[String] {
        match self {
            CellDef::AlwaysOn(c) => &c.cells,
            CellDef::DiodeClamp(c) => &c.cells,
            CellDef::Isolation(c) => &c.cells,
            CellDef::LevelShifter(c) => &c.cells,
            CellDef::PowerSwitch(c) => &c.cells,
            CellDef::Retention(c) => &c.cells,
        }
    }

    /// The definition for the cell `cell`: the same command with `-cells` reduced to it, so two
    /// commands compare by what they say about one cell.
    #[must_use]
    pub fn for_cell(&self, cell: &str) -> CellDef {
        let mut d = self.clone();
        let one = vec![cell.to_owned()];
        match &mut d {
            CellDef::AlwaysOn(c) => c.cells = one,
            CellDef::DiodeClamp(c) => c.cells = one,
            CellDef::Isolation(c) => c.cells = one,
            CellDef::LevelShifter(c) => c.cells = one,
            CellDef::PowerSwitch(c) => c.cells = one,
            CellDef::Retention(c) => c.cells = one,
        }
        d
    }
}
