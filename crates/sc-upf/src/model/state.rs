//! Power states, state transitions and power state groups (4.7, 6.5, 6.7, 6.21).
//!
//! The model keeps what each command wrote, with the expressions as parsed trees. A value the
//! command did not give stays `None`; the default of the standard is in an accessor. A command
//! with `-update` is its own record: the states of one object are the commands in order.
//! Legacy `create_pst`, `add_pst_state` and `describe_state_transition` are rewritten into
//! these records by the reader (Annex D).

use craft_core::hier_name::HierPath;

use crate::expr::Expr;
use crate::model::Ref;

/// The kind of object a power state or transition is for (6.5, 6.7).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum StateObject {
    /// `-supply`: a supply set or a supply set handle.
    Supply,
    /// `-domain`: a power domain or a composite domain.
    Domain,
    /// `-group`: a power state group.
    Group,
    /// `-model`: a model (the name is read as a name in the scope, not checked).
    Model,
    /// `-instance`: an instance.
    Instance,
}

impl StateObject {
    /// The option that names the kind.
    #[must_use]
    pub fn option(self) -> &'static str {
        match self {
            StateObject::Supply => "-supply",
            StateObject::Domain => "-domain",
            StateObject::Group => "-group",
            StateObject::Model => "-model",
            StateObject::Instance => "-instance",
        }
    }
}

/// `-legal` or `-illegal`.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum Legality {
    /// `-legal`; the default of a state or transition.
    Legal,
    /// `-illegal`.
    Illegal,
}

impl Legality {
    /// The default (6.5, 6.7).
    pub const DEFAULT: Legality = Legality::Legal;
}

/// `-simstate` (6.5).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
pub enum Simstate {
    /// `NORMAL`
    Normal,
    /// `CORRUPT_ON_CHANGE`
    CorruptOnChange,
    /// `CORRUPT_STATE_ON_CHANGE`
    CorruptStateOnChange,
    /// `CORRUPT_STATE_ON_ACTIVITY`
    CorruptStateOnActivity,
    /// `CORRUPT_ON_ACTIVITY`
    CorruptOnActivity,
    /// `CORRUPT`
    Corrupt,
    /// `NOT_NORMAL`
    NotNormal,
}

impl Simstate {
    /// The simstate named `text`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Simstate> {
        Some(match text {
            "NORMAL" => Simstate::Normal,
            "CORRUPT_ON_CHANGE" => Simstate::CorruptOnChange,
            "CORRUPT_STATE_ON_CHANGE" => Simstate::CorruptStateOnChange,
            "CORRUPT_STATE_ON_ACTIVITY" => Simstate::CorruptStateOnActivity,
            "CORRUPT_ON_ACTIVITY" => Simstate::CorruptOnActivity,
            "CORRUPT" => Simstate::Corrupt,
            "NOT_NORMAL" => Simstate::NotNormal,
            _ => return None,
        })
    }

    /// The name as written.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Simstate::Normal => "NORMAL",
            Simstate::CorruptOnChange => "CORRUPT_ON_CHANGE",
            Simstate::CorruptStateOnChange => "CORRUPT_STATE_ON_CHANGE",
            Simstate::CorruptStateOnActivity => "CORRUPT_STATE_ON_ACTIVITY",
            Simstate::CorruptOnActivity => "CORRUPT_ON_ACTIVITY",
            Simstate::Corrupt => "CORRUPT",
            Simstate::NotNormal => "NOT_NORMAL",
        }
    }
}

/// `-power_expr` (6.5.5): two literal values, or a function with its parameters. Values keep
/// their text (number and SI unit).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum PowerExpr {
    /// `{static dynamic}`.
    Literal {
        /// The static power or current.
        static_value: String,
        /// The dynamic power or current.
        dynamic_value: String,
    },
    /// `{function {parameter ...}}`; the parameter list may be absent.
    Function {
        /// The name of the power function.
        name: String,
        /// The parameters it is sensitive to.
        params: Vec<String>,
    },
}

/// One `-state` of `add_power_state`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PowerState {
    /// The name, simple or hierarchical (`ON.TURBO`, 6.5.1).
    pub name: String,
    /// `-logic_expr`.
    pub logic: Option<Expr>,
    /// `-supply_expr`.
    pub supply: Option<Expr>,
    /// `-power_expr`.
    pub power: Option<PowerExpr>,
    /// `-simstate`.
    pub simstate: Option<Simstate>,
    /// `-legal` or `-illegal` as written.
    pub legality: Option<Legality>,
}

impl PowerState {
    /// The legality, with the default of 6.5.
    #[must_use]
    pub fn legality(&self) -> Legality {
        self.legality.unwrap_or(Legality::DEFAULT)
    }
}

/// `add_power_state` (6.5); also what `add_pst_state` is rewritten to.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PowerStates {
    /// The kind of the object, from the option or from the object (6.5.1).
    pub kind: StateObject,
    /// The object, rooted.
    pub object: Ref,
    /// `-update`.
    pub update: bool,
    /// The states, in the order written.
    pub states: Vec<PowerState>,
    /// `-complete`.
    pub complete: bool,
}

/// One `-transition` of `add_state_transition`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StateTransition {
    /// The simple name.
    pub name: String,
    /// `-from`; `Some` of an empty list means all legal states (6.7).
    pub from: Option<Vec<String>>,
    /// `-to`; `Some` of an empty list means all legal states (6.7).
    pub to: Option<Vec<String>>,
    /// `-paired`: the `{from to}` pairs.
    pub paired: Vec<(String, String)>,
    /// `-legal` or `-illegal` as written.
    pub legality: Option<Legality>,
}

impl StateTransition {
    /// The legality, with the default of 6.7.
    #[must_use]
    pub fn legality(&self) -> Legality {
        self.legality.unwrap_or(Legality::DEFAULT)
    }
}

/// `add_state_transition` (6.7); also what `describe_state_transition` is rewritten to.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StateTransitions {
    /// The kind of the object.
    pub kind: StateObject,
    /// The object, rooted.
    pub object: Ref,
    /// `-update`.
    pub update: bool,
    /// The transitions, in the order written.
    pub transitions: Vec<StateTransition>,
    /// `-complete`.
    pub complete: bool,
}

/// `create_power_state_group` (6.21).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PowerStateGroup {
    /// The group, rooted (the path of its scope and its name).
    pub name: Ref,
}

/// A power state table of the legacy commands `create_pst` and `add_pst_state` (6.6, 6.23, D.2.3.3,
/// D.2.3.5). No current form can hold it (Table D.1 gives `-supply_expr` on a group, which 6.5.6 f
/// does not allow), so the model keeps the table as written. The record is made when the files
/// have ended; its file and line are those of `create_pst`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LegacyPst {
    /// The table, rooted.
    pub name: Ref,
    /// The scope of `create_pst`.
    pub scope: HierPath,
    /// The supplies of `-supplies`, in order.
    pub supplies: Vec<Ref>,
    /// The rows of the `add_pst_state` commands, in order.
    pub states: Vec<LegacyPstState>,
}

/// One `add_pst_state` row of a [`LegacyPst`].
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct LegacyPstState {
    /// The state name.
    pub name: String,
    /// The state of each supply in the order of `-supplies`; `None` for a `*` (don't care).
    pub values: Vec<Option<String>>,
}
