//! Equal parities: two literals that are the XOR of the same terms.
//!
//! A carry-less product is the case that needs it. One circuit builds a result bit as a chain of
//! `mux(b_i, r ^ a_i, r)`, the other as a balanced XOR tree over the products `a_i & b_j`. No
//! inner node of one has a partner in the other, and a solver needs a number of conflicts that
//! grows exponentially with the terms.
//!
//! Every gate that is a parity gives an equation over GF(2), over nodes that are not replaced and
//! products of two literals:
//!
//! - `g = a ^ b` for an XOR gate;
//! - `g = !(q ^ s)` for `g = !(s & !q) & !(!s & q)`, an XOR made of ANDs;
//! - `g = !(q ^ (s & r))` for `g = !(s & p) & !(!s & q)` with `p = q ^ r`: a multiplexer whose two
//!   data differ by an XOR adds a product to `q`;
//! - `g = x & y` for an AND gate, used only where the product comes from such a multiplexer on the
//!   other side.
//!
//! Two literals `a` and `b` are equal when the sum of some of these equations is `a ^ b = 0`. The
//! equations are found from the two literals down, each node expanded once, so a comparison is
//! linear in the two trees ([`MIN_GATES`], [`MAX_GATES`]). A sum of equations stays valid when more
//! nodes are merged, so a checker can repeat it at any later point of the proof.
//!
//! When a few terms are left ([`MAX_REST`]), `a ^ b` is their sum, and the solver is asked whether
//! that can be 1. This is the same question with nearly all of the logic gone. A circuit where the
//! optimisation changed one of the products has such a rest.

use std::collections::BTreeMap;

use crate::cnf::Encoder;
use crate::cone::{Cone, Lit};
use crate::hash::{Shape, shape};

/// The gates that one comparison expands at most. A proposed bound: a carry-less product of 128
/// bits has parities of 128 terms, which are at most 512 gates on the two sides.
const MAX_GATES: usize = 1024;

/// A comparison of fewer gates is left to the truth tables and the solver, which decide it with a
/// few conflicts.
const MIN_GATES: usize = 8;

/// The terms that a comparison leaves to the solver at most.
const MAX_REST: usize = 4;

/// A gate as an equation over GF(2). The numbers are gates of the cone; every other node is read
/// through the merges.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Linear {
    /// The gate is the XOR of its fanins.
    Xor(u32),
    /// The gate is the product of its fanins.
    And(u32),
    /// The gate `g`, the AND of the complements of the gates `s & !q` and `!s & q`: it is
    /// `!(q ^ s)`.
    XorOfAnds {
        /// The gate.
        g: u32,
        /// The gate `s & !q`.
        on: u32,
        /// The gate `!s & q`.
        off: u32,
    },
    /// The gate `g`, the AND of the complements of the gates `s & p` and `!s & q`, where `p` is
    /// `q ^ r`: it is `!(q ^ (s & r))`.
    Mux {
        /// The gate.
        g: u32,
        /// The gate `s & p`.
        on: u32,
        /// The gate `!s & q`.
        off: u32,
        /// The XOR gate that `p` stands for.
        data: u32,
    },
}

/// The proof of an equality by parities: the two literals, these equations and the terms of the
/// rest have the sum 0 over GF(2), and the sum of the rest is 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Parity {
    /// The equations, each used once.
    pub gates: Vec<Linear>,
    /// Products of two literals whose sum a solver call proved to be 0, given the steps before.
    pub rest: Vec<[Lit; 2]>,
}

impl Linear {
    /// The equation with every gate number read through `f`.
    pub(crate) fn map(self, f: impl Fn(u32) -> u32) -> Linear {
        match self {
            Linear::Xor(g) => Linear::Xor(f(g)),
            Linear::And(g) => Linear::And(f(g)),
            Linear::XorOfAnds { g, on, off } => Linear::XorOfAnds {
                g: f(g),
                on: f(on),
                off: f(off),
            },
            Linear::Mux { g, on, off, data } => Linear::Mux {
                g: f(g),
                on: f(on),
                off: f(off),
                data: f(data),
            },
        }
    }
}

/// A sum over GF(2): the nodes and the products that occur an odd number of times, and the
/// constant.
#[derive(Default)]
struct Sum {
    nodes: BTreeMap<u32, bool>,
    products: BTreeMap<(Lit, Lit), bool>,
    one: bool,
}

impl Sum {
    fn add(&mut self, l: Lit) {
        self.one ^= l.is_compl();
        if l.node() != 0 {
            *self.nodes.entry(l.node()).or_default() ^= true;
        }
    }

    /// Adds `x & y`.
    fn add_product(&mut self, x: Lit, y: Lit) {
        match shape(false, x, y) {
            Shape::Same(l) => self.add(l),
            Shape::Key((_, x, y), _) => *self.products.entry((x, y)).or_default() ^= true,
        }
    }
}

/// What a gate is as a parity of what it reads.
enum Reads {
    Xor(Lit, Lit),
    /// `!(q ^ (s & r))`.
    Product(Lit, Lit, Lit),
}

/// The fanins of node `n`, read through the merges, when it is an AND gate.
fn and_of(cone: &Cone, enc: &Encoder, n: u32) -> Option<[Lit; 2]> {
    (cone.is_gate(n) && !cone.is_xor(n)).then(|| cone.fanins(n).map(|f| enc.canon(f)))
}

/// Node `n`, which is not replaced, as an equation.
fn linear(cone: &Cone, enc: &Encoder, n: u32) -> Option<(Linear, Reads)> {
    if cone.is_xor(n) {
        let [a, b] = cone.fanins(n).map(|f| enc.canon(f));
        return Some((Linear::Xor(n), Reads::Xor(a, b)));
    }
    let [x, y] = and_of(cone, enc, n)?;
    if !x.is_compl() || !y.is_compl() {
        return None;
    }
    let (x, y) = (x.node(), y.node());
    let ([a, b], [c, d]) = (and_of(cone, enc, x)?, and_of(cone, enc, y)?);
    // `!(s & p) & !(!s & q)` with each operand as the select.
    for (s, p, t, q) in [(a, b, c, d), (a, b, d, c), (b, a, c, d), (b, a, d, c)] {
        if s != !t {
            continue;
        }
        if p == !q {
            let eq = Linear::XorOfAnds {
                g: n,
                on: x,
                off: y,
            };
            return Some((eq, Reads::Xor(!q, s)));
        }
        for (s, p, q, on, off) in [(s, p, q, x, y), (t, q, p, y, x)] {
            if !cone.is_xor(p.node()) {
                continue;
            }
            let [u, v] = cone.fanins(p.node()).map(|f| enc.canon(f));
            for (u, v) in [(u, v), (v, u)] {
                if u.node() == q.node() {
                    let r = v.flip(p.is_compl() ^ u.is_compl() ^ q.is_compl());
                    let data = p.node();
                    let eq = Linear::Mux {
                        g: n,
                        on,
                        off,
                        data,
                    };
                    return Some((eq, Reads::Product(q, s, r)));
                }
            }
        }
    }
    None
}

/// The equations that take `a ^ b` to a few terms, whose sum is 1 exactly when `a` and `b`
/// differ. Without terms the two are equal.
pub(crate) fn reduce(cone: &Cone, enc: &Encoder, a: Lit, b: Lit) -> Option<Parity> {
    let (a, b) = (enc.canon(a), enc.canon(b));
    // Two gates that are no parities are left to the solver at once.
    if [a, b].iter().any(|l| linear(cone, enc, l.node()).is_none()) {
        return None;
    }
    let mut sum = Sum::default();
    sum.add(a);
    sum.add(b);
    let mut gates = Vec::new();
    let mut leaves = Vec::new();
    // The fanins of a node are before it, so a node taken from the end is complete.
    while let Some((n, odd)) = sum.nodes.pop_last() {
        if !odd {
            continue;
        }
        let Some((eq, reads)) = linear(cone, enc, n) else {
            leaves.push(n);
            continue;
        };
        if gates.len() >= MAX_GATES {
            return None;
        }
        gates.push(eq);
        match reads {
            Reads::Xor(x, y) => {
                sum.add(x);
                sum.add(y);
            }
            Reads::Product(q, s, r) => {
                sum.one ^= true;
                sum.add(q);
                sum.add_product(s, r);
            }
        }
        // `n` itself was the literal without a complement.
    }
    if gates.len() < MIN_GATES {
        return None;
    }
    // A product of one side is a gate on the other.
    let mut rest = Vec::new();
    for n in leaves {
        match and_of(cone, enc, n).map(|[x, y]| shape(false, x, y)) {
            Some(Shape::Key((_, x, y), _)) if sum.products.contains_key(&(x, y)) => {
                gates.push(Linear::And(n));
                sum.add_product(x, y);
            }
            _ => rest.push([Lit::TRUE, Lit::new(n, false)]),
        }
        if rest.len() > MAX_REST {
            return None;
        }
    }
    let odd = sum.products.iter().filter(|p| *p.1);
    rest.extend(odd.map(|(&(x, y), _)| [x, y]));
    if sum.one {
        rest.push([Lit::TRUE; 2]);
    }
    (rest.len() <= MAX_REST).then_some(Parity { gates, rest })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;

    /// A chain and a tree over the same six leaves.
    #[test]
    fn a_parity_and_its_complement_leave_the_constant() {
        let mut c = Cone::new(6, 0);
        let x: Vec<Lit> = (0..6).map(|i| c.leaf(i).unwrap()).collect();
        let mut xor = |a, b| c.xor(a, b).unwrap();
        let a = x[1..].iter().fold(x[0], |a, &l| xor(a, l));
        let [p, q, r] = [0, 2, 4].map(|i| xor(x[i], !x[i + 1]));
        let b = xor(q, p);
        let b = xor(b, r);
        let enc = Encoder::new(&c);
        let rest = |b| reduce(&c, &enc, a, b).unwrap().rest;
        // Three complemented leaves complement the parity.
        assert_eq!(rest(!b), Vec::<[Lit; 2]>::new());
        assert_eq!(rest(b), [[Lit::TRUE; 2]], "the sum is 1 for all values");
    }
}
