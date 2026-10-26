//! The synthesis commands: `rtl.read` and `synth.elaborate`.

use crate::registry::Registry;

mod elaborate;
mod rtl;

/// Adds the synthesis commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    rtl::add(reg);
    elaborate::add(reg);
}
