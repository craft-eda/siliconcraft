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

pub mod aigmffc;
pub mod aigpkg;

use crate::net::Kind;
use crate::network::{LocalLit, OutSlot, Reader};
use crate::storage::{Aux, Obj, Prov, Special, Storage, is_input_node, row_fanins};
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

    /// `Abc_NtkStartReverseLevels` with no allowed increase: the levels from the inputs, the
    /// reverse levels of all nodes and the fixed largest level (`Abc_NtkLevel`,
    /// `Abc_NtkStartReverseLevels`).
    ///
    /// Both are made by level, in parallel. The gate graph (a node to the gate rows that read it)
    /// is levelled by `sc_kernel::levels`; that gives the level of every gate row (one above the
    /// higher operand, the inputs and the constant at 0), whatever the order of the ids, so a
    /// network whose ids are not topological needs no walk of its own. The reverse levels then
    /// come from the top wave down: a gate row has one above the highest reverse level of the gate
    /// rows that read it (an output reads at 0), and every reader is in a higher wave, so the
    /// rows of a wave are independent. The XOR-row rule of `row_fanins` is kept: an XOR row is a
    /// gate row here, and under `Faults::xor_levels_stale` it has no reverse level.
    ///
    /// One difference from the walks of ABC (the levels from the outputs, the reverse levels from
    /// the inputs): every gate row gets its level, also one that no output reads (a node a role
    /// holds), where the walks left the value of before or 0.
    ///
    /// Cost and memory: the arrays of the levels and the reader lists of the gate rows have one
    /// entry for each id and arc, as the per-node state has; a wave is cut into chunks by the
    /// reader entries it holds (`cost_ranges`), so the scratch is the chunk of each thread.
    /// What is serial: the walk over the waves, because a wave reads the one above it (a wave of
    /// less than `INLINE_WAVE` nodes runs on the calling thread).
    ///
    /// Source: `Abc_NtkLevel`, `Abc_NtkStartReverseLevels`, `src/base/abci/abcTiming.c`, and
    /// `Abc_NtkDfsReverse`, `src/base/abc/abcDfs.c`, `YosysHQ/abc` at
    /// `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`.
    fn start_reverse_levels(&mut self) {
        let (levels, rlevel, max) = reverse_levels_of(&*self);
        let aux = self.aux_mut();
        aux.level = levels;
        aux.rlevel = crate::storage::Lazy::from_vec(rlevel);
        aux.level_max = max;
        aux.reverse = true;
        aux.levels_a.clear();
        aux.levels_b.clear();
        aux.reader_max.clear();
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

    /// Starts a new traversal id (`Abc_NtkIncrementTravId`; the reference walks of the tests).
    #[cfg(any(test, feature = "testing"))]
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

/// The ids `lo..num_ids` of `s` for which `keep` holds, ascending: a parallel filter in blocks of
/// `sc_kernel::GRAIN` ids, `keep` asked once for each id. The cost of an id is one read of its row,
/// the same for every id, so a block is a count of ids. Each block makes its own list, then the
/// lists are copied side by side, in block order, each into its place. Memory: the ids kept, twice
/// while they are copied. With `drop_block_end` (a fault of the tests) the last 64 ids of each
/// block, and of the scan, are left out.
pub(crate) fn ids_where<S: Storage + ?Sized>(
    s: &S,
    lo: u32,
    drop_block_end: bool,
    keep: impl Fn(&S, u32) -> bool + Sync,
) -> Vec<u32> {
    let len = s.num_ids().saturating_sub(lo) as usize;
    let grain = sc_kernel::GRAIN;
    let parts: Vec<Vec<u32>> = sc_kernel::map_range(len.div_ceil(grain), |b| {
        (b * grain..((b + 1) * grain).min(len))
            .filter(|&i| !(drop_block_end && (i % grain >= grain - 64 || i + 64 >= len)))
            .map(|i| lo + u32::try_from(i).unwrap_or(u32::MAX))
            .filter(|&id| keep(s, id))
            .collect()
    });
    let lens: Vec<u32> = parts
        .iter()
        .map(|p| u32::try_from(p.len()).unwrap_or(u32::MAX))
        .collect();
    let Some(offsets) = sc_kernel::exclusive_scan(&lens) else {
        panic!("more ids than a u32 counts");
    };
    let bounds: Vec<usize> = offsets.iter().map(|&o| o as usize).collect();
    let mut out = vec![0_u32; bounds.last().copied().unwrap_or(0)];
    sc_kernel::for_ranges_mut(&mut out, &bounds, |b, slice| {
        slice.copy_from_slice(&parts[b]);
    });
    out
}

/// The levels and reverse levels of every gate row of `s` and the fixed largest level, by level
/// in parallel ([`AigOps::start_reverse_levels`]).
fn reverse_levels_of<S: Storage + ?Sized>(s: &S) -> (Vec<u32>, Vec<u32>, u32) {
    use std::sync::atomic::{AtomicU32, Ordering};
    let n = s.num_ids() as usize;
    let id = |v: usize| u32::try_from(v).unwrap_or(u32::MAX);
    // The readers of each node that are gates: the arcs of the gate graph, and the rows read again
    // for the reverse levels. No buffer is live here: buffers exist only inside a call of the Aig
    // package (`Aux::bufs` is empty between calls) and this runs at the start of a command, so a
    // reader entry is a gate row; an XOR row under the fault `xor_levels_stale` reads at 0.
    let Some(succ) = sc_kernel::csr_by_rows(
        n,
        0u32,
        |v| {
            let readers = s.fanouts(id(v));
            id(readers
                .iter()
                .filter(|r| matches!(r, Reader::Gate(_)))
                .count())
        },
        |v, row| {
            let gates = s.fanouts(id(v)).iter().filter_map(|r| match r {
                Reader::Gate(g) => Some(g),
                Reader::Out(_) => None,
            });
            for (slot, g) in row.iter_mut().zip(gates) {
                *slot = g;
            }
        },
    ) else {
        panic!("the gate graph has more arcs than a u32 counts");
    };
    let Ok(lv) = sc_kernel::levels(n, &succ, || Ok(())) else {
        panic!("a check that never fails failed");
    };
    debug_assert_eq!(lv.done(), n as u64, "the gate graph has no loop");
    let level = sc_kernel::map_range(n, |v| {
        if lv.level[v] != u32::MAX && s.gate_of(id(v)).is_some() {
            lv.level[v]
        } else {
            s.aux().level[v]
        }
    });
    let fault = s.aux().faults.reverse_levels_skip_chunk_end;
    let rl: Vec<AtomicU32> = sc_kernel::map_range(n, |_| AtomicU32::new(0));
    let one = |v: u32| {
        if row_fanins(s, v).is_some() {
            let up = succ
                .row(v as usize)
                .iter()
                .map(|&g| rl[g as usize].load(Ordering::Relaxed))
                .max()
                .unwrap_or(0);
            rl[v as usize].store(1 + up, Ordering::Relaxed);
        }
    };
    let waves = sc_kernel::Waves::new(&lv);
    for w in (0..waves.len()).rev() {
        let wave = waves.wave(w);
        // every reader of a node of this wave is in a higher wave, which is done: the nodes of a
        // wave read and write nothing of each other
        let chunk = |r: std::ops::Range<usize>| {
            let end = if fault {
                r.end.saturating_sub(1)
            } else {
                r.end
            };
            for &v in &wave[r.start..end.max(r.start)] {
                one(v);
            }
        };
        if wave.len() < sc_kernel::levels::INLINE_WAVE {
            chunk(0..wave.len());
            continue;
        }
        // the cut follows the reader entries of the wave, as the cut of the levels does
        let offsets = sc_kernel::row_offsets(wave.len(), |i| id(succ.row(wave[i] as usize).len()))
            .unwrap_or_default();
        let ranges = sc_kernel::cost_ranges(&offsets);
        let _: Vec<()> = sc_kernel::map_range(ranges.len(), |k| chunk(ranges[k].clone()));
    }
    let rlevel = sc_kernel::map_range(n, |v| rl[v].load(Ordering::Relaxed));
    // the largest level at an output: the maximum of the maxima of blocks of outputs
    let outs = s.num_outputs() as usize;
    let blocks = sc_kernel::map_range(outs.div_ceil(sc_kernel::GRAIN), |b| {
        (b * sc_kernel::GRAIN..((b + 1) * sc_kernel::GRAIN).min(outs))
            .map(|k| level[s.output(id(k)).node() as usize])
            .max()
            .unwrap_or(0)
    });
    (level, rlevel, blocks.into_iter().max().unwrap_or(0))
}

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
    ///
    /// The scan for the unread gates is a parallel filter of the ids (`ids_where`); the deletions
    /// are serial, because each takes the cone it frees out of the reader lists the next one
    /// reads, and their cost is the number of gates deleted, not the size of the network.
    fn cleanup(&mut self) {
        let skip_xor = self.aux().faults.cleanup_skips_xor;
        let dangling = ids_where(
            &*self,
            0,
            self.aux().faults.cleanup_scan_drops_block_end,
            |s, id| {
                s.num_fanouts(id) == 0
                    && s.gate_of(id)
                        .is_some_and(|g| !(skip_xor && g.kind == Kind::Xor))
            },
        );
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
        self.finish_rebuild_with(first, |n| image[n as usize], pins, marks, set_outputs);
    }

    /// [`Edit::finish_rebuild_outputs`] with the image of a node given by a function, for a
    /// caller that keeps it in a form of its own (balance keeps one `u32` for each node); the
    /// function is dropped before the renumbering.
    ///
    /// # Panics
    /// When `set_outputs` and the driver of an output has no image.
    fn finish_rebuild_with<I: Fn(u32) -> Option<LocalLit>>(
        &mut self,
        first: u32,
        image: I,
        pins: &[u32],
        marks: &[u32],
        set_outputs: bool,
    ) {
        if set_outputs {
            for k in 0..self.num_outputs() {
                let d = self.output(k);
                let Some(img) = image(d.node()) else {
                    panic!("the driver of output {k}, node {}, has no image", d.node());
                };
                self.set_output(OutSlot(k), img.not_if(d.is_compl()));
            }
        }
        if !self.aux().faults.rebuild_roles_not_moved {
            for &p in pins {
                if let Some(img) = image(p)
                    && img != LocalLit::new(p, false)
                {
                    self.note_replace(p, img);
                }
            }
        }
        // an image that owns its array frees it before the renumbering allocates
        drop(image);
        self.commit_rebuild(first, marks);
    }

    /// The end of a rebuild in place: the nodes made that nothing reads are deleted with their
    /// cones (what the roles hold stays), then the ids are permuted to the constant, the inputs
    /// and the nodes made, in the order they were made ([`Storage::permute`]); every node below
    /// `first` that is not an input is gone. The nodes keep the order of their making, which is
    /// the order of the network a command of ABC hands to the next one.
    fn commit_rebuild(&mut self, first: u32, marks: &[u32]) {
        let made = ids_where(
            &*self,
            first,
            self.aux().faults.commit_scan_drops_block_end,
            |s, id| s.num_fanouts(id) == 0 && s.gate_of(id).is_some(),
        );
        // the deletions are serial: each one takes a cone out of the reader lists the next reads,
        // and the cost is the number of nodes made and dropped, not the size of the network
        for id in made {
            // an earlier deletion may have taken it with its cone
            if self.num_fanouts(id) == 0 && self.gate_of(id).is_some() {
                self.delete_node(id);
            }
        }
        // the survivors among the nodes made, ascending: the k-th gets the id `1 + inputs + k`
        let alive = ids_where(&*self, first, false, |s, id| s.gate_of(id).is_some());
        let n_in = self.num_inputs() as usize;
        let base = 1 + self.num_inputs();
        let at = |j: usize| u32::try_from(j).unwrap_or(u32::MAX);
        // one parallel scatter: the constant, the inputs and the survivors, one id each, and the
        // new id of the j-th of them is j
        let new_of = sc_kernel::scatter(
            self.num_ids() as usize,
            u32::MAX,
            1 + n_in + alive.len(),
            |j| {
                let node = if j == 0 {
                    0
                } else if j <= n_in {
                    self.input_node(at(j - 1))
                } else {
                    alive[j - 1 - n_in]
                };
                Some((node, at(j)))
            },
        );
        let next = base + at(alive.len());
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
        // an output made between the nodes follows the ones that were made before it: the number
        // of survivors below its mark, one search of the sorted list of survivors for each output
        // (the outputs of the Aig package: a handful, so serial)
        let before = |id: u32| base + at(alive.partition_point(|&a| a < id));
        let slot_at: Vec<u32> = marks
            .iter()
            .map(|&m| before(m.max(first).min(self.num_ids())))
            .collect();
        // a node made and deleted before the end stays an object of ABC's AIG, between the ones
        // that were made around it: it is a gap in the numbering of `abc_id`, as the ids of
        // `Aig_Man_t` keep their place when `Aig_ManCleanup` deletes an object
        let ghosts: Vec<u32> = if self.aux().faults.ghosts_not_kept {
            Vec::new()
        } else {
            let gone = ids_where(&*self, first, false, |_, id| {
                new_of[id as usize] == u32::MAX
            });
            sc_kernel::map_range(gone.len(), |k| before(gone[k]))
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

/// An output that read `old` reads `new`: the new node takes the reverse level of the old one
/// when the reverse levels are kept, the edge phase of the driver stays.
fn reroute_output<S: Edit + ?Sized>(
    s: &mut S,
    old: u32,
    new: LocalLit,
    update_level: bool,
    slot: OutSlot,
    r: Reader,
) {
    let d = s.output(slot.0);
    let f1 = new.node();
    let reverse = s.aux().reverse;
    let ci = is_input_node(s, f1);
    let fins = row_fanins(&*s, f1);
    let aux = s.aux_mut();
    if aux.mark_b[f1 as usize] {
        aux.mark_b[f1 as usize] = false;
        remove_level(&mut aux.levels_b, aux.rlevel[f1 as usize], f1);
    }
    if update_level && reverse {
        let v = aux.rlevel[old as usize];
        aux.rlevel_moved(f1, fins, v);
        if !ci {
            aux.mark_b[f1 as usize] = true;
            push_level(&mut aux.levels_b, aux.rlevel[f1 as usize], f1);
        }
    }
    // patch the driver: the new node takes the place, the edge phase is kept
    s.set_driver(slot, new.not_if(d.is_compl()));
    s.fanout_remove(old, r);
    s.fanout_push(f1, r);
}

fn replace_int<S: Edit + ?Sized>(s: &mut S, old: u32, new: LocalLit, update_level: bool) {
    // the packed entries are copied as they are stored: the lists change while the cascade runs
    s.note_replace(old, new);
    if s.aux().log_replaced {
        s.aux_mut().replaced.push((old, new));
    }
    let readers: Vec<u32> = s.fanouts(old).iter().map(Reader::pack).collect();
    for p in readers {
        let r = Reader::unpack(p);
        let fo = match r {
            Reader::Out(slot) => {
                reroute_output(s, old, new, update_level, slot, r);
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
            let readers: Vec<u32> = s.fanouts(id).iter().map(Reader::pack).collect();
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

/// The highest reverse level among the readers of `n` (an output reads at 0). A node with many
/// readers keeps it counted ([`Aux::reader_max`]): the first call scans the list, later calls read
/// the count, which the changes of the readers keep up to date, so the update after a splice costs
/// the splice and not the fan-out. A scan is counted in [`Aux::reverse_scan_work`].
fn reader_max<S: Storage + ?Sized>(s: &mut S, n: u32) -> u32 {
    let many = s.fanouts(n).len() >= Aux::MANY_READERS && !s.aux().faults.reader_max_scanned;
    if many && let Some(&(m, _)) = s.aux().reader_max.get(&n) {
        debug_assert_eq!(
            m,
            s.fanouts(n)
                .iter()
                .map(|x| s.rlevel_of(x))
                .max()
                .unwrap_or(0),
            "the counted maximum of node {n}"
        );
        return m;
    }
    let (mut best, mut count) = (0u32, 0u32);
    let len = s.fanouts(n).len();
    for x in s.fanouts(n) {
        let v = s.rlevel_of(x);
        if v > best {
            (best, count) = (v, 1);
        } else if v == best {
            count += 1;
        }
    }
    let aux = s.aux_mut();
    aux.scan_work += len as u64;
    if many && count > 0 {
        aux.reader_max.insert(n, (best, count));
    }
    best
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
                let new = 1 + reader_max(s, n);
                let aux = s.aux_mut();
                if aux.rlevel[n as usize] == new {
                    continue;
                }
                if aux.mark_b[n as usize] {
                    aux.mark_b[n as usize] = false;
                    remove_level(&mut aux.levels_b, aux.rlevel[n as usize], n);
                }
                let fins = row_fanins(&*s, n);
                let aux = s.aux_mut();
                aux.rlevel_moved(n, fins, new);
                aux.mark_b[n as usize] = true;
                push_level(&mut aux.levels_b, new, n);
            }
        }
        at += 1;
    }
    s.aux_mut().levels_b.clear();
}
