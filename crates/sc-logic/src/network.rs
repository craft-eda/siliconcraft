//! Literals: a node and a complement bit.

/// An edge: `node << 1 | complement`. A complemented edge inverts the signal it carries. Node 0 is
/// the constant 0, so [`LocalLit::FALSE`] is literal 0 and [`LocalLit::TRUE`] literal 1, as in AIGER.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
pub struct LocalLit(u32);

impl LocalLit {
    /// The constant 0.
    pub const FALSE: LocalLit = LocalLit(0);
    /// The constant 1.
    pub const TRUE: LocalLit = LocalLit(1);

    /// The literal of `node`, complemented when `compl` is true.
    #[must_use]
    pub const fn new(node: u32, compl: bool) -> LocalLit {
        LocalLit(node << 1 | compl as u32)
    }

    /// Wraps a stored `u32`.
    #[must_use]
    pub const fn from_raw(raw: u32) -> LocalLit {
        LocalLit(raw)
    }

    /// The stored `u32`.
    #[must_use]
    pub const fn raw(self) -> u32 {
        self.0
    }

    /// The node.
    #[must_use]
    pub const fn node(self) -> u32 {
        self.0 >> 1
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
    pub const fn not(self) -> LocalLit {
        LocalLit(self.0 ^ 1)
    }

    /// The literal complemented when `c` is true.
    #[must_use]
    pub const fn not_if(self, c: bool) -> LocalLit {
        LocalLit(self.0 ^ c as u32)
    }
}
