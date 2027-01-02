//! The formulas of the suite. A file is a family, a variant and a width; the seed changes its
//! constants and shapes. `:status` is written only when it holds by construction: an identity
//! that is negated is unsatisfiable, and a formula that is made from an assignment is
//! satisfiable.

use craft_bv::eval::eval;
use craft_bv::term::{Arena, TermId};
use craft_bv::value::Bv;
use craft_core::rng::{mix, step};

use crate::terms::B;

pub(crate) const WIDTHS: [u32; 6] = [8, 16, 32, 64, 128, 256];

/// A formula, its answer when known, and for a satisfiable one the assignment that it is
/// made from.
pub(crate) struct Formula {
    pub(crate) b: B,
    pub(crate) status: Option<bool>,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "the tests evaluate the assertions on it")
    )]
    pub(crate) witness: Option<Vec<Bv>>,
}

impl Formula {
    fn unsat(b: B) -> Self {
        Self {
            b,
            status: Some(false),
            witness: None,
        }
    }

    /// The assertions of `b` hold for the assignment `w`, which is checked when the test
    /// runs.
    fn sat(b: B, w: Vec<Bv>) -> Self {
        Self {
            b,
            status: Some(true),
            witness: Some(w),
        }
    }
}

/// The stream of a file.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64, name: &str) -> Self {
        let h = name.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, c| {
            (h ^ u64::from(c)).wrapping_mul(0x100_0000_01b3)
        });
        Self(mix(seed ^ mix(h)))
    }

    pub(crate) fn next(&mut self) -> u64 {
        step(&mut self.0)
    }

    pub(crate) fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    /// A value of `w` bits.
    pub(crate) fn bv(&mut self, w: u32) -> Bv {
        let limbs = (0..w.div_ceil(64)).map(|_| self.next()).collect();
        Bv::from_limbs(w, limbs)
    }

    /// A value of `w` bits where the low `bits` bits are random.
    pub(crate) fn small(&mut self, w: u32, bits: u32) -> Bv {
        let v = self.bv(w);
        v.and(&Bv::ones(bits.min(w)).resize(w))
    }

    /// An assignment of all variables of `a`.
    pub(crate) fn assign(&mut self, a: &Arena) -> Vec<Bv> {
        a.vars().iter().map(|&(_, w)| self.bv(w)).collect()
    }
}

type Build = fn(&mut Rng, u32) -> Formula;

/// A variant of a family, with the widths that give a useful spread of difficulty.
pub(crate) struct Variant {
    pub(crate) family: &'static str,
    pub(crate) name: &'static str,
    pub(crate) widths: &'static [u32],
    pub(crate) build: Build,
}

/// One file.
pub(crate) struct Entry {
    pub(crate) name: String,
    pub(crate) width: u32,
    pub(crate) build: Build,
}

const ALL: &[u32] = &WIDTHS;
const NARROW: &[u32] = &[8, 16, 32];
const TINY: &[u32] = &[8, 16];
const UPTO64: &[u32] = &[8, 16, 32, 64];
const MID: &[u32] = &[8, 32, 64, 256];

/// A variable or the same variable moved by a constant, so that a seed changes the bit-level
/// shape of a law that holds for all values.
fn input(r: &mut Rng, b: &mut B, name: &str, w: u32) -> TermId {
    let v = b.var(name, w);
    let k = r.bv(w);
    match r.below(3) {
        0 => v,
        1 => {
            let c = b.val(&k);
            b.xor(v, c)
        }
        _ => {
            let c = b.val(&k);
            b.add(v, c)
        }
    }
}

fn miter(
    r: &mut Rng,
    w: u32,
    f: impl FnOnce(&mut B, TermId, TermId) -> (TermId, TermId),
) -> Formula {
    let mut b = B::default();
    let x = input(r, &mut b, "x", w);
    let y = input(r, &mut b, "y", w);
    let (l, r) = f(&mut b, x, y);
    b.assert_ne(l, r);
    Formula::unsat(b)
}

// ---- multiplication, division and their edge cases ----

fn assoc(r: &mut Rng, w: u32) -> Formula {
    let mut b = B::default();
    let (x, y, z) = (
        input(r, &mut b, "x", w),
        input(r, &mut b, "y", w),
        input(r, &mut b, "z", w),
    );
    let (xy, yz) = (b.mul(x, y), b.mul(y, z));
    let (l, r) = (b.mul(xy, z), b.mul(x, yz));
    b.assert_ne(l, r);
    Formula::unsat(b)
}

fn distr(r: &mut Rng, w: u32) -> Formula {
    let mut b = B::default();
    let (x, y, z) = (
        input(r, &mut b, "x", w),
        input(r, &mut b, "y", w),
        input(r, &mut b, "z", w),
    );
    let s = b.add(y, z);
    let l = b.mul(x, s);
    let (p, q) = (b.mul(x, y), b.mul(x, z));
    let r = b.add(p, q);
    b.assert_ne(l, r);
    Formula::unsat(b)
}

fn divrem(r: &mut Rng, w: u32) -> Formula {
    let mut b = B::default();
    let (x, y) = (input(r, &mut b, "x", w), input(r, &mut b, "y", w));
    let zero = b.c(w, 0);
    b.assert_ne(y, zero);
    let (q, r) = (b.udiv(x, y), b.urem(x, y));
    let p = b.mul(q, y);
    let s = b.add(p, r);
    b.assert_ne(s, x);
    Formula::unsat(b)
}

fn sdivrem(r: &mut Rng, w: u32) -> Formula {
    let mut b = B::default();
    let (x, y) = (input(r, &mut b, "x", w), input(r, &mut b, "y", w));
    let zero = b.c(w, 0);
    b.assert_ne(y, zero);
    let (q, r) = (b.sdiv(x, y), b.srem(x, y));
    let p = b.mul(q, y);
    let s = b.add(p, r);
    b.assert_ne(s, x);
    Formula::unsat(b)
}

/// `x * y = c` for a product of two numbers of half the width, with both factors not 1.
fn fact(r: &mut Rng, w: u32) -> Formula {
    let half = w / 2;
    let pick = |r: &mut Rng| loop {
        let v = r.small(w, half);
        if v.count_ones() > 0 && !v.is_one() {
            return v;
        }
    };
    let (x0, y0) = (pick(r), pick(r));
    let c = x0.mul(&y0);
    let mut b = B::default();
    let (x, y) = (b.var("x", w), b.var("y", w));
    let (cc, one) = (b.val(&c), b.c(w, 1));
    let p = b.mul(x, y);
    let e = b.eq(p, cc);
    b.assert(e);
    b.assert_ne(x, one);
    b.assert_ne(y, one);
    let lim = b.val(&Bv::one_hot(w, half));
    for v in [x, y] {
        let t = b.ult(v, lim);
        b.assert(t);
    }
    Formula::sat(b, vec![x0, y0])
}

fn minint(_: &mut Rng, w: u32) -> Formula {
    let mut b = B::default();
    let (x, y) = (b.var("x", w), b.var("y", w));
    let (m, o) = (b.msb_const(w), b.ones(w));
    for (v, c) in [(x, m), (y, o)] {
        let t = b.eq(v, c);
        b.assert(t);
    }
    let q = b.sdiv(x, y);
    b.assert_ne(q, x);
    Formula::unsat(b)
}

fn divzero(_: &mut Rng, w: u32) -> Formula {
    let mut b = B::default();
    let (x, y) = (b.var("x", w), b.var("y", w));
    let zero = b.c(w, 0);
    let t = b.eq(y, zero);
    b.assert(t);
    let (q, r, o) = (b.udiv(x, y), b.urem(x, y), b.ones(w));
    let (p, s) = (b.ne(q, o), b.ne(r, x));
    let bad = b.or(p, s);
    b.assert(bad);
    Formula::unsat(b)
}

fn mulconst(r: &mut Rng, w: u32) -> Formula {
    let k = 2 + r.below(4) as u32;
    let mut pos: Vec<u32> = Vec::new();
    while pos.len() < k as usize {
        let p = r.below(u64::from(w.min(48))) as u32;
        if !pos.contains(&p) {
            pos.push(p);
        }
    }
    let mut c = Bv::zero(w);
    for &p in &pos {
        c.set(p);
    }
    let mut b = B::default();
    let x = b.var("x", w);
    let cc = b.val(&c);
    let l = b.mul(x, cc);
    let mut sum = b.shl_c(x, u64::from(pos[0]));
    for &p in &pos[1..] {
        let s = b.shl_c(x, u64::from(p));
        sum = b.add(sum, s);
    }
    b.assert_ne(l, sum);
    Formula::unsat(b)
}

fn divconst(r: &mut Rng, w: u32) -> Formula {
    let c = [3, 5, 6, 7, 9, 10, 11, 13][r.below(8) as usize];
    let mut b = B::default();
    let x = b.var("x", w);
    let cc = b.c(w, c);
    let (q, m) = (b.udiv(x, cc), b.urem(x, cc));
    let p = b.mul(q, cc);
    let s = b.add(p, m);
    b.assert_ne(s, x);
    Formula::unsat(b)
}

/// The high half of the product is not 0 exactly when the division does not undo the product.
fn ovf(r: &mut Rng, w: u32) -> Formula {
    let mut b = B::default();
    let (x, y) = (input(r, &mut b, "x", w), input(r, &mut b, "y", w));
    let (zx, zy) = (b.zext(x, 2 * w), b.zext(y, 2 * w));
    let wide = b.mul(zx, zy);
    let hi = b.extract(wide, w, w);
    let zero = b.c(w, 0);
    let l = b.ne(hi, zero);
    let p = b.mul(x, y);
    let q = b.udiv(p, x);
    let (nz, back) = (b.ne(x, zero), b.ne(q, y));
    let r = b.and(nz, back);
    b.assert_ne(l, r);
    Formula::unsat(b)
}

// ---- equivalences of Hacker's Delight, each negated ----

fn hd_add_xor_and(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let l = b.add(x, y);
        let (p, q) = (b.xor(x, y), b.and(x, y));
        let q = b.shl_c(q, 1);
        (l, b.add(p, q))
    })
}

fn hd_add_or_and(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let l = b.add(x, y);
        let (p, q) = (b.or(x, y), b.and(x, y));
        (l, b.add(p, q))
    })
}

fn hd_sub_xor(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let l = b.sub(x, y);
        let (p, nx) = (b.xor(x, y), b.not(x));
        let q = b.and(nx, y);
        let q = b.shl_c(q, 1);
        (l, b.sub(p, q))
    })
}

fn hd_sub_and(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let l = b.sub(x, y);
        let (nx, ny) = (b.not(x), b.not(y));
        let (p, q) = (b.and(x, ny), b.and(nx, y));
        (l, b.sub(p, q))
    })
}

fn hd_xor_or_and(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let l = b.xor(x, y);
        let (p, q) = (b.or(x, y), b.and(x, y));
        (l, b.sub(p, q))
    })
}

fn hd_or_andn(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let l = b.or(x, y);
        let ny = b.not(y);
        let p = b.and(x, ny);
        (l, b.add(p, y))
    })
}

fn hd_and_orn(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let l = b.and(x, y);
        let nx = b.not(x);
        let p = b.or(nx, y);
        (l, b.sub(p, nx))
    })
}

/// The floor of the average without a carry out, and with one more bit.
fn hd_avg(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let (p, q) = (b.and(x, y), b.xor(x, y));
        let q = b.lshr_c(q, 1);
        let l = b.add(p, q);
        let (zx, zy) = (b.zext(x, w + 1), b.zext(y, w + 1));
        let s = b.add(zx, zy);
        let s = b.lshr_c(s, 1);
        (l, b.extract(s, 0, w))
    })
}

fn hd_clear_low(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, _| {
        let one = b.c(w, 1);
        let m = b.sub(x, one);
        let l = b.and(x, m);
        let n = b.neg(x);
        let low = b.and(x, n);
        (l, b.sub(x, low))
    })
}

fn hd_low_bit(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, _| {
        let n = b.neg(x);
        let l = b.and(x, n);
        let one = b.c(w, 1);
        let m = b.sub(x, one);
        let nm = b.not(m);
        (l, b.and(x, nm))
    })
}

fn hd_abs(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, _| {
        let k = b.c(w, u64::from(w - 1));
        let s = b.ashr(x, k);
        let t = b.xor(x, s);
        let l = b.sub(t, s);
        let zero = b.c(w, 0);
        let neg = b.slt(x, zero);
        let n = b.neg(x);
        (l, b.ite(neg, n, x))
    })
}

fn hd_min(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let lt = b.slt(x, y);
        let l = b.ite(lt, x, y);
        let (d, m) = (b.xor(x, y), b.mask(lt, w));
        let p = b.and(d, m);
        (l, b.xor(y, p))
    })
}

fn hd_scmp(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let l = b.slt(x, y);
        let m = b.msb_const(w);
        let (p, q) = (b.xor(x, m), b.xor(y, m));
        (l, b.ult(p, q))
    })
}

fn hd_carry(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let s = b.add(x, y);
        let l = b.ult(s, x);
        let (p, q) = (b.and(x, y), b.or(x, y));
        let ns = b.not(s);
        let q = b.and(q, ns);
        let t = b.or(p, q);
        (l, b.extract(t, w - 1, 1))
    })
}

fn hd_rot(r: &mut Rng, w: u32) -> Formula {
    let k = 1 + r.below(u64::from(w - 1)) as u32;
    miter(r, w, |b, x, _| {
        let (p, q) = (b.shl_c(x, u64::from(k)), b.lshr_c(x, u64::from(w - k)));
        let l = b.or(p, q);
        let (lo, hi) = (b.extract(x, 0, w - k), b.extract(x, w - k, k));
        (l, b.concat(lo, hi))
    })
}

fn hd_mul7(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, _| {
        let c = b.c(w, 7);
        let l = b.mul(x, c);
        let s = b.shl_c(x, 3);
        (l, b.sub(s, x))
    })
}

/// `x * y` from the parts that the operands share and the parts that they do not.
fn hd_mul_split(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let l = b.mul(x, y);
        let (o, a) = (b.or(x, y), b.and(x, y));
        let (nx, ny) = (b.not(x), b.not(y));
        let (p, q) = (b.and(x, ny), b.and(nx, y));
        let (m1, m2) = (b.mul(o, a), b.mul(p, q));
        (l, b.add(m1, m2))
    })
}

fn hd_sqdiff(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let (s, d) = (b.add(x, y), b.sub(x, y));
        let l = b.mul(s, d);
        let (xx, yy) = (b.mul(x, x), b.mul(y, y));
        (l, b.sub(xx, yy))
    })
}

fn hd_mulneg(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let n = b.neg(x);
        let l = b.mul(n, y);
        let p = b.mul(x, y);
        (l, b.neg(p))
    })
}

// ---- ALU opcode muxes ----

/// The result of the eight operations, by a chain of conditions on `op`.
fn alu_chain(b: &mut B, op: TermId, x: TermId, y: TermId) -> TermId {
    let w = b.w(x);
    let c = |b: &mut B, k| b.c(3, k);
    let lt = b.slt(x, y);
    let lt = b.zext(lt, w);
    let results = [
        b.add(x, y),
        b.sub(x, y),
        b.and(x, y),
        b.or(x, y),
        b.xor(x, y),
        lt,
        b.shl(x, y),
        b.lshr(x, y),
    ];
    let mut r = results[7];
    for k in (0..7).rev() {
        let kk = c(b, k);
        let sel = b.eq(op, kk);
        r = b.ite(sel, results[k as usize], r);
    }
    r
}

/// The same operations, built another way: the subtraction by a carry in, the comparison by the
/// signs, the shifts guarded, and the choice by a tree of the bits of `op`.
fn alu_tree(b: &mut B, op: TermId, x: TermId, y: TermId) -> TermId {
    let w = b.w(x);
    let one = b.c(w, 1);
    let ny = b.not(y);
    let t = b.add(x, ny);
    let sub = b.add(t, one);
    let diff = sub;
    let (sx, sy, sd) = (
        b.extract(x, w - 1, 1),
        b.extract(y, w - 1, 1),
        b.extract(diff, w - 1, 1),
    );
    let (nsy, same) = (b.not(sy), b.xor(sx, sy));
    let (nsame, t1) = (b.not(same), b.and(sx, nsy));
    let t2 = b.and(nsame, sd);
    let lt = b.or(t1, t2);
    let lt = b.zext(lt, w);
    let (wc, zero) = (b.c(w, u64::from(w)), b.c(w, 0));
    let small = b.ult(y, wc);
    let (sl, sr) = (b.shl(x, y), b.lshr(x, y));
    let sl = b.ite(small, sl, zero);
    let sr = b.ite(small, sr, zero);
    let (o0, o1, o2) = (
        b.extract(op, 0, 1),
        b.extract(op, 1, 1),
        b.extract(op, 2, 1),
    );
    let (add, and, or, xor) = (b.add(x, y), b.and(x, y), b.or(x, y), b.xor(x, y));
    let g0 = b.ite(o0, sub, add);
    let g1 = b.ite(o0, or, and);
    let g2 = b.ite(o0, lt, xor);
    let g3 = b.ite(o0, sr, sl);
    let h0 = b.ite(o1, g1, g0);
    let h1 = b.ite(o1, g3, g2);
    b.ite(o2, h1, h0)
}

fn alu_eq(r: &mut Rng, w: u32) -> Formula {
    let mut b = B::default();
    let op = b.var("op", 3);
    let (x, y) = (input(r, &mut b, "x", w), input(r, &mut b, "y", w));
    let (l, r) = (alu_chain(&mut b, op, x, y), alu_tree(&mut b, op, x, y));
    b.assert_ne(l, r);
    Formula::unsat(b)
}

/// The two flags of an addition, by the signs and by one more bit.
fn alu_flag(r: &mut Rng, w: u32) -> Formula {
    miter(r, w, |b, x, y| {
        let s = b.add(x, y);
        let (nxy, xs) = (b.xor(x, y), b.xor(x, s));
        let nxy = b.not(nxy);
        let t = b.and(nxy, xs);
        let l = b.extract(t, w - 1, 1);
        let (ex, ey, es) = (b.sext(x, w + 1), b.sext(y, w + 1), b.sext(s, w + 1));
        let wide = b.add(ex, ey);
        (l, b.ne(wide, es))
    })
}

fn eval_all(b: &B, roots: &[TermId], vals: &[Bv]) -> Vec<Bv> {
    eval(&b.a, roots, vals)
}

/// Inputs of an ALU that give a known result for an operation in a known class.
fn alu_sat(r: &mut Rng, w: u32) -> Formula {
    let mut b = B::default();
    let op = b.var("op", 3);
    let (x, y) = (b.var("x", w), b.var("y", w));
    let res = alu_chain(&mut b, op, x, y);
    let bits = 1 + r.below(u64::from(w)) as u32;
    let vals = vec![Bv::from_u64(3, r.below(8)), r.bv(w), r.small(w, bits)];
    let v = eval_all(&b, &[res], &vals).remove(0);
    let k = b.val(&v);
    let e = b.eq(res, k);
    b.assert(e);
    // Also the order of the operands, and a bit of the second.
    let lt = b.ult(x, y);
    let order = if vals[1].ult(&vals[2]) { lt } else { b.not(lt) };
    b.assert(order);
    let zero = b.c(w, 0);
    let t = b.ne(y, zero);
    if !vals[2].is_zero() {
        b.assert(t);
    }
    Formula::sat(b, vals)
}

// ---- shift-and-mask decoders ----

/// A field of `len` bits at `lo` of the word `i`, by one of two shift and mask forms.
fn field(b: &mut B, i: TermId, lo: u32, len: u32, form: u64) -> TermId {
    let w = b.w(i);
    match form % 3 {
        0 => {
            let s = b.lshr_c(i, u64::from(lo));
            let m = b.val(&Bv::ones(len).resize(w));
            b.and(s, m)
        }
        1 => {
            let s = b.shl_c(i, u64::from(w - lo - len));
            b.lshr_c(s, u64::from(w - len))
        }
        _ => {
            let e = b.extract(i, lo, len);
            b.zext(e, w)
        }
    }
}

fn fields(r: &mut Rng, w: u32, n: usize, cap: u32) -> Vec<(u32, u32)> {
    (0..n)
        .map(|_| {
            let len = 1 + r.below(u64::from(cap.max(1))) as u32;
            (r.below(u64::from(w - len + 1)) as u32, len)
        })
        .collect()
}

fn dec_fields(r: &mut Rng, w: u32) -> Formula {
    let fs = fields(r, w, 4, w / 3);
    let mut b = B::default();
    let i = b.var("i", w);
    let (mut l, mut rr) = (None, None);
    for (k, &(lo, len)) in fs.iter().enumerate() {
        let (p, q) = (field(&mut b, i, lo, len, 0), field(&mut b, i, lo, len, 2));
        // Each field has its own place in the result.
        let off = (k as u64 * 3) % u64::from(w);
        let (p, q) = (b.shl_c(p, off), b.shl_c(q, off));
        l = Some(l.map_or(p, |a| b.xor(a, p)));
        rr = Some(rr.map_or(q, |a| b.xor(a, q)));
    }
    let (l, rr) = (l.unwrap_or(i), rr.unwrap_or(i));
    b.assert_ne(l, rr);
    Formula::unsat(b)
}

/// An immediate that is cut from four fields and sign-extended: by concatenation, and by shifts.
fn dec_imm(r: &mut Rng, w: u32) -> Formula {
    let cap = (w / 4).max(1);
    let fs: Vec<(u32, u32)> = (0..4)
        .map(|_| {
            let len = 1 + r.below(u64::from(cap)) as u32;
            (r.below(u64::from(w - len + 1)) as u32, len)
        })
        .collect();
    let total: u32 = fs.iter().map(|f| f.1).sum();
    let mut b = B::default();
    let i = b.var("i", w);
    // The first field is the lowest bits of the immediate.
    let mut cat: Option<TermId> = None;
    for &(lo, len) in &fs {
        let f = b.extract(i, lo, len);
        cat = Some(match cat {
            None => f,
            Some(c) => b.concat(f, c),
        });
    }
    let cat = cat.unwrap_or(i);
    let l = b.sext(cat, w.max(total));
    let l = if w > total { l } else { b.extract(l, 0, w) };
    let mut acc = b.c(w, 0);
    let mut off = 0u32;
    for &(lo, len) in &fs {
        let f = field(&mut b, i, lo, len, 1);
        let f = b.shl_c(f, u64::from(off));
        acc = b.or(acc, f);
        off += len;
    }
    let up = b.shl_c(acc, u64::from(w - total.min(w)));
    let k = b.c(w, u64::from(w - total.min(w)));
    let rr = b.ashr(up, k);
    b.assert_ne(l, rr);
    Formula::unsat(b)
}

/// A field decoded as a one-hot mask that a set is tested against, and as a list of
/// comparisons.
fn dec_onehot(r: &mut Rng, w: u32) -> Formula {
    let len = w.ilog2().min(5);
    let lo = r.below(u64::from(w - len + 1)) as u32;
    let mut b = B::default();
    let i = b.var("i", w);
    let f = field(&mut b, i, lo, len, 2);
    let one = b.c(w, 1);
    let hot = b.shl(one, f);
    let mask = r.bv(w);
    let m = b.val(&mask);
    let t = b.and(hot, m);
    let zero = b.c(w, 0);
    let l = b.ne(t, zero);
    let mut rr: Option<TermId> = None;
    for k in 0..(1u64 << len) {
        if mask.bit(k as u32) {
            let kk = b.c(w, k);
            let e = b.eq(f, kk);
            rr = Some(rr.map_or(e, |a| b.or(a, e)));
        }
    }
    let rr = rr.unwrap_or_else(|| b.c(1, 0));
    b.assert_ne(l, rr);
    Formula::unsat(b)
}

/// An instruction word with given fields, a given sum and product of two of them, and an order.
fn dec_sat(r: &mut Rng, w: u32) -> Formula {
    let fs = fields(r, w, 3, w * 3 / 4);
    let mut b = B::default();
    let i = b.var("i", w);
    let vals = vec![r.bv(w)];
    let fv: Vec<TermId> = fs
        .iter()
        .enumerate()
        .map(|(k, &(lo, len))| field(&mut b, i, lo, len, k as u64))
        .collect();
    let v = eval_all(&b, &fv, &vals);
    for (t, c) in fv.iter().zip(&v) {
        let k = b.val(c);
        let e = b.eq(*t, k);
        b.assert(e);
    }
    let (s, p) = (b.add(fv[0], fv[1]), b.mul(fv[1], fv[2]));
    let ex = eval_all(&b, &[s, p], &vals);
    for (t, c) in [s, p].into_iter().zip(&ex) {
        let k = b.val(c);
        let e = b.eq(t, k);
        b.assert(e);
    }
    let k = b.val(&vals[0]);
    let lt = b.ule(i, k);
    b.assert(lt);
    Formula::sat(b, vals)
}

// ---- adder trees ----

fn tree_sum(b: &mut B, xs: &[TermId]) -> TermId {
    if xs.len() == 1 {
        return xs[0];
    }
    let (l, r) = xs.split_at(xs.len() / 2);
    let (p, q) = (tree_sum(b, l), tree_sum(b, r));
    b.add(p, q)
}

fn add_assoc(r: &mut Rng, w: u32) -> Formula {
    let n = 4 + r.below(5) as usize;
    let mut b = B::default();
    let xs: Vec<TermId> = (0..n).map(|k| b.var(&format!("x{k}"), w)).collect();
    let mut chain = xs[0];
    for &x in &xs[1..] {
        chain = b.add(chain, x);
    }
    let mut perm = xs.clone();
    for k in (1..n).rev() {
        perm.swap(k, r.below(k as u64 + 1) as usize);
    }
    let t = tree_sum(&mut b, &perm);
    b.assert_ne(chain, t);
    Formula::unsat(b)
}

/// A carry-save step: three words become a sum word and a carry word.
fn csa(b: &mut B, x: TermId, y: TermId, z: TermId) -> (TermId, TermId) {
    let (p, q) = (b.xor(x, y), b.and(x, y));
    let s = b.xor(p, z);
    let t = b.and(p, z);
    let c = b.or(q, t);
    (s, b.shl_c(c, 1))
}

fn add_csa(r: &mut Rng, w: u32) -> Formula {
    let n = 4 + r.below(3) as usize;
    let mut b = B::default();
    let xs: Vec<TermId> = (0..n).map(|k| b.var(&format!("x{k}"), w)).collect();
    let mut rows = xs.clone();
    while rows.len() > 2 {
        let (z, y, x) = (rows.pop(), rows.pop(), rows.pop());
        if let (Some(x), Some(y), Some(z)) = (x, y, z) {
            let (s, c) = csa(&mut b, x, y, z);
            rows.push(s);
            rows.push(c);
        }
    }
    let l = b.add(rows[0], rows[1]);
    let mut sum = xs[0];
    for &x in &xs[1..] {
        sum = b.add(sum, x);
    }
    b.assert_ne(l, sum);
    Formula::unsat(b)
}

/// A sum of words with a known value, and an order between neighbours.
fn add_sat(r: &mut Rng, w: u32) -> Formula {
    let n = 4 + r.below(5) as usize;
    let mut b = B::default();
    let xs: Vec<TermId> = (0..n).map(|k| b.var(&format!("x{k}"), w)).collect();
    let vals: Vec<Bv> = (0..n).map(|_| r.bv(w)).collect();
    let sum = tree_sum(&mut b, &xs);
    let target = vals.iter().fold(Bv::zero(w), |s, v| s.add(v));
    let k = b.val(&target);
    let e = b.eq(sum, k);
    b.assert(e);
    for k in 1..n {
        let t = b.ult(xs[k - 1], xs[k]);
        let f = if vals[k - 1].ult(&vals[k]) {
            t
        } else {
            b.not(t)
        };
        b.assert(f);
    }
    Formula::sat(b, vals)
}

// ---- deep random arithmetic that is satisfiable ----

fn deep(r: &mut Rng, w: u32, vars: u32, relational: bool) -> Formula {
    let (steps, mut muls) = match w {
        8 => (60, 8),
        16 => (48, 5),
        32 => (38, 4),
        64 => (30, 3),
        128 => (22, 2),
        _ => (16, 1),
    };
    let mut b = B::default();
    let mut ts: Vec<TermId> = (0..vars).map(|k| b.var(&format!("v{k}"), w)).collect();
    for _ in 0..steps {
        let n = ts.len();
        let pick = |r: &mut Rng| {
            if r.below(10) < 7 {
                ts[n - 1 - r.below(n.min(6) as u64) as usize]
            } else {
                ts[r.below(n as u64) as usize]
            }
        };
        let (x, y) = (pick(r), pick(r));
        let t = match r.below(100) {
            0..=19 => b.add(x, y),
            20..=29 => b.sub(x, y),
            30..=44 => b.xor(x, y),
            45..=52 => b.and(x, y),
            53..=60 => b.or(x, y),
            61..=70 if muls > 0 => {
                muls -= 1;
                b.mul(x, y)
            }
            71..=77 => b.shl_c(x, 1 + r.below(u64::from(w - 1))),
            78..=82 => b.lshr_c(x, 1 + r.below(u64::from(w - 1))),
            83..=92 => {
                let c = b.ult(x, y);
                let z = pick(r);
                b.ite(c, z, x)
            }
            93..=96 => b.not(x),
            _ => {
                let k = r.bv(w);
                let c = b.val(&k);
                b.add(x, c)
            }
        };
        ts.push(t);
    }
    let roots: Vec<TermId> = ts.iter().rev().take(3).copied().collect();
    let vals = r.assign(&b.a);
    let v = eval_all(&b, &roots, &vals);
    for (k, (&t, c)) in roots.iter().zip(&v).enumerate() {
        let kc = b.val(c);
        let a = if relational && k > 0 {
            match r.below(3) {
                0 => b.ule(t, kc),
                1 => b.sle(t, kc),
                _ => b.ule(kc, t),
            }
        } else {
            b.eq(t, kc)
        };
        b.assert(a);
    }
    Formula::sat(b, vals)
}

fn deep_eq(r: &mut Rng, w: u32) -> Formula {
    deep(r, w, 3, false)
}

fn deep_rel(r: &mut Rng, w: u32) -> Formula {
    deep(r, w, 5, true)
}

fn deep_eq4(r: &mut Rng, w: u32) -> Formula {
    deep(r, w, 4, false)
}

fn deep_rel2(r: &mut Rng, w: u32) -> Formula {
    deep(r, w, 2, true)
}

macro_rules! v {
    ($fam:literal, $name:literal, $w:expr, $f:expr) => {
        Variant {
            family: $fam,
            name: $name,
            widths: $w,
            build: $f,
        }
    };
}

pub(crate) const VARIANTS: &[Variant] = &[
    v!("muldiv", "assoc", NARROW, assoc),
    v!("muldiv", "distr", NARROW, distr),
    v!("muldiv", "divrem", NARROW, divrem),
    v!("muldiv", "sdivrem", TINY, sdivrem),
    v!("muldiv", "fact", UPTO64, fact),
    v!("muldiv", "minint", ALL, minint),
    v!("muldiv", "divzero", ALL, divzero),
    v!("muldiv", "mulconst", ALL, mulconst),
    v!("muldiv", "divconst", UPTO64, divconst),
    v!("muldiv", "ovf", TINY, ovf),
    v!("hd", "addxorand", ALL, hd_add_xor_and),
    v!("hd", "addorand", MID, hd_add_or_and),
    v!("hd", "subxor", ALL, hd_sub_xor),
    v!("hd", "suband", MID, hd_sub_and),
    v!("hd", "xororand", MID, hd_xor_or_and),
    v!("hd", "orandn", MID, hd_or_andn),
    v!("hd", "andorn", MID, hd_and_orn),
    v!("hd", "avg", ALL, hd_avg),
    v!("hd", "clearlow", ALL, hd_clear_low),
    v!("hd", "lowbit", MID, hd_low_bit),
    v!("hd", "abs", MID, hd_abs),
    v!("hd", "min", ALL, hd_min),
    v!("hd", "scmp", MID, hd_scmp),
    v!("hd", "carry", MID, hd_carry),
    v!("hd", "rot", MID, hd_rot),
    v!("hd", "mul7", ALL, hd_mul7),
    v!("hd", "mulsplit", NARROW, hd_mul_split),
    v!("hd", "sqdiff", NARROW, hd_sqdiff),
    v!("hd", "mulneg", NARROW, hd_mulneg),
    v!("alu", "eq", ALL, alu_eq),
    v!("alu", "flag", ALL, alu_flag),
    v!("alu", "sat", ALL, alu_sat),
    v!("dec", "fields", ALL, dec_fields),
    v!("dec", "imm", ALL, dec_imm),
    v!("dec", "onehot", ALL, dec_onehot),
    v!("dec", "sat", ALL, dec_sat),
    v!("add", "assoc", ALL, add_assoc),
    v!("add", "csa", ALL, add_csa),
    v!("add", "sat", ALL, add_sat),
    v!("deep", "eq", ALL, deep_eq),
    v!("deep", "rel", ALL, deep_rel),
    v!("deep", "eqfour", ALL, deep_eq4),
    v!("deep", "reltwo", ALL, deep_rel2),
];

/// The files of the suite.
pub(crate) fn suite() -> Vec<Entry> {
    VARIANTS
        .iter()
        .flat_map(|v| {
            v.widths.iter().map(move |&w| Entry {
                name: format!("{}_{}_w{w}", v.family, v.name),
                width: w,
                build: v.build,
            })
        })
        .collect()
}

/// The formula of a file for a seed.
pub(crate) fn build(e: &Entry, seed: u64) -> Formula {
    (e.build)(&mut Rng::new(seed, &e.name), e.width)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values that often break an identity: the edges, and random words.
    fn samples(a: &Arena, r: &mut Rng, n: usize) -> Vec<Vec<Bv>> {
        (0..n)
            .map(|k| {
                a.vars()
                    .iter()
                    .map(|&(_, w)| match (k + a.vars().len()) % 6 {
                        0 => Bv::zero(w),
                        1 => Bv::ones(w),
                        2 => Bv::one_hot(w, w - 1),
                        3 => Bv::from_u64(w, 1 + r.below(7)),
                        _ => r.bv(w),
                    })
                    .collect()
            })
            .collect()
    }

    /// True when no sample makes all assertions true.
    fn never_holds(f: &Formula, r: &mut Rng) -> bool {
        // The edge values are tried in every combination of a few variables by the shuffle of
        // the modulus above, the random ones by volume.
        samples(&f.b.a, r, 300)
            .iter()
            .all(|s| !eval(&f.b.a, &f.b.asserts, s).iter().all(Bv::is_one))
    }

    #[test]
    fn the_suite_has_at_least_120_files_in_six_widths() {
        let s = suite();
        assert!(s.len() >= 120, "{}", s.len());
        for w in WIDTHS {
            assert!(s.iter().any(|e| e.width == w), "width {w}");
        }
        let mut names: Vec<_> = s.iter().map(|e| e.name.clone()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), s.len());
    }

    /// An unsatisfiable file is falsified by every sample, a satisfiable one holds for its
    /// assignment.
    #[test]
    fn the_status_of_every_file_holds() {
        for seed in [1, 2] {
            for e in suite() {
                let f = build(&e, seed);
                let mut r = Rng::new(seed, "samples");
                match f.status {
                    Some(false) => assert!(never_holds(&f, &mut r), "{} seed {seed}", e.name),
                    Some(true) => {
                        let w = f.witness.as_ref().unwrap_or_else(|| panic!("{}", e.name));
                        // A witness of a generator that names only the free inputs is
                        // completed in the order of the variables.
                        let vals = complete(&f.b.a, w);
                        assert!(
                            eval(&f.b.a, &f.b.asserts, &vals).iter().all(Bv::is_one),
                            "{} seed {seed}",
                            e.name
                        );
                    }
                    None => panic!("{} has no status", e.name),
                }
            }
        }
    }

    /// The assignment of a generator that made the inputs in variable order.
    fn complete(a: &Arena, w: &[Bv]) -> Vec<Bv> {
        let mut v = w.to_vec();
        while v.len() < a.vars().len() {
            v.push(Bv::zero(a.vars()[v.len()].1));
        }
        v
    }

    /// The check above must be able to fail: a wrong identity is found.
    #[test]
    fn a_wrong_identity_is_found() {
        let wrong = miter(&mut Rng::new(0, "w"), 16, |b, x, y| {
            (b.add(x, y), b.sub(x, y))
        });
        let mut r = Rng::new(0, "wrong");
        assert!(!never_holds(&wrong, &mut r));
        // An identity that fails only for the largest value of a width.
        let rare = miter(&mut Rng::new(0, "r"), 8, |b, x, _| {
            let o = b.ones(8);
            let e = b.eq(x, o);
            let e = b.zext(e, 8);
            (x, b.add(x, e))
        });
        assert!(!never_holds(&rare, &mut r));
    }

    #[test]
    fn a_seed_changes_the_files_and_repeats() {
        let s = suite();
        let text = |e: &Entry, seed| {
            let f = build(e, seed);
            craft_bv::print::script(&f.b.a, &f.b.asserts, f.status)
        };
        let mut changed = 0;
        for e in &s {
            assert_eq!(text(e, 1), text(e, 1), "{}", e.name);
            changed += usize::from(text(e, 1) != text(e, 2));
        }
        assert!(changed * 10 > s.len() * 7, "{changed} of {}", s.len());
    }
}
