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

    /// `a & b` without a gate: the constant or the operand it equals, or `None` when it needs a
    /// gate.
    #[must_use]
    pub fn fold_and(a: Lit, b: Lit) -> Option<Lit> {
        if a == Lit::FALSE || b == Lit::FALSE || a == b.not() {
            Some(Lit::FALSE)
        } else if a == Lit::TRUE || a == b {
            Some(b)
        } else if b == Lit::TRUE {
            Some(a)
        } else {
            None
        }
    }

    /// `a ^ b` without a gate: the constant, the operand or the complemented operand it equals,
    /// or `None` when it needs a gate.
    #[must_use]
    pub fn fold_xor(a: Lit, b: Lit) -> Option<Lit> {
        if a == Lit::FALSE {
            Some(b)
        } else if a == Lit::TRUE {
            Some(b.not())
        } else if b == Lit::FALSE {
            Some(a)
        } else if b == Lit::TRUE {
            Some(a.not())
        } else if a.node() == b.node() {
            Some(if a == b { Lit::FALSE } else { Lit::TRUE })
        } else {
            None
        }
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

    #[test]
    fn folds_cover_every_constant_and_equal_case() {
        let x = Lit::new(NodeId::new(3), false);
        let y = Lit::new(NodeId::new(4), false);
        let (f, t) = (Lit::FALSE, Lit::TRUE);
        let and = [
            (f, f, Some(f)),
            (f, t, Some(f)),
            (t, f, Some(f)),
            (t, t, Some(t)),
            (f, x, Some(f)),
            (x, f, Some(f)),
            (t, x, Some(x)),
            (x, t, Some(x)),
            (x, x, Some(x)),
            (x, x.not(), Some(f)),
            (x.not(), x, Some(f)),
            (x.not(), x.not(), Some(x.not())),
            (x, y, None),
            (x, y.not(), None),
        ];
        for (a, b, r) in and {
            assert_eq!(Lit::fold_and(a, b), r, "and {a:?} {b:?}");
        }
        let xor = [
            (f, f, Some(f)),
            (t, t, Some(f)),
            (f, t, Some(t)),
            (t, f, Some(t)),
            (f, x, Some(x)),
            (x, f, Some(x)),
            (t, x, Some(x.not())),
            (x, t, Some(x.not())),
            (x, x, Some(f)),
            (x, x.not(), Some(t)),
            (x.not(), x, Some(t)),
            (x.not(), x.not(), Some(f)),
            (x, y, None),
            (x.not(), y, None),
        ];
        for (a, b, r) in xor {
            assert_eq!(Lit::fold_xor(a, b), r, "xor {a:?} {b:?}");
        }
    }
}
