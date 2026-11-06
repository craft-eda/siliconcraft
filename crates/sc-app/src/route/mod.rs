//! The routing commands: `route.estimate`.

use crate::registry::Registry;

mod estimate;

/// Adds the routing commands and their knobs to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    use sc_api::knob::Knobs as _;
    sc_api::command::Registry::add_knobs(reg, sc_route::RouteEstimateKnobs::defs());
    estimate::add(reg);
}
