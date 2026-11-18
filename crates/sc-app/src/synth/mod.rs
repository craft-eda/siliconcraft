//! The synthesis commands: `rtl.read`, `synth.elaborate`, `synth.lower`, `synth.remove_unread`, `synth.inline`, `synth.logic_opt`, `synth.map` and `synth.insert_ties`, and the timing provider of synthesis (`provider`).

use crate::registry::Registry;

mod check;
pub(crate) mod elaborate;
mod golden_side;
mod inline;
mod keep_boundary;
mod logic_opt;
mod lower;
mod map;
pub mod provider;
mod remove_unread;
#[allow(dead_code, reason = "used by opt.remap_timing")]
mod rewrite;
mod rtl;
mod scoped;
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
    map::add(reg);
    tie::add(reg);
}
