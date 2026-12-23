//! Polynomials over the nodes of a section, modulo `2^w`: the check that two words are one integer.
//!
//! Every bit is 0 or 1, so `x x = x`, `!x = 1 - x`, an AND is the product and an XOR is
//! `x + y - 2 x y`. A number below `2^w` has one binary form, so two words whose difference is 0
//! modulo `2^w` are equal bit by bit.

use std::collections::BTreeMap;

use super::logic::{Lit, node};

/// The most bits of a word.
pub(super) const MAX_BITS: usize = 256;

/// The most terms of a polynomial, and the most that one check makes: twice what the search uses
/// for one word, so a proof that it found is not refused here.
const MAX_TERMS: usize = 1 << 17;
const MAX_WORK: usize = 4_000_000;

/// An integer modulo `2^256`, the lowest word first.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) struct Int(pub(super) [u64; 4]);

impl Int {
    pub(super) const ONE: Int = Int([1, 0, 0, 0]);

    /// `2^k`, 0 from 256 on.
    pub(super) fn bit(k: usize) -> Int {
        let mut v = [0; 4];
        if let Some(w) = v.get_mut(k / 64) {
            *w = 1 << (k % 64);
        }
        Int(v)
    }

    pub(super) fn plus(self, o: Int) -> Int {
        let mut out = [0; 4];
        let mut carry = false;
        for ((r, a), b) in out.iter_mut().zip(self.0).zip(o.0) {
            let (x, p) = a.overflowing_add(b);
            let (x, q) = x.overflowing_add(u64::from(carry));
            *r = x;
            carry = p || q;
        }
        Int(out)
    }

    pub(super) fn negated(self) -> Int {
        Int(self.0.map(|x| !x)).plus(Int::ONE)
    }

    pub(super) fn doubled(self) -> Int {
        self.plus(self)
    }

    /// The low `w` bits.
    fn low(self, w: usize) -> Int {
        let mut v = self.0;
        for (k, x) in v.iter_mut().enumerate() {
            let here = w.saturating_sub(64 * k);
            if here < 64 {
                *x &= (1 << here) - 1;
            }
        }
        Int(v)
    }
}

/// A sum of products of nodes. A product lists its nodes from the last to the first and each once,
/// so the products with the last node of all are the last ones.
pub(super) struct Poly {
    w: usize,
    terms: BTreeMap<Vec<u32>, Int>,
    /// The terms that were made.
    work: usize,
}

impl Poly {
    /// 0 modulo `2^w`.
    pub(super) fn new(w: usize) -> Poly {
        Poly {
            w,
            terms: BTreeMap::new(),
            work: 0,
        }
    }

    /// Adds `c` times the product of the nodes `of`.
    fn term(&mut self, mut of: Vec<u32>, c: Int) {
        self.work += 1;
        if of.contains(&0) {
            return;
        }
        of.sort_unstable_by_key(|n| std::cmp::Reverse(*n));
        of.dedup();
        let old = self.terms.get(&of).copied().unwrap_or_default();
        let new = old.plus(c).low(self.w);
        if new == Int::default() {
            self.terms.remove(&of);
        } else {
            self.terms.insert(of, new);
        }
    }

    /// Adds `c` times the product of the nodes `with` and the literals `of`.
    fn product(&mut self, with: &[u32], of: &[Lit], c: Int) {
        let Some((l, rest)) = of.split_first() else {
            return self.term(with.to_vec(), c);
        };
        let mut more = with.to_vec();
        more.push(node(*l));
        if l & 1 == 1 {
            // `(1 - x) r` is `r - x r`.
            self.product(with, rest, c);
            self.product(&more, rest, c.negated());
        } else {
            self.product(&more, rest, c);
        }
    }

    /// Adds `c` times the literal `l`.
    pub(super) fn literal(&mut self, l: Lit, c: Int) {
        self.product(&[], &[l], c);
    }

    /// Adds `c` times the majority of `x`, `y` and `z`: `x y + x z + y z - 2 x y z`.
    pub(super) fn majority(&mut self, [x, y, z]: [Lit; 3], c: Int) {
        for t in [[x, y], [x, z], [y, z]] {
            self.product(&[], &t, c);
        }
        self.product(&[], &[x, y, z], c.doubled().negated());
    }

    /// Whether the polynomial is 0 for all values of the leaves. `gate` gives the kind and the
    /// operands of a gate, which are earlier nodes. The last product is taken out and its last gate
    /// replaced by what it reads, until nothing is left. `false` also when the polynomial grows too
    /// large.
    ///
    /// What a replacement makes is before the product that was taken out, so a product of leaves
    /// that comes up is one of the end form. That form is the only one of its function that is
    /// linear in each leaf, so the function is not 0 then.
    pub(super) fn vanishes(mut self, gate: impl Fn(u32) -> Option<(bool, [Lit; 2])>) -> bool {
        while let Some((of, c)) = self.terms.pop_last() {
            let found = of.iter().enumerate();
            let Some((k, (xor, [a, b]))) = { found }.find_map(|(k, n)| Some((k, gate(*n)?))) else {
                return false;
            };
            if self.terms.len() > MAX_TERMS || self.work > MAX_WORK {
                return false;
            }
            let mut rest = of;
            rest.remove(k);
            if xor {
                self.product(&rest, &[a], c);
                self.product(&rest, &[b], c);
                self.product(&rest, &[a, b], c.doubled().negated());
            } else {
                self.product(&rest, &[a, b], c);
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cones::logic::{Graph, Name};

    #[test]
    fn integers_add_and_negate_over_the_words() {
        let top = Int([u64::MAX; 4]);
        assert_eq!(top.plus(Int::ONE), Int::default());
        assert_eq!(Int::ONE.negated(), top);
        assert_eq!(Int::bit(64).plus(Int::ONE), Int([1, 1, 0, 0]));
        assert_eq!(Int::bit(63).doubled(), Int::bit(64));
        assert_eq!(Int::bit(256), Int::default());
        assert_eq!(top.low(65), Int([u64::MAX, 1, 0, 0]));
        assert_eq!(top.low(64), Int([u64::MAX, 0, 0, 0]));
        assert_eq!(top.low(256), top);
    }

    /// `2 c + s = x + y + z` for a full adder of gates, and nothing near it.
    #[test]
    fn an_adder_is_the_sum_of_its_inputs() {
        let mut g = Graph::new();
        let [x, y, z] = [0, 1, 2].map(|k| g.leaf(Name::State(k)));
        let z = z ^ 1;
        let mut xor = |a, b| {
            let (p, q) = (g.and(a, b ^ 1), g.and(a ^ 1, b));
            g.or(p, q)
        };
        let p = xor(x, y);
        let s = xor(p, z);
        let (a, b) = (g.and(x, y), g.and(p, z));
        let c = g.or(a, b);
        let zero = |of: &[(Lit, Int)], w| {
            let mut p = Poly::new(w);
            for (l, c) in of {
                p.literal(*l, *c);
            }
            p.vanishes(|n| g.logic.gate(n))
        };
        let m = Int::ONE.negated();
        let right = [(s, Int::ONE), (c, Int::bit(1)), (x, m), (y, m), (z, m)];
        assert!(zero(&right, 9));
        for k in 0..right.len() {
            let mut wrong = right;
            wrong[k].0 ^= 1;
            assert!(!zero(&wrong, 9), "{k}");
            let mut wrong = right;
            wrong[k].1 = wrong[k].1.doubled();
            assert!(!zero(&wrong, 9), "{k}");
        }
        assert!(zero(&[(s, Int::bit(2))], 2) && !zero(&[(s, Int::bit(2))], 3));
        let mut p = Poly::new(8);
        p.majority([x, y, z], Int::ONE);
        p.literal(c, m);
        assert!(p.vanishes(|n| g.logic.gate(n)));
    }
}
