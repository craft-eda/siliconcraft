//! The balancing of the `dar` package (the steps `Dar_ManBalance` of `&dc2`): the supergates of
//! AND nodes rebuilt in a new network, the latest arrivals paired last.
//!
//! Source: ABC `src/opt/dar/darBalance.c` (`Dar_ManBalance`, `Dar_Balance_rec`,
//! `Dar_BalanceCone`, `Dar_BalanceCone_rec`, `Dar_BalanceUniqify`, `Dar_BalanceBuildSuper`,
//! `Dar_BalanceFindLeft`, `Dar_BalancePermute`, `Dar_BalancePushUniqueOrderByLevel`),
//! `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`. This is not the pass of
//! [`mod@crate::balance`] (`abcBalance.c`): the order of pairing, the sharing test and the memory of
//! the nodes are those of the `dar` package. Not ported: the build by LUT size
//! (`USE_LUTSIZE_BALANCE`, off), the XOR supergates (a supergate is made of AND nodes; an XOR row
//! of a session is a leaf) and the timing manager.
//!
//! The new network is made in the one body ([`Edit::begin_rebuild`]): the old nodes are read
//! below the first new id, the gates are made above it in the tag and with the origin of the root
//! they stand for, and each output reads its driver right after its cone. A supergate does not
//! go through a node of another region tag or a node a role holds (they are its leaves); a role
//! moves to the image of its node, and an XOR row is copied over the images of its operands.
//! The walk is serial, the order of the source, on an explicit stack of frames (a supergate waits
//! for the images of its leaves, an XOR row for those of its operands), so the depth of the network
//! does not use the stack of the thread; the arrays are the size of the network that is read.

use crate::algo::{AigOps, Edit, is_pinned};
use crate::net::Kind;
use crate::network::{LocalLit, OutSlot};
use crate::prelude::*;
use crate::storage::{Prov, Storage};

/// The supergate is cut when it holds more entries than this (`Vec_PtrSize(vSuper) > 10000`).
const SUPER_MAX: usize = 10_000;

struct Bal<'a, S: Storage> {
    s: &'a mut S,
    /// The references of each old node as ABC counts them, outputs included (taken before the
    /// outputs leave the reader lists).
    refs: Vec<u32>,
    memo: Vec<Option<LocalLit>>,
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

impl<S: Storage> Bal<'_, S> {
    /// `Dar_BalanceCone_rec` without the recursion: the leaves of the supergate of `root` in the
    /// depth-first order of the source. A node of another region tag or a node a role holds is a
    /// leaf.
    fn cone(&self, root: u32) -> Vec<LocalLit> {
        let mut sup: Vec<LocalLit> = Vec::new();
        let mut work = vec![LocalLit::new(root, false)];
        while let Some(l) = work.pop() {
            let n = l.node();
            let stop = l != LocalLit::new(root, false)
                && (l.is_compl()
                    || !self.s.is_and(n)
                    || self.refs[n as usize] > 1
                    || sup.len() > SUPER_MAX
                    || self.boundary(root, n));
            if stop {
                sup.push(l);
                continue;
            }
            if let Some(f) = self.s.and_fanins(n) {
                // the first fanin is visited first
                work.push(self.s.real_rec(f[1]));
                work.push(self.s.real_rec(f[0]));
            }
        }
        sup
    }

    /// Whether the supergate of `root` ends at `n`: another region, or a node a role holds.
    fn boundary(&self, root: u32, n: u32) -> bool {
        self.s.tag(n) != self.s.tag(root)
            || (is_pinned(&*self.s, n) && !self.s.aux().faults.balance_pins_not_boundary)
            || (self.s.frozen(n) && !self.s.aux().faults.frozen_dar_boundary_through)
    }

    fn level_of(&self, l: LocalLit) -> u32 {
        self.s.level(l.node())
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
    fn permute(&self, sup: &mut [LocalLit], left: usize, tag: u32) {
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
            if o1.node() == o3.node() || self.s.and_lookup_in(o1, o3, tag).is_some() {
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

    /// `Dar_BalanceBuildSuper`: `sup` has two literals or more, so one is left at the end. The
    /// gates are made with `prov`, the tag and origin of the root.
    #[allow(
        clippy::expect_used,
        reason = "the loop leaves one literal of two or more"
    )]
    fn build_super(&mut self, mut sup: Vec<LocalLit>, prov: Prov) -> LocalLit {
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
            self.permute(&mut sup, left, prov.tag);
            let (Some(o1), Some(o2)) = (sup.pop(), sup.pop()) else {
                break;
            };
            let node = self.s.and_prov(o1, o2, prov);
            self.push_ordered(&mut sup, node);
        }
        // the loop above runs while two literals remain, so one is left: `sup` was not empty
        sup.first()
            .copied()
            .expect("a supergate of at least two literals")
    }

    /// The tag and origin the gates made for `id` take.
    fn prov(&self, id: u32) -> Prov {
        if self.s.aux().faults.rebuild_tag_lost {
            return Prov::default();
        }
        self.s.prov(id)
    }

    /// The frame of the old node `id` that is not done: `Err` with its literal when it needs no
    /// frame (a supergate that is the constant 0).
    ///
    /// # Panics
    /// When `id` is neither an AND node, an input nor an XOR row: a floating or dead node in a
    /// cone.
    fn open(&mut self, id: u32) -> Result<Frame, LocalLit> {
        if !self.s.is_and(id) {
            let Some(g) = self.s.gate_of(id).filter(|g| g.kind == Kind::Xor) else {
                panic!("node {id} of a cone is no gate");
            };
            return Ok(Frame::Xor {
                id,
                ops: g.fanins,
                next: 0,
            });
        }
        // a frozen node is copied over the images of its operands, not rebuilt as a supergate
        let mut sup = if self.s.frozen(id) && !self.s.aux().faults.frozen_supergate_through {
            self.s
                .and_fanins(id)
                .map_or_else(|| self.cone(id), |f| f.to_vec())
        } else {
            self.cone(id)
        };
        uniqify(&mut sup);
        if sup.is_empty() {
            let c = LocalLit::FALSE;
            self.memo[id as usize] = Some(c);
            return Err(c);
        }
        Ok(Frame::And { id, sup, next: 0 })
    }

    /// `Dar_Balance_rec` without the recursion: the new literal of the old node `root`. The
    /// leaves of a supergate are done in order, each before the next, so the gates are made in
    /// the order of the source.
    fn rec(&mut self, root: u32) -> LocalLit {
        if let Some(l) = self.memo[root as usize] {
            return l;
        }
        let mut stack: Vec<Frame> = Vec::new();
        match self.open(root) {
            Ok(f) => stack.push(f),
            Err(l) => return l,
        }
        while let Some(top) = stack.last_mut() {
            // the next operand that has no image yet, or the image made when all have one
            let want = match top {
                Frame::And { sup, next, .. } => {
                    let mut want = None;
                    while *next < sup.len() {
                        let sub = sup[*next];
                        let Some(m) = self.memo[sub.node() as usize] else {
                            want = Some(sub.node());
                            break;
                        };
                        sup[*next] = m.not_if(sub.is_compl());
                        *next += 1;
                    }
                    want
                }
                Frame::Xor { ops, next, .. } => {
                    let mut want = None;
                    while *next < 2 {
                        let n = ops[*next].node();
                        if self.memo[n as usize].is_some() {
                            *next += 1;
                        } else {
                            want = Some(n);
                            break;
                        }
                    }
                    want
                }
            };
            if let Some(n) = want {
                // a supergate that is the constant is in the memo: the frame goes on
                if let Ok(f) = self.open(n) {
                    stack.push(f);
                }
                continue;
            }
            let Some(done) = stack.pop() else { break };
            let (id, r) = match done {
                Frame::And { id, sup, .. } => {
                    let r = if sup.len() == 1 {
                        sup[0]
                    } else {
                        let prov = self.prov(id);
                        self.build_super(sup, prov)
                    };
                    (id, r)
                }
                Frame::Xor { id, ops, .. } => {
                    let image = |l: LocalLit, me: &Self| {
                        let m = me.memo[l.node() as usize];
                        m.unwrap_or(LocalLit::FALSE).not_if(l.is_compl())
                    };
                    let (a, b) = (image(ops[0], self), image(ops[1], self));
                    let prov = self.prov(id);
                    (id, self.s.xor_prov(a, b, prov))
                }
            };
            self.memo[id as usize] = Some(r);
        }
        self.memo[root as usize].unwrap_or(LocalLit::FALSE)
    }
}

/// A node of the old network that waits for the images of what it reads.
enum Frame {
    /// An AND node: the leaves of its supergate (each replaced by its image as it is done).
    And {
        id: u32,
        sup: Vec<LocalLit>,
        next: usize,
    },
    /// An XOR row of a session: its operands.
    Xor {
        id: u32,
        ops: [LocalLit; 2],
        next: usize,
    },
}

/// `Dar_ManBalance` in place: the network is rebuilt in the one body and every old node is gone
/// when it returns. The caller has deleted what nothing reads ([`Edit::cleanup`]).
pub(crate) fn balance_in<S: Storage>(s: &mut S, update_level: bool) {
    let pins: Vec<u32> = s
        .pinned_nodes()
        .into_iter()
        .filter(|&p| s.is_live(p))
        .collect();
    let refs: Vec<u32> = (0..s.num_ids())
        .map(|n| u32::try_from(s.num_fanouts(n)).unwrap_or(u32::MAX))
        .collect();
    let first = s.begin_rebuild();
    let mut memo: Vec<Option<LocalLit>> = vec![None; first as usize];
    memo[0] = Some(LocalLit::FALSE);
    for i in 0..s.num_inputs() {
        memo[s.input_node(i) as usize] = Some(s.input(i));
    }
    let outs: Vec<LocalLit> = (0..s.num_outputs()).map(|k| s.output(k)).collect();
    let mut marks = Vec::with_capacity(outs.len());
    let pin_roots = !s.aux().faults.rebuild_pins_not_roots;
    let image = {
        let mut b = Bal {
            s: &mut *s,
            refs,
            memo,
            update_level,
        };
        for (k, o) in outs.iter().enumerate() {
            let d = b.s.real_rec(*o);
            let r = b.rec(d.node()).not_if(d.is_compl());
            // `Aig_ObjCreateCo` right after the cone
            b.s.set_output(OutSlot(u32::try_from(k).unwrap_or(u32::MAX)), r);
            marks.push(b.s.num_ids());
        }
        // a node a role holds is a root too: it gets an image and the role moves to it
        if pin_roots {
            for &p in &pins {
                b.rec(p);
            }
        }
        b.memo
    };
    s.finish_rebuild_outputs(first, &image, &pins, &marks, false);
}

#[cfg(test)]
mod frozen_tests {
    use super::*;
    use crate::bitnet::BitNet;
    use crate::frozen::{ACTIVE_EDIT, EDIT};
    use crate::storage::Faults;
    use craft_bit::BitIr;
    use craft_bit::flat::Serial;

    /// `y = (((a & b) & c) & d) & e` with `x3 = ((a & b) & c) & d`: the balancing of the package
    /// makes a balanced tree; with `x3` frozen the supergate of `y` ends at it and a frozen copy of
    /// `x3` stays: a gate over a gate and `d` itself.
    fn copy_kept(freeze_x3: bool, f: Faults) -> bool {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let ins: Vec<_> = (0..5).map(|i| ir.add_input(m, "i", i).unwrap()).collect();
        let x1 = ir.and(m, ins[0], ins[1], None).unwrap();
        let x2 = ir.and(m, x1, ins[2], None).unwrap();
        let x3 = ir.and(m, x2, ins[3], None).unwrap();
        let y = ir.and(m, x3, ins[4], None).unwrap();
        ir.add_output(m, "o", 0, y).unwrap();
        let (mut net, _) = BitNet::open_with(&mut ir, m, &Serial, f).unwrap();
        if freeze_x3 {
            net.set_frozen_active(ACTIVE_EDIT);
            net.freeze(x3.node().raw(), EDIT);
        }
        balance_in(&mut net, true);
        let d = ins[3].node().raw();
        let top = net.output(0).node();
        let g = net.gate_of(top).unwrap();
        g.fanins.iter().any(|l| {
            net.frozen(l.node())
                && net.gate_of(l.node()).is_some_and(|h| {
                    h.fanins.iter().any(|k| k.node() == d)
                        && h.fanins.iter().any(|k| net.gate_of(k.node()).is_some())
                })
        })
    }

    #[test]
    fn the_supergate_of_dc2_ends_at_a_frozen_node_and_the_node_is_copied() {
        assert!(copy_kept(true, Faults::default()));
    }

    #[test]
    fn an_unfrozen_chain_is_balanced_by_the_package() {
        assert!(!copy_kept(false, Faults::default()));
    }

    #[test]
    fn the_fault_that_collects_through_a_frozen_boundary_fails_the_positive_case() {
        let f = Faults {
            frozen_dar_boundary_through: true,
            ..Faults::default()
        };
        assert!(!copy_kept(true, f));
    }

    #[test]
    fn the_fault_that_rebuilds_a_frozen_root_as_a_supergate_fails_the_positive_case() {
        let f = Faults {
            frozen_supergate_through: true,
            ..Faults::default()
        };
        assert!(!copy_kept(true, f));
    }
}
