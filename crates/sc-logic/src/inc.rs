//! `IncAig`: the storage of the mutable AIG of the node passes: a table of objects, the fanout
//! lists (the order of insertion kept), the hash table of the AND nodes and the output list.
//! It implements [`Storage`] and nothing else; the algorithms (hashed creation, `replace`,
//! `delete_node`, levels, MFFC, renumbering, the Aig package) are written once over [`Storage`]
//! in [`crate::algo`].
//!
//! The hash table is a map from the two fanin literals, looked up and updated only, never
//! iterated.

use crate::algo::AigOps;
use crate::network::LocalLit;
use crate::storage::{Aux, Obj, Storage};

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
    #[inline]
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
    #[inline]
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
    #[inline]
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

    #[inline]
    fn start(&self, key: u64) -> usize {
        let h = key.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        (h >> 32) as usize & (self.slots.len() - 1)
    }

    #[inline]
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

    #[inline]
    fn get(&self, key: u64) -> Option<u32> {
        self.find(key).map(|i| self.slots[i].1)
    }

    #[inline]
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

    #[inline]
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
    table: PairTable,
    n_inputs: u32,
    outputs: Vec<u32>,
    aux: Aux,
}

#[inline]
fn key(a: LocalLit, b: LocalLit) -> u64 {
    (u64::from(a.raw()) << 32) | u64::from(b.raw())
}

impl IncAig {
    /// A network with the constant, `n_inputs` inputs and no output yet.
    #[must_use]
    pub fn new(n_inputs: u32) -> IncAig {
        let mut a = IncAig {
            objs: Vec::new(),
            fanouts: Vec::new(),
            table: PairTable::new(),
            n_inputs,
            outputs: Vec::new(),
            aux: Aux::new(),
        };
        a.alloc(Obj::Const, 0);
        for _ in 0..n_inputs {
            a.alloc(Obj::Input, 0);
        }
        a
    }
}

impl Storage for IncAig {
    #[inline]
    fn aux(&self) -> &Aux {
        &self.aux
    }

    #[inline]
    fn aux_mut(&mut self) -> &mut Aux {
        &mut self.aux
    }

    #[inline]
    fn empty(n_inputs: u32) -> IncAig {
        IncAig::new(n_inputs)
    }

    #[inline]
    fn inputs(&self) -> u32 {
        self.n_inputs
    }

    #[inline]
    fn num_ids(&self) -> u32 {
        u32::try_from(self.objs.len()).unwrap_or(u32::MAX)
    }

    #[inline]
    fn obj(&self, id: u32) -> Obj {
        self.objs.get(id as usize).copied().unwrap_or(Obj::Dead)
    }

    #[inline]
    fn set_obj(&mut self, id: u32, o: Obj) {
        self.objs[id as usize] = o;
    }

    #[inline]
    fn push_obj(&mut self, o: Obj) -> u32 {
        let id = u32::try_from(self.objs.len()).unwrap_or(u32::MAX);
        self.objs.push(o);
        self.fanouts.push(FanList::default());
        id
    }

    #[inline]
    fn fanouts(&self, id: u32) -> &[u32] {
        &self.fanouts[id as usize]
    }

    #[inline]
    fn fanout_push(&mut self, of: u32, who: u32) {
        self.fanouts[of as usize].push(who);
    }

    #[inline]
    fn fanout_remove(&mut self, of: u32, who: u32) {
        self.fanouts[of as usize].remove_first(who);
    }

    #[inline]
    fn table_get(&self, a: LocalLit, b: LocalLit) -> Option<u32> {
        self.table.get(key(a, b))
    }

    #[inline]
    fn table_insert(&mut self, a: LocalLit, b: LocalLit, id: u32) {
        self.table.insert(key(a, b), id);
    }

    #[inline]
    fn table_remove(&mut self, a: LocalLit, b: LocalLit) {
        self.table.remove(key(a, b));
    }

    #[inline]
    fn output_ids(&self) -> &[u32] {
        &self.outputs
    }

    #[inline]
    fn output_push(&mut self, id: u32) {
        self.outputs.push(id);
    }
}
