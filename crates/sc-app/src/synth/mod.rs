//! The synthesis commands: `rtl.read`, `synth.elaborate`, `synth.lower` and `synth.insert_ties`.

use crate::registry::Registry;

mod elaborate;
mod lower;
mod rtl;
mod tie;

/// Adds the synthesis commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    rtl::add(reg);
    elaborate::add(reg);
    lower::add(reg);
    tie::add(reg);
}
