//! The pin load a driver sees.
//!
//! The load of a net's driver is the sum of the input capacitances of the sink pins, each taken
//! for the edge at the sink (spec section 4: the rise cap for a rising sink, the fall cap for a
//! falling one, the plain cap when the library gives no edge cap; the fallback is applied when
//! the library is packed). Wire capacitance is added by the wire model, never here.

use craft_core::id::LibCellId;

use super::packed::PackedLib;
use crate::types::Rf;

/// The sum of the capacitances in fF of the sink pins `(cell, pin)` for edge `rf`, added in the
/// order of `sinks` so the sum is the same on every run. The edge is the edge at the sinks,
/// which is the output edge of the driver.
///
/// # Panics
/// Panics when a sink is not a pin of a cell of `lib`.
#[must_use]
pub fn pin_load_ff(
    lib: &PackedLib,
    sinks: impl IntoIterator<Item = (LibCellId, u16)>,
    rf: Rf,
) -> f64 {
    let mut total = 0.0;
    for (cell, pin) in sinks {
        total += lib.pin_cap_ff(cell, pin, rf);
    }
    total
}
