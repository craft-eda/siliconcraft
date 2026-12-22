//! Sums of bits over the integers: the forms that a word is rewritten to.
//!
//! A bit is the integer 0 or 1. Every rewrite is an identity over the integers, so it holds modulo
//! any power of 2:
//!
//! - `!x = 1 - x` and `x & y = x * y`;
//! - `M(x, y, 0) = x * y`, `M(x, y, 1) = x + y - x * y`, `M(x, x, y) = x`, `M(x, !x, y) = y`;
//! - `M(!x, y, z) = y + z - M(x, y, z)`,
//!
//! with `M` the majority of three bits.

use std::collections::BTreeMap;

use crate::adders::{Found, Logic, inputs};
use crate::cone::Lit;
use crate::linear::{Coef, Form};

/// What a form is linear in, beside the constant. Every node is one that is not replaced.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Atom {
    Node(u32),
    /// The product of two nodes, ascending.
    Product(u32, u32),
    /// The majority of three nodes, ascending.
    Majority([u32; 3]),
}

/// A sum that is being rewritten. With `found`, the nodes that a fact is about wait in `open`, by
/// their rank; without, every node is an atom.
pub(crate) struct Sum<'a> {
    logic: &'a Logic,
    found: Option<&'a Found>,
    pub(crate) atoms: Form<Atom>,
    pub(crate) open: Form<(u32, u32)>,
}

impl<'a> Sum<'a> {
    /// The sum 0 modulo `2^w`.
    pub(crate) fn new(logic: &'a Logic, found: Option<&'a Found>, w: u32) -> Sum<'a> {
        Sum {
            logic,
            found,
            atoms: Form::new(w),
            open: Form::new(w),
        }
    }

    /// Adds `c` times the literal `l`, which is not replaced.
    pub(crate) fn lit(&mut self, l: Lit, c: Coef) {
        let (n, c) = if l.is_compl() {
            self.atoms.add_constant(c);
            (l.node(), c.wrapping_neg())
        } else {
            (l.node(), c)
        };
        if n == 0 {
            return;
        }
        match self.found {
            Some(f) if f.sums.contains_key(&n) || f.carries.contains_key(&n) => {
                self.open.add((f.rank[n as usize], n), c);
            }
            _ => self.leaf(n, c),
        }
    }

    /// Adds `c` times node `n` as an atom; an AND of two nodes is their product.
    pub(crate) fn leaf(&mut self, n: u32, c: Coef) {
        let cone = &self.logic.cone;
        if cone.is_gate(n) && !cone.is_xor(n) {
            let [x, y] = cone.fanins(n).map(|l| self.logic.canon(l));
            if !x.is_compl() && !y.is_compl() && x.node() != 0 && y.node() != 0 && x != y {
                let (x, y) = (x.node().min(y.node()), x.node().max(y.node()));
                return self.atoms.add(Atom::Product(x, y), c);
            }
        }
        self.atoms.add(Atom::Node(n), c);
    }

    /// Adds `c * x * y`.
    fn product(&mut self, x: Lit, y: Lit, c: Coef) {
        for (x, y) in [(x, y), (y, x)] {
            if x == Lit::FALSE || x == !y {
                return;
            }
            if x == Lit::TRUE || x == y {
                return self.lit(y, c);
            }
            if x.is_compl() {
                self.lit(y, c);
                return self.product(!x, y, c.wrapping_neg());
            }
        }
        let (x, y) = (x.node().min(y.node()), x.node().max(y.node()));
        self.atoms.add(Atom::Product(x, y), c);
    }

    /// Adds `c` times the majority of `of`.
    pub(crate) fn majority(&mut self, of: [Lit; 3], c: Coef) {
        let turns = [0, 1, 2].map(|i| [of[i], of[(i + 1) % 3], of[(i + 2) % 3]]);
        for [x, y, z] in turns {
            if y == z {
                return self.lit(y, c);
            }
            if y == !z {
                return self.lit(x, c);
            }
        }
        for [x, y, z] in turns {
            if x == Lit::FALSE {
                return self.product(y, z, c);
            }
            if x.is_compl() {
                self.lit(y, c);
                self.lit(z, c);
                return self.majority([!x, y, z], c.wrapping_neg());
            }
        }
        self.atoms.add(Atom::Majority(inputs(of)), c);
    }
}

/// The atom of the majority of three nodes, ascending, the first of them 0 for a product.
pub(crate) fn carry_atom(k: [u32; 3]) -> Atom {
    match k {
        [0, x, y] => Atom::Product(x, y),
        k => Atom::Majority(k),
    }
}

/// The terms of a polynomial at most.
const MAX_TERMS: usize = 1 << 16;

/// Set in the number of a gate in a monomial, so that every gate is after every leaf.
const GATE: u32 = 1 << 31;

/// A polynomial over nodes that is linear in each of them, modulo `2^w`. A monomial lists its nodes
/// from the last to the first, so the monomials with the last node of all are the last ones.
struct Poly {
    terms: BTreeMap<Vec<u32>, Coef>,
    mask: Coef,
    /// The terms by the zero bits at the end of their coefficient.
    ends: [u32; Coef::BITS as usize + 1],
}

impl Poly {
    fn add(&mut self, k: Vec<u32>, c: Coef) {
        let old = self.terms.get(&k).copied().unwrap_or(Coef::ZERO);
        let new = old.wrapping_add(c) & self.mask;
        if old != Coef::ZERO {
            self.ends[old.trailing_zeros() as usize] -= 1;
        }
        if new == Coef::ZERO {
            self.terms.remove(&k);
        } else {
            self.ends[new.trailing_zeros() as usize] += 1;
            self.terms.insert(k, new);
        }
    }

    fn pop_last(&mut self) -> Option<(Vec<u32>, Coef)> {
        let (k, c) = self.terms.pop_last()?;
        self.ends[c.trailing_zeros() as usize] -= 1;
        Some((k, c))
    }

    /// The greatest `k` for which the polynomial is 0 modulo `2^k`, [`Coef::BITS`] for 0.
    fn trailing_zeros(&self) -> u32 {
        let at = self.ends.iter().position(|&n| n > 0);
        at.and_then(|k| u32::try_from(k).ok()).unwrap_or(Coef::BITS)
    }
}

/// The greatest `k` up to `w` for which `form` is found to be 0 modulo `2^k` for all values of the
/// leaves. Each term that is made is taken from `work`.
///
/// The form is a polynomial over its nodes. The last node is replaced by what its gate reads, and
/// so on, until the polynomial is 0, no gate is left or it is too large. What the two sides share
/// cancels before it is expanded. A function of bits has exactly one polynomial that is linear in
/// each of them, so over the leaves the form is 0 for all values only when the polynomial is.
pub(crate) fn zero_modulo(logic: &Logic, form: &Form<Atom>, w: u32, work: &mut usize) -> u32 {
    let cone = &logic.cone;
    let var = |n: u32| if cone.is_gate(n) { n | GATE } else { n };
    let mut p = Poly {
        terms: BTreeMap::new(),
        mask: Coef::low_bits(w),
        ends: [0; Coef::BITS as usize + 1],
    };
    p.add(Vec::new(), form.constant());
    for (a, c) in form.terms() {
        match *a {
            Atom::Node(n) => p.add(monomial(&[var(n)]), c),
            Atom::Product(x, y) => p.add(monomial(&[var(x), var(y)]), c),
            Atom::Majority(k) => {
                // x y + x z + y z - 2 x y z.
                let [x, y, z] = k.map(var);
                for k in [[x, y], [x, z], [y, z]] {
                    p.add(monomial(&k), c);
                }
                p.add(
                    monomial(&[x, y, z]),
                    c.wrapping_mul(Coef::TWO).wrapping_neg(),
                );
            }
        }
    }
    let mut best = p.trailing_zeros().min(w);
    while best < w && p.terms.len() <= MAX_TERMS && *work > 0 {
        let Some((k, c)) = p.pop_last() else { break };
        let last = k.first().copied().unwrap_or(0);
        if last & GATE == 0 {
            break;
        }
        let n = last & !GATE;
        // The fanins as `a + b x`: `x` or `1 - x`.
        let [x, y] = cone.fanins(n).map(|l| {
            let l = logic.canon(l);
            match (l.node(), l.is_compl()) {
                (0, one) => (if one { Coef::ONE } else { Coef::ZERO }, None),
                (n, false) => (Coef::ZERO, Some((var(n), Coef::ONE))),
                (n, true) => (Coef::ONE, Some((var(n), Coef::MAX))),
            }
        });
        let both = if cone.is_xor(n) {
            Coef::TWO.wrapping_neg()
        } else {
            Coef::ONE
        };
        let mut add = |d: Coef, of: &[u32]| {
            *work = work.saturating_sub(1);
            p.add(monomial(&[&k[1..], of].concat()), c.wrapping_mul(d));
        };
        let parts = |x: (Coef, Option<(u32, Coef)>)| {
            let one = (x.0, None);
            [one, x.1.map_or((Coef::ZERO, None), |(n, c)| (c, Some(n)))]
        };
        for (d, n) in parts(x) {
            for (e, m) in parts(y) {
                let of: Vec<u32> = n.into_iter().chain(m).collect();
                add(d.wrapping_mul(e).wrapping_mul(both), &of);
            }
        }
        if cone.is_xor(n) {
            for (d, n) in [x, y].into_iter().flat_map(parts) {
                add(d, &n.into_iter().collect::<Vec<_>>());
            }
        }
        // A coefficient of the last node is gone only when all its monomials are.
        if p.terms
            .last_key_value()
            .is_none_or(|(k, _)| k.first() != Some(&last))
        {
            best = best.max(p.trailing_zeros().min(w));
        }
    }
    best
}

/// The product of the nodes `of`; a bit times itself is the bit.
fn monomial(of: &[u32]) -> Vec<u32> {
    let mut k = of.to_vec();
    k.sort_unstable_by_key(|&n| std::cmp::Reverse(n));
    k.dedup();
    k
}
