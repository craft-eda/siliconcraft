//! The wire model of a net that is not in the graph. No cache: safe to call in parallel.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use sc_steiner::steiner;

use super::{NetSpec, NetWire, ParaEnv, RcState, wire_of_rc, wire_of_tree};
use crate::types::Rf;
use crate::wire::{Fallback, NetPin, located_pins};

/// A pin of a net that does not exist in the graph: where it is, a number that orders it among
/// the pins of its net, its name for messages and its capacitance by edge at the sinks (0 for
/// a driver).
pub struct HypoPin {
    /// Where the pin is.
    pub at: Option<Point>,
    /// The ID that breaks ties among the pins of the tree.
    pub id: u32,
    /// The name, for the message of an unplaced pin.
    pub name: String,
    /// The capacitance of the pin by edge, in fF.
    pub cap: [f64; 2],
}

/// The wire model of a net that is not in the graph: the driver `drv` and the sinks `sinks`,
/// in the order the model gives their Elmore delays. It takes the signal unit RC.
///
/// # Errors
/// `TIM0401` when a pin has no location.
pub fn hypothetical_net(
    env: &ParaEnv<'_>,
    name: &str,
    drv: &HypoPin,
    sinks: &[HypoPin],
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    hypothetical_net_of(env, false, name, drv, sinks)
}

/// [`hypothetical_net`] on the unit RC of the clock nets (`clock`) or of the signal nets.
///
/// # Errors
/// `TIM0401` when a pin has no location; `TIM0403` or `TIM0408` when the clock unit RC is in
/// use and its layers cannot give one.
pub fn hypothetical_net_of(
    env: &ParaEnv<'_>,
    clock: bool,
    name: &str,
    drv: &HypoPin,
    sinks: &[HypoPin],
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    hypothetical_net_len(env, clock, name, drv, sinks).map(|(w, f, _)| (w, f))
}

/// [`hypothetical_net_of`] and the Steiner length of the net in um, which sets its unit RC.
///
/// # Errors
/// As [`hypothetical_net_of`].
pub fn hypothetical_net_len(
    env: &ParaEnv<'_>,
    clock: bool,
    name: &str,
    drv: &HypoPin,
    sinks: &[HypoPin],
) -> Result<(NetWire, Vec<Fallback>, f64), Diagnostic> {
    hypothetical_net_from(env, None, clock, name, drv, sinks)
}

/// [`hypothetical_net_len`] for a net that replaces the net `origin` of the design (a buffer
/// splits it): with a table that has a source of routes the net is routed on its own, with the
/// present route of `origin` left out of the demand, as an edited net of the design is, so a
/// candidate and the present state are judged on one footing; a net the source cannot route
/// takes the tree (and is counted).
///
/// # Errors
/// As [`hypothetical_net_len`].
pub fn hypothetical_net_from(
    env: &ParaEnv<'_>,
    origin: Option<craft_core::id::NetId>,
    clock: bool,
    name: &str,
    drv: &HypoPin,
    sinks: &[HypoPin],
) -> Result<(NetWire, Vec<Fallback>, f64), Diagnostic> {
    let pins: Vec<NetPin> = std::iter::once(drv)
        .chain(sinks)
        .map(|p| NetPin {
            at: p.at,
            id: p.id,
            name: p.name.clone(),
            port: false,
        })
        .collect();
    let located: Vec<(Point, u32)> = located_pins(name, &pins)?;
    let tree = steiner(&located, &env.knobs, env.lut);
    let caps = Rf::ALL.map(|rf| sinks.iter().map(|s| s.cap[rf.idx()]).collect());
    #[allow(
        clippy::cast_precision_loss,
        reason = "a length in DBU, far below 2^52"
    )]
    let um = tree.length() as f64 / env.dbu_per_um;
    if let Some(t) = env.table.filter(|t| t.applies(clock) && t.has_source()) {
        if let Some(net) = t.route(origin, &pins) {
            let spec = NetSpec {
                name: name.to_owned(),
                pins,
                sink_caps: caps.clone(),
                clock_unit: clock,
                buffered_ok: false,
                drive: 0,
                stored: None,
            };
            if let Ok((mut w, f)) = wire_of_rc(&spec, &net) {
                w.rc = RcState::Estimated;
                return Ok((w, f, um));
            }
        }
        t.count_tree();
    }
    let unit = env.unit_for_tree(clock, &tree, sinks.len())?;
    let (w, f) = wire_of_tree(env, clock, name, &unit, &tree, &caps)?;
    Ok((w, f, um))
}
