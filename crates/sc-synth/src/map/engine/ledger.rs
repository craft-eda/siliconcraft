//! The mutable state of the exact area pass: the reference counts, the implementations and the
//! tie counter, behind the trait [`Ledger`].

/// What implements one phase of a node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Imp {
    /// Nothing covers the phase.
    None,
    /// The node is a source and the phase is its signal.
    Source,
    /// An inverter on the other phase.
    Inv,
    /// Candidate `i` of the node.
    Cand(u32),
    /// An output of group `g` of `State::groups`.
    Group(u32),
}

/// The state that an exact pass changes: the reference count of each (node, phase) entry, the
/// reference count of each group, the implementation of each entry and the number of ties.
///
/// The rule: a count enters an evaluation only through a comparison with a constant (`le`) or
/// through the answer of a step (`inc`: was it zero, `dec`: is it zero now). There is no
/// method that returns a count. Prices never depend on a count (they depend on the `Site`,
/// whose use estimate is fixed), so what a node's evaluation does is a function of those
/// answers and of the implementations it reads. A ledger that is not the plain arrays can
/// therefore record which comparisons a visit made, and a visit is valid on another state when
/// the same comparisons give the same answers and the same implementations are read. A count
/// used in arithmetic, as an index or in a price would break this. The code of a pass reaches
/// the counts only through this trait (the state it reads holds none), so it cannot be written.
///
/// The reads (`le`, `imp`) take `&mut self` so that a ledger can record them.
///
/// An entry is a node (local index) and a phase.
pub(super) trait Ledger {
    /// Adds one use of the entry; whether the count was zero before.
    fn inc(&mut self, n: usize, p: usize) -> bool;
    /// Removes one use of the entry; whether the count is zero now.
    fn dec(&mut self, n: usize, p: usize) -> bool;
    /// Whether the count of the entry is at most `k`.
    fn le(&mut self, n: usize, p: usize, k: u32) -> bool;
    /// As [`Ledger::inc`] for group `g`.
    fn group_inc(&mut self, g: usize) -> bool;
    /// As [`Ledger::dec`] for group `g`.
    fn group_dec(&mut self, g: usize) -> bool;
    /// The implementation of the entry.
    fn imp(&mut self, n: usize, p: usize) -> Imp;
    /// Sets the implementation of the entry.
    fn put_imp(&mut self, n: usize, p: usize, v: Imp);
    /// Counts one tie.
    fn tie(&mut self);
}

/// The plain arrays, one entry per node and phase: the ledger of the serial passes. The timed
/// code reads and writes the fields directly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::map) struct Global {
    pub(super) imp: Vec<[Imp; 2]>,
    pub(super) refs: Vec<[u32; 2]>,
    pub(super) grefs: Vec<u32>,
    /// The groups of the last exact pass that cost as much as their alternative.
    pub(in crate::map) ties: u64,
}

impl Ledger for Global {
    #[inline]
    fn inc(&mut self, n: usize, p: usize) -> bool {
        let r = &mut self.refs[n][p];
        *r += 1;
        *r == 1
    }
    #[inline]
    fn dec(&mut self, n: usize, p: usize) -> bool {
        let r = &mut self.refs[n][p];
        *r -= 1;
        *r == 0
    }
    #[inline]
    fn le(&mut self, n: usize, p: usize, k: u32) -> bool {
        self.refs[n][p] <= k
    }
    #[inline]
    fn group_inc(&mut self, g: usize) -> bool {
        let r = &mut self.grefs[g];
        *r += 1;
        *r == 1
    }
    #[inline]
    fn group_dec(&mut self, g: usize) -> bool {
        let r = &mut self.grefs[g];
        *r -= 1;
        *r == 0
    }
    #[inline]
    fn imp(&mut self, n: usize, p: usize) -> Imp {
        self.imp[n][p]
    }
    #[inline]
    fn put_imp(&mut self, n: usize, p: usize, v: Imp) {
        self.imp[n][p] = v;
    }
    #[inline]
    fn tie(&mut self) {
        self.ties += 1;
    }
}
