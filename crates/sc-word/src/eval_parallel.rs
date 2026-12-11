//! The word-parallel evaluator of the Word IR: 64 patterns at once.
//!
//! [`ParallelEvaluator`] has the meaning of [`Evaluator`] for every op: the same value bits and
//! the same care bits, per pattern. A value of `w` bits is held as `w` bit planes, one `u64`
//! for each bit with one pattern per bit of the `u64` (the layout of `sc_check::simulate`),
//! and a second set of planes for the care mask. [`eval_comb`](super::eval_comb) stays the
//! reference: a property test in this module compares the two on random modules, op by op.
//!
//! Arithmetic runs bit-serially on the planes (ripple adders, shift-and-add multiply,
//! restoring division); shifts are barrel shifters on the planes.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "operands a, x, y with bits b and care c follow the arithmetic notation"
)]

use sc_api::diag::Diagnostic;

use super::{Evaluator, Node};
use crate::codes::{WRD0301, WRD0302, WRD0303};
use crate::ids::{OpId, ValueId, WModuleId};
use crate::ir::WordIr;
use crate::op::{OpKind, Pred};

/// A plane with every pattern set.
const ALL: u64 = u64::MAX;

/// A value on 64 patterns: bit plane `k` holds bit `k` of every pattern.
#[derive(Copy, Clone, Debug)]
pub struct Lanes<'a> {
    /// The value planes; 0 where `care` is 0.
    pub bits: &'a [u64],
    /// The care planes; a pattern bit of 0 marks a don't-care bit.
    pub care: &'a [u64],
}

/// An owned [`Lanes`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LaneVal {
    /// The value planes.
    pub bits: Vec<u64>,
    /// The care planes.
    pub care: Vec<u64>,
}

impl LaneVal {
    /// The borrowed form.
    #[must_use]
    pub fn lanes(&self) -> Lanes<'_> {
        Lanes {
            bits: &self.bits,
            care: &self.care,
        }
    }
}

/// The values of one evaluation, on 64 patterns.
#[derive(Debug)]
pub struct PlaneVals<'e> {
    values: &'e [ValueId],
    offs: &'e [usize],
    present: Vec<bool>,
    bits: Vec<u64>,
    care: Vec<u64>,
}

impl PlaneVals<'_> {
    /// The planes of `v`, or `None` when the evaluation did not reach it.
    #[must_use]
    pub fn get(&self, v: ValueId) -> Option<Lanes<'_>> {
        let i = self.values.binary_search(&v).ok()?;
        self.present[i].then(|| self.at(i))
    }

    /// Every value that the evaluation reached, ascending by `ValueId`.
    pub fn iter(&self) -> impl Iterator<Item = (ValueId, Lanes<'_>)> {
        (0..self.values.len())
            .filter(|i| self.present[*i])
            .map(|i| (self.values[i], self.at(i)))
    }

    fn at(&self, i: usize) -> Lanes<'_> {
        let r = self.offs[i]..self.offs[i + 1];
        Lanes {
            bits: &self.bits[r.clone()],
            care: &self.care[r],
        }
    }
}

/// Planes under construction: the result of one op.
#[derive(Default)]
struct Out {
    b: Vec<u64>,
    c: Vec<u64>,
}

impl Out {
    /// `w` planes, every pattern bit don't-care.
    fn unknown(&mut self, w: usize) {
        self.b.clear();
        self.b.resize(w, 0);
        self.c.clear();
        self.c.resize(w, 0);
    }
}

/// A module prepared for evaluation on 64 patterns at once.
///
/// It takes a module that passes [`crate::verify()`], like [`Evaluator`], which it wraps.
#[derive(Debug)]
pub struct ParallelEvaluator<'a> {
    inner: Evaluator<'a>,
    /// Per local value, the start of its planes; one more entry for the total.
    offs: Vec<usize>,
    /// Per node, the value planes of a `const`.
    konst: Vec<Option<Vec<u64>>>,
}

impl<'a> ParallelEvaluator<'a> {
    /// Prepares module `m` of `ir`.
    ///
    /// # Errors
    /// The errors of [`Evaluator::new`].
    pub fn new(ir: &'a WordIr, m: WModuleId) -> Result<ParallelEvaluator<'a>, Diagnostic> {
        let inner = Evaluator::new(ir, m)?;
        let mut offs = Vec::with_capacity(inner.widths.len() + 1);
        let mut at = 0usize;
        for w in &inner.widths {
            offs.push(at);
            at += *w as usize;
        }
        offs.push(at);
        let konst = inner
            .nodes
            .iter()
            .map(|n| {
                n.konst.as_ref().map(|k| {
                    let bits = k.val(n.w).bits;
                    (0..n.w)
                        .map(|i| if bits.bit(i) { ALL } else { 0 })
                        .collect()
                })
            })
            .collect();
        Ok(ParallelEvaluator { inner, offs, konst })
    }

    /// Evaluates the module on 64 patterns of the free values `free`: for each, its bit planes
    /// (one `u64` for each bit), every bit cared about.
    ///
    /// The result holds every free value and every value computed from them. As for
    /// [`Evaluator::eval`], a source that no op reads may be left out.
    ///
    /// # Errors
    /// `WRD0302` when an entry of `free` is not a source value of the module, has another
    /// width than its value, or is given twice. `WRD0301` when an op reads a source that
    /// `free` does not give.
    pub fn eval(&self, free: &[(ValueId, &[u64])]) -> Result<PlaneVals<'_>, Diagnostic> {
        let ev = &self.inner;
        let total = self.offs.last().copied().unwrap_or(0);
        let mut vals = PlaneVals {
            values: &ev.values,
            offs: &self.offs,
            present: vec![false; ev.values.len()],
            bits: vec![0; total],
            care: vec![0; total],
        };
        for (v, planes) in free {
            let bad = |why: &str| Diagnostic::new(WRD0302, format!("free value {v} {why}"));
            if v.raw() >= ev.ir.value_count() {
                return Err(bad("does not exist"));
            }
            let i = match ev.values.binary_search(v) {
                Ok(i) if ev.source[i] => i,
                _ => {
                    return Err(bad(&format!(
                        "is not an input, state or instance output of {}",
                        ev.ir.module_name(ev.m)
                    )));
                }
            };
            if planes.len() != ev.widths[i] as usize {
                return Err(bad(&format!(
                    "has {} bits, and the value has {}",
                    planes.len(),
                    ev.widths[i]
                )));
            }
            if vals.present[i] {
                return Err(bad("is given twice"));
            }
            vals.present[i] = true;
            let r = self.offs[i]..self.offs[i + 1];
            vals.bits[r.clone()].copy_from_slice(planes);
            vals.care[r].fill(ALL);
        }
        let mut out = Out::default();
        for (ni, n) in ev.nodes.iter().enumerate() {
            if n.kind == OpKind::ClockGate {
                continue;
            }
            if let Some(i) = n.args.iter().find(|i| !vals.present[**i as usize]) {
                return Err(ev.not_free(n.op, ev.values[*i as usize]));
            }
            let Some(r) = n.res else { continue };
            let r = r as usize;
            if let Some(k) = &self.konst[ni] {
                out.b.clone_from(k);
                out.c.clear();
                out.c.resize(k.len(), ALL);
            } else {
                let args: Vec<Lanes<'_>> = n.args.iter().map(|i| vals.at(*i as usize)).collect();
                step(n, &args, &mut out);
            }
            let range = self.offs[r]..self.offs[r + 1];
            vals.bits[range.clone()].copy_from_slice(&out.b);
            vals.care[range].copy_from_slice(&out.c);
            vals.present[r] = true;
        }
        Ok(vals)
    }
}

/// The AND of all planes.
fn all_of(p: &[u64]) -> u64 {
    p.iter().fold(ALL, |s, x| s & x)
}

/// The OR of all planes.
fn any_of(p: &[u64]) -> u64 {
    p.iter().fold(0, |s, x| s | x)
}

/// `acc += x + carry`, per pattern, wrapping at `acc.len()` planes.
fn ripple(acc: &mut [u64], x: impl Fn(usize) -> u64, mut carry: u64) {
    for (k, a) in acc.iter_mut().enumerate() {
        let y = x(k);
        let s = *a ^ y;
        let next = (*a & y) | (carry & s);
        *a = s ^ carry;
        carry = next;
    }
}

/// `x` negated where `neg` is set, per pattern: two's complement.
fn cond_neg(x: &[u64], neg: u64) -> Vec<u64> {
    let mut out: Vec<u64> = x.iter().map(|p| p ^ neg).collect();
    ripple(&mut out, |_| 0, neg);
    out
}

/// Writes the planes of `x - y` to `diff` and returns the borrow out, for planes of one width.
fn borrow_out(x: &[u64], y: &[u64], diff: &mut [u64]) -> u64 {
    let mut borrow = 0;
    for k in 0..x.len() {
        let d = x[k] ^ y[k];
        diff[k] = d ^ borrow;
        borrow = (!x[k] & y[k]) | (!d & borrow);
    }
    borrow
}

/// Unsigned quotient and remainder, `a` and `d` of one width; the patterns with `d` = 0 give
/// garbage that the caller masks.
fn udivmod(a: &[u64], d: &[u64]) -> (Vec<u64>, Vec<u64>) {
    let w = a.len();
    let mut dd = d.to_vec();
    dd.push(0);
    let mut r = vec![0u64; w + 1];
    let mut q = vec![0u64; w];
    let mut t = vec![0u64; w + 1];
    for i in (0..w).rev() {
        r.copy_within(0..w, 1);
        r[0] = a[i];
        let ge = !borrow_out(&r, &dd, &mut t);
        for k in 0..=w {
            r[k] = (ge & t[k]) | (!ge & r[k]);
        }
        q[i] = ge;
    }
    r.truncate(w);
    (q, r)
}

/// The patterns where `x < y`, planes of one width; `signed` flips the top plane.
fn less(x: &[u64], y: &[u64], signed: bool) -> u64 {
    let top = x.len().wrapping_sub(1);
    let mut lt = 0;
    for k in 0..x.len() {
        let (xk, yk) = if signed && k == top {
            (!x[k], !y[k])
        } else {
            (x[k], y[k])
        };
        lt = (!xk & yk) | (!(xk ^ yk) & lt);
    }
    lt
}

/// `sel ? t : f`, where a don't-care `sel` keeps the bits on which `t` and `f` agree. `sb` and
/// `sc` are the bit and care planes of the select.
fn select_into(sb: u64, sc: u64, t: Lanes<'_>, f: Lanes<'_>, out: &mut Out) {
    out.unknown(t.bits.len());
    for k in 0..t.bits.len() {
        let (tb, tc, fb, fc) = (t.bits[k], t.care[k], f.bits[k], f.care[k]);
        let both = tc & fc;
        let cu = both & !(tb ^ fb);
        let bu = tb & cu;
        let pb = (sb & tb) | (!sb & fb);
        let pc = (sb & tc) | (!sb & fc);
        out.c[k] = (sc & pc) | (!sc & cu);
        out.b[k] = (sc & pb) | (!sc & bu);
    }
}

/// Evaluates one op on 64 patterns; the result width is `n.w`.
#[allow(
    clippy::too_many_lines,
    reason = "one match arm per op kind reads best in one place"
)]
fn step(n: &Node, a: &[Lanes<'_>], out: &mut Out) {
    let w = n.w as usize;
    let wa: Vec<usize> = n.wa.iter().map(|x| *x as usize).collect();
    out.unknown(w);
    match n.kind {
        OpKind::Undef => {}
        OpKind::Freeze | OpKind::Bitcast => {
            out.b.copy_from_slice(a[0].bits);
            out.c.copy_from_slice(a[0].care);
        }
        OpKind::ArrayCreate => {
            for (i, x) in a.iter().enumerate() {
                let at = i * wa[0];
                out.b[at..at + wa[0]].copy_from_slice(x.bits);
                out.c[at..at + wa[0]].copy_from_slice(x.care);
            }
        }
        OpKind::ArrayGet | OpKind::ReadPort => {
            let full = all_of(a[1].care);
            let (low, high_zero) = index_split(a[1].bits, wa[0] / w);
            for i in 0..wa[0] / w {
                let hot = full & high_zero & index_is(low, i);
                for k in 0..w {
                    out.b[k] |= hot & a[0].bits[i * w + k];
                    out.c[k] |= hot & a[0].care[i * w + k];
                }
            }
        }
        OpKind::Shiftx => {
            let full = all_of(a[1].care);
            let (low, high_zero) = index_split(a[1].bits, wa[0]);
            for s in 0..wa[0] {
                let hot = full & high_zero & index_is(low, s);
                for k in 0..w.min(wa[0] - s) {
                    out.b[k] |= hot & a[0].bits[s + k];
                    out.c[k] |= hot & a[0].care[s + k];
                }
            }
        }
        OpKind::ArrayInject => {
            let ew = wa[2];
            let full = all_of(a[1].care);
            let (low, high_zero) = index_split(a[1].bits, w / ew);
            for i in 0..w / ew {
                let hot = full & high_zero & index_is(low, i);
                for k in 0..ew {
                    let at = i * ew + k;
                    let (ab, ac) = (a[0].bits[at], a[0].care[at]);
                    let (vb, vc) = (a[2].bits[k], a[2].care[k]);
                    // A known index: the element or the new value; an unknown one: where both
                    // are cared about and agree.
                    let cu = ac & vc & !(ab ^ vb);
                    out.c[at] = if full == ALL {
                        (hot & vc) | (!hot & ac)
                    } else {
                        (full & ((hot & vc) | (!hot & ac))) | (!full & cu)
                    };
                    out.b[at] = if full == ALL {
                        (hot & vb) | (!hot & ab)
                    } else {
                        (full & ((hot & vb) | (!hot & ab))) | (!full & ab & cu)
                    };
                }
            }
        }
        OpKind::Add | OpKind::Sub | OpKind::Neg | OpKind::Mul => arith(n.kind, a, w, out),
        OpKind::Macc => macc(n, a, w, out),
        OpKind::DivU | OpKind::DivS | OpKind::ModU | OpKind::ModS => divide(n.kind, a, w, out),
        OpKind::And => {
            for k in 0..w {
                let all = a.iter().fold(ALL, |s, x| s & x.care[k]);
                let zero = a.iter().fold(0, |s, x| s | (x.care[k] & !x.bits[k]));
                out.c[k] = all | zero;
                out.b[k] = a.iter().fold(ALL, |s, x| s & x.bits[k]) & out.c[k];
            }
        }
        OpKind::Or => {
            for k in 0..w {
                let all = a.iter().fold(ALL, |s, x| s & x.care[k]);
                let one = a.iter().fold(0, |s, x| s | x.bits[k]);
                out.b[k] = one;
                out.c[k] = all | one;
            }
        }
        OpKind::Xor => {
            for k in 0..w {
                out.c[k] = a.iter().fold(ALL, |s, x| s & x.care[k]);
                out.b[k] = a.iter().fold(0, |s, x| s ^ x.bits[k]) & out.c[k];
            }
        }
        OpKind::Not => {
            for k in 0..w {
                out.b[k] = a[0].care[k] ^ a[0].bits[k];
                out.c[k] = a[0].care[k];
            }
        }
        OpKind::AndR => {
            let zero = a[0]
                .care
                .iter()
                .zip(a[0].bits)
                .fold(0, |s, (c, b)| s | (c & !b));
            let full = all_of(a[0].care);
            out.c[0] = zero | full;
            out.b[0] = full & !zero;
        }
        OpKind::OrR => {
            let one = any_of(a[0].bits);
            out.c[0] = one | all_of(a[0].care);
            out.b[0] = one;
        }
        OpKind::XorR => {
            out.c[0] = all_of(a[0].care);
            out.b[0] = a[0].bits.iter().fold(0, |s, x| s ^ x) & out.c[0];
        }
        OpKind::Icmp => match n.pred {
            Some(p) => icmp(p, a[0], a[1], out),
            None => unreachable!("an icmp is prepared with its predicate"),
        },
        OpKind::Shl | OpKind::ShrU | OpKind::ShrS => shift(n.kind, a[0], a[1], out),
        OpKind::Extract => {
            let low = n.attr[0] as usize;
            out.b.copy_from_slice(&a[0].bits[low..low + w]);
            out.c.copy_from_slice(&a[0].care[low..low + w]);
        }
        OpKind::Concat => {
            let mut at = 0;
            for (x, xw) in a.iter().zip(&wa).rev() {
                out.b[at..at + xw].copy_from_slice(x.bits);
                out.c[at..at + xw].copy_from_slice(x.care);
                at += xw;
            }
        }
        OpKind::Replicate => {
            for r in 0..n.attr[0] as usize {
                let at = r * wa[0];
                out.b[at..at + wa[0]].copy_from_slice(a[0].bits);
                out.c[at..at + wa[0]].copy_from_slice(a[0].care);
            }
        }
        OpKind::Zext => {
            out.b[..wa[0]].copy_from_slice(a[0].bits);
            out.c[..wa[0]].copy_from_slice(a[0].care);
            out.c[wa[0]..].fill(ALL);
        }
        OpKind::Sext => {
            out.b[..wa[0]].copy_from_slice(a[0].bits);
            out.c[..wa[0]].copy_from_slice(a[0].care);
            let sign = wa[0] - 1;
            out.b[wa[0]..].fill(a[0].bits[sign]);
            out.c[wa[0]..].fill(a[0].care[sign]);
        }
        OpKind::Mux => select_into(a[0].bits[0], a[0].care[0], a[1], a[2], out),
        OpKind::OnehotMux => {
            // With a don't-care select bit, some choice of it is not one-hot.
            let full = all_of(a[0].care);
            let mut seen_one = 0u64;
            let mut two_plus = 0u64;
            for &x in a[0].bits {
                two_plus |= seen_one & x;
                seen_one |= x;
            }
            let exact_one = full & seen_one & !two_plus;
            if exact_one != 0 {
                for i in 0..wa[0].min(a.len() - 1) {
                    let hot = exact_one & a[0].bits[i];
                    if hot != 0 {
                        for k in 0..w {
                            out.b[k] |= hot & a[i + 1].bits[k];
                            out.c[k] |= hot & a[i + 1].care[k];
                        }
                    }
                }
            }
        }
        OpKind::Tristate => {
            let on = a[0].care[0] & a[0].bits[0];
            for k in 0..w {
                out.b[k] = on & a[1].bits[k];
                out.c[k] = on & a[1].care[k];
            }
        }
        OpKind::Const
        | OpKind::Input
        | OpKind::Output
        | OpKind::Reg
        | OpKind::Latch
        | OpKind::ClockGate
        | OpKind::Memory
        | OpKind::WritePort
        | OpKind::Inst => unreachable!("{} is not evaluated by step", n.kind.name()),
    }
}

/// The planes of an index that a count of `n` elements needs, and the patterns whose higher
/// planes are all 0, so the compare with each element number reads `ceil(log2 n)` planes
/// and not the width of the index.
fn index_split(idx: &[u64], n: usize) -> (&[u64], u64) {
    let need = (n.max(2) - 1).bit_width() as usize;
    if idx.len() <= need {
        (idx, ALL)
    } else {
        (&idx[..need], !any_of(&idx[need..]))
    }
}

/// The patterns whose index (bit planes `idx`, low plane first) is `i`.
fn index_is(idx: &[u64], i: usize) -> u64 {
    // An index of fewer bits than `i` has never reaches `i`.
    if idx.len() < usize::BITS as usize && i >> idx.len() != 0 {
        return 0;
    }
    idx.iter().enumerate().fold(ALL, |s, (j, p)| {
        let bit = j < usize::BITS as usize && (i >> j) & 1 == 1;
        s & if bit { *p } else { !p }
    })
}

/// `add`, `sub`, `neg` and `mul`: bit `i` of the result is cared about when bits 0 to `i` of
/// every operand are.
fn arith(kind: OpKind, a: &[Lanes<'_>], w: usize, out: &mut Out) {
    let mut run = ALL;
    for k in 0..w {
        run = a.iter().fold(run, |r, x| r & x.care[k]);
        out.c[k] = run;
    }
    let b = &mut out.b;
    match kind {
        OpKind::Add => {
            b.copy_from_slice(a[0].bits);
            for x in &a[1..] {
                ripple(b, |k| x.bits[k], 0);
            }
        }
        OpKind::Sub => {
            b.copy_from_slice(a[0].bits);
            ripple(b, |k| !a[1].bits[k], ALL);
        }
        OpKind::Neg => {
            for (k, p) in b.iter_mut().enumerate() {
                *p = !a[0].bits[k];
            }
            ripple(b, |_| 0, ALL);
        }
        _ => {
            for i in 0..w {
                let m = a[1].bits[i];
                ripple(&mut b[i..], |k| a[0].bits[k] & m, 0);
            }
        }
    }
    for k in 0..w {
        out.b[k] &= out.c[k];
    }
}

/// The planes of `x` extended to `w` planes: a zero extension cares about the new bits, a sign
/// extension repeats the sign planes (bits and care).
fn extended(x: Lanes<'_>, w: usize, sext: bool) -> (Vec<u64>, Vec<u64>) {
    let wa = x.bits.len();
    let (mut b, mut c) = (x.bits.to_vec(), x.care.to_vec());
    for _ in wa..w {
        if sext {
            b.push(x.bits[wa - 1]);
            c.push(x.care[wa - 1]);
        } else {
            b.push(0);
            c.push(ALL);
        }
    }
    (b, c)
}

/// The planes that say, per bit, that the bits 0 to it are all cared about.
fn care_prefix(c: &[u64]) -> Vec<u64> {
    let mut run = ALL;
    c.iter()
        .map(|p| {
            run &= p;
            run
        })
        .collect()
}

/// `macc`: the terms added or subtracted modulo `2^w`; the care rule is the one of the
/// reference evaluator (`macc_v`): bit `k` is cared about when, in every term, the bits of
/// every factor up to `k` less the shift are.
fn macc(n: &Node, a: &[Lanes<'_>], w: usize, out: &mut Out) {
    out.c.fill(ALL);
    let mut acc = vec![0u64; w];
    let mut at = 0;
    for t in &n.terms {
        let sext = t.ext == crate::op::Ext::Sext;
        let s = t.shift as usize;
        let (fa, ca) = extended(a[at], w, sext);
        at += 1;
        let mut run = care_prefix(&ca);
        let mut value = fa;
        if t.product {
            let (fb, cb) = extended(a[at], w, sext);
            at += 1;
            for (r, q) in run.iter_mut().zip(care_prefix(&cb)) {
                *r &= q;
            }
            let mut p = vec![0u64; w];
            for i in 0..w {
                let m = fb[i];
                ripple(&mut p[i..], |k| value[k] & m, 0);
            }
            value = p;
        }
        for k in 0..w {
            out.c[k] &= if k < s { ALL } else { run[k - s] };
        }
        let shifted = |k: usize| if k < s { 0 } else { value[k - s] };
        if t.sub {
            ripple(&mut acc, |k| !shifted(k), ALL);
        } else {
            ripple(&mut acc, shifted, 0);
        }
    }
    for ((b, a), c) in out.b.iter_mut().zip(&acc).zip(&out.c) {
        *b = a & c;
    }
}

/// `divu`, `divs`, `modu` and `mods`: the result is cared about when both operands are and
/// the divisor is not zero.
fn divide(kind: OpKind, a: &[Lanes<'_>], w: usize, out: &mut Out) {
    let ok = all_of(a[0].care) & all_of(a[1].care) & any_of(a[1].bits);
    let signed = matches!(kind, OpKind::DivS | OpKind::ModS);
    let (num, den, an, bn) = if signed {
        let (an, bn) = (a[0].bits[w - 1], a[1].bits[w - 1]);
        (cond_neg(a[0].bits, an), cond_neg(a[1].bits, bn), an, bn)
    } else {
        (a[0].bits.to_vec(), a[1].bits.to_vec(), 0, 0)
    };
    let (q, r) = udivmod(&num, &den);
    let res = match kind {
        OpKind::DivU => q,
        OpKind::ModU => r,
        OpKind::DivS => cond_neg(&q, an ^ bn),
        _ => cond_neg(&r, an),
    };
    out.c.fill(ok);
    for (b, r) in out.b.iter_mut().zip(&res) {
        *b = r & ok;
    }
}

/// `icmp` with predicate `p`.
fn icmp(p: Pred, x: Lanes<'_>, y: Lanes<'_>, out: &mut Out) {
    let both = |k: usize| x.care[k] & y.care[k];
    let known = (0..x.bits.len()).fold(ALL, |s, k| s & both(k));
    if matches!(p, Pred::Eq | Pred::Ne) {
        // One bit that both know and that differs decides it.
        let differs = (0..x.bits.len()).fold(0, |s, k| s | ((x.bits[k] ^ y.bits[k]) & both(k)));
        out.c[0] = differs | known;
        out.b[0] = if p == Pred::Ne { differs } else { !differs } & out.c[0];
        return;
    }
    let (xb, yb) = (x.bits, y.bits);
    let r = match p {
        Pred::Ult => less(xb, yb, false),
        Pred::Ule => !less(yb, xb, false),
        Pred::Ugt => less(yb, xb, false),
        Pred::Uge => !less(xb, yb, false),
        Pred::Slt => less(xb, yb, true),
        Pred::Sle => !less(yb, xb, true),
        Pred::Sgt => less(yb, xb, true),
        Pred::Sge => !less(xb, yb, true),
        Pred::Eq | Pred::Ne => unreachable!("decided above"),
    };
    out.c[0] = known;
    out.b[0] = r & known;
}

/// `shl`, `shru` or `shrs` of `x` by `by`: a barrel shifter on the planes. A shift by the
/// width or more fills the result.
fn shift(kind: OpKind, x: Lanes<'_>, by: Lanes<'_>, out: &mut Out) {
    let w = x.bits.len();
    let known = all_of(by.care);
    let mut cb = x.bits.to_vec();
    let mut cc = x.care.to_vec();
    let mut nb = vec![0u64; w];
    let mut nc = vec![0u64; w];
    let mut over = 0;
    for j in 0..by.bits.len() {
        let sel = by.bits[j];
        if j >= 32 || (1usize << j) >= w {
            over |= sel;
            continue;
        }
        let s = 1usize << j;
        for k in 0..w {
            let (sb, sc) = match kind {
                OpKind::Shl if k >= s => (cb[k - s], cc[k - s]),
                OpKind::Shl => (0, ALL),
                _ if k + s < w => (cb[k + s], cc[k + s]),
                OpKind::ShrU => (0, ALL),
                _ => (cb[w - 1], cc[w - 1]),
            };
            nb[k] = (sel & sb) | (!sel & cb[k]);
            nc[k] = (sel & sc) | (!sel & cc[k]);
        }
        std::mem::swap(&mut cb, &mut nb);
        std::mem::swap(&mut cc, &mut nc);
    }
    let (fb, fc) = if kind == OpKind::ShrS {
        (x.bits[w - 1], x.care[w - 1])
    } else {
        (0, ALL)
    };
    for k in 0..w {
        out.c[k] = known & ((over & fc) | (!over & cc[k]));
        out.b[k] = known & ((over & fb) | (!over & cb[k]));
    }
}

/// The reader of the values of one op, for a next-state helper.
struct Reader<'v, 'e> {
    op: OpId,
    kind: OpKind,
    helper: &'static str,
    args: Vec<ValueId>,
    out: ValueId,
    vals: &'v PlaneVals<'e>,
}

impl<'v, 'e> Reader<'v, 'e> {
    fn new(
        ir: &WordIr,
        op: OpId,
        want: OpKind,
        helper: &'static str,
        vals: &'v PlaneVals<'e>,
    ) -> Result<Reader<'v, 'e>, Diagnostic> {
        let kind = ir.op_kind(op);
        if kind != want {
            return Err(Diagnostic::new(
                WRD0303,
                format!(
                    "{helper} needs a {}, and {op} is a {}",
                    want.name(),
                    kind.name()
                ),
            ));
        }
        Ok(Reader {
            op,
            kind,
            helper,
            args: ir.op_args(op),
            out: ValueId::new(ir.op_results(op).start),
            vals,
        })
    }

    fn get(&self, v: ValueId) -> Result<Lanes<'v>, Diagnostic> {
        self.vals.get(v).ok_or_else(|| {
            Diagnostic::new(
                WRD0301,
                format!(
                    "{} of {} ({}) reads {v}, which the values do not give",
                    self.helper,
                    self.op,
                    self.kind.name()
                ),
            )
        })
    }

    fn arg(&self, i: usize) -> Result<Lanes<'v>, Diagnostic> {
        self.get(self.args[i])
    }

    fn present(&self) -> Result<Lanes<'v>, Diagnostic> {
        self.get(self.out)
    }
}

/// `sel ? t : f` on whole values, `sel` of one bit.
fn select_val(sel: Lanes<'_>, t: Lanes<'_>, f: Lanes<'_>) -> LaneVal {
    let mut out = Out::default();
    select_into(sel.bits[0], sel.care[0], t, f, &mut out);
    LaneVal {
        bits: out.b,
        care: out.c,
    }
}

/// [`reg_next`](super::reg_next) on 64 patterns: the value a `reg` takes at the next rising
/// clock edge. `vals` is the result of [`ParallelEvaluator::eval`].
///
/// # Errors
/// `WRD0303` when `op` is not a `reg`, `WRD0301` when `vals` lacks a value that the formula
/// reads.
pub fn reg_next_lanes(ir: &WordIr, op: OpId, vals: &PlaneVals<'_>) -> Result<LaneVal, Diagnostic> {
    let r = Reader::new(ir, op, OpKind::Reg, "reg_next", vals)?;
    let flags = ir.op_attr(op)[0];
    let d = r.arg(1)?;
    let mut next = LaneVal {
        bits: d.bits.to_vec(),
        care: d.care.to_vec(),
    };
    if flags & 8 != 0 {
        // The reset under the enable: `en ? (r ? rv : d) : state`.
        let loaded = select_val(r.arg(3)?, r.arg(4)?, next.lanes());
        return Ok(select_val(r.arg(2)?, loaded.lanes(), r.present()?));
    }
    let mut i = 2;
    if flags & 1 != 0 {
        next = select_val(r.arg(i)?, next.lanes(), r.present()?);
        i += 1;
    }
    if flags & 2 != 0 {
        next = select_val(r.arg(i)?, r.arg(i + 1)?, next.lanes());
    }
    Ok(next)
}

/// [`latch_next`](super::latch_next) on 64 patterns: `d` while the enable is 1, else the
/// present value.
///
/// # Errors
/// `WRD0303` when `op` is not a `latch`, `WRD0301` when `vals` lacks one of the values.
pub fn latch_next_lanes(
    ir: &WordIr,
    op: OpId,
    vals: &PlaneVals<'_>,
) -> Result<LaneVal, Diagnostic> {
    let r = Reader::new(ir, op, OpKind::Latch, "latch_next", vals)?;
    Ok(select_val(r.arg(0)?, r.arg(1)?, r.present()?))
}

/// [`memory_next`](super::memory_next) on 64 patterns: the contents of a `memory` after the next
/// rising clock edge, from its `write_port` ops `ports` in priority order
/// ([`write_ports`](super::write_ports)). `vals` is the result of [`ParallelEvaluator::eval`].
///
/// # Errors
/// `WRD0303` when `mem` is not a `memory` or a port is not a `write_port`, `WRD0301` when `vals`
/// lacks a value that the formula reads.
pub fn memory_next_lanes(
    ir: &WordIr,
    mem: OpId,
    ports: &[OpId],
    vals: &PlaneVals<'_>,
) -> Result<LaneVal, Diagnostic> {
    let m = Reader::new(ir, mem, OpKind::Memory, "memory_next", vals)?;
    let present = m.present()?;
    let crate::ty::Ty::Array { len, elem } = ir.value_ty(m.out) else {
        return Err(Diagnostic::new(
            WRD0303,
            format!("memory_next needs a memory of rows, and {mem} has no rows"),
        ));
    };
    let (rows, w) = (len as usize, elem as usize);
    let mut state = LaneVal {
        bits: present.bits.to_vec(),
        care: present.care.to_vec(),
    };
    let mut ordered = ports.to_vec();
    ordered.sort_by_key(|p| (ir.op_attr(*p)[0], p.raw()));
    for p in &ordered {
        let r = Reader::new(ir, *p, OpKind::WritePort, "memory_next", vals)?;
        let (addr, en, data, mask) = (r.arg(2)?, r.arg(3)?, r.arg(4)?, r.arg(5)?);
        // A port whose enable is 0 in every pattern changes nothing.
        if en.care[0] & !en.bits[0] == ALL {
            continue;
        }
        let full = all_of(addr.care);
        let (low, high_zero) = index_split(addr.bits, rows);
        let en1 = en.care[0] & en.bits[0];
        let en0 = en.care[0] & !en.bits[0];
        for i in 0..rows {
            let hot = full & high_zero & index_is(low, i);
            for k in 0..w {
                let (mk1, mk0) = (mask.care[k] & mask.bits[k], mask.care[k] & !mask.bits[k]);
                let wd = hot & en1 & mk1;
                let nw = en0 | mk0 | (full & !hot);
                let maybe = !(wd | nw);
                let at = i * w + k;
                let (ob, oc) = (state.bits[at], state.care[at]);
                let (db, dc) = (data.bits[k], data.care[k]);
                let c = (wd & dc) | (nw & oc) | (maybe & oc & dc & !(ob ^ db));
                state.care[at] = c;
                state.bits[at] = ((wd & db) | (nw & ob) | (maybe & ob)) & c;
            }
        }
    }
    Ok(state)
}

#[cfg(test)]
#[path = "eval_parallel_tests.rs"]
mod tests;
