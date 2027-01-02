//! What a checked section says about a question: the graph of the question is read into the classes of
//! the section, and two literals that meet are equal for all values of the leaves.
//!
//! The graph and the section are made apart. A gate of the graph becomes the node of the section with
//! the same kind and the classes of the same operands; when there is none it becomes a new node. So
//! nothing has to say which gate stands for which.

use rustc_hash::FxHashMap;

use super::logic::{FALSE, Graph, Key, Kind, Lit, Name, Shape, node, shape};
use super::proof::Proof;

/// The classes after all steps, and the gates by their operands.
pub(super) struct Closed {
    /// For each node an equal literal of an earlier node or itself.
    to: Vec<Lit>,
    gates: FxHashMap<Key, Lit>,
    leaves: FxHashMap<Name, Lit>,
}

impl Closed {
    /// The classes of a proof whose steps are all checked.
    pub(super) fn new(proof: &Proof<'_>) -> Closed {
        let end = proof.logic.end();
        let all = proof.len();
        let mut c = Closed {
            to: (0..end).map(|n| proof.find(n << 1, all)).collect(),
            gates: FxHashMap::default(),
            leaves: FxHashMap::default(),
        };
        for (name, k) in proof.section.leaves.iter().zip(1..) {
            c.leaves.insert(*name, k << 1);
        }
        // A merge changes the operands of the gates that were read before it, so the pass is made
        // again until it merges nothing. A pass too few could leave a claim open, never prove one.
        // It ends, because each pass but the last joins two classes.
        loop {
            c.gates.clear();
            let mut merged = false;
            for n in 1..end {
                if let Some((xor, [a, b])) = proof.logic.gate(n) {
                    let l = c.gate(xor, a, b, Some(n << 1));
                    merged |= c.join(n << 1, l);
                }
            }
            if !merged {
                break;
            }
        }
        c
    }

    fn find(&self, mut l: Lit) -> Lit {
        loop {
            let up = self.to[node(l) as usize] ^ (l & 1);
            if up == l {
                return l;
            }
            l = up;
        }
    }

    /// Merges two literals that are equal. The later node follows the earlier one. Whether they were
    /// two classes.
    fn join(&mut self, a: Lit, b: Lit) -> bool {
        let (a, b) = (self.find(a), self.find(b));
        // Two literals of one node are the same one: all that is merged is proved.
        if node(a) != node(b) {
            let (hi, lo) = (a.max(b), a.min(b));
            self.to[node(hi) as usize] = lo ^ (hi & 1);
        }
        node(a) != node(b)
    }

    /// A gate over the classes: a known literal, or `own`, or a new node.
    fn gate(&mut self, xor: bool, a: Lit, b: Lit, own: Option<Lit>) -> Lit {
        match shape(xor, self.find(a), self.find(b)) {
            Shape::Is(l) => l,
            Shape::Gate(key, flip) => {
                if let Some(l) = self.gates.get(&key) {
                    return self.find(*l) ^ flip;
                }
                let l = own.unwrap_or_else(|| self.fresh());
                self.gates.insert(key, l ^ flip);
                l
            }
        }
    }

    fn fresh(&mut self) -> Lit {
        // A graph and a section have at most 2^30 nodes each, the constant in both, so a literal
        // of both together fits.
        let l = u32::try_from(self.to.len() << 1).unwrap_or(u32::MAX);
        self.to.push(l);
        l
    }

    /// For each pair of literals of `graph` whether they are equal.
    pub(super) fn equal(&mut self, graph: &Graph, pairs: &[(Lit, Lit)]) -> Vec<bool> {
        let logic = &graph.logic;
        let mut live = vec![false; logic.len()];
        for (a, b) in pairs {
            live[node(*a) as usize] = true;
            live[node(*b) as usize] = true;
        }
        for n in (1..logic.end()).rev() {
            if let (true, Some((_, [a, b]))) = (live[n as usize], logic.gate(n)) {
                live[node(a) as usize] = true;
                live[node(b) as usize] = true;
            }
        }
        let mut at = vec![FALSE; logic.len()];
        let of = |at: &[Lit], l: Lit| at[node(l) as usize] ^ (l & 1);
        for n in 1..logic.end() {
            if !live[n as usize] {
                continue;
            }
            at[n as usize] = match logic.kind(n) {
                Kind::Zero => FALSE,
                Kind::Leaf(k) => {
                    let name = graph.names[k as usize];
                    if let Some(l) = self.leaves.get(&name) {
                        self.find(*l)
                    } else {
                        let l = self.fresh();
                        self.leaves.insert(name, l);
                        l
                    }
                }
                Kind::Gate(xor, [a, b]) => {
                    let (a, b) = (of(&at, a), of(&at, b));
                    self.gate(xor, a, b, None)
                }
            };
        }
        pairs
            .iter()
            .map(|(a, b)| self.find(of(&at, *a)) == self.find(of(&at, *b)))
            .collect()
    }
}
