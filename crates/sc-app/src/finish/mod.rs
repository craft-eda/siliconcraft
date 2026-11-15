//! The finishing commands: steps that complete a placed or routed design, `finish.fillers`.

use crate::registry::Registry;

mod fillers;

/// Adds the finishing commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    fillers::add(reg);
}
