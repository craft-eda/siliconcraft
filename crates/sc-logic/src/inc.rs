//! A mutable AIG with fanout lists, levels, reverse levels, MFFC counting and `replace`: the
//! incremental state of the node rewriting passes.
//!
//! Source: ABC `src/base/abc/abcAig.c` (`Abc_AigAnd`, `Abc_AigAndLookup`, `Abc_AigAndCreate`,
//! `Abc_AigAndCreateFrom`, `Abc_AigReplace`, `Abc_AigReplace_int`, `Abc_AigDeleteNode`,
//! `Abc_AigUpdateLevel_int`, `Abc_AigUpdateLevelR_int`, the level structures), `abcRefs.c`
//! (`Abc_NodeMffcLabelAig`, `Abc_NodeRefDeref`), `abcFanio.c` (fanin and fanout lists) and
//! `abci/abcTiming.c` (`Abc_NtkStartReverseLevels`, `Abc_ObjRequiredLevel`), `YosysHQ/abc` at
//! `6c5104934c90eb3cdef9ea063318f7588908a185`.
//!
//! A second set of operations, in `inc/aigpkg.rs`, has the semantics of the Aig package of ABC
//! (`src/aig/aig`: `Aig_ObjReplace` and its buffers, `Aig_ObjDelete_rec`, `Aig_ManUpdateLevel`,
//! `Aig_ManDupDfs`, `Aig_NodeMffcLabel`) for the port of `&dc2`. It works on the same table of
//! objects, with buffers, outputs made between the nodes and the phase of each object.
//!
//! The objects have ids in creation order and an id is never reused, as in ABC: the constant is
//! id 0, then the inputs, then the outputs, then the AND nodes. A literal is `id << 1 | compl`
//! and the constant object is the constant 0, as in the Bit IR and the `Xag`: `LocalLit::FALSE` is
//! the constant and `LocalLit::TRUE` is the constant 1 (ABC's constant object is the constant 1,
//! its regular edge; here that edge is the complemented one). A node
//! has its fanins in id order. The fanout lists keep the order of insertion (a removal keeps the
//! order of the rest) and hold the outputs too, so the number of fanouts is the number of
//! references. The behaviours that a port has to reproduce are kept: a lookup that finds nothing
//! for a node without fanouts, the order in which `replace` visits fanouts, nodes that change
//! their fanins in place and keep their id, and levels that are updated by the same worklists.
//!
//! Restructured against the source: the objects are in one table of enums, the hash table is a
//! map from the two fanin literals (looked up and updated only, never iterated), the level
//! worklists are vectors of optional ids.

use crate::network::LocalLit;

/// What an object is.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Obj {
    /// The constant 0 (id 0).
    Const,
    /// An input.
    Input,
    /// An output with its driver.
    Output(LocalLit),
    /// An AND node with its fanins, `fanin0` the lower id.
    And([LocalLit; 2]),
    /// A buffer of the Aig package mode (`AIG_OBJ_BUF`): it stands for its driver until the
    /// buffers are propagated.
    Buf(LocalLit),
    /// An object that lost its fanins and waits to be connected again or deleted (the old node
    /// in `Aig_ObjReplace`); `buf` says whether it was a buffer.
    Float {
        /// Whether the object was a buffer.
        buf: bool,
    },
    /// A deleted object.
    Dead,
}

mod aigpkg;

/// The fanouts of a node, in list order. Most nodes have three or fewer, which stay inline (no
/// allocation per node); a longer list lives in `heap` as a whole, so the list is always one
/// slice.
#[derive(Clone, Debug, Default)]
struct FanList {
    len: u32,
    inline: [u32; 3],
    heap: Vec<u32>,
}

impl FanList {
    fn push(&mut self, x: u32) {
        let n = self.len as usize;
        if self.heap.is_empty() && n < 3 {
            self.inline[n] = x;
        } else {
            if self.heap.is_empty() {
                self.heap.extend_from_slice(&self.inline);
            }
            self.heap.push(x);
        }
        self.len += 1;
    }

    /// Removes the first entry equal to `x`, the order of the rest kept.
    fn remove_first(&mut self, x: u32) {
        let Some(p) = self.iter().position(|&e| e == x) else {
            return;
        };
        if self.heap.is_empty() {
            self.inline.copy_within(p + 1..self.len as usize, p);
        } else {
            self.heap.remove(p);
        }
        self.len -= 1;
    }
}

impl FromIterator<u32> for FanList {
    fn from_iter<I: IntoIterator<Item = u32>>(it: I) -> FanList {
        let mut l = FanList::default();
        for x in it {
            l.push(x);
        }
        l
    }
}

impl std::ops::Deref for FanList {
    type Target = [u32];
    fn deref(&self) -> &[u32] {
        if self.heap.is_empty() {
            &self.inline[..self.len as usize]
        } else {
            &self.heap
        }
    }
}

/// The hash table of the AND nodes (`Abc_AigAnd`'s table): key is the two fanin literals, value
/// the node. Open addressing on one array, looked up only, never iterated, so the order of
/// the slots reaches no output. Sized by the nodes it holds.
#[derive(Clone, Debug)]
struct PairTable {
    slots: Vec<(u64, u32)>,
    /// Live entries and tombstones.
    used: usize,
    live: usize,
}

impl PairTable {
    const EMPTY: u64 = u64::MAX;
    const TOMB: u64 = u64::MAX - 1;

    fn new() -> PairTable {
        PairTable {
            slots: vec![(Self::EMPTY, 0); 16],
            used: 0,
            live: 0,
        }
    }

    fn start(&self, key: u64) -> usize {
        let h = key.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (h >> 32) as usize & (self.slots.len() - 1)
    }

    fn find(&self, key: u64) -> Option<usize> {
        let mask = self.slots.len() - 1;
        let mut i = self.start(key);
        loop {
            let (k, _) = self.slots[i];
            if k == key {
                return Some(i);
            }
            if k == Self::EMPTY {
                return None;
            }
            i = (i + 1) & mask;
        }
    }

    fn get(&self, key: u64) -> Option<u32> {
        self.find(key).map(|i| self.slots[i].1)
    }

    fn remove(&mut self, key: u64) {
        if let Some(i) = self.find(key) {
            self.slots[i] = (Self::TOMB, 0);
            self.live -= 1;
        }
    }

    fn insert(&mut self, key: u64, id: u32) {
        if let Some(i) = self.find(key) {
            self.slots[i].1 = id;
            return;
        }
        if (self.used + 1) * 2 > self.slots.len() {
            let cap = if (self.live + 1) * 4 > self.slots.len() {
                self.slots.len() * 2
            } else {
                self.slots.len()
            };
            let old = std::mem::replace(&mut self.slots, vec![(Self::EMPTY, 0); cap]);
            self.used = 0;
            for (k, v) in old {
                if k < Self::TOMB {
                    self.place(k, v);
                }
            }
        }
        self.place(key, id);
        self.live += 1;
    }

    fn place(&mut self, key: u64, id: u32) {
        let mask = self.slots.len() - 1;
        let mut i = self.start(key);
        while self.slots[i].0 < Self::TOMB {
            i = (i + 1) & mask;
        }
        if self.slots[i].0 == Self::EMPTY {
            self.used += 1;
        }
        self.slots[i] = (key, id);
    }
}

/// The mutable AIG.
#[derive(Clone, Debug)]
pub struct IncAig {
    objs: Vec<Obj>,
    fanouts: Vec<FanList>,
    level: Vec<u32>,
    rlevel: Vec<u32>,
    table: PairTable,
    n_inputs: u32,
    n_outputs: u32,
    /// The ids of the outputs in order (outputs may be made between the nodes, as the Aig
    /// package does).
    outputs: Vec<u32>,
    /// The value of each object when all inputs are 0 (`fPhase`).
    phase: Vec<bool>,
    /// The buffers waiting to be propagated (`vBufs`).
    bufs: Vec<u32>,
    // worklists of `replace`
    mark_a: Vec<bool>,
    mark_b: Vec<bool>,
    levels_a: Vec<Vec<Option<u32>>>,
    levels_b: Vec<Vec<Option<u32>>>,
    stack_old: Vec<u32>,
    stack_new: Vec<LocalLit>,
    reverse: bool,
    level_max: u32,
    trav: Vec<u32>,
    trav_id: u32,
    delta: Vec<i32>,
    /// The nodes that left the hash table in `replace`, in order: changed in place or deleted
    /// (`Abc_AigAndDelete`, which frees the cuts of the node).
    unhashed: Vec<u32>,
}

impl IncAig {
    /// A network with the constant, `n_inputs` inputs and no output yet.
    #[must_use]
    pub fn new(n_inputs: u32) -> IncAig {
        let mut a = IncAig {
            objs: Vec::new(),
            fanouts: Vec::new(),
            level: Vec::new(),
            rlevel: Vec::new(),
            table: PairTable::new(),
            n_inputs,
            n_outputs: 0,
            outputs: Vec::new(),
            phase: Vec::new(),
            bufs: Vec::new(),
            mark_a: Vec::new(),
            mark_b: Vec::new(),
            levels_a: Vec::new(),
            levels_b: Vec::new(),
            stack_old: Vec::new(),
            stack_new: Vec::new(),
            reverse: false,
            level_max: 0,
            trav: Vec::new(),
            trav_id: 0,
            delta: Vec::new(),
            unhashed: Vec::new(),
        };
        a.push(Obj::Const, 0);
        for _ in 0..n_inputs {
            a.push(Obj::Input, 0);
        }
        a
    }

    fn push(&mut self, o: Obj, level: u32) -> u32 {
        let id = u32::try_from(self.objs.len()).unwrap_or(u32::MAX);
        self.objs.push(o);
        self.fanouts.push(FanList::default());
        self.level.push(level);
        self.rlevel.push(0);
        self.mark_a.push(false);
        self.mark_b.push(false);
        self.trav.push(0);
        self.delta.push(0);
        // the value of the object with all inputs 0: the constant 0 included
        self.phase.push(false);
        id
    }

    /// The literal of input `i`.
    #[must_use]
    pub fn input(&self, i: u32) -> LocalLit {
        LocalLit::new(1 + i, false)
    }

    /// The number of object ids made so far (live and dead).
    #[must_use]
    pub fn num_ids(&self) -> u32 {
        u32::try_from(self.objs.len()).unwrap_or(u32::MAX)
    }

    /// The object `id`.
    #[must_use]
    pub fn obj(&self, id: u32) -> Obj {
        self.objs.get(id as usize).copied().unwrap_or(Obj::Dead)
    }

    /// Whether `id` is a live AND node.
    #[must_use]
    pub fn is_and(&self, id: u32) -> bool {
        matches!(self.obj(id), Obj::And(_))
    }

    /// Whether `id` is a live object.
    #[must_use]
    pub fn is_live(&self, id: u32) -> bool {
        !matches!(self.obj(id), Obj::Dead)
    }

    /// The fanins of a live AND node.
    #[must_use]
    pub fn fanins(&self, id: u32) -> Option<[LocalLit; 2]> {
        match self.obj(id) {
            Obj::And(f) => Some(f),
            _ => None,
        }
    }

    /// The fanouts of `id`, in list order.
    #[must_use]
    pub fn fanouts(&self, id: u32) -> &[u32] {
        &self.fanouts[id as usize]
    }

    /// The number of fanouts (references, outputs included).
    #[must_use]
    pub fn num_fanouts(&self, id: u32) -> usize {
        self.fanouts[id as usize].len()
    }

    /// The level of `id`.
    #[must_use]
    pub fn level(&self, id: u32) -> u32 {
        self.level[id as usize]
    }

    /// The number of outputs.
    #[must_use]
    pub fn num_outputs(&self) -> u32 {
        self.n_outputs
    }

    /// The number of inputs.
    #[must_use]
    pub fn num_inputs(&self) -> u32 {
        self.n_inputs
    }

    /// The driver of output `k`.
    #[must_use]
    pub fn output(&self, k: u32) -> LocalLit {
        match self.obj(self.outputs[k as usize]) {
            Obj::Output(l) => l,
            _ => LocalLit::FALSE,
        }
    }

    /// The number of live AND nodes.
    #[must_use]
    pub fn num_ands(&self) -> u32 {
        let n = self
            .objs
            .iter()
            .filter(|o| matches!(o, Obj::And(_)))
            .count();
        u32::try_from(n).unwrap_or(u32::MAX)
    }

    fn add_fanin_edge(&mut self, obj: u32, fanin: LocalLit) {
        self.fanouts[fanin.node() as usize].push(obj);
    }

    fn remove_fanout(&mut self, of: u32, who: u32) {
        self.fanouts[of as usize].remove_first(who);
    }

    /// Adds an output without a driver; drive it with [`IncAig::set_output`]. Outputs come
    /// before the AND nodes, as in ABC (the outputs of a network are made with the inputs).
    ///
    /// # Panics
    /// When an AND node exists already.
    pub fn add_output(&mut self) {
        assert!(
            // Only the constant, the inputs and the outputs exist while no AND node does.
            self.objs.len() == 1 + self.n_inputs as usize + self.n_outputs as usize,
            "outputs come before the nodes"
        );
        let id = self.push(Obj::Output(LocalLit::FALSE), 0);
        self.outputs.push(id);
        self.n_outputs += 1;
    }

    /// Sets the driver of output `k` after its node exists (the strash of ABC makes the
    /// outputs first and drives them at the end).
    pub fn set_output(&mut self, k: u32, driver: LocalLit) {
        let id = self.outputs[k as usize];
        self.objs[id as usize] = Obj::Output(driver);
        self.add_fanin_edge(id, driver);
        self.phase[id as usize] = self.phase_real(driver);
    }

    /// The phase of a literal (`Aig_ObjPhaseReal`): the value of the edge when all inputs are 0.
    #[must_use]
    pub fn phase_real(&self, l: LocalLit) -> bool {
        self.phase[l.node() as usize] ^ l.is_compl()
    }

    fn key(a: LocalLit, b: LocalLit) -> u64 {
        (u64::from(a.raw()) << 32) | u64::from(b.raw())
    }

    /// The node in the hash table for the two fanins, in any order (no fold, no fanout rule).
    pub(crate) fn table_get(&self, a: LocalLit, b: LocalLit) -> Option<u32> {
        let (p0, p1) = if a.node() > b.node() { (b, a) } else { (a, b) };
        self.table.get(Self::key(p0, p1))
    }

    /// `Abc_AigAndLookup`: the node of `a & b` if it exists, with the trivial cases first.
    /// Nothing is found when a fanin has no fanouts.
    #[must_use]
    pub fn and_lookup(&self, a: LocalLit, b: LocalLit) -> Option<LocalLit> {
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
        let (p0, p1) = if a.node() > b.node() { (b, a) } else { (a, b) };
        self.table
            .get(Self::key(p0, p1))
            .map(|id| LocalLit::new(id, false))
    }

    /// `Abc_AigAnd`: lookup, else create.
    pub fn and(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        if let Some(l) = self.and_lookup(a, b) {
            return l;
        }
        let (p0, p1) = if a.node() > b.node() { (b, a) } else { (a, b) };
        let level = 1 + self.level(p0.node()).max(self.level(p1.node()));
        let id = self.push(Obj::And([p0, p1]), level);
        self.add_fanin_edge(id, p0);
        self.add_fanin_edge(id, p1);
        self.table.insert(Self::key(p0, p1), id);
        self.phase[id as usize] = self.phase_real(p0) & self.phase_real(p1);
        LocalLit::new(id, false)
    }

    /// The nodes of the cone in DFS order from the outputs: fanin 0 first, each node once
    /// (`Abc_NtkDfs`).
    #[must_use]
    pub fn dfs(&self) -> Vec<u32> {
        let mut seen = vec![false; self.objs.len()];
        let mut out = Vec::new();
        for k in 0..self.n_outputs {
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
    pub fn compute_levels(&mut self) -> u32 {
        for n in self.dfs() {
            if let Some(f) = self.fanins(n) {
                self.level[n as usize] = 1 + self.level(f[0].node()).max(self.level(f[1].node()));
            }
        }
        (0..self.n_outputs)
            .map(|k| self.level(self.output(k).node()))
            .max()
            .unwrap_or(0)
    }

    /// `Abc_NtkStartReverseLevels` with no allowed increase: the reverse levels of all nodes
    /// and the fixed largest level.
    pub fn start_reverse_levels(&mut self) {
        self.level_max = self.compute_levels();
        self.reverse = true;
        self.rlevel.fill(0);
        // ids are topological at the start: the reverse order visits fanouts first
        for id in (0..self.num_ids()).rev() {
            if self.is_and(id) {
                let r = self.fanouts[id as usize]
                    .iter()
                    .map(|&f| self.rlevel[f as usize])
                    .max()
                    .unwrap_or(0);
                self.rlevel[id as usize] = r + 1;
            }
        }
        self.levels_a.clear();
        self.levels_b.clear();
    }

    /// `Abc_ObjRequiredLevel`.
    #[must_use]
    pub fn required_level(&self, id: u32) -> i64 {
        i64::from(self.level_max) + 1 - i64::from(self.rlevel[id as usize])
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

    fn is_ci_or_const(&self, id: u32) -> bool {
        matches!(self.obj(id), Obj::Const | Obj::Input)
    }

    fn table_delete(&mut self, id: u32) {
        if let Obj::And(f) = self.obj(id) {
            self.table.remove(Self::key(f[0], f[1]));
        }
    }

    /// The nodes that `replace` and `delete_node` took out of the hash table since the last
    /// call, in order. A node pass that keeps cuts forgets the cuts of these nodes, as ABC does
    /// in `Abc_AigAndDelete`.
    pub fn take_unhashed(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.unhashed)
    }

    /// `Abc_NtkReassignIds`: the constant, the inputs, the outputs, then the nodes the outputs
    /// read in depth-first order get ids in that order. The fanins of a node are swapped when
    /// the new ids are not in order (`Abc_AigRehash`), the lists of fanouts keep their order, and
    /// the table is built again. Nodes no output reads are dropped.
    #[must_use]
    pub fn reassign_ids(&self) -> IncAig {
        let mut a = IncAig::new(self.n_inputs);
        let mut map = vec![u32::MAX; self.objs.len()];
        for id in 0..=self.n_inputs {
            map[id as usize] = id;
        }
        for &o in &self.outputs {
            let id = a.push(Obj::Output(LocalLit::FALSE), 0);
            a.outputs.push(id);
            a.n_outputs += 1;
            map[o as usize] = id;
        }
        let conv = |map: &[u32], l: LocalLit| LocalLit::new(map[l.node() as usize], l.is_compl());
        for n in self.dfs() {
            let Obj::And(f) = self.obj(n) else { continue };
            // `Abc_AigRehash`: the fanins are swapped when the new ids are not in order
            let (p0, p1) = (conv(&map, f[0]), conv(&map, f[1]));
            let (p0, p1) = if p0.node() > p1.node() {
                (p1, p0)
            } else {
                (p0, p1)
            };
            let id = a.push(Obj::And([p0, p1]), self.level[n as usize]);
            map[n as usize] = id;
        }
        for (old, &new) in map.iter().enumerate() {
            if new == u32::MAX {
                continue;
            }
            let (old, new) = (old, new as usize);
            if let Obj::Output(d) = self.objs[old] {
                a.objs[new] = Obj::Output(conv(&map, d));
            }
            a.fanouts[new] = self.fanouts[old]
                .iter()
                .filter(|&&x| map[x as usize] != u32::MAX)
                .map(|&x| map[x as usize])
                .collect();
            a.level[new] = self.level[old];
            a.rlevel[new] = self.rlevel[old];
            a.phase[new] = self.phase[old];
        }
        for id in 0..a.num_ids() {
            if let Obj::And(f) = a.objs[id as usize] {
                a.table.insert(Self::key(f[0], f[1]), id);
            }
        }
        a.level_max = self.level_max;
        a
    }

    /// `Abc_AigReplace`: the node `old` (a regular node with fanouts) is replaced by `new`
    /// everywhere; nodes that become equal to existing nodes are replaced in turn and the
    /// nodes without fanouts are deleted with their cones.
    pub fn replace(&mut self, old: u32, new: LocalLit, update_level: bool) {
        self.stack_old.push(old);
        self.stack_new.push(new);
        while let Some(o) = self.stack_old.pop() {
            let n = self.stack_new.pop().unwrap_or(LocalLit::FALSE);
            if self.num_fanouts(o) == 0 {
                continue;
            }
            self.replace_int(o, n, update_level);
        }
        if update_level {
            self.update_level_int();
            if self.reverse {
                self.update_level_r_int();
            }
        }
    }

    fn replace_int(&mut self, old: u32, new: LocalLit, update_level: bool) {
        let fanouts: Vec<u32> = self.fanouts[old as usize].to_vec();
        for fo in fanouts {
            if let Obj::Output(d) = self.obj(fo) {
                let f1 = new.node();
                if self.mark_b[f1 as usize] {
                    self.mark_b[f1 as usize] = false;
                    Self::remove_level(&mut self.levels_b, self.rlevel[f1 as usize], f1);
                }
                if update_level && self.reverse {
                    self.rlevel[f1 as usize] = self.rlevel[old as usize];
                    if !self.is_ci_or_const(f1) {
                        self.mark_b[f1 as usize] = true;
                        Self::push_level(&mut self.levels_b, self.rlevel[f1 as usize], f1);
                    }
                }
                // patch the driver: the new node takes the place, the edge phase is kept
                let nd = new.not_if(d.is_compl());
                self.objs[fo as usize] = Obj::Output(nd);
                self.remove_fanout(old, fo);
                self.fanouts[f1 as usize].push(fo);
                continue;
            }
            let Obj::And(f) = self.obj(fo) else {
                continue;
            };
            let i = usize::from(f[1].node() == old);
            let fanin1 = new.not_if(f[i].is_compl());
            let fanin2 = f[i ^ 1];
            if let Some(found) = self.and_lookup(fanin1, fanin2) {
                self.stack_old.push(fo);
                self.stack_new.push(found);
                continue;
            }
            // change the node in place
            if self.mark_a[fo as usize] {
                self.mark_a[fo as usize] = false;
                Self::remove_level(&mut self.levels_a, self.level[fo as usize], fo);
            }
            if self.mark_b[fo as usize] {
                self.mark_b[fo as usize] = false;
                Self::remove_level(&mut self.levels_b, self.rlevel[fo as usize], fo);
            }
            self.table_delete(fo);
            self.unhashed.push(fo);
            for fin in f {
                self.remove_fanout(fin.node(), fo);
            }
            let (p0, p1) = if fanin1.node() > fanin2.node() {
                (fanin2, fanin1)
            } else {
                (fanin1, fanin2)
            };
            self.objs[fo as usize] = Obj::And([p0, p1]);
            self.phase[fo as usize] = self.phase_real(p0) & self.phase_real(p1);
            self.add_fanin_edge(fo, p0);
            self.add_fanin_edge(fo, p1);
            self.level[fo as usize] = 1 + self.level(p0.node()).max(self.level(p1.node()));
            self.table.insert(Self::key(p0, p1), fo);
            if update_level {
                self.mark_a[fo as usize] = true;
                Self::push_level(&mut self.levels_a, self.level[fo as usize], fo);
                if self.reverse {
                    self.mark_b[fo as usize] = true;
                    Self::push_level(&mut self.levels_b, self.rlevel[fo as usize], fo);
                }
            }
        }
        if self.num_fanouts(old) == 0 {
            self.delete_node(old);
        }
    }

    /// `Abc_AigDeleteNode`: removes a node without fanouts and the nodes that lose their last
    /// fanout with it, unless the node is waiting to be replaced or is the replacement of one.
    pub fn delete_node(&mut self, id: u32) {
        // ABC shifts the later entries down and goes on at the next index, so an entry that
        // moves into the place of a removed one is not looked at: two entries for the same node
        // in a row leave the second in the stack (`Abc_AigDeleteNode`).
        let mut i = 0;
        while i < self.stack_old.len() {
            if self.stack_old[i] == id {
                self.stack_old.remove(i);
                self.stack_new.remove(i);
            }
            i += 1;
        }
        if self.stack_new.iter().any(|l| l.node() == id) {
            return;
        }
        let Obj::And(f) = self.obj(id) else {
            return;
        };
        self.table_delete(id);
        self.unhashed.push(id);
        if self.mark_a[id as usize] {
            self.mark_a[id as usize] = false;
            Self::remove_level(&mut self.levels_a, self.level[id as usize], id);
        }
        if self.mark_b[id as usize] {
            self.mark_b[id as usize] = false;
            Self::remove_level(&mut self.levels_b, self.rlevel[id as usize], id);
        }
        for fin in f {
            self.remove_fanout(fin.node(), id);
        }
        self.objs[id as usize] = Obj::Dead;
        for fin in f {
            let n = fin.node();
            if self.is_and(n) && self.num_fanouts(n) == 0 {
                self.delete_node(n);
            }
        }
    }

    fn update_level_int(&mut self) {
        let mut at = 0;
        while at < self.levels_a.len() {
            let row = std::mem::take(&mut self.levels_a[at]);
            for id in row.into_iter().flatten() {
                self.mark_a[id as usize] = false;
                let fos: Vec<u32> = self.fanouts[id as usize].to_vec();
                for fo in fos {
                    let Obj::And(f) = self.obj(fo) else {
                        continue;
                    };
                    let new = 1 + self.level(f[0].node()).max(self.level(f[1].node()));
                    if self.level[fo as usize] == new {
                        continue;
                    }
                    if self.mark_a[fo as usize] {
                        self.mark_a[fo as usize] = false;
                        Self::remove_level(&mut self.levels_a, self.level[fo as usize], fo);
                    }
                    self.level[fo as usize] = new;
                    self.mark_a[fo as usize] = true;
                    Self::push_level(&mut self.levels_a, new, fo);
                }
            }
            // entries added to this row while it was processed (a node whose level did not
            // grow above its row) are impossible: a fanout's new level is above the node's
            at += 1;
        }
        self.levels_a.clear();
    }

    fn update_level_r_int(&mut self) {
        let mut at = 0;
        while at < self.levels_b.len() {
            let row = std::mem::take(&mut self.levels_b[at]);
            for id in row.into_iter().flatten() {
                self.mark_b[id as usize] = false;
                let Obj::And(f) = self.obj(id) else {
                    continue;
                };
                for fin in f {
                    let n = fin.node();
                    if self.is_ci_or_const(n) {
                        continue;
                    }
                    let new = 1 + self.fanouts[n as usize]
                        .iter()
                        .map(|&x| self.rlevel[x as usize])
                        .max()
                        .unwrap_or(0);
                    if self.rlevel[n as usize] == new {
                        continue;
                    }
                    if self.mark_b[n as usize] {
                        self.mark_b[n as usize] = false;
                        Self::remove_level(&mut self.levels_b, self.rlevel[n as usize], n);
                    }
                    self.rlevel[n as usize] = new;
                    self.mark_b[n as usize] = true;
                    Self::push_level(&mut self.levels_b, new, n);
                }
            }
            at += 1;
        }
        self.levels_b.clear();
    }

    /// Starts a new traversal id (`Abc_NtkIncrementTravId`).
    pub fn next_trav(&mut self) {
        self.trav_id += 1;
    }

    /// Whether `id` carries the current traversal id.
    #[must_use]
    pub fn is_trav_current(&self, id: u32) -> bool {
        self.trav[id as usize] == self.trav_id
    }

    /// `Abc_NodeMffcLabelAig` with the fanin boundary of the rewriting: labels the nodes of the
    /// maximum fanout-free cone of `root` above `boundary` with the current traversal id and
    /// returns their number. The references of the boundary nodes are raised by one while the
    /// cone is dereferenced, so it stops there.
    pub fn mffc_label(&mut self, root: u32, boundary: &[u32]) -> u32 {
        let mut touched: Vec<u32> = Vec::new();
        for &b in boundary {
            self.delta[b as usize] += 1;
            touched.push(b);
        }
        let n = self.deref_label(root, &mut touched);
        for t in touched {
            self.delta[t as usize] = 0;
        }
        n
    }

    fn deref_label(&mut self, id: u32, touched: &mut Vec<u32>) -> u32 {
        self.trav[id as usize] = self.trav_id;
        let Obj::And(f) = self.obj(id) else {
            return 0;
        };
        let mut count = 1;
        for fin in f {
            let n = fin.node();
            self.delta[n as usize] -= 1;
            touched.push(n);
            let refs =
                i32::try_from(self.num_fanouts(n)).unwrap_or(i32::MAX) + self.delta[n as usize];
            if refs == 0 {
                count += self.deref_label(n, touched);
            }
        }
        count
    }
}
