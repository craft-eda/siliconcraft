//! The synthesis commands: `rtl.read`, `synth.elaborate` and `synth.insert_ties`.

use crate::registry::Registry;

mod elaborate;
mod rtl;
mod tie;

/// Adds the synthesis commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    rtl::add(reg);
    elaborate::add(reg);
    tie::add(reg);
}
