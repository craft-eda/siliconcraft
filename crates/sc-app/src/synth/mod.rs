//! The synthesis commands: `rtl.read`, `synth.elaborate`, `synth.lower`, `synth.remove_unread`, `synth.inline`, `synth.logic_opt`, `synth.clock_gate`, `synth.map` and `synth.insert_ties`, and the timing provider of synthesis (`provider`).

use crate::registry::Registry;

mod check;
mod clock_gate;
pub(crate) mod elaborate;
mod golden_side;
mod inline;
mod keep_boundary;
mod logic_opt;
mod lower;
mod map;
mod marks;
pub(crate) use map::check_opts;
pub mod provider;
mod remove_unread;
pub(crate) mod rewrite;
mod rtl;
pub(crate) mod scoped;
#[doc(hidden)]
pub mod scoped_hook;
pub mod stats;
pub(crate) mod tie;

/// Adds the synthesis commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    rtl::add(reg);
    elaborate::add(reg);
    check::add(reg);
    keep_boundary::add(reg);
    lower::add(reg);
    remove_unread::add(reg);
    inline::add(reg);
    logic_opt::add(reg);
    clock_gate::add(reg);
    map::add(reg);
    tie::add(reg);
}
