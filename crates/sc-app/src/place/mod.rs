//! The placement commands: `place.check` and `place.legalize`.

use crate::registry::Registry;

mod check;
mod legalize;

/// Adds the placement commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    check::add(reg);
    legalize::add(reg);
}
