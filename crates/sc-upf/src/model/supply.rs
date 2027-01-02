//! Supply ports, nets, sets, states, connections, equivalences, correlations and variations
//! (6.4, 6.8, 6.10, 6.14, 6.15, 6.24 to 6.26, 6.40, 6.43, 6.44, 6.54).
//!
//! The model keeps what the file wrote. A value the command did not give stays `None`; the
//! default the standard publishes is in an accessor, so the writer can write only what the file
//! wrote. Connections and associations are candidates: nothing is resolved against the design
//! here.

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};

use craft_core::hier_name::HierPath;

/// A number of the file: a finite real, `-0.0` normalised, equal by its bits.
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug)]
#[serde(try_from = "f64")]
pub struct Real(f64);

impl TryFrom<f64> for Real {
    type Error = String;

    /// A stored number goes through [`Real::new`]: not finite and `-0.0` are refused.
    fn try_from(v: f64) -> Result<Real, String> {
        match Real::new(v) {
            Some(r) if r.0.to_bits() == v.to_bits() => Ok(r),
            _ => Err(format!("{v} is not a finite number in its normal form")),
        }
    }
}

impl Real {
    /// The number `v`; `None` if it is not finite.
    #[must_use]
    pub fn new(v: f64) -> Option<Real> {
        v.is_finite()
            .then_some(Real(if v == 0.0 { 0.0 } else { v }))
    }

    /// The value.
    #[must_use]
    pub fn get(self) -> f64 {
        self.0
    }
}

impl PartialEq for Real {
    fn eq(&self, other: &Real) -> bool {
        self.0.to_bits() == other.0.to_bits()
    }
}

impl Eq for Real {}

impl Hash for Real {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.to_bits().hash(state);
    }
}

impl PartialOrd for Real {
    fn partial_cmp(&self, other: &Real) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Real {
    fn cmp(&self, other: &Real) -> Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// The name of a UPF object: the path of the object from the top of the design (resolved
/// against the scope the command ran in, 5.3.3), and the parts of a supply handle after it
/// (`PD.primary.power` is the path `PD` and the handle `primary`, `power`; 5.3.3.3).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub struct Ref {
    /// The path of the named object, from the top of the design.
    pub path: HierPath,
    /// The dotted parts after the last part of the path; empty for a plain name.
    pub handle: Vec<String>,
}

impl Ref {
    /// The name as text: `/a/b.primary.power`, from the top of the design.
    #[must_use]
    pub fn display(&self) -> String {
        let mut out = format!("/{}", self.path.as_flat());
        for h in &self.handle {
            out.push('.');
            out.push_str(h);
        }
        out
    }
}

/// The direction of a supply port (6.25).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum Direction {
    /// `in`
    In,
    /// `out`
    Out,
    /// `inout`
    Inout,
}

impl Direction {
    /// The value as written in UPF.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Direction::In => "in",
            Direction::Out => "out",
            Direction::Inout => "inout",
        }
    }

    /// The direction of a port that has none (6.25).
    pub const DEFAULT: Direction = Direction::In;
}

/// A function of a supply set (6.26).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum Function {
    /// `power`
    Power,
    /// `ground`
    Ground,
    /// `nwell`
    Nwell,
    /// `pwell`
    Pwell,
    /// `deepnwell`
    DeepNwell,
    /// `deeppwell`
    DeepPwell,
}

impl Function {
    /// The function named `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Function> {
        Some(match name {
            "power" => Function::Power,
            "ground" => Function::Ground,
            "nwell" => Function::Nwell,
            "pwell" => Function::Pwell,
            "deepnwell" => Function::DeepNwell,
            "deeppwell" => Function::DeepPwell,
            _ => return None,
        })
    }

    /// The name as written in UPF.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Function::Power => "power",
            Function::Ground => "ground",
            Function::Nwell => "nwell",
            Function::Pwell => "pwell",
            Function::DeepNwell => "deepnwell",
            Function::DeepPwell => "deeppwell",
        }
    }
}

/// How a supply net with several sources resolves (6.24).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum Resolve {
    /// `unresolved`: at most one source; the default.
    Unresolved,
    /// `one_hot`
    OneHot,
    /// `parallel`
    Parallel,
    /// `parallel_one_hot`
    ParallelOneHot,
    /// The name of a resolution function.
    Function(String),
}

impl Resolve {
    /// The value as written in UPF.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Resolve::Unresolved => "unresolved",
            Resolve::OneHot => "one_hot",
            Resolve::Parallel => "parallel",
            Resolve::ParallelOneHot => "parallel_one_hot",
            Resolve::Function(f) => f,
        }
    }
}

/// `create_supply_port` (6.25).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SupplyPort {
    /// The simple name.
    pub name: String,
    /// `-domain`: the domain whose scope holds the port; not resolved at read time.
    pub domain: Option<Ref>,
    /// `-direction`; [`Direction::DEFAULT`] if absent.
    pub direction: Option<Direction>,
}

impl SupplyPort {
    /// The direction, with the default of 6.25.
    #[must_use]
    pub fn direction(&self) -> Direction {
        self.direction.unwrap_or(Direction::DEFAULT)
    }
}

/// `create_supply_net` (6.24).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SupplyNet {
    /// The simple name.
    pub name: String,
    /// `-domain`: the domain whose scope holds the net; not resolved at read time.
    pub domain: Option<Ref>,
    /// `-reuse` was given.
    pub reuse: bool,
    /// `-resolve`; [`Resolve::Unresolved`] if absent.
    pub resolve: Option<Resolve>,
}

impl SupplyNet {
    /// The resolution, with the default of 6.24.
    #[must_use]
    pub fn resolve(&self) -> Resolve {
        self.resolve.clone().unwrap_or(Resolve::Unresolved)
    }
}

/// `create_supply_set` (6.26): a supply set, or the refinement of one (`-update`). A command
/// for a supply set handle (`PD.primary`) has a handle in `name`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SupplySet {
    /// The set or the supply set handle.
    pub name: Ref,
    /// `-update` was given.
    pub update: bool,
    /// The `-function` options, in order: the function and the net, port or handle that
    /// provides it. Resolved by the later stages: a refinement adds functions.
    pub functions: Vec<(Function, Ref)>,
}

/// The net state of a supply state (3.1, 6.8).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum NetState {
    /// `FULL_ON`
    FullOn,
    /// `PARTIAL_ON`
    PartialOn,
}

impl NetState {
    /// The state named `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<NetState> {
        match name {
            "FULL_ON" => Some(NetState::FullOn),
            "PARTIAL_ON" => Some(NetState::PartialOn),
            _ => None,
        }
    }

    /// The name as written in UPF.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            NetState::FullOn => "FULL_ON",
            NetState::PartialOn => "PARTIAL_ON",
        }
    }
}

/// The value of a named supply state (6.8).
#[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateValue {
    /// `off`: the net state is OFF.
    Off,
    /// A voltage. Without a net state the net state is `FULL_ON` (6.8). The legacy form of
    /// `add_port_state` (D.2.3.2) also has `min max` and `min nom max`.
    On {
        /// The net state as written.
        net_state: Option<NetState>,
        /// The nominal voltage.
        nom: Option<Real>,
        /// The lowest voltage (legacy form).
        min: Option<Real>,
        /// The highest voltage (legacy form).
        max: Option<Real>,
    },
}

impl StateValue {
    /// The net state, with the default of 6.8; `None` for OFF.
    #[must_use]
    pub fn net_state(&self) -> Option<NetState> {
        match self {
            StateValue::Off => None,
            StateValue::On { net_state, .. } => Some(net_state.unwrap_or(NetState::FullOn)),
        }
    }
}

/// One `-state {name value}` of `add_supply_state` (6.8).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SupplyState {
    /// The simple name of the state.
    pub name: String,
    /// Its value.
    pub value: StateValue,
}

/// `add_supply_state` (6.8; also the form `add_port_state` is rewritten to).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SupplyStates {
    /// The supply port, net or supply set function.
    pub object: Ref,
    /// The `-state` options, in order.
    pub states: Vec<SupplyState>,
}

/// `associate_supply_set` (6.10): the sets are made electrically equivalent function by
/// function.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Association {
    /// The supply sets and supply set handles.
    pub sets: Vec<Ref>,
    /// `-handle`.
    pub handle: Option<Ref>,
}

/// `connect_supply_net` (6.14): a candidate connection of a net. Which pins it reaches is
/// decided against the design later.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    /// The net (or supply net handle).
    pub net: Ref,
    /// `-ports`: the ports as written, from the top of the design.
    pub ports: Vec<HierPath>,
    /// `-pg_type`: the `pg_types` of the options, in order.
    pub pg_types: Vec<String>,
    /// `-elements`: `None` if absent, `Some(empty)` for an empty list.
    pub elements: Option<Vec<HierPath>>,
    /// `-cells`: the library cells.
    pub cells: Option<Vec<String>>,
    /// `-domain`.
    pub domain: Option<Ref>,
    /// `-vct`: the name of the value conversion table.
    pub vct: Option<String>,
}

/// `connect_supply_set` (6.15): a candidate connection of a supply set.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SetConnection {
    /// The supply set or handle.
    pub set: Ref,
    /// The `-connect` options, in order: a function and its `pg_types`. Additive.
    pub connect: Vec<(Function, Vec<String>)>,
    /// `-elements`: `None` if absent, `Some(empty)` for an empty list.
    pub elements: Option<Vec<HierPath>>,
    /// `-exclude_elements`.
    pub exclude_elements: Option<Vec<HierPath>>,
    /// `-transitive`: `Some(true)` for the option without a value.
    pub transitive: Option<bool>,
}

impl SetConnection {
    /// `-transitive`, with the default of 6.15 (TRUE).
    #[must_use]
    pub fn transitive(&self) -> bool {
        self.transitive.unwrap_or(true)
    }
}

/// What a supply declaration names: supply ports and nets, or supply sets.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum Members {
    /// `-nets`
    Nets,
    /// `-sets`
    Sets,
}

/// `set_equivalent` (6.44).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Equivalence {
    /// `-nets` or `-sets`.
    pub members: Members,
    /// The names, in order.
    pub names: Vec<Ref>,
    /// `-function_only` was given: functional, not electrical, equivalence.
    pub function_only: bool,
    /// `-interchangeable`: `Some(true)` for the option without a value.
    pub interchangeable: Option<bool>,
}

impl Equivalence {
    /// Whether the supplies are interchangeable (6.44): electrical equivalence always is;
    /// functional equivalence is unless `-interchangeable FALSE`.
    #[must_use]
    pub fn interchangeable(&self) -> bool {
        !self.function_only || self.interchangeable.unwrap_or(true)
    }
}

/// `set_correlated` (6.40).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Correlation {
    /// `-nets` or `-sets`.
    pub members: Members,
    /// Each sublist declares its names correlated.
    pub groups: Vec<Vec<Ref>>,
}

/// `set_variation` (6.54).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Variation {
    /// The supply ports, nets and supply set functions.
    pub supplies: Vec<Ref>,
    /// The factor of the low bound.
    pub low: Real,
    /// The factor of the high bound.
    pub high: Real,
}
