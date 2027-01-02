//! A builder of small networks with XOR gates and region tags, for the tests that need what the
//! `IncAig` does not hold: a scratch module of a Bit IR with its inputs first, gates made through
//! the folds and the table of the key (so a gate is made once, as every network of the crate makes
//! its gates), outputs, and the module opened as a session ([`Mod::net`]) that the algorithms and
//! the oracles (`simulate`, `isomorphic`, the miter) read through the traits.

#![allow(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use craft_bit::flat::Serial;
use craft_bit::hash::HashTable;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::DpRegionId;
use craft_logic::{BitNet, Fold, Kind, LocalLit, Network, fold_and, fold_and_two_level, fold_xor};

/// The module under construction. Node 0 is the constant, `1..=n` the inputs, the gates follow in
/// creation order, so a node number of a literal it returns is the local id in the session.
pub(crate) struct Mod {
    pub(crate) ir: Box<BitIr>,
    pub(crate) m: BModuleId,
    n_inputs: u32,
    table: HashTable,
    nodes: u32,
    outputs: u32,
    two_level: bool,
}

impl Mod {
    pub(crate) fn new(n_inputs: u32) -> Mod {
        let mut ir = Box::new(BitIr::new());
        let m = ir.add_module("m");
        for i in 0..n_inputs {
            ir.add_input(m, "i", i).unwrap();
        }
        Mod {
            ir,
            m,
            n_inputs,
            table: HashTable::new(),
            nodes: 1 + n_inputs,
            outputs: 0,
            two_level: false,
        }
    }

    /// The two-level identities of `fold_and_two_level` on for the gates made from now on.
    #[must_use]
    pub(crate) fn with_two_level(mut self, on: bool) -> Mod {
        self.two_level = on;
        self
    }

    pub(crate) fn input(&self, i: u32) -> LocalLit {
        assert!(i < self.n_inputs, "input {i} of {}", self.n_inputs);
        LocalLit::new(1 + i, false)
    }

    fn make(&mut self, fold: Fold) -> LocalLit {
        match fold {
            Fold::Lit(l) => l,
            Fold::Gate { key, flip } => {
                if let Some(hit) = self.table.get(&key.raw()) {
                    return LocalLit::new(hit, flip);
                }
                let [a, b] = key.fanins().map(|l| Lit::from_raw(l.raw()));
                let dp = (key.tag() > 0).then(|| DpRegionId::new(key.tag() - 1));
                let lit = if key.kind() == Kind::Xor {
                    self.ir.xor(self.m, a, b, dp)
                } else {
                    self.ir.and(self.m, a, b, dp)
                }
                .unwrap();
                let node = lit.node().raw();
                assert_eq!(node, self.nodes, "gates are numbered in creation order");
                self.nodes += 1;
                self.table.insert(key.raw(), node);
                LocalLit::new(node, flip)
            }
        }
    }

    pub(crate) fn and(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        self.and_tagged(a, b, 0)
    }

    pub(crate) fn and_tagged(&mut self, a: LocalLit, b: LocalLit, tag: u32) -> LocalLit {
        let fold = if self.two_level {
            let net = self.net();
            fold_and_two_level(a, b, tag, &|n| {
                net.gate_of(n)
                    .filter(|g| g.kind == Kind::And)
                    .map(|g| g.fanins)
            })
        } else {
            fold_and(a, b, tag)
        };
        self.make(fold)
    }

    pub(crate) fn xor(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        self.xor_tagged(a, b, 0)
    }

    pub(crate) fn xor_tagged(&mut self, a: LocalLit, b: LocalLit, tag: u32) -> LocalLit {
        self.make(fold_xor(a, b, tag))
    }

    pub(crate) fn or(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        self.and(a.not(), b.not()).not()
    }

    pub(crate) fn add_output(&mut self, l: LocalLit) {
        self.ir
            .add_output(self.m, "o", self.outputs, Lit::from_raw(l.raw()))
            .unwrap();
        self.outputs += 1;
    }

    /// The module as a scratch session on a copy of the IR.
    pub(crate) fn net(&self) -> BitNet<Box<BitIr>> {
        BitNet::open_scratch(Box::new((*self.ir).clone()), self.m, &Serial)
            .unwrap()
            .0
    }

    /// The values of every output over the rows of the input words ([`craft_logic::simulate`]).
    pub(crate) fn simulate(&self, rows: &[Vec<u64>]) -> Vec<Vec<u64>> {
        craft_logic::simulate(&self.net(), rows)
    }
}
