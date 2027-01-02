//! The bit view of one module: the bit-level circuit that the Word IR ops compute, built on the
//! one logic network of the workspace, the stored Bit IR (a scratch module opened as a
//! [`craft_logic::BitNet`]) and read through the network traits, for the scan analysis.
//!
//! The ops that move or combine bits (`const`, `and`, `or`, `xor`, `not`, `extract`, `concat`,
//! `replicate`, `zext`, `sext`, `mux`) are expanded bit by bit; every other result (ports, state,
//! instance outputs, arithmetic, compares, shifts, `onehot_mux`) is one input of the network per
//! bit. The builder hashes its gates and folds constants (`craft_logic::fold_and`,
//! `craft_logic::fold_xor`), so a duplicate in the Word IR is one gate here. The view is read-only: nothing in the Word IR changes.
//!
//! The view adds to the network what the analysis needs and the network does not keep:
//!
//! - `readers`: the consumers of a node, by the polarity they read: each gate that has it as a
//!   fanin and each op that is not expanded and reads a value that carries it;
//! - `home`: the first Word value bit that carries a node, so a result can be read back with the
//!   Word evaluator;
//! - `leaves`: the value and bit of each input of the network.
//!
//! The tables are sized by the module's own values and bits.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_bit::flat::Serial;
use craft_bit::hash::HashTable;
use craft_bit::{BModuleId, BitIr, Lit};
pub use craft_logic::LocalLit as Sig;
use craft_logic::{BitNet, Fold, Gate, Kind, Network, fold_and, fold_xor};

use craft_word::{OpId, OpKind, ValueId, ValueRank, WModuleId, WordIr};

/// The network under construction: a scratch module of a Bit IR with its inputs first, so a node
/// number is the node of the module (node 0 the constant, `1..=n` the inputs, the gates in
/// creation order). Gates are made through the folds and the table of the key, as every network
/// of the workspace makes them.
struct Net {
    ir: Box<BitIr>,
    module: BModuleId,
    n_inputs: u32,
    table: HashTable,
    nodes: u32,
    /// The first error of the Bit IR (the node limit): the module has no scan view.
    failed: Option<Diagnostic>,
}

impl Net {
    fn new(n_inputs: u32) -> Net {
        let mut ir = Box::new(BitIr::new());
        let module = ir.add_module("scan");
        let mut failed = None;
        for i in 0..n_inputs {
            if let Err(d) = ir.add_input(module, "i", i) {
                failed.get_or_insert(d);
            }
        }
        Net {
            ir,
            module,
            n_inputs,
            table: HashTable::new(),
            nodes: 1 + n_inputs,
            failed,
        }
    }

    fn input(&self, i: u32) -> Sig {
        assert!(i < self.n_inputs, "input {i} of {}", self.n_inputs);
        Sig::new(1 + i, false)
    }

    fn make(&mut self, fold: Fold) -> Sig {
        match fold {
            Fold::Lit(l) => l,
            Fold::Gate { key, flip } => {
                if let Some(hit) = self.table.get(&key.raw()) {
                    return Sig::new(hit, flip);
                }
                if self.failed.is_some() {
                    return Sig::FALSE;
                }
                let [a, b] = key.fanins().map(|l| Lit::from_raw(l.raw()));
                let made = if key.kind() == Kind::Xor {
                    self.ir.xor(self.module, a, b, None)
                } else {
                    self.ir.and(self.module, a, b, None)
                };
                let lit = match made {
                    Ok(lit) => lit,
                    Err(d) => {
                        self.failed = Some(d);
                        return Sig::FALSE;
                    }
                };
                let node = lit.node().raw();
                assert_eq!(node, self.nodes, "gates are numbered in creation order");
                self.nodes += 1;
                self.table.insert(key.raw(), node);
                Sig::new(node, flip)
            }
        }
    }

    fn and(&mut self, a: Sig, b: Sig) -> Sig {
        self.make(fold_and(a, b, 0))
    }

    fn xor(&mut self, a: Sig, b: Sig) -> Sig {
        self.make(fold_xor(a, b, 0))
    }

    fn or(&mut self, a: Sig, b: Sig) -> Sig {
        self.and(a.not(), b.not()).not()
    }

    fn mux(&mut self, s: Sig, t: Sig, f: Sig) -> Sig {
        let on = self.and(s, t);
        let off = self.and(s.not(), f);
        self.or(on, off)
    }

    /// The gates, read through the traits of the network: the module opened as a session.
    ///
    /// # Errors
    /// The error of the Bit IR that stopped the build (the node limit), or of the open.
    fn gates(self) -> Result<Vec<Gate>, Diagnostic> {
        let Net {
            ir,
            module,
            n_inputs,
            nodes,
            failed,
            ..
        } = self;
        if let Some(d) = failed {
            return Err(d);
        }
        let (net, _) = BitNet::open_scratch(ir, module, &Serial)?;
        // every gate of the builder is one of the session: they are hashed and folded on
        // creation, so the open merges and deletes nothing
        assert_eq!(
            net.num_ids(),
            nodes,
            "the session has the nodes of the builder"
        );
        let mut gates = Vec::with_capacity((nodes - 1 - n_inputs) as usize);
        for n in 1 + n_inputs..nodes {
            let Some(g) = net.gate_of(n) else {
                panic!("node {n} after the inputs is not a gate of the module");
            };
            gates.push(g);
        }
        Ok(gates)
    }
}

/// The node of a signal as an index.
pub trait SigExt {
    /// The node, as an index.
    fn index(self) -> usize;
}

impl SigExt for Sig {
    fn index(self) -> usize {
        self.node() as usize
    }
}

/// The signal of node `n` with polarity `inverted`.
#[must_use]
pub fn sig(n: usize, inverted: bool) -> Sig {
    Sig::new(u32::try_from(n).unwrap_or(u32::MAX >> 1), inverted)
}

/// The Word value bit that carries a node: the value, its bit, and whether the value bit is the
/// complement of the node.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Home {
    /// The value.
    pub value: ValueId,
    /// The bit.
    pub bit: u32,
    /// Whether the value bit is the complement of the node.
    pub inverted: bool,
}

/// The network of one module with its readers and homes.
#[derive(Clone, Debug)]
pub struct Aig {
    n_inputs: u32,
    gates: Vec<Gate>,
    leaves: Vec<(ValueId, u32)>,
    home: BTreeMap<u32, Home>,
    readers: Vec<[u32; 2]>,
}

impl Aig {
    /// The number of inputs of the network.
    #[must_use]
    pub fn num_inputs(&self) -> u32 {
        self.n_inputs
    }

    /// The value and bit of each input of the network, in input order.
    #[must_use]
    pub fn leaves(&self) -> &[(ValueId, u32)] {
        &self.leaves
    }

    /// The number of nodes, the constant and the inputs included.
    #[must_use]
    pub fn len(&self) -> usize {
        1 + self.n_inputs as usize + self.gates.len()
    }

    /// Whether the network has no gate and no input.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() <= 1
    }

    /// The gate of `node`, `None` for the constant and an input.
    #[must_use]
    pub fn gate(&self, node: usize) -> Option<&Gate> {
        let at = node.checked_sub(1 + self.n_inputs as usize)?;
        self.gates.get(at)
    }

    /// The fanins of the AND gate of `node`.
    #[must_use]
    pub fn and_fanins(&self, node: usize) -> Option<[Sig; 2]> {
        self.gate(node)
            .filter(|g| g.kind == Kind::And)
            .map(|g| g.fanins)
    }

    /// The fanins of the AND gate of `s`, or `None` for any other node.
    #[must_use]
    pub fn fanins(&self, s: Sig) -> Option<[Sig; 2]> {
        self.and_fanins(s.index())
    }

    /// How many consumers read the node of `s`.
    #[must_use]
    pub fn readers(&self, s: Sig) -> u32 {
        self.readers
            .get(s.index())
            .map_or(0, |r| r[0].saturating_add(r[1]))
    }

    /// How many consumers read `s` with its polarity (a read of its complement does not count).
    #[must_use]
    pub fn readers_of(&self, s: Sig) -> u32 {
        self.readers
            .get(s.index())
            .map_or(0, |r| r[usize::from(s.is_compl())])
    }

    /// The Word value bit that carries the node of `s`, if one does.
    #[must_use]
    pub fn home(&self, s: Sig) -> Option<Home> {
        self.home.get(&s.node()).copied()
    }
}

/// Whether the view expands ops of this kind.
fn expanded(k: OpKind) -> bool {
    matches!(
        k,
        OpKind::Const
            | OpKind::And
            | OpKind::Or
            | OpKind::Xor
            | OpKind::Not
            | OpKind::Extract
            | OpKind::Concat
            | OpKind::Replicate
            | OpKind::Zext
            | OpKind::Sext
            | OpKind::Mux
    )
}

/// The builder: the network and the bits of each value made so far.
struct Builder<'a> {
    ir: &'a WordIr,
    net: Net,
    rank: ValueRank,
    bits: Vec<Option<Vec<Sig>>>,
    /// The first input of each value that is not expanded, by rank.
    first_input: Vec<u32>,
    /// The signals that ops which are not expanded read.
    reads: Vec<Sig>,
    home: BTreeMap<u32, Home>,
}

impl Builder<'_> {
    /// The bits of `v`, least significant first; a value that is not expanded is inputs.
    fn bits_of(&mut self, v: ValueId) -> Vec<Sig> {
        let slot = self.rank.rank(v.raw()).map(|r| r as usize);
        if let Some(b) = slot.and_then(|r| self.bits[r].as_ref()) {
            return b.clone();
        }
        let w = self.ir.value_width(v);
        let base = slot.map_or(0, |r| self.first_input[r]);
        // A value that nothing in the module defines (a cycle) has no inputs; it reads as 0.
        (0..w)
            .map(|i| {
                if slot.is_some() && base + i < self.net.n_inputs {
                    self.net.input(base + i)
                } else {
                    Sig::FALSE
                }
            })
            .collect()
    }

    fn store(&mut self, v: ValueId, bits: Vec<Sig>) {
        for (i, s) in bits.iter().enumerate() {
            if s.node() != 0 {
                self.home.entry(s.node()).or_insert(Home {
                    value: v,
                    bit: u32::try_from(i).unwrap_or(u32::MAX),
                    inverted: s.is_compl(),
                });
            }
        }
        if let Some(r) = self.rank.rank(v.raw()) {
            self.bits[r as usize] = Some(bits);
        }
    }

    fn fold(&mut self, kind: OpKind, args: &[ValueId]) -> Vec<Sig> {
        let mut acc = self.bits_of(args[0]);
        for a in &args[1..] {
            let b = self.bits_of(*a);
            for (x, y) in acc.iter_mut().zip(b) {
                *x = match kind {
                    OpKind::And => self.net.and(*x, y),
                    OpKind::Or => self.net.or(*x, y),
                    _ => self.net.xor(*x, y),
                };
            }
        }
        acc
    }

    /// The bits of the expanded op `op`.
    fn expand(&mut self, op: OpId) -> Vec<Sig> {
        let ir = self.ir;
        let args = ir.op_args(op);
        let w = ir.value_width(ValueId::new(ir.op_results(op).start));
        match ir.op_kind(op) {
            OpKind::Const => {
                let c = ir.const_bits(op);
                (0..w)
                    .map(|i| if c.bit(i) { Sig::TRUE } else { Sig::FALSE })
                    .collect()
            }
            k @ (OpKind::And | OpKind::Or | OpKind::Xor) => self.fold(k, &args),
            OpKind::Not => self.bits_of(args[0]).into_iter().map(Sig::not).collect(),
            OpKind::Extract => {
                let low = ir.op_attr(op)[0] as usize;
                self.bits_of(args[0])[low..low + w as usize].to_vec()
            }
            OpKind::Concat => {
                let mut out = Vec::with_capacity(w as usize);
                for a in args.iter().rev() {
                    out.extend(self.bits_of(*a));
                }
                out
            }
            OpKind::Replicate => {
                let one = self.bits_of(args[0]);
                (0..w as usize).map(|i| one[i % one.len()]).collect()
            }
            k @ (OpKind::Zext | OpKind::Sext) => {
                let mut out = self.bits_of(args[0]);
                let fill = match (k, out.last()) {
                    (OpKind::Sext, Some(s)) => *s,
                    _ => Sig::FALSE,
                };
                out.resize(w as usize, fill);
                out
            }
            _ => {
                let sel = self.bits_of(args[0])[0];
                let t = self.bits_of(args[1]);
                let f = self.bits_of(args[2]);
                t.into_iter()
                    .zip(f)
                    .map(|(t, f)| self.net.mux(sel, t, f))
                    .collect()
            }
        }
    }

    /// An op that is not expanded reads every bit of its operands.
    fn read_all(&mut self, args: &[ValueId]) {
        for a in args {
            let bits = self.bits_of(*a);
            self.reads.extend(bits);
        }
    }
}

/// The graph of module `m` of `ir`, built in the topological order of its ops.
///
/// # Errors
/// The error of the Bit IR when the module has more nodes than it holds.
pub fn build(ir: &WordIr, m: WModuleId) -> Result<Aig, Diagnostic> {
    let order = ir.topological_order(m);
    let rank = ValueRank::of_results(ir, &order);
    // The inputs of the network: every bit of every result of an op that is not expanded.
    let mut leaves: Vec<(ValueId, u32)> = Vec::new();
    let mut first_input = vec![0u32; rank.len()];
    for op in &order {
        if expanded(ir.op_kind(*op)) {
            continue;
        }
        for r in ir.op_results(*op) {
            let v = ValueId::new(r);
            if let Some(k) = rank.rank(r) {
                first_input[k as usize] = u32::try_from(leaves.len()).unwrap_or(u32::MAX);
            }
            leaves.extend((0..ir.value_width(v)).map(|i| (v, i)));
        }
    }
    let n_inputs = u32::try_from(leaves.len()).unwrap_or(u32::MAX);
    let mut home = BTreeMap::new();
    for (i, (v, b)) in leaves.iter().enumerate() {
        home.insert(
            1 + u32::try_from(i).unwrap_or(u32::MAX),
            Home {
                value: *v,
                bit: *b,
                inverted: false,
            },
        );
    }
    let mut b = Builder {
        ir,
        net: Net::new(n_inputs),
        bits: vec![None; rank.len()],
        rank,
        first_input,
        reads: Vec::new(),
        home,
    };
    for op in order {
        if expanded(ir.op_kind(op)) {
            let bits = b.expand(op);
            if let Some(v) = ir.op_results(op).next() {
                b.store(ValueId::new(v), bits);
            }
        } else {
            let args = ir.op_args(op);
            b.read_all(&args);
        }
    }
    let n_inputs = b.net.n_inputs;
    let gates = b.net.gates()?;
    let nodes = 1 + n_inputs as usize + gates.len();
    let mut readers = vec![[0u32; 2]; nodes];
    for g in &gates {
        for f in g.fanins {
            readers[f.index()][usize::from(f.is_compl())] += 1;
        }
    }
    for s in &b.reads {
        readers[s.index()][usize::from(s.is_compl())] += 1;
    }
    Ok(Aig {
        n_inputs,
        gates,
        leaves,
        home: b.home,
        readers,
    })
}
