//! The operations of the Aig package of ABC on an [`IncAig`]: the semantics that the `dar`
//! passes of `&dc2` depend on, which differ from the network package of [`IncAig::replace`].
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
//! Restructured against the source: the object table is the one of [`IncAig`], the fanout lists
//! are vectors in the order of insertion (as the doubly linked lists of the source), the level
//! worklists are local vectors by level, and the marks are epochs. The recursions follow the
//! source; their depth is the depth of the cone they walk.

use super::{IncAig, Obj};
use crate::network::LocalLit;

impl IncAig {
    /// The references of `id`: its fanouts, outputs included, with the temporary changes of the
    /// walks over the maximum fanout-free cone.
    #[must_use]
    pub fn refs(&self, id: u32) -> i64 {
        i64::try_from(self.fanouts[id as usize].len()).unwrap_or(i64::MAX)
            + i64::from(self.delta[id as usize])
    }

    /// Sets the level of an input (`pObj->Level` of a copied input).
    pub fn set_level(&mut self, id: u32, level: u32) {
        self.level[id as usize] = level;
    }

    /// Whether `id` is a live buffer.
    #[must_use]
    pub fn is_buf(&self, id: u32) -> bool {
        matches!(self.obj(id), Obj::Buf(_))
    }

    /// The level of a node from its fanins (`Aig_ObjLevelNew`): the node is above the higher
    /// fanin, a buffer is at the level of its driver.
    fn level_new(&self, id: u32) -> u32 {
        match self.obj(id) {
            Obj::And(f) => {
                1 + self.level[f[0].node() as usize].max(self.level[f[1].node() as usize])
            }
            Obj::Buf(l) => self.level[l.node() as usize],
            _ => self.level[id as usize],
        }
    }

    /// Whether the reverse levels are kept (`vLevelR` exists).
    #[must_use]
    pub fn has_reverse_levels(&self) -> bool {
        self.reverse
    }

    /// `Aig_ManStopReverseLevels`.
    pub fn stop_reverse_levels(&mut self) {
        self.reverse = false;
        self.level_max = 0;
    }

    /// `Aig_ObjCreateCo`: an output driven by `driver`, made after the objects that exist now.
    pub fn push_output(&mut self, driver: LocalLit) -> u32 {
        let id = self.push(Obj::Output(driver), self.level[driver.node() as usize]);
        self.outputs.push(id);
        self.n_outputs += 1;
        self.add_fanin_edge(id, driver);
        self.phase[id as usize] = self.phase_real(driver);
        id
    }

    /// `Aig_ObjReal_rec`: the literal behind the buffers.
    #[must_use]
    pub fn real_rec(&self, l: LocalLit) -> LocalLit {
        match self.obj(l.node()) {
            Obj::Buf(d) => self.real_rec(d).not_if(l.is_compl()),
            _ => l,
        }
    }

    /// `Aig_ObjConnect` of a node (two fanins) or a buffer (one).
    fn aig_connect(&mut self, id: u32, f0: LocalLit, f1: Option<LocalLit>) {
        self.add_fanin_edge(id, f0);
        if let Some(f1) = f1 {
            self.add_fanin_edge(id, f1);
            self.objs[id as usize] = Obj::And([f0, f1]);
            self.level[id as usize] = self.level_new(id);
            self.phase[id as usize] = self.phase_real(f0) & self.phase_real(f1);
            self.table.insert(Self::key(f0, f1), id);
        } else {
            self.objs[id as usize] = Obj::Buf(f0);
            self.level[id as usize] = self.level_new(id);
            self.phase[id as usize] = self.phase_real(f0);
        }
    }

    /// `Aig_ObjDisconnect`: the object leaves the fanout lists of its fanins and the hash table
    /// and waits as [`Obj::Float`].
    fn aig_disconnect(&mut self, id: u32) {
        match self.obj(id) {
            Obj::And(f) => {
                for fin in f {
                    self.remove_fanout(fin.node(), id);
                }
                self.table_delete(id);
                self.objs[id as usize] = Obj::Float { buf: false };
            }
            Obj::Buf(l) => {
                self.remove_fanout(l.node(), id);
                self.objs[id as usize] = Obj::Float { buf: true };
            }
            _ => {}
        }
    }

    /// `Aig_ObjDelete`: frees a disconnected object without references.
    fn aig_delete_obj(&mut self, id: u32) {
        if matches!(self.obj(id), Obj::Float { buf: true })
            && let Some(p) = self.bufs.iter().position(|&b| b == id)
        {
            self.bufs.remove(p);
        }
        self.objs[id as usize] = Obj::Dead;
    }

    /// `Aig_ObjDelete_rec`: disconnects the node and deletes the fanins that lose their last
    /// reference with it; the node itself only when `free_top`.
    pub fn aig_delete_rec(&mut self, id: u32, free_top: bool) {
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
    pub fn aig_cleanup(&mut self) -> u32 {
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
    fn aig_patch_output(&mut self, id: u32, driver: LocalLit) {
        let Obj::Output(old) = self.obj(id) else {
            return;
        };
        self.remove_fanout(old.node(), id);
        self.objs[id as usize] = Obj::Output(driver);
        self.level[id as usize] = self.level[driver.node() as usize];
        self.phase[id as usize] = self.phase_real(driver);
        self.add_fanin_edge(id, driver);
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
    pub fn aig_replace(&mut self, old: u32, new: LocalLit, update_level: bool) {
        let nr = new.node();
        assert!(old != nr, "a node is not replaced by itself");
        if let Some(f) = self.fanins(nr) {
            assert!(
                f[0].node() != old && f[1].node() != old,
                "the new node is in the fanout of the old"
            );
        }
        self.delta[nr as usize] += 1;
        self.aig_delete_rec(old, false);
        self.delta[nr as usize] -= 1;
        let make_buf = new.is_compl() || self.refs(nr) > 0 || !self.is_and(nr);
        if make_buf {
            self.aig_connect(old, new, None);
            self.bufs.push(old);
            self.aig_propagate_buffers(update_level);
            return;
        }
        let Obj::And([f0, f1]) = self.obj(nr) else {
            return;
        };
        let level_old = self.level[old as usize];
        self.aig_disconnect(nr);
        self.aig_connect(old, f0, Some(f1));
        self.aig_delete_obj(nr);
        self.level[old as usize] = level_old;
        self.aig_update_level(old);
        if update_level {
            self.rlevel[old as usize] = 0;
            self.aig_update_reverse_level(old);
        }
    }

    /// `Aig_ManPropagateBuffers`: replaces each node that has a buffer as fanin by a node on the
    /// drivers of the buffers, until no buffer is left.
    fn aig_propagate_buffers(&mut self, update_level: bool) {
        while let Some(&last) = self.bufs.last() {
            let mut at = last;
            while self.is_buf(at) {
                match self.fanouts[at as usize].first() {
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
    pub fn aig_update_level(&mut self, id: u32) {
        let old = self.level[id as usize];
        if old == self.level_new(id) {
            return;
        }
        let mut by_level: Vec<Vec<u32>> = Vec::new();
        Self::push_at(&mut by_level, old, id);
        self.mark_a[id as usize] = true;
        let mut lev = old as usize;
        while lev < by_level.len() {
            let mut k = 0;
            while k < by_level[lev].len() {
                let t = by_level[lev][k];
                k += 1;
                self.mark_a[t as usize] = false;
                self.level[t as usize] = self.level_new(t);
                if self.level[t as usize] as usize == lev {
                    continue;
                }
                let fos: Vec<u32> = self.fanouts[t as usize].to_vec();
                for fo in fos {
                    if self.is_and(fo) && !self.mark_a[fo as usize] {
                        Self::push_at(&mut by_level, self.level[fo as usize], fo);
                        self.mark_a[fo as usize] = true;
                    }
                }
            }
            lev += 1;
        }
    }

    fn push_at(by_level: &mut Vec<Vec<u32>>, at: u32, id: u32) {
        let at = at as usize;
        if by_level.len() <= at {
            by_level.resize(at + 1, Vec::new());
        }
        by_level[at].push(id);
    }

    /// `Aig_ObjReverseLevelNew`: one above the highest reverse level of the fanouts.
    fn rlevel_new(&self, id: u32) -> u32 {
        1 + self.fanouts[id as usize]
            .iter()
            .map(|&f| self.rlevel[f as usize])
            .max()
            .unwrap_or(0)
    }

    /// `Aig_ManUpdateReverseLevel`: the reverse levels of the fanin cone of `id`.
    pub fn aig_update_reverse_level(&mut self, id: u32) {
        let old = self.rlevel[id as usize];
        if old == self.rlevel_new(id) {
            return;
        }
        let mut by_level: Vec<Vec<u32>> = Vec::new();
        Self::push_at(&mut by_level, old, id);
        self.mark_a[id as usize] = true;
        let mut lev = old as usize;
        while lev < by_level.len() {
            let mut k = 0;
            while k < by_level[lev].len() {
                let t = by_level[lev][k];
                k += 1;
                self.mark_a[t as usize] = false;
                let new = self.rlevel_new(t);
                if new as usize == lev {
                    continue;
                }
                self.rlevel[t as usize] = new;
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
                    if self.is_and(n) && !self.mark_a[n as usize] {
                        let lf = self.rlevel[n as usize];
                        if lf <= req {
                            Self::push_at(&mut by_level, lf, n);
                            self.mark_a[n as usize] = true;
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
    pub fn aig_dup_dfs(&self) -> IncAig {
        let mut new = IncAig::new(self.n_inputs);
        for i in 0..=self.n_inputs {
            new.level[i as usize] = self.level[i as usize];
        }
        let mut map: Vec<Option<LocalLit>> = vec![None; self.objs.len()];
        map[0] = Some(LocalLit::new(0, false));
        for i in 0..self.n_inputs {
            map[(1 + i) as usize] = Some(new.input(i));
        }
        for k in 0..self.n_outputs {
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

    fn dup_cone(&self, new: &mut IncAig, map: &mut [Option<LocalLit>], root: u32) {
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
    pub fn aig_dag_size(&self, id: u32) -> usize {
        let mut seen = vec![false; self.objs.len()];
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
    fn aig_deref_rec(&mut self, id: u32, level_min: u32) -> u32 {
        let fanins: Vec<LocalLit> = match self.obj(id) {
            Obj::And(f) => f.to_vec(),
            Obj::Buf(l) => vec![l],
            _ => return 0,
        };
        let mut count = 0;
        for fin in &fanins {
            let n = fin.node();
            self.delta[n as usize] -= 1;
            if self.refs(n) == 0 && (level_min == 0 || self.level[n as usize] > level_min) {
                count += self.aig_deref_rec(n, level_min);
            }
        }
        if fanins.len() == 1 { count } else { count + 1 }
    }

    /// `Aig_NodeRef_rec` (and `Aig_NodeRefLabel_rec` when `label`): puts the references back;
    /// the nodes of the cone get the current traversal id.
    fn aig_ref_rec(&mut self, id: u32, level_min: u32, label: bool) -> u32 {
        let fanins: Vec<LocalLit> = match self.obj(id) {
            Obj::And(f) => f.to_vec(),
            Obj::Buf(l) => vec![l],
            _ => return 0,
        };
        if label {
            self.trav[id as usize] = self.trav_id;
        }
        let mut count = 0;
        for fin in &fanins {
            let n = fin.node();
            let was_free = self.refs(n) == 0;
            self.delta[n as usize] += 1;
            if was_free && (level_min == 0 || self.level[n as usize] > level_min) {
                count += self.aig_ref_rec(n, level_min, label);
            }
        }
        if fanins.len() == 1 { count } else { count + 1 }
    }

    /// `Aig_NodeMffcLabel` and `Aig_NodeMffcLabelCut`: labels the maximum fanout-free cone of
    /// `root` above `leaves` (their references are raised by one meanwhile) with a new traversal
    /// id, as [`IncAig::is_trav_current`] reads it, and returns its size. Inputs are not labelled.
    pub fn aig_mffc_label(&mut self, root: u32, leaves: &[u32]) -> u32 {
        self.next_trav();
        for &l in leaves {
            self.delta[l as usize] += 1;
        }
        let c1 = self.aig_deref_rec(root, 0);
        let c2 = self.aig_ref_rec(root, 0, true);
        for &l in leaves {
            self.delta[l as usize] -= 1;
        }
        debug_assert_eq!(c1, c2);
        c1
    }

    /// `Aig_NodeMffcSupp`: the size of the cone of `root` that nothing outside uses, not looking
    /// below `level_min` (0: no limit), and its support, in the order of the walk.
    pub fn aig_mffc_supp(&mut self, root: u32, level_min: u32) -> (u32, Vec<u32>) {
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

    fn supp_rec(&mut self, id: u32, level_min: u32, supp: &mut Vec<u32>, topmost: bool) {
        if self.is_trav_current(id) {
            return;
        }
        self.trav[id as usize] = self.trav_id;
        let f = self.fanins(id);
        if !topmost && (f.is_none() || self.refs(id) > 0 || self.level[id as usize] <= level_min) {
            supp.push(id);
            return;
        }
        if let Some(f) = f {
            self.supp_rec(f[0].node(), level_min, supp, false);
            self.supp_rec(f[1].node(), level_min, supp, false);
        }
    }
}
