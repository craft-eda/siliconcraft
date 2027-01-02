//! The resolved power intent: what [`crate::resolve()`] makes of a [`crate::Model`] and a design.
//!
//! The shape is the record of the design (`power_intent`): every list is in a total order (the
//! order of the commands for lists that carry order, else the order of the names), names are
//! rooted paths from the top of the design, and every entry has the file and line of the command
//! that made it. Strategies and supply connections are candidates with their granularity class
//! (5.7.6, 5.7.9): which candidate applies to which port needs the connectivity of the design
//! and is decided by the steps that insert cells and check them. Element lists are roots, never
//! expanded to leaves, and absent and empty lists are different values (5.9.1 i, m).
//!
//! Attributes carry the rank of 5.7.7 (higher wins) and the source: an attribute that UPF gives
//! wins over one that the design or its library already has when both have the same rank (8.3.1:
//! the library attributes are put before the UPF file). A consumer takes, for a port and an
//! attribute, the entry with the highest `(rank, source)` among those that cover the port.

use std::path::PathBuf;

use craft_core::hier_name::HierPath;

use crate::model::{
    ApplyPowerModel, Association, CellDef, Connection, Correlation, Domain, Equivalence,
    Granularity, LegacyPst, LogicConnection, LogicPort, MapPowerSwitch, MapRepeater, MapRetention,
    NameFormat, Parameter, PartialOn, PortDir, PowerModelDef, PowerStateGroup, PowerStates,
    PowerSwitch, Ref, RetentionList, SetConnection, StateTransitions, Strategy, SupplyNet,
    SupplyPort, SupplySet, SupplyStates, UseInterfaceCell, Variation,
};
use crate::view::{Name, SupplyPin};

/// The file (an index into [`Intent::files`]) and line of a command.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub struct Place {
    /// The index of the file.
    pub file: u32,
    /// The line of the top-level command, from 1.
    pub line: u32,
}

/// An entry with the place and the scope of the command that made it.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Placed<T> {
    /// The command.
    pub at: Place,
    /// The current scope when the command ran, from the top of the design.
    pub scope: HierPath,
    /// The power model whose commands ran it (6.9), if any.
    pub model: Option<String>,
    /// The entry.
    pub item: T,
}

/// The class of a supply connection for the precedence of 5.7.6, in order from the highest.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum ConnClass {
    /// a) explicitly connects to part of a port.
    Part,
    /// b) explicitly connects to a whole port (`connect_supply_net -ports`).
    Port,
    /// c) automatically connects to the ports of an instance (`-elements`).
    Instance,
    /// d) automatically connects to the ports of any instance in a region (a domain, or a
    /// handle associated with one).
    Region,
    /// e) automatically connects to the ports of any instance.
    Any,
}

/// A `connect_supply_net` as a candidate.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct NetCandidate {
    /// The class (5.7.6).
    pub class: ConnClass,
    /// The command.
    pub connection: Connection,
}

/// A `connect_supply_set` as a candidate.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SetCandidate {
    /// The class (5.7.6).
    pub class: ConnClass,
    /// The command.
    pub connection: SetConnection,
}

/// One candidate of a strategy: the class and the element of `-elements` it comes from.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StrategyCandidate {
    /// The class for the precedence (5.7.3, 5.7.4.2).
    pub class: Granularity,
    /// The index into the `-elements` list of the strategy; `None` for the whole domain.
    pub element: Option<usize>,
}

/// A strategy with its candidates.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct IntentStrategy {
    /// The strategy, its commands folded (5.10).
    pub strategy: Strategy,
    /// The candidates, in the order of the elements.
    pub candidates: Vec<StrategyCandidate>,
}

/// A supply set handle of a domain and the sets associated with it.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct HandleSets {
    /// The handle, `primary` or a name of `-supply`.
    pub handle: String,
    /// The sets of the association (`-supply {handle set}` and `associate_supply_set -handle`),
    /// in the order of the commands.
    pub sets: Vec<Ref>,
}

/// A power domain with what resolution adds.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct IntentDomain {
    /// The domain, its commands collapsed (8.3.2 b).
    pub domain: Domain,
    /// The element roots (`-elements`), each with whether it is a scope of the design (an
    /// instance with instances below it) and not a leaf cell instance.
    pub roots: Vec<(HierPath, bool)>,
    /// The supply set handles and their sets, `primary` first.
    pub handles: Vec<HandleSets>,
    /// The indexes into [`Intent::strategies`] of the strategies of the domain.
    pub strategies: Vec<usize>,
}

/// What an attribute is on: an instance, or every instance of a model.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AttrTarget {
    /// An instance, from the top of the design.
    Instance(HierPath),
    /// A module or library cell, by name.
    Model(String),
}

/// Where an attribute comes from.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum AttrSource {
    /// The design or its library, put before the UPF file (8.3.1).
    Design,
    /// A UPF command.
    Upf,
}

/// An attribute of an instance or a model (`set_design_attributes`, 5.7.7).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct DesignAttr {
    /// What it is on.
    pub target: AttrTarget,
    /// The attribute name.
    pub name: String,
    /// The value.
    pub value: String,
    /// The rank: an attribute of an instance (5) is above one of a model (1), 5.7.7. What the
    /// design (HDL attributes) or its library gives counts as given for the model (5.6): rank 1.
    pub rank: u8,
    /// The source.
    pub source: AttrSource,
    /// The command; `None` for an attribute of the design.
    pub at: Option<Place>,
}

/// The ports of a port attribute.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PortSel {
    /// Every port of the target (`-elements`, or `-model` without `-ports`).
    All,
    /// A port, with the select as written for a part.
    Named {
        /// The port name.
        port: String,
        /// The select, `[3]` or `[3:0]`.
        part: Option<String>,
    },
}

/// An attribute of ports (`set_port_attributes`, 5.7.7). The rank is one of 8 (a part of a
/// port named with `-ports`) down to 1 (every port of a model): 8 and 7 are `-ports` without
/// `-model`, 6 and 5 `-elements` with and without `-applies_to`, 4 and 3 `-ports` with `-model`
/// for a part and a whole port, 2 and 1 `-model` with and without `-applies_to`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PortAttr {
    /// The instance or model.
    pub target: AttrTarget,
    /// The ports.
    pub ports: PortSel,
    /// `-applies_to`; `None` is every direction.
    pub dirs: Option<Vec<PortDir>>,
    /// Ports that the command excludes (`-exclude_ports`) or that a command of a higher rank
    /// names for the same attribute; they are not covered by this entry.
    pub except: Vec<String>,
    /// The attribute name.
    pub name: String,
    /// The value.
    pub value: String,
    /// The rank, 1 to 8.
    pub rank: u8,
    /// The source.
    pub source: AttrSource,
    /// The command; `None` for an attribute of the library of the cell.
    pub at: Option<Place>,
}

/// The supply pins of a library cell that the design uses: the implicit supply ports of its
/// instances (8.3.1).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CellSupply {
    /// The cell.
    pub cell: Name,
    /// The pins with a `pg_type`, sorted by name.
    pub pins: Vec<SupplyPin>,
}

/// A file loaded for the instances of `load_upf -scope` (8.3.1 a): the design top instance
/// and module of the commands of that file.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LoadedScope {
    /// The index of the loaded file.
    pub file: u32,
    /// The instance.
    pub instance: HierPath,
    /// Its module.
    pub module: String,
}

/// The power intent of a design.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Intent {
    /// The module at the top of the design.
    pub top_module: String,
    /// The files that were read, in the order they were opened.
    pub files: Vec<PathBuf>,
    /// The `upf_version` commands.
    pub versions: Vec<Placed<String>>,
    /// The files loaded with `-scope`, by instance.
    pub loads: Vec<LoadedScope>,
    /// The power domains, in the order of their paths.
    pub domains: Vec<IntentDomain>,
    /// Supply ports, nets and sets, in the order of the commands.
    pub supply_ports: Vec<Placed<SupplyPort>>,
    /// See `supply_ports`.
    pub supply_nets: Vec<Placed<SupplyNet>>,
    /// See `supply_ports`; refinements (`-update`) are entries of their own.
    pub supply_sets: Vec<Placed<SupplySet>>,
    /// `associate_supply_set`.
    pub associations: Vec<Placed<Association>>,
    /// `connect_supply_net`, as candidates.
    pub net_connections: Vec<Placed<NetCandidate>>,
    /// `connect_supply_set`, as candidates.
    pub set_connections: Vec<Placed<SetCandidate>>,
    /// `set_equivalent`.
    pub equivalences: Vec<Placed<Equivalence>>,
    /// `set_correlated`.
    pub correlations: Vec<Placed<Correlation>>,
    /// `set_variation`.
    pub variations: Vec<Placed<Variation>>,
    /// `add_supply_state`.
    pub supply_states: Vec<Placed<SupplyStates>>,
    /// `create_logic_port`.
    pub logic_ports: Vec<Placed<LogicPort>>,
    /// `create_logic_net`: the name.
    pub logic_nets: Vec<Placed<String>>,
    /// `connect_logic_net`.
    pub logic_connections: Vec<Placed<LogicConnection>>,
    /// `add_power_state`.
    pub power_states: Vec<Placed<PowerStates>>,
    /// `add_state_transition`.
    pub transitions: Vec<Placed<StateTransitions>>,
    /// `create_power_state_group`.
    pub groups: Vec<Placed<PowerStateGroup>>,
    /// The legacy power state tables.
    pub psts: Vec<Placed<LegacyPst>>,
    /// `create_power_switch`.
    pub switches: Vec<Placed<PowerSwitch>>,
    /// `map_power_switch`.
    pub switch_maps: Vec<Placed<MapPowerSwitch>>,
    /// The isolation, level shifter, repeater and retention strategies, folded, by kind, name
    /// and domain, as candidates.
    pub strategies: Vec<IntentStrategy>,
    /// `set_retention_elements`.
    pub retention_lists: Vec<Placed<RetentionList>>,
    /// `set_partial_on_translation`.
    pub partial_on: Option<PartialOn>,
    /// `map_repeater_cell`.
    pub repeater_maps: Vec<Placed<MapRepeater>>,
    /// `map_retention_cell`.
    pub retention_maps: Vec<Placed<MapRetention>>,
    /// `use_interface_cell`.
    pub interface_cells: Vec<Placed<UseInterfaceCell>>,
    /// The `name_format` affixes in force.
    pub name_format: NameFormat,
    /// The cell definitions of Clause 7.
    pub cells: Vec<Placed<CellDef>>,
    /// The power models.
    pub power_models: Vec<Placed<PowerModelDef>>,
    /// `apply_power_model`.
    pub applications: Vec<Placed<ApplyPowerModel>>,
    /// `add_parameter`, run by a power model.
    pub parameters: Vec<Placed<Parameter>>,
    /// The attributes of instances and models, in a total order.
    pub design_attrs: Vec<DesignAttr>,
    /// The attributes of ports, in a total order.
    pub port_attrs: Vec<PortAttr>,
    /// The supply pins of the library cells the design uses, by cell.
    pub implicit_supply: Vec<CellSupply>,
}
