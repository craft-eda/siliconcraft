//! The 4-input cuts of the `dar` rewriting: a fixed set of 8 slots for each node that is kept
//! while the network changes, with the truth table of 16 bits.
//!
//! Source: ABC `src/opt/dar/darCut.c` (`Dar_ObjPrepareCuts`, `Dar_ObjComputeCuts`,
//! `Dar_ObjComputeCuts_rec`, `Dar_ManCutsRestart`, `Dar_CutFindValue`, `Dar_CutFindFree`,
//! `Dar_CutFilter`, `Dar_CutMergeOrdered`, `Dar_CutMerge`, `Dar_CutTruth`,
//! `Dar_CutSuppMinimize` and the truth table helpers), `berkeley-abc/abc` at
//! `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`. This is not the priority cut store of
//! [`crate::cut`]: the slot to reuse is chosen by the value of the cut (the sum of the
//! references of its leaves), not by an order, and the cuts of a node are kept as they were
//! computed even when the nodes below change.
//!
//! Restructured against the source: the sets are boxed arrays by node number, the memory
//! manager of the source is gone, and the recursion that makes the cuts of the fanin cone on
//! demand is an explicit stack.

use crate::cut_bank::{CutSets, Role};
use crate::prelude::*;
use crate::storage::{Obj, Storage};

/// Slots in the cut set of a node (`nCutsMax`).
pub const SLOTS: usize = 8;

/// One cut (`Dar_Cut_t`).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Cut {
    /// The signature: one bit for each leaf.
    pub sign: u32,
    /// The function over the leaves, 16 bits.
    pub truth: u16,
    /// The value of the cut for the choice of a slot to reuse.
    pub value: u16,
    /// Whether the slot holds a cut.
    pub used: bool,
    /// The number of leaves.
    pub n: u8,
    /// The leaves, in node order.
    pub leaves: [u32; 4],
}

/// The cut set of a node: [`SLOTS`] slots.
pub type Set = [Cut; SLOTS];

/// The bit of a leaf in a cut signature: the number of the node among the objects of ABC's AIG.
fn sign_of<S: Storage>(aig: &S, id: u32) -> u32 {
    1 << (aig.abc_id(id) & 31)
}

/// The cut sets of the nodes: the store of the serial loop of `dc2` (sets made at the visit,
/// `Cuts::compute_rec`) and of the bank ([`DarBank`], sets made by level before a wave).
///
/// Memory: a table entry (8 bytes) for each node id and one boxed set of [`SLOTS`] cuts (224 bytes)
/// for each live gate and leaf that has one; the sets of one level are held a second time while
/// the level is made. A bank lives for one rewrite step and is dropped with it.
#[derive(Debug, Default)]
pub struct Cuts {
    sets: Vec<Option<Box<Set>>>,
    /// The nodes with a set (`vCutNodes`), of the serial loop; the bank does not fill it.
    pub(crate) nodes: Vec<u32>,
}

/// The bank of `dar` cut sets: the one generic bank ([`crate::cut_bank::Bank`]) over [`Cuts`].
pub type DarBank = crate::cut_bank::Bank<Cuts>;

impl DarBank {
    /// The cut set of `node`, `None` when it has none.
    #[must_use]
    pub fn get(&self, node: u32) -> Option<&Set> {
        self.sets().get(node)
    }
}

/// `Dar_CutFindValue`.
fn cut_value<S: Storage>(aig: &S, c: &Cut) -> u16 {
    let (mut value, mut ones) = (0i64, 0i64);
    for &l in &c.leaves[..usize::from(c.n)] {
        if !aig.is_live(l) {
            return 0;
        }
        let r = aig.refs(l);
        value += r;
        ones += i64::from(r == 1);
    }
    if c.n < 2 {
        return 1001;
    }
    value = value.min(1000);
    if ones > 3 {
        value = 5 - ones;
    }
    u16::try_from(value.max(0)).unwrap_or(0)
}

/// `Dar_CutFindFree`: a free slot, or the used slot of least value (the slot is freed).
fn find_free(set: &mut Set) -> usize {
    if let Some(i) = set.iter().position(|c| !c.used) {
        return i;
    }
    let pick = |set: &Set, min_leaves: u8| {
        let mut best: Option<usize> = None;
        for (i, c) in set.iter().enumerate() {
            if c.n < min_leaves {
                continue;
            }
            if best.is_none_or(|b| set[b].value > c.value) {
                best = Some(i);
            }
        }
        best
    };
    let i = pick(set, 3)
        .or_else(|| pick(set, 2))
        .or_else(|| pick(set, 0))
        .unwrap_or(0);
    set[i].used = false;
    i
}

/// `Dar_CutCheckDominance`: every leaf of `dom` is a leaf of `cut`.
fn dominates(dom: &Cut, cut: &Cut) -> bool {
    dom.leaves[..usize::from(dom.n)]
        .iter()
        .all(|l| cut.leaves[..usize::from(cut.n)].contains(l))
}

/// `Dar_CutFilter`: drops the cuts that contain `set[at]`; `true` when `set[at]` is contained
/// in another cut and is dropped itself.
fn filter(set: &mut Set, at: usize) -> bool {
    let cut = set[at];
    for i in 0..SLOTS {
        if i == at || !set[i].used {
            continue;
        }
        let t = set[i];
        if t.n > cut.n {
            if t.sign & cut.sign != cut.sign {
                continue;
            }
            if dominates(&cut, &t) {
                set[i].used = false;
            }
        } else {
            if t.sign & cut.sign != t.sign {
                continue;
            }
            if dominates(&t, &cut) {
                set[at].used = false;
                return true;
            }
        }
    }
    false
}

/// `Dar_CutMergeOrdered`: `c0` has at least as many leaves as `c1`.
fn merge_ordered(c0: &Cut, c1: &Cut) -> Option<([u32; 4], u8)> {
    if c0.n == 4 && c1.n == 4 {
        return (c0.sign == c1.sign && c0.leaves == c1.leaves).then_some((c0.leaves, 4));
    }
    if c0.n == 4 {
        if c0.sign & c1.sign != c1.sign {
            return None;
        }
        let all = c1.leaves[..usize::from(c1.n)]
            .iter()
            .all(|l| c0.leaves.contains(l));
        return all.then_some((c0.leaves, 4));
    }
    let (n0, n1) = (usize::from(c0.n), usize::from(c1.n));
    let mut out = [0u32; 4];
    let (mut i, mut k) = (0, 0);
    for (c, slot) in out.iter_mut().enumerate() {
        if k == n1 {
            if i == n0 {
                return Some((out, u8::try_from(c).unwrap_or(0)));
            }
            *slot = c0.leaves[i];
            i += 1;
            continue;
        }
        if i == n0 {
            *slot = c1.leaves[k];
            k += 1;
            continue;
        }
        match c0.leaves[i].cmp(&c1.leaves[k]) {
            std::cmp::Ordering::Less => {
                *slot = c0.leaves[i];
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                *slot = c1.leaves[k];
                k += 1;
            }
            std::cmp::Ordering::Equal => {
                *slot = c0.leaves[i];
                i += 1;
                k += 1;
            }
        }
    }
    (i >= n0 && k >= n1).then_some((out, 4))
}

/// `Dar_CutMerge`.
fn merge(c0: &Cut, c1: &Cut) -> Option<Cut> {
    let (leaves, n) = if c0.n <= c1.n {
        merge_ordered(c1, c0)?
    } else {
        merge_ordered(c0, c1)?
    };
    Some(Cut {
        sign: c0.sign | c1.sign,
        truth: 0,
        value: 0,
        used: true,
        n,
        leaves,
    })
}

/// `Dar_CutTruthPhase`: where the leaves of `small` sit among the leaves of `cut`.
fn truth_phase(cut: &Cut, small: &Cut) -> u32 {
    let mut phase = 0;
    let mut k = 0;
    for i in 0..usize::from(cut.n) {
        if k == usize::from(small.n) {
            break;
        }
        if cut.leaves[i] < small.leaves[k] {
            continue;
        }
        phase |= 1 << i;
        k += 1;
    }
    phase
}

/// `Dar_CutTruthSwapAdjacentVars`.
fn swap_adjacent(t: u32, v: i32) -> u32 {
    match v {
        0 => (t & 0x9999_9999) | ((t & 0x2222_2222) << 1) | ((t & 0x4444_4444) >> 1),
        1 => (t & 0xC3C3_C3C3) | ((t & 0x0C0C_0C0C) << 2) | ((t & 0x3030_3030) >> 2),
        _ => (t & 0xF00F_F00F) | ((t & 0x00F0_00F0) << 4) | ((t & 0x0F00_0F00) >> 4),
    }
}

/// `Dar_CutTruthStretch`.
fn stretch(mut t: u32, n_vars: i32, phase: u32) -> u32 {
    let mut var = n_vars - 1;
    for i in (0..4).rev() {
        if phase & (1 << i) != 0 {
            for k in var..i {
                t = swap_adjacent(t, k);
            }
            var -= 1;
        }
    }
    t
}

/// `Dar_CutTruthShrink`.
fn shrink(mut t: u32, phase: u32) -> u32 {
    let mut var = 0;
    for i in 0..4 {
        if phase & (1 << i) != 0 {
            for k in (var..i).rev() {
                t = swap_adjacent(t, k);
            }
            var += 1;
        }
    }
    t
}

/// `Dar_CutTruth`: the function of the merged cut from the functions of the two.
fn merged_truth(cut: &Cut, c0: &Cut, c1: &Cut, compl0: bool, compl1: bool) -> u16 {
    let t0 = if compl0 {
        !u32::from(c0.truth)
    } else {
        u32::from(c0.truth)
    };
    let t1 = if compl1 {
        !u32::from(c1.truth)
    } else {
        u32::from(c1.truth)
    };
    let t0 = stretch(t0, i32::from(c0.n), truth_phase(cut, c0));
    let t1 = stretch(t1, i32::from(c1.n), truth_phase(cut, c1));
    u16::try_from(t0 & t1 & 0xFFFF).unwrap_or(0)
}

/// `Dar_CutSuppMinimize`: drops the leaves the function does not depend on; `true` if any.
fn minimize<S: Storage>(aig: &S, c: &mut Cut) -> bool {
    const MASKS: [[u32; 2]; 4] = [
        [0x5555, 0xAAAA],
        [0x3333, 0xCCCC],
        [0x0F0F, 0xF0F0],
        [0x00FF, 0xFF00],
    ];
    let t = u32::from(c.truth);
    let mut phase = 0u32;
    let mut n = c.n;
    for (i, m) in MASKS.iter().enumerate().take(usize::from(c.n)) {
        if t & m[0] == ((t & m[1]) >> (1 << i)) {
            n -= 1;
        } else {
            phase |= 1 << i;
        }
    }
    if n == c.n {
        return false;
    }
    c.truth = u16::try_from(shrink(t, phase) & 0xFFFF).unwrap_or(0);
    c.sign = 0;
    let mut k = 0;
    for i in 0..usize::from(c.n) {
        if phase & (1 << i) == 0 {
            continue;
        }
        c.leaves[k] = c.leaves[i];
        c.sign |= sign_of(aig, c.leaves[i]);
        k += 1;
    }
    c.n = n;
    true
}

/// The set that holds the unit cut of `id` only.
fn unit_set<S: Storage>(aig: &S, id: u32) -> Set {
    let mut set: Set = [Cut::default(); SLOTS];
    let c = &mut set[0];
    c.used = true;
    if id == 0 {
        c.n = 0;
        c.sign = 0;
        // the constant object is the constant 0
        c.truth = 0x0000;
    } else {
        c.n = 1;
        c.leaves[0] = id;
        c.sign = sign_of(aig, id);
        c.truth = 0xAAAA;
    }
    c.value = cut_value(aig, c);
    set
}

impl Cuts {
    /// The cut set of `id`, if any.
    #[must_use]
    pub fn get(&self, id: u32) -> Option<&Set> {
        self.sets.get(id as usize).and_then(|s| s.as_deref())
    }

    /// `Dar_ObjSetCuts(pObj, NULL)`.
    pub(crate) fn clear(&mut self, id: u32) {
        if let Some(s) = self.sets.get_mut(id as usize) {
            *s = None;
        }
    }

    /// Drops the set of `id` (the lazy sets of the driver host, test-only).
    #[cfg(any(test, feature = "testing"))]
    pub fn forget_set(&mut self, id: u32) {
        self.clear(id);
    }

    fn put(&mut self, id: u32, set: Box<Set>) {
        let at = id as usize;
        if self.sets.len() <= at {
            self.sets.resize_with(at + 1, || None);
        }
        self.sets[at] = Some(set);
    }

    /// `Dar_ObjPrepareCuts`: the set with the unit cut.
    fn prepare<S: Storage>(&mut self, aig: &S, id: u32) {
        self.put(id, Box::new(unit_set(aig, id)));
        self.nodes.push(id);
    }

    /// `Dar_ManCutsRestart`: forgets all cuts.
    pub(crate) fn restart<S: Storage>(&mut self, aig: &S) {
        self.clear(0);
        for n in std::mem::take(&mut self.nodes) {
            if aig.is_live(n) {
                self.clear(n);
            }
        }
        self.prepare(aig, 0);
    }

    /// `Dar_ObjComputeCuts_rec`: the cuts of `id`, and of the nodes below it that have none.
    pub(crate) fn compute_rec<S: Storage>(&mut self, aig: &S, id: u32) {
        let mut stack = vec![(id, false)];
        while let Some((n, done)) = stack.pop() {
            if self.get(n).is_some() {
                continue;
            }
            match aig.obj(n) {
                Obj::And(f) => {
                    if done {
                        if let Some(set) = self.compute_set(aig, n) {
                            self.put(n, set);
                            self.nodes.push(n);
                        }
                    } else {
                        stack.push((n, true));
                        stack.push((f[1].node(), false));
                        stack.push((f[0].node(), false));
                    }
                }
                Obj::Buf(l) => stack.push((l.node(), false)),
                _ => self.prepare(aig, n),
            }
        }
    }
}

#[cfg(any(test, feature = "testing"))]
impl Cuts {
    /// The store of the serial loop after a walk over every gate of `aig` in id order: the sets
    /// made at the visits, for the tests that compare the bank with it.
    #[must_use]
    pub fn serial_walk<S: Storage>(aig: &S) -> Cuts {
        let mut cuts = Cuts::default();
        cuts.restart(aig);
        for id in 0..aig.num_ids() {
            if aig.is_and(id) {
                cuts.compute_rec(aig, id);
            }
        }
        cuts
    }
}

impl CutSets for Cuts {
    type Set = Box<Set>;

    fn start<S: Storage>(_aig: &S) -> Cuts {
        Cuts::default()
    }

    fn role<S: Storage>(aig: &S, id: u32) -> Role {
        match aig.obj(id) {
            Obj::And(_) => Role::Gate,
            Obj::Const | Obj::Input => Role::Leaf,
            _ => Role::Other,
        }
    }

    fn set_input<S: Storage>(&mut self, aig: &S, id: u32) {
        self.put(id, Box::new(unit_set(aig, id)));
    }

    fn has(&self, id: u32) -> bool {
        self.get(id).is_some()
    }

    /// `Dar_ObjComputeCuts`: the cuts of the node from the sets of its fanins, which exist, and the
    /// references now. A pure function of those, so the serial loop calls it at the visit and the
    /// bank for a whole level at once.
    ///
    /// A cut never crosses a region: a fanin of another tag gives only its unit cut, so the
    /// cuts of the node end at it.
    fn compute_set<S: Storage>(&self, aig: &S, id: u32) -> Option<Box<Set>> {
        let f = aig.and_fanins(id)?;
        let (l0, l1) = (aig.real_rec(f[0]), aig.real_rec(f[1]));
        debug_assert!(
            l0.node() != 0 && l1.node() != 0,
            "a gate has no constant fanin"
        );
        let tag = aig.cut_tag(id);
        let across = aig.aux().faults.dar_cuts_across_tags;
        let fanin_set = |n: u32| -> Set {
            if (!across && aig.cut_tag(n) != tag)
                || (aig.cut_barrier(n) && !aig.aux().faults.frozen_dar_cut_through)
            {
                return unit_set(aig, n);
            }
            self.get(n).copied().unwrap_or([Cut::default(); SLOTS])
        };
        let s0: Set = fanin_set(l0.node());
        let s1: Set = fanin_set(l1.node());
        let mut set: Box<Set> = Box::new(unit_set(aig, id));
        'pairs: for c0 in s0.iter().filter(|c| c.used) {
            for c1 in s1.iter().filter(|c| c.used) {
                if (c0.sign | c1.sign).count_ones() > 4 {
                    continue;
                }
                let at = find_free(&mut set);
                let Some(mut cut) = merge(c0, c1) else {
                    set[at].used = false;
                    continue;
                };
                set[at] = cut;
                if filter(&mut set, at) {
                    continue;
                }
                cut.truth = merged_truth(&cut, c0, c1, l0.is_compl(), l1.is_compl());
                set[at] = cut;
                if minimize(aig, &mut set[at]) {
                    filter(&mut set, at);
                }
                let v = cut_value(aig, &set[at]);
                set[at].value = v;
                if v == 0 {
                    set[at].used = false;
                } else if set[at].n < 2 {
                    break 'pairs;
                }
            }
        }
        Some(set)
    }

    /// A set changes for its readers when a slot changes its use, its leaves or its truth table.
    /// The values are left out: a reader takes the values from the references of its leaves when it
    /// makes its own set.
    fn changed(&self, id: u32, new: &Self::Set) -> bool {
        let Some(old) = self.get(id) else {
            return true;
        };
        old.iter().zip(new.iter()).any(|(a, b)| {
            a.used != b.used
                || (a.used
                    && (a.n != b.n
                        || a.truth != b.truth
                        || a.leaves[..usize::from(a.n)] != b.leaves[..usize::from(b.n)]))
        })
    }

    fn store(&mut self, id: u32, set: Self::Set) {
        self.put(id, set);
    }

    fn forget(&mut self, id: u32) {
        self.clear(id);
    }

    fn refresh_skipped<S: Storage>(aig: &S) -> bool {
        aig.aux().faults.dar_bank_not_refreshed
    }
}

#[cfg(test)]
mod frozen_tests {
    use super::*;
    use crate::bitnet::BitNet;
    use crate::frozen::{ACTIVE_EDIT, EDIT};
    use crate::storage::Faults;
    use sc_bit::BitIr;
    use sc_bit::flat::Serial;

    /// `y = x & c` with `x = a & b`: the cuts of `y` reach `a` and `b` unless `x` is frozen.
    fn reaches_through(freeze_x: bool, f: Faults) -> bool {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let ins: Vec<_> = (0..3).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
        let x = ir.and(m, ins[0], ins[1], None).unwrap();
        let y = ir.and(m, x, ins[2], None).unwrap();
        ir.add_output(m, "o", 0, y).unwrap();
        let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
        if freeze_x {
            net.set_frozen_active(ACTIVE_EDIT);
            net.freeze(x.node().raw(), EDIT);
        }
        let mut cuts = Cuts::default();
        cuts.restart(&net);
        cuts.compute_rec(&net, y.node().raw());
        let a = ins[0].node().raw();
        cuts.get(y.node().raw())
            .unwrap()
            .iter()
            .any(|c| c.used && c.leaves[..usize::from(c.n)].contains(&a))
    }

    #[test]
    fn a_frozen_node_is_a_leaf_of_the_cuts_of_dc2() {
        assert!(!reaches_through(true, Faults::default()));
    }

    #[test]
    fn an_unfrozen_node_is_inside_the_cuts_of_dc2() {
        assert!(reaches_through(false, Faults::default()));
    }

    #[test]
    fn the_fault_that_cuts_dc2_through_a_frozen_node_fails_the_positive_case() {
        let f = Faults {
            frozen_dar_cut_through: true,
            ..Faults::default()
        };
        assert!(reaches_through(true, f));
    }
}
