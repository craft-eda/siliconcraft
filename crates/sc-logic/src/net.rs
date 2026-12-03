//! The XAG: AND and XOR gates with complemented edges, hashed when a gate is made.
//!
//! Source: mockturtle `include/mockturtle/networks/xag.hpp` (`xag_network`, `create_and`,
//! `create_xor`) and `algorithms/cleanup.hpp` (`cleanup_dangling`), `lsils/mockturtle` at
//! `a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7`; ABC `src/aig/gia/giaHash.c` (`Gia_ManHashAnd`,
//! `Gia_ManHashXorReal`) and `src/base/abci/abcStrash.c` (`Abc_NtkStrash`: the network is built
//! again from the outputs through the hashing builders, so only what an output reads is kept),
//! `YosysHQ/abc` at `6c5104934c90eb3cdef9ea063318f7588908a185`. The folds and the key are in
//! [`crate::strash`].
//!
//! Layout: node 0 is the constant 0, nodes `1..=n` the inputs and the gates follow in creation
//! order. A gate reads only lower nodes, so the node number is a topological order and the IDs
//! are dense. The same calls give the same network.
//!
//! Restructured against the sources: one table keyed by the normalised gate instead of an
//! intrusive table or a node map; a gate kind (AND or XOR) in the row; `cleanup_dangling` and
//! `Abc_NtkStrash` are the one function [`Xag::cleanup_dangling`] (a rebuild from the outputs
//! through the builders). The XOR is not an ABC object in `Abc_Ntk` (`strash` makes three ANDs);
//! [`Xag::recover_xors`] makes it again from the shape.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use sc_aiger::{Aig, AigAnd};

use crate::network::LocalLit;
use crate::strash::{Fold, fold_and, fold_and_two_level, fold_xor, xor_shape};
use sc_bit::hash::HashTable;

/// The kind of a gate.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub enum Kind {
    /// `a & b`.
    And,
    /// `a ^ b`, stored with uncomplemented operands.
    Xor,
}

/// A gate: its kind, its operands in literal order and its tag.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct Gate {
    /// The kind.
    pub kind: Kind,
    /// The operands, `fanins[0] <= fanins[1]`.
    pub fanins: [LocalLit; 2],
    /// The tag it hashes in (0 for none).
    pub tag: u32,
}

/// Why a file is not a combinational network.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetError(pub String);

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NetError {}

/// The price of a 2-input AND and of a 2-input XOR, in any unit.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Prices {
    /// An AND.
    pub and2: f64,
    /// An XOR.
    pub xor2: f64,
}

impl Prices {
    /// One for each: a gate count.
    #[must_use]
    pub const fn unit() -> Prices {
        Prices {
            and2: 1.0,
            xor2: 1.0,
        }
    }
}

/// An XAG with complemented edges and structural hashing on creation.
#[derive(Clone, Debug)]
pub struct Xag {
    n_inputs: u32,
    gates: Vec<Gate>,
    outputs: Vec<LocalLit>,
    table: HashTable,
    two_level: bool,
}

impl Xag {
    /// A network with `n_inputs` inputs and no gate or output. The two-level identities of
    /// [`fold_and_two_level`] are off, as in the `strash` command of ABC and in mockturtle.
    #[must_use]
    pub fn new(n_inputs: u32) -> Xag {
        Xag {
            n_inputs,
            gates: Vec::new(),
            outputs: Vec::new(),
            table: HashTable::new(),
            two_level: false,
        }
    }

    /// A read-only copy of a network as plain arrays: the constant, `n_inputs` inputs and `gates`
    /// in the order given, which must be a topological order. Nothing is hashed or merged (no
    /// table, no outputs), so the numbering is the caller's. The sweeps read the network they
    /// rebuild in place through it ([`crate::sweep::Snapshot`]).
    pub(crate) fn from_gates(n_inputs: u32, gates: Vec<Gate>) -> Xag {
        Xag {
            n_inputs,
            gates,
            outputs: Vec::new(),
            table: HashTable::new(),
            two_level: false,
        }
    }

    /// The same network with the two-level identities on or off for the gates made from now on.
    #[must_use]
    pub fn with_two_level(mut self, on: bool) -> Xag {
        self.two_level = on;
        self
    }

    /// The number of inputs.
    #[must_use]
    pub fn num_inputs(&self) -> u32 {
        self.n_inputs
    }

    /// The number of gates.
    #[must_use]
    pub fn num_gates(&self) -> u32 {
        u32::try_from(self.gates.len()).unwrap_or(u32::MAX)
    }

    /// The number of nodes: the constant, the inputs and the gates. Node numbers are below it.
    #[must_use]
    pub fn num_nodes(&self) -> u32 {
        1 + self.n_inputs + self.num_gates()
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

    /// The gate of `node`, `None` for the constant and the inputs.
    #[must_use]
    pub fn gate(&self, node: u32) -> Option<&Gate> {
        let at = node.checked_sub(1 + self.n_inputs)?;
        self.gates.get(at as usize)
    }

    /// The gates in node order, which is a topological order, with their node numbers.
    pub fn gates(&self) -> impl Iterator<Item = (u32, &Gate)> {
        let base = 1 + self.n_inputs;
        (base..).zip(&self.gates)
    }

    /// The outputs.
    #[must_use]
    pub fn outputs(&self) -> &[LocalLit] {
        &self.outputs
    }

    /// Adds an output.
    pub fn add_output(&mut self, l: LocalLit) {
        self.outputs.push(l);
    }

    /// The operands of `node` when it is an AND gate.
    fn and_fanins(&self, node: u32) -> Option<[LocalLit; 2]> {
        self.gate(node)
            .filter(|g| g.kind == Kind::And)
            .map(|g| g.fanins)
    }

    fn make(&mut self, fold: Fold) -> LocalLit {
        match fold {
            Fold::Lit(l) => l,
            Fold::Gate { key, flip } => {
                let node = if let Some(hit) = self.table.get(&key.raw()) {
                    LocalLit::new(hit, false)
                } else {
                    let [a, b] = key.fanins();
                    let node = LocalLit::new(self.num_nodes(), false);
                    self.gates.push(Gate {
                        kind: if key.is_xor() { Kind::Xor } else { Kind::And },
                        fanins: [a, b],
                        tag: key.tag(),
                    });
                    self.table.insert(key.raw(), node.node());
                    node
                };
                node.not_if(flip)
            }
        }
    }

    /// `a & b` in tag 0.
    pub fn and(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        self.and_tagged(a, b, 0)
    }

    /// `a & b` hashed in `tag`.
    pub fn and_tagged(&mut self, a: LocalLit, b: LocalLit, tag: u32) -> LocalLit {
        let fold = if self.two_level {
            fold_and_two_level(a, b, tag, &|n| self.and_fanins(n))
        } else {
            fold_and(a, b, tag)
        };
        self.make(fold)
    }

    /// `a ^ b` in tag 0.
    pub fn xor(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        self.xor_tagged(a, b, 0)
    }

    /// `a ^ b` hashed in `tag`.
    pub fn xor_tagged(&mut self, a: LocalLit, b: LocalLit, tag: u32) -> LocalLit {
        let fold = fold_xor(a, b, tag);
        self.make(fold)
    }

    /// The literal that `a & b` in `tag` would be, when it exists already in the network or
    /// folds to a literal (`Abc_AigAndLookup`, `has_and` of mockturtle); nothing is created.
    #[must_use]
    pub fn has_and(&self, a: LocalLit, b: LocalLit, tag: u32) -> Option<LocalLit> {
        self.lookup(fold_and(a, b, tag))
    }

    /// As [`Xag::has_and`] for `a ^ b` (`has_xor` of mockturtle).
    #[must_use]
    pub fn has_xor(&self, a: LocalLit, b: LocalLit, tag: u32) -> Option<LocalLit> {
        self.lookup(fold_xor(a, b, tag))
    }

    /// The positive literal made for `key`, when it is in the table (no fold).
    pub(crate) fn table_get(&self, key: &crate::strash::StrashKey) -> Option<LocalLit> {
        self.table.get(&key.raw()).map(|n| LocalLit::new(n, false))
    }

    fn lookup(&self, fold: Fold) -> Option<LocalLit> {
        match fold {
            Fold::Lit(l) => Some(l),
            Fold::Gate { key, flip } => self.table.get(&key.raw()).map(|n| LocalLit::new(n, flip)),
        }
    }

    /// `a | b`.
    pub fn or(&mut self, a: LocalLit, b: LocalLit) -> LocalLit {
        self.and(a.not(), b.not()).not()
    }

    /// `s ? t : f`, as `(s & t) | (!s & f)`.
    pub fn mux(&mut self, s: LocalLit, t: LocalLit, f: LocalLit) -> LocalLit {
        let on = self.and(s, t);
        let off = self.and(s.not(), f);
        self.or(on, off)
    }

    /// The nodes that the outputs read, in the order of a depth-first walk from the first output
    /// (operands in order, an operand before its gate). Inputs and the constant are not listed.
    #[must_use]
    pub fn reachable(&self) -> Vec<u32> {
        let mut seen = vec![false; self.num_nodes() as usize];
        let mut out = Vec::new();
        let mut stack: Vec<(u32, u8)> = Vec::new();
        for &o in &self.outputs {
            stack.push((o.node(), 0));
            while let Some(&mut (n, ref mut k)) = stack.last_mut() {
                let Some(g) = self.gate(n) else {
                    stack.pop();
                    continue;
                };
                if seen[n as usize] && *k == 0 {
                    stack.pop();
                    continue;
                }
                seen[n as usize] = true;
                if *k == 2 {
                    out.push(n);
                    stack.pop();
                    continue;
                }
                let c = g.fanins[usize::from(*k)].node();
                *k += 1;
                if self.gate(c).is_some() && !seen[c as usize] {
                    stack.push((c, 0));
                }
            }
        }
        out
    }

    /// The network built again from the outputs through the hashing builders: only the gates
    /// that an output reads stay, equal gates merge, and the gates come in the order of
    /// [`Xag::reachable`] (`cleanup_dangling` of mockturtle, `Abc_NtkStrash` of ABC). The two
    /// levels setting is kept.
    #[must_use]
    pub fn cleanup_dangling(&self) -> Xag {
        self.rebuild(|_, _, _, _| None)
    }

    /// Rebuilds from the outputs. `special(src, node, map)` may give the literal of a gate in the
    /// new network (or `None` for the plain copy); `map` has every operand node that was built.
    fn rebuild(
        &self,
        special: impl Fn(&Xag, u32, &mut Xag, &[LocalLit]) -> Option<LocalLit>,
    ) -> Xag {
        let mut out = Xag::new(self.n_inputs).with_two_level(self.two_level);
        // The literal in the new network of each node, by node number (a dense array: the gates
        // are numbered in creation order).
        let mut map: Vec<LocalLit> = vec![LocalLit::FALSE; self.num_nodes() as usize];
        for i in 0..self.n_inputs {
            map[(1 + i) as usize] = out.input(i);
        }
        let at = |map: &[LocalLit], l: LocalLit| map[l.node() as usize].not_if(l.is_compl());
        for n in self.reachable() {
            let Some(&g) = self.gate(n) else { continue };
            let l = special(self, n, &mut out, &map).unwrap_or_else(|| {
                let [a, b] = [at(&map, g.fanins[0]), at(&map, g.fanins[1])];
                match g.kind {
                    Kind::And => out.and_tagged(a, b, g.tag),
                    Kind::Xor => out.xor_tagged(a, b, g.tag),
                }
            });
            map[n as usize] = l;
        }
        for &o in &self.outputs {
            let l = at(&map, o);
            out.add_output(l);
        }
        out
    }

    /// The readers of each node: gate operands and outputs, one per edge.
    fn reads(&self) -> Vec<u32> {
        let mut r = vec![0u32; self.num_nodes() as usize];
        for g in &self.gates {
            for l in g.fanins {
                r[l.node() as usize] += 1;
            }
        }
        for l in &self.outputs {
            r[l.node() as usize] += 1;
        }
        r
    }

    /// Makes an XOR gate of every XOR shape (an AND of the complements of two ANDs with
    /// complementary operand pairs, [`xor_shape`]) whose replacement does not cost more, and
    /// cleans up. The XOR replaces the top and every reader of the top reads it. An inner AND
    /// that another gate or an output reads stays for that reader. The price of the shape is
    /// the AND of the top and the inner ANDs only the top reads, against one XOR, so with
    /// [`Prices::unit`] a shape with at most one shared inner AND becomes an XOR.
    #[must_use]
    pub fn recover_xors(&self, prices: Prices) -> Xag {
        let reads = self.reads();
        self.rebuild(|src, n, out, map| {
            let g = src.gate(n)?;
            if g.kind != Kind::And {
                return None;
            }
            let s = xor_shape(g.fanins, &|m| src.and_fanins(m))?;
            let private = s
                .inner
                .iter()
                .filter(|&&i| reads[i as usize] == 1 && src.gate(i).is_some_and(|x| x.tag == g.tag))
                .count();
            #[allow(clippy::cast_precision_loss, reason = "a count of at most two")]
            let gain = prices.and2 * (1.0 + private as f64) - prices.xor2;
            if gain <= 0.0 {
                return None;
            }
            let at = |l: LocalLit| map[l.node() as usize].not_if(l.is_compl());
            let (x, y) = (at(s.x), at(s.y));
            Some(out.xor_tagged(x, y, g.tag))
        })
        .cleanup_dangling()
    }
}

/// The node order of ABC for a model whose gates are in order: the gates are read in file
/// order and hashed (`Io_ReadAiger`: a copy takes the id of the first), then the network is
/// made again by a depth-first walk from the outputs that takes the fanin with the lower id
/// first (`Abc_NtkRestrash`, `Abc_NtkDfs`), so the node numbers are the ids of ABC after
/// `read_aiger; strash`. `None` when a gate reads a variable that is defined later.
fn in_abc_order(aig: &Aig, n: u32) -> Option<Xag> {
    let mut x0 = Xag::new(n);
    let mut var: BTreeMap<u32, LocalLit> = BTreeMap::new();
    for (i, &l) in (0..n).zip(&aig.inputs) {
        var.insert(l >> 1, x0.input(i));
    }
    let lit = |var: &BTreeMap<u32, LocalLit>, l: u32| -> Option<LocalLit> {
        if l >> 1 == 0 {
            return Some(LocalLit::from_raw(l));
        }
        var.get(&(l >> 1)).map(|b| b.not_if(l & 1 == 1))
    };
    let mut ands: Vec<&AigAnd> = aig.ands.iter().collect();
    ands.sort_by_key(|g| g.lhs);
    for g in ands {
        let (a, b) = (lit(&var, g.rhs0)?, lit(&var, g.rhs1)?);
        let r = x0.and(a, b);
        var.insert(g.lhs >> 1, r);
    }
    let mut x = Xag::new(n);
    let mut done: Vec<Option<LocalLit>> = vec![None; x0.num_nodes() as usize];
    done[0] = Some(LocalLit::FALSE);
    for i in 0..n {
        done[(1 + i) as usize] = Some(x.input(i));
    }
    for &o in &aig.outputs {
        let root = lit(&var, o)?;
        let mut stack = vec![(root.node(), false)];
        while let Some((v, expanded)) = stack.pop() {
            if done[v as usize].is_some() {
                continue;
            }
            let g = x0.gate(v)?;
            if expanded {
                let f = |l: LocalLit| done[l.node() as usize].map(|d| d.not_if(l.is_compl()));
                let r = x.and(f(g.fanins[0])?, f(g.fanins[1])?);
                done[v as usize] = Some(r);
            } else {
                stack.push((v, true));
                stack.push((g.fanins[1].node(), false));
                stack.push((g.fanins[0].node(), false));
            }
        }
        let d = done[root.node() as usize]?;
        x.add_output(d.not_if(root.is_compl()));
    }
    Some(x)
}

/// Reads an AIGER model as a network: the outputs are read through the hashing builders, so
/// the result is strashed and holds only what an output reads (`strash` of ABC).
///
/// # Errors
/// A latch, bad state, constraint, justice or fairness property, a gate that reads an undefined
/// variable or a loop: the network is combinational.
pub fn from_aig(aig: &Aig) -> Result<Xag, NetError> {
    if !aig.latches.is_empty()
        || !aig.bad.is_empty()
        || !aig.constraints.is_empty()
        || !aig.justice.is_empty()
        || !aig.fairness.is_empty()
    {
        return Err(NetError(
            "the file has latches or properties; the network is combinational".to_owned(),
        ));
    }
    let n = u32::try_from(aig.inputs.len()).map_err(|_| NetError("too many inputs".to_owned()))?;
    if let Some(x) = in_abc_order(aig, n) {
        return Ok(x);
    }
    let mut x = Xag::new(n);
    let mut var: BTreeMap<u32, LocalLit> = BTreeMap::new();
    for (i, &l) in (0..n).zip(&aig.inputs) {
        var.insert(l >> 1, x.input(i));
    }
    let defs: BTreeMap<u32, &AigAnd> = aig.ands.iter().map(|g| (g.lhs >> 1, g)).collect();
    let lit = |var: &BTreeMap<u32, LocalLit>, l: u32| -> Option<LocalLit> {
        if l >> 1 == 0 {
            return Some(LocalLit::from_raw(l));
        }
        var.get(&(l >> 1)).map(|b| b.not_if(l & 1 == 1))
    };
    let mut open: BTreeSet<u32> = BTreeSet::new();
    for &o in &aig.outputs {
        // Iterative post-order over the definitions, operands in order.
        let mut stack = vec![o >> 1];
        while let Some(&v) = stack.last() {
            if v == 0 || var.contains_key(&v) {
                stack.pop();
                continue;
            }
            let g = defs
                .get(&v)
                .ok_or_else(|| NetError(format!("variable {v} is not defined")))?;
            let missing: Vec<u32> = [g.rhs0, g.rhs1]
                .iter()
                .map(|l| l >> 1)
                .filter(|c| *c != 0 && !var.contains_key(c))
                .collect();
            if missing.is_empty() {
                let (Some(a), Some(b)) = (lit(&var, g.rhs0), lit(&var, g.rhs1)) else {
                    return Err(NetError(format!(
                        "variable {v} reads an undefined variable"
                    )));
                };
                let r = x.and(a, b);
                var.insert(v, r);
                stack.pop();
            } else {
                // A variable that is on top again with an operand still missing is on a loop.
                if !open.insert(v) {
                    return Err(NetError("the gates make a loop".to_owned()));
                }
                for c in missing.into_iter().rev() {
                    stack.push(c);
                }
            }
        }
        let l = lit(&var, o).ok_or_else(|| NetError("undefined output".to_owned()))?;
        x.add_output(l);
    }
    Ok(x)
}

impl Xag {
    /// The network as an AIGER model: inputs `1..=n`, each XOR as three ANDs
    /// (`!(!(a & b) & !(!a & !b))`), the gates in node order.
    #[must_use]
    pub fn to_aig(&self) -> Aig {
        let mut ands: Vec<AigAnd> = Vec::new();
        let mut map: Vec<u32> = vec![0; self.num_nodes() as usize];
        for i in 0..self.n_inputs {
            map[(1 + i) as usize] = 2 * (1 + i);
        }
        let at = |map: &[u32], l: LocalLit| map[l.node() as usize] ^ u32::from(l.is_compl());
        let mut next = self.n_inputs + 1;
        let mut push = |ands: &mut Vec<AigAnd>, a: u32, b: u32| -> u32 {
            let lhs = 2 * next;
            next += 1;
            let (hi, lo) = if a >= b { (a, b) } else { (b, a) };
            ands.push(AigAnd {
                lhs,
                rhs0: hi,
                rhs1: lo,
            });
            lhs
        };
        for (n, g) in self.gates() {
            let (a, b) = (at(&map, g.fanins[0]), at(&map, g.fanins[1]));
            map[n as usize] = match g.kind {
                Kind::And => push(&mut ands, a, b),
                Kind::Xor => {
                    let p = push(&mut ands, a, b);
                    let q = push(&mut ands, a ^ 1, b ^ 1);
                    push(&mut ands, p ^ 1, q ^ 1)
                }
            };
        }
        let outputs = self.outputs.iter().map(|&l| at(&map, l)).collect();
        Aig {
            max_var: next - 1,
            inputs: (1..=self.n_inputs).map(|i| 2 * i).collect(),
            outputs,
            ands,
            ..Aig::default()
        }
    }

    /// The values of every output over the rows of the input words: `inputs[i]` is the words of
    /// input `i`, all of one length; the result has one row of words for each output. The
    /// evaluation is `sc-sim` (`sweep::Sim`, the graph the sweepers use).
    ///
    /// # Panics
    /// When the input rows are not one per input or differ in length, or when the network is
    /// too large for an `sc-sim` graph (more than `u32::MAX` nodes).
    #[must_use]
    pub fn simulate(&self, inputs: &[Vec<u64>]) -> Vec<Vec<u64>> {
        assert_eq!(inputs.len(), self.n_inputs as usize, "one row per input");
        let words = inputs.first().map_or(1, Vec::len);
        assert!(inputs.iter().all(|r| r.len() == words), "equal rows");
        let mut sim = match crate::sweep::Sim::new(self, words) {
            Ok(sim) => sim,
            Err(e) => panic!("a network that sc-sim holds: {e}"),
        };
        for (node, row) in (1u32..).zip(inputs) {
            sim.row_mut(node).copy_from_slice(row);
        }
        sim.eval();
        self.outputs
            .iter()
            .map(|&o| {
                let flip = if o.is_compl() { u64::MAX } else { 0 };
                sim.row(o.node()).iter().map(|&w| w ^ flip).collect()
            })
            .collect()
    }
}

/// Whether `a` and `b` are the same network from the outputs: same inputs and outputs, and the
/// gates match one for one, kind by kind, with the operands in either order. Node numbers and
/// gates no output reads do not count.
#[must_use]
pub fn isomorphic(a: &Xag, b: &Xag) -> bool {
    if a.n_inputs != b.n_inputs || a.outputs.len() != b.outputs.len() {
        return false;
    }
    let mut done: BTreeMap<u32, u32> = BTreeMap::new();
    a.outputs.iter().zip(&b.outputs).all(|(&x, &y)| {
        x.is_compl() == y.is_compl() && same_node(a, b, x.node(), y.node(), &mut done)
    })
}

fn same_node(a: &Xag, b: &Xag, x: u32, y: u32, done: &mut BTreeMap<u32, u32>) -> bool {
    match (a.gate(x), b.gate(y)) {
        (None, None) => x == y,
        (Some(gx), Some(gy)) => {
            if let Some(&m) = done.get(&x) {
                return m == y;
            }
            if gx.kind != gy.kind || gx.tag != gy.tag {
                return false;
            }
            let pair = |p: [LocalLit; 2], q: [LocalLit; 2], done: &mut BTreeMap<u32, u32>| {
                p[0].is_compl() == q[0].is_compl()
                    && p[1].is_compl() == q[1].is_compl()
                    && same_node(a, b, p[0].node(), q[0].node(), done)
                    && same_node(a, b, p[1].node(), q[1].node(), done)
            };
            let [f0, f1] = gx.fanins;
            let ok = pair(gx.fanins, gy.fanins, done)
                || pair([f0, f1], [gy.fanins[1], gy.fanins[0]], done);
            if ok {
                done.insert(x, y);
            }
            ok
        }
        _ => false,
    }
}
