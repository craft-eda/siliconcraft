//! A serial union-find, for components found on one thread.
//!
//! The parallel one over atomic parents is `craft_db::union_find`.

/// An index type of a [`Dsu`]: `u32` (a quarter of the memory) or `usize`.
pub trait Index: Copy + Eq {
    /// The index as a position.
    fn pos(self) -> usize;
    /// The index at position `i`; `i` fits the type.
    fn at(i: usize) -> Self;
}

impl Index for u32 {
    fn pos(self) -> usize {
        self as usize
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "`Dsu` asserts that its size fits"
    )]
    fn at(i: usize) -> Self {
        i as u32
    }
}

impl Index for usize {
    fn pos(self) -> usize {
        self
    }
    fn at(i: usize) -> Self {
        i
    }
}

/// A serial union-find with path halving. The smaller root stays the root of a join, so the root
/// of a set is its least member whatever the order of the joins.
#[derive(Clone, Debug, Default)]
pub struct Dsu<I: Index = u32> {
    parent: Vec<I>,
}

impl<I: Index> Dsu<I> {
    /// `n` sets of one element each.
    ///
    /// # Panics
    /// Panics when `n` does not fit the index type.
    #[must_use]
    pub fn new(n: usize) -> Self {
        let mut d = Self {
            parent: Vec::with_capacity(n),
        };
        (0..n).for_each(|_| {
            d.push();
        });
        d
    }

    /// The number of elements.
    #[must_use]
    pub fn len(&self) -> usize {
        self.parent.len()
    }

    /// True when there is no element.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parent.is_empty()
    }

    /// Adds an element in a set of its own and returns it.
    ///
    /// # Panics
    /// Panics when the element does not fit the index type.
    pub fn push(&mut self) -> I {
        let n = self.parent.len();
        let i = I::at(n);
        assert!(i.pos() == n, "Dsu index overflow");
        self.parent.push(i);
        i
    }

    /// The root of the set of `x`.
    pub fn find(&mut self, mut x: I) -> I {
        while self.parent[x.pos()] != x {
            let g = self.parent[self.parent[x.pos()].pos()];
            self.parent[x.pos()] = g;
            x = g;
        }
        x
    }

    /// Joins the sets of `a` and `b`; false when they already are one set.
    pub fn union(&mut self, a: I, b: I) -> bool {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return false;
        }
        let (lo, hi) = if ra.pos() < rb.pos() {
            (ra, rb)
        } else {
            (rb, ra)
        };
        self.parent[hi.pos()] = lo;
        true
    }

    /// Joins the sets of `keep` and `other` so that the root of `keep` stays the root; false when
    /// they already are one set.
    pub fn union_keep(&mut self, keep: I, other: I) -> bool {
        let (rk, ro) = (self.find(keep), self.find(other));
        if rk == ro {
            return false;
        }
        self.parent[ro.pos()] = rk;
        true
    }

    /// True when `a` and `b` are in one set.
    pub fn same(&mut self, a: I, b: I) -> bool {
        self.find(a) == self.find(b)
    }
}
