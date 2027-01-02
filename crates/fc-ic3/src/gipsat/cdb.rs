//! The clause database: the arena of the clauses, the lists by kind, and the clean-up.
//!
//! Source: `src/gipsat/cdb.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). The arena is one
//! array of words, as there: a header word (the flags and the length), the literals, and for a
//! learnt clause the activity. Here a word is a `Lit` whose code holds the bits of the header or
//! of the activity, so a clause is a checked slice of literals and no pointer is needed. The
//! array has no preallocated capacity.

use std::mem::take;

use super::DagCnfSolver;
use super::lit::Lit;

const TRANS: u32 = 1;
const LEARNT: u32 = 2;
const RELOCED: u32 = 4;
const MARKED: u32 = 8;
const REMOVED: u32 = 16;
const LEN_SHIFT: u32 = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct CRef(u32);

pub(crate) const CREF_NONE: CRef = CRef(u32::MAX);

impl Default for CRef {
    #[inline]
    fn default() -> Self {
        CREF_NONE
    }
}

impl CRef {
    #[inline]
    fn at(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Default)]
struct Allocator {
    data: Vec<Lit>,
    wasted: usize,
}

impl Allocator {
    fn with_capacity(capacity: usize) -> Self {
        Self {
            data: Vec::with_capacity(capacity),
            wasted: 0,
        }
    }

    #[inline]
    fn header(&self, cref: CRef) -> u32 {
        self.data[cref.at()].code()
    }

    #[inline]
    fn set_header(&mut self, cref: CRef, header: u32) {
        self.data[cref.at()] = Lit::from_code(header);
    }

    #[inline]
    fn len(&self, cref: CRef) -> usize {
        (self.header(cref) >> LEN_SHIFT) as usize
    }

    #[inline]
    fn flag(&self, cref: CRef, flag: u32) -> bool {
        self.header(cref) & flag != 0
    }

    #[inline]
    fn slice(&self, cref: CRef) -> &[Lit] {
        let at = cref.at();
        &self.data[at + 1..at + 1 + self.len(cref)]
    }

    fn alloc(&mut self, clause: &[Lit], trans: bool, learnt: bool) -> CRef {
        debug_assert!(!(trans && learnt));
        let cid = CRef(self.data.len() as u32);
        let header = ((clause.len() as u32) << LEN_SHIFT)
            | if trans { TRANS } else { 0 }
            | if learnt { LEARNT } else { 0 };
        self.data.push(Lit::from_code(header));
        self.data.extend_from_slice(clause);
        if learnt {
            self.data.push(Lit::from_code(0.0_f32.to_bits()));
        }
        cid
    }

    fn alloc_from(&mut self, from: std::ops::Range<usize>, source: &[Lit]) -> CRef {
        let cid = CRef(self.data.len() as u32);
        self.data.extend_from_slice(&source[from]);
        cid
    }

    fn size(&self, cref: CRef) -> usize {
        self.len(cref) + 1 + usize::from(self.flag(cref, LEARNT))
    }

    fn free(&mut self, cref: CRef) {
        let h = self.header(cref);
        self.set_header(cref, h | REMOVED);
        self.wasted += self.size(cref);
    }

    fn reloc(&mut self, cid: CRef, to: &mut Allocator) -> CRef {
        if self.flag(cid, RELOCED) {
            return CRef(self.data[cid.at() + 1].code());
        }
        let len = self.size(cid);
        let rcid = to.alloc_from(cid.at()..cid.at() + len, &self.data);
        let h = self.header(cid);
        self.set_header(cid, h | RELOCED);
        self.data[cid.at() + 1] = Lit::from_code(rcid.0);
        rcid
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ClauseKind {
    Trans,
    Lemma,
    Learnt,
    Temporary,
}

#[derive(Clone)]
pub(crate) struct ClauseDB {
    allocator: Allocator,
    pub(crate) lemmas: Vec<CRef>,
    pub(crate) trans: Vec<CRef>,
    pub(crate) learnt: Vec<CRef>,
    pub(crate) temporary: Vec<CRef>,
    act_inc: f32,
}

impl Default for ClauseDB {
    fn default() -> Self {
        Self {
            allocator: Allocator::default(),
            lemmas: Vec::new(),
            trans: Vec::new(),
            learnt: Vec::new(),
            temporary: Vec::new(),
            act_inc: 1.0,
        }
    }
}

impl ClauseDB {
    #[inline]
    pub(crate) fn len(&self, cref: CRef) -> usize {
        self.allocator.len(cref)
    }

    #[inline]
    pub(crate) fn lit(&self, cref: CRef, i: usize) -> Lit {
        self.allocator.data[cref.at() + 1 + i]
    }

    #[inline]
    pub(crate) fn slice(&self, cref: CRef) -> &[Lit] {
        self.allocator.slice(cref)
    }

    #[inline]
    pub(crate) fn is_learnt(&self, cref: CRef) -> bool {
        self.allocator.flag(cref, LEARNT)
    }

    #[inline]
    pub(crate) fn is_removed(&self, cref: CRef) -> bool {
        self.allocator.flag(cref, REMOVED)
    }

    #[inline]
    #[allow(
        dead_code,
        reason = "the mark is in the header of rIC3 and nothing sets it"
    )]
    pub(crate) fn is_marked(&self, cref: CRef) -> bool {
        self.allocator.flag(cref, MARKED)
    }

    #[inline]
    pub(crate) fn swap(&mut self, cref: CRef, a: usize, b: usize) {
        let at = cref.at() + 1;
        self.allocator.data.swap(at + a, at + b);
    }

    /// Takes the literal at `index` out by putting the last one there.
    #[inline]
    pub(crate) fn swap_remove(&mut self, cref: CRef, index: usize) {
        debug_assert!(self.len(cref) > 2);
        let len = self.len(cref);
        let at = cref.at();
        let d = &mut self.allocator.data;
        d[at + 1 + index] = d[at + len];
        if self.allocator.flag(cref, LEARNT) {
            let d = &mut self.allocator.data;
            d[at + len] = d[at + len + 1];
        }
        let h = self.allocator.header(cref);
        let h = (h & ((1 << LEN_SHIFT) - 1)) | (((len - 1) as u32) << LEN_SHIFT);
        self.allocator.set_header(cref, h);
    }

    #[inline]
    fn get_act(&self, cref: CRef) -> f32 {
        debug_assert!(self.is_learnt(cref));
        f32::from_bits(self.allocator.data[cref.at() + self.len(cref) + 1].code())
    }

    #[inline]
    fn add_act(&mut self, cref: CRef, x: f32) {
        let at = cref.at() + self.len(cref) + 1;
        let a = f32::from_bits(self.allocator.data[at].code()) + x;
        self.allocator.data[at] = Lit::from_code(a.to_bits());
    }

    #[inline]
    fn mul_act(&mut self, cref: CRef, x: f32) {
        let at = cref.at() + self.len(cref) + 1;
        let a = f32::from_bits(self.allocator.data[at].code()) * x;
        self.allocator.data[at] = Lit::from_code(a.to_bits());
    }

    pub(crate) fn alloc(&mut self, clause: &[Lit], kind: ClauseKind) -> CRef {
        let cid = self.allocator.alloc(
            clause,
            matches!(kind, ClauseKind::Trans),
            matches!(kind, ClauseKind::Learnt),
        );
        match kind {
            ClauseKind::Trans => self.trans.push(cid),
            ClauseKind::Lemma => self.lemmas.push(cid),
            ClauseKind::Learnt => self.learnt.push(cid),
            ClauseKind::Temporary => self.temporary.push(cid),
        }
        cid
    }

    #[inline]
    pub(crate) fn free(&mut self, cref: CRef) {
        self.allocator.free(cref);
    }

    #[inline]
    pub(crate) fn bump(&mut self, cref: CRef) {
        if !self.is_learnt(cref) {
            return;
        }
        self.add_act(cref, self.act_inc);
        if self.get_act(cref) > 1e20 {
            self.rescale();
        }
    }

    fn rescale(&mut self) {
        for i in 0..self.learnt.len() {
            let l = self.learnt[i];
            self.mul_act(l, 1e-20);
        }
        self.act_inc *= 1e-20;
    }

    #[cfg(test)]
    pub(crate) fn learnt_activities(&self) -> Vec<f32> {
        self.learnt.iter().map(|&l| self.get_act(l)).collect()
    }

    const DECAY: f32 = 0.99;

    /// The increment grows with each conflict. A bump keeps it in range, but the conflicts of
    /// a call whose learnt clauses rest on a temporary clause bump nothing, and there may be
    /// enough of them to overflow an `f32` (rIC3 has no rescale here).
    #[inline]
    pub(crate) fn decay(&mut self) {
        self.act_inc *= 1.0 / Self::DECAY;
        if self.act_inc > 1e30 {
            self.rescale();
        }
    }
}

impl DagCnfSolver {
    pub(crate) fn attach_clause(&mut self, clause: &[Lit], kind: ClauseKind) -> CRef {
        debug_assert!(clause.len() > 1);
        let id = self.cdb.alloc(clause, kind);
        self.watchers
            .attach(id, self.cdb.lit(id, 0), self.cdb.lit(id, 1));
        id
    }

    pub(crate) fn detach_clause(&mut self, cref: CRef) {
        self.watchers
            .detach(cref, self.cdb.lit(cref, 0), self.cdb.lit(cref, 1));
        self.cdb.free(cref);
    }

    pub(crate) fn clean_temporary(&mut self) {
        while let Some(t) = self.cdb.temporary.pop() {
            self.detach_clause(t);
        }
        let act = self.constrain_act;
        if self.value.v(act.lit()).is_none() {
            return;
        }
        if let Some(i) = self.trail.iter().position(|l| l.var() == act) {
            self.trail.remove(i);
            if i < self.propagated as usize {
                self.propagated -= 1;
            }
        }
        self.value.set_none(act);
    }

    #[inline]
    pub(crate) fn locked(&self, cref: CRef) -> bool {
        let first = self.cdb.lit(cref, 0);
        self.value.v(first).is_true() && self.reason[first] == cref
    }

    pub(crate) fn clean_learnt(&mut self, full: bool) {
        if (full && self.cdb.learnt.len() * self.cfg.reduce_share > self.cdb.trans.len())
            || self.cdb.learnt.len() > self.cdb.trans.len()
        {
            self.statistic.reductions += 1;
            let mut learnt = take(&mut self.cdb.learnt);
            learnt.sort_unstable_by(|a, b| self.cdb.get_act(*b).total_cmp(&self.cdb.get_act(*a)));
            let n = learnt.len();
            for (i, l) in learnt.into_iter().enumerate() {
                #[cfg(test)]
                let locked = self.mistake != super::tests::Mistake::DeleteReason && self.locked(l);
                #[cfg(not(test))]
                let locked = self.locked(l);
                if i > n / 3 && !locked && self.cdb.len(l) > 2 {
                    self.detach_clause(l);
                } else {
                    self.cdb.learnt.push(l);
                }
            }
            self.garbage_collect();
        }
    }

    #[inline]
    pub(crate) fn strengthen_clause(&mut self, cref: CRef, lit: Lit) {
        debug_assert!(self.cdb.len(cref) > 2);
        let Some(pos) = self.cdb.slice(cref).iter().position(|&l| l == lit) else {
            panic!("the literal to take out is not in the clause");
        };
        self.watchers
            .detach(cref, self.cdb.lit(cref, 0), self.cdb.lit(cref, 1));
        self.cdb.swap_remove(cref, pos);
        self.watchers
            .attach(cref, self.cdb.lit(cref, 0), self.cdb.lit(cref, 1));
    }

    pub(crate) fn garbage_collect(&mut self) {
        let alloc = &self.cdb.allocator;
        if alloc.wasted * self.cfg.collect_share > alloc.data.len() {
            self.statistic.collections += 1;
            let mut to = Allocator::with_capacity(alloc.data.len() - alloc.wasted);
            for ws in self.watchers.wtrs.iter_mut() {
                for w in ws.iter_mut() {
                    w.clause = self.cdb.allocator.reloc(w.clause, &mut to);
                }
            }
            let cdb = &mut self.cdb;
            for c in cdb
                .trans
                .iter_mut()
                .chain(cdb.lemmas.iter_mut())
                .chain(cdb.learnt.iter_mut())
                .chain(cdb.temporary.iter_mut())
            {
                *c = cdb.allocator.reloc(*c, &mut to);
            }
            for &l in &self.trail {
                if self.reason[l] != CREF_NONE {
                    self.reason[l] = self.cdb.allocator.reloc(self.reason[l], &mut to);
                }
            }
            self.cdb.allocator = to;
        }
    }
}
