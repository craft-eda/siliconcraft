//! The sizes of a cell: the cells that can stand for it and are strictly larger or smaller.

use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::library::{Master, MasterClass, PinDirection};

/// Whether `new` can stand for `old`: the same pins in the same order with the same names,
/// directions, functions and three-state functions, and the same sequential behaviour. The
/// check the self-check of an edit in `sc-opt` makes of a resize.
#[must_use]
pub fn compatible(old: &Master, new: &Master) -> bool {
    old.pins.len() == new.pins.len()
        && old.pins.iter().zip(&new.pins).all(|(a, b)| {
            a.name == b.name
                && a.direction == b.direction
                && a.function == b.function
                && a.three_state == b.three_state
        })
        && old.seq == new.seq
}

/// The groups of cells that can replace each other ([`compatible`]), each sorted by (area, ID).
///
/// Only cells that may be used (not excluded by the caller's name filter, which is
/// `synth.dont_use` for `sc-opt`; no Liberty `dont_use`, no special purpose, an area, a Liberty
/// model) are targets; any cell may be the one that is replaced.
pub struct Sizes {
    /// The group of each cell, `u32::MAX` for none.
    group_of: Vec<u32>,
    /// The targets of each group in (area, ID) order, with their areas.
    groups: Vec<Vec<(f64, LibCellId)>>,
    /// The area of each cell.
    area: Vec<f64>,
}

/// A plain cell the repair may resize from or to: a core cell with a Liberty model whose
/// outputs all have a function (two cells without one would pass for each other), no
/// estimated macro.
fn eligible(m: &Master) -> bool {
    m.class == MasterClass::Core
        && !m.estimated
        && m.pins
            .iter()
            .filter(|p| p.direction == PinDirection::Output)
            .all(|p| p.function.is_some())
}

fn usable(m: &Master, excluded: &impl Fn(&str) -> bool) -> bool {
    !excluded(&m.name)
        && !m.dont_use
        && m.special.is_empty()
        && m.has_liberty
        && m.area_um2.is_some_and(f64::is_finite)
}

impl Sizes {
    /// Groups the cells of `libs`; a cell whose name `excluded` holds for is no target. The cost
    /// is the cells times the groups, once.
    #[must_use]
    pub fn new(libs: &LibSet, excluded: impl Fn(&str) -> bool) -> Sizes {
        let n = libs.cell_count() as usize;
        let mut group_of = vec![u32::MAX; n];
        let mut area = vec![f64::NAN; n];
        let mut reps: Vec<LibCellId> = Vec::new();
        let mut groups: Vec<Vec<(f64, LibCellId)>> = Vec::new();
        for i in 0..n {
            let id = LibCellId::new(u32::try_from(i).unwrap_or(u32::MAX));
            let m = libs.master(id);
            let Some(a) = m.area_um2.filter(|a| a.is_finite()).filter(|_| eligible(m)) else {
                continue;
            };
            area[i] = a;
            let hit = reps.iter().position(|&r| compatible(libs.master(r), m));
            let g = hit.unwrap_or_else(|| {
                reps.push(id);
                groups.push(Vec::new());
                reps.len() - 1
            });
            group_of[i] = u32::try_from(g).unwrap_or(u32::MAX);
            if usable(m, &excluded) {
                groups[g].push((a, id));
            }
        }
        for g in &mut groups {
            g.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        }
        Sizes {
            group_of,
            groups,
            area,
        }
    }

    /// The group of `cell`: every cell that can stand for it and may be used, with its area, in
    /// (area, ID) order. Empty for a cell that is in no group. The cell itself is in the list
    /// only when it may be used.
    #[must_use]
    pub fn group(&self, cell: LibCellId) -> &[(f64, LibCellId)] {
        let g = self
            .group_of
            .get(cell.raw() as usize)
            .copied()
            .unwrap_or(u32::MAX);
        self.groups.get(g as usize).map_or(&[], Vec::as_slice)
    }

    /// The cells that can stand for `cell` and have a strictly larger area, in (area, ID) order.
    pub fn larger(&self, cell: LibCellId) -> impl Iterator<Item = LibCellId> + '_ {
        let i = cell.raw() as usize;
        let a = self.area.get(i).copied().unwrap_or(f64::NAN);
        let g = self.group_of.get(i).copied().unwrap_or(u32::MAX);
        self.groups
            .get(g as usize)
            .into_iter()
            .flatten()
            .filter(move |(x, _)| *x > a)
            .map(|&(_, c)| c)
    }

    /// The largest cell that can stand for `cell`, has a strictly larger area and that `keep`
    /// holds for: the last of [`Sizes::larger`] in (area, ID) order. `None` when `cell` has no
    /// such cell. The root of the ideal buffer tree of the timer's gain mode and the reach of a
    /// family in the cover model are this cell.
    pub fn largest(&self, cell: LibCellId, keep: impl Fn(LibCellId) -> bool) -> Option<LibCellId> {
        self.larger(cell).filter(|c| keep(*c)).last()
    }

    /// The cells that can stand for `cell` and have a strictly smaller area, the nearest in
    /// size first: descending (area, ID).
    pub fn smaller(&self, cell: LibCellId) -> impl Iterator<Item = LibCellId> + '_ {
        let i = cell.raw() as usize;
        let a = self.area.get(i).copied().unwrap_or(f64::NAN);
        let g = self.group_of.get(i).copied().unwrap_or(u32::MAX);
        self.groups
            .get(g as usize)
            .into_iter()
            .flat_map(|g| g.iter().rev())
            .filter(move |(x, _)| *x < a)
            .map(|&(_, c)| c)
    }
}
