//! The graph that a question is built in: AND and XOR gates with hashing and one-level folding.
//!
//! A gate that exists is not made again, and the gates of an XOR written with ANDs
//! (`!(p & q) & !(!p & !q)`) are one XOR gate, which the proof engine reads as a parity. Every
//! rule here is a Boolean identity: the graph is on the path of the verdict, because a wrong fold
//! would ask another question.

use craft_model_aig::aig::Node;
use craft_model_aig::{Aig, AigBuilder, Lit as AigLit};
use craft_prove::{Cone, ConeError};

use super::view::Logic;

/// A mixing step of the hashes here (the finaliser of `SplitMix64`).
pub(super) fn mix(v: u64) -> u64 {
    let mut z = v.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A literal of a [`Graph`]: twice the node, plus one for the complement. Node 0 is 0.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct Edge(u32);

impl Edge {
    pub(crate) const FALSE: Edge = Edge(0);
    pub(crate) const TRUE: Edge = Edge(1);

    pub(super) fn node(self) -> usize {
        (self.0 >> 1) as usize
    }

    pub(super) fn is_negated(self) -> bool {
        self.0 & 1 == 1
    }

    /// The literal complemented when `c` is set.
    pub(super) fn flip(self, c: bool) -> Edge {
        Edge(self.0 ^ u32::from(c))
    }
}

impl std::ops::Not for Edge {
    type Output = Edge;
    fn not(self) -> Edge {
        self.flip(true)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Gate {
    Zero,
    Leaf,
    And(Edge, Edge),
    Xor(Edge, Edge),
}

impl Gate {
    fn hash(self) -> u64 {
        match self {
            Gate::Zero | Gate::Leaf => 0,
            Gate::And(a, b) => mix(u64::from(a.0) << 32 | u64::from(b.0)),
            Gate::Xor(a, b) => mix(1 << 63 | u64::from(a.0) << 32 | u64::from(b.0)),
        }
    }
}

/// The most nodes, so that a literal has 31 bits.
const MAX_NODES: usize = 1 << 30;

/// The gates that exist: open addressing over the nodes, with linear steps. The keys are the gates
/// themselves, so a slot is one number, and 0 (the constant, which is never looked up) is empty.
#[derive(Default)]
struct Made {
    slots: Vec<u32>,
    len: usize,
}

impl Made {
    /// The first slot of a gate: the slot that holds it, or the empty one where it belongs.
    fn slot(&self, gates: &[Gate], g: Gate) -> usize {
        let last = self.slots.len() - 1;
        let mut at = usize::try_from(g.hash()).unwrap_or(0) & last;
        while self.slots[at] != 0 && gates[self.slots[at] as usize] != g {
            at = (at + 1) & last;
        }
        at
    }

    /// Makes room for one more gate: at most half of the slots are used, so a search ends.
    fn grow(&mut self, gates: &[Gate]) {
        if self.slots.len() > 2 * self.len {
            return;
        }
        let size = (4 * self.len.max(16)).next_power_of_two();
        let old = std::mem::replace(&mut self.slots, vec![0; size]);
        for n in old.into_iter().filter(|n| *n != 0) {
            let at = self.slot(gates, gates[n as usize]);
            self.slots[at] = n;
        }
    }
}

/// A graph under construction. Its gates are in topological order.
pub(crate) struct Graph {
    gates: Vec<Gate>,
    made: Made,
}

impl Graph {
    pub(crate) fn new() -> Graph {
        Graph {
            gates: vec![Gate::Zero],
            made: Made::default(),
        }
    }

    /// The number of nodes.
    pub(crate) fn len(&self) -> usize {
        self.gates.len()
    }

    fn push(&mut self, g: Gate) -> Edge {
        let n = self.gates.len();
        assert!(
            n < MAX_NODES,
            "the graph has more nodes than it can number (2^30)"
        );
        self.gates.push(g);
        Edge(u32::try_from(n << 1).unwrap_or(u32::MAX))
    }

    /// A new free variable.
    pub(crate) fn leaf(&mut self) -> Edge {
        self.push(Gate::Leaf)
    }

    fn hashed(&mut self, xor: bool, a: Edge, b: Edge) -> Edge {
        let gate = if xor {
            Gate::Xor(a, b)
        } else {
            Gate::And(a, b)
        };
        self.made.grow(&self.gates);
        let at = self.made.slot(&self.gates, gate);
        if self.made.slots[at] != 0 {
            return Edge(self.made.slots[at] << 1);
        }
        let e = self.push(gate);
        self.made.slots[at] = e.0 >> 1;
        self.made.len += 1;
        e
    }

    fn operands(&self, e: Edge) -> Option<(Edge, Edge)> {
        match self.gates[e.node()] {
            Gate::And(a, b) => Some((a, b)),
            _ => None,
        }
    }

    pub(crate) fn and(&mut self, a: Edge, b: Edge) -> Edge {
        let (a, b) = (a.min(b), a.max(b));
        if a == Edge::FALSE || a == !b {
            return Edge::FALSE;
        }
        if a == Edge::TRUE || a == b {
            return b;
        }
        for (x, y) in [(a, b), (b, a)] {
            let Some((p, q)) = self.operands(y) else {
                continue;
            };
            if p == x || q == x {
                // `x & (x & r)` is `x & r`, and `x & !(x & r)` is `x & !r`.
                if !y.is_negated() {
                    return y;
                }
                return self.and(x, !(if p == x { q } else { p }));
            }
            if p == !x || q == !x {
                // `x & (!x & r)` is 0, and `x & !(!x & r)` is `x`.
                return if y.is_negated() { x } else { Edge::FALSE };
            }
        }
        if a.is_negated()
            && b.is_negated()
            && let (Some((p, q)), Some((r, s))) = (self.operands(a), self.operands(b))
            && ((r == !p && s == !q) || (r == !q && s == !p))
        {
            return self.xor(p, q);
        }
        self.hashed(false, a, b)
    }

    pub(crate) fn or(&mut self, a: Edge, b: Edge) -> Edge {
        !self.and(!a, !b)
    }

    pub(crate) fn xor(&mut self, a: Edge, b: Edge) -> Edge {
        let flip = a.is_negated() != b.is_negated();
        let (a, b) = (a.flip(a.is_negated()), b.flip(b.is_negated()));
        let (a, b) = (a.min(b), a.max(b));
        let e = if a == b {
            Edge::FALSE
        } else if a == Edge::FALSE {
            b
        } else {
            self.hashed(true, a, b)
        };
        e.flip(flip)
    }

    /// The nodes that `roots` read, by node.
    pub(super) fn reached(&self, roots: impl Iterator<Item = Edge>) -> Vec<bool> {
        let mut seen = vec![false; self.gates.len()];
        for r in roots {
            seen[r.node()] = true;
        }
        for n in (1..self.gates.len()).rev() {
            if let (true, Gate::And(a, b) | Gate::Xor(a, b)) = (seen[n], self.gates[n]) {
                seen[a.node()] = true;
                seen[b.node()] = true;
            }
        }
        seen
    }

    /// Adds what `roots` read to `b`, each leaf as an input, and gives the literals of the roots.
    #[allow(
        clippy::many_single_char_names,
        reason = "the operands of a gate and its two products"
    )]
    pub(crate) fn to_aig(&self, b: &mut AigBuilder, roots: &[Edge]) -> Vec<AigLit> {
        let live = self.reached(roots.iter().copied());
        let mut at = vec![AigLit::FALSE; self.gates.len()];
        let of = |at: &[AigLit], e: Edge| {
            let l = at[e.node()];
            if e.is_negated() { !l } else { l }
        };
        for (n, g) in self.gates.iter().enumerate().filter(|(n, _)| live[*n]) {
            at[n] = match *g {
                Gate::Zero => AigLit::FALSE,
                Gate::Leaf => b.input(format!("free{n}")),
                Gate::And(x, y) => b.and(of(&at, x), of(&at, y)),
                Gate::Xor(x, y) => {
                    let (x, y) = (of(&at, x), of(&at, y));
                    let (p, q) = (b.and(x, !y), b.and(!x, y));
                    !b.and(!p, !q)
                }
            };
        }
        roots.iter().map(|e| of(&at, *e)).collect()
    }

    /// Whether `node` is a free variable.
    pub(super) fn is_leaf(&self, node: usize) -> bool {
        self.gates[node] == Gate::Leaf
    }

    /// Calls `f` for each gate marked in `live`, in order: its node, whether it is an XOR, and its
    /// operands.
    pub(super) fn gates(&self, live: &[bool], f: &mut dyn FnMut(usize, bool, Edge, Edge)) {
        for (n, g) in self.gates.iter().enumerate().filter(|(n, _)| live[*n]) {
            match *g {
                Gate::Zero | Gate::Leaf => {}
                Gate::And(a, b) => f(n, false, a, b),
                Gate::Xor(a, b) => f(n, true, a, b),
            }
        }
    }

    /// Copies the gates marked in `live` to `cone`. `at` holds the literal of `cone` for each node
    /// of the graph; those of the leaves are set before.
    pub(super) fn copy(
        &self,
        live: &[bool],
        cone: &mut Cone,
        at: &mut [craft_prove::Lit],
    ) -> Result<(), ConeError> {
        for (n, g) in self.gates.iter().enumerate() {
            if !live[n] {
                continue;
            }
            match *g {
                Gate::Zero | Gate::Leaf => {}
                Gate::And(a, b) => at[n] = cone.and(literal(at, a), literal(at, b))?,
                Gate::Xor(a, b) => at[n] = cone.xor(literal(at, a), literal(at, b))?,
            }
        }
        Ok(())
    }
}

/// The literal of the cone for `e`, by the table of [`Graph::copy`].
pub(super) fn literal(at: &[craft_prove::Lit], e: Edge) -> craft_prove::Lit {
    at[e.node()].flip(e.is_negated())
}

impl Logic for Graph {
    type V = Edge;
    fn constant(&mut self, one: bool) -> Edge {
        if one { Edge::TRUE } else { Edge::FALSE }
    }
    fn not(&self, v: &Edge) -> Edge {
        !*v
    }
    fn and(&mut self, a: &Edge, b: &Edge) -> Edge {
        Graph::and(self, *a, *b)
    }
}

/// The readers of each node of a graph, packed: `of(v)` lists them.
pub(super) struct Readers {
    at: Vec<u32>,
    to: Vec<u32>,
}

impl Readers {
    /// From the pairs (read, reader) that `each` gives, over the nodes `0..n`; it is called twice.
    pub(super) fn new(n: usize, each: impl Fn(&mut dyn FnMut(u32, u32))) -> Readers {
        let mut at = vec![0u32; n + 2];
        each(&mut |a, _| at[a as usize + 2] += 1);
        for k in 2..at.len() {
            at[k] += at[k - 1];
        }
        let mut to = vec![0u32; at[n + 1] as usize];
        each(&mut |a, b| {
            let k = &mut at[a as usize + 1];
            to[*k as usize] = b;
            *k += 1;
        });
        Readers { at, to }
    }

    pub(super) fn of(&self, v: u32) -> &[u32] {
        let v = v as usize;
        &self.to[self.at[v] as usize..self.at[v + 1] as usize]
    }
}

/// The pairs (read, gate) of the gates of `aig`.
pub(super) fn gate_reads(aig: &Aig, f: &mut dyn FnMut(u32, u32)) {
    for v in 1..=aig.num_vars() {
        if let Some(Node::And(a, b)) = aig.node(v) {
            f(a.var(), v);
            f(b.var(), v);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::many_single_char_names, reason = "small graphs")]

    use super::*;

    /// The value of `e` under an assignment of the leaves in node order.
    fn eval(g: &Graph, e: Edge, leaves: u32) -> bool {
        let of = |v: &[bool], e: Edge| v[e.node()] != e.is_negated();
        let mut v: Vec<bool> = Vec::new();
        let mut k = 0;
        for gate in &g.gates {
            let x = match *gate {
                Gate::Zero => false,
                Gate::Leaf => {
                    k += 1;
                    leaves >> (k - 1) & 1 == 1
                }
                Gate::And(a, b) => of(&v, a) && of(&v, b),
                Gate::Xor(a, b) => of(&v, a) != of(&v, b),
            };
            v.push(x);
        }
        of(&v, e)
    }

    #[test]
    fn every_fold_keeps_the_function() {
        // Random graphs over four leaves against the truth tables of the same operations.
        let mut s = 7u64;
        let mut draw = move |n: usize| {
            s = mix(s);
            usize::try_from(s % n as u64).unwrap_or(0)
        };
        for _ in 0..400 {
            let mut g = Graph::new();
            let mut made: Vec<(Edge, u16)> = vec![(Edge::FALSE, 0)];
            for table in [0xAAAAu16, 0xCCCC, 0xF0F0, 0xFF00] {
                made.push((g.leaf(), table));
            }
            for _ in 0..40 {
                let mut pick = || {
                    let (e, t) = made[draw(made.len())];
                    if draw(2) == 1 { (!e, !t) } else { (e, t) }
                };
                let ((a, x), (b, y), (c, z)) = (pick(), pick(), pick());
                made.push(match draw(4) {
                    0 => (g.xor(a, b), x ^ y),
                    1 => (g.or(a, b), x | y),
                    2 => (g.mux(&a, &b, &c), (x & y) | (!x & z)),
                    _ => (g.and(a, b), x & y),
                });
            }
            for (e, t) in made {
                for k in 0..16 {
                    assert_eq!(eval(&g, e, k), t >> k & 1 == 1);
                }
            }
        }
    }

    #[test]
    fn an_xor_of_ands_is_one_gate() {
        let mut g = Graph::new();
        let (a, b) = (g.leaf(), g.leaf());
        let (l, r) = (g.and(a, !b), g.and(!a, b));
        let n = g.len();
        let x = g.or(l, r);
        assert_eq!(g.len(), n + 1, "one gate for the xor");
        assert_eq!(x, g.xor(a, b));
        assert_eq!(g.and(a, !b), g.and(!b, a));
    }

    #[test]
    fn the_readers_of_a_node_are_all_of_them() {
        let pairs = [(1u32, 3u32), (2, 3), (1, 4), (3, 4)];
        let r = Readers::new(5, |f| pairs.iter().for_each(|&(a, b)| f(a, b)));
        assert_eq!(r.of(0), [0u32; 0]);
        assert_eq!(r.of(1), [3, 4]);
        assert_eq!(r.of(2), [3]);
        assert_eq!(r.of(3), [4]);
        assert_eq!(r.of(4), [0u32; 0]);
    }
}
