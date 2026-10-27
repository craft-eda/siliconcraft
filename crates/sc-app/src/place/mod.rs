//! The placement commands. Today: `place.check`.

use crate::registry::Registry;

mod check;

/// Adds the placement commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    check::add(reg);
}
