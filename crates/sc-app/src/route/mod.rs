//! The routing commands: `route.check`, `route.detailed`, `route.estimate`, `route.global`,
//! `route.pin_access` and `io.write_guides`, and the `groute` extension.

use crate::registry::Registry;

mod check;
mod detailed;
mod estimate;
mod global;
pub(crate) mod groute;
mod guides;
mod pin_access;

/// Adds the routing commands and their knobs to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    use sc_api::knob::Knobs as _;
    sc_api::command::Registry::add_knobs(reg, sc_route::RouteEstimateKnobs::defs());
    sc_api::command::Registry::add_knobs(reg, sc_route::RouteGlobalKnobs::defs());
    sc_api::command::Registry::add_knobs(reg, sc_route::RouteMazeKnobs::defs());
    check::add(reg);
    detailed::add(reg);
    estimate::add(reg);
    global::add(reg);
    guides::add(reg);
    pin_access::add(reg);
}
