//! The circuits of the operators on an [`Aig`].
//!
//! The circuits are ports of `BitblasterInterface` of Bitwuzla 0.9.1 (MIT, see
//! `LICENSE-BITWUZLA`): ripple-carry adders, a shift-add multiplier, a restoring divider and
//! barrel shifters. Bits are in order from the lowest.

use crate::aig::{Aig, Edge, FALSE, TRUE};
use crate::limits::{Caps, Count, TooLarge};
use crate::term::{Arena, Op, TermId};

/// The graph of a set of terms.
#[derive(Default)]
pub struct Blaster {
    /// The graph.
    pub aig: Aig,
    /// The bits of all terms.
    bits: Vec<Edge>,
    /// The start of the bits of each term plus 1, or 0.
    start: Vec<u32>,
    /// The width from which a product, a quotient and a remainder get fresh bits and no circuit
    /// (see `abstraction`); `None` for circuits everywhere.
    pub abstract_from: Option<u32>,
    /// The terms that got fresh bits, in the order of their creation.
    pub abstracted: Vec<TermId>,
    /// The most bits of all terms; `None` for the default of [`Caps`].
    bits_cap: Option<u32>,
    /// The first count that went over its limit.
    over: Option<TooLarge>,
}

/// The bits of a value, lowest first.
pub type Bits = Vec<Edge>;

impl Blaster {
    /// The bits of a term that was blasted.
    #[must_use]
    pub fn bits(&self, a: &Arena, t: TermId) -> Option<&[Edge]> {
        let s = self.start.get(t.0 as usize).copied().filter(|&s| s > 0)? as usize - 1;
        Some(&self.bits[s..s + a.width(t) as usize])
    }

    /// Sets the limits of the nodes of the graph and of the bits of the terms.
    pub fn set_caps(&mut self, caps: Caps) {
        self.aig.set_cap(caps.nodes);
        self.bits_cap = Some(caps.bits);
    }

    /// The first count that went over its limit. The circuits are then not complete, and the
    /// graph is not to be solved.
    #[must_use]
    pub fn too_large(&self) -> Option<TooLarge> {
        self.over.or_else(|| {
            self.aig.is_full().then(|| TooLarge {
                count: Count::Nodes,
                limit: self.aig.cap(),
            })
        })
    }

    /// Makes the circuits of `roots`. It stops at the first term after a count went over its
    /// limit, see [`Blaster::too_large`].
    ///
    /// # Panics
    ///
    /// For an operator that the rewriter does not make.
    pub fn blast(&mut self, a: &Arena, roots: &[TermId]) {
        self.start.resize(a.len(), 0);
        let bits_cap = self.bits_cap.unwrap_or(Caps::DEFAULT.bits);
        for t in a.cone(roots) {
            if self.too_large().is_some() {
                return;
            }
            if self.start[t.0 as usize] != 0 {
                continue;
            }
            let n = a.node(t);
            let x: Vec<Bits> = n
                .children()
                .filter_map(|c| self.bits(a, c).map(<[Edge]>::to_vec))
                .collect();
            let g = &mut self.aig;
            let fresh = self.abstract_from.is_some_and(|w| n.width >= w);
            let r: Bits = match n.op {
                Op::Mul | Op::Udiv | Op::Urem if fresh => {
                    self.abstracted.push(t);
                    (0..n.width).map(|_| g.input()).collect()
                }
                Op::Const => {
                    let v = a
                        .value(t)
                        .unwrap_or_else(|| unreachable!("a constant has a value"));
                    (0..n.width).map(|i| Edge::constant(v.bit(i))).collect()
                }
                Op::Var => (0..n.width).map(|_| g.input()).collect(),
                Op::Not => x[0].iter().map(|&e| !e).collect(),
                Op::And => zip(&x, |p, q| g.and(p, q)),
                Op::Xor => zip(&x, |p, q| g.xor(p, q)),
                Op::Add => add(g, &x[0], &x[1]),
                Op::Mul => mul(g, &x[0], &x[1]),
                Op::Udiv => divide(g, &x[0], &x[1]).0,
                Op::Urem => divide(g, &x[0], &x[1]).1,
                Op::Shl => {
                    let rev: Bits = x[0].iter().rev().copied().collect();
                    let mut r = shift_right(g, &rev, &x[1], FALSE);
                    r.reverse();
                    r
                }
                Op::Lshr => shift_right(g, &x[0], &x[1], FALSE),
                Op::Ashr => shift_right(g, &x[0], &x[1], x[0][x[0].len() - 1]),
                Op::Eq => {
                    let d = zip(&x, |p, q| !g.xor(p, q));
                    vec![d.into_iter().fold(TRUE, |r, e| g.and(r, e))]
                }
                Op::Ult => vec![ult(g, &x[0], &x[1])],
                Op::Slt => {
                    // The order of signed numbers is the unsigned one with the sign bits flipped.
                    let flip = |v: &Bits| {
                        let mut v = v.clone();
                        if let Some(s) = v.last_mut() {
                            *s = !*s;
                        }
                        v
                    };
                    vec![ult(g, &flip(&x[0]), &flip(&x[1]))]
                }
                Op::Ite => x[1]
                    .iter()
                    .zip(&x[2])
                    .map(|(&p, &q)| g.ite(x[0][0], p, q))
                    .collect(),
                Op::Concat => x[1].iter().chain(&x[0]).copied().collect(),
                Op::Extract => {
                    let lo = n.args[1] as usize;
                    x[0][lo..lo + n.width as usize].to_vec()
                }
                op => unreachable!("the rewriter removes {op:?}"),
            };
            debug_assert_eq!(r.len(), n.width as usize);
            if self.bits.len() >= bits_cap as usize {
                self.over = Some(TooLarge {
                    count: Count::Bits,
                    limit: bits_cap,
                });
                return;
            }
            self.start[t.0 as usize] = self.bits.len() as u32 + 1;
            self.bits.extend(r);
        }
    }
}

impl Blaster {
    /// A graph in which the products, quotients and remainders of `from` bits or more get fresh
    /// bits.
    #[must_use]
    pub fn abstracting(from: Option<u32>) -> Self {
        Self {
            abstract_from: from,
            ..Self::default()
        }
    }

    /// The circuit of a product, a quotient or a remainder of bits.
    ///
    /// # Panics
    ///
    /// For another operator.
    pub fn circuit(&mut self, op: Op, x: &[Edge], s: &[Edge]) -> Bits {
        let g = &mut self.aig;
        match op {
            Op::Mul => mul(g, x, s),
            Op::Udiv => divide(g, x, s).0,
            Op::Urem => divide(g, x, s).1,
            op => unreachable!("{op:?} has no abstraction"),
        }
    }
}

fn zip(x: &[Bits], mut f: impl FnMut(Edge, Edge) -> Edge) -> Bits {
    x[0].iter().zip(&x[1]).map(|(&p, &q)| f(p, q)).collect()
}

/// The sum and the carry of two bits.
fn half_adder(g: &mut Aig, a: Edge, b: Edge) -> (Edge, Edge) {
    (g.xor(a, b), g.and(a, b))
}

/// The sum and the carry of three bits.
fn full_adder(g: &mut Aig, a: Edge, b: Edge, c: Edge) -> (Edge, Edge) {
    let (s, c1) = half_adder(g, a, b);
    let (s, c2) = half_adder(g, s, c);
    (s, g.or(c1, c2))
}

fn add(g: &mut Aig, a: &[Edge], b: &[Edge]) -> Bits {
    let mut c = FALSE;
    let mut r = Vec::with_capacity(a.len());
    for (&p, &q) in a.iter().zip(b) {
        let (s, c1) = full_adder(g, p, q, c);
        r.push(s);
        c = c1;
    }
    r
}

fn mul(g: &mut Aig, a: &[Edge], b: &[Edge]) -> Bits {
    // The rows are made for the bits of `b`: the operand with more constant 0 bits gives fewer.
    let zeros = |x: &[Edge]| x.iter().filter(|&&e| e == FALSE).count();
    let (a, b) = if (zeros(a), b) > (zeros(b), a) {
        (b, a)
    } else {
        (a, b)
    };
    let mut r: Bits = a.iter().map(|&p| g.and(p, b[0])).collect();
    for (i, &q) in b.iter().enumerate().skip(1).filter(|&(_, &q)| q != FALSE) {
        if g.is_full() {
            break;
        }
        let mut c = FALSE;
        for j in i..a.len() {
            let p = g.and(a[j - i], q);
            (r[j], c) = full_adder(g, r[j], p, c);
        }
    }
    r
}

/// `a < b`.
fn ult(g: &mut Aig, a: &[Edge], b: &[Edge]) -> Edge {
    a.iter().zip(b).fold(FALSE, |r, (&p, &q)| {
        let (lt, gt) = (g.and(!p, q), g.and(p, !q));
        let keep = g.and(!gt, r);
        g.or(lt, keep)
    })
}

/// Shift to the right with `fill` from the top; a shift of the width or more gives only `fill`.
fn shift_right(g: &mut Aig, a: &[Edge], by: &[Edge], fill: Edge) -> Bits {
    let w = a.len();
    let stages = w.next_power_of_two().trailing_zeros() as usize;
    let mut r = a.to_vec();
    for (i, &s) in by.iter().enumerate().take(stages) {
        let step = 1 << i;
        r = (0..w)
            .map(|j| {
                let from = r.get(j + step).copied().unwrap_or(fill);
                g.ite(s, from, r[j])
            })
            .collect();
    }
    let far = by.iter().skip(stages).fold(FALSE, |f, &s| g.or(f, s));
    r.into_iter().map(|e| g.ite(far, fill, e)).collect()
}

/// The quotient and the remainder of a restoring divider. A divisor of 0 gives all ones and the
/// dividend, as SMT-LIB defines.
fn divide(g: &mut Aig, a: &[Edge], b: &[Edge]) -> (Bits, Bits) {
    let w = a.len();
    let d: Bits = b.iter().map(|&e| !e).collect();
    let mut quot = vec![FALSE; w];
    // `rem[0]` takes the next bit of the dividend, the rest is the remainder so far.
    let mut rem = vec![FALSE; w + 1];
    let mut carry = vec![TRUE; w + 1];
    for i in (0..w).rev() {
        if g.is_full() {
            break;
        }
        rem[0] = a[i];
        for j in 0..w {
            let any = g.or(d[j], carry[j]);
            let (p, q) = (g.and(any, rem[j]), g.and(d[j], carry[j]));
            carry[j + 1] = g.or(p, q);
        }
        let q = carry[w];
        quot[i] = q;
        let mut prev = rem[0];
        for j in 0..w {
            let s = g.xor(d[j], carry[j]);
            let s = g.and(s, q);
            let t = g.xor(s, prev);
            prev = std::mem::replace(&mut rem[j + 1], t);
        }
    }
    (quot, rem[1..].to_vec())
}
