//! The placement commands: `place.check`, `place.rudy`, `place.congestion`, `place.global`,
//! `place.legalize`, `place.detailed`, `place.split_ties` and `place.trial`.

mod check;
mod congestion;
mod detailed;
mod global;
mod legalize;
pub(crate) mod maps;
mod provision;
pub(crate) mod rowfill;
mod rudy;
mod split_ties;
mod timing_weights;
pub mod trial;
pub(crate) mod wire_ratio;

/// Adds the placement commands to `reg`. The knob `kernel.backend.place` is registered here,
/// once for every placement command that selects a backend, so no command registers it twice.
pub(crate) fn add_all(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    craft_api::command::Registry::add_knobs(reg, vec![craft_kernel::backend_knob("place")]);
    check::add(reg);
    rudy::add(reg);
    congestion::add(reg);
    global::add(reg);
    legalize::add(reg);
    detailed::add(reg);
    split_ties::add(reg);
    trial::add(reg);
}
