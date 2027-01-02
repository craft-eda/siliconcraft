//! The cell area of a design.

use craft_api::diag::Diagnostic;
use craft_core::id::InstId;
use craft_db::{MasterRef, Snapshot};

/// The instances per partial sum of `design_area`.
const CHUNK: u32 = 4096;

/// The cell area of the design in um^2: a fixed-tree sum over the live leaf cells, in parallel
/// by chunks of instances (one partial sum per chunk, added in order), the same at any thread
/// count. Read once, when the first round is made.
///
/// # Errors
/// The code `NO_LIBRARY` of `sc-timing`: the design has no library set.
pub fn design_area(snap: &Snapshot) -> Result<f64, Diagnostic> {
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let n = design.insts.len();
    let chunks = n.div_ceil(CHUNK) as usize;
    let parts = craft_kernel::map_range(chunks, |c| {
        let lo = u32::try_from(c).unwrap_or(u32::MAX).saturating_mul(CHUNK);
        (lo..n.min(lo.saturating_add(CHUNK)))
            .map(InstId::new)
            .filter(|&i| design.insts.is_alive(i))
            .map(|i| match *design.insts.master.get(i.raw()) {
                MasterRef::LibCell(m) => libs.master(m).area_um2.unwrap_or(0.0),
                MasterRef::Module(_) => 0.0,
            })
            .sum::<f64>()
    });
    Ok(parts.into_iter().sum())
}
