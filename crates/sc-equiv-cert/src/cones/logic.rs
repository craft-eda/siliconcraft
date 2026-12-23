//! AND/XOR logic: the literals, the identities of a gate and the graph of a question.
//!
//! `shape` is the only place that says when a gate is another literal, and `Graph::and` the only
//! place that folds deeper; both are identities of Boolean algebra, tested over all values.

use rustc_hash::FxHashMap;

/// A literal: twice the node, plus one for the complement. Node 0 is the constant 0.
pub type Lit = u32;

/// The constant 0.
pub const FALSE: Lit = 0;
/// The constant 1.
pub const TRUE: Lit = 1;

/// The node of a literal.
#[must_use]
pub const fn node(l: Lit) -> u32 {
    l >> 1
}

/// The first word of a leaf; the second is its number.
const LEAF: u32 = u32::MAX;
/// Set in the second word of an XOR gate.
const XOR: u32 = 1 << 31;
/// The most nodes: a literal then fits below [`XOR`].
pub(super) const MAX_NODES: usize = 1 << 30;

/// What a node is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Kind {
    Zero,
    /// A free variable, by number.
    Leaf(u32),
    /// An AND, or an XOR when the flag is set, of two literals of earlier nodes.
    Gate(bool, [Lit; 2]),
}

/// Nodes in topological order, node 0 the constant. 8 bytes for each.
#[derive(Clone, Debug)]
pub(super) struct Logic(Vec<[u32; 2]>);

impl Logic {
    pub(super) fn new() -> Logic {
        Logic(vec![[0, 0]])
    }

    pub(super) fn len(&self) -> usize {
        self.0.len()
    }

    pub(super) fn end(&self) -> u32 {
        u32::try_from(self.0.len()).unwrap_or(u32::MAX)
    }

    pub(super) fn kind(&self, n: u32) -> Kind {
        let [a, b] = self.0[n as usize];
        if n == 0 {
            Kind::Zero
        } else if a == LEAF {
            Kind::Leaf(b)
        } else {
            Kind::Gate(b & XOR != 0, [a, b & !XOR])
        }
    }

    /// The operands of gate `n`, and whether it is an XOR.
    pub(super) fn gate(&self, n: u32) -> Option<(bool, [Lit; 2])> {
        match self.kind(n) {
            Kind::Gate(xor, of) => Some((xor, of)),
            _ => None,
        }
    }

    /// Adds a leaf. `None` when there is no number left.
    pub(super) fn leaf(&mut self, number: u32) -> Option<Lit> {
        self.push([LEAF, number])
    }

    /// Adds a gate. `None` when an operand is not a node before it, or no number is left.
    pub(super) fn add(&mut self, xor: bool, [a, b]: [Lit; 2]) -> Option<Lit> {
        let end = self.end();
        if node(a) >= end || node(b) >= end {
            return None;
        }
        self.push([a, if xor { b | XOR } else { b }])
    }

    fn push(&mut self, e: [u32; 2]) -> Option<Lit> {
        let n = self.end();
        (self.0.len() < MAX_NODES).then(|| {
            self.0.push(e);
            n << 1
        })
    }
}

/// A gate by its kind (whether it is an XOR) and operands: the smaller operand first; the operands of
/// an XOR are not complemented. The kind is a field of its own, not a bit of a literal: `super::closed`
/// has the nodes of two graphs in one numbering, so its literals use all bits.
pub(super) type Key = (bool, Lit, Lit);

/// What the two operands say about a gate.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Shape {
    /// The gate is this literal by an identity of one gate.
    Is(Lit),
    /// The gate is its key, complemented when the flag is 1.
    Gate(Key, u32),
}

/// The shape of the AND or XOR of two literals.
pub(super) fn shape(xor: bool, a: Lit, b: Lit) -> Shape {
    let (a, b) = (a.min(b), a.max(b));
    if xor {
        let flip = (a ^ b) & 1;
        let (a, b) = (a & !1, b & !1);
        if a == b {
            return Shape::Is(flip);
        }
        if a == FALSE {
            return Shape::Is(b ^ flip);
        }
        return Shape::Gate((true, a, b), flip);
    }
    if a == FALSE || a == b ^ 1 {
        return Shape::Is(FALSE);
    }
    if a == TRUE || a == b {
        return Shape::Is(b);
    }
    Shape::Gate((false, a, b), 0)
}

/// What a leaf of a question stands for. Two leaves with one name are one variable.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum Name {
    /// The value of a register bit of the netlist in the state before the step, by latch.
    State(u32),
    /// The value of an input, by input and step.
    Input(u32, u32),
    /// The start of a register bit, by latch.
    Start(u32),
    /// The value of a gold register bit without an entry, by latch and step.
    Free(u32, u32),
}

/// A graph under construction, with one node for each gate.
pub(super) struct Graph {
    pub(super) logic: Logic,
    /// The names of the leaves.
    pub(super) names: Vec<Name>,
    of: FxHashMap<Name, Lit>,
    made: FxHashMap<Key, u32>,
    /// Whether a node was refused for want of a number. The literals mean nothing then.
    pub(super) full: bool,
}

impl Graph {
    pub(super) fn new() -> Graph {
        Graph {
            logic: Logic::new(),
            names: Vec::new(),
            of: FxHashMap::default(),
            made: FxHashMap::default(),
            full: false,
        }
    }

    fn made(&mut self, l: Option<Lit>) -> Lit {
        self.full |= l.is_none();
        l.unwrap_or(FALSE)
    }

    /// The variable with the name `name`.
    pub(super) fn leaf(&mut self, name: Name) -> Lit {
        if let Some(l) = self.of.get(&name) {
            return *l;
        }
        let k = u32::try_from(self.names.len()).unwrap_or(u32::MAX);
        let l = self.logic.leaf(k);
        let l = self.made(l);
        self.names.push(name);
        self.of.insert(name, l);
        l
    }

    fn hashed(&mut self, xor: bool, a: Lit, b: Lit) -> Lit {
        match shape(xor, a, b) {
            Shape::Is(l) => l,
            Shape::Gate(key, flip) => {
                if let Some(n) = self.made.get(&key) {
                    return n << 1 | flip;
                }
                let l = self.logic.add(xor, [key.1, key.2]);
                let l = self.made(l);
                self.made.insert(key, node(l));
                l | flip
            }
        }
    }

    /// The operands of an AND gate.
    fn operands(&self, l: Lit) -> Option<[Lit; 2]> {
        match self.logic.kind(node(l)) {
            Kind::Gate(false, of) => Some(of),
            _ => None,
        }
    }

    /// `a & b`. Beside the identities of one gate: `x & (x & r) = x & r`, `x & !(x & r) = x & !r`,
    /// `x & (!x & r) = 0`, `x & !(!x & r) = x`, and an XOR that is written with ANDs is an XOR.
    pub(super) fn and(&mut self, a: Lit, b: Lit) -> Lit {
        if let Shape::Is(l) = shape(false, a, b) {
            return l;
        }
        for (x, y) in [(a, b), (b, a)] {
            let Some([p, q]) = self.operands(y) else {
                continue;
            };
            let positive = y & 1 == 0;
            if p == x || q == x {
                let r = if p == x { q } else { p };
                return if positive { y } else { self.and(x, r ^ 1) };
            }
            if p == x ^ 1 || q == x ^ 1 {
                return if positive { FALSE } else { x };
            }
        }
        if a & b & 1 == 1
            && let (Some([p, q]), Some([r, s])) = (self.operands(a), self.operands(b))
            && ((r == p ^ 1 && s == q ^ 1) || (r == q ^ 1 && s == p ^ 1))
        {
            return self.hashed(true, p, q);
        }
        self.hashed(false, a, b)
    }

    pub(super) fn or(&mut self, a: Lit, b: Lit) -> Lit {
        self.and(a ^ 1, b ^ 1) ^ 1
    }

    /// `s ? t : e`.
    pub(super) fn mux(&mut self, s: Lit, t: Lit, e: Lit) -> Lit {
        let (t, e) = (self.and(s, t), self.and(s ^ 1, e));
        self.or(t, e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn value(g: &Logic, l: Lit, leaves: u32) -> bool {
        let mut v = vec![false; g.len()];
        for n in 1..g.end() {
            let of = |l: Lit| v[node(l) as usize] != (l & 1 == 1);
            v[n as usize] = match g.kind(n) {
                Kind::Zero => false,
                Kind::Leaf(k) => leaves >> k & 1 == 1,
                Kind::Gate(true, [a, b]) => of(a) != of(b),
                Kind::Gate(false, [a, b]) => of(a) && of(b),
            };
        }
        v[node(l) as usize] != (l & 1 == 1)
    }

    #[test]
    fn every_fold_keeps_the_function() {
        let mut s = 11u64;
        let mut draw = move |n: usize| {
            s = s
                .wrapping_mul(0x5851_F42D_4C95_7F2D)
                .wrapping_add(0x1405_7B7E_F767_814F);
            usize::try_from(s >> 40).unwrap_or(0) % n
        };
        for _ in 0..500 {
            let mut g = Graph::new();
            let mut made: Vec<(Lit, u16)> = vec![(FALSE, 0)];
            for (k, table) in (0..).zip([0xAAAAu16, 0xCCCC, 0xF0F0, 0xFF00]) {
                made.push((g.leaf(Name::State(k)), table));
            }
            for _ in 0..40 {
                let mut pick = || {
                    let (l, t) = made[draw(made.len())];
                    if draw(2) == 1 { (l ^ 1, !t) } else { (l, t) }
                };
                let ((a, x), (b, y), (c, z)) = (pick(), pick(), pick());
                made.push(match draw(4) {
                    0 => (g.hashed(true, a, b), x ^ y),
                    1 => (g.or(a, b), x | y),
                    2 => (g.mux(a, b, c), (x & y) | (!x & z)),
                    _ => (g.and(a, b), x & y),
                });
            }
            assert!(!g.full);
            for (l, t) in made {
                for k in 0..16 {
                    assert_eq!(value(&g.logic, l, k), t >> k & 1 == 1);
                }
            }
        }
    }

    /// An AND and an XOR of the same operands are two gates, whatever the numbers of the nodes: the
    /// classes of a section and a graph together have up to 2^31 nodes.
    #[test]
    fn the_kind_of_a_gate_is_no_bit_of_an_operand() {
        for b in [4, 1 << 30, 1 << 31, (1 << 31) + 6, u32::MAX - 1] {
            assert_ne!(shape(false, 2, b), shape(true, 2, b), "{b}");
            assert_eq!(shape(true, b, 2), Shape::Gate((true, 2, b), 0));
        }
    }

    /// Each shape over all pairs of literals of two nodes and the constant is the gate.
    #[test]
    fn a_shape_is_the_gate() {
        let of = |l: Lit, v: u32| (v >> node(l) & 1) ^ (l & 1);
        for xor in [false, true] {
            for (a, b) in (0..6).flat_map(|a| (0..6).map(move |b| (a, b))) {
                for v in [0, 2, 4, 6] {
                    let gate = |a, b| {
                        if xor {
                            of(a, v) ^ of(b, v)
                        } else {
                            of(a, v) & of(b, v)
                        }
                    };
                    let got = match shape(xor, a, b) {
                        Shape::Is(l) => of(l, v),
                        Shape::Gate((kind, p, q), flip) => {
                            assert_eq!(kind, xor);
                            gate(p, q) ^ flip
                        }
                    };
                    assert_eq!(got, gate(a, b), "{xor} {a} {b} {v}");
                }
            }
        }
    }
}
