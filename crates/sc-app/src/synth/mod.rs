//! The synthesis commands: `rtl.read`, `synth.elaborate`, `synth.lower`, `synth.remove_unread`, `synth.logic_opt`, `synth.map` and `synth.insert_ties`.

use crate::registry::Registry;

mod check;
mod elaborate;

pub(crate) use elaborate::is_identifier;
mod logic_opt;
mod lower;
mod map;
mod remove_unread;
mod rtl;
mod tie;

/// Adds the synthesis commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    rtl::add(reg);
    elaborate::add(reg);
    check::add(reg);
    lower::add(reg);
    remove_unread::add(reg);
    logic_opt::add(reg);
    map::add(reg);
    tie::add(reg);
}
