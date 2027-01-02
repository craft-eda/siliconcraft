//! The file-level model: every command the file ran, in order, with its place.
//!
//! A command is recorded when it has checked everything and cannot fail any more (atomic).
//! The model has no knowledge of the design beyond the scope a command ran in. The families of
//! commands add their kinds to [`CommandKind`] as they are read.

use std::path::PathBuf;

use craft_core::hier_name::HierPath;

mod attr;
mod domain;
mod power_model;
mod state;
mod supply;
// Task 6a
mod cell;
mod strategy;

pub use attr::{DesignAttrs, PortAttrs, PortDir, PortName};
pub use domain::{
    Domain, DomainCmd, DomainSupply, FuncType, LogicConnection, LogicPort, PortRef, domains,
};
pub use power_model::{
    ApplyPowerModel, Grain, MapPowerSwitch, ParamType, Parameter, PowerModelDef, PowerSwitch,
    SwitchAck, SwitchControl, SwitchState, SwitchStateKind, SwitchSupply,
};
pub use state::{
    LegacyPst, LegacyPstState, Legality, PowerExpr, PowerState, PowerStateGroup, PowerStates,
    Simstate, StateObject, StateTransition, StateTransitions,
};
pub use supply::{
    Association, Connection, Correlation, Direction, Equivalence, Function, Members, NetState,
    Real, Ref, Resolve, SetConnection, StateValue, SupplyNet, SupplyPort, SupplySet, SupplyState,
    SupplyStates, Variation,
};
// Task 6a
pub use cell::{
    AlwaysOnCell, CellDef, ClampType, DiodeClamp, IsolationCell, IsolationLocation, Level,
    LevelShifterCell, NoEnable, PinGroup, PowerSwitchCell, Range, RetentionCell, ShiftDirection,
    ShifterLocation, SwitchType,
};
pub use strategy::{
    AppliesTo, Boundary, Candidate, Clamp, Detail, Element, ElementList, Endpoint, Granularity,
    Implemented, Isolation, LevelShifter, Location, MapRepeater, MapRetention, NameFormat,
    PartialOn, PortMap, Problem, Purpose, Repeater, RetParam, Retention, RetentionFilter,
    RetentionList, Rule, Sense, Strategy, StrategyCmd, StrategyKind, Target, Trigger,
    UseInterfaceCell, strategies,
};

/// What the file recorded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    /// The files that ran, in the order they were first opened; [`Recorded::file`] indexes it.
    pub files: Vec<PathBuf>,
    /// The commands, in the order they ran.
    pub commands: Vec<Recorded>,
}

/// One command that ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recorded {
    /// The index into [`Model::files`] of the file whose top-level command ran it.
    pub file: u32,
    /// The line of that top-level command (from 1); a command run by a procedure or a loop
    /// carries the line of the top-level command that ran it.
    pub line: u32,
    /// The current scope when the command ran, from the top of the design.
    pub scope: HierPath,
    /// The power model whose commands ran this one (6.9), if any.
    pub model: Option<String>,
    /// The command.
    pub kind: CommandKind,
}

/// The commands of the model.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(
    clippy::large_enum_variant,
    reason = "one record per command, not in a hot path"
)]
pub enum CommandKind {
    /// `upf_version` with an argument (6.58): the version the following commands are for.
    UpfVersion {
        /// The version as written.
        version: String,
    },
    /// `set_design_top` (6.42): the module the file was written for.
    SetDesignTop {
        /// The module name.
        module: String,
    },
    /// `set_scope` (6.52).
    SetScope {
        /// The new current scope, from the top of the design.
        to: HierPath,
    },
    /// `load_upf` (6.33).
    LoadUpf {
        /// The index into [`Model::files`] of the loaded file.
        file: u32,
        /// The instances of `-scope`, from the top of the design; empty without `-scope`.
        scopes: Vec<HierPath>,
        /// The `-parameters` as `(name, value)`.
        parameters: Vec<(String, String)>,
    },
    /// `create_supply_port` (6.25).
    CreateSupplyPort(SupplyPort),
    /// `create_supply_net` (6.24).
    CreateSupplyNet(SupplyNet),
    /// `create_supply_set` (6.26), also a refinement.
    CreateSupplySet(SupplySet),
    /// `associate_supply_set` (6.10); also what `set_domain_supply_net` is rewritten to.
    AssociateSupplySet(Association),
    /// `connect_supply_net` (6.14).
    ConnectSupplyNet(Connection),
    /// `connect_supply_set` (6.15).
    ConnectSupplySet(SetConnection),
    /// `set_equivalent` (6.44).
    SetEquivalent(Equivalence),
    /// `set_correlated` (6.40).
    SetCorrelated(Correlation),
    /// `set_variation` (6.54).
    SetVariation(Variation),
    /// `add_supply_state` (6.8); also what `add_port_state` is rewritten to.
    AddSupplyState(SupplyStates),
    /// `create_power_domain` (6.20) or `create_composite_domain` (6.16).
    CreateDomain(DomainCmd),
    /// `create_logic_port` (6.19).
    CreateLogicPort(LogicPort),
    /// `create_logic_net` (6.18): the name in the current scope.
    CreateLogicNet {
        /// The net name.
        name: String,
    },
    /// `connect_logic_net` (6.13).
    ConnectLogicNet(LogicConnection),
    /// `add_power_state` (6.5).
    AddPowerState(PowerStates),
    /// `add_state_transition` (6.7); also what `describe_state_transition` is rewritten to.
    AddStateTransition(StateTransitions),
    /// `create_power_state_group` (6.21).
    CreatePowerStateGroup(PowerStateGroup),
    /// `create_pst` with its `add_pst_state` rows (6.6, 6.23, Annex D), kept as its own record.
    LegacyPst(LegacyPst),
    // Task 6a
    /// `set_isolation`, `set_level_shifter`, `set_repeater` or `set_retention`.
    SetStrategy(StrategyCmd),
    /// `set_retention_elements` (6.51).
    SetRetentionElements(RetentionList),
    /// `set_partial_on_translation` (6.47).
    SetPartialOnTranslation(PartialOn),
    /// `map_repeater_cell` (6.36).
    MapRepeaterCell(MapRepeater),
    /// `map_retention_cell` (6.37).
    MapRetentionCell(MapRetention),
    /// `use_interface_cell` (6.59).
    UseInterfaceCell(UseInterfaceCell),
    /// `name_format` (6.38).
    NameFormat(NameFormat),
    /// A cell definition of Clause 7.
    DefineCell(CellDef),
    /// `create_power_switch` (6.22).
    CreatePowerSwitch(PowerSwitch),
    /// `map_power_switch` (6.35).
    MapPowerSwitch(MapPowerSwitch),
    /// `set_design_attributes` (6.41).
    SetDesignAttributes(DesignAttrs),
    /// `set_port_attributes` (6.48).
    SetPortAttributes(PortAttrs),
    /// `define_power_model` (6.28), also what `begin_power_model` is rewritten to.
    DefinePowerModel(PowerModelDef),
    /// `apply_power_model` (6.9).
    ApplyPowerModel(ApplyPowerModel),
    /// `add_parameter` (6.3), run by a power model.
    AddParameter(Parameter),
}
