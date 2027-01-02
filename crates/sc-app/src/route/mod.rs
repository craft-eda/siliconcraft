//! The routing commands: `route.antenna`, `route.antenna_check`, `route.repair_antennas`, `route.repair_setup`, `route.check`, `route.detailed`, `route.diodes`, `route.eco`, `route.estimate`, `route.extract`, `route.global`,
//! `route.pin_access`, `io.write_guides` and `io.read_guides`, and the `groute` extension.

mod anatomy;
mod antenna;
mod antenna_repair;
mod antenna_rounds;
mod check;
mod detailed;
mod diodes;
mod eco;
pub(crate) mod estimate;
mod extract;
mod global;
mod guides;
pub mod map;
mod masks;
mod pin_access;
mod read_guides;
pub mod served;
mod setup_rounds;
mod table_model;
pub mod wire_table;

pub use antenna_rounds::{
    EcoFigures, EcoStep, RepairAntennasOut, RepairAntennasParams, repair_antennas_with,
};
pub use check::ScopeParam;
pub(crate) use check::layer_name;

/// Adds the routing commands and their knobs to `reg`.
pub(crate) fn add_all(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    use craft_api::knob::Knobs as _;
    craft_api::command::Registry::add_knobs(reg, sc_route::RouteEstimateKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, sc_route::RouteGlobalKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, sc_route::RouteMazeKnobs::defs());
    antenna::add(reg);
    antenna_repair::add(reg);
    antenna_rounds::add(reg);
    diodes::add(reg);
    check::add(reg);
    detailed::add(reg);
    eco::add(reg);
    estimate::add(reg);
    extract::add(reg);
    global::add(reg);
    guides::add(reg);
    pin_access::add(reg);
    read_guides::add(reg);
    setup_rounds::add(reg);
}
