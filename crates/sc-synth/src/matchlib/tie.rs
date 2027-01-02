//! Tie cells: no signal input and a constant output.
//!
//! One rule picks a tie cell for the stage `ties` and for [`crate::MatchLib`]: the cell is
//! usable, has a Liberty area (a cell without one cannot be priced), is a core or tie class
//! cell and has an output that is the constant. The smallest area wins, then the lowest
//! `LibCellId`.

use craft_core::id::LibCellId;
use craft_db::library::{Master, MasterClass};

use super::dont_use::{DontUse, usable};

/// A usable tie cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TieCell {
    /// The cell.
    pub cell: LibCellId,
    /// The area in square microns.
    pub area: f64,
    /// The index in `Master::pins` of the output that is constant 0, if any.
    pub low: Option<usize>,
    /// The index in `Master::pins` of the output that is constant 1, if any.
    pub high: Option<usize>,
}

/// The cell as a tie cell, if it is one and usable.
#[must_use]
pub fn tie_cell(id: LibCellId, m: &Master, d: &DontUse) -> Option<TieCell> {
    let area = m.area_um2.filter(|a| a.is_finite())?;
    let tie_class = matches!(
        m.class,
        MasterClass::Core | MasterClass::CoreTieHigh | MasterClass::CoreTieLow
    );
    if !tie_class || !usable(m, d) {
        return None;
    }
    let (low, high) = (m.tie_output(false), m.tie_output(true));
    (low.is_some() || high.is_some()).then_some(TieCell {
        cell: id,
        area,
        low,
        high,
    })
}

/// The best tie cell for `value` among `ties` and the index of its output pin: smallest area,
/// then lowest `LibCellId`.
#[must_use]
pub fn best_tie<'a>(
    ties: impl IntoIterator<Item = &'a TieCell>,
    value: bool,
) -> Option<(LibCellId, usize)> {
    ties.into_iter()
        .filter_map(|t| (if value { t.high } else { t.low }).map(|p| (t, p)))
        .min_by(|(a, _), (b, _)| a.area.total_cmp(&b.area).then(a.cell.cmp(&b.cell)))
        .map(|(t, p)| (t.cell, p))
}
