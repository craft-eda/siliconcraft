//! Random formulas for tests, the same for the same seed.

use craft_core::rng::{mix, step};

use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// A random formula.
pub struct Random {
    /// The terms.
    pub arena: Arena,
    /// The assertions.
    pub assertions: Vec<TermId>,
}

const SAME: [Op; 14] = [
    Op::And,
    Op::Or,
    Op::Xor,
    Op::Add,
    Op::Sub,
    Op::Mul,
    Op::Udiv,
    Op::Urem,
    Op::Sdiv,
    Op::Srem,
    Op::Smod,
    Op::Shl,
    Op::Lshr,
    Op::Ashr,
];
const COMPARE: [Op; 5] = [Op::Eq, Op::Ult, Op::Ule, Op::Slt, Op::Sle];

/// The state of a generator: the terms, the truth values and the stream of numbers. The order of
/// the draws from the stream is part of the formula of a seed.
struct Gen {
    a: Arena,
    state: u64,
    /// Terms of the full width.
    words: Vec<TermId>,
    /// Truth values.
    bits: Vec<TermId>,
    w: u32,
}

impl Gen {
    fn pick(&mut self, n: usize) -> usize {
        (step(&mut self.state) % n as u64) as usize
    }

    /// The start: the variables, and some of the values 0, 1, the largest and the sign bit.
    fn new(seed: u64, width: u32, vars: u32) -> Self {
        let mut g = Self {
            a: Arena::default(),
            state: mix(seed),
            words: Vec::new(),
            bits: Vec::new(),
            w: width,
        };
        let w = width;
        g.words = (0..vars).map(|i| g.a.var(&format!("v{i}"), w)).collect();
        for v in [
            Bv::zero(w),
            Bv::ones(w),
            Bv::from_u64(w, 1),
            Bv::one_hot(w, w - 1),
        ] {
            if g.pick(2) == 0 {
                let t = g.a.constant(&v);
                g.words.push(t);
            }
        }
        let limbs = (0..w.div_ceil(64))
            .map(|_| g.pick(usize::MAX) as u64)
            .collect();
        let t = g.a.constant(&Bv::from_limbs(w, limbs));
        g.words.push(t);
        g
    }

    /// The arms that make one operator, a comparison, an ite or a connective of truth values.
    fn basic(&mut self, k: usize, x: TermId, y: TermId) {
        let w = self.w;
        match k {
            0..=4 => {
                let op = SAME[self.pick(SAME.len())];
                let t = self.a.intern(op, w, [x.0, y.0, 0]);
                self.words.push(t);
            }
            5 => {
                let op = [Op::Not, Op::Neg][self.pick(2)];
                let t = self.a.intern(op, w, [x.0, 0, 0]);
                self.words.push(t);
            }
            6 | 7 => {
                let op = COMPARE[self.pick(COMPARE.len())];
                let t = self.a.intern(op, 1, [x.0, y.0, 0]);
                self.bits.push(t);
            }
            8 => {
                let n = self.bits.len();
                let i = self.pick(n);
                let c = self.bits[i];
                let t = self.a.intern(Op::Ite, w, [c.0, x.0, y.0]);
                self.words.push(t);
            }
            _ => {
                let n = self.bits.len();
                let i = self.pick(n);
                let j = self.pick(n);
                let (p, q) = (self.bits[i], self.bits[j]);
                let op = [Op::And, Op::Or, Op::Xor, Op::Eq][self.pick(4)];
                let t = self.a.intern(op, 1, [p.0, q.0, 0]);
                self.bits.push(t);
            }
        }
    }

    /// One more term or truth value.
    fn step(&mut self) {
        let w = self.w;
        let n = self.words.len();
        let i = self.pick(n);
        let j = self.pick(n);
        let (x, y) = (self.words[i], self.words[j]);
        let some_bits = !self.bits.is_empty();
        let k = self.pick(33);
        match k {
            0..=7 => self.basic(k, x, y),
            8 | 9 if some_bits => self.basic(k, x, y),
            12 => shared_summand(self, x, y),
            13 => product_of_sum(self, x, y),
            32 if w > 1 => and_of_concats(self, x, y),
            30 | 31 => identity(self, x, y),
            14 => negated_difference(self, x, y),
            10 if w > 1 => window(self, x, y),
            11 => shared_operand(self, x, y),
            16..=19 if some_bits => equality(self, x, y),
            20 | 21 if some_bits => order(self, x, y),
            22..=24 if some_bits => nested_ite(self, x, y),
            25..=27 => sum_or_product(self, x, y),
            28 | 29 => shift_or_quotient(self, x, y),
            _ if w > 1 => part(self, x, y),
            _ => {}
        }
    }
}

/// A formula over `vars` variables of `width` bits with about `terms` operators and one to three
/// assertions. Constants are often 0, 1, the largest value or the sign bit.
#[must_use]
pub fn random(seed: u64, width: u32, vars: u32, terms: usize) -> Random {
    let mut g = Gen::new(seed, width, vars);
    for _ in 0..terms {
        g.step();
    }
    let Gen {
        mut a,
        mut state,
        words,
        bits,
        ..
    } = g;
    let mut pick = |n: usize| (step(&mut state) % n as u64) as usize;
    let mut assertions = Vec::new();
    for _ in 0..=pick(3) {
        // The last terms use the most operators.
        let late = |v: &[TermId], p: usize| v[v.len() - 1 - p % v.len().min(4)];
        let (x, y) = (late(&words, pick(64)), words[pick(words.len())]);
        let c = COMPARE[pick(COMPARE.len())];
        let t = if bits.is_empty() || pick(3) == 0 {
            a.intern(c, 1, [x.0, y.0, 0])
        } else {
            late(&bits, pick(64))
        };
        assertions.push(if pick(3) == 0 {
            a.intern(Op::Not, 1, [t.0, 0, 0])
        } else {
            t
        });
    }
    Random {
        arena: a,
        assertions,
    }
}

/// Shapes of the arithmetic normal form: a shared summand on two sides, a product
/// with a sum, and a negation.
fn shared_summand(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let z = words[pick(words.len())];
    let (p, q) = (
        a.intern(Op::Add, w, [x.0, z.0, 0]),
        a.intern(Op::Add, w, [y.0, z.0, 0]),
    );
    bits.push(a.intern(COMPARE[pick(COMPARE.len())], 1, [p.0, q.0, 0]));
    words.push(p);
}

fn product_of_sum(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let z = words[pick(words.len())];
    let s = a.intern(Op::Add, w, [y.0, z.0, 0]);
    let (m, n) = (
        a.intern(Op::Mul, w, [x.0, y.0, 0]),
        a.intern(Op::Mul, w, [x.0, z.0, 0]),
    );
    let (l, r) = (
        a.intern(Op::Mul, w, [x.0, s.0, 0]),
        a.intern(Op::Add, w, [m.0, n.0, 0]),
    );
    // Equal, or off by one, so that both answers occur.
    let r = if pick(2) == 0 {
        r
    } else {
        let one = a.constant(&Bv::from_u64(w, 1));
        a.intern(Op::Add, w, [r.0, one.0, 0])
    };
    bits.push(a.intern(Op::Eq, 1, [l.0, r.0, 0]));
    words.push(l);
}

/// The and of two concatenations, one with zeros or ones on top and the other with
/// zeros or ones at the bottom, and of their complements.
fn and_of_concats(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits: _,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let k = 1 + pick(w as usize - 1) as u32;
    let end = |a: &mut Arena, w: u32, ones: bool| {
        a.constant(&if ones { Bv::ones(w) } else { Bv::zero(w) })
    };
    let (top, bottom) = (pick(2) == 0, pick(2) == 0);
    let (top, bottom) = (end(a, w - k, top), end(a, k, bottom));
    let (h, l) = (
        a.intern(Op::Extract, w - k, [x.0, 0, 0]),
        a.intern(Op::Extract, k, [y.0, 0, 0]),
    );
    let (mut p, mut q) = (
        a.intern(Op::Concat, w, [top.0, l.0, 0]),
        a.intern(Op::Concat, w, [h.0, bottom.0, 0]),
    );
    if pick(2) == 0 {
        p = a.intern(Op::Not, w, [p.0, 0, 0]);
        q = a.intern(Op::Not, w, [q.0, 0, 0]);
    }
    words.push(a.intern(Op::And, w, [p.0, q.0, 0]));
}

/// Identities of the wide rules of the normal form, or off by one: division and
/// remainder, bitwise operators as sums, shifted terms, and the signed forms.
fn identity(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let op = |a: &mut Arena, op: Op, p: TermId, q: TermId| {
        let w = if op == Op::Ult { 1 } else { w };
        a.intern(op, w, [p.0, q.0, 0])
    };
    let (l, r) = match pick(7) {
        0 | 6 => {
            let signed = pick(2) == 0;
            let (d, m) = if signed {
                (Op::Sdiv, Op::Srem)
            } else {
                (Op::Udiv, Op::Urem)
            };
            let (q, m) = (op(a, d, x, y), op(a, m, x, y));
            let p = op(a, Op::Mul, q, y);
            (op(a, Op::Add, p, m), x)
        }
        1 => {
            let (s, c) = (op(a, Op::Add, x, y), op(a, Op::And, x, y));
            let c2 = op(a, Op::Add, c, c);
            let bit = [Op::Xor, Op::Or][pick(2)];
            let l = op(a, bit, x, y);
            let r = op(a, Op::Sub, s, if bit == Op::Xor { c2 } else { c });
            (l, r)
        }
        2 => {
            let (o, n) = (op(a, Op::Or, x, y), op(a, Op::And, x, y));
            let (nx, ny) = (
                a.intern(Op::Not, w, [x.0, 0, 0]),
                a.intern(Op::Not, w, [y.0, 0, 0]),
            );
            let (p, q) = (op(a, Op::And, x, ny), op(a, Op::And, nx, y));
            let (m1, m2) = (op(a, Op::Mul, o, n), op(a, Op::Mul, p, q));
            (op(a, Op::Add, m1, m2), op(a, Op::Mul, x, y))
        }
        3 => {
            let one = a.constant(&Bv::from_u64(w, 1));
            let (s, c) = (op(a, Op::Xor, x, y), op(a, Op::And, x, y));
            let c = op(a, Op::Shl, c, one);
            (op(a, Op::Add, s, c), op(a, Op::Add, x, y))
        }
        4 => {
            let one = a.constant(&Bv::from_u64(w, 1));
            let (p, q) = (op(a, Op::Mul, x, y), op(a, Op::Shl, y, one));
            (op(a, Op::Shl, p, one), op(a, Op::Mul, x, q))
        }
        _ => {
            let m = op(a, Op::Urem, x, y);
            bits.push(op(a, Op::Ult, m, y));
            (m, x)
        }
    };
    let r = if pick(2) == 0 {
        r
    } else {
        let one = a.constant(&Bv::from_u64(w, 1));
        a.intern(Op::Add, w, [r.0, one.0, 0])
    };
    bits.push(a.intern(Op::Eq, 1, [l.0, r.0, 0]));
    words.push(l);
}

fn negated_difference(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits: _,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let n = a.intern(Op::Neg, w, [y.0, 0, 0]);
    let t = a.intern(Op::Add, w, [x.0, n.0, 0]);
    let m = a.intern(Op::Mul, w, [t.0, x.0, 0]);
    words.push(if pick(2) == 0 { t } else { m });
}

/// A window on a concatenation of two terms, one of them an and, an ite, a sum or a
/// complement, as the rules of extract and concat match them.
fn window(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let z = words[pick(words.len())];
    let top = match pick(4) {
        0 => a.intern(Op::And, w, [x.0, y.0, 0]),
        1 if !bits.is_empty() => {
            let c = bits[pick(bits.len())];
            a.intern(Op::Ite, w, [c.0, x.0, y.0])
        }
        2 => a.intern(Op::Add, w, [x.0, y.0, 0]),
        _ => a.intern(Op::Not, w, [x.0, 0, 0]),
    };
    // Sometimes a value, as the rule for the and of two concatenations has it.
    let z = match pick(4) {
        0 => a.constant(&Bv::zero(w)),
        1 => a.constant(&Bv::ones(w)),
        _ => z,
    };
    let (h, l) = if pick(2) == 0 { (top, z) } else { (z, top) };
    let c = a.intern(Op::Concat, 2 * w, [h.0, l.0, 0]);
    let c = if pick(3) == 0 {
        a.intern(Op::Not, 2 * w, [c.0, 0, 0])
    } else {
        c
    };
    let lo = pick(w as usize + 1) as u32;
    words.push(a.intern(Op::Extract, w, [c.0, lo, 0]));
}

/// Two terms that share an operand, joined by an and, as the rules for the and of
/// ands, complements, or and exclusive or match them.
fn shared_operand(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let z = words[pick(words.len())];
    let shape = |a: &mut Arena, k: usize, p: TermId, q: TermId| match k {
        0 => a.intern(Op::And, w, [p.0, q.0, 0]),
        1 => a.intern(Op::Xor, w, [p.0, q.0, 0]),
        2 => {
            let t = a.intern(Op::And, w, [p.0, q.0, 0]);
            a.intern(Op::Not, w, [t.0, 0, 0])
        }
        _ => {
            let (m, n) = (
                a.intern(Op::Not, w, [p.0, 0, 0]),
                a.intern(Op::Not, w, [q.0, 0, 0]),
            );
            let t = a.intern(Op::And, w, [m.0, n.0, 0]);
            a.intern(Op::Not, w, [t.0, 0, 0])
        }
    };
    let (p, q) = (shape(a, pick(4), x, y), shape(a, pick(4), x, z));
    let (p, q) = if pick(4) == 0 {
        (a.intern(Op::Not, w, [p.0, 0, 0]), q)
    } else {
        (p, q)
    };
    words.push(a.intern(Op::And, w, [p.0, q.0, 0]));
    // Two orders with the operands swapped, and their complements.
    let o = [Op::Ult, Op::Slt][pick(2)];
    let (l, r) = (a.intern(o, 1, [x.0, y.0, 0]), a.intern(o, 1, [y.0, x.0, 0]));
    let (l, r) = if pick(2) == 0 {
        (
            a.intern(Op::Not, 1, [l.0, 0, 0]),
            a.intern(Op::Not, 1, [r.0, 0, 0]),
        )
    } else {
        (l, r)
    };
    bits.push(a.intern(Op::And, 1, [l.0, r.0, 0]));
}

/// An equality of the shapes that its rules match: ites with a common condition or
/// branch, a value with an and or an or, a value with a product, and a difference.
fn equality(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let (c, z) = (bits[pick(bits.len())], words[pick(words.len())]);
    let ite = |a: &mut Arena, p: TermId, q: TermId| a.intern(Op::Ite, w, [c.0, p.0, q.0]);
    let t = match pick(7) {
        0 => {
            let (p, q) = (ite(a, x, y), ite(a, x, z));
            a.intern(Op::Eq, 1, [p.0, q.0, 0])
        }
        1 => {
            let i = ite(a, x, y);
            a.intern(Op::Eq, 1, [x.0, i.0, 0])
        }
        2 => {
            let i = ite(a, y, x);
            let n = a.intern(Op::Not, w, [i.0, 0, 0]);
            a.intern(Op::Eq, 1, [x.0, n.0, 0])
        }
        3 | 4 => {
            let k = a.constant(&Bv::from_limbs(
                w,
                (0..w.div_ceil(64))
                    .map(|_| pick(usize::MAX) as u64)
                    .collect(),
            ));
            let e = if pick(2) == 0 {
                a.intern(Op::And, w, [x.0, y.0, 0])
            } else {
                let (m, n) = (
                    a.intern(Op::Not, w, [x.0, 0, 0]),
                    a.intern(Op::Not, w, [y.0, 0, 0]),
                );
                let t = a.intern(Op::And, w, [m.0, n.0, 0]);
                a.intern(Op::Not, w, [t.0, 0, 0])
            };
            a.intern(Op::Eq, 1, [k.0, e.0, 0])
        }
        5 => {
            let k = a.constant(&Bv::from_u64(w, 2 * pick(8) as u64 + 1));
            let m = a.intern(Op::Mul, w, [k.0, x.0, 0]);
            a.intern(Op::Eq, 1, [m.0, y.0, 0])
        }
        _ => {
            // x - y = z, and (x / y) * y = 0.
            let (one, ny) = (
                a.constant(&Bv::from_u64(w, 1)),
                a.intern(Op::Not, w, [y.0, 0, 0]),
            );
            let neg = a.intern(Op::Add, w, [one.0, ny.0, 0]);
            let d = a.intern(Op::Add, w, [x.0, neg.0, 0]);
            let u = a.intern(Op::Udiv, w, [x.0, y.0, 0]);
            let m = a.intern(Op::Mul, w, [u.0, y.0, 0]);
            let zero = a.constant(&Bv::zero(w));
            let e = a.intern(Op::Eq, 1, [d.0, z.0, 0]);
            let f = a.intern(Op::Eq, 1, [m.0, zero.0, 0]);
            bits.push(e);
            f
        }
    };
    bits.push(t);
}

/// An order of two ites with a common condition and branch, of two concatenations with
/// a common part, and of 0 with a quotient.
fn order(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let (c, z) = (bits[pick(bits.len())], words[pick(words.len())]);
    let o = [Op::Ult, Op::Slt, Op::Ule, Op::Sle][pick(4)];
    let t = match pick(4) {
        0 | 1 => {
            let (p, q) = (
                a.intern(Op::Ite, w, [c.0, x.0, y.0]),
                a.intern(Op::Ite, w, [c.0, if pick(2) == 0 { x } else { z }.0, z.0]),
            );
            let (p, q) = if pick(2) == 0 {
                (
                    a.intern(Op::Not, w, [p.0, 0, 0]),
                    a.intern(Op::Not, w, [q.0, 0, 0]),
                )
            } else {
                (p, q)
            };
            a.intern(o, 1, [p.0, q.0, 0])
        }
        2 if w > 1 => {
            let (p, q) = (
                a.intern(Op::Concat, 2 * w, [x.0, y.0, 0]),
                a.intern(Op::Concat, 2 * w, [z.0, y.0, 0]),
            );
            let (p, q) = if pick(2) == 0 { (p, q) } else { (q, p) };
            a.intern(o, 1, [p.0, q.0, 0])
        }
        _ => {
            let k = a.constant(&Bv::from_limbs(
                w,
                (0..w.div_ceil(64))
                    .map(|_| pick(usize::MAX) as u64)
                    .collect(),
            ));
            let (zero, q) = (
                a.constant(&Bv::zero(w)),
                a.intern(Op::Udiv, w, [k.0, x.0, 0]),
            );
            a.intern(Op::Slt, 1, [zero.0, q.0, 0])
        }
    };
    bits.push(t);
}

/// An ite with a branch that is an ite, a complement of one, a concatenation or an
/// operator with a part that the other branch has.
fn nested_ite(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let (c, d) = (bits[pick(bits.len())], bits[pick(bits.len())]);
    let z = words[pick(words.len())];
    let not = |a: &mut Arena, t: TermId| a.intern(Op::Not, w, [t.0, 0, 0]);
    let inner = |a: &mut Arena, p: TermId, q: TermId| a.intern(Op::Ite, w, [d.0, p.0, q.0]);
    let t = match pick(5) {
        0 => {
            // The inner ite has the outer branch in one of its branches.
            let (i, j) = (inner(a, x, y), inner(a, y, x));
            let (i, j) = if pick(2) == 0 {
                (i, j)
            } else {
                (not(a, i), not(a, j))
            };
            let (p, q) = if pick(2) == 0 { (i, x) } else { (j, y) };
            if pick(2) == 0 {
                a.intern(Op::Ite, w, [c.0, p.0, q.0])
            } else {
                a.intern(Op::Ite, w, [c.0, q.0, p.0])
            }
        }
        1 => {
            let i = inner(a, x, y);
            let i = if pick(2) == 0 { i } else { not(a, i) };
            let c2 = if pick(2) == 0 { c } else { d };
            if pick(2) == 0 {
                a.intern(Op::Ite, w, [c2.0, i.0, z.0])
            } else {
                a.intern(Op::Ite, w, [c2.0, z.0, i.0])
            }
        }
        2 if w > 1 => {
            let k = 1 + pick(w as usize - 1) as u32;
            let lo = a.intern(Op::Extract, k, [y.0, 0, 0]);
            let (h0, h1) = (
                a.intern(Op::Extract, w - k, [x.0, 0, 0]),
                a.intern(Op::Extract, w - k, [z.0, 0, 0]),
            );
            let (p, q) = (
                a.intern(Op::Concat, w, [h0.0, lo.0, 0]),
                a.intern(Op::Concat, w, [h1.0, lo.0, 0]),
            );
            let (p, q) = if pick(2) == 0 { (p, q) } else { (not(a, p), q) };
            a.intern(Op::Ite, w, [c.0, p.0, q.0])
        }
        _ => {
            let o = [Op::Add, Op::And, Op::Mul, Op::Udiv, Op::Urem][pick(5)];
            let (p, q) = (a.intern(o, w, [x.0, y.0, 0]), a.intern(o, w, [x.0, z.0, 0]));
            let (p, q) = if pick(3) == 0 { (q, p) } else { (p, q) };
            a.intern(Op::Ite, w, [c.0, p.0, q.0])
        }
    };
    words.push(t);
}

/// A sum or a product of the shapes that its rules match: a negation of a sum with a
/// product, a negated quotient times the divisor, a value times a sum or a shift, a
/// negation times a term, and a term with an ite that has a 0 in a branch.
fn sum_or_product(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let one = a.constant(&Bv::from_u64(w, 1));
    let neg = |a: &mut Arena, t: TermId| {
        let n = a.intern(Op::Not, w, [t.0, 0, 0]);
        a.intern(Op::Add, w, [one.0, n.0, 0])
    };
    let k = a.constant(&Bv::from_limbs(
        w,
        (0..w.div_ceil(64))
            .map(|_| pick(usize::MAX) as u64)
            .collect(),
    ));
    let t = match pick(7) {
        0 => {
            let m = a.intern(Op::Mul, w, [x.0, y.0, 0]);
            let s = a.intern(Op::Add, w, [x.0, m.0, 0]);
            neg(a, s)
        }
        1 => {
            let q = a.intern(Op::Udiv, w, [x.0, y.0, 0]);
            let m = a.intern(Op::Mul, w, [q.0, y.0, 0]);
            let n = neg(a, m);
            a.intern(Op::Add, w, [x.0, n.0, 0])
        }
        2 => {
            let s = a.intern(Op::Add, w, [k.0, y.0, 0]);
            a.intern(Op::Mul, w, [x.0, s.0, 0])
        }
        3 => {
            let s = a.intern(Op::Shl, w, [k.0, y.0, 0]);
            a.intern(Op::Mul, w, [k.0, s.0, 0])
        }
        4 => {
            let (p, q) = (neg(a, x), if pick(2) == 0 { neg(a, y) } else { y });
            a.intern(Op::Mul, w, [p.0, q.0, 0])
        }
        5 if !bits.is_empty() => {
            let c = bits[pick(bits.len())];
            let zero = a.constant(&Bv::zero(w));
            let i = if pick(2) == 0 {
                a.intern(Op::Ite, w, [c.0, zero.0, y.0])
            } else {
                a.intern(Op::Ite, w, [c.0, y.0, zero.0])
            };
            let o = if pick(2) == 0 { Op::Add } else { Op::Mul };
            a.intern(o, w, [x.0, i.0, 0])
        }
        _ => {
            // A value that is minus a power of two, times a term.
            let m = Bv::one_hot(w, pick(w as usize) as u32).neg();
            let m = a.constant(&m);
            a.intern(Op::Mul, w, [m.0, x.0, 0])
        }
    };
    words.push(t);
}

/// A shift by itself or its complement, a quotient or a remainder of 0 or of a term
/// and itself, and of ites with a common condition.
fn shift_or_quotient(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let n = a.intern(Op::Not, w, [x.0, 0, 0]);
    let zero = a.constant(&Bv::zero(w));
    let t = match pick(8) {
        0 => a.intern(Op::Lshr, w, [x.0, x.0, 0]),
        1 => a.intern(Op::Lshr, w, [n.0, x.0, 0]),
        2 => a.intern(Op::Lshr, w, [x.0, n.0, 0]),
        3 => a.intern(Op::Udiv, w, [zero.0, x.0, 0]),
        4 => a.intern(Op::Udiv, w, [x.0, x.0, 0]),
        5 => a.intern(Op::Urem, w, [zero.0, x.0, 0]),
        6 if !bits.is_empty() => {
            let c = bits[pick(bits.len())];
            let o = [Op::Udiv, Op::Urem][pick(2)];
            let z = words[pick(words.len())];
            let (p, q) = (
                a.intern(Op::Ite, w, [c.0, x.0, y.0]),
                a.intern(Op::Ite, w, [c.0, x.0, z.0]),
            );
            a.intern(o, w, [p.0, q.0, 0])
        }
        _ => {
            let o = [Op::Sdiv, Op::Srem, Op::Smod][pick(3)];
            a.intern(o, w, [x.0, y.0, 0])
        }
    };
    words.push(t);
}

/// A part of a term, extended back or joined with a part of another.
fn part(g: &mut Gen, x: TermId, y: TermId) {
    let Gen {
        a,
        state,
        words,
        bits: _,
        w,
    } = g;
    let w = *w;
    let mut pick = |n: usize| (step(state) % n as u64) as usize;
    let n = 1 + pick(w as usize - 1) as u32;
    let lo = pick((w - n + 1) as usize) as u32;
    let p = a.intern(Op::Extract, n, [x.0, lo, 0]);
    words.push(if pick(2) == 0 {
        a.intern(Op::Sext, w, [p.0, 0, 0])
    } else {
        let lo = pick(n as usize + 1) as u32;
        let q = a.intern(Op::Extract, w - n, [y.0, lo, 0]);
        a.intern(Op::Concat, w, [p.0, q.0, 0])
    });
}
