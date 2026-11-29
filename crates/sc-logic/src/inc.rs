//! `IncAig`: the storage of the mutable AIG of the node passes: a table of objects, the fanout
//! lists (the order of insertion kept), the hash table of the AND nodes and the output slots.
//! It implements [`Storage`] and nothing else; the algorithms (hashed creation, `replace`,
//! `delete_node`, levels, MFFC, renumbering, the Aig package) are written once over [`Storage`]
//! in [`crate::algo`].
//!
//! Only AND gates in tag 0 are stored (a gate of another kind or tag is an assertion failure).
//! The constant is id 0 and the inputs are ids `1..=n`; the outputs are slots, not ids. The hash
//! table is a map from the two fanin literals, looked up and updated only, never iterated.

use crate::net::{Gate, Kind};
use crate::network::{Fanouts, Hashed, LocalLit, Network, OutSlot, Reader};
use crate::storage::{Aux, Obj, Prov, Special, Storage};
use crate::strash::StrashKey;

/// The fanouts of a node, in list order. Most nodes have three or fewer, which stay inline (no
/// allocation per node); a longer list lives in `heap` as a whole, so the list is always one
/// slice.
#[derive(Clone, Debug)]
struct FanList {
    len: u32,
    inline: [Reader; 3],
    heap: Vec<Reader>,
}

impl FanList {
    #[inline]
    fn push(&mut self, x: Reader) {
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
    fn remove_first(&mut self, x: Reader) {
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

impl Default for FanList {
    fn default() -> FanList {
        FanList {
            len: 0,
            inline: [Reader::Gate(0); 3],
            heap: Vec::new(),
        }
    }
}

impl std::ops::Deref for FanList {
    type Target = [Reader];
    #[inline]
    fn deref(&self) -> &[Reader] {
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
    /// The driver of each output slot.
    outputs: Vec<LocalLit>,
    /// For each slot, the number of ids when it was made: ABC's AIG numbers the outputs among
    /// the nodes ([`Storage::abc_id`]). Not decreasing.
    out_at: Vec<u32>,
    aux: Aux,
}

/// The table key of a key of the network: the two fanin literals.
#[inline]
fn pair(key: &StrashKey) -> u64 {
    assert!(
        key.kind() == Kind::And && key.tag() == 0,
        "an IncAig stores AND gates in tag 0"
    );
    let [a, b] = key.fanins();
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
            out_at: Vec::new(),
            aux: Aux::new(),
        };
        a.node(Obj::Const);
        for _ in 0..n_inputs {
            a.node(Obj::Input);
        }
        a
    }

    #[inline]
    fn node(&mut self, o: Obj) -> u32 {
        let id = u32::try_from(self.objs.len()).unwrap_or(u32::MAX);
        self.objs.push(o);
        self.fanouts.push(FanList::default());
        self.aux.push();
        id
    }
}

impl Network for IncAig {
    #[inline]
    fn num_inputs(&self) -> u32 {
        self.n_inputs
    }

    #[inline]
    fn num_ids(&self) -> u32 {
        u32::try_from(self.objs.len()).unwrap_or(u32::MAX)
    }

    #[inline]
    fn gate_of(&self, node: u32) -> Option<Gate> {
        match self.obj(node) {
            Obj::And(fanins) => Some(Gate {
                kind: Kind::And,
                fanins,
                tag: 0,
            }),
            _ => None,
        }
    }

    #[inline]
    fn num_outputs(&self) -> u32 {
        u32::try_from(self.outputs.len()).unwrap_or(u32::MAX)
    }

    #[inline]
    fn output(&self, k: u32) -> LocalLit {
        self.outputs[k as usize]
    }
}

impl Fanouts for IncAig {
    #[inline]
    fn fanouts(&self, node: u32) -> &[Reader] {
        &self.fanouts[node as usize]
    }

    #[inline]
    fn level(&self, node: u32) -> u32 {
        self.aux.level[node as usize]
    }
}

impl Hashed for IncAig {
    #[inline]
    fn hash_lookup(&self, key: &StrashKey) -> Option<LocalLit> {
        // a gate of another kind or tag is not in the table
        if key.kind() != Kind::And || key.tag() != 0 {
            return None;
        }
        self.table.get(pair(key)).map(|id| LocalLit::new(id, false))
    }
}

impl Storage for IncAig {
    type Scratch = IncAig;

    #[inline]
    fn aux(&self) -> &Aux {
        &self.aux
    }

    #[inline]
    fn aux_mut(&mut self) -> &mut Aux {
        &mut self.aux
    }

    #[inline]
    fn input_node(&self, i: u32) -> u32 {
        1 + i
    }

    #[inline]
    fn obj(&self, id: u32) -> Obj {
        self.objs.get(id as usize).copied().unwrap_or(Obj::Dead)
    }

    #[inline]
    fn abc_id(&self, id: u32) -> u32 {
        id + u32::try_from(self.out_at.partition_point(|&p| p <= id)).unwrap_or(u32::MAX)
    }

    #[inline]
    fn prov(&self, _id: u32) -> Prov {
        Prov::default()
    }

    #[inline]
    fn push_gate(&mut self, kind: Kind, fanins: [LocalLit; 2], prov: Prov) -> u32 {
        assert!(
            kind == Kind::And && prov == Prov::default(),
            "an IncAig stores AND gates in tag 0"
        );
        self.node(Obj::And(fanins))
    }

    #[inline]
    fn set_gate(&mut self, id: u32, fanins: [LocalLit; 2]) {
        self.objs[id as usize] = Obj::And(fanins);
    }

    #[inline]
    fn set_state(&mut self, id: u32, state: Special) {
        self.objs[id as usize] = match state {
            Special::Buf(l) => Obj::Buf(l),
            Special::Float { buf } => Obj::Float { buf },
            Special::Dead => Obj::Dead,
        };
    }

    #[inline]
    fn fanout_push(&mut self, of: u32, reader: Reader) {
        self.fanouts[of as usize].push(reader);
    }

    #[inline]
    fn fanout_remove(&mut self, of: u32, reader: Reader) {
        self.fanouts[of as usize].remove_first(reader);
    }

    #[inline]
    fn hash_insert(&mut self, key: &StrashKey, id: u32) {
        self.table.insert(pair(key), id);
    }

    #[inline]
    fn hash_remove(&mut self, key: &StrashKey) {
        self.table.remove(pair(key));
    }

    #[inline]
    fn push_slot(&mut self, driver: LocalLit) -> OutSlot {
        self.outputs.push(driver);
        self.out_at.push(self.num_ids());
        OutSlot(u32::try_from(self.outputs.len() - 1).unwrap_or(u32::MAX))
    }

    #[inline]
    fn set_driver(&mut self, slot: OutSlot, driver: LocalLit) {
        self.outputs[slot.0 as usize] = driver;
    }

    fn permute(&mut self, new_of: &[u32], bound: u32) {
        let conv = |l: LocalLit| LocalLit::new(new_of[l.node() as usize], l.is_compl());
        let old_objs = std::mem::replace(&mut self.objs, vec![Obj::Dead; bound as usize]);
        let mut old_fan =
            std::mem::replace(&mut self.fanouts, vec![FanList::default(); bound as usize]);
        for (o, &n) in new_of.iter().enumerate() {
            if n == u32::MAX {
                continue;
            }
            self.objs[n as usize] = match old_objs[o] {
                Obj::And([a, b]) => {
                    let (p0, p1) = (conv(a), conv(b));
                    Obj::And(if p0.node() > p1.node() {
                        [p1, p0]
                    } else {
                        [p0, p1]
                    })
                }
                Obj::Buf(l) => Obj::Buf(conv(l)),
                other => other,
            };
            let list = std::mem::take(&mut old_fan[o]);
            for &r in &*list {
                match r {
                    Reader::Gate(g) if new_of[g as usize] != u32::MAX => {
                        self.fanouts[n as usize].push(Reader::Gate(new_of[g as usize]));
                    }
                    Reader::Gate(_) => {}
                    Reader::Out(_) => self.fanouts[n as usize].push(r),
                }
            }
        }
        for d in &mut self.outputs {
            *d = conv(*d);
        }
        self.table = PairTable::new();
        for id in 0..bound {
            if let Obj::And([a, b]) = self.objs[id as usize] {
                self.table.insert(pair(&StrashKey::and(a, b, 0)), id);
            }
        }
        // ABC's `Abc_NtkReassignIds` numbers the outputs right after the inputs
        self.out_at.fill(1 + self.n_inputs);
        self.aux.permute(new_of, bound);
    }

    fn begin_rebuild(&self) -> IncAig {
        let mut fresh = IncAig::new(self.n_inputs);
        for i in 0..self.n_inputs {
            fresh.aux.level[(1 + i) as usize] = self.aux.level[(1 + i) as usize];
        }
        fresh
    }

    fn commit_rebuild(&mut self, built: IncAig) {
        *self = built;
    }
}
