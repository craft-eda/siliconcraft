//! Design inspection and hierarchy view commands (`design.find`, `design.object`,
//! `view.colour`, `view.select`), their view-side indexes, and the `APP` codes they raise.

use std::sync::Arc;

pub mod codes;
pub mod hier;
pub mod inspect;

pub use codes::CODES;

/// Registers the view and inspection commands (`design.find`, `design.object`, `view.colour`,
/// `view.select`).
///
/// `markers` supplies DRC rule-check markers for `Kind::Marker`; pass `None` when no marker
/// source is available (for example in standalone command tests).
pub fn register(
    reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>,
    markers: Option<Arc<dyn inspect::MarkerSource>>,
) {
    inspect::add_all(reg, markers);
    hier::add_all(reg);
}
