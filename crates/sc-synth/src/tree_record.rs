//! The plans of the counter trees that the pass `tree_arrival` of the stage `datapath` built,
//! stored in the design under the extension `tree_arrival`, so that the golden side of
//! `synth.check` can build the same tree and the two sides share its internal points.
//!
//! The record is a claim, never trusted: a reader builds the tree of a plan over its own matrix
//! and the comparison decides. It holds, for each rebuilt `Sum` region in region order:
//!
//! - the region;
//! - the height of each column of the matrix the plan was made on: the bits that
//!   `lower::place_rows` placed for the addends of the record, then the constant 1 at the end of
//!   each column whose bit of the constant is set (`Matrix::into_columns`); a reader whose own
//!   matrix has other heights (logic optimisation made a role literal a constant) cannot
//!   replay the plan;
//! - the counters in creation order, each its three input signals by pin, the slowest pin
//!   first, the third `NONE` for a half adder. A signal below `n` (the sum of the heights) is bit
//!   `i` of the matrix in column-major order (column 0 from its first bit, then column 1, ...);
//!   counter `k` makes the signals `n + 2k` (its sum, in the column of its inputs) and
//!   `n + 2k + 1` (its carry, in the next column), and reads only signals made before it;
//! - the two rows: for each column the signal of row 0 and of row 1, `NONE` for the constant 0.
//!   They are the operands `a` and `b` of the final adder of the table with the carry-in 0.
//!
//! The record is written by the stage `datapath` and removed by the stages `elaborate` and
//! `lower`, which make the regions again. The golden side of `synth.check` reads it
//! (`lower::replay`): it builds the tree of each plan that fits its own matrix
//! ([`TreePlan::fit`]) and proves it like every tree it builds.

use std::sync::Arc;

use craft_core::id::DpRegionId;
use craft_db::checkpoint::{CheckpointError, ElemKind, RawSection, SectionDoc};
use craft_db::{Column, ExtReader, Extension, ExtensionDef};

use crate::tdm::Plan;

/// The mark of a signal that is none: the third input of a half adder, an empty row.
pub const NONE: u32 = u32::MAX;

/// The extension definition of [`TreeRecord`].
pub static TREE_ARRIVAL: ExtensionDef = ExtensionDef {
    name: "tree_arrival",
    about: "The plans of the counter trees that the pass `tree_arrival` of the stage `datapath` \
            built from arrival times, one for each rebuilt sum region, for the golden side of \
            `synth.check`.",
    sections: &[
        SectionDoc {
            name: "tree_arrival.col_end",
            kind: ElemKind::U32,
            doc: "For each region, the end of its columns in `tree_arrival.height` (a running sum).",
        },
        SectionDoc {
            name: "tree_arrival.counter_end",
            kind: ElemKind::U32,
            doc: "For each region, the end of its counters (a running sum); counter `c` has the three entries `3c` to `3c + 2` of `tree_arrival.counter_in`.",
        },
        SectionDoc {
            name: "tree_arrival.counter_in",
            kind: ElemKind::U32,
            doc: "The three input signals of each counter by pin, the slowest pin first; the third is 4294967295 for a half adder. A signal below `n`, the sum of the heights of the region, is bit `i` of its matrix in column-major order; counter `k` of the region makes `n + 2k` (the sum) and `n + 2k + 1` (the carry), and reads only signals made before it.",
        },
        SectionDoc {
            name: "tree_arrival.height",
            kind: ElemKind::U32,
            doc: "The height of each column of the matrix of the region: the bits of the rows of its addends, then the constant 1 where the bit of the constant is set.",
        },
        SectionDoc {
            name: "tree_arrival.region",
            kind: ElemKind::U32,
            doc: "The rebuilt sum regions, ascending.",
        },
        SectionDoc {
            name: "tree_arrival.row",
            kind: ElemKind::U32,
            doc: "Two entries for each column of each region: the signal of row 0 and of row 1 of the final adder, 4294967295 for the constant 0.",
        },
    ],
    load,
};

/// The plan of one rebuilt region, as the record holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreePlan {
    /// The `Sum` region.
    pub region: DpRegionId,
    /// The height of each column of its matrix.
    pub heights: Vec<u32>,
    /// The input signals of each counter by pin, slowest first; the third is [`NONE`] for a
    /// half adder.
    pub counters: Vec<[u32; 3]>,
    /// The two rows: for each column the signal of row 0 and of row 1, [`NONE`] for none.
    pub rows: Vec<[u32; 2]>,
}

impl TreePlan {
    /// The record of `plan`, made over columns of the heights `heights`, for `region`.
    #[must_use]
    pub fn of(region: DpRegionId, heights: &[usize], plan: &Plan) -> TreePlan {
        let u = |x: usize| u32::try_from(x).unwrap_or(NONE);
        TreePlan {
            region,
            heights: heights.iter().map(|h| u(*h)).collect(),
            counters: plan
                .counters
                .iter()
                .map(|c| [c.ins[0], c.ins[1], if c.half { NONE } else { c.ins[2] }])
                .collect(),
            rows: plan
                .cols
                .iter()
                .map(|c| {
                    [
                        c.first().copied().unwrap_or(NONE),
                        c.get(1).copied().unwrap_or(NONE),
                    ]
                })
                .collect(),
        }
    }
}

/// The faults of the tests of the golden side: a record changed before the golden side reads
/// it. A reader must refuse each (the shape check of [`TreePlan::fit`]) or build a tree that its
/// proof does not prove; the comparison of a correct netlist with that golden side is never a
/// difference.
#[doc(hidden)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum TreeRecordFault {
    /// The first input of the first counter and the first bit of the next column that has one
    /// trade places everywhere they are read.
    SwapColumns,
    /// [`TreeRecordFault::SwapColumns`], and the reader builds the plan without its shape check:
    /// the proof of the tree must refuse it.
    SwapColumnsUnchecked,
    /// The last counter is left out.
    DropCounter,
    /// Row 0 of the first column that has one names the signal of row 0 of the next column that
    /// has one.
    WrongRow,
    /// The first column is one bit higher.
    HeightOffByOne,
}

impl TreeRecordFault {
    /// Whether the reader leaves out the shape check.
    #[must_use]
    pub fn unchecked(self) -> bool {
        self == TreeRecordFault::SwapColumnsUnchecked
    }
}

/// Why a plan does not fit a matrix.
fn refuse(what: String) -> Result<(), String> {
    Err(what)
}

impl TreePlan {
    /// This plan with the fault `fault` of the tests.
    #[must_use]
    pub fn faulted(&self, fault: TreeRecordFault) -> TreePlan {
        let mut p = self.clone();
        match fault {
            TreeRecordFault::SwapColumns | TreeRecordFault::SwapColumnsUnchecked => {
                let first_bit: Vec<u32> = p
                    .heights
                    .iter()
                    .scan(0u32, |at, h| {
                        let s = *at;
                        *at += *h;
                        Some(s)
                    })
                    .collect();
                let Some(c0) = p.counters.first().map(|c| c[0]) else {
                    return p;
                };
                let col_of = |s: u32| first_bit.iter().rposition(|f| *f <= s);
                let Some(col) = col_of(c0) else { return p };
                let Some(other) = (col + 1..p.heights.len())
                    .find(|c| p.heights[*c] > 0)
                    .map(|c| first_bit[c])
                else {
                    return p;
                };
                let swap = |x: &mut u32| {
                    if *x == c0 {
                        *x = other;
                    } else if *x == other {
                        *x = c0;
                    }
                };
                p.counters.iter_mut().flatten().for_each(swap);
                p.rows.iter_mut().flatten().for_each(swap);
            }
            TreeRecordFault::DropCounter => {
                p.counters.pop();
            }
            TreeRecordFault::WrongRow => {
                let firsts: Vec<usize> = (0..p.rows.len())
                    .filter(|c| p.rows[*c][0] != NONE)
                    .take(2)
                    .collect();
                if let [a, b] = firsts[..] {
                    p.rows[a][0] = p.rows[b][0];
                }
            }
            TreeRecordFault::HeightOffByOne => {
                if let Some(h) = p.heights.first_mut() {
                    *h += 1;
                }
            }
        }
        p
    }

    /// Whether the plan can be built over `inputs` matrix bits without reading a signal that
    /// does not exist: every counter reads only signals made before it and every row names a
    /// signal of the plan. This holds for every plan that [`TreePlan::fit`] takes.
    ///
    /// # Errors
    /// The first index that is out of range, in words.
    pub fn buildable(&self, inputs: usize) -> Result<(), String> {
        for (k, c) in self.counters.iter().enumerate() {
            let made = inputs + 2 * k;
            for (p, s) in c.iter().enumerate() {
                if p == 2 && *s == NONE {
                    continue;
                }
                if *s as usize >= made {
                    return refuse(format!(
                        "counter {k} reads the signal {s}, which is not made before it"
                    ));
                }
            }
        }
        let total = inputs + 2 * self.counters.len();
        if let Some(s) = self
            .rows
            .iter()
            .flatten()
            .find(|s| **s != NONE && **s as usize >= total)
        {
            return refuse(format!(
                "a row names the signal {s}, which the plan does not make"
            ));
        }
        Ok(())
    }

    /// The shape check of a reader: whether this plan is a counter tree of a matrix with the
    /// column heights `heights`, so that its two rows add up to the sum of the matrix modulo
    /// `2^w` (`w` the number of columns). The heights are those of the plan; every counter reads
    /// signals made before it, all of one column, and puts its sum in that column and its carry
    /// in the next; every row names a signal of its own column; every signal of a column below
    /// `w` is read exactly once (by a counter or a row) and no signal twice. A reader that finds
    /// a plan that does not fit builds the tree it builds without a record.
    ///
    /// # Errors
    /// The first thing that does not fit, in words.
    pub fn fit(&self, heights: &[usize]) -> Result<(), String> {
        let w = heights.len();
        if self.heights.len() != w {
            return refuse(format!(
                "the plan has {} columns and the sum {w}",
                self.heights.len()
            ));
        }
        if let Some(c) = (0..w).find(|c| self.heights[*c] as usize != heights[*c]) {
            return refuse(format!(
                "column {c} has {} bits in the plan and {} in the sum",
                self.heights[c], heights[c]
            ));
        }
        if self.rows.len() != w {
            return refuse(format!(
                "the plan has rows for {} columns and the sum {w}",
                self.rows.len()
            ));
        }
        let inputs: usize = heights.iter().sum();
        self.buildable(inputs)?;
        let total = inputs + 2 * self.counters.len();
        let mut col: Vec<usize> = Vec::with_capacity(total);
        for (c, h) in heights.iter().enumerate() {
            col.extend(std::iter::repeat_n(c, *h));
        }
        let mut read = vec![false; total];
        for (k, c) in self.counters.iter().enumerate() {
            let used = if c[2] == NONE { 2 } else { 3 };
            let mut at: Option<usize> = None;
            for s in &c[..used] {
                let s = *s as usize;
                if read[s] {
                    return refuse(format!("the signal {s} is read twice"));
                }
                read[s] = true;
                match at {
                    None => at = Some(col[s]),
                    Some(a) if a != col[s] => {
                        return refuse(format!("counter {k} reads the columns {a} and {}", col[s]));
                    }
                    Some(_) => {}
                }
            }
            let a = at.unwrap_or(0);
            col.push(a);
            col.push(a + 1);
        }
        for (c, r) in self.rows.iter().enumerate() {
            for s in r.iter().filter(|s| **s != NONE) {
                let s = *s as usize;
                if col[s] != c {
                    return refuse(format!(
                        "the row of column {c} names a signal of column {}",
                        col[s]
                    ));
                }
                if read[s] {
                    return refuse(format!("the signal {s} is read twice"));
                }
                read[s] = true;
            }
        }
        if let Some(s) = (0..total).find(|s| !read[*s] && col[*s] < w) {
            return refuse(format!(
                "the signal {s} of column {} is read by nothing",
                col[s]
            ));
        }
        Ok(())
    }
}

/// The sections of a record as plain lists.
struct Raw {
    region: Vec<u32>,
    col_end: Vec<u32>,
    height: Vec<u32>,
    counter_end: Vec<u32>,
    counter_in: Vec<u32>,
    row: Vec<u32>,
}

/// The plans of the rebuilt regions, in region order.
#[derive(Clone, Debug, Default)]
pub struct TreeRecord {
    region: Column<u32>,
    col_end: Column<u32>,
    height: Column<u32>,
    counter_end: Column<u32>,
    counter_in: Column<u32>,
    row: Column<u32>,
}

impl TreeRecord {
    /// The record of `plans`, in region order (a later plan of a region replaces an earlier one).
    #[must_use]
    pub fn of(plans: &[TreePlan]) -> TreeRecord {
        let mut by: Vec<&TreePlan> = plans.iter().collect();
        by.sort_by_key(|p| p.region);
        by.dedup_by_key(|p| p.region);
        let mut s = TreeRecord::default();
        for p in by {
            s.region.push(p.region.raw());
            for h in &p.heights {
                s.height.push(*h);
            }
            s.col_end.push(s.height.len());
            for c in &p.counters {
                for x in c {
                    s.counter_in.push(*x);
                }
            }
            s.counter_end.push(s.counter_in.len() / 3);
            for r in &p.rows {
                s.row.push(r[0]);
                s.row.push(r[1]);
            }
        }
        s
    }

    /// This record with the plans `plans` in place of the plans of their regions.
    #[must_use]
    pub fn with(&self, plans: &[TreePlan]) -> TreeRecord {
        let mut all: Vec<TreePlan> = plans.to_vec();
        let new: Vec<DpRegionId> = plans.iter().map(|p| p.region).collect();
        all.extend(
            self.plans()
                .into_iter()
                .filter(|p| !new.contains(&p.region)),
        );
        TreeRecord::of(&all)
    }

    /// The sections as plain lists, for the readers.
    fn raw(&self) -> Raw {
        let v = |c: &Column<u32>| c.iter().copied().collect::<Vec<u32>>();
        Raw {
            region: v(&self.region),
            col_end: v(&self.col_end),
            height: v(&self.height),
            counter_end: v(&self.counter_end),
            counter_in: v(&self.counter_in),
            row: v(&self.row),
        }
    }

    /// The plans, in region order.
    #[must_use]
    pub fn plans(&self) -> Vec<TreePlan> {
        let r = self.raw();
        let (mut col, mut ctr) = (0usize, 0usize);
        let mut out = Vec::with_capacity(r.region.len());
        for (k, reg) in r.region.iter().enumerate() {
            let ce = r.col_end.get(k).map_or(col, |x| *x as usize);
            let ke = r.counter_end.get(k).map_or(ctr, |x| *x as usize);
            let heights: Vec<u32> = r.height.get(col..ce).unwrap_or(&[]).to_vec();
            let counters: Vec<[u32; 3]> = r
                .counter_in
                .get(3 * ctr..3 * ke)
                .unwrap_or(&[])
                .as_chunks::<3>()
                .0
                .to_vec();
            let rows: Vec<[u32; 2]> = r
                .row
                .get(2 * col..2 * ce)
                .unwrap_or(&[])
                .as_chunks::<2>()
                .0
                .to_vec();
            out.push(TreePlan {
                region: DpRegionId::new(*reg),
                heights,
                counters,
                rows,
            });
            col = ce;
            ctr = ke;
        }
        out
    }

    /// The plan of `region`, if the record holds one.
    #[must_use]
    pub fn plan_of(&self, region: DpRegionId) -> Option<TreePlan> {
        self.plans().into_iter().find(|p| p.region == region)
    }

    /// Whether the record holds no plan.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.region.is_empty()
    }
}

/// The shape checks of a loaded record: running sums that ascend to the ends of their sections,
/// regions that ascend, counters that read only signals made before them and rows that name a
/// signal of their region. A reader never panics on a record that passed them.
fn check(s: &TreeRecord) -> Result<(), (&'static str, &'static str)> {
    let s = s.raw();
    let n = s.region.len();
    if s.col_end.len() != n || s.counter_end.len() != n {
        return Err(("tree_arrival.col_end", "not one entry for each region"));
    }
    if !s.region.windows(2).all(|w| w[0] < w[1]) {
        return Err(("tree_arrival.region", "the regions do not ascend strictly"));
    }
    if !s.counter_in.len().is_multiple_of(3) {
        return Err((
            "tree_arrival.counter_in",
            "not three entries for each counter",
        ));
    }
    if s.row.len() != 2 * s.height.len() {
        return Err(("tree_arrival.row", "not two entries for each column"));
    }
    let (mut col, mut ctr) = (0usize, 0usize);
    for k in 0..n {
        let ce = s.col_end[k] as usize;
        let ke = s.counter_end[k] as usize;
        if ce < col || ce > s.height.len() {
            return Err((
                "tree_arrival.col_end",
                "a running sum that falls or passes the end",
            ));
        }
        if ke < ctr || ke > s.counter_in.len() / 3 {
            return Err((
                "tree_arrival.counter_end",
                "a running sum that falls or passes the end",
            ));
        }
        let inputs: u64 = s.height[col..ce].iter().map(|h| u64::from(*h)).sum();
        for (k2, c) in (ctr..ke).enumerate() {
            let made = inputs + 2 * k2 as u64;
            for p in 0..3 {
                let x = s.counter_in[3 * c + p];
                if !(u64::from(x) < made || (p == 2 && x == NONE)) {
                    return Err((
                        "tree_arrival.counter_in",
                        "a counter reads a signal not made before it",
                    ));
                }
            }
        }
        let signals = inputs + 2 * (ke - ctr) as u64;
        if s.row[2 * col..2 * ce]
            .iter()
            .any(|&x| x != NONE && u64::from(x) >= signals)
        {
            return Err(("tree_arrival.row", "a row names no signal of its region"));
        }
        col = ce;
        ctr = ke;
    }
    if col != s.height.len() || ctr != s.counter_in.len() / 3 {
        return Err(("tree_arrival.col_end", "entries past the last region"));
    }
    Ok(())
}

fn load(r: &ExtReader<'_>) -> Result<Arc<dyn Extension>, CheckpointError> {
    let s = TreeRecord {
        region: r.column("tree_arrival.region", Some::<u32>)?,
        col_end: r.column("tree_arrival.col_end", Some::<u32>)?,
        height: r.column("tree_arrival.height", Some::<u32>)?,
        counter_end: r.column("tree_arrival.counter_end", Some::<u32>)?,
        counter_in: r.column("tree_arrival.counter_in", Some::<u32>)?,
        row: r.column("tree_arrival.row", Some::<u32>)?,
    };
    check(&s).map_err(|(sec, what)| r.malformed(sec, what))?;
    Ok(Arc::new(s))
}

impl Extension for TreeRecord {
    fn def(&self) -> &'static ExtensionDef {
        &TREE_ARRIVAL
    }

    fn sections(&self) -> Result<Vec<RawSection<'_>>, CheckpointError> {
        Ok(vec![
            RawSection::pod("tree_arrival.col_end", ElemKind::U32, &self.col_end),
            RawSection::pod("tree_arrival.counter_end", ElemKind::U32, &self.counter_end),
            RawSection::pod("tree_arrival.counter_in", ElemKind::U32, &self.counter_in),
            RawSection::pod("tree_arrival.height", ElemKind::U32, &self.height),
            RawSection::pod("tree_arrival.region", ElemKind::U32, &self.region),
            RawSection::pod("tree_arrival.row", ElemKind::U32, &self.row),
        ])
    }

    fn content_eq(&self, other: &dyn Extension) -> bool {
        other
            .downcast_ref::<TreeRecord>()
            .is_some_and(|o| self.plans() == o.plans())
    }

    fn retag(&self, from: DpRegionId, _: Option<DpRegionId>) -> Option<Arc<dyn Extension>> {
        // A region that is dissolved or merged is no rebuilt tree any more: its plan goes.
        if !self.region.iter().any(|r| *r == from.raw()) {
            return None;
        }
        let keep: Vec<TreePlan> = self
            .plans()
            .into_iter()
            .filter(|p| p.region != from)
            .collect();
        Some(Arc::new(TreeRecord::of(&keep)))
    }

    fn dp_region_modules(&self, _: DpRegionId) -> Vec<u32> {
        Vec::new()
    }

    fn dp_region_tag_end(&self) -> u32 {
        0
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;
    use crate::tdm::{CounterModel, TdmFault, plan};

    /// A plan goes into the record and comes back the same, and a second plan of the region
    /// replaces the first; the shape check takes it.
    #[test]
    fn a_plan_comes_back_as_it_went_in() {
        let arr = vec![vec![0, 0, 0, 5], vec![0, 0, 0], vec![0]];
        let p = plan(&arr, &CounterModel::gates(), TdmFault::None);
        let a = TreePlan::of(DpRegionId::new(3), &[4, 3, 1], &p);
        let b = TreePlan::of(DpRegionId::new(1), &[4, 3, 1], &p);
        let rec = TreeRecord::of(&[a.clone(), b.clone()]);
        assert_eq!(rec.plans(), [b.clone(), a.clone()]);
        assert!(check(&rec).is_ok());
        let mut c = a.clone();
        c.rows[0] = [NONE, NONE];
        let rec2 = rec.with(&[c.clone()]);
        assert_eq!(rec2.plan_of(DpRegionId::new(3)), Some(c));
        assert_eq!(rec2.plans().len(), 2);
        assert!(rec.retag(DpRegionId::new(1), None).is_some());
        assert!(rec.retag(DpRegionId::new(7), None).is_none());
    }

    /// A plan fits the matrix it was made on, and each fault of the record is refused by the
    /// shape check of a reader, which a plan over other heights does not fit either. Mutation:
    /// the column test of the counters left out lets `SwapColumns` through.
    #[test]
    fn a_plan_fits_its_matrix_and_each_fault_is_refused() {
        let arr = vec![
            vec![0, 0, 0, 5],
            vec![0, 0, 0, 9, 9],
            vec![0, 0, 1],
            vec![2],
        ];
        let heights: Vec<usize> = arr.iter().map(Vec::len).collect();
        let p = plan(&arr, &CounterModel::gates(), TdmFault::None);
        let tp = TreePlan::of(DpRegionId::new(2), &heights, &p);
        assert_eq!(tp.fit(&heights), Ok(()));
        let mut other = heights.clone();
        other[3] += 1;
        assert!(tp.fit(&other).unwrap_err().contains("column 3"));
        for f in [
            TreeRecordFault::SwapColumns,
            TreeRecordFault::SwapColumnsUnchecked,
            TreeRecordFault::DropCounter,
            TreeRecordFault::WrongRow,
            TreeRecordFault::HeightOffByOne,
        ] {
            let bad = tp.faulted(f);
            assert_ne!(bad, tp, "{f:?} changes the plan");
            assert!(bad.fit(&heights).is_err(), "{f:?} fits");
        }
        // A swap keeps every index in range: the plan can be built, only the shape is wrong.
        let n: usize = heights.iter().sum();
        assert_eq!(
            tp.faulted(TreeRecordFault::SwapColumns).buildable(n),
            Ok(())
        );
    }

    /// A counter that reads a signal made after it is refused by the shape check.
    #[test]
    fn a_counter_that_reads_ahead_is_refused() {
        let p = TreePlan {
            region: DpRegionId::new(0),
            heights: vec![3],
            counters: vec![[0, 1, 3]],
            rows: vec![[3, NONE]],
        };
        let rec = TreeRecord::of(&[p]);
        assert_eq!(
            check(&rec),
            Err((
                "tree_arrival.counter_in",
                "a counter reads a signal not made before it"
            ))
        );
    }
}
