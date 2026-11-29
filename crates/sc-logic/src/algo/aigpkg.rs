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

use super::Edit;
use crate::network::LocalLit;
use crate::storage::{Obj, Storage};

/// The operations of the Aig package of ABC over a [`Storage`].
pub trait AigPackage: Edit {
    /// The level of a node from its fanins (`Aig_ObjLevelNew`): the node is above the higher
    /// fanin, a buffer is at the level of its driver.
    #[doc(hidden)]
    fn level_new(&self, id: u32) -> u32 {
        match self.obj(id) {
            Obj::And(f) => {
                1 + self.aux().level[f[0].node() as usize]
                    .max(self.aux().level[f[1].node() as usize])
            }
            Obj::Buf(l) => self.aux().level[l.node() as usize],
            _ => self.aux().level[id as usize],
        }
    }

    /// `Aig_ObjReal_rec`: the literal behind the buffers.
    #[must_use]
    fn real_rec(&self, l: LocalLit) -> LocalLit {
        match self.obj(l.node()) {
            Obj::Buf(d) => self.real_rec(d).not_if(l.is_compl()),
            _ => l,
        }
    }

    /// `Aig_ObjConnect` of a node (two fanins) or a buffer (one).
    #[doc(hidden)]
    fn aig_connect(&mut self, id: u32, f0: LocalLit, f1: Option<LocalLit>) {
        self.fanout_push(f0.node(), id);
        if let Some(f1) = f1 {
            self.fanout_push(f1.node(), id);
            self.set_obj(id, Obj::And([f0, f1]));
            self.aux_mut().level[id as usize] = self.level_new(id);
            self.aux_mut().phase[id as usize] = self.phase_real(f0) & self.phase_real(f1);
            self.table_insert(f0, f1, id);
        } else {
            self.set_obj(id, Obj::Buf(f0));
            self.aux_mut().level[id as usize] = self.level_new(id);
            self.aux_mut().phase[id as usize] = self.phase_real(f0);
        }
    }

    /// `Aig_ObjDisconnect`: the object leaves the fanout lists of its fanins and the hash table
    /// and waits as [`Obj::Float`].
    #[doc(hidden)]
    fn aig_disconnect(&mut self, id: u32) {
        match self.obj(id) {
            Obj::And(f) => {
                for fin in f {
                    self.fanout_remove(fin.node(), id);
                }
                self.table_delete(id);
                self.set_obj(id, Obj::Float { buf: false });
            }
            Obj::Buf(l) => {
                self.fanout_remove(l.node(), id);
                self.set_obj(id, Obj::Float { buf: true });
            }
            _ => {}
        }
    }

    /// `Aig_ObjDelete`: frees a disconnected object without references.
    #[doc(hidden)]
    fn aig_delete_obj(&mut self, id: u32) {
        if matches!(self.obj(id), Obj::Float { buf: true })
            && let Some(p) = self.aux().bufs.iter().position(|&b| b == id)
        {
            self.aux_mut().bufs.remove(p);
        }
        self.set_obj(id, Obj::Dead);
    }

    /// `Aig_ObjDelete_rec`: disconnects the node and deletes the fanins that lose their last
    /// reference with it; the node itself only when `free_top`.
    fn aig_delete_rec(&mut self, id: u32, free_top: bool) {
        let fanins: Vec<LocalLit> = match self.obj(id) {
            Obj::And(f) => f.to_vec(),
            Obj::Buf(l) => vec![l],
            _ => return,
        };
        self.aig_disconnect(id);
        if free_top {
            self.aig_delete_obj(id);
        }
        for fin in fanins {
            let n = fin.node();
            if self.is_live(n) && self.refs(n) == 0 {
                self.aig_delete_rec(n, true);
            }
        }
    }

    /// `Aig_ManCleanup`: deletes the nodes without references with their cones; the number of
    /// nodes removed.
    fn aig_cleanup(&mut self) -> u32 {
        let before = self.num_ands();
        let roots: Vec<u32> = (0..self.num_ids())
            .filter(|&id| self.is_and(id) && self.refs(id) == 0)
            .collect();
        for id in roots {
            self.aig_delete_rec(id, true);
        }
        before - self.num_ands()
    }

    /// `Aig_ObjPatchFanin0`: an output takes another driver; the old driver is deleted when it
    /// has no reference left.
    #[doc(hidden)]
    fn aig_patch_output(&mut self, id: u32, driver: LocalLit) {
        let Obj::Output(old) = self.obj(id) else {
            return;
        };
        self.fanout_remove(old.node(), id);
        self.set_obj(id, Obj::Output(driver));
        self.aux_mut().level[id as usize] = self.aux().level[driver.node() as usize];
        self.aux_mut().phase[id as usize] = self.phase_real(driver);
        self.fanout_push(driver.node(), id);
        let o = old.node();
        if self.is_live(o) && !self.is_ci_or_const(o) && self.refs(o) == 0 {
            self.aig_delete_rec(o, true);
        }
    }

    /// `Aig_ObjReplace`: the node `old` is replaced by `new` (a literal of a node that is not a
    /// buffer or an output). The cone of `old` that nothing else uses is deleted; `old` keeps its
    /// id and fanouts and takes the fanins of `new`, which is deleted, or, if `new` is
    /// complemented, in use or not a node, becomes a buffer of `new` and the buffers are pushed
    /// through the fanouts.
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
        self.aig_delete_rec(old, false);
        self.aux_mut().delta[nr as usize] -= 1;
        let make_buf = new.is_compl() || self.refs(nr) > 0 || !self.is_and(nr);
        if make_buf {
            self.aig_connect(old, new, None);
            self.aux_mut().bufs.push(old);
            self.aig_propagate_buffers(update_level);
            return;
        }
        let Obj::And([f0, f1]) = self.obj(nr) else {
            return;
        };
        let level_old = self.aux().level[old as usize];
        self.aig_disconnect(nr);
        self.aig_connect(old, f0, Some(f1));
        self.aig_delete_obj(nr);
        self.aux_mut().level[old as usize] = level_old;
        self.aig_update_level(old);
        if update_level {
            self.aux_mut().rlevel[old as usize] = 0;
            self.aig_update_reverse_level(old);
        }
    }

    /// `Aig_ManPropagateBuffers`: replaces each node that has a buffer as fanin by a node on the
    /// drivers of the buffers, until no buffer is left.
    #[doc(hidden)]
    fn aig_propagate_buffers(&mut self, update_level: bool) {
        while let Some(&last) = self.aux().bufs.last() {
            let mut at = last;
            while self.is_buf(at) {
                match self.fanouts(at).first() {
                    Some(&f) => at = f,
                    None => break,
                }
            }
            if self.is_buf(at) {
                // a buffer nothing reads: remove it with its cone
                self.aig_delete_rec(at, true);
                continue;
            }
            self.aig_fix_buffer_fanins(at, update_level);
        }
    }

    /// `Aig_NodeFixBufferFanins`.
    #[doc(hidden)]
    fn aig_fix_buffer_fanins(&mut self, id: u32, update_level: bool) {
        match self.obj(id) {
            Obj::Output(d) => {
                let real = self.real_rec(d);
                self.aig_patch_output(id, real);
            }
            Obj::And([f0, f1]) => {
                let (r0, r1) = (self.real_rec(f0), self.real_rec(f1));
                let result = self.and(r0, r1);
                self.aig_replace(id, result, update_level);
            }
            _ => {}
        }
    }

    /// `Aig_ManUpdateLevel`: the levels of the fanout cone of `id` after its fanins changed,
    /// visited by increasing old level.
    fn aig_update_level(&mut self, id: u32) {
        let old = self.aux().level[id as usize];
        if old == self.level_new(id) {
            return;
        }
        let mut by_level: Vec<Vec<u32>> = Vec::new();
        super::push_at(&mut by_level, old, id);
        self.aux_mut().mark_a[id as usize] = true;
        let mut lev = old as usize;
        while lev < by_level.len() {
            let mut k = 0;
            while k < by_level[lev].len() {
                let t = by_level[lev][k];
                k += 1;
                self.aux_mut().mark_a[t as usize] = false;
                self.aux_mut().level[t as usize] = self.level_new(t);
                if self.aux().level[t as usize] as usize == lev {
                    continue;
                }
                let fos: Vec<u32> = self.fanouts(t).to_vec();
                for fo in fos {
                    if self.is_and(fo) && !self.aux().mark_a[fo as usize] {
                        super::push_at(&mut by_level, self.aux().level[fo as usize], fo);
                        self.aux_mut().mark_a[fo as usize] = true;
                    }
                }
            }
            lev += 1;
        }
    }

    /// `Aig_ObjReverseLevelNew`: one above the highest reverse level of the fanouts.
    #[doc(hidden)]
    fn rlevel_new(&self, id: u32) -> u32 {
        1 + self
            .fanouts(id)
            .iter()
            .map(|&f| self.aux().rlevel[f as usize])
            .max()
            .unwrap_or(0)
    }

    /// `Aig_ManUpdateReverseLevel`: the reverse levels of the fanin cone of `id`.
    fn aig_update_reverse_level(&mut self, id: u32) {
        let old = self.aux().rlevel[id as usize];
        if old == self.rlevel_new(id) {
            return;
        }
        let mut by_level: Vec<Vec<u32>> = Vec::new();
        super::push_at(&mut by_level, old, id);
        self.aux_mut().mark_a[id as usize] = true;
        let mut lev = old as usize;
        while lev < by_level.len() {
            let mut k = 0;
            while k < by_level[lev].len() {
                let t = by_level[lev][k];
                k += 1;
                self.aux_mut().mark_a[t as usize] = false;
                let new = self.rlevel_new(t);
                if new as usize == lev {
                    continue;
                }
                self.aux_mut().rlevel[t as usize] = new;
                let req = if new as usize > lev {
                    new
                } else {
                    u32::try_from(lev).unwrap_or(u32::MAX) + 1
                };
                let Some(f) = self.fanins(t) else {
                    continue;
                };
                for fin in f {
                    let n = fin.node();
                    if self.is_and(n) && !self.aux().mark_a[n as usize] {
                        let lf = self.aux().rlevel[n as usize];
                        if lf <= req {
                            super::push_at(&mut by_level, lf, n);
                            self.aux_mut().mark_a[n as usize] = true;
                        }
                    }
                }
            }
            lev += 1;
        }
    }

    /// `Aig_ManDupDfs`: a copy in the order of a walk from the outputs, the first fanin first;
    /// each output follows the nodes of its cone. Nodes without a path to an output are gone.
    #[must_use]
    fn aig_dup_dfs(&self) -> Self {
        let mut new = Self::empty(self.inputs());
        for i in 0..=self.inputs() {
            new.aux_mut().level[i as usize] = self.aux().level[i as usize];
        }
        let mut map: Vec<Option<LocalLit>> = vec![None; self.num_ids() as usize];
        map[0] = Some(LocalLit::FALSE);
        for i in 0..self.inputs() {
            map[(1 + i) as usize] = Some(new.input(i));
        }
        for k in 0..self.num_outputs() {
            let d = self.output(k);
            self.dup_cone(&mut new, &mut map, d.node());
            let c = map[d.node() as usize]
                .unwrap_or(LocalLit::FALSE)
                .not_if(d.is_compl());
            new.push_output(c);
        }
        new.aig_cleanup();
        new
    }

    #[doc(hidden)]
    fn dup_cone(&self, new: &mut Self, map: &mut [Option<LocalLit>], root: u32) {
        let mut stack = vec![(root, false)];
        while let Some((n, done)) = stack.pop() {
            if map[n as usize].is_some() {
                continue;
            }
            let fanins: Vec<LocalLit> = match self.obj(n) {
                Obj::And(f) => f.to_vec(),
                Obj::Buf(l) => vec![l],
                _ => continue,
            };
            if !done {
                stack.push((n, true));
                for f in fanins.iter().rev() {
                    stack.push((f.node(), false));
                }
                continue;
            }
            let at = |l: LocalLit| {
                map[l.node() as usize]
                    .unwrap_or(LocalLit::FALSE)
                    .not_if(l.is_compl())
            };
            let made = match fanins[..] {
                [a, b] => new.and(at(a), at(b)),
                [a] => at(a),
                _ => continue,
            };
            map[n as usize] = Some(made);
        }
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

    /// `Aig_NodeDeref_rec`: removes the references of the cone of `id` down to the nodes that
    /// keep one (nodes at or below `level_min` are kept when it is not 0); the nodes it passes.
    #[doc(hidden)]
    fn aig_deref_rec(&mut self, id: u32, level_min: u32) -> u32 {
        let fanins: Vec<LocalLit> = match self.obj(id) {
            Obj::And(f) => f.to_vec(),
            Obj::Buf(l) => vec![l],
            _ => return 0,
        };
        let mut count = 0;
        for fin in &fanins {
            let n = fin.node();
            self.aux_mut().delta[n as usize] -= 1;
            if self.refs(n) == 0 && (level_min == 0 || self.aux().level[n as usize] > level_min) {
                count += self.aig_deref_rec(n, level_min);
            }
        }
        if fanins.len() == 1 { count } else { count + 1 }
    }

    /// `Aig_NodeRef_rec` (and `Aig_NodeRefLabel_rec` when `label`): puts the references back;
    /// the nodes of the cone get the current traversal id.
    #[doc(hidden)]
    fn aig_ref_rec(&mut self, id: u32, level_min: u32, label: bool) -> u32 {
        let fanins: Vec<LocalLit> = match self.obj(id) {
            Obj::And(f) => f.to_vec(),
            Obj::Buf(l) => vec![l],
            _ => return 0,
        };
        if label {
            let t = self.aux().trav_id;
            self.aux_mut().trav[id as usize] = t;
        }
        let mut count = 0;
        for fin in &fanins {
            let n = fin.node();
            let was_free = self.refs(n) == 0;
            self.aux_mut().delta[n as usize] += 1;
            if was_free && (level_min == 0 || self.aux().level[n as usize] > level_min) {
                count += self.aig_ref_rec(n, level_min, label);
            }
        }
        if fanins.len() == 1 { count } else { count + 1 }
    }

    /// `Aig_NodeMffcLabel` and `Aig_NodeMffcLabelCut`: labels the maximum fanout-free cone of
    /// `root` above `leaves` (their references are raised by one meanwhile) with a new traversal
    /// id, as [`Storage::is_trav_current`] reads it, and returns its size. Inputs are not labelled.
    fn aig_mffc_label(&mut self, root: u32, leaves: &[u32]) -> u32 {
        self.next_trav();
        for &l in leaves {
            self.aux_mut().delta[l as usize] += 1;
        }
        let c1 = self.aig_deref_rec(root, 0);
        let c2 = self.aig_ref_rec(root, 0, true);
        for &l in leaves {
            self.aux_mut().delta[l as usize] -= 1;
        }
        debug_assert_eq!(c1, c2);
        c1
    }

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
        let c1 = self.aig_deref_rec(root, level_min);
        self.supp_rec(root, level_min, &mut supp, true);
        let c2 = self.aig_ref_rec(root, level_min, false);
        debug_assert_eq!(c1, c2);
        (c1, supp)
    }

    #[doc(hidden)]
    fn supp_rec(&mut self, id: u32, level_min: u32, supp: &mut Vec<u32>, topmost: bool) {
        if self.is_trav_current(id) {
            return;
        }
        let t = self.aux().trav_id;
        self.aux_mut().trav[id as usize] = t;
        let f = self.fanins(id);
        if !topmost
            && (f.is_none() || self.refs(id) > 0 || self.aux().level[id as usize] <= level_min)
        {
            supp.push(id);
            return;
        }
        if let Some(f) = f {
            self.supp_rec(f[0].node(), level_min, supp, false);
            self.supp_rec(f[1].node(), level_min, supp, false);
        }
    }
}

impl<S: Storage> AigPackage for S {}
