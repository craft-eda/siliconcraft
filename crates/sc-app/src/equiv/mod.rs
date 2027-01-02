//! The equivalence commands and the implementations of the `fc-equiv` traits: the process
//! `Runner` and the job `Meter`. `frontend.rs` is `equiv.frontend`, `netlist.rs` is `equiv.netlist`; `knobs.rs` holds the knobs `equiv.*` that every equivalence command shares, `clocks.rs` takes the clocks from the constraints.

mod clocks;
pub mod frontend;
pub mod knobs;
pub mod meter;
pub mod netlist;
pub mod runner;
pub mod slang;

#[cfg(test)]
mod cert_real;

/// Adds the equivalence commands to `reg`.
pub(crate) fn add_all(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    frontend::add(reg);
    netlist::add(reg);
}
#[cfg(test)]
mod dont_care_real;
#[cfg(test)]
mod hold_real;
#[cfg(test)]
mod ibex_smoke;
