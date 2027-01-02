//! The and-inverter graph and its clauses.
//!
//! The two-level rules of [`Aig::and`] and the if-then-else encoding of [`Aig::clauses`] are
//! ports of `AigManager::rewrite_and` and `AigCnfEncoder` of Bitwuzla 0.9.1 (MIT, see
//! `LICENSE-BITWUZLA`); the rules are those of Brummayer and Biere, "Local two-level and-inverter
//! graph minimization without blowup" (2006).

use craft_sat::{Lit, SatSolver, Var};
use hashbrown::HashTable;
use rustc_hash::FxHasher;
use std::hash::Hasher;

/// An edge: the node shifted by 1, bit 0 is the complement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Edge(pub u32);

/// The constant 0.
pub const FALSE: Edge = Edge(0);
/// The constant 1.
pub const TRUE: Edge = Edge(1);

impl std::ops::Not for Edge {
    type Output = Self;

    fn not(self) -> Self {
        Self(self.0 ^ 1)
    }
}

impl Edge {
    fn node(self) -> usize {
        (self.0 >> 1) as usize
    }

    fn neg(self) -> bool {
        self.0 & 1 == 1
    }

    /// The edge for a truth value.
    #[must_use]
    pub fn constant(b: bool) -> Self {
        Self(u32::from(b))
    }
}

/// The mark of a node that is an input or the constant.
const LEAF: Edge = Edge(u32::MAX);

/// The number of nodes that fit an [`Edge`], whose last value is [`LEAF`].
const MAX_NODES: usize = (u32::MAX >> 1) as usize;

/// The edge of the node at row `n`, which is less than [`MAX_NODES`].
fn edge_at(n: usize) -> Edge {
    Edge((n as u32) << 1)
}

/// The graph. Node 0 is the constant 0.
pub struct Aig {
    nodes: Vec<[Edge; 2]>,
    table: HashTable<u32>,
    /// The most nodes, at most [`MAX_NODES`].
    cap: usize,
    /// True when a node was refused for the cap. A refused node is the constant 0, so the circuits
    /// after it are wrong and the graph is not to be used; the builder reads [`Aig::is_full`].
    full: bool,
    /// The number of nodes that were refused for the cap.
    refused: u64,
}

impl Default for Aig {
    fn default() -> Self {
        Self {
            nodes: vec![[LEAF; 2]],
            table: HashTable::new(),
            cap: MAX_NODES,
            full: false,
            refused: 0,
        }
    }
}

fn hash(k: [Edge; 2]) -> u64 {
    let mut h = FxHasher::default();
    h.write_u64(u64::from(k[0].0) << 32 | u64::from(k[1].0));
    h.finish()
}

impl Aig {
    /// The most nodes.
    #[must_use]
    pub fn cap(&self) -> u32 {
        self.cap as u32
    }

    /// Sets the most nodes; a larger number is the most that an edge holds.
    pub fn set_cap(&mut self, cap: u32) {
        self.cap = (cap as usize).min(MAX_NODES);
    }

    /// True when a node was refused because the graph has the most nodes.
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.full
    }

    /// The number of nodes that were refused because the graph was full. A circuit that stops
    /// at the limit keeps it near the width of an operand.
    #[must_use]
    pub fn refused(&self) -> u64 {
        self.refused
    }

    /// The edge of a new node at the end, or `None` when the graph is full.
    fn new_edge(&mut self) -> Option<Edge> {
        let n = self.nodes.len();
        if n >= self.cap {
            self.full = true;
            self.refused += 1;
            return None;
        }
        Some(edge_at(n))
    }

    /// A new input.
    pub fn input(&mut self) -> Edge {
        let Some(e) = self.new_edge() else {
            return FALSE;
        };
        self.nodes.push([LEAF; 2]);
        e
    }

    /// The number of nodes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// True when only the constant exists.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.len() == 1
    }

    fn kids(&self, e: Edge) -> Option<[Edge; 2]> {
        let k = self.nodes[e.node()];
        (k[0] != LEAF).then_some(k)
    }

    /// The conjunction.
    pub fn and(&mut self, mut l: Edge, mut r: Edge) -> Edge {
        loop {
            if l == TRUE || l == r {
                return r;
            }
            if r == TRUE {
                return l;
            }
            if l == FALSE || r == FALSE || l == !r {
                return FALSE;
            }
            let (lk, rk) = (self.kids(l), self.kids(r));
            // One operand against the children of the other.
            let mut next = None;
            for (x, y, yk) in [(r, l, lk), (l, r, rk)] {
                let Some([a, b]) = yk else { continue };
                if y.neg() {
                    if a == !x || b == !x {
                        return x;
                    }
                    if a == x || b == x {
                        next = Some((if a == x { !b } else { !a }, x));
                    }
                } else {
                    if a == !x || b == !x {
                        return FALSE;
                    }
                    if a == x || b == x {
                        return y;
                    }
                }
            }
            if let (Some([a, b]), Some([c, d])) = (lk, rk) {
                let clash = a == !c || a == !d || b == !c || b == !d;
                match (l.neg(), r.neg()) {
                    (false, false) => {
                        if clash {
                            return FALSE;
                        }
                        if a == c || b == c {
                            next = next.or(Some((l, d)));
                        } else if a == d || b == d {
                            next = next.or(Some((l, c)));
                        }
                    }
                    (true, false) => {
                        if clash {
                            return r;
                        }
                        if a == c || a == d {
                            next = next.or(Some((!b, r)));
                        } else if b == c || b == d {
                            next = next.or(Some((!a, r)));
                        }
                    }
                    (false, true) => {
                        if clash {
                            return l;
                        }
                        if c == a || c == b {
                            next = next.or(Some((l, !d)));
                        } else if d == a || d == b {
                            next = next.or(Some((l, !c)));
                        }
                    }
                    (true, true) => {
                        if (a == c && b == !d) || (a == d && b == !c) {
                            return !a;
                        }
                        if (b == d && a == !c) || (b == c && a == !d) {
                            return !b;
                        }
                    }
                }
            }
            match next {
                Some((a, b)) => (l, r) = (a, b),
                None => break,
            }
        }
        let k = if l < r { [l, r] } else { [r, l] };
        let h = hash(k);
        if let Some(&n) = self.table.find(h, |&n| self.nodes[n as usize] == k) {
            return Edge(n << 1);
        }
        let Some(e) = self.new_edge() else {
            return FALSE;
        };
        self.nodes.push(k);
        let nodes = &self.nodes;
        self.table
            .insert_unique(h, e.0 >> 1, |&n| hash(nodes[n as usize]));
        e
    }

    /// The disjunction.
    pub fn or(&mut self, a: Edge, b: Edge) -> Edge {
        !self.and(!a, !b)
    }

    /// The exclusive or.
    pub fn xor(&mut self, a: Edge, b: Edge) -> Edge {
        let (both, any) = (self.and(a, b), self.or(a, b));
        self.and(!both, any)
    }

    /// `c ? a : b`.
    pub fn ite(&mut self, c: Edge, a: Edge, b: Edge) -> Edge {
        if a == b {
            return a;
        }
        let (p, q) = (self.and(c, !a), self.and(!c, !b));
        self.and(!p, !q)
    }

    /// Adds clauses to `s` that hold exactly when every root is 1, and returns the solver
    /// variable of each node that has one. `None` when a root is the constant 0.
    pub fn clauses(&self, roots: &[Edge], s: &mut dyn SatSolver) -> Option<Vec<Option<Var>>> {
        let mut cnf = Cnf::default();
        cnf.add_roots(self, roots, s).then_some(cnf.var)
    }

    /// `[c, a, b]` when node `n` is `c ? a : b` and nothing else uses its two inner nodes.
    fn as_ite(&self, n: usize, uses: &[u32]) -> Option<[Edge; 3]> {
        let [l, r] = self.kids(Edge((n as u32) << 1))?;
        if !l.neg() || !r.neg() || uses[l.node()] > 1 || uses[r.node()] > 1 {
            return None;
        }
        let ([a, b], [c, d]) = (self.kids(l)?, self.kids(r)?);
        // not(c & x) & not(!c & y) is c ? !x : !y.
        [(a, b, c, d), (a, b, d, c), (b, a, c, d), (b, a, d, c)]
            .into_iter()
            .find(|&(p, _, q, _)| p == !q)
            .map(|(p, x, _, y)| [p, !x, !y])
    }

    /// The value of every node when `input` gives the value of each input, by [`Aig::index`].
    #[must_use]
    pub fn node_values(&self, input: impl Fn(Edge) -> bool) -> Vec<bool> {
        let mut v = vec![false; self.nodes.len()];
        for n in 1..self.nodes.len() {
            let e = Edge((n as u32) << 1);
            v[n] = match self.kids(e) {
                Some([a, b]) => (v[a.node()] ^ a.neg()) && (v[b.node()] ^ b.neg()),
                None => input(e),
            };
        }
        v
    }

    /// The value of an edge, from the values of the nodes.
    #[must_use]
    pub fn edge_value(values: &[bool], e: Edge) -> bool {
        values[e.node()] ^ e.neg()
    }

    /// The value of an edge when `input` gives the value of each input.
    #[must_use]
    pub fn eval(&self, roots: &[Edge], input: impl Fn(Edge) -> bool) -> Vec<bool> {
        let v = self.node_values(input);
        roots.iter().map(|&e| Self::edge_value(&v, e)).collect()
    }

    /// The position of a node in the result of [`Aig::clauses`].
    #[must_use]
    pub fn index(e: Edge) -> usize {
        e.node()
    }
}

/// The clauses of a graph that grows: the solver variables and what was added, kept from one
/// call of [`Cnf::add_roots`] to the next.
///
/// Every node that has a variable has its defining clauses, so a later root may use it. A node
/// that an earlier call folded into an if-then-else has no variable; a later call that needs it
/// gives it one and the clauses of an and-gate, which the earlier clauses already imply.
#[derive(Default)]
pub struct Cnf {
    var: Vec<Option<Var>>,
    /// The edges that were roots or parts of a conjunction of roots.
    seen: Vec<bool>,
}

impl Cnf {
    /// The solver variable of the node of an edge, when it has one.
    #[must_use]
    pub fn var_of(&self, e: Edge) -> Option<Var> {
        self.var.get(e.node()).copied().flatten()
    }

    /// Adds clauses to `s` that force every root to be 1. `false` when a root is the constant 0;
    /// the clauses are then not complete.
    pub fn add_roots(&mut self, g: &Aig, roots: &[Edge], s: &mut dyn SatSolver) -> bool {
        self.var.resize(g.nodes.len(), None);
        self.seen.resize(g.nodes.len() * 2, false);
        // A root that is a conjunction gives its operands as roots.
        let mut units = Vec::new();
        let mut stack = roots.to_vec();
        while let Some(e) = stack.pop() {
            if e == FALSE {
                return false;
            }
            if e == TRUE || std::mem::replace(&mut self.seen[e.0 as usize], true) {
                continue;
            }
            match g.kids(e) {
                Some(k) if !e.neg() => stack.extend(k),
                _ => units.push(e),
            }
        }
        // The new cone (it ends at nodes that have a variable) and the number of uses of each node
        // in it.
        let mut uses = vec![0u32; g.nodes.len()];
        let mut stack: Vec<usize> = units.iter().map(|e| e.node()).collect();
        while let Some(n) = stack.pop() {
            uses[n] += 1;
            if uses[n] == 1
                && self.var[n].is_none()
                && let Some(k) = g.kids(Edge((n as u32) << 1))
            {
                stack.extend(k.map(Edge::node));
            }
        }
        // The nodes that get a variable, from the roots down: the two inner nodes of an
        // if-then-else get none.
        let mut needed = vec![false; g.nodes.len()];
        for e in &units {
            needed[e.node()] = true;
        }
        for n in (1..g.nodes.len())
            .rev()
            .filter(|&n| uses[n] > 0 && self.var[n].is_none())
        {
            if needed[n] {
                match (g.as_ite(n, &uses), g.kids(Edge((n as u32) << 1))) {
                    (Some(t), _) => t.iter().for_each(|e| needed[e.node()] = true),
                    (None, Some(k)) => k.iter().for_each(|e| needed[e.node()] = true),
                    _ => {}
                }
            }
        }
        let fresh: Vec<usize> = (1..g.nodes.len())
            .filter(|&n| needed[n] && self.var[n].is_none())
            .collect();
        for n in fresh {
            let v = s.new_var();
            self.var[n] = Some(v);
            let x = Lit::pos(v);
            let var = &self.var;
            let lit = |e: Edge| {
                let v = var[e.node()].unwrap_or_else(|| unreachable!("operands come first"));
                Lit::new(v, !e.neg())
            };
            if let Some([c, a, b]) = g.as_ite(n, &uses) {
                let (c, a, b) = (lit(c), lit(a), lit(b));
                s.add_clause(&[!x, !c, a]);
                s.add_clause(&[!x, c, b]);
                s.add_clause(&[x, !c, !a]);
                s.add_clause(&[x, c, !b]);
            } else if let Some([a, b]) = g.kids(Edge((n as u32) << 1)) {
                let (a, b) = (lit(a), lit(b));
                s.add_clause(&[!x, a]);
                s.add_clause(&[!x, b]);
                s.add_clause(&[x, !a, !b]);
            }
        }
        for e in units {
            if let Some(v) = self.var[e.node()] {
                s.add_clause(&[Lit::new(v, !e.neg())]);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Aig, Edge, FALSE, LEAF, MAX_NODES, edge_at};

    #[test]
    fn the_last_node_has_edges_that_are_no_leaf() {
        let e = edge_at(MAX_NODES - 1);
        assert_eq!((e.node(), !e < LEAF), (MAX_NODES - 1, true));
        assert_eq!(e, Edge(u32::MAX - 3));
    }

    #[test]
    fn a_node_over_the_cap_is_refused_and_flagged() {
        let mut g = Aig::default();
        g.set_cap(3);
        let (a, b) = (g.input(), g.input());
        assert!(!g.is_full() && g.len() == 3);
        assert_eq!(g.and(a, b), FALSE);
        assert!(g.is_full());
        assert_eq!(g.len(), 3);
    }
}
