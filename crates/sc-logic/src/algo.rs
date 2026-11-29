//! The algorithms of the node rewriting passes, written once over [`Storage`]: hashed creation,
//! the `Abc_AigReplace` cascade, `Abc_AigDeleteNode`, levels and reverse levels, required levels,
//! traversal ids, the maximum fanout-free cone and `Abc_NtkReassignIds`.
//!
//! Source: ABC `src/base/abc/abcAig.c` (`Abc_AigAnd`, `Abc_AigAndLookup`, `Abc_AigAndCreate`,
//! `Abc_AigAndCreateFrom`, `Abc_AigReplace`, `Abc_AigReplace_int`, `Abc_AigDeleteNode`,
//! `Abc_AigUpdateLevel_int`, `Abc_AigUpdateLevelR_int`, the level structures), `abcRefs.c`
//! (`Abc_NodeMffcLabelAig`, `Abc_NodeRefDeref`), `abcFanio.c` (fanin and fanout lists) and
//! `abci/abcTiming.c` (`Abc_NtkStartReverseLevels`, `Abc_ObjRequiredLevel`), `YosysHQ/abc` at
//! `6c5104934c90eb3cdef9ea063318f7588908a185`.
//!
//! A second set of operations, in [`aigpkg`], has the semantics of the Aig package of ABC
//! (`src/aig/aig`) for the port of `&dc2`. It works on the same objects, with buffers, outputs
//! made between the nodes and the phase of each object.
//!
//! The objects have ids in creation order and an id is never reused, as in ABC: the constant is
//! id 0, then the inputs, then the outputs, then the AND nodes. A literal is `id << 1 | compl`
//! and the constant object is the constant 0, as in the Bit IR and the `Xag`: `LocalLit::FALSE` is
//! the constant and `LocalLit::TRUE` is the constant 1 (ABC's constant object is the constant 1,
//! its regular edge; here that edge is the complemented one). A node has its fanins in id order.
//! The fanout lists keep the order of insertion (a removal keeps the order of the rest) and hold
//! the outputs too, so the number of fanouts is the number of references. The behaviours that a
//! port has to reproduce are kept: a lookup that finds nothing for a node without fanouts, the
//! order in which `replace` visits fanouts, nodes that change their fanins in place and keep
//! their id, and levels that are updated by the same worklists.

pub mod aigpkg;

use crate::network::LocalLit;
use crate::storage::{Obj, Storage};

pub(crate) fn sorted(a: LocalLit, b: LocalLit) -> (LocalLit, LocalLit) {
    if a.node() > b.node() { (b, a) } else { (a, b) }
}

pub(crate) fn push_level(v: &mut Vec<Vec<Option<u32>>>, at: u32, id: u32) {
    let at = at as usize;
    if v.len() <= at {
        v.resize(at + 1, Vec::new());
    }
    v[at].push(Some(id));
}

fn remove_level(v: &mut [Vec<Option<u32>>], at: u32, id: u32) {
    if let Some(e) = v
        .get_mut(at as usize)
        .and_then(|l| l.iter_mut().find(|e| **e == Some(id)))
    {
        *e = None;
    }
}

/// Hashed creation, levels, outputs and renumbering over a [`Storage`]. The methods marked
/// hidden are the steps of the others.
pub trait AigOps: Storage {
    /// Makes an object with its per-node state at `level`; its id.
    #[doc(hidden)]
    fn alloc(&mut self, o: Obj, level: u32) -> u32 {
        self.aux_mut().push(level);
        self.push_obj(o)
    }

    /// Sets the level of an input (`pObj->Level` of a copied input).
    fn set_level(&mut self, id: u32, level: u32) {
        self.aux_mut().level[id as usize] = level;
    }

    /// Adds an output without a driver; drive it with [`AigOps::set_output`]. Outputs come
    /// before the AND nodes, as in ABC (the outputs of a network are made with the inputs).
    ///
    /// # Panics
    /// When an AND node exists already.
    fn add_output(&mut self) {
        assert!(
            // Only the constant, the inputs and the outputs exist while no AND node does.
            self.num_ids() as usize == 1 + self.inputs() as usize + self.output_ids().len(),
            "outputs come before the nodes"
        );
        let id = self.alloc(Obj::Output(LocalLit::FALSE), 0);
        self.output_push(id);
    }

    /// Sets the driver of output `k` after its node exists (the strash of ABC makes the
    /// outputs first and drives them at the end).
    fn set_output(&mut self, k: u32, driver: LocalLit) {
        let id = self.output_ids()[k as usize];
        self.set_obj(id, Obj::Output(driver));
        self.fanout_push(driver.node(), id);
        let p = self.phase_real(driver);
        self.aux_mut().phase[id as usize] = p;
    }

    /// `Aig_ObjCreateCo`: an output driven by `driver`, made after the objects that exist now.
    fn push_output(&mut self, driver: LocalLit) -> u32 {
        let level = self.level(driver.node());
        let id = self.alloc(Obj::Output(driver), level);
        self.output_push(id);
        self.fanout_push(driver.node(), id);
        let p = self.phase_real(driver);
        self.aux_mut().phase[id as usize] = p;
        id
    }

    /// `Abc_AigAndLookup`: the node of `a & b` if it exists, with the trivial cases first.
    /// Nothing is found when a fanin has no fanouts.
    fn and_lookup(&self, a: LocalLit, b: LocalLit) -> Option<LocalLit> {
        if a == b {
            return Some(a);
        }
        if a == b.not() {
            return Some(LocalLit::FALSE);
        }
        if a.node() == 0 {
            return Some(if a == LocalLit::TRUE {
                b
            } else {
                LocalLit::FALSE
            });
        }
        if b.node() == 0 {
            return Some(if b == LocalLit::TRUE {
                a
            } else {
                LocalLit::FALSE
            });
        }
        if self.num_fanouts(a.node()) == 0 || self.num_fanouts(b.node()) == 0 {
            return None;
        }
        let (p0, p1) = sorted(a, b);
        self.table_get(p0, p1).map(|id| LocalLit::new(id, false))
    }

    /// `Abc_AigAnd`: lookup, else create.
    fn and(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        if let Some(l) = self.and_lookup(a, b) {
            return l;
        }
        let (p0, p1) = sorted(a, b);
        let level = 1 + self.level(p0.node()).max(self.level(p1.node()));
        let id = self.alloc(Obj::And([p0, p1]), level);
        self.fanout_push(p0.node(), id);
        self.fanout_push(p1.node(), id);
        self.table_insert(p0, p1, id);
        let p = self.phase_real(p0) & self.phase_real(p1);
        self.aux_mut().phase[id as usize] = p;
        LocalLit::new(id, false)
    }

    /// The nodes of the cone in DFS order from the outputs: fanin 0 first, each node once
    /// (`Abc_NtkDfs`).
    fn dfs(&self) -> Vec<u32> {
        let mut seen = vec![false; self.num_ids() as usize];
        let mut out = Vec::new();
        for k in 0..self.num_outputs() {
            let root = self.output(k).node();
            let mut stack = vec![(root, false)];
            while let Some((n, done)) = stack.pop() {
                if let Some(f) = self.fanins(n) {
                    if done {
                        out.push(n);
                        continue;
                    }
                    if seen[n as usize] {
                        continue;
                    }
                    seen[n as usize] = true;
                    stack.push((n, true));
                    stack.push((f[1].node(), false));
                    stack.push((f[0].node(), false));
                }
            }
        }
        out
    }

    /// `Abc_NtkLevel`: the levels from the inputs, and the largest level at an output.
    fn compute_levels(&mut self) -> u32 {
        for n in self.dfs() {
            if let Some(f) = self.fanins(n) {
                let l = 1 + self.level(f[0].node()).max(self.level(f[1].node()));
                self.aux_mut().level[n as usize] = l;
            }
        }
        (0..self.num_outputs())
            .map(|k| self.level(self.output(k).node()))
            .max()
            .unwrap_or(0)
    }

    /// `Abc_NtkStartReverseLevels` with no allowed increase: the reverse levels of all nodes
    /// and the fixed largest level.
    fn start_reverse_levels(&mut self) {
        let max = self.compute_levels();
        let aux = self.aux_mut();
        aux.level_max = max;
        aux.reverse = true;
        aux.rlevel.fill(0);
        // ids are topological at the start: the reverse order visits fanouts first
        for id in (0..self.num_ids()).rev() {
            if self.is_and(id) {
                let r = self
                    .fanouts(id)
                    .iter()
                    .map(|&f| self.aux().rlevel[f as usize])
                    .max()
                    .unwrap_or(0);
                self.aux_mut().rlevel[id as usize] = r + 1;
            }
        }
        let aux = self.aux_mut();
        aux.levels_a.clear();
        aux.levels_b.clear();
    }

    /// `Aig_ManStopReverseLevels`.
    fn stop_reverse_levels(&mut self) {
        let aux = self.aux_mut();
        aux.reverse = false;
        aux.level_max = 0;
    }

    /// `Abc_ObjRequiredLevel`.
    fn required_level(&self, id: u32) -> i64 {
        i64::from(self.aux().level_max) + 1 - i64::from(self.aux().rlevel[id as usize])
    }

    /// The nodes that `replace` and `delete_node` took out of the hash table since the last
    /// call, in order. A node pass that keeps cuts forgets the cuts of these nodes, as ABC does
    /// in `Abc_AigAndDelete`.
    fn take_unhashed(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.aux_mut().unhashed)
    }

    /// Starts a new traversal id (`Abc_NtkIncrementTravId`).
    fn next_trav(&mut self) {
        self.aux_mut().trav_id += 1;
    }

    /// Takes `id` out of the hash table.
    #[doc(hidden)]
    fn table_delete(&mut self, id: u32) {
        if let Obj::And(f) = self.obj(id) {
            self.table_remove(f[0], f[1]);
        }
    }

    /// `Abc_NtkReassignIds`: the constant, the inputs, the outputs, then the nodes the outputs
    /// read in depth-first order get ids in that order. The fanins of a node are swapped when
    /// the new ids are not in order (`Abc_AigRehash`), the lists of fanouts keep their order, and
    /// the table is built again. Nodes no output reads are dropped.
    #[must_use]
    fn reassign_ids(&self) -> Self {
        let mut a = Self::empty(self.inputs());
        let mut map = vec![u32::MAX; self.num_ids() as usize];
        for id in 0..=self.inputs() {
            map[id as usize] = id;
        }
        for &o in self.output_ids() {
            let id = a.alloc(Obj::Output(LocalLit::FALSE), 0);
            a.output_push(id);
            map[o as usize] = id;
        }
        let conv = |map: &[u32], l: LocalLit| LocalLit::new(map[l.node() as usize], l.is_compl());
        for n in self.dfs() {
            let Obj::And(f) = self.obj(n) else { continue };
            // `Abc_AigRehash`: the fanins are swapped when the new ids are not in order
            let (p0, p1) = sorted(conv(&map, f[0]), conv(&map, f[1]));
            let id = a.alloc(Obj::And([p0, p1]), self.level(n));
            map[n as usize] = id;
        }
        for (old, &new) in (0u32..).zip(map.iter()) {
            if new == u32::MAX {
                continue;
            }
            if let Obj::Output(d) = self.obj(old) {
                a.set_obj(new, Obj::Output(conv(&map, d)));
            }
            for &x in self.fanouts(old) {
                if map[x as usize] != u32::MAX {
                    a.fanout_push(new, map[x as usize]);
                }
            }
            let (src, dst) = (self.aux(), a.aux_mut());
            dst.level[new as usize] = src.level[old as usize];
            dst.rlevel[new as usize] = src.rlevel[old as usize];
            dst.phase[new as usize] = src.phase[old as usize];
        }
        for id in 0..a.num_ids() {
            if let Obj::And(f) = a.obj(id) {
                a.table_insert(f[0], f[1], id);
            }
        }
        a.aux_mut().level_max = self.aux().level_max;
        a
    }
}

impl<S: Storage> AigOps for S {}

/// `Abc_AigReplace`, `Abc_AigDeleteNode` and the MFFC.
pub trait Edit: AigOps {
    /// `Abc_AigReplace`: the node `old` (a regular node with fanouts) is replaced by `new`
    /// everywhere; the outputs that read `old` read `new`, nodes that become equal to existing
    /// nodes are replaced in turn and the nodes without fanouts are deleted with their cones.
    fn replace(&mut self, old: u32, new: LocalLit, update_level: bool) {
        let aux = self.aux_mut();
        aux.stack_old.push(old);
        aux.stack_new.push(new);
        while let Some(o) = self.aux_mut().stack_old.pop() {
            let n = self.aux_mut().stack_new.pop().unwrap_or(LocalLit::FALSE);
            if self.num_fanouts(o) == 0 {
                continue;
            }
            self.replace_int(o, n, update_level);
        }
        if update_level {
            self.update_level_int();
            if self.aux().reverse {
                self.update_level_r_int();
            }
        }
    }

    #[doc(hidden)]
    fn replace_int(&mut self, old: u32, new: LocalLit, update_level: bool) {
        let fanouts: Vec<u32> = self.fanouts(old).to_vec();
        for fo in fanouts {
            if let Obj::Output(d) = self.obj(fo) {
                let f1 = new.node();
                let reverse = self.aux().reverse;
                let aux = self.aux_mut();
                if aux.mark_b[f1 as usize] {
                    aux.mark_b[f1 as usize] = false;
                    remove_level(&mut aux.levels_b, aux.rlevel[f1 as usize], f1);
                }
                if update_level && reverse {
                    aux.rlevel[f1 as usize] = aux.rlevel[old as usize];
                    if !self.is_ci_or_const(f1) {
                        let aux = self.aux_mut();
                        aux.mark_b[f1 as usize] = true;
                        push_level(&mut aux.levels_b, aux.rlevel[f1 as usize], f1);
                    }
                }
                // patch the driver: the new node takes the place, the edge phase is kept
                let nd = new.not_if(d.is_compl());
                self.set_obj(fo, Obj::Output(nd));
                self.fanout_remove(old, fo);
                self.fanout_push(f1, fo);
                continue;
            }
            let Obj::And(f) = self.obj(fo) else {
                continue;
            };
            let i = usize::from(f[1].node() == old);
            let fanin1 = new.not_if(f[i].is_compl());
            let fanin2 = f[i ^ 1];
            if let Some(found) = self.and_lookup(fanin1, fanin2) {
                let aux = self.aux_mut();
                aux.stack_old.push(fo);
                aux.stack_new.push(found);
                continue;
            }
            // change the node in place
            let aux = self.aux_mut();
            if aux.mark_a[fo as usize] {
                aux.mark_a[fo as usize] = false;
                remove_level(&mut aux.levels_a, aux.level[fo as usize], fo);
            }
            if aux.mark_b[fo as usize] {
                aux.mark_b[fo as usize] = false;
                remove_level(&mut aux.levels_b, aux.rlevel[fo as usize], fo);
            }
            self.table_delete(fo);
            self.aux_mut().unhashed.push(fo);
            for fin in f {
                self.fanout_remove(fin.node(), fo);
            }
            let (p0, p1) = sorted(fanin1, fanin2);
            self.set_obj(fo, Obj::And([p0, p1]));
            let ph = self.phase_real(p0) & self.phase_real(p1);
            self.aux_mut().phase[fo as usize] = ph;
            self.fanout_push(p0.node(), fo);
            self.fanout_push(p1.node(), fo);
            let lv = 1 + self.level(p0.node()).max(self.level(p1.node()));
            self.aux_mut().level[fo as usize] = lv;
            self.table_insert(p0, p1, fo);
            if update_level {
                let reverse = self.aux().reverse;
                let aux = self.aux_mut();
                aux.mark_a[fo as usize] = true;
                push_level(&mut aux.levels_a, aux.level[fo as usize], fo);
                if reverse {
                    aux.mark_b[fo as usize] = true;
                    push_level(&mut aux.levels_b, aux.rlevel[fo as usize], fo);
                }
            }
        }
        if self.num_fanouts(old) == 0 {
            self.delete_node(old);
        }
    }

    /// `Abc_AigDeleteNode`: removes a node without fanouts and the nodes that lose their last
    /// fanout with it, unless the node is waiting to be replaced or is the replacement of one.
    fn delete_node(&mut self, id: u32) {
        // ABC shifts the later entries down and goes on at the next index, so an entry that
        // moves into the place of a removed one is not looked at: two entries for the same node
        // in a row leave the second in the stack (`Abc_AigDeleteNode`).
        let aux = self.aux_mut();
        let mut i = 0;
        while i < aux.stack_old.len() {
            if aux.stack_old[i] == id {
                aux.stack_old.remove(i);
                aux.stack_new.remove(i);
            }
            i += 1;
        }
        if aux.stack_new.iter().any(|l| l.node() == id) {
            return;
        }
        let Obj::And(f) = self.obj(id) else {
            return;
        };
        self.table_delete(id);
        let aux = self.aux_mut();
        aux.unhashed.push(id);
        if aux.mark_a[id as usize] {
            aux.mark_a[id as usize] = false;
            remove_level(&mut aux.levels_a, aux.level[id as usize], id);
        }
        if aux.mark_b[id as usize] {
            aux.mark_b[id as usize] = false;
            remove_level(&mut aux.levels_b, aux.rlevel[id as usize], id);
        }
        for fin in f {
            self.fanout_remove(fin.node(), id);
        }
        self.set_obj(id, Obj::Dead);
        for fin in f {
            let n = fin.node();
            if self.is_and(n) && self.num_fanouts(n) == 0 {
                self.delete_node(n);
            }
        }
    }

    #[doc(hidden)]
    fn update_level_int(&mut self) {
        let mut at = 0;
        while at < self.aux().levels_a.len() {
            let row = std::mem::take(&mut self.aux_mut().levels_a[at]);
            for id in row.into_iter().flatten() {
                self.aux_mut().mark_a[id as usize] = false;
                let fos: Vec<u32> = self.fanouts(id).to_vec();
                for fo in fos {
                    let Obj::And(f) = self.obj(fo) else {
                        continue;
                    };
                    let new = 1 + self.level(f[0].node()).max(self.level(f[1].node()));
                    let aux = self.aux_mut();
                    if aux.level[fo as usize] == new {
                        continue;
                    }
                    if aux.mark_a[fo as usize] {
                        aux.mark_a[fo as usize] = false;
                        remove_level(&mut aux.levels_a, aux.level[fo as usize], fo);
                    }
                    aux.level[fo as usize] = new;
                    aux.mark_a[fo as usize] = true;
                    push_level(&mut aux.levels_a, new, fo);
                }
            }
            // entries added to this row while it was processed (a node whose level did not
            // grow above its row) are impossible: a fanout's new level is above the node's
            at += 1;
        }
        self.aux_mut().levels_a.clear();
    }

    #[doc(hidden)]
    fn update_level_r_int(&mut self) {
        let mut at = 0;
        while at < self.aux().levels_b.len() {
            let row = std::mem::take(&mut self.aux_mut().levels_b[at]);
            for id in row.into_iter().flatten() {
                self.aux_mut().mark_b[id as usize] = false;
                let Obj::And(f) = self.obj(id) else {
                    continue;
                };
                for fin in f {
                    let n = fin.node();
                    if self.is_ci_or_const(n) {
                        continue;
                    }
                    let new = 1 + self
                        .fanouts(n)
                        .iter()
                        .map(|&x| self.aux().rlevel[x as usize])
                        .max()
                        .unwrap_or(0);
                    let aux = self.aux_mut();
                    if aux.rlevel[n as usize] == new {
                        continue;
                    }
                    if aux.mark_b[n as usize] {
                        aux.mark_b[n as usize] = false;
                        remove_level(&mut aux.levels_b, aux.rlevel[n as usize], n);
                    }
                    aux.rlevel[n as usize] = new;
                    aux.mark_b[n as usize] = true;
                    push_level(&mut aux.levels_b, new, n);
                }
            }
            at += 1;
        }
        self.aux_mut().levels_b.clear();
    }

    /// `Abc_NodeMffcLabelAig` with the fanin boundary of the rewriting: labels the nodes of the
    /// maximum fanout-free cone of `root` above `boundary` with the current traversal id and
    /// returns their number. The references of the boundary nodes are raised by one while the
    /// cone is dereferenced, so it stops there.
    fn mffc_label(&mut self, root: u32, boundary: &[u32]) -> u32 {
        let mut touched: Vec<u32> = Vec::new();
        for &b in boundary {
            self.aux_mut().delta[b as usize] += 1;
            touched.push(b);
        }
        let n = self.deref_label(root, &mut touched);
        for t in touched {
            self.aux_mut().delta[t as usize] = 0;
        }
        n
    }

    #[doc(hidden)]
    fn deref_label(&mut self, id: u32, touched: &mut Vec<u32>) -> u32 {
        let t = self.aux().trav_id;
        self.aux_mut().trav[id as usize] = t;
        let Obj::And(f) = self.obj(id) else {
            return 0;
        };
        let mut count = 1;
        for fin in f {
            let n = fin.node();
            self.aux_mut().delta[n as usize] -= 1;
            touched.push(n);
            if self.refs(n) == 0 {
                count += self.deref_label(n, touched);
            }
        }
        count
    }
}

impl<S: Storage> Edit for S {}

/// Appends `id` at `at` in a worklist of ids by level.
pub(crate) fn push_at(by_level: &mut Vec<Vec<u32>>, at: u32, id: u32) {
    let at = at as usize;
    if by_level.len() <= at {
        by_level.resize(at + 1, Vec::new());
    }
    by_level[at].push(id);
}
