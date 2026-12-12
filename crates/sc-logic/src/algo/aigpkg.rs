//! The operations of the Aig package of ABC over a [`Storage`]: the semantics that the `dar`
//! passes of `&dc2` depend on, which differ from the network package of [`Edit::replace`].
//!
//! Source: ABC `src/aig/aig/aigObj.c` (`Aig_ObjConnect`, `Aig_ObjDisconnect`, `Aig_ObjDelete`,
//! `Aig_ObjDelete_rec`, `Aig_ObjPatchFanin0`, `Aig_NodeFixBufferFanins`,
//! `Aig_ManPropagateBuffers`, `Aig_ObjReplace`), `aigTiming.c` (`Aig_ManUpdateLevel`,
//! `Aig_ManUpdateReverseLevel`), `aigMffc.c` (`Aig_NodeDeref_rec`, `Aig_NodeRef_rec`,
//! `Aig_NodeRefLabel_rec`, `Aig_NodeMffcSupp`, `Aig_NodeMffcLabel`, `Aig_NodeMffcLabelCut`),
//! `aigMan.c` (`Aig_ManCleanup`), `aigDup.c` (`Aig_ManDupDfs`), `aigDfs.c` (`Aig_DagSize`) and
//! `aigUtil.c` (`Aig_ObjReal_rec`), `berkeley-abc/abc` at
//! `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.
//!
//! What differs from the network package. A replacement does not merge the fanouts that become
//! equal to other nodes: the old node keeps its id and its fanouts and takes the fanins of the
//! new node in place, or, when the new node is complemented or in use, becomes a buffer that is
//! pushed through its fanouts afterwards. Objects are connected and disconnected one at a time;
//! a disconnected object waits as [`Obj::Float`]. The outputs may sit between the nodes. The
//! count of references of a node is the number of its fanouts (outputs included) and
//! `delta` holds the temporary changes of the MFFC walks.
//!
//! Restructured against the source: the object table is the one of a [`Storage`], the fanout lists
//! are vectors in the order of insertion (as the doubly linked lists of the source), the level
//! worklists are local vectors by level, and the marks are epochs. The recursions follow the
//! source; their depth is the depth of the cone they walk.

use super::{AigOps, Edit, is_pinned, push_at};
use crate::net::Kind;
use crate::network::{LocalLit, OutSlot, Reader};
use crate::storage::{Obj, Prov, Special, Storage, row_fanins};
use crate::strash::StrashKey;

/// The operations of the Aig package of ABC over a [`Storage`].
pub trait AigPackage: Edit {
    /// `Aig_ObjReal_rec`: the literal behind the buffers.
    #[must_use]
    fn real_rec(&self, l: LocalLit) -> LocalLit {
        match self.obj(l.node()) {
            Obj::Buf(d) => self.real_rec(d).not_if(l.is_compl()),
            _ => l,
        }
    }

    /// `Aig_ObjDelete_rec`: disconnects the node and deletes the fanins that lose their last
    /// reference with it; the node itself only when `free_top`.
    fn aig_delete_rec(&mut self, id: u32, free_top: bool) {
        delete_rec(self, id, free_top);
    }

    /// `Aig_ManCleanup`: deletes the nodes without references with their cones; the number of
    /// nodes removed.
    fn aig_cleanup(&mut self) -> u32 {
        let before = self.num_ands();
        let roots: Vec<u32> = (0..self.num_ids())
            .filter(|&id| self.is_and(id) && self.refs(id) == 0)
            .collect();
        for id in roots {
            delete_rec(self, id, true);
        }
        before - self.num_ands()
    }

    /// `Aig_ObjReplace`: the node `old` is replaced by `new` (a literal of a node that is not a
    /// buffer). The cone of `old` that nothing else uses is deleted; `old` keeps its id and
    /// readers and takes the fanins of `new`, which is deleted, or, if `new` is complemented, in
    /// use or not a node, becomes a buffer of `new` and the buffers are pushed through the
    /// readers.
    ///
    /// # Panics
    /// When `new` is `old` itself, or a node that has `old` as a fanin.
    fn aig_replace(&mut self, old: u32, new: LocalLit, update_level: bool) {
        let nr = new.node();
        assert!(old != nr, "a node is not replaced by itself");
        if let Some(f) = self.fanins(nr) {
            assert!(
                f[0].node() != old && f[1].node() != old,
                "the new node is in the fanout of the old"
            );
        }
        self.aux_mut().delta[nr as usize] += 1;
        delete_rec(self, old, false);
        self.aux_mut().delta[nr as usize] -= 1;
        // a node of another region is not merged into `old` (its role and its region would move
        // into the region of `old`): `old` becomes a buffer of it
        let other_region = !self.aux().faults.merge_across_tags
            && self.is_and(nr)
            && self.tag(nr) != self.tag(old);
        let make_buf = new.is_compl() || self.refs(nr) > 0 || !self.is_and(nr) || other_region;
        if make_buf {
            // `old` becomes a buffer that goes away: its references move to the replacement
            self.note_replace(old, new);
            connect(self, old, new, None);
            self.aux_mut().bufs.push(old);
            propagate_buffers(self, update_level);
            return;
        }
        let Obj::And([f0, f1]) = self.obj(nr) else {
            return;
        };
        let level_old = self.level(old);
        disconnect(self, nr);
        connect(self, old, f0, Some(f1));
        // `nr` is merged into `old`, which keeps its id: the references of `nr` move there
        self.note_replace(nr, LocalLit::new(old, false));
        delete_obj(self, nr);
        self.aux_mut().level[old as usize] = level_old;
        self.aig_update_level(old);
        if update_level {
            let fins = row_fanins(&*self, old);
            self.aux_mut().rlevel_moved(old, fins, 0);
            self.aig_update_reverse_level(old);
        }
    }

    /// `Aig_ManUpdateLevel`: the levels of the fanout cone of `id` after its fanins changed,
    /// visited by increasing old level.
    fn aig_update_level(&mut self, id: u32) {
        let old = self.level(id);
        if old == level_new(self, id) {
            return;
        }
        let mut by_level: Vec<Vec<u32>> = Vec::new();
        push_at(&mut by_level, old, id);
        self.aux_mut().mark_a[id as usize] = true;
        let mut lev = old as usize;
        while lev < by_level.len() {
            let mut k = 0;
            while k < by_level[lev].len() {
                let t = by_level[lev][k];
                k += 1;
                self.aux_mut().mark_a[t as usize] = false;
                let lv = level_new(self, t);
                self.aux_mut().level[t as usize] = lv;
                if lv as usize == lev {
                    continue;
                }
                let readers: Vec<Reader> = self.fanouts(t).to_vec();
                for r in readers {
                    let Reader::Gate(fo) = r else { continue };
                    if row_fanins(self, fo).is_some() && !self.aux().mark_a[fo as usize] {
                        push_at(&mut by_level, self.level(fo), fo);
                        self.aux_mut().mark_a[fo as usize] = true;
                    }
                }
            }
            lev += 1;
        }
    }

    /// `Aig_ManUpdateReverseLevel`: the reverse levels of the fanin cone of `id`.
    fn aig_update_reverse_level(&mut self, id: u32) {
        let old = self.aux().rlevel[id as usize];
        if old == rlevel_new(self, id) {
            return;
        }
        let mut by_level: Vec<Vec<u32>> = Vec::new();
        push_at(&mut by_level, old, id);
        self.aux_mut().mark_a[id as usize] = true;
        let mut lev = old as usize;
        while lev < by_level.len() {
            let mut k = 0;
            while k < by_level[lev].len() {
                let t = by_level[lev][k];
                k += 1;
                self.aux_mut().mark_a[t as usize] = false;
                let new = rlevel_new(self, t);
                if new as usize == lev {
                    continue;
                }
                let fins = row_fanins(&*self, t);
                self.aux_mut().rlevel_moved(t, fins, new);
                let req = if new as usize > lev {
                    new
                } else {
                    u32::try_from(lev).unwrap_or(u32::MAX) + 1
                };
                let Some(f) = row_fanins(self, t) else {
                    continue;
                };
                for fin in f {
                    let n = fin.node();
                    if row_fanins(self, n).is_some() && !self.aux().mark_a[n as usize] {
                        let lf = self.aux().rlevel[n as usize];
                        if lf <= req {
                            push_at(&mut by_level, lf, n);
                            self.aux_mut().mark_a[n as usize] = true;
                        }
                    }
                }
            }
            lev += 1;
        }
    }

    /// `Aig_ManDupDfs` in place: the nodes are rebuilt in the order of a walk from the outputs,
    /// the first fanin first, each output following the nodes of its cone and reading its driver
    /// right after them ([`Edit::begin_rebuild`] to [`Edit::commit_rebuild`]); nodes without a path to an output are gone. The outputs sit
    /// between the nodes, where they were made ([`Storage::set_slot_at`]), as the signature of the
    /// cuts of `dar` reads it.
    fn aig_dup_dfs(&mut self)
    where
        Self: Sized,
    {
        let first = self.begin_rebuild();
        let mut image: Vec<Option<LocalLit>> = vec![None; first as usize];
        image[0] = Some(LocalLit::FALSE);
        for i in 0..self.num_inputs() {
            image[self.input_node(i) as usize] = Some(self.input(i));
        }
        let mut marks = Vec::new();
        let at_end = self.aux().faults.dup_outputs_at_end;
        for k in 0..self.num_outputs() {
            let d = self.output(k);
            dup_cone(self, &mut image, d.node());
            marks.push(self.num_ids());
            if !at_end && let Some(img) = image[d.node() as usize] {
                // `Aig_ObjCreateCo` right after the cone: the output reads its driver after the
                // gates of the cones before it, and before those of the cones after it
                self.set_output(OutSlot(k), img.not_if(d.is_compl()));
            }
        }
        // a node a role holds is a root too: it gets an image and the role moves to it
        let pins: Vec<u32> = self
            .pinned_nodes()
            .into_iter()
            .filter(|&p| self.is_live(p))
            .collect();
        for &p in &pins {
            dup_cone(self, &mut image, p);
        }
        self.finish_rebuild_outputs(first, &image, &pins, &marks, at_end);
    }

    /// `Aig_ManDupDfs` as a new network.
    #[must_use]
    fn aig_dup_dfs_copy(&self) -> Self
    where
        Self: Clone,
    {
        let mut copy = self.clone();
        copy.aig_dup_dfs();
        copy
    }

    /// `Aig_DagSize`: the number of nodes in the cone of `id`.
    #[must_use]
    fn aig_dag_size(&self, id: u32) -> usize {
        let mut seen = vec![false; self.num_ids() as usize];
        let mut stack = vec![id];
        let mut count = 0;
        while let Some(n) = stack.pop() {
            if seen[n as usize] {
                continue;
            }
            if let Some(f) = self.fanins(n) {
                seen[n as usize] = true;
                count += 1;
                stack.push(f[1].node());
                stack.push(f[0].node());
            }
        }
        count
    }

    #[cfg(any(test, feature = "testing"))]
    /// `Aig_NodeMffcLabel` and `Aig_NodeMffcLabelCut`: labels the maximum fanout-free cone of
    /// `root` above `leaves` (their references are raised by one meanwhile) with a new traversal
    /// id, as [`Storage::is_trav_current`] reads it, and returns its size. Inputs are not labelled.
    fn aig_mffc_label(&mut self, root: u32, leaves: &[u32]) -> u32 {
        self.next_trav();
        for &l in leaves {
            self.aux_mut().delta[l as usize] += 1;
        }
        let tag = self.tag(root);
        let c1 = deref_rec(self, root, 0, tag);
        let c2 = ref_rec(self, root, 0, true, tag);
        for &l in leaves {
            self.aux_mut().delta[l as usize] -= 1;
        }
        debug_assert_eq!(c1, c2);
        c1
    }

    #[cfg(any(test, feature = "testing"))]
    /// `Aig_NodeMffcSupp`: the size of the cone of `root` that nothing outside uses, not looking
    /// below `level_min` (0: no limit), and its support, in the order of the walk.
    fn aig_mffc_supp(&mut self, root: u32, level_min: u32) -> (u32, Vec<u32>) {
        let mut supp = Vec::new();
        if !self.is_and(root) {
            if self.obj(root) == Obj::Input {
                supp.push(root);
            }
            return (0, supp);
        }
        self.next_trav();
        let tag = self.tag(root);
        let c1 = deref_rec(self, root, level_min, tag);
        supp_rec(self, root, level_min, tag, &mut supp, true);
        let c2 = ref_rec(self, root, level_min, false, tag);
        debug_assert_eq!(c1, c2);
        (c1, supp)
    }
}

impl<S: Storage> AigPackage for S {}

/// The level of a node from its fanins (`Aig_ObjLevelNew`): the node is above the higher
/// fanin, a buffer is at the level of its driver.
fn level_new<S: Storage + ?Sized>(s: &S, id: u32) -> u32 {
    if let Some(f) = row_fanins(s, id) {
        return 1 + s.level(f[0].node()).max(s.level(f[1].node()));
    }
    match s.obj(id) {
        Obj::Buf(l) => s.level(l.node()),
        _ => s.level(id),
    }
}

/// `Aig_ObjReverseLevelNew`: one above the highest reverse level of the readers.
fn rlevel_new<S: Storage + ?Sized>(s: &S, id: u32) -> u32 {
    1 + s
        .fanouts(id)
        .iter()
        .map(|r| s.rlevel_of(r))
        .max()
        .unwrap_or(0)
}

/// `Aig_ObjConnect` of a node (two fanins) or a buffer (one).
fn connect<S: Storage + ?Sized>(s: &mut S, id: u32, f0: LocalLit, f1: Option<LocalLit>) {
    s.fanout_push(f0.node(), Reader::Gate(id));
    if let Some(f1) = f1 {
        s.fanout_push(f1.node(), Reader::Gate(id));
        s.set_gate(id, [f0, f1]);
        super::note_operands(s, id, [f0, f1]);
        let (lv, ph) = (level_new(s, id), s.phase_real(f0) & s.phase_real(f1));
        let aux = s.aux_mut();
        aux.level[id as usize] = lv;
        aux.phase[id as usize] = ph;
        let key = StrashKey::and(f0, f1, s.tag(id));
        // a frozen gate holds no entry
        if !s.frozen(id) {
            s.hash_insert(&key, id);
        }
    } else {
        s.set_state(id, Special::Buf(f0));
        let (lv, ph) = (level_new(s, id), s.phase_real(f0));
        let aux = s.aux_mut();
        aux.level[id as usize] = lv;
        aux.phase[id as usize] = ph;
    }
}

/// `Aig_ObjDisconnect`: the object leaves the fanout lists of its fanins and the hash table and
/// waits as [`Obj::Float`].
fn disconnect<S: Storage + ?Sized>(s: &mut S, id: u32) {
    match s.obj(id) {
        Obj::And(f) => {
            for fin in f {
                s.fanout_remove(fin.node(), Reader::Gate(id));
            }
            // only the entry of the gate itself (a frozen gate holds none)
            let key = StrashKey::and(f[0], f[1], s.tag(id));
            if s.hash_lookup(&key).is_some_and(|l| l.node() == id) {
                s.hash_remove(&key);
            }
            s.set_state(id, Special::Float { buf: false });
        }
        Obj::Buf(l) => {
            s.fanout_remove(l.node(), Reader::Gate(id));
            s.set_state(id, Special::Float { buf: true });
        }
        _ => {}
    }
}

/// `Aig_ObjDelete`: frees a disconnected object without references.
fn delete_obj<S: Storage + ?Sized>(s: &mut S, id: u32) {
    if matches!(s.obj(id), Obj::Float { buf: true })
        && let Some(p) = s.aux().bufs.iter().position(|&b| b == id)
    {
        s.aux_mut().bufs.remove(p);
    }
    s.set_state(id, Special::Dead);
}

fn delete_rec<S: Storage + ?Sized>(s: &mut S, id: u32, free_top: bool) {
    // a node that a role holds is neither freed nor disconnected: it stays with its cone
    if free_top && is_pinned(s, id) {
        return;
    }
    let fanins: Vec<LocalLit> = match s.obj(id) {
        Obj::And(f) => f.to_vec(),
        Obj::Buf(l) => vec![l],
        _ => return,
    };
    disconnect(s, id);
    if free_top {
        delete_obj(s, id);
    }
    for fin in fanins {
        let n = fin.node();
        if s.is_live(n) && s.refs(n) == 0 {
            delete_rec(s, n, true);
        }
    }
}

/// `Aig_ObjPatchFanin0`: an output slot takes another driver; the old driver is deleted when it
/// has no reference left.
fn patch_output<S: Storage + ?Sized>(s: &mut S, slot: OutSlot, driver: LocalLit) {
    let old = s.output(slot.0);
    s.fanout_remove(old.node(), Reader::Out(slot));
    s.set_driver(slot, driver);
    s.fanout_push(driver.node(), Reader::Out(slot));
    let o = old.node();
    if s.is_live(o) && !s.is_ci_or_const(o) && s.refs(o) == 0 {
        delete_rec(s, o, true);
    }
}

/// An XOR row that reads a buffer (a session on the Bit IR; there is no such row in ABC's AIG)
/// becomes a buffer of the XOR over the drivers: the row `x ^ buffer` is made again as
/// `x ^ driver` (folded and hashed like any gate, in the tag and with the origin of the row), the
/// row is disconnected and waits as a buffer of that literal, so the pass over the buffers
/// replaces it in its readers as it does for an AND node. A role the row holds moves to the
/// literal.
fn fix_xor_fanins<S: AigPackage + ?Sized>(s: &mut S, fo: u32) {
    let Some(g) = s.gate_of(fo).filter(|g| g.kind == Kind::Xor) else {
        return;
    };
    let [a, b] = g.fanins.map(|f| s.real_rec(f));
    let prov = if s.aux().faults.buffer_gate_in_tag0 {
        Prov::default()
    } else {
        s.prov(fo)
    };
    let made = s.xor_prov(a, b, prov);
    // the row leaves its operands and the table, and waits as a buffer of `made`
    for f in g.fanins {
        s.fanout_remove(f.node(), Reader::Gate(fo));
    }
    let key = StrashKey::xor(g.fanins[0], g.fanins[1], g.tag).0;
    if s.hash_lookup(&key).is_some_and(|l| l.node() == fo) {
        s.hash_remove(&key);
    }
    s.note_replace(fo, made);
    connect(s, fo, made, None);
    s.aux_mut().bufs.push(fo);
}

/// `Aig_ManPropagateBuffers`: replaces each node that has a buffer as fanin by a node on the
/// drivers of the buffers, until no buffer is left.
fn propagate_buffers<S: AigPackage + ?Sized>(s: &mut S, update_level: bool) {
    while let Some(&last) = s.aux().bufs.last() {
        let mut at = Reader::Gate(last);
        while let Reader::Gate(g) = at
            && s.is_buf(g)
        {
            match s.fanouts(g).first() {
                Some(r) => at = r,
                None => break,
            }
        }
        if let Reader::Gate(g) = at
            && s.is_buf(g)
        {
            // a buffer nothing reads: remove it with its cone (its references moved with the
            // replacement that made it, so it is not pinned and `delete_rec` frees it)
            debug_assert!(!is_pinned(s, g), "a buffer holds no role reference");
            delete_rec(s, g, true);
            continue;
        }
        fix_buffer_fanins(s, at, update_level);
    }
}

/// `Aig_NodeFixBufferFanins`.
fn fix_buffer_fanins<S: AigPackage + ?Sized>(s: &mut S, at: Reader, update_level: bool) {
    match at {
        Reader::Out(slot) => {
            let real = s.real_rec(s.output(slot.0));
            patch_output(s, slot, real);
        }
        Reader::Gate(id) => {
            if s.gate_of(id).is_some_and(|g| g.kind == Kind::Xor) && !s.is_and(id) {
                fix_xor_fanins(s, id);
            } else if let Obj::And([f0, f1]) = s.obj(id) {
                let (r0, r1) = (s.real_rec(f0), s.real_rec(f1));
                // the gate that replaces the reader is in the region of the reader
                let prov = if s.aux().faults.buffer_gate_in_tag0 {
                    Prov::default()
                } else {
                    s.prov(id)
                };
                let result = s.and_prov(r0, r1, prov);
                s.aig_replace(id, result, update_level);
            }
        }
    }
}

/// The copy of the cone of `root`: an AND (or a buffer) as ABC, an XOR row of a session (an
/// `Obj::Input` that reads its operands) made again over the images of its operands, in the tag
/// and with the origin of the old node.
///
/// # Panics
/// When a node of the cone has no image and is no gate: a floating or dead node in a cone.
fn dup_cone<S: Storage>(s: &mut S, image: &mut [Option<LocalLit>], root: u32) {
    let mut stack = vec![(root, false)];
    while let Some((n, done)) = stack.pop() {
        if image[n as usize].is_some() {
            continue;
        }
        let (kind, fanins): (Kind, Vec<LocalLit>) = match (s.obj(n), s.gate_of(n)) {
            (Obj::And(f), _) => (Kind::And, f.to_vec()),
            (Obj::Buf(l), _) => (Kind::And, vec![l]),
            (_, Some(g)) if g.kind == Kind::Xor => (Kind::Xor, g.fanins.to_vec()),
            _ => panic!("node {n} of a cone has no image and is no gate"),
        };
        if !done {
            stack.push((n, true));
            for f in fanins.iter().rev() {
                stack.push((f.node(), false));
            }
            continue;
        }
        let at = |l: LocalLit| {
            let Some(i) = image[l.node() as usize] else {
                panic!("node {} has no image", l.node());
            };
            i.not_if(l.is_compl())
        };
        let prov = s.prov(n);
        let made = match (kind, &fanins[..]) {
            (Kind::And, &[a, b]) => s.and_prov(at(a), at(b), prov),
            (Kind::Xor, &[a, b]) => s.xor_prov(at(a), at(b), prov),
            (_, &[a]) => at(a),
            _ => panic!("node {n} has no operands"),
        };
        image[n as usize] = Some(made);
    }
}

/// Whether the walks of the maximum fanout-free cone of a root in region `tag` stop at `n`
/// whatever its references: a node of another region is not in the cone, and a node a role
/// holds is not freed with it. ([`crate::window::MffcScratch`] stops only at a pinned node: its cuts
/// never leave the region.)
pub(super) fn mffc_stops<S: Storage + ?Sized>(s: &S, n: u32, tag: u32) -> bool {
    let f = s.aux().faults;
    (!f.mffc_through_pins && is_pinned(s, n))
        || (!f.mffc_across_tags && s.tag(n) != tag)
        || (!f.frozen_mffc_label_through && s.frozen(n))
}

#[cfg(any(test, feature = "testing"))]
/// `Aig_NodeDeref_rec`: removes the references of the cone of `id` down to the nodes that keep
/// one (nodes at or below `level_min` are kept when it is not 0); the nodes it passes.
fn deref_rec<S: Storage + ?Sized>(s: &mut S, id: u32, level_min: u32, tag: u32) -> u32 {
    let fanins: Vec<LocalLit> = match s.obj(id) {
        Obj::And(f) => f.to_vec(),
        Obj::Buf(l) => vec![l],
        _ => return 0,
    };
    let mut count = 0;
    for fin in &fanins {
        let n = fin.node();
        s.aux_mut().delta[n as usize] -= 1;
        if s.refs(n) == 0 && (level_min == 0 || s.level(n) > level_min) && !mffc_stops(s, n, tag) {
            count += deref_rec(s, n, level_min, tag);
        }
    }
    if fanins.len() == 1 { count } else { count + 1 }
}

#[cfg(any(test, feature = "testing"))]
/// `Aig_NodeRef_rec` (and `Aig_NodeRefLabel_rec` when `label`): puts the references back; the
/// nodes of the cone get the current traversal id.
fn ref_rec<S: Storage + ?Sized>(s: &mut S, id: u32, level_min: u32, label: bool, tag: u32) -> u32 {
    let fanins: Vec<LocalLit> = match s.obj(id) {
        Obj::And(f) => f.to_vec(),
        Obj::Buf(l) => vec![l],
        _ => return 0,
    };
    if label {
        let t = s.aux().trav_id;
        s.aux_mut().trav[id as usize] = t;
    }
    let mut count = 0;
    for fin in &fanins {
        let n = fin.node();
        let was_free = s.refs(n) == 0;
        s.aux_mut().delta[n as usize] += 1;
        if was_free && (level_min == 0 || s.level(n) > level_min) && !mffc_stops(s, n, tag) {
            count += ref_rec(s, n, level_min, label, tag);
        }
    }
    if fanins.len() == 1 { count } else { count + 1 }
}

#[cfg(any(test, feature = "testing"))]
fn supp_rec<S: Storage + ?Sized>(
    s: &mut S,
    id: u32,
    level_min: u32,
    tag: u32,
    supp: &mut Vec<u32>,
    topmost: bool,
) {
    if s.is_trav_current(id) {
        return;
    }
    let t = s.aux().trav_id;
    s.aux_mut().trav[id as usize] = t;
    let f = s.and_fanins(id);
    if !topmost
        && (f.is_none() || s.refs(id) > 0 || s.level(id) <= level_min || mffc_stops(s, id, tag))
    {
        supp.push(id);
        return;
    }
    if let Some(f) = f {
        supp_rec(s, f[0].node(), level_min, tag, supp, false);
        supp_rec(s, f[1].node(), level_min, tag, supp, false);
    }
}
