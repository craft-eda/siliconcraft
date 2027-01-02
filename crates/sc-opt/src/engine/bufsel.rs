//! The buffer list of the legacy setup repair: the buffers the published resizer keeps out of
//! the library before any move reads them \[@openroad-rsz-setup-code\] (`Resizer::findBuffers`,
//! `getBufferList`): the list is ordered by Vt class and drive resistance, the data family and
//! the second most leaky Vt class are kept, and of each of five drive buckets the two buffers of
//! least drive resistance times input capacitance (one per dominant site when the library has
//! two sites). The buffer move searches over the fast buffers of this list
//! ([`super::rebuf::Sizes`]), the split takes its last cell, the target slews are the mean of its
//! cells. A user list (`opt.buffers`) is the input of the pruning.
//!
//! The family of a buffer is its Liberty `cell_footprint`, never its name. The data family is
//! the footprint that the most buffers have (ties: the one with the smallest cell, then the
//! footprint text); the buffers of another footprint (clock buffers, delay cells) go. A buffer
//! with no footprint in a library that gives its buffers one cannot be classified: it goes and
//! is listed in [`Pruned::unclassified`]. When no buffer has a footprint the library does not
//! tell its families apart and every buffer stays ([`Pruned::no_families`]). The published code
//! keeps a footprint only when more than half of the buffers have it and drops the cells with
//! `CLKBUF` in their name.

use std::collections::BTreeMap;

use craft_core::id::LibCellId;

/// A buffer with what the pruning reads.
#[derive(Clone, Debug)]
pub struct BufCand {
    /// The cell.
    pub cell: LibCellId,
    /// The Liberty footprint, empty for none.
    pub footprint: String,
    /// The Vt class.
    pub vt: u32,
    /// The site of the cell.
    pub site: Option<u32>,
    /// The drive resistance of the output in kOhm.
    pub drive_res: f64,
    /// The input capacitance in fF.
    pub in_cap: f64,
    /// The leakage in nW.
    pub leak: Option<f64>,
    /// The area in um2.
    pub area: f64,
}

/// The kept buffers, in the order of the published list, and the one of lowest drive.
#[derive(Clone, Debug, PartialEq)]
pub struct Pruned {
    /// The kept buffers (`buffer_cells_`).
    pub cells: Vec<LibCellId>,
    /// The last of them (`buffer_lowest_drive_`).
    pub lowest: LibCellId,
    /// The buffers with no footprint in a library that gives its buffers one, in cell order:
    /// they cannot be classified and are kept out.
    pub unclassified: Vec<LibCellId>,
    /// The buffers of a footprint other than the data family, in cell order, which are kept out.
    pub other_family: Vec<LibCellId>,
    /// The footprints of the library name one size each (every cell of the largest one has the
    /// same area), so they are no families and every buffer is a candidate.
    pub per_size: bool,
    /// No buffer has a footprint: the library does not tell its families apart and every
    /// buffer is a candidate.
    pub no_families: bool,
}

/// The test faults of the pruning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faults {
    /// Every family and the unclassified buffers stay in the list.
    pub any_family: bool,
}

/// The data family of `cands`: the footprint the most of them have; ties go to the footprint
/// with the smallest cell, then to the footprint text. None when no buffer has a footprint.
fn data_family<'a>(cands: &[&'a BufCand]) -> Option<&'a str> {
    let mut families: BTreeMap<&str, (usize, f64)> = BTreeMap::new();
    for c in cands.iter().filter(|c| !c.footprint.is_empty()) {
        let e = families
            .entry(c.footprint.as_str())
            .or_insert((0, f64::INFINITY));
        e.0 += 1;
        e.1 = e.1.min(c.area);
    }
    families
        .iter()
        .max_by(|a, b| {
            a.1.0
                .cmp(&b.1.0)
                .then(b.1.1.total_cmp(&a.1.1))
                .then(b.0.cmp(a.0))
        })
        .map(|(f, _)| *f)
}

/// The number of drive buckets.
const BUCKETS: usize = 5;

/// The pruned buffer list of `cands`; none when no buffer is left.
#[must_use]
pub fn find_buffers(cands: &[BufCand]) -> Option<Pruned> {
    find_buffers_with(cands, Faults::default())
}

/// [`find_buffers`] under the test faults `faults`.
#[must_use]
pub fn find_buffers_with(cands: &[BufCand], faults: Faults) -> Option<Pruned> {
    let all: Vec<&BufCand> = cands.iter().collect();
    let named = data_family(&all);
    // A family holds the sizes of one function. A footprint whose cells all have one area names
    // a size, not a family: such a library is taken whole.
    let per_size = named.is_some_and(|f| {
        let mut areas = cands.iter().filter(|c| c.footprint == f).map(|c| c.area);
        let first = areas.next();
        cands.len() > 1 && areas.all(|a| Some(a) == first)
    });
    let family = named.filter(|_| !faults.any_family && !per_size);
    let no_families = cands.iter().all(|c| c.footprint.is_empty());
    let mut unclassified: Vec<LibCellId> = Vec::new();
    let mut other_family: Vec<LibCellId> = Vec::new();
    let mut list: Vec<&BufCand> = Vec::new();
    for c in all {
        match family {
            Some(_) if c.footprint.is_empty() => unclassified.push(c.cell),
            Some(f) if c.footprint != f => other_family.push(c.cell),
            _ => list.push(c),
        }
    }
    unclassified.sort_unstable();
    other_family.sort_unstable();
    list.sort_by(|a, b| {
        a.vt.cmp(&b.vt)
            .then(a.drive_res.total_cmp(&b.drive_res))
            .then(a.cell.cmp(&b.cell))
    });
    if list.is_empty() {
        return None;
    }
    let n = list.len();
    let mut sites: BTreeMap<u32, usize> = BTreeMap::new();
    let mut vts: BTreeMap<u32, (usize, f64)> = BTreeMap::new();
    for c in &list {
        *sites.entry(c.site.unwrap_or(u32::MAX)).or_default() += 1;
        let e = vts.entry(c.vt).or_default();
        e.0 += 1;
        e.1 += c.leak.unwrap_or(0.0);
    }
    #[allow(clippy::cast_precision_loss, reason = "a cell count")]
    let ratio = |k: usize| k as f64 / n as f64;
    // The second most leaky Vt class, or the only one.
    #[allow(clippy::cast_precision_loss, reason = "a cell count")]
    let mut classes: Vec<(u32, f64)> = vts
        .iter()
        .map(|(&v, &(k, total))| (v, total / k as f64))
        .collect();
    classes.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
    let best_vt: Option<u32> = match classes.len() {
        0 => None,
        1 => Some(classes[0].0),
        k => Some(classes[k - 2].0),
    };
    // The dominant sites, the most buffers first.
    let mut site_list: Vec<(u32, f64)> = sites.iter().map(|(&s, &k)| (s, ratio(k))).collect();
    site_list.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let best_sites = site_list.len().min(2);

    let kept: Vec<&BufCand> = list
        .iter()
        .copied()
        .filter(|c| best_vt.is_none_or(|v| c.vt == v))
        .collect();
    let (bucket_size, remainder) = (kept.len() / BUCKETS, kept.len() % BUCKETS);
    let mut out: Vec<LibCellId> = Vec::new();
    for bucket in 0..BUCKETS {
        let start = bucket * bucket_size + bucket.min(remainder);
        let end = start + bucket_size + usize::from(bucket < remainder);
        let mut b: Vec<&BufCand> = kept
            .iter()
            .copied()
            .skip(start)
            .take(end.saturating_sub(start))
            .collect();
        b.sort_by(|x, y| (x.drive_res * x.in_cap).total_cmp(&(y.drive_res * y.in_cap)));
        if best_sites == 1 {
            out.extend(b.iter().take(2).map(|c| c.cell));
        } else {
            for &(site, _) in site_list.iter().take(2) {
                if let Some(c) = b.iter().find(|c| c.site.unwrap_or(u32::MAX) == site) {
                    out.push(c.cell);
                }
            }
        }
    }
    let lowest = *out.last()?;
    Some(Pruned {
        cells: out,
        lowest,
        unclassified,
        other_family,
        per_size: per_size && !faults.any_family,
        no_families,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(i: u32, drive: f64, cap: f64, clock: bool) -> BufCand {
        BufCand {
            cell: LibCellId::new(i),
            footprint: if clock { "ckb" } else { "buf" }.to_owned(),
            vt: 0,
            site: Some(0),
            drive_res: drive,
            in_cap: cap,
            leak: Some(1.0),
            area: 1.0 + f64::from(i),
        }
    }

    /// Seven buffers of one site, from the weakest (largest drive resistance) to the strongest,
    /// and a clock buffer: the clock buffer goes; of each of the five buckets (2, 2, 1, 1, 1
    /// cells of the list by drive resistance) the two of least drive resistance times input
    /// capacitance stay.
    fn library() -> Vec<BufCand> {
        vec![
            cand(0, 8.0, 1.0, false),  // R*C 8
            cand(1, 7.0, 3.0, false),  // 21
            cand(2, 4.0, 2.0, false),  // 8
            cand(3, 3.0, 4.0, false),  // 12
            cand(4, 2.0, 5.0, false),  // 10
            cand(5, 1.0, 9.0, false),  // 9
            cand(6, 0.5, 20.0, false), // 10
            cand(7, 9.0, 0.5, true),
        ]
    }

    #[test]
    fn the_clock_buffer_goes_and_two_of_each_drive_bucket_stay() {
        let p = find_buffers(&library()).unwrap();
        // By drive resistance ascending: 6, 5, 4, 3, 2, 1, 0. Buckets of 2, 2, 1, 1, 1:
        // {6, 5} -> 5 (R*C 9) then 6 (10); {4, 3} -> 3 (12)... the order inside a bucket is by
        // R*C: 6 (10) and 5 (9) give 5, 6; 4 (10) and 3 (12) give 4, 3; then 2, 1, 0 alone.
        let ids: Vec<u32> = p.cells.iter().map(|c| c.raw()).collect();
        assert_eq!(ids, vec![5, 6, 4, 3, 2, 1, 0]);
        assert_eq!(p.lowest, LibCellId::new(0));
        assert!(!ids.contains(&7));
    }

    #[test]
    fn the_footprint_most_buffers_have_is_kept() {
        let mut l = library();
        // Two delay cells of another footprint.
        let mut a = cand(8, 20.0, 1.0, false);
        a.footprint = "dly".to_owned();
        let mut b = cand(9, 30.0, 1.0, false);
        b.footprint = "dly".to_owned();
        l.extend([a, b]);
        let p = find_buffers(&l).unwrap();
        assert!(p.cells.iter().all(|c| c.raw() < 7), "{:?}", p.cells);
        assert_eq!(p.other_family.len(), 3);
        assert!(p.unclassified.is_empty() && !p.no_families);
        let any = find_buffers_with(&l, Faults { any_family: true }).unwrap();
        assert!(any.cells.iter().any(|c| c.raw() >= 7), "{:?}", any.cells);
    }

    #[test]
    fn the_data_family_is_the_largest_one_without_a_majority() {
        // Three plain buffers, two clock buffers and two delay cells: no footprint has more than
        // half of the cells, and the plain buffers are the most.
        let mut l: Vec<BufCand> = (0..7)
            .map(|i| cand(i, 8.0 - f64::from(i), 1.0, false))
            .collect();
        for c in &mut l[3..5] {
            c.footprint = "ckb".to_owned();
        }
        for c in &mut l[5..7] {
            c.footprint = "dly".to_owned();
        }
        let p = find_buffers(&l).unwrap();
        let mut ids: Vec<u32> = p.cells.iter().map(|c| c.raw()).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![0, 1, 2]);
        assert_eq!(p.other_family.len(), 4);
        // Two families of two cells: the one with the smaller cell is the data family.
        let mut t: Vec<BufCand> = (0..4)
            .map(|i| cand(i, 4.0 - f64::from(i), 1.0, i >= 2))
            .collect();
        t[3].area = 0.5;
        let p = find_buffers(&t).unwrap();
        let mut ids: Vec<u32> = p.cells.iter().map(|c| c.raw()).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![2, 3]);
    }

    #[test]
    fn footprints_that_name_one_size_each_are_no_families() {
        // Three sizes, each with its own footprint and two cells of one area: the largest
        // footprint has one area, so no buffer goes.
        let l: Vec<BufCand> = (0..6)
            .map(|i| {
                let mut c = cand(i, 6.0 - f64::from(i), 1.0, false);
                c.footprint = format!("size{}", i / 2);
                c.area = f64::from(i / 2 + 1);
                c
            })
            .collect();
        let p = find_buffers(&l).unwrap();
        assert!(p.per_size && !p.no_families);
        assert!(p.other_family.is_empty() && p.unclassified.is_empty());
        assert_eq!(p.cells.len(), 6);
    }

    #[test]
    fn a_buffer_with_no_footprint_among_footprints_is_unclassified() {
        let mut l = library();
        l[2].footprint = String::new();
        l[4].footprint = String::new();
        let p = find_buffers(&l).unwrap();
        assert_eq!(p.unclassified, vec![LibCellId::new(2), LibCellId::new(4)]);
        assert!(!p.cells.contains(&LibCellId::new(2)) && !p.cells.contains(&LibCellId::new(4)));
        assert!(!p.no_families);
    }

    #[test]
    fn a_library_with_no_footprint_keeps_every_buffer() {
        let mut l = library();
        for c in &mut l {
            c.footprint = String::new();
        }
        let p = find_buffers(&l).unwrap();
        assert!(p.no_families && p.unclassified.is_empty());
        assert_eq!(p.other_family, Vec::<LibCellId>::new());
        assert_eq!(p.cells.len(), 8);
    }

    #[test]
    fn the_second_most_leaky_vt_class_is_kept() {
        let mut l: Vec<BufCand> = (0..9)
            .map(|i| {
                let mut c = cand(i, 1.0 + f64::from(i), 1.0, false);
                c.vt = i / 3;
                c.leak = Some(f64::from(i / 3 + 1)); // class 0 least leaky, class 2 most
                c
            })
            .collect();
        l.reverse();
        let p = find_buffers(&l).unwrap();
        // Class 1 is the second most leaky: cells 3, 4, 5.
        let mut ids: Vec<u32> = p.cells.iter().map(|c| c.raw()).collect();
        ids.sort_unstable();
        assert_eq!(ids, vec![3, 4, 5]);
    }

    #[test]
    fn a_library_with_two_sites_keeps_one_buffer_per_dominant_site_of_each_bucket() {
        let l: Vec<BufCand> = (0..10)
            .map(|i| {
                let mut c = cand(i, 10.0 - f64::from(i), 1.0, false);
                c.site = Some(i % 2);
                c
            })
            .collect();
        let p = find_buffers(&l).unwrap();
        // Five buckets of two cells, each of the two sites once: all ten stay.
        assert_eq!(p.cells.len(), 10);
        let one = find_buffers(&l[..1]).unwrap();
        assert_eq!(one.cells, vec![LibCellId::new(0)]);
    }

    #[test]
    fn no_buffer_is_none() {
        assert!(find_buffers(&[]).is_none());
        // A single family is the data family, whatever it is.
        assert!(find_buffers(&[cand(0, 1.0, 1.0, true)]).is_some());
    }
}
