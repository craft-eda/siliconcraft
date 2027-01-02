//! The trees as the wire model builds them, for a parasitics writer.

use craft_api::diag::Diagnostic;
use sc_steiner::Tree;

use super::{NetSpec, ParaEnv, RcState, net_tree, wire_of_rc};
use crate::types::VertexId;
use crate::wire::elmore::RcTree;
use crate::wire::unit_rc::UnitRc;

/// The wiring of one net as the wire model builds it, for a parasitics writer.
#[derive(Clone, Debug, PartialEq)]
pub struct NetParasitics {
    /// The net index.
    pub net: u32,
    /// The driver vertex, then the sink vertices in sink order: tree node `i` below
    /// `pins.len()` is `pins[i]`; the nodes after them are Steiner points.
    pub pins: Vec<VertexId>,
    /// The Steiner tree, in DBU.
    pub tree: Tree,
    /// The RC tree of `tree` without pin capacitances: `c` is the wire capacitance at each
    /// node, half of each incident edge. With sink stubs it has a node more per sink (the place
    /// of the pin in the tree, which has no node of `tree`; see `RcTree::build`).
    pub rc: RcTree,
    /// Where the timer takes the wire of the net from: its stored network, the estimate, or the
    /// estimate because the stored network is not usable (`TIM0423`). `tree` and `rc` are always
    /// the estimate.
    pub source: RcState,
}

/// The wiring of all nets of a wire model, from [`crate::Timer::net_parasitics`].
#[derive(Clone, Debug, PartialEq)]
pub struct Parasitics {
    /// The unit RC of the signal wires.
    pub unit: UnitRc,
    /// The unit RC of the wires of the clock network, when it can be made.
    pub clock_unit: Option<UnitRc>,
    /// Database units per micron, for the tree coordinates.
    pub dbu_per_um: f64,
    /// The nets that have a wire model, in net order.
    pub nets: Vec<NetParasitics>,
}

/// The wiring of net `net`, whose spec is `spec` and whose pins (driver first) are `pins`: the
/// tree and its RC tree without pin capacitances.
///
/// # Errors
/// `TIM0401` for a pin without a location, then the unit RC error; `TIM0001` when the tree has
/// no node for a sink.
pub fn net_parasitics(
    env: &ParaEnv<'_>,
    net: u32,
    spec: &NetSpec,
    pins: Vec<VertexId>,
) -> Result<NetParasitics, Diagnostic> {
    let tree = net_tree(env, spec)?;
    parasitics_of_tree(env, net, spec, pins, tree)
}

/// [`net_parasitics`] for the tree `tree` of the net.
pub(super) fn parasitics_of_tree(
    env: &ParaEnv<'_>,
    net: u32,
    spec: &NetSpec,
    pins: Vec<VertexId>,
    tree: Tree,
) -> Result<NetParasitics, Diagnostic> {
    // No pin capacitance, but one entry per pin, so the sinks get their stubs.
    let rc = env.build_tree(
        spec.clock_unit,
        &tree,
        &env.unit_for_tree(spec.clock_unit, &tree, spec.sinks())?,
        &vec![0.0; spec.pins.len()],
    );
    // The readers of `rc` index by the node of each sink (the wire of the sizer).
    let sinks = spec.pins.len().saturating_sub(1);
    if let Some(s) = (0..sinks).find(|&s| rc.node.get(s + 1).is_none_or(|&n| n == u32::MAX)) {
        return Err(super::unreached(&spec.name, &tree, s, sinks));
    }
    let source = match &spec.stored {
        None => RcState::Estimated,
        Some(stored) if wire_of_rc(spec, stored).is_ok() => RcState::Stored,
        Some(_) => RcState::Unusable,
    };
    Ok(NetParasitics {
        net,
        pins,
        tree,
        rc,
        source,
    })
}
