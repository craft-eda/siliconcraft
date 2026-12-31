//! The graph of a question: the logic of two sides over shared leaves, as a dense AND/XOR
//! graph with its own numbering.

use std::fmt;
use std::ops::Not;

/// A literal of a [`Cone`]: a node, or its complement.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lit(u32);

impl Lit {
    /// The constant 0: node 0.
    pub const FALSE: Lit = Lit(0);
    /// The constant 1.
    pub const TRUE: Lit = Lit(1);

    /// The literal of `node`, complemented when `compl` is set.
    #[must_use]
    pub const fn new(node: u32, compl: bool) -> Lit {
        Lit(node << 1 | compl as u32)
    }

    /// The node.
    #[must_use]
    pub const fn node(self) -> u32 {
        self.0 >> 1
    }

    /// Whether the literal is the complement of its node.
    #[must_use]
    pub const fn is_compl(self) -> bool {
        self.0 & 1 == 1
    }

    /// The literal complemented when `c` is set.
    #[must_use]
    pub const fn flip(self, c: bool) -> Lit {
        Lit(self.0 ^ c as u32)
    }

    /// The node times two, plus one for a complement.
    #[must_use]
    pub(crate) const fn raw(self) -> u32 {
        self.0
    }

    /// The literal without its complement.
    #[must_use]
    pub const fn positive(self) -> Lit {
        Lit(self.0 & !1)
    }
}

impl Not for Lit {
    type Output = Lit;

    fn not(self) -> Lit {
        self.flip(true)
    }
}

impl fmt::Debug for Lit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}{}",
            if self.is_compl() { "!" } else { "" },
            self.node()
        )
    }
}

/// Why a node cannot be added to a [`Cone`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConeError {
    /// The cone has as many nodes as it can number (2^30).
    TooLarge,
    /// A gate reads a literal of a node that is not in the cone yet.
    UnknownFanin,
    /// The leaf is not one of the leaves of the cone, or it has a node already.
    BadLeaf,
    /// A leaf after [`Cone::second_side`]: the leaves are shared, so they come before it.
    LeafInSecondSide,
}

impl fmt::Display for ConeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ConeError::TooLarge => "the cone has more nodes than it can number",
            ConeError::UnknownFanin => "a gate reads a node that is not in the cone yet",
            ConeError::BadLeaf => "a leaf is unknown or listed twice",
            ConeError::LeafInSecondSide => "a leaf is added after the first side",
        })
    }
}

impl std::error::Error for ConeError {}

/// The first word of a leaf; the second is its number.
const LEAF: u32 = u32::MAX;
/// The first word of node 0.
const CONST: u32 = u32::MAX - 1;
/// Set in the second word of an XOR gate.
const XOR_BIT: u32 = 1 << 31;
/// The most nodes: a literal then fits below [`XOR_BIT`].
const MAX_NODES: usize = 1 << 30;

/// An AND/XOR graph with free leaves, in topological order, in two parts: the first side and,
/// after [`Cone::second_side`], the second. The leaves are in the first part and both sides read
/// them. Node 0 is the constant 0.
///
/// The order of the nodes is the order of every step of a proof: the engine goes through each
/// side in it, and the first node of a class of equal nodes stands for the class.
///
/// Memory: 8 bytes for each node and 4 for each leaf.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cone {
    nodes: Vec<[u32; 2]>,
    /// The node of each leaf, 0 for a leaf that has none.
    leaves: Vec<u32>,
    /// The first node of the second side.
    split: Option<u32>,
}

impl Cone {
    /// A cone of `leaves` leaves, with no node but the constant and room for `nodes` leaves and
    /// gates. A leaf that nothing reads needs no node.
    #[must_use]
    pub fn new(leaves: u32, nodes: usize) -> Cone {
        let mut n = Vec::with_capacity(nodes + 1);
        n.push([CONST, 0]);
        Cone {
            nodes: n,
            leaves: vec![0; leaves as usize],
            split: None,
        }
    }

    fn push(&mut self, e: [u32; 2]) -> Result<Lit, ConeError> {
        if self.nodes.len() >= MAX_NODES {
            return Err(ConeError::TooLarge);
        }
        let l = Lit::new(self.end(), false);
        self.nodes.push(e);
        Ok(l)
    }

    /// Adds the node of leaf `i`.
    ///
    /// # Errors
    /// [`ConeError`] when `i` is no leaf or has a node, after [`Cone::second_side`], and for a
    /// cone that is full.
    pub fn leaf(&mut self, i: u32) -> Result<Lit, ConeError> {
        if self.split.is_some() {
            return Err(ConeError::LeafInSecondSide);
        }
        if self.leaves.get(i as usize) != Some(&0) {
            return Err(ConeError::BadLeaf);
        }
        let l = self.push([LEAF, i])?;
        self.leaves[i as usize] = l.node();
        Ok(l)
    }

    fn gate(&mut self, a: Lit, b: Lit, xor: u32) -> Result<Lit, ConeError> {
        let n = self.nodes.len();
        if a.node() as usize >= n || b.node() as usize >= n {
            return Err(ConeError::UnknownFanin);
        }
        self.push([a.0, b.0 | xor])
    }

    /// Adds the gate `a & b`. Nothing is folded or shared here; the proof does that.
    ///
    /// # Errors
    /// [`ConeError::UnknownFanin`], or [`ConeError::TooLarge`].
    pub fn and(&mut self, a: Lit, b: Lit) -> Result<Lit, ConeError> {
        self.gate(a, b, 0)
    }

    /// Adds the gate `a ^ b`.
    ///
    /// # Errors
    /// As [`Cone::and`].
    pub fn xor(&mut self, a: Lit, b: Lit) -> Result<Lit, ConeError> {
        self.gate(a, b, XOR_BIT)
    }

    /// The cone with the AND gates `gates` after its last node, in the second side: what the steps of a
    /// [`Proof`](crate::Proof) with [`Proof::gates`](crate::Proof::gates) are about.
    ///
    /// # Errors
    /// As [`Cone::and`].
    pub fn with_gates(&self, gates: &[[Lit; 2]]) -> Result<Cone, ConeError> {
        let mut out = self.clone();
        out.second_side();
        for &[a, b] in gates {
            out.and(a, b)?;
        }
        Ok(out)
    }

    /// Ends the first side: the gates added from here on are the second side. Only the first
    /// call counts.
    pub fn second_side(&mut self) {
        let n = self.end();
        self.split.get_or_insert(n);
    }

    /// The number of nodes, the constant included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the cone has no node but the constant.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.len() <= 1
    }

    /// The number of leaves.
    #[must_use]
    pub fn leaves(&self) -> u32 {
        u32::try_from(self.leaves.len()).unwrap_or(u32::MAX)
    }

    /// The node of each leaf, 0 for a leaf without one.
    pub(crate) fn leaf_nodes(&self) -> &[u32] {
        &self.leaves
    }

    /// The first node of the second side; the number of nodes when there is no second side.
    #[must_use]
    pub fn split(&self) -> u32 {
        self.split.unwrap_or(self.end())
    }

    /// The number of nodes, which fits ([`MAX_NODES`]).
    pub(crate) fn end(&self) -> u32 {
        u32::try_from(self.nodes.len()).unwrap_or(u32::MAX)
    }

    /// Whether node `n` is an AND or XOR gate.
    ///
    /// # Panics
    /// This and the other readers panic when `n` is not a node of the cone.
    #[must_use]
    pub fn is_gate(&self, n: u32) -> bool {
        self.nodes[n as usize][0] < CONST
    }

    /// Whether gate `n` is an XOR.
    #[must_use]
    pub fn is_xor(&self, n: u32) -> bool {
        self.is_gate(n) && self.nodes[n as usize][1] & XOR_BIT != 0
    }

    /// The number of the leaf of node `n`, if it is one.
    #[must_use]
    pub fn leaf_of(&self, n: u32) -> Option<u32> {
        let [k, i] = self.nodes[n as usize];
        (k == LEAF).then_some(i)
    }

    /// The fanins of gate `n`, as they were added.
    #[must_use]
    pub fn fanins(&self, n: u32) -> [Lit; 2] {
        let [a, b] = self.nodes[n as usize];
        [Lit(a), Lit(b & !XOR_BIT)]
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;

    #[test]
    fn a_cone_reads_back_what_was_added() {
        let mut c = Cone::new(2, 4);
        let (x, y) = (c.leaf(1).unwrap(), c.leaf(0).unwrap());
        let g = c.xor(x, !y).unwrap();
        c.second_side();
        let h = c.and(!g, x).unwrap();
        c.second_side();
        assert_eq!((c.len(), c.split(), c.leaves()), (5, 4, 2));
        assert_eq!(c.leaf_nodes(), [2, 1]);
        assert_eq!([1, 0, 3].map(|n| c.leaf_of(n)), [Some(1), None, None]);
        assert_eq!(
            [0, 1, 3, 4].map(|n| c.is_gate(n)),
            [false, false, true, true]
        );
        assert_eq!([1, 3, 4].map(|n| c.is_xor(n)), [false, true, false]);
        assert_eq!(c.fanins(g.node()), [x, !y]);
        assert_eq!(c.fanins(h.node()), [!g, x]);
    }

    #[test]
    fn what_does_not_belong_is_refused() {
        let mut c = Cone::new(2, 0);
        let x = c.leaf(0).unwrap();
        assert_eq!(c.leaf(0), Err(ConeError::BadLeaf));
        assert_eq!(c.leaf(2), Err(ConeError::BadLeaf));
        assert_eq!(c.and(x, Lit::new(2, false)), Err(ConeError::UnknownFanin));
        c.second_side();
        assert_eq!(c.leaf(1), Err(ConeError::LeafInSecondSide));
        assert_eq!(c.len(), 2, "a refused node is not added");
    }
}
