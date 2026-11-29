//! The balancing of the `dar` package (the steps `Dar_ManBalance` of `&dc2`): the supergates of
//! AND nodes rebuilt in a new network, the latest arrivals paired last.
//!
//! Source: ABC `src/opt/dar/darBalance.c` (`Dar_ManBalance`, `Dar_Balance_rec`,
//! `Dar_BalanceCone`, `Dar_BalanceCone_rec`, `Dar_BalanceUniqify`, `Dar_BalanceBuildSuper`,
//! `Dar_BalanceFindLeft`, `Dar_BalancePermute`, `Dar_BalancePushUniqueOrderByLevel`),
//! `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`. This is not the pass of
//! [`mod@crate::balance`] (`abcBalance.c`): the order of pairing, the sharing test and the memory of
//! the nodes are those of the `dar` package. Not ported: the build by LUT size
//! (`USE_LUTSIZE_BALANCE`, off), the XOR supergates (the network has no XOR) and the timing
//! manager.

use crate::inc::IncAig;
use crate::network::LocalLit;
use crate::prelude::*;

/// The supergate is cut when it holds more entries than this (`Vec_PtrSize(vSuper) > 10000`).
const SUPER_MAX: usize = 10_000;

struct Bal<'a> {
    old: &'a IncAig,
    new: IncAig,
    memo: Vec<Option<LocalLit>>,
    store: Vec<Vec<LocalLit>>,
    update_level: bool,
}

/// `Dar_BalanceUniqify` for AND: sorted by literal, duplicates removed; empty when a node and its
/// complement meet.
fn uniqify(sup: &mut Vec<LocalLit>) {
    sup.sort_by_key(|l| l.raw());
    let mut out: Vec<LocalLit> = Vec::with_capacity(sup.len());
    for i in 0..sup.len() {
        let t = sup[i];
        if i + 1 == sup.len() {
            out.push(t);
            break;
        }
        let next = sup[i + 1];
        if t == next.not() {
            sup.clear();
            return;
        }
        if t != next {
            out.push(t);
        }
    }
    *sup = out;
}

impl Bal<'_> {
    /// `Dar_BalanceCone_rec`.
    fn cone_rec(&self, root: u32, l: LocalLit, sup: &mut Vec<LocalLit>) {
        let n = l.node();
        let stop = l != LocalLit::new(root, false)
            && (l.is_compl()
                || !self.old.is_and(n)
                || self.old.refs(n) > 1
                || sup.len() > SUPER_MAX);
        if stop {
            sup.push(l);
            return;
        }
        if let Some(f) = self.old.fanins(n) {
            self.cone_rec(root, self.old.real_rec(f[0]), sup);
            self.cone_rec(root, self.old.real_rec(f[1]), sup);
        }
    }

    fn level_of(&self, l: LocalLit) -> u32 {
        self.new.level(l.node())
    }

    /// `Dar_BalanceFindLeft`.
    fn find_left(&self, sup: &[LocalLit]) -> usize {
        if sup.len() < 3 {
            return 0;
        }
        let right = self.level_of(sup[sup.len() - 2]);
        let mut cur = sup.len() - 2;
        while cur > 0 && self.level_of(sup[cur - 1]) == right {
            cur -= 1;
        }
        cur
    }

    /// `Dar_BalancePermute`: moves to the end the node that can share a gate with the last.
    fn permute(&self, sup: &mut [LocalLit], left: usize) {
        let right = sup.len() - 2;
        if left == right {
            return;
        }
        let (o1, o2) = (sup[right + 1], sup[right]);
        if o1.node() == 0 || o2.node() == 0 || o1.node() == o2.node() {
            return;
        }
        for i in (left..=right).rev() {
            let o3 = sup[i];
            if o3.node() == 0 {
                sup[i] = o2;
                sup[right] = o3;
                return;
            }
            if o1.node() == o3.node() || self.new.and_lookup(o1, o3).is_some() {
                if o3 != o2 {
                    sup[i] = o2;
                    sup[right] = o3;
                }
                return;
            }
        }
    }

    /// `Dar_BalancePushUniqueOrderByLevel`.
    fn push_ordered(&self, sup: &mut Vec<LocalLit>, l: LocalLit) {
        if sup.contains(&l) {
            return;
        }
        sup.push(l);
        for i in (1..sup.len()).rev() {
            if self.level_of(sup[i]) <= self.level_of(sup[i - 1]) {
                break;
            }
            sup.swap(i, i - 1);
        }
    }

    /// `Dar_BalanceBuildSuper`: `sup` has two literals or more, so one is left at the end.
    #[allow(
        clippy::expect_used,
        reason = "the loop leaves one literal of two or more"
    )]
    fn build_super(&mut self, mut sup: Vec<LocalLit>) -> LocalLit {
        sup.sort_by(|a, b| {
            let ka = (self.level_of(*a), a.node());
            let kb = (self.level_of(*b), b.node());
            kb.cmp(&ka)
        });
        while sup.len() > 1 {
            let left = if self.update_level {
                self.find_left(&sup)
            } else {
                0
            };
            self.permute(&mut sup, left);
            let (Some(o1), Some(o2)) = (sup.pop(), sup.pop()) else {
                break;
            };
            let node = self.new.and(o1, o2);
            self.push_ordered(&mut sup, node);
        }
        // the loop above runs while two literals remain, so one is left: `sup` was not empty
        sup.first()
            .copied()
            .expect("a supergate of at least two literals")
    }

    /// `Dar_Balance_rec`: the new literal of the old node `id`.
    fn rec(&mut self, id: u32, level: usize) -> LocalLit {
        if let Some(l) = self.memo[id as usize] {
            return l;
        }
        if self.store.len() <= level {
            self.store.resize(level + 1, Vec::new());
        }
        let mut sup = std::mem::take(&mut self.store[level]);
        sup.clear();
        self.cone_rec(id, LocalLit::new(id, false), &mut sup);
        uniqify(&mut sup);
        if sup.is_empty() {
            let c = LocalLit::FALSE;
            self.memo[id as usize] = Some(c);
            return c;
        }
        for entry in &mut sup {
            let sub = *entry;
            let r = self.rec(sub.node(), level + 1);
            *entry = r.not_if(sub.is_compl());
        }
        if sup.len() == 1 {
            return sup[0];
        }
        let r = self.build_super(sup);
        self.memo[id as usize] = Some(r);
        r
    }
}

/// `Dar_ManBalance`: the balanced copy of `old`.
#[must_use]
pub(crate) fn balance(old: &IncAig, update_level: bool) -> IncAig {
    let mut new = IncAig::new(old.num_inputs());
    let mut memo: Vec<Option<LocalLit>> = vec![None; old.num_ids() as usize];
    memo[0] = Some(LocalLit::FALSE);
    for i in 0..old.num_inputs() {
        memo[old.input_node(i) as usize] = Some(new.input(i));
        new.set_level(new.input_node(i), old.level(old.input_node(i)));
    }
    let mut b = Bal {
        old,
        new,
        memo,
        store: Vec::new(),
        update_level,
    };
    for k in 0..old.num_outputs() {
        let d = old.real_rec(old.output(k));
        let r = b.rec(d.node(), 0).not_if(d.is_compl());
        b.new.push_output(r);
    }
    b.new.aig_cleanup();
    b.new
}
