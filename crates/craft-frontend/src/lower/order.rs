//! Reads of a combinational procedure in front of the assignment of the same bits (`RTL0285`).
//!
//! A combinational procedure that reads bits before it assigns them reads the value that its
//! previous run left (IEEE 1800-2023 10.4.1), and no event runs it again for its own
//! assignment: `always_comb` and `always_latch` leave the expressions that they write out of
//! their sensitivity (9.2.2.2.1 b, 9.2.2.3), and any other `always` is not waiting at its event
//! control while its body runs (9.4.2). The lowering gives the read the settled value instead,
//! so simulation and the logic can differ. [`Order`] watches the run of the statements
//! ([`Exec`](super::stmt::Exec)) and finds those reads; it makes no op.
//!
//! - It is told of each read of bits that the path has not assigned, and keeps the reads of the
//!   variables that the procedure drives, by bits. An assignment of such bits that runs later
//!   on a path of the read settles them: the bits are found once, whatever reads them again.
//! - A nonblocking assignment takes effect after the body (10.4.2), so it is later than every
//!   read of the body, also one below it. It runs the procedure again when the event list names
//!   the variable ([`Rerun`]).
//! - A read and an assignment that no path has both are no case: they are in two branches of
//!   one selection, or under conditions of which one is the complement of the other. This looks
//!   through `not`, `and` and `or` of one-bit values and compares no other forms.

use std::collections::{BTreeMap, BTreeSet};

use craft_word::{OpKind, ValueId};
use rpds::RedBlackTreeMap;

use super::Cx;
use super::state::Cond;
use crate::exchange::model::Span;

/// The ops that [`excluded`] looks through for one path. A stated bound: above it a read and an
/// assignment that exclude each other count as being on one path.
const MAX_TERMS: usize = 256;

/// The paths of reads that are kept for one run of bits. A stated bound: a further read counts
/// as being on every path.
const MAX_PATHS: usize = 64;

/// Whether the procedure runs again for a variable that it assigns without blocking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Rerun {
    /// Never: `always_comb` and `always_latch` (IEEE 1800-2023 9.2.2.2.1 b, 9.2.2.3).
    Never,
    /// When its statement names the variable, not when only a function that it calls reads it:
    /// `always @*` (9.4.2.2, 9.2.2.2.2).
    Named,
    /// When its event list names the variable; a list that does not is `RTL0208`.
    Listed,
}

/// What a path took or knows: the entry of a selection, or the value of a one-bit value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fact {
    Selection(u32),
    Value(ValueId),
}

/// A set of paths of the procedure: those where all of its facts hold.
#[derive(Clone, Debug, Default)]
pub(crate) struct Path(RedBlackTreeMap<Fact, u32>);

impl Path {
    /// The paths where `c` is `truth` as well, `None` when there is none.
    fn and(&self, c: Cond, truth: bool) -> Option<Path> {
        match c {
            Cond::Always => truth.then(|| self.clone()),
            Cond::Never => (!truth).then(|| self.clone()),
            Cond::Val(v) => match self.0.get(&Fact::Value(v)) {
                Some(t) => (*t == u32::from(truth)).then(|| self.clone()),
                None => Some(Path(self.0.insert(Fact::Value(v), u32::from(truth)))),
            },
        }
    }
}

/// The value and the bit that the one bit of `v` is, through selects.
fn source(cx: &Cx<'_>, v: ValueId) -> (ValueId, u32) {
    let (mut v, mut bit) = (v, 0);
    loop {
        let op = cx.ir.value_op(v);
        if cx.ir.op_kind(op) != OpKind::Extract {
            return (v, bit);
        }
        bit += cx.ir.op_attr(op)[0];
        v = cx.ir.op_args(op)[0];
    }
}

/// Whether no path is in both `a` and `b`.
fn excluded(cx: &Cx<'_>, a: &Path, b: &Path) -> bool {
    let (few, many) = if a.0.size() <= b.0.size() {
        (a, b)
    } else {
        (b, a)
    };
    if few
        .0
        .iter()
        .any(|(f, v)| many.0.get(f).is_some_and(|w| w != v))
    {
        return true;
    }
    let mut seen: BTreeMap<(ValueId, u32), bool> = BTreeMap::new();
    for p in [a, b] {
        let mut stack: Vec<(ValueId, bool)> =
            p.0.iter()
                .filter_map(|(f, t)| match f {
                    Fact::Value(v) => Some((*v, *t == 1)),
                    Fact::Selection(_) => None,
                })
                .collect();
        let mut looked = 0usize;
        while let Some((v, truth)) = stack.pop() {
            let at = source(cx, v);
            if seen.insert(at, truth) == Some(!truth) {
                return true;
            }
            looked += 1;
            if looked > MAX_TERMS || cx.ir.value_width(at.0) != 1 {
                continue;
            }
            let op = cx.ir.value_op(at.0);
            let args = cx.ir.op_args(op);
            match (cx.ir.op_kind(op), truth) {
                (OpKind::Not, _) => stack.extend(args.iter().map(|x| (*x, !truth))),
                (OpKind::And, true) | (OpKind::Or, false) => {
                    stack.extend(args.iter().map(|x| (*x, truth)));
                }
                _ => {}
            }
        }
    }
    false
}

/// A read, or a nonblocking assignment, of a run of bits.
#[derive(Clone, Debug)]
struct Access {
    /// Its number in the order of execution.
    seq: u32,
    span: Span,
    path: Path,
}

/// The accesses of a run of bits, up to `hi`.
#[derive(Clone, Debug)]
struct Run {
    hi: u32,
    accesses: Vec<Access>,
    /// An assignment came after one of the reads: the bits are in the warning.
    found: bool,
}

/// Disjoint runs of bits by variable and lowest bit.
#[derive(Debug, Default)]
struct Runs(BTreeMap<(u32, u32), Run>);

impl Runs {
    /// Cuts the run of `var` that holds the bits below and above `at`.
    fn cut(&mut self, var: u32, at: u32) {
        let Some((k, r)) = self.0.range_mut(..(var, at)).next_back() else {
            return;
        };
        if k.0 == var && r.hi > at {
            let upper = r.clone();
            r.hi = at;
            self.0.insert((var, at), upper);
        }
    }

    /// Whether a run has bits in `[lo, hi)` of `var`.
    fn overlaps(&self, var: u32, lo: u32, hi: u32) -> bool {
        self.0
            .range(..(var, hi))
            .next_back()
            .is_some_and(|(k, r)| k.0 == var && r.hi > lo)
    }

    /// The runs of `var` that start in `[lo, hi)`, which are inside it after a `cut` at its ends.
    fn inside(&mut self, var: u32, (lo, hi): (u32, u32)) -> impl Iterator<Item = (u32, &mut Run)> {
        self.0
            .range_mut((var, lo)..(var, hi))
            .map(|(k, r)| (k.1, r))
    }

    /// Adds an access of bits `[lo, hi)` of `var`. Found bits keep their first access.
    fn add(&mut self, var: u32, (lo, hi): (u32, u32), a: &Access) {
        self.cut(var, lo);
        self.cut(var, hi);
        let mut at = lo;
        let mut gaps = Vec::new();
        for (from, r) in self.inside(var, (lo, hi)) {
            if at < from {
                gaps.push((at, from));
            }
            at = r.hi;
            // The same paths, or an access on every path: the earlier one says it all.
            let said = r
                .accesses
                .last()
                .is_some_and(|l| l.path.0.is_empty() || l.path.0 == a.path.0);
            if r.found || said {
                continue;
            }
            let mut a = a.clone();
            if r.accesses.len() >= MAX_PATHS {
                a.path = Path::default();
            }
            r.accesses.push(a);
        }
        if at < hi {
            gaps.push((at, hi));
        }
        for (from, to) in gaps {
            self.0.insert(
                (var, from),
                Run {
                    hi: to,
                    accesses: vec![a.clone()],
                    found: false,
                },
            );
        }
    }
}

/// The bits that a chain of selects with computed indices can read of the value at its root: `lo`
/// plus `k * stride` with `k < count` for each level, `width` bits each.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Picks {
    pub lo: u32,
    pub width: u32,
    /// The levels: count and stride.
    pub levels: Vec<(u32, u32)>,
}

impl Picks {
    /// The ranges that are separate, for elements read in part. A stated bound: with more, all
    /// bits count as read.
    const MAX: u64 = 1 << 12;

    /// The bits, as ascending ranges from bit `base`; `None` when they are too many to tell apart.
    pub(crate) fn ranges(mut self, base: u32) -> Option<Vec<(u32, u32)>> {
        // Whole elements next to each other are one range.
        self.levels.sort_by_key(|l| std::cmp::Reverse(l.1));
        while let Some((count, _)) = self.levels.pop_if(|l| l.1 == self.width) {
            self.width = self.width.checked_mul(count)?;
        }
        let n = self
            .levels
            .iter()
            .fold(1u64, |n, l| n.saturating_mul(u64::from(l.0)));
        if n > Picks::MAX {
            return None;
        }
        let mut at = vec![base.checked_add(self.lo)?];
        for (count, stride) in self.levels {
            at = at
                .iter()
                .flat_map(|a| (0..count).map(move |k| a.saturating_add(k.saturating_mul(stride))))
                .collect();
        }
        at.sort_unstable();
        Some(
            at.into_iter()
                .map(|a| (a, a.saturating_add(self.width)))
                .collect(),
        )
    }
}

/// The first read of a variable that an assignment came after, and that assignment.
#[derive(Clone, Copy, Debug)]
struct Hit {
    seq: u32,
    read: Span,
    assign: Span,
    nonblocking: bool,
}

/// A variable that the procedure reads before it assigns it.
pub(crate) struct Early {
    pub var: u32,
    /// The bits, as ascending ranges `[lo, hi)`.
    pub ranges: Vec<(u32, u32)>,
    /// The first read of some of them.
    pub read: Span,
    /// The assignment that settles the bits of that read.
    pub assign: Span,
    /// Every read of the variable from outside the state of the procedure is of these bits.
    pub all: bool,
}

/// What the run of a combinational procedure read and assigned.
pub(crate) struct Order {
    /// The variables that the procedure drives.
    vars: BTreeSet<u32>,
    rerun: Rerun,
    /// The paths that run now, without `State::live`.
    path: Path,
    reads: Runs,
    /// The nonblocking assignments.
    later: Runs,
    hits: BTreeMap<u32, Hit>,
    /// The variables that the statement of the procedure reads itself.
    named: BTreeSet<u32>,
    seq: u32,
    selections: u32,
}

impl Order {
    pub(crate) fn new(vars: BTreeSet<u32>, rerun: Rerun) -> Order {
        Order {
            vars,
            rerun,
            path: Path::default(),
            reads: Runs::default(),
            later: Runs::default(),
            hits: BTreeMap::new(),
            named: BTreeSet::new(),
            seq: 0,
            selections: 0,
        }
    }

    /// Whether the procedure drives `var`.
    pub(crate) fn tracks(&self, var: u32) -> bool {
        self.vars.contains(&var)
    }

    /// A selection starts: its number and the paths that reach it, for `enter` and `leave`.
    pub(crate) fn selection(&mut self) -> (u32, Path) {
        self.selections += 1;
        (self.selections, self.path.clone())
    }

    /// The paths of entry `k` of the selection `of`, where `hit` holds. The last entry has no
    /// condition of its own: it runs where none of `others`, the ones before it, holds.
    pub(crate) fn enter(
        &mut self,
        of: &(u32, Path),
        k: usize,
        hit: Cond,
        others: impl Iterator<Item = Cond>,
    ) {
        let entry = u32::try_from(k).unwrap_or(u32::MAX);
        let p = Path(of.1.0.insert(Fact::Selection(of.0), entry));
        // A condition that contradicts the path leaves no path; the run goes on all the same,
        // so the condition is left out.
        let p = p.and(hit, true).unwrap_or(p);
        self.path = others.fold(p, |p, c| p.and(c, false).unwrap_or(p));
    }

    /// The selection `of` ends.
    pub(crate) fn leave(&mut self, of: (u32, Path)) {
        self.path = of.1;
    }

    /// A read of bits `[lo, hi)` of `var` on the paths where `live` holds and `assigned` does
    /// not. `named` says that it is in the statement of the procedure itself, not in a
    /// subroutine.
    pub(crate) fn read(
        &mut self,
        cx: &Cx<'_>,
        var: u32,
        (lo, hi): (u32, u32),
        (live, assigned): (Cond, Cond),
        named: bool,
        span: &Span,
    ) {
        if named {
            self.named.insert(var);
        }
        let Some(path) = self
            .path
            .and(live, true)
            .and_then(|p| p.and(assigned, false))
        else {
            return;
        };
        self.seq += 1;
        let access = Access {
            seq: self.seq,
            span: *span,
            path,
        };
        self.reads.add(var, (lo, hi), &access);
        if !self.later.overlaps(var, lo, hi) {
            return;
        }
        self.later.cut(var, lo);
        self.later.cut(var, hi);
        let after: Vec<((u32, u32), Span)> = self
            .later
            .inside(var, (lo, hi))
            .filter_map(|(a, r)| {
                let w = r
                    .accesses
                    .iter()
                    .find(|w| !excluded(cx, &w.path, &access.path))?;
                Some(((a, r.hi), w.span))
            })
            .collect();
        for (bits, assign) in after {
            self.settle(cx, var, bits, &access.path, (&assign, true));
        }
    }

    /// An assignment of bits `[lo, hi)` of `var` on the paths where `guard` holds.
    pub(crate) fn assign(
        &mut self,
        cx: &Cx<'_>,
        var: u32,
        (lo, hi): (u32, u32),
        guard: Cond,
        nonblocking: bool,
        span: &Span,
    ) {
        if !self.tracks(var) || lo >= hi || (nonblocking && self.rerun == Rerun::Listed) {
            return;
        }
        let Some(path) = self.path.and(guard, true) else {
            return;
        };
        if nonblocking {
            let access = Access {
                seq: 0,
                span: *span,
                path: path.clone(),
            };
            self.later.add(var, (lo, hi), &access);
        }
        self.settle(cx, var, (lo, hi), &path, (span, nonblocking));
    }

    /// Finds the reads of bits `[lo, hi)` of `var` that are on a path of `path`, where an
    /// assignment gives the bits their value later.
    fn settle(
        &mut self,
        cx: &Cx<'_>,
        var: u32,
        (lo, hi): (u32, u32),
        path: &Path,
        (assign, nonblocking): (&Span, bool),
    ) {
        if !self.reads.overlaps(var, lo, hi) {
            return;
        }
        self.reads.cut(var, lo);
        self.reads.cut(var, hi);
        for (_, r) in self.reads.inside(var, (lo, hi)) {
            if r.found {
                continue;
            }
            let Some(a) = r.accesses.iter().find(|a| !excluded(cx, &a.path, path)) else {
                continue;
            };
            let hit = Hit {
                seq: a.seq,
                read: a.span,
                assign: *assign,
                nonblocking,
            };
            r.found = true;
            r.accesses.clear();
            let first = self.hits.entry(var).or_insert(hit);
            if hit.seq < first.seq {
                *first = hit;
            }
        }
    }

    /// The variables that are read too early, by variable.
    pub(crate) fn finish(self) -> Vec<Early> {
        let mut out: Vec<Early> = Vec::new();
        for (var, h) in self.hits {
            // The event control runs the procedure again with the new value.
            if h.nonblocking && self.rerun == Rerun::Named && self.named.contains(&var) {
                continue;
            }
            let mut ranges: Vec<(u32, u32)> = Vec::new();
            let mut all = true;
            for (k, r) in self.reads.0.range((var, 0)..=(var, u32::MAX)) {
                all &= r.found;
                match ranges.last_mut() {
                    _ if !r.found => {}
                    Some(l) if l.1 == k.1 => l.1 = r.hi,
                    _ => ranges.push((k.1, r.hi)),
                }
            }
            out.push(Early {
                var,
                ranges,
                read: h.read,
                assign: h.assign,
                all,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(seq: u32) -> Access {
        Access {
            seq,
            span: Span {
                file: 0,
                start: 0,
                end: 0,
            },
            path: Path::default(),
        }
    }

    fn runs(r: &Runs) -> Vec<(u32, u32, u32, Vec<u32>)> {
        r.0.iter()
            .map(|(k, r)| (k.0, k.1, r.hi, r.accesses.iter().map(|a| a.seq).collect()))
            .collect()
    }

    #[test]
    fn runs_are_cut_at_the_ends_of_a_read_and_keep_the_first_one() {
        let mut r = Runs::default();
        r.add(1, (4, 8), &access(1));
        r.add(1, (2, 6), &access(2));
        r.add(2, (0, 9), &access(3));
        assert_eq!(
            runs(&r),
            [
                (1, 2, 4, vec![2]),
                (1, 4, 6, vec![1]),
                (1, 6, 8, vec![1]),
                (2, 0, 9, vec![3]),
            ]
        );
        assert!(r.overlaps(1, 7, 20));
        assert!(!r.overlaps(1, 8, 20));
        assert!(!r.overlaps(2, 9, 20));
        assert!(!r.overlaps(0, 0, 20));
    }

    /// Each read has a path of its own, and the run of bits keeps `MAX_PATHS` of them and one
    /// that stands for the others.
    #[test]
    fn the_paths_of_one_run_are_bounded() {
        let mut r = Runs::default();
        let n = u32::try_from(MAX_PATHS).unwrap();
        for k in 0..3 * n {
            let mut a = access(k);
            a.path = Path(a.path.0.insert(Fact::Selection(0), k));
            r.add(0, (0, 4), &a);
        }
        let got = &r.0[&(0, 0)].accesses;
        assert_eq!(got.len(), MAX_PATHS + 1);
        assert_eq!(got[MAX_PATHS].seq, n);
        assert_eq!(got[MAX_PATHS].path.0.size(), 0);
    }

    #[test]
    fn picks_are_the_ranges_of_every_index() {
        let p = |lo, width, levels: &[(u32, u32)]| {
            Picks {
                lo,
                width,
                levels: levels.to_vec(),
            }
            .ranges(100)
        };
        // Bits 2 and 3 of each of three elements of eight bits.
        assert_eq!(
            p(2, 2, &[(3, 8)]),
            Some(vec![(102, 104), (110, 112), (118, 120)])
        );
        // Whole elements are one range, also through two dimensions.
        assert_eq!(p(0, 8, &[(4, 8), (2, 32)]), Some(vec![(100, 164)]));
        assert_eq!(
            p(1, 1, &[(2, 2), (2, 4)]),
            Some(vec![(101, 102), (103, 104), (105, 106), (107, 108)])
        );
        // Too many to tell apart.
        assert_eq!(p(1, 1, &[(5000, 2)]), None);
    }
}
