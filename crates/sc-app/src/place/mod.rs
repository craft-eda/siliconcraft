//! The placement commands: `place.check`, `place.rudy`, `place.congestion`, `place.global`,
//! `place.legalize`, `place.detailed` and `place.trial`.

use crate::registry::Registry;

mod check;
mod congestion;
mod detailed;
mod global;
mod legalize;
pub(crate) mod maps;
mod rudy;
mod timing_weights;
pub mod trial;

/// Adds the placement commands to `reg`. The knob `kernel.backend.place` is registered here,
/// once for every placement command that selects a backend, so no command registers it twice.
pub(crate) fn add_all(reg: &mut Registry) {
    sc_api::command::Registry::add_knobs(reg, vec![sc_kernel::backend_knob("place")]);
    check::add(reg);
    rudy::add(reg);
    congestion::add(reg);
    global::add(reg);
    legalize::add(reg);
    detailed::add(reg);
    trial::add(reg);
}
