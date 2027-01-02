//! `IncAig`: the mutable AIG that the tests read the ports against (feature `testing`; the one
//! network of the product is the stored Bit IR). The storage of the mutable AIG of the node passes: a table of objects, the fanout
//! lists (the order of insertion kept), the hash table of the AND nodes and the output slots.
//! It implements [`Storage`] and nothing else; the algorithms (hashed creation, `replace`,
//! `delete_node`, levels, MFFC, renumbering, the Aig package) are written once over [`Storage`]
//! in [`crate::algo`].
//!
//! Only AND gates in tag 0 are stored (a gate of another kind or tag is an assertion failure).
//! The constant is id 0 and the inputs are ids `1..=n`; the outputs are slots, not ids. The hash
//! table is a map from the two fanin literals, looked up and updated only, never iterated.

use crate::net::{Gate, Kind};
use crate::network::{Fanouts, Hashed, LocalLit, Network, OutSlot, Reader, Readers};
use crate::storage::{Aux, Obj, Prov, Special, Storage};
use crate::strash::StrashKey;
use craft_bit::fan::FanList;
use craft_bit::hash::HashTable;

/// The mutable AIG.
#[derive(Clone, Debug)]
pub struct IncAig {
    objs: Vec<Obj>,
    fanouts: Vec<FanList>,
    table: HashTable,
    n_inputs: u32,
    /// The driver of each output slot.
    outputs: Vec<LocalLit>,
    /// For each slot, the number of ids when it was made: ABC's AIG numbers the outputs among
    /// the nodes ([`Storage::abc_id`]). Not decreasing.
    out_at: Vec<u32>,
    aux: Aux,
}

/// The key of a gate of the network: an `IncAig` stores AND gates in tag 0.
#[inline]
fn key(k: &StrashKey) -> craft_bit::hash::Key {
    assert!(
        k.kind() == Kind::And && k.tag() == 0,
        "an IncAig stores AND gates in tag 0"
    );
    k.raw()
}

impl IncAig {
    /// The bytes of the structures of the network, by name, for the measurements of peak memory.
    #[must_use]
    pub fn footprint(&self) -> Vec<(&'static str, craft_bit::Bytes)> {
        use craft_bit::Bytes;
        let mut heap = Bytes::default();
        for f in &self.fanouts {
            heap += f.heap_bytes();
        }
        vec![
            ("objs", Bytes::of_vec(&self.objs)),
            ("fan_lists", Bytes::of_vec(&self.fanouts)),
            ("fan_heap", heap),
            ("table", self.table.bytes()),
            (
                "slots",
                Bytes::of_vec(&self.outputs) + Bytes::of_vec(&self.out_at),
            ),
            ("aux", self.aux.footprint()),
        ]
    }

    /// A network with the constant, `n_inputs` inputs and no output yet.
    #[must_use]
    pub fn new(n_inputs: u32) -> IncAig {
        let mut a = IncAig {
            objs: Vec::new(),
            fanouts: Vec::new(),
            table: HashTable::new(),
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

/// Conveniences of the tests.
impl IncAig {
    /// The drivers of the outputs.
    #[must_use]
    pub fn outputs(&self) -> Vec<LocalLit> {
        self.outputs.clone()
    }

    /// Input `i` as a literal.
    ///
    /// # Panics
    /// When `i` is not below the number of inputs.
    #[must_use]
    pub fn input(&self, i: u32) -> LocalLit {
        assert!(i < self.n_inputs, "input {i} of {}", self.n_inputs);
        LocalLit::new(1 + i, false)
    }

    /// `a & b`, hashed (`Abc_AigAnd`).
    pub fn and(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        crate::network::Build::and(self, a, b)
    }

    /// `a | b`.
    pub fn or(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        crate::network::Build::or(self, a, b)
    }

    /// `s ? t : f`.
    pub fn mux(&mut self, s: LocalLit, t: LocalLit, f: LocalLit) -> LocalLit {
        crate::network::Build::mux(self, s, t, f)
    }

    /// Adds an output driven by `l`.
    pub fn add_output(&mut self, l: LocalLit) {
        crate::network::Build::push_output(self, l);
    }

    /// The number of inputs.
    #[must_use]
    pub fn num_inputs(&self) -> u32 {
        self.n_inputs
    }

    /// The number of ids: the constant, the inputs and the gates made.
    #[must_use]
    pub fn num_nodes(&self) -> u32 {
        u32::try_from(self.objs.len()).unwrap_or(u32::MAX)
    }

    /// The live gates in id order, with their ids.
    pub fn gates(&self) -> impl Iterator<Item = (u32, crate::net::Gate)> + '_ {
        (0..self.num_nodes()).filter_map(|n| self.gate_of(n).map(|g| (n, g)))
    }

    /// The values of every output over the rows of the input words ([`crate::net::simulate`]).
    #[must_use]
    pub fn simulate(&self, inputs: &[Vec<u64>]) -> Vec<Vec<u64>> {
        crate::net::simulate(self, inputs)
    }

    /// The number of live AND gates.
    #[must_use]
    pub fn num_gates(&self) -> u32 {
        let n = self.objs.len();
        u32::try_from(
            (0..n)
                .filter(|&i| matches!(self.objs[i], Obj::And(_)))
                .count(),
        )
        .unwrap_or(u32::MAX)
    }

    /// A copy without the gates that no output reads (`Abc_AigCleanup`).
    #[must_use]
    pub fn cleanup_dangling(&self) -> IncAig {
        use crate::algo::Edit;
        let mut a = self.clone();
        a.cleanup();
        a
    }

    /// The network as an AIGER model ([`crate::plain::aig_of`]).
    ///
    /// # Panics
    /// When the network has too many gates to number.
    #[must_use]
    pub fn to_aig(&self) -> craft_aiger::Aig {
        match crate::plain::aig_of(self) {
            Ok(a) => a,
            Err(e) => panic!("{e}"),
        }
    }
}

impl Network for IncAig {
    /// One region: every node is in tag 0.
    #[inline]
    fn cut_tag(&self, _node: u32) -> u32 {
        0
    }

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
    fn fanouts(&self, node: u32) -> Readers<'_> {
        Readers::of(&self.fanouts[node as usize])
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
        self.table
            .get(&key.raw())
            .map(|id| LocalLit::new(id, false))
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
            + self.aux.ghosts_before(id)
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
        self.aux.reader_noted(of, reader, true);
        self.fanouts[of as usize].push(reader.pack());
    }

    #[inline]
    fn fanout_remove(&mut self, of: u32, reader: Reader) {
        self.aux.reader_noted(of, reader, false);
        self.fanouts[of as usize].remove_first(reader.pack());
    }

    #[inline]
    fn hash_insert(&mut self, k: &StrashKey, id: u32) {
        self.table.insert(key(k), id);
    }

    #[inline]
    fn hash_remove(&mut self, k: &StrashKey) {
        self.table.remove(&key(k));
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

    #[inline]
    fn set_slot_at(&mut self, slot: OutSlot, at: u32) {
        self.out_at[slot.0 as usize] = at;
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
            for p in &list {
                match Reader::unpack(p) {
                    Reader::Gate(g) if new_of[g as usize] != u32::MAX => {
                        self.fanouts[n as usize].push(Reader::Gate(new_of[g as usize]).pack());
                    }
                    Reader::Gate(_) => {}
                    Reader::Out(_) => self.fanouts[n as usize].push(p),
                }
            }
        }
        for d in &mut self.outputs {
            *d = conv(*d);
        }
        self.table = HashTable::new();
        for id in 0..bound {
            if let Obj::And([a, b]) = self.objs[id as usize] {
                self.table.insert(StrashKey::and(a, b, 0).raw(), id);
            }
        }
        // ABC's `Abc_NtkReassignIds` numbers the outputs right after the inputs
        self.out_at.fill(1 + self.n_inputs);
        self.aux.permute(new_of, bound);
        self.aux.topo = self.topological_in(0, bound);
    }

    fn hash_clear(&mut self) {
        self.table = HashTable::new();
    }
}
