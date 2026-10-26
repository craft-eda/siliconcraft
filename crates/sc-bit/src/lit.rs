//! Literals: a node and a complement bit.

use crate::ids::{MAX_NODES, NodeId};

/// An edge: `node << 1 | complement`. A complemented edge inverts the signal it carries.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct Lit(u32);

impl Lit {
    /// The constant 0 (node 0, not complemented).
    pub const FALSE: Lit = Lit(0);
    /// The constant 1 (node 0, complemented).
    pub const TRUE: Lit = Lit(1);

    /// The literal of `node`, complemented when `compl` is true.
    #[must_use]
    pub const fn new(node: NodeId, compl: bool) -> Lit {
        debug_assert!(
            node.raw() < MAX_NODES,
            "node number is at or above MAX_NODES"
        );
        Lit(node.raw() << 1 | compl as u32)
    }

    /// Wraps a stored `u32`.
    #[must_use]
    pub const fn from_raw(raw: u32) -> Lit {
        Lit(raw)
    }

    /// The stored `u32`.
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// The node.
    #[must_use]
    pub const fn node(self) -> NodeId {
        NodeId::new(self.0 >> 1)
    }

    /// Whether the edge inverts.
    #[must_use]
    pub const fn is_compl(self) -> bool {
        self.0 & 1 == 1
    }

    /// The same node with the other polarity.
    #[must_use]
    #[allow(
        clippy::should_implement_trait,
        reason = "a const method, not an operator"
    )]
    pub const fn not(self) -> Lit {
        Lit(self.0 ^ 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic(expected = "node number")]
    fn node_at_the_limit_is_refused() {
        let _ = Lit::new(NodeId::new(crate::ids::MAX_NODES), false);
    }

    #[test]
    fn lit_ops() {
        let l = Lit::new(NodeId::new(3), true);
        assert_eq!(l.0, 7);
        assert_eq!(l.node(), NodeId::new(3));
        assert!(l.is_compl());
        assert_eq!(l.not(), Lit::new(NodeId::new(3), false));
        assert_eq!(l.not().not(), l);
        assert_eq!(Lit::FALSE.not(), Lit::TRUE);
        assert_eq!(Lit::FALSE.node(), NodeId::new(0));
        assert_eq!(Lit::from_raw(7), l);
        assert_eq!(l.raw(), 7);
    }
}
