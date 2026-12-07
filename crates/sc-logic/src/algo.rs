//! The algorithms of the node rewriting passes, written once over [`Storage`]: hashed creation,
//! the `Abc_AigReplace` cascade, `Abc_AigDeleteNode`, levels and reverse levels, required levels,
//! traversal ids, the maximum fanout-free cone and the renumbering of `Abc_NtkReassignIds`.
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
//! The nodes have ids in creation order and an id is never reused, as in ABC. A literal is
//! `id << 1 | compl` and the constant node is the constant 0, as in the Bit IR:
//! `LocalLit::FALSE` is the constant and `LocalLit::TRUE` is the constant 1 (ABC's constant object
//! is the constant 1, its regular edge; here that edge is the complemented one). A node has its
//! fanins in id order. Outputs are slots, not ids; the fanout lists keep the order of insertion
//! (a removal keeps the order of the rest) and hold the slots too, so the number of fanouts is the
//! number of references. The behaviours that a
//! port has to reproduce are kept: a lookup that finds nothing for a node without fanouts, the
//! order in which `replace` visits fanouts, nodes that change their fanins in place and keep
//! their id, and levels that are updated by the same worklists.

pub mod aigpkg;

use crate::net::Kind;
use crate::network::{LocalLit, OutSlot, Reader};
use crate::storage::{Obj, Prov, Special, Storage, is_input_node, row_fanins};
use crate::strash::{Fold, StrashKey, fold_xor};

fn sorted(a: LocalLit, b: LocalLit) -> (LocalLit, LocalLit) {
    if a.node() > b.node() { (b, a) } else { (a, b) }
}

fn push_level(v: &mut Vec<Vec<Option<u32>>>, at: u32, id: u32) {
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

/// Appends `id` at `at` in a worklist of ids by level.
pub(crate) fn push_at(by_level: &mut Vec<Vec<u32>>, at: u32, id: u32) {
    let at = at as usize;
    if by_level.len() <= at {
        by_level.resize(at + 1, Vec::new());
    }
    by_level[at].push(id);
}

/// The key of the AND node `id` over `f`.
fn key_of<S: Storage + ?Sized>(s: &S, id: u32, f: [LocalLit; 2]) -> StrashKey {
    StrashKey::and(f[0], f[1], s.tag(id))
}

/// Records that `id` now reads `f`: an operand that is a gate with a greater id makes the ids
/// not topological ([`crate::storage::Aux::topo`]). Every edit of the operands of a node in the
/// shared algorithms calls it, so a storage cannot miss one. (A new node reads older nodes only:
/// its id is the greatest.)
pub(crate) fn note_operands<S: Storage + ?Sized>(s: &mut S, id: u32, f: [LocalLit; 2]) {
    if s.aux().topo
        && f.iter()
            .any(|l| l.node() > id && !is_input_node(s, l.node()))
    {
        s.aux_mut().topo = false;
    }
}

/// The trivial cases of `Abc_AigAndLookup` (`a & a`, `a & !a`, a constant operand): the value of
/// `a & b` when it is a literal, with no table.
fn and_trivial(a: LocalLit, b: LocalLit) -> Option<LocalLit> {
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
    None
}

/// Takes `id` out of the hash table.
///
/// Only the entry of `id` goes: a gate that is not in the table (a duplicate that a session on the
/// Bit IR found when it opened and that waits to be merged) must not take the entry of the gate
/// that holds its key.
fn table_delete<S: Storage + ?Sized>(s: &mut S, id: u32) {
    if let Obj::And(f) = s.obj(id) {
        let key = key_of(s, id, f);
        if s.hash_lookup(&key).is_some_and(|l| l.node() == id) {
            s.hash_remove(&key);
        }
    }
}

/// Hashed creation, levels, outputs and renumbering over a [`Storage`].
pub trait AigOps: Storage {
    /// Sets the level of a node (`pObj->Level` of a copied input).
    fn set_level(&mut self, id: u32, level: u32) {
        self.aux_mut().level[id as usize] = level;
    }

    /// Adds an output slot without a driver; drive it with [`AigOps::set_output`].
    fn add_output(&mut self) -> OutSlot {
        self.push_slot(LocalLit::FALSE)
    }

    /// Sets the driver of a slot that has none (the strash of ABC makes the outputs first and
    /// drives them at the end); the slot becomes a reader of the driver.
    fn set_output(&mut self, slot: OutSlot, driver: LocalLit) {
        self.set_driver(slot, driver);
        self.fanout_push(driver.node(), Reader::Out(slot));
    }

    /// `Abc_AigAndLookup` in `tag`: the node of `a & b` if it exists, with the trivial cases
    /// first. Nothing is found when a fanin has no fanouts. A frozen gate holds no entry of the table
    /// ([`crate::frozen`]), so it is never found.
    fn and_lookup_in(&self, a: LocalLit, b: LocalLit, tag: u32) -> Option<LocalLit> {
        if let Some(l) = and_trivial(a, b) {
            return Some(l);
        }
        if self.num_fanouts(a.node()) == 0 || self.num_fanouts(b.node()) == 0 {
            return None;
        }
        // a frozen gate holds no entry, so no gate is found that is frozen
        self.hash_lookup(&StrashKey::and(a, b, tag))
    }

    /// `Abc_AigAndLookup` in tag 0.
    fn and_lookup(&self, a: LocalLit, b: LocalLit) -> Option<LocalLit> {
        self.and_lookup_in(a, b, 0)
    }

    /// `Abc_AigAnd` for a gate of `prov`: lookup in its tag, else create. A gate made for a frozen
    /// node (`prov.frozen` honoured by the running command) takes the trivial folds only, is
    /// made fresh and is not put in the table, so nothing merges into it; it is frozen itself.
    fn and_prov(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit {
        let fresh = self.makes_frozen(prov);
        let found = if fresh {
            and_trivial(a, b)
        } else {
            self.and_lookup_in(a, b, prov.tag)
        };
        if let Some(l) = found {
            return l;
        }
        let (p0, p1) = sorted(a, b);
        let id = self.push_gate(Kind::And, [p0, p1], prov);
        let level = 1 + self.level(p0.node()).max(self.level(p1.node()));
        self.aux_mut().level[id as usize] = level;
        self.fanout_push(p0.node(), Reader::Gate(id));
        self.fanout_push(p1.node(), Reader::Gate(id));
        if !fresh {
            self.hash_insert(&StrashKey::and(p0, p1, prov.tag), id);
        }
        self.aux_mut().frozen.set(id, prov.frozen);
        let p = self.phase_real(p0) & self.phase_real(p1);
        self.aux_mut().phase[id as usize] = p;
        LocalLit::new(id, false)
    }

    /// Whether a gate made for `prov` is a frozen gate that the table must not hold.
    #[inline]
    fn makes_frozen(&self, prov: Prov) -> bool {
        prov.frozen & self.aux().frozen.active() != 0 && !self.aux().faults.frozen_rebuild_merge
    }

    /// `a ^ b` for a gate of `prov`, as [`AigOps::and_prov`] makes an AND: the folds of
    /// [`fold_xor`] first (a constant, equal operands), then the row of the table, else a new XOR
    /// row over the uncomplemented operands, with the parity of the complements on the literal.
    /// Only a storage that has XOR rows ([`crate::BitNet`]) takes it.
    fn xor_prov(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit {
        let (key, flip) = match fold_xor(a, b, prov.tag) {
            Fold::Lit(l) => return l,
            Fold::Gate { key, flip } => (key, flip),
        };
        let fresh = self.makes_frozen(prov);
        if !fresh && let Some(l) = self.hash_lookup(&key) {
            return l.not_if(flip);
        }
        let ops = key.fanins();
        let id = self.push_gate(Kind::Xor, ops, prov);
        let [p0, p1] = ops;
        let level = 1 + self.level(p0.node()).max(self.level(p1.node()));
        self.aux_mut().level[id as usize] = level;
        self.fanout_push(p0.node(), Reader::Gate(id));
        self.fanout_push(p1.node(), Reader::Gate(id));
        if !fresh {
            self.hash_insert(&key, id);
        }
        self.aux_mut().frozen.set(id, prov.frozen);
        let ph = self.phase_real(p0) ^ self.phase_real(p1);
        self.aux_mut().phase[id as usize] = ph;
        LocalLit::new(id, flip)
    }

    /// `a ^ b` for a gate of `prov` as three AND gates: `!(!(a & !b) & !(!a & b))`, each made as
    /// [`AigOps::and_prov`] makes it (folded, hashed in the tag of `prov`). The form of
    /// `Dec_GraphAddNodeXor` with the operands the other way round; the decomposition graph of
    /// `rewrite` has the same three nodes over graph edges, not over a storage.
    fn xor_as_ands_prov(&mut self, a: LocalLit, b: LocalLit, prov: Prov) -> LocalLit {
        let p = self.and_prov(a, b.not(), prov);
        let q = self.and_prov(a.not(), b, prov);
        self.and_prov(p.not(), q.not(), prov).not()
    }

    /// The nodes of the cone in DFS order from the outputs: fanin 0 first, each node once
    /// (`Abc_NtkDfs`).
    fn dfs(&self) -> Vec<u32> {
        let mut out = Vec::new();
        self.dfs_each(|n, _| out.push(n));
        out
    }

    /// [`AigOps::dfs`] with the gate and its fanins handed to `visit` as the node is listed, so a
    /// caller that needs the fanins reads them once and makes no list. A fanin that was visited
    /// is not pushed (the pop of a node that was visited is skipped as before, so the order is
    /// the same).
    fn dfs_each<F: FnMut(u32, [LocalLit; 2])>(&self, mut visit: F) {
        let mut seen = vec![false; self.num_ids() as usize];
        let roots: Vec<u32> = (0..self.num_outputs())
            .map(|k| self.output(k).node())
            .collect();
        self.dfs_from(&roots, &mut seen, &mut visit);
    }

    /// The walk of [`AigOps::dfs_each`] from `roots` in turn, with the `seen` marks of the caller,
    /// so a second walk lists only what the first did not.
    fn dfs_from<F: FnMut(u32, [LocalLit; 2])>(
        &self,
        roots: &[u32],
        seen: &mut [bool],
        visit: &mut F,
    ) {
        let mut stack: Vec<(u32, bool)> = Vec::new();
        for &root in roots {
            stack.push((root, false));
            while let Some((n, done)) = stack.pop() {
                if let Some(f) = self.fanins(n) {
                    if done {
                        visit(n, f);
                        continue;
                    }
                    if seen[n as usize] {
                        continue;
                    }
                    seen[n as usize] = true;
                    stack.push((n, true));
                    let (n0, n1) = (f[0].node(), f[1].node());
                    if !seen[n1 as usize] {
                        stack.push((n1, false));
                    }
                    if !seen[n0 as usize] {
                        stack.push((n0, false));
                    }
                }
            }
        }
    }

    /// One above the highest reverse level of the readers of `id` (`Abc_ObjReverseLevelNew`).
    fn rlevel_new(&self, id: u32) -> u32 {
        1 + self
            .fanouts(id)
            .iter()
            .map(|f| self.rlevel_of(f))
            .max()
            .unwrap_or(0)
    }

    /// The nodes in the order of `Abc_NtkDfsReverse`: from each input in turn, the readers of a
    /// node are visited in the order of its fanout list, and a node is listed after all of its
    /// readers. The walk starts at the inputs, never at the constant, and does not enter an
    /// output, so a node that no input reaches is not listed (ABC leaves its reverse level at 0).
    /// A gate that is not an AND (an XOR row of a session) is walked through, so the nodes it
    /// feeds are reached, and listed; the caller takes the gate rows.
    ///
    /// Source: `Abc_NtkDfsReverse` and `Abc_NtkDfsReverse_rec`, `src/base/abc/abcDfs.c`, and
    /// `Abc_NtkStartReverseLevels`, `src/base/abci/abcTiming.c`, `YosysHQ/abc` at
    /// `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`. The walk is iterative (a deep network must
    /// not overflow the stack).
    fn dfs_reverse(&self) -> Vec<u32> {
        let mut seen = vec![false; self.num_ids() as usize];
        let mut out = Vec::new();
        // (node, index of the next reader to visit)
        let mut stack: Vec<(u32, usize)> = Vec::new();
        for i in 0..self.num_inputs() {
            let ci = self.input_node(i);
            seen[ci as usize] = true;
            stack.push((ci, 0));
            while let Some(&(n, k)) = stack.last() {
                if let Some(r) = self.fanouts(n).get(k) {
                    if let Some(top) = stack.last_mut() {
                        top.1 += 1;
                    }
                    if let Reader::Gate(g) = r
                        && !seen[g as usize]
                    {
                        seen[g as usize] = true;
                        stack.push((g, 0));
                    }
                } else {
                    stack.pop();
                    // the input itself is not listed
                    if n != ci {
                        out.push(n);
                    }
                }
            }
        }
        out
    }

    /// `Abc_NtkLevel`: the levels from the inputs, and the largest level at an output.
    fn compute_levels(&mut self) -> u32 {
        // the levels are made as the DFS lists each node: the fanins come first, so their levels
        // are final; the array is taken out so the walk can borrow the network
        let mut level = std::mem::take(&mut self.aux_mut().level);
        self.dfs_each(|n, f| {
            level[n as usize] = 1 + level[f[0].node() as usize].max(level[f[1].node() as usize]);
        });
        self.aux_mut().level = level;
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
        if self.aux().topo {
            // ids are topological: the reverse order visits readers first
            for id in (0..self.num_ids()).rev() {
                if row_fanins(self, id).is_some() {
                    let r = self.rlevel_new(id);
                    self.aux_mut().rlevel[id as usize] = r;
                }
            }
        } else {
            // a node can read a node with a greater id: the order of `Abc_NtkDfsReverse`
            self.aux_mut().reverse_fallbacks += 1;
            for id in self.dfs_reverse() {
                if row_fanins(self, id).is_some() {
                    let r = self.rlevel_new(id);
                    self.aux_mut().rlevel[id as usize] = r;
                }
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

    /// `Abc_NtkReassignIds`, in place: the constant, the inputs, then the nodes the outputs read
    /// in depth-first order get ids in that order ([`Storage::permute`] moves them). The fanins
    /// of a node are swapped when the new ids are not in order (`Abc_AigRehash`), the lists of
    /// fanouts keep their order, and the table is built again. The walk then starts at the nodes a
    /// role holds ([`Storage::pinned_nodes`], in pin order), so an unread pinned node keeps an id.
    /// Nodes no output and no role reads are dropped;
    /// marks, traversal ids and the nodes taken out of the table are forgotten.
    fn renumber(&mut self) {
        let mut new_of = vec![u32::MAX; self.num_ids() as usize];
        new_of[0] = 0;
        for i in 0..self.num_inputs() {
            new_of[self.input_node(i) as usize] = 1 + i;
        }
        let mut next = 1 + self.num_inputs();
        let mut number = |n: u32, _: [LocalLit; 2]| {
            new_of[n as usize] = next;
            next += 1;
        };
        let mut seen = vec![false; self.num_ids() as usize];
        let outs: Vec<u32> = (0..self.num_outputs())
            .map(|k| self.output(k).node())
            .collect();
        self.dfs_from(&outs, &mut seen, &mut number);
        // a node that a role holds keeps its id with the cone it reads, even when nothing reads it
        if !self.aux().faults.renumber_drops_pins {
            let pins: Vec<u32> = self
                .pinned_nodes()
                .into_iter()
                .filter(|&n| self.is_live(n))
                .collect();
            self.dfs_from(&pins, &mut seen, &mut number);
        }
        self.permute(&new_of, next);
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
            self.aux_mut().pops += 1;
            let n = self.aux_mut().stack_new.pop().unwrap_or(LocalLit::FALSE);
            if self.num_fanouts(o) == 0 {
                delete_xor(self, o);
                // a fresh row made for it that nothing reads now goes too
                delete_xor(self, n.node());
                continue;
            }
            replace_int(self, o, n, update_level);
        }
        if update_level {
            update_level_int(self);
            if self.aux().reverse {
                update_level_r_int(self);
            }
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
        // a role holds the node: it stays, with the cone it reads
        if is_pinned(self, id) {
            return;
        }
        let Obj::And(f) = self.obj(id) else {
            delete_xor(self, id);
            return;
        };
        table_delete(self, id);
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
            self.fanout_remove(fin.node(), Reader::Gate(id));
        }
        self.set_state(id, Special::Dead);
        for fin in f {
            let n = fin.node();
            if self.num_fanouts(n) == 0 {
                if self.is_and(n) {
                    self.delete_node(n);
                } else {
                    // an XOR row that lost its last reader goes too
                    delete_xor(self, n);
                }
            }
        }
    }

    /// `Abc_AigCleanup`: deletes every gate that nothing reads, with its maximum fanout-free
    /// cone, except what a role holds ([`Edit::delete_node`]). The three rewriting commands of ABC
    /// start with it. On an `IncAig` it removes nothing; on the session of a module the unread
    /// gates are not outputs, so without it they would be roots.
    fn cleanup(&mut self) {
        let skip_xor = self.aux().faults.cleanup_skips_xor;
        let dangling: Vec<u32> = (0..self.num_ids())
            .filter(|&id| {
                self.num_fanouts(id) == 0
                    && self
                        .gate_of(id)
                        .is_some_and(|g| !(skip_xor && g.kind == Kind::Xor))
            })
            .collect();
        for id in dangling {
            // an earlier deletion may have taken it with its cone
            if self.num_fanouts(id) == 0 && self.gate_of(id).is_some() {
                self.delete_node(id);
            }
        }
    }

    /// Begins a rebuild in place: the output slots leave the readers of their drivers (they read
    /// the rebuilt nodes at the end, after the gates, as the outputs of a new network do), the
    /// table of the gates is emptied, and the id of the first node the rebuild makes is returned.
    /// The builders read the nodes below that id and make hashed nodes above it
    /// ([`AigOps::and_prov`], [`AigOps::xor_prov`]); [`Edit::finish_rebuild`] ends it.
    ///
    /// Source: `Abc_NtkStartFrom` and the build of the new network of a command of ABC that
    /// makes one (`Abc_NtkBalance`), done in the one network.
    fn begin_rebuild(&mut self) -> u32 {
        for k in 0..self.num_outputs() {
            let d = self.output(k);
            self.fanout_remove(d.node(), Reader::Out(OutSlot(k)));
        }
        self.hash_clear();
        self.num_ids()
    }

    /// Ends a rebuild that began at id `first` ([`Edit::begin_rebuild`]). `image` is the literal
    /// of every old node in the rebuilt network (`None`: it has none); the output slots read the
    /// images of their drivers and the role of every node in `pins` moves to its image. Then
    /// [`Edit::commit_rebuild`].
    ///
    /// # Panics
    /// When the driver of an output has no image.
    fn finish_rebuild(&mut self, first: u32, image: &[Option<LocalLit>], pins: &[u32]) {
        self.finish_rebuild_marked(first, image, pins, &[]);
    }

    /// [`Edit::finish_rebuild`] for a rebuild that made the outputs between the nodes, as the Aig
    /// package does: `marks[k]` is the number of ids when output `k` was made.
    ///
    /// # Panics
    /// When the driver of an output has no image.
    fn finish_rebuild_marked(
        &mut self,
        first: u32,
        image: &[Option<LocalLit>],
        pins: &[u32],
        marks: &[u32],
    ) {
        self.finish_rebuild_outputs(first, image, pins, marks, true);
    }

    /// [`Edit::finish_rebuild_marked`] where the builder may have set the outputs already, each
    /// right after its cone (`set_outputs` false: `Aig_ObjCreateCo` of the source).
    ///
    /// # Panics
    /// When `set_outputs` and the driver of an output has no image.
    fn finish_rebuild_outputs(
        &mut self,
        first: u32,
        image: &[Option<LocalLit>],
        pins: &[u32],
        marks: &[u32],
        set_outputs: bool,
    ) {
        if set_outputs {
            for k in 0..self.num_outputs() {
                let d = self.output(k);
                let Some(img) = image[d.node() as usize] else {
                    panic!("the driver of output {k}, node {}, has no image", d.node());
                };
                self.set_output(OutSlot(k), img.not_if(d.is_compl()));
            }
        }
        if !self.aux().faults.rebuild_roles_not_moved {
            for &p in pins {
                if let Some(img) = image[p as usize]
                    && img != LocalLit::new(p, false)
                {
                    self.note_replace(p, img);
                }
            }
        }
        self.commit_rebuild(first, marks);
    }

    /// The end of a rebuild in place: the nodes made that nothing reads are deleted with their
    /// cones (what the roles hold stays), then the ids are permuted to the constant, the inputs
    /// and the nodes made, in the order they were made ([`Storage::permute`]); every node below
    /// `first` that is not an input is gone. The nodes keep the order of their making, which is
    /// the order of the network a command of ABC hands to the next one.
    fn commit_rebuild(&mut self, first: u32, marks: &[u32]) {
        let made: Vec<u32> = (first..self.num_ids())
            .filter(|&id| self.num_fanouts(id) == 0 && self.gate_of(id).is_some())
            .collect();
        for id in made {
            // an earlier deletion may have taken it with its cone
            if self.num_fanouts(id) == 0 && self.gate_of(id).is_some() {
                self.delete_node(id);
            }
        }
        let mut new_of = vec![u32::MAX; self.num_ids() as usize];
        new_of[0] = 0;
        for i in 0..self.num_inputs() {
            new_of[self.input_node(i) as usize] = 1 + i;
        }
        let mut next = 1 + self.num_inputs();
        for id in first..self.num_ids() {
            if self.gate_of(id).is_some() {
                new_of[id as usize] = next;
                next += 1;
            }
        }
        // no role is dropped with an old node: a pinned old gate has moved to its image
        debug_assert!(
            self.aux().faults.rebuild_roles_not_moved
                || self.aux().faults.rebuild_pins_not_roots
                || self
                    .pinned_nodes()
                    .iter()
                    .all(|&p| new_of.get(p as usize).is_none_or(|&n| n != u32::MAX)),
            "a rebuild drops a node that a role holds"
        );
        // an output made between the nodes follows the ones that were made before it: one prefix
        // count of the new ids that survive, then one lookup for each output
        let mut kept_before = Vec::with_capacity(new_of.len() - first as usize + 1);
        let mut count = 0u32;
        kept_before.push(0u32);
        for &n in &new_of[first as usize..] {
            count += u32::from(n != u32::MAX);
            kept_before.push(count);
        }
        let slot_at: Vec<u32> = marks
            .iter()
            .map(|&m| {
                let end = (m.max(first) - first) as usize;
                1 + self.num_inputs() + kept_before[end.min(kept_before.len() - 1)]
            })
            .collect();
        // a node made and deleted before the end stays an object of ABC's AIG, between the ones
        // that were made around it: it is a gap in the numbering of `abc_id`, as the ids of
        // `Aig_Man_t` keep their place when `Aig_ManCleanup` deletes an object
        let ghosts: Vec<u32> = if self.aux().faults.ghosts_not_kept {
            Vec::new()
        } else {
            (first..self.num_ids())
                .filter(|&id| new_of[id as usize] == u32::MAX)
                .map(|id| 1 + self.num_inputs() + kept_before[(id - first) as usize])
                .collect()
        };
        self.permute(&new_of, next);
        self.aux_mut().ghosts = ghosts;
        for (k, at) in slot_at.into_iter().enumerate() {
            self.set_slot_at(OutSlot(u32::try_from(k).unwrap_or(u32::MAX)), at);
        }
    }

    /// Undoes a rebuild that began at id `first` and failed before [`Edit::finish_rebuild`]: the
    /// gates made are removed from the reader lists and die, the output slots go back into the
    /// reader lists of their drivers (at the end of each list), and the table is made again from
    /// the old gates. Nothing else was changed by the rebuild, so the network is what it was
    /// but for the order of the entries of the reader lists that the outputs touch.
    fn abort_rebuild(&mut self, first: u32) {
        for id in (first..self.num_ids()).rev() {
            if let Some(g) = self.gate_of(id) {
                for f in g.fanins {
                    self.fanout_remove(f.node(), Reader::Gate(id));
                }
                self.set_state(id, Special::Dead);
            }
        }
        for k in 0..self.num_outputs() {
            let d = self.output(k);
            self.fanout_push(d.node(), Reader::Out(OutSlot(k)));
        }
        self.hash_clear();
        for id in 0..first {
            if let Some(g) = self.gate_of(id) {
                let key = match g.kind {
                    Kind::And => StrashKey::and(g.fanins[0], g.fanins[1], g.tag),
                    Kind::Xor => StrashKey::xor(g.fanins[0], g.fanins[1], g.tag).0,
                };
                if self.hash_lookup(&key).is_none() {
                    self.hash_insert(&key, id);
                }
            }
        }
    }
}

impl<S: Storage> Edit for S {}

/// Whether the delete paths must leave `id` alone: a role holds it ([`Storage::pinned`]),
/// unless the fault of the tests turns the invariant off.
#[inline]
pub(crate) fn is_pinned<S: Storage + ?Sized>(s: &S, id: u32) -> bool {
    !s.aux().faults.ignore_pins && s.pinned(id)
}

/// The gate that the reader `fo`, which now reads `a` and `b`, is replaced by in the cascade of
/// `replace`: the literal that a fold gives, or the gate of the table. A frozen reader is not
/// merged into another gate (a frozen gate holds no entry, so no reader is merged into it): the
/// reader stays a gate of its own, outside the table. A fold that the function gives (`a & a`, a
/// constant) stays: it is no merge of two gates.
fn cascade_hit<S: Edit + ?Sized>(s: &S, fo: u32, a: LocalLit, b: LocalLit) -> Option<LocalLit> {
    let merges =
        s.aux().faults.frozen_cascade_merge || !s.frozen(fo) || and_trivial(a, b).is_some();
    s.and_lookup_in(a, b, s.tag(fo)).filter(|_| merges)
}

fn replace_int<S: Edit + ?Sized>(s: &mut S, old: u32, new: LocalLit, update_level: bool) {
    // the packed entries are copied as they are stored: the lists change while the cascade runs
    s.note_replace(old, new);
    if s.aux().log_replaced {
        s.aux_mut().replaced.push((old, new));
    }
    let readers: Vec<u32> = s.fanouts(old).packed().to_vec();
    for p in readers {
        let r = Reader::unpack(p);
        let fo = match r {
            Reader::Out(slot) => {
                let d = s.output(slot.0);
                let f1 = new.node();
                let reverse = s.aux().reverse;
                let ci = is_input_node(s, f1);
                let aux = s.aux_mut();
                if aux.mark_b[f1 as usize] {
                    aux.mark_b[f1 as usize] = false;
                    remove_level(&mut aux.levels_b, aux.rlevel[f1 as usize], f1);
                }
                if update_level && reverse {
                    aux.rlevel[f1 as usize] = aux.rlevel[old as usize];
                    if !ci {
                        aux.mark_b[f1 as usize] = true;
                        push_level(&mut aux.levels_b, aux.rlevel[f1 as usize], f1);
                    }
                }
                // patch the driver: the new node takes the place, the edge phase is kept
                s.set_driver(slot, new.not_if(d.is_compl()));
                s.fanout_remove(old, r);
                s.fanout_push(f1, r);
                continue;
            }
            Reader::Gate(g) => g,
        };
        let Obj::And(f) = s.obj(fo) else {
            if s.aux().faults.xor_readers_skipped {
                continue;
            }
            if let Some((t, l)) = s.replace_in_other(fo, old, new) {
                // `fo` is replaced in turn; it keeps its function until then
                let aux = s.aux_mut();
                aux.stack_old.push(t);
                aux.stack_new.push(l);
            } else {
                relevel_xor(s, fo, new.node(), update_level);
            }
            continue;
        };
        // a gate over `old` twice (a session on the Bit IR can hold one: `x & x`, `x & !x`) has
        // both operands replaced; the lookup folds the result
        let (fanin1, fanin2) = if f[0].node() == old && f[1].node() == old {
            (new.not_if(f[0].is_compl()), new.not_if(f[1].is_compl()))
        } else {
            let i = usize::from(f[1].node() == old);
            (new.not_if(f[i].is_compl()), f[i ^ 1])
        };
        let found = cascade_hit(s, fo, fanin1, fanin2);
        if let Some(found) = found {
            let aux = s.aux_mut();
            aux.stack_old.push(fo);
            aux.stack_new.push(found);
            continue;
        }
        // change the node in place
        let aux = s.aux_mut();
        if aux.mark_a[fo as usize] {
            aux.mark_a[fo as usize] = false;
            remove_level(&mut aux.levels_a, aux.level[fo as usize], fo);
        }
        if aux.mark_b[fo as usize] {
            aux.mark_b[fo as usize] = false;
            remove_level(&mut aux.levels_b, aux.rlevel[fo as usize], fo);
        }
        table_delete(s, fo);
        s.aux_mut().unhashed.push(fo);
        for fin in f {
            s.fanout_remove(fin.node(), Reader::Gate(fo));
        }
        let (p0, p1) = sorted(fanin1, fanin2);
        s.set_gate(fo, [p0, p1]);
        note_operands(s, fo, [p0, p1]);
        let ph = s.phase_real(p0) & s.phase_real(p1);
        s.aux_mut().phase[fo as usize] = ph;
        s.fanout_push(p0.node(), Reader::Gate(fo));
        s.fanout_push(p1.node(), Reader::Gate(fo));
        let lv = 1 + s.level(p0.node()).max(s.level(p1.node()));
        s.aux_mut().level[fo as usize] = lv;
        let key = key_of(s, fo, [p0, p1]);
        // a frozen gate holds no entry
        if !s.frozen(fo) {
            s.hash_insert(&key, fo);
        }
        if update_level {
            let reverse = s.aux().reverse;
            let aux = s.aux_mut();
            aux.mark_a[fo as usize] = true;
            push_level(&mut aux.levels_a, aux.level[fo as usize], fo);
            if reverse {
                aux.mark_b[fo as usize] = true;
                push_level(&mut aux.levels_b, aux.rlevel[fo as usize], fo);
            }
        }
    }
    if s.num_fanouts(old) == 0 {
        s.delete_node(old);
    }
}

/// An XOR row that was changed in place by [`Storage::replace_in_other`] (it now reads
/// `new_node`): its level and phase, and the worklists, as for an AND changed in place.
fn relevel_xor<S: Storage + ?Sized>(s: &mut S, fo: u32, new_node: u32, update_level: bool) {
    let Some(g) = s.gate_of(fo) else {
        return;
    };
    if g.kind != Kind::Xor || !g.fanins.iter().any(|l| l.node() == new_node) {
        return;
    }
    note_operands(s, fo, g.fanins);
    let aux = s.aux_mut();
    if aux.mark_a[fo as usize] {
        aux.mark_a[fo as usize] = false;
        remove_level(&mut aux.levels_a, aux.level[fo as usize], fo);
    }
    if aux.mark_b[fo as usize] {
        aux.mark_b[fo as usize] = false;
        remove_level(&mut aux.levels_b, aux.rlevel[fo as usize], fo);
    }
    aux.unhashed.push(fo);
    let [p0, p1] = g.fanins;
    let ph = s.phase_real(p0) ^ s.phase_real(p1);
    s.aux_mut().phase[fo as usize] = ph;
    s.aux_mut().level[fo as usize] = 1 + s.level(p0.node()).max(s.level(p1.node()));
    if update_level {
        let reverse = s.aux().reverse;
        let aux = s.aux_mut();
        aux.mark_a[fo as usize] = true;
        push_level(&mut aux.levels_a, aux.level[fo as usize], fo);
        if reverse {
            aux.mark_b[fo as usize] = true;
            push_level(&mut aux.levels_b, aux.rlevel[fo as usize], fo);
        }
    }
}

/// Removes an XOR row that nothing reads (the one a replacement took the readers of), with the
/// operands that lose their last reader, unless a role holds it or it waits on the replacement
/// stacks. A node that is not an XOR gate is left.
pub(crate) fn delete_xor<S: Edit + ?Sized>(s: &mut S, id: u32) {
    let Some(g) = s.gate_of(id) else {
        return;
    };
    if g.kind != Kind::Xor || s.num_fanouts(id) != 0 || is_pinned(s, id) {
        return;
    }
    // it waits to be replaced or is the replacement of a node that does
    if s.aux().stack_new.iter().any(|l| l.node() == id) || s.aux().stack_old.contains(&id) {
        return;
    }
    let key = StrashKey::xor(g.fanins[0], g.fanins[1], g.tag).0;
    if s.hash_lookup(&key).is_some_and(|l| l.node() == id) {
        s.hash_remove(&key);
    }
    let aux = s.aux_mut();
    aux.unhashed.push(id);
    if aux.mark_a[id as usize] {
        aux.mark_a[id as usize] = false;
        remove_level(&mut aux.levels_a, aux.level[id as usize], id);
    }
    if aux.mark_b[id as usize] {
        aux.mark_b[id as usize] = false;
        remove_level(&mut aux.levels_b, aux.rlevel[id as usize], id);
    }
    for fin in g.fanins {
        s.fanout_remove(fin.node(), Reader::Gate(id));
    }
    s.set_state(id, Special::Dead);
    for fin in g.fanins {
        let n = fin.node();
        if s.num_fanouts(n) == 0 {
            if s.is_and(n) {
                s.delete_node(n);
            } else {
                delete_xor(s, n);
            }
        }
    }
}

fn update_level_int<S: Storage + ?Sized>(s: &mut S) {
    let mut at = 0;
    while at < s.aux().levels_a.len() {
        let row = std::mem::take(&mut s.aux_mut().levels_a[at]);
        for id in row.into_iter().flatten() {
            s.aux_mut().mark_a[id as usize] = false;
            let readers: Vec<u32> = s.fanouts(id).packed().to_vec();
            for p in readers {
                let Reader::Gate(fo) = Reader::unpack(p) else {
                    continue;
                };
                let Some(f) = row_fanins(s, fo) else {
                    continue;
                };
                let new = 1 + s.level(f[0].node()).max(s.level(f[1].node()));
                let aux = s.aux_mut();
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
        // grow above its row) are impossible: a reader's new level is above the node's
        at += 1;
    }
    s.aux_mut().levels_a.clear();
}

fn update_level_r_int<S: Storage + ?Sized>(s: &mut S) {
    let mut at = 0;
    while at < s.aux().levels_b.len() {
        let row = std::mem::take(&mut s.aux_mut().levels_b[at]);
        for id in row.into_iter().flatten() {
            s.aux_mut().mark_b[id as usize] = false;
            let Some(f) = row_fanins(s, id) else {
                continue;
            };
            for fin in f {
                let n = fin.node();
                if is_input_node(s, n) {
                    continue;
                }
                let new = 1 + s
                    .fanouts(n)
                    .iter()
                    .map(|x| s.rlevel_of(x))
                    .max()
                    .unwrap_or(0);
                let aux = s.aux_mut();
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
    s.aux_mut().levels_b.clear();
}
