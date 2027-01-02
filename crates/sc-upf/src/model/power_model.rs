//! Power switches (6.22, 6.35) and power models (6.3, 6.9, 6.11, 6.28, 6.30).

use craft_core::hier_name::HierPath;

use super::supply::Ref;
use crate::expr::Expr;

/// The `-switch_type` of a power switch (6.22).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum Grain {
    /// `coarse_grain`, the default.
    Coarse,
    /// `fine_grain`
    Fine,
    /// `both`
    Both,
}

impl Grain {
    /// The value as written in UPF.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Grain::Coarse => "coarse_grain",
            Grain::Fine => "fine_grain",
            Grain::Both => "both",
        }
    }

    /// The type of a switch that gives none (6.22).
    pub const DEFAULT: Grain = Grain::Coarse;
}

/// A supply port of a switch and the supply net or port it connects to.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SwitchSupply {
    /// The port, in the scope of the switch.
    pub port: String,
    /// The rooted supply net or port; `None` if the port stays unconnected.
    pub net: Option<Ref>,
}

/// A control port of a switch and the logic net or port it connects to.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SwitchControl {
    /// The port, in the scope of the switch.
    pub port: String,
    /// The rooted logic net or port; `None` if the port stays unconnected.
    pub net: Option<HierPath>,
}

/// The kind of a switch state.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum SwitchStateKind {
    /// `-on_state`
    On,
    /// `-on_partial_state`
    OnPartial,
    /// `-off_state`
    Off,
    /// `-error_state`
    Error,
}

/// A named state of a switch with its Boolean expression. The names of the expression are
/// rooted in the scope of the switch, so a control port `c` of the switch `/a/sw` is `/a/sw/c`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SwitchState {
    /// The state name.
    pub name: String,
    /// The kind.
    pub kind: SwitchStateKind,
    /// The input supply port, for an on state or a partial-on state.
    pub input: Option<String>,
    /// The expression.
    pub expr: Expr,
}

/// An acknowledge port (`-ack_port`).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SwitchAck {
    /// The port, in the scope of the switch.
    pub port: String,
    /// The rooted logic net or port; `None` for the null string (the port is left
    /// unconnected, 6.22).
    pub net: Option<HierPath>,
    /// The expression of the acknowledge value, if one is given.
    pub expr: Option<Expr>,
}

/// `create_power_switch` (6.22).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PowerSwitch {
    /// The path of the switch: the scope and the simple name.
    pub name: HierPath,
    /// `-update` was given: the command only adds `-instances`.
    pub update: bool,
    /// `-switch_type`; [`Grain::DEFAULT`] if absent.
    pub grain: Option<Grain>,
    /// `-output_supply_port`.
    pub output: Option<SwitchSupply>,
    /// `-input_supply_port`, in order.
    pub inputs: Vec<SwitchSupply>,
    /// `-control_port`, in order.
    pub controls: Vec<SwitchControl>,
    /// The states of `-on_state`, `-off_state`, `-on_partial_state` and `-error_state`, in
    /// the order written.
    pub states: Vec<SwitchState>,
    /// `-supply_set`.
    pub supply_set: Option<Ref>,
    /// `-ack_port`, in order.
    pub acks: Vec<SwitchAck>,
    /// `-ack_delay` as `(port, delay)`; the delay is kept as written.
    pub ack_delays: Vec<(String, String)>,
    /// `-domain`.
    pub domain: Option<HierPath>,
    /// `-instances`: the leaf cell instances that implement the switch, rooted.
    pub instances: Vec<HierPath>,
    /// The empty entries of `-instances`: instances that were optimised away and are not
    /// re-inferred (6.22).
    pub removed_instances: usize,
}

impl PowerSwitch {
    /// The type, with the default of 6.22.
    #[must_use]
    pub fn grain(&self) -> Grain {
        self.grain.unwrap_or(Grain::DEFAULT)
    }
}

/// `map_power_switch` (6.35).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct MapPowerSwitch {
    /// The switches, by path, in order.
    pub switches: Vec<HierPath>,
    /// `-lib_cells`.
    pub lib_cells: Vec<String>,
    /// `-port_map` as `(model port, switch port or supply net reference)`; the reference is
    /// kept as written. `None` if the option is absent: named association (6.35).
    pub port_map: Option<Vec<(String, String)>>,
}

/// The type of a parameter of `add_parameter` (6.3).
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord,
)]
pub enum ParamType {
    /// `buildtime`
    Buildtime,
    /// `runtime`
    Runtime,
    /// `rate`
    Rate,
}

impl ParamType {
    /// The value as written in UPF.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ParamType::Buildtime => "buildtime",
            ParamType::Runtime => "runtime",
            ParamType::Rate => "rate",
        }
    }
}

/// `add_parameter` (6.3).
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Parameter {
    /// The name.
    pub name: String,
    /// `-type`: a parameter of a system-level power model; none is a Tcl parameter.
    pub param_type: Option<ParamType>,
    /// `-default`, as written.
    pub default: String,
    /// `-description`.
    pub description: Option<String>,
}

/// `define_power_model` (6.28), and what `begin_power_model` and `end_power_model` (6.11,
/// 6.30) are rewritten to. The commands of the model are kept as text and run when the model is
/// applied.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct PowerModelDef {
    /// The simple name.
    pub name: String,
    /// `-for`: the models the power model is for; empty if absent (the name is the model).
    pub for_models: Vec<String>,
    /// The text of the commands.
    pub body: String,
}

impl PowerModelDef {
    /// The models the power model is for: `-for`, or the name (6.28).
    #[must_use]
    pub fn models(&self) -> Vec<&str> {
        if self.for_models.is_empty() {
            vec![self.name.as_str()]
        } else {
            self.for_models.iter().map(String::as_str).collect()
        }
    }
}

/// `apply_power_model` (6.9): one command, applied to each instance in `instances`.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct ApplyPowerModel {
    /// The power model.
    pub model: String,
    /// The instances the model was applied to, rooted, in the order they ran.
    pub instances: Vec<HierPath>,
    /// `-elements` was given (otherwise the instances are those of the models of `-for` below
    /// the current scope).
    pub elements_given: bool,
    /// `-supply_map` as `(supply set in the instance scope, supply set in the current scope)`,
    /// both as written, with the dotted handle.
    pub supply_map: Vec<(String, String)>,
    /// `-port_map` as `(port in the instance scope, net in the current scope)`.
    pub port_map: Vec<(String, String)>,
    /// `-parameters` as `(parameter, value or design object)`.
    pub parameters: Vec<(String, String)>,
}
