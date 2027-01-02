//! The threshold-voltage (Vt) classes of the library cells and the Vt-equivalent cells of a cell,
//! as the published resizer finds them \[@openroad-rsz-setup-code\] (`Resizer::cellVTType`,
//! `getVTEquivCells`, `selectBetterRfDriveVtCell`, `vtCategoryCount`).
//!
//! A class is the set of implant layers a cell has in its LEF obstructions: the cells of one
//! class carry the same implant layers (a library with `TYPE IMPLANT` layers such as the platform
//! of the ASAP7 libraries gives one class per threshold). A cell with no implant obstruction is
//! in class 0. A library without implant layers has one class, and no Vt move is made.
//!
//! A library whose build declared the class of its Liberty files (`Master::vt_class`, for a kit
//! whose LEF files carry no implant layers) takes the declared labels as the classes instead,
//! ranked by the mean leakage of their cells, never by the text of a label.
//!
//! The classes are numbered by their sorted layer names (class 0 for none, then ascending), not
//! by the order in which cells are first asked: the numbering is a function of the library, and
//! the choice of a cell does not depend on the numbers except for ordering equal figures.
//!
//! Memory: one number per library cell. The lists of equivalent cells are made per call from the
//! group of the cell (a library scan of one group).

use std::collections::BTreeMap;

use craft_core::id::LibCellId;
use craft_db::LibSet;
use craft_db::library::{LayerKind, Master, PinDirection, PinUse, Repeater};

/// The Vt class of each library cell and the number of classes among the buffers.
#[derive(Clone, Debug, Default)]
pub struct VtMap {
    class: Vec<u32>,
    classes: usize,
}

/// The implant layer names of a cell, sorted and each once.
fn implants(libs: &LibSet, m: &Master) -> Vec<String> {
    let layers = libs.layers();
    let mut v: Vec<String> = m
        .obstructions
        .iter()
        .filter_map(|s| layers.get(s.layer.raw() as usize))
        .filter(|l| l.kind == LayerKind::Implant)
        .map(|l| l.name.clone())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// The classes of cells with a declared Vt label (`Master::vt_class`) and a leakage figure: a
/// cell with no label is class 0, the labelled ones are numbered from 1 by ascending mean
/// leakage of the cells of the label (a missing figure counts as zero, as in [`order_equiv`]).
/// The order comes from the data of the cells, never from the text of the label, which only
/// breaks a tie of two equal means so that the numbering is a function of the library.
fn by_label(cells: &[(Option<&str>, Option<f64>)]) -> Vec<u32> {
    let mut sums: BTreeMap<&str, (f64, usize)> = BTreeMap::new();
    for &(label, leak) in cells {
        if let Some(label) = label {
            let e = sums.entry(label).or_insert((0.0, 0));
            e.0 += leak.unwrap_or(0.0);
            e.1 += 1;
        }
    }
    let mut ranked: Vec<(&str, f64)> = sums
        .into_iter()
        .map(|(label, (sum, n))| (label, sum / f64::from(u32::try_from(n).unwrap_or(u32::MAX))))
        .collect();
    ranked.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(b.0)));
    cells
        .iter()
        .map(|&(label, _)| {
            label.map_or(0, |l| {
                let p = ranked.iter().position(|(name, _)| *name == l).unwrap_or(0);
                u32::try_from(p + 1).unwrap_or(u32::MAX)
            })
        })
        .collect()
}

impl VtMap {
    /// The classes of every cell of `libs`; when a cell has a declared label
    /// (`Master::vt_class`, set by the library build for a kit whose LEF files have no implant
    /// layers) the labels are the classes, ranked by their mean leakage (`by_label`);
    /// otherwise the implant layers are; `buffers` are the buffers the repair may use, whose
    /// distinct classes are counted by [`VtMap::classes`] (`vtCategoryCount`).
    #[must_use]
    pub fn new(libs: &LibSet, buffers: &[LibCellId]) -> VtMap {
        let n = libs.cell_count() as usize;
        let ids = (0..n).map(|i| LibCellId::new(u32::try_from(i).unwrap_or(u32::MAX)));
        let labelled: Vec<(Option<&str>, Option<f64>)> = ids
            .map(|id| {
                let m = libs.master(id);
                (m.vt_class.as_deref(), super::moves::cell_leakage(m))
            })
            .collect();
        if labelled.iter().any(|(label, _)| label.is_some()) {
            return VtMap::counted(by_label(&labelled), buffers);
        }
        let keys: Vec<Vec<String>> = (0..n)
            .map(|i| {
                let id = LibCellId::new(u32::try_from(i).unwrap_or(u32::MAX));
                implants(libs, libs.master(id))
            })
            .collect();
        let mut distinct: Vec<&Vec<String>> = keys.iter().filter(|k| !k.is_empty()).collect();
        distinct.sort();
        distinct.dedup();
        let class: Vec<u32> = keys
            .iter()
            .map(|k| {
                if k.is_empty() {
                    0
                } else {
                    let p = distinct.binary_search(&k).unwrap_or(0);
                    u32::try_from(p + 1).unwrap_or(u32::MAX)
                }
            })
            .collect();
        VtMap::counted(class, buffers)
    }

    /// The map of the classes `class` with the number of distinct classes among `buffers`.
    fn counted(class: Vec<u32>, buffers: &[LibCellId]) -> VtMap {
        let mut seen: Vec<u32> = buffers
            .iter()
            .filter_map(|b| class.get(b.raw() as usize).copied())
            .collect();
        seen.sort_unstable();
        seen.dedup();
        VtMap {
            class,
            classes: seen.len(),
        }
    }

    /// The map of a library set where each cell has the class `class[cell]` and `classes` classes
    /// count (for the tests of the rules).
    #[must_use]
    pub fn of(class: Vec<u32>, classes: usize) -> VtMap {
        VtMap { class, classes }
    }

    /// The class of a cell.
    #[must_use]
    pub fn class(&self, cell: LibCellId) -> u32 {
        self.class.get(cell.raw() as usize).copied().unwrap_or(0)
    }

    /// The number of classes among the buffers: a Vt move needs at least two.
    #[must_use]
    pub fn classes(&self) -> usize {
        self.classes
    }
}

/// A cell that may stand for another in a Vt swap, with what it is ordered by.
#[derive(Clone, Debug, PartialEq)]
pub struct VtItem {
    /// The cell.
    pub cell: LibCellId,
    /// Its Vt class.
    pub class: u32,
    /// Its leakage; a missing figure counts as zero in the order.
    pub leak: Option<f64>,
    /// Its name.
    pub name: String,
}

/// The length of the common prefix of two names.
fn common(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count()
}

/// The Vt-equivalent cells ordered as the published resizer does: grouped by class and, within a
/// class, by ascending leakage; one cell per class, the one whose name shares the longer prefix
/// with `source` (the earlier of two equal ones loses); then by ascending leakage. `items` hold
/// the source itself and the candidates of the other classes.
#[must_use]
pub fn order_equiv(mut items: Vec<VtItem>, source: &str) -> Vec<VtItem> {
    let leak = |i: &VtItem| i.leak.unwrap_or(0.0);
    items.sort_by(|a, b| a.class.cmp(&b.class).then(leak(a).total_cmp(&leak(b))));
    let mut i = 0;
    while i < items.len() {
        if i + 1 < items.len() && items[i].class == items[i + 1].class {
            if common(&items[i].name, source) > common(&items[i + 1].name, source) {
                items.remove(i + 1);
            } else {
                items.remove(i);
            }
        } else {
            i += 1;
        }
    }
    items.sort_by(|a, b| leak(a).total_cmp(&leak(b)));
    items
}

/// Whether two areas are equal within a relative 1e-6.
fn same_area(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * a.abs().max(b.abs())
}

/// The cells that stand for `source` in a Vt swap, `source` among them (`getVTEquivCells`): the
/// cells of its group with the same area, site and footprint and another Vt class, one per
/// class, ascending by leakage. Empty when the library has fewer than two classes or the cell is
/// in no group.
#[must_use]
pub fn vt_equiv(
    libs: &LibSet,
    group: &[(f64, LibCellId)],
    vt: &VtMap,
    leakage: impl Fn(&Master) -> Option<f64>,
    source: LibCellId,
) -> Vec<LibCellId> {
    if vt.classes() < 2 || group.is_empty() {
        return Vec::new();
    }
    let src = libs.master(source);
    let area = src.area_um2.unwrap_or(0.0);
    let item = |c: LibCellId| VtItem {
        cell: c,
        class: vt.class(c),
        leak: leakage(libs.master(c)),
        name: libs.master(c).name.clone(),
    };
    let mut items = vec![item(source)];
    for &(a, c) in group {
        let m = libs.master(c);
        if c == source
            || vt.class(c) == vt.class(source)
            || !same_area(a, area)
            || m.site != src.site
            || m.liberty_footprint != src.liberty_footprint
        {
            continue;
        }
        items.push(item(c));
    }
    order_equiv(items, &src.name)
        .into_iter()
        .map(|i| i.cell)
        .collect()
}

/// The fastest cell of the Vt-equivalent list that does not weaken any output (`selectBetter
/// RfDriveVtCell`): the cells after `curr` in the list (the leakier ones) are taken in turn, and
/// one replaces the running best when none of its outputs has a larger drive resistance, on the
/// rising or the falling edge, than the running best. `drives` gives the resistances of a cell
/// per output pin, `[rise, fall]`; a candidate with fewer outputs weakens. `None` when no cell
/// replaces `curr`.
#[must_use]
pub fn better_drive(
    list: &[LibCellId],
    curr: LibCellId,
    drives: impl Fn(LibCellId) -> Vec<[f64; 2]>,
) -> Option<LibCellId> {
    let pos = list.iter().position(|&c| c == curr)?;
    let mut best = curr;
    for &cand in &list[pos + 1..] {
        let (b, c) = (drives(best), drives(cand));
        let weakens = b
            .iter()
            .enumerate()
            .any(|(i, x)| c.get(i).is_none_or(|y| y[0] > x[0] || y[1] > x[1]));
        if !weakens {
            best = cand;
        }
    }
    (best != curr).then_some(best)
}

/// The output pins of a cell, in pin order.
#[must_use]
pub fn outputs(m: &Master) -> Vec<u16> {
    m.pins
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            p.direction == PinDirection::Output && matches!(p.use_, PinUse::Signal | PinUse::Clock)
        })
        .filter_map(|(i, _)| u16::try_from(i).ok())
        .collect()
}

/// Whether two cells are both buffers or both inverters.
#[must_use]
pub fn same_repeater(a: &Master, b: &Master) -> bool {
    match (a.repeater(), b.repeater()) {
        (Some(x), Some(y)) => {
            matches!(
                (x.kind, y.kind),
                (Repeater::Buffer, Repeater::Buffer) | (Repeater::Inverter, Repeater::Inverter)
            )
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(c: u32, class: u32, leak: Option<f64>, name: &str) -> VtItem {
        VtItem {
            cell: LibCellId::new(c),
            class,
            leak,
            name: name.to_string(),
        }
    }

    fn cells(v: &[VtItem]) -> Vec<u32> {
        v.iter().map(|i| i.cell.raw()).collect()
    }

    #[test]
    fn declared_labels_are_ranked_by_mean_leakage_not_by_their_text() {
        // The text order of the labels (L, R, SL) is not the order of the leakage (R, L, SL).
        let cells = [
            (Some("L"), Some(0.7)),
            (Some("R"), Some(0.07)),
            (Some("SL"), Some(7.6)),
            (Some("R"), Some(0.09)),
            (None, Some(1.0)),
            (Some("L"), None),
        ];
        // R has the least mean, then L (0.35, a missing figure counts as zero), then SL; a cell
        // with no label is class 0.
        assert_eq!(by_label(&cells), vec![2, 1, 3, 1, 0, 2]);
    }

    #[test]
    fn equal_means_are_numbered_by_the_label_text_only_to_keep_the_order_stable() {
        let a = [(Some("B"), Some(1.0)), (Some("A"), Some(1.0))];
        assert_eq!(by_label(&a), vec![2, 1]);
        let b = [(Some("A"), Some(1.0)), (Some("B"), Some(1.0))];
        assert_eq!(by_label(&b), vec![1, 2]);
    }

    #[test]
    fn the_classes_among_the_buffers_are_counted_from_the_labels() {
        let class = by_label(&[
            (Some("R"), Some(0.1)),
            (Some("L"), Some(0.7)),
            (Some("SL"), Some(7.0)),
            (Some("R"), Some(0.2)),
        ]);
        let ids = |v: &[u32]| v.iter().map(|&i| LibCellId::new(i)).collect::<Vec<_>>();
        // Buffers of all three classes: a Vt move exists; of one class: none.
        assert_eq!(
            VtMap::counted(class.clone(), &ids(&[0, 1, 2, 3])).classes(),
            3
        );
        assert_eq!(VtMap::counted(class, &ids(&[0, 3])).classes(), 1);
    }

    #[test]
    fn the_equivalents_are_one_per_class_in_ascending_leakage() {
        // INVx3 in the three classes of the platform, the leakier the faster.
        let v = order_equiv(
            vec![
                item(2, 3, Some(7.66), "INVx3_ASAP7_75t_SL"),
                item(0, 1, Some(0.0767), "INVx3_ASAP7_75t_R"),
                item(1, 2, Some(0.755), "INVx3_ASAP7_75t_L"),
            ],
            "INVx3_ASAP7_75t_R",
        );
        assert_eq!(cells(&v), vec![0, 1, 2]);
    }

    #[test]
    fn of_two_cells_in_one_class_the_one_whose_name_matches_the_source_stays() {
        // Two L cells of the same area: the one sharing the longer prefix with the source stays,
        // whichever has the lower leakage, and an equal prefix keeps the later.
        let v = order_equiv(
            vec![
                item(0, 1, Some(1.0), "BUFx2_R"),
                item(1, 2, Some(2.0), "BUFx2_L"),
                item(2, 2, Some(3.0), "BUFx3_L"),
            ],
            "BUFx2_R",
        );
        assert_eq!(cells(&v), vec![0, 1]);
        let v = order_equiv(
            vec![
                item(0, 1, Some(1.0), "AAA"),
                item(1, 2, Some(2.0), "BBB"),
                item(2, 2, Some(3.0), "CCC"),
            ],
            "AAA",
        );
        assert_eq!(cells(&v), vec![0, 2]);
    }

    #[test]
    fn a_cell_without_leakage_orders_as_zero() {
        let v = order_equiv(vec![item(0, 1, Some(5.0), "a"), item(1, 2, None, "b")], "a");
        assert_eq!(cells(&v), vec![1, 0]);
    }

    fn drives(table: &[(u32, Vec<[f64; 2]>)]) -> impl Fn(LibCellId) -> Vec<[f64; 2]> + '_ {
        move |c| {
            table
                .iter()
                .find(|(i, _)| *i == c.raw())
                .map(|(_, d)| d.clone())
                .unwrap_or_default()
        }
    }

    #[test]
    fn the_swap_takes_the_leakiest_cell_that_weakens_no_output() {
        let id = LibCellId::new;
        let t = [
            (0, vec![[3.0, 2.0]]),
            (1, vec![[2.5, 1.9]]),
            (2, vec![[2.2, 1.7]]),
        ];
        assert_eq!(
            better_drive(&[id(0), id(1), id(2)], id(0), drives(&t)),
            Some(id(2))
        );
        // From the middle only the leakier cell is looked at.
        assert_eq!(
            better_drive(&[id(0), id(1), id(2)], id(1), drives(&t)),
            Some(id(2))
        );
        // The leakiest cell has the highest leakage: nothing is left to take.
        assert_eq!(
            better_drive(&[id(0), id(1), id(2)], id(2), drives(&t)),
            None
        );
    }

    #[test]
    fn a_cell_that_is_weaker_on_one_edge_is_skipped_and_the_best_so_far_stays() {
        let id = LibCellId::new;
        let t = [
            (0, vec![[3.0, 2.0]]),
            (1, vec![[2.0, 1.5]]),
            // Faster on the rising edge, weaker on the falling edge than cell 1: skipped.
            (2, vec![[1.8, 1.6]]),
        ];
        assert_eq!(
            better_drive(&[id(0), id(1), id(2)], id(0), drives(&t)),
            Some(id(1))
        );
    }

    #[test]
    fn a_later_cell_is_compared_with_the_running_best_not_with_the_current_cell() {
        let id = LibCellId::new;
        let t = [
            (0, vec![[3.0, 2.0]]),
            (1, vec![[1.0, 1.0]]),
            // Not weaker than cell 0 but weaker than cell 1, the running best: skipped.
            (2, vec![[2.0, 1.5]]),
        ];
        assert_eq!(
            better_drive(&[id(0), id(1), id(2)], id(0), drives(&t)),
            Some(id(1))
        );
    }

    #[test]
    fn a_cell_with_fewer_outputs_weakens() {
        let id = LibCellId::new;
        let t = [(0, vec![[3.0, 2.0], [3.0, 2.0]]), (1, vec![[1.0, 1.0]])];
        assert_eq!(better_drive(&[id(0), id(1)], id(0), drives(&t)), None);
    }

    #[test]
    fn a_cell_outside_the_list_has_no_swap() {
        let id = LibCellId::new;
        let t = [(0, vec![[3.0, 2.0]]), (1, vec![[1.0, 1.0]])];
        assert_eq!(better_drive(&[id(1)], id(0), drives(&t)), None);
    }

    #[test]
    fn the_areas_are_equal_within_a_relative_millionth() {
        assert!(same_area(0.07290, 0.072_900_01));
        assert!(!same_area(0.0729, 0.0875));
    }
}
