//! Sums and products as polynomials modulo `2^w`: a normal form for equalities.
//!
//! A term built from sums, products, complements, shifts by a constant and atoms (every other
//! term) is a polynomial over the atoms, with coefficients modulo `2^w`. Two such terms are equal
//! for all values when their polynomials are equal. An equality becomes the polynomial of the
//! difference: it is true when that is 0, false when it is a non-zero constant, and otherwise it
//! is written again with the positive terms on the left and the negated ones on the right, so
//! that shared summands cancel, products distribute and the operands come in one order.
//!
//! The rules are those of the `normalize` pass of Bitwuzla 0.9.1 (`normalize.cpp`: the
//! occurrence maps, `normalize_add`, `normalize_mul`, `normalize_eq`, `mk_node`; MIT, see
//! `LICENSE-BITWUZLA`) and the linear form of its `variable_substitution` (`get_linear_bv_term`),
//! with the occurrence maps as polynomials. A sum of products is expanded and written again, with
//! a common factor of all terms of a side taken out. The form is kept only when its estimated
//! adder and multiplier cost does not grow, the guard of the AIG score of Bitwuzla (see
//! the function `cost`).
//!
//! # Memory
//!
//! The terms of all polynomials are rows of one pool: a row is a range of atoms with exponents
//! and a range of limbs of the coefficient. A polynomial is a range of rows in the order of
//! their atoms. Sums and products are made in a second pool that is reused, then sorted, combined
//! and appended. The polynomial of a term is stored once, by its [`TermId`]. Terms never change
//! and the arena only grows, so what is stored by a term stays valid for the whole formula, across
//! the rounds of the rewriting: the polynomial, the term written from it, and the result for a
//! pair of operands of an equality (it depends on the two terms only: the guard counts the sums
//! and products below them, not their uses). The pool is emptied when it passes a size; the
//! results by term stay.
//!
//! Every limit counts work: terms of a polynomial, products of two polynomials, and the work of
//! the whole formula, where long products and wide coefficients count more. A term that passes a
//! limit is an atom. What one question adds to the pool is limited too, because a product of `n`
//! variables has a row of `n` atoms for each of its `n` partial products.
//!
//! # Decisions
//!
//! An equality that the polynomial leaves open goes to a second normaliser with the rules of
//! the module `wide`, which only decides it: true, false, or open. Its polynomials can be larger
//! than the terms and hide their structure, so it never writes a term.

use std::cmp::Ordering;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::term::{Arena, Op, TermId};
use crate::value::{Bv, limbs_of};

/// The most terms of a polynomial.
pub(crate) const MAX_TERMS: usize = 256;
/// The most pairs of terms in one product.
const MAX_PRODUCTS: usize = 4096;
/// The most terms of the polynomial of an equation that is solved for a variable.
const MAX_SOLVE_TERMS: usize = 64;
/// The most row operations over the whole formula; a row of many atoms or limbs counts more.
pub(crate) const MAX_WORK: u64 = 50_000_000;
/// The atoms of a row, or the products of two limbs, that count as one more row operation.
const WORK_UNIT: u64 = 16;
/// The most limbs and atoms that one question may add to the pool.
const MAX_QUESTION: usize = 1 << 26;
/// The widest sums and products that are polynomials.
const MAX_POLY_WIDTH: u32 = 4096;
/// The most limbs and atoms kept in the pool before it is emptied.
const MAX_STORED: usize = 8_000_000;

/// The atoms of a product with their exponents, in the order of the atoms. The empty product is 1.
pub(crate) type Mono = Vec<(u32, u32)>;

/// A range of rows of the pool.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Range {
    at: u32,
    len: u32,
}

/// One term of a polynomial: its atoms and the limbs of its coefficient, as starts in the pool.
#[derive(Clone, Copy, Debug)]
struct Row {
    atoms: u32,
    n: u32,
    coef: u32,
}

#[derive(Default)]
pub(crate) struct Pool {
    atoms: Vec<(u32, u32)>,
    limbs: Vec<u64>,
    rows: Vec<Row>,
}

impl Pool {
    pub(crate) fn clear(&mut self) {
        self.atoms.clear();
        self.limbs.clear();
        self.rows.clear();
    }

    fn mono(&self, r: Row) -> &[(u32, u32)] {
        &self.atoms[r.atoms as usize..(r.atoms + r.n) as usize]
    }

    fn coef(&self, r: Row, n: usize) -> &[u64] {
        &self.limbs[r.coef as usize..r.coef as usize + n]
    }

    pub(crate) fn push(&mut self, mono: &[(u32, u32)], coef: &[u64]) {
        let row = Row {
            atoms: self.atoms.len() as u32,
            n: mono.len() as u32,
            coef: self.limbs.len() as u32,
        };
        self.atoms.extend_from_slice(mono);
        self.limbs.extend_from_slice(coef);
        self.rows.push(row);
    }
}

/// The limbs of a value of width `w` are reduced: the bits above `w` are 0.
fn mask(x: &mut [u64], w: u32) {
    if !w.is_multiple_of(64)
        && let Some(l) = x.last_mut()
    {
        *l &= (1u64 << (w % 64)) - 1;
    }
}

fn add_in(d: &mut [u64], s: &[u64], w: u32) {
    let mut carry = false;
    for (x, &y) in d.iter_mut().zip(s) {
        let (t, c0) = x.overflowing_add(y);
        let (t, c1) = t.overflowing_add(u64::from(carry));
        *x = t;
        carry = c0 | c1;
    }
    mask(d, w);
}

/// `out = a * b` modulo `2^w`; `out` is as long as the operands.
fn mul_into(a: &[u64], b: &[u64], out: &mut [u64], w: u32) {
    out.fill(0);
    let n = a.len();
    for (i, &x) in a.iter().enumerate() {
        let mut carry = 0u128;
        for j in 0..n - i {
            let t = u128::from(x) * u128::from(b[j]) + u128::from(out[i + j]) + carry;
            out[i + j] = t as u64;
            carry = t >> 64;
        }
    }
    mask(out, w);
}

fn is_zero(x: &[u64]) -> bool {
    x.iter().all(|&l| l == 0)
}

/// Merges two products of atoms. False when an exponent does not fit.
fn times(out: &mut Vec<(u32, u32)>, x: &[(u32, u32)], y: &[(u32, u32)]) -> bool {
    let (mut i, mut j) = (0, 0);
    while i < x.len() || j < y.len() {
        match (x.get(i), y.get(j)) {
            (Some(&(a, e)), Some(&(b, f))) if a == b => {
                let Some(s) = e.checked_add(f) else {
                    return false;
                };
                out.push((a, s));
                i += 1;
                j += 1;
            }
            (Some(&(a, e)), Some(&(b, _))) if a < b => {
                out.push((a, e));
                i += 1;
            }
            (Some(_) | None, Some(&t)) => {
                out.push(t);
                j += 1;
            }
            (Some(&t), None) => {
                out.push(t);
                i += 1;
            }
            (None, None) => unreachable!("the loop ends with both"),
        }
    }
    true
}

/// `x` is `v` shifted left by `k` bits: a concatenation of the low bits of `v` with `k` zeros.
fn shift_form(a: &Arena, t: TermId) -> Option<(TermId, u32)> {
    let n = a.node(t);
    if n.op != Op::Concat {
        return None;
    }
    let (h, l) = (TermId(n.args[0]), TermId(n.args[1]));
    if !a.value(l)?.is_zero() {
        return None;
    }
    let e = a.node(h);
    (e.op == Op::Extract && e.args[1] == 0 && a.width(TermId(e.args[0])) == n.width)
        .then_some((TermId(e.args[0]), a.width(l)))
}

/// True for a term that is a sum, a product or a shift, possibly complemented.
fn is_arith(a: &Arena, mut t: TermId) -> bool {
    while a.node(t).op == Op::Not {
        t = TermId(a.node(t).args[0]);
    }
    matches!(a.node(t).op, Op::Add | Op::Mul) || shift_form(a, t).is_some()
}

/// An estimate of the and-gates of the sums and products under `roots`: a full adder per bit of
/// a sum, half the square of the width for a product, and one sum per set bit of a constant
/// factor. The atoms are left out, as they are in both forms that are compared; `atom` tells
/// which sums and products are atoms because of a limit.
fn cost(a: &Arena, roots: &[TermId], atom: impl Fn(TermId) -> bool, visited: &mut u64) -> u64 {
    let mut seen = FxHashSet::default();
    let mut stack = roots.to_vec();
    let mut total = 0u64;
    while let Some(t) = stack.pop() {
        *visited += 1;
        if !seen.insert(t) || atom(t) {
            continue;
        }
        let n = a.node(t);
        let w = u64::from(n.width);
        let (x, y) = (TermId(n.args[0]), TermId(n.args[1]));
        match n.op {
            Op::Add => {
                total = total.saturating_add(9 * w);
                stack.extend([x, y]);
            }
            Op::Mul => {
                let add = match (a.value(x), a.value(y)) {
                    (Some(c), _) | (_, Some(c)) => 9 * w * u64::from(c.count_ones().max(1) - 1),
                    _ if x == y => 3 * w * w,
                    _ => 9 * w * w / 2,
                };
                total = total.saturating_add(add);
                stack.extend([x, y]);
            }
            Op::Not => stack.push(x),
            Op::Concat => stack.extend(shift_form(a, t).map(|s| s.0)),
            _ => {}
        }
    }
    total
}

/// The inverse of an odd value modulo `2^width`, by Newton iteration from the 3 bits that an odd
/// value is its own inverse to.
#[must_use]
pub fn inverse(c: &Bv) -> Bv {
    let w = c.width();
    let two = Bv::from_u64(w, 2);
    let (mut x, mut bits) = (c.clone(), 3);
    while bits < w {
        x = x.mul(&two.sub(&c.mul(&x)));
        bits *= 2;
    }
    x
}

/// The polynomials of a formula, the terms written from them, and the work done. It belongs to
/// one arena.
pub struct Normalizer {
    pool: Pool,
    /// The most limbs and atoms kept in the pool before it is emptied.
    limit: usize,
    pub(crate) scratch: Pool,
    acc: Vec<u64>,
    /// The polynomial of each term, by its id.
    poly: Vec<Option<Range>>,
    /// The rules of [`crate::wide`] are on: a normaliser that only decides, and never writes.
    pub(crate) wide: Option<Box<crate::wide::Memo>>,
    /// The normaliser with the rules of [`crate::wide`], made at the first use.
    ext: Option<Box<Normalizer>>,
    /// The term written from the polynomial of each term.
    form: Vec<Option<TermId>>,
    eqs: FxHashMap<(TermId, TermId), Option<TermId>>,
    solved: FxHashMap<(TermId, TermId), Option<(TermId, TermId)>>,
    pub(crate) work: u64,
    /// The size of the pool at the start of the question.
    asked: usize,
    /// The terms that the cost guard has visited.
    visited: u64,
}

impl Default for Normalizer {
    fn default() -> Self {
        Self::with_pool_limit(MAX_STORED)
    }
}

impl Normalizer {
    /// A normaliser whose pool is emptied when it holds more than `limit` limbs and atoms.
    #[must_use]
    pub fn with_pool_limit(limit: usize) -> Self {
        Self {
            pool: Pool::default(),
            limit,
            scratch: Pool::default(),
            acc: Vec::new(),
            poly: Vec::new(),
            wide: None,
            ext: None,
            form: Vec::new(),
            eqs: FxHashMap::default(),
            solved: FxHashMap::default(),
            work: 0,
            asked: 0,
            visited: 0,
        }
    }

    /// The rows of the scratch pool, sorted and combined, appended to the pool. `None` when it
    /// has too many.
    pub(crate) fn finish(&mut self, w: u32) -> Option<Range> {
        let n = limbs_of(w);
        let s = &mut self.scratch;
        let atoms = std::mem::take(&mut s.atoms);
        let at = self.pool.rows.len() as u32;
        let mut rows = std::mem::take(&mut s.rows);
        let key = |r: &Row| &atoms[r.atoms as usize..(r.atoms + r.n) as usize];
        rows.sort_by(|p, q| key(p).cmp(key(q)));
        self.work +=
            rows.len() as u64 * (1 + n as u64 / WORK_UNIT) + atoms.len() as u64 / WORK_UNIT;
        let mut i = 0;
        while i < rows.len() {
            let mut j = i + 1;
            self.acc.clear();
            self.acc
                .extend_from_slice(&s.limbs[rows[i].coef as usize..rows[i].coef as usize + n]);
            while j < rows.len() && key(&rows[j]).cmp(key(&rows[i])) == Ordering::Equal {
                let c = rows[j].coef as usize;
                add_in(&mut self.acc, &s.limbs[c..c + n], w);
                j += 1;
            }
            if !is_zero(&self.acc) {
                self.pool.push(key(&rows[i]), &self.acc);
            }
            i = j;
        }
        s.atoms = atoms;
        s.rows = rows;
        s.clear();
        let len = self.pool.rows.len() as u32 - at;
        (len as usize <= MAX_TERMS).then_some(Range { at, len })
    }

    /// Copies the rows of `r` to the scratch pool, each coefficient times `k`.
    pub(crate) fn emit(&mut self, r: Range, w: u32, k: Option<&[u64]>) {
        let n = limbs_of(w);
        if k.is_some() {
            self.work += u64::from(r.len) * (n * n) as u64 / WORK_UNIT;
        }
        for i in r.at..r.at + r.len {
            let row = self.pool.rows[i as usize];
            let c = self.pool.coef(row, n);
            let at = self.scratch.limbs.len();
            match k {
                None => self.scratch.limbs.extend_from_slice(c),
                Some(k) => {
                    self.scratch.limbs.resize(at + n, 0);
                    mul_into(c, k, &mut self.scratch.limbs[at..], w);
                }
            }
            let mono = self.pool.mono(row);
            self.scratch.rows.push(Row {
                atoms: self.scratch.atoms.len() as u32,
                n: mono.len() as u32,
                coef: at as u32,
            });
            self.scratch.atoms.extend_from_slice(mono);
        }
    }

    pub(crate) fn emit_const(&mut self, c: &[u64]) {
        self.scratch.push(&[], c);
    }

    pub(crate) fn atom(&mut self, t: TermId, w: u32) -> Range {
        self.scratch.clear();
        let one = Bv::from_u64(w, 1);
        self.scratch.push(&[(t.0, 1)], one.limbs());
        self.finish(w)
            .unwrap_or_else(|| unreachable!("one term fits"))
    }

    /// Empties a pool that is too full. Only at the start of a question: it ends every [`Range`].
    fn trim(&mut self) {
        if self.stored() > self.limit {
            self.pool.clear();
            self.poly.fill(None);
        }
        self.asked = self.stored();
    }

    /// The limbs and atoms in the pool.
    #[must_use]
    pub fn stored(&self) -> usize {
        self.pool.limbs.len() + self.pool.atoms.len()
    }

    /// The row operations so far, without those of the rules that only decide.
    #[must_use]
    pub fn work(&self) -> u64 {
        self.work
    }

    /// The terms that the cost guard has visited.
    #[must_use]
    pub fn visited(&self) -> u64 {
        self.visited
    }

    /// True for a sum or a product that a limit made an atom.
    fn is_atom(&self, t: TermId) -> bool {
        let Some(&Some(r)) = self.poly.get(t.0 as usize) else {
            return false;
        };
        r.len == 1 && *self.pool.mono(self.pool.rows[r.at as usize]) == [(t.0, 1)]
    }

    /// The polynomial of a term. A term that the limits stop is an atom.
    pub(crate) fn poly(&mut self, a: &mut Arena, root: TermId) -> Range {
        let mut stack = vec![root];
        while let Some(&t) = stack.last() {
            // The rules of the wide mode make terms.
            if self.poly.len() < a.len() {
                self.poly.resize(a.len(), None);
            }
            if self.poly[t.0 as usize].is_some() {
                stack.pop();
                continue;
            }
            let n = a.node(t);
            let wide = if self.wide.is_some() && self.work <= MAX_WORK && !self.full(a) {
                self.wide_kids(a, t)
            } else {
                None
            };
            let kids: Vec<TermId> = if let Some(k) = wide {
                k
            } else {
                match n.op {
                    Op::Add | Op::Mul => vec![TermId(n.args[0]), TermId(n.args[1])],
                    Op::Not => vec![TermId(n.args[0])],
                    Op::Concat => shift_form(a, t).map(|s| s.0).into_iter().collect(),
                    _ => Vec::new(),
                }
            };
            if self.poly.len() < a.len() {
                self.poly.resize(a.len(), None);
            }
            let open = stack.len();
            stack.extend(kids.iter().filter(|k| self.poly[k.0 as usize].is_none()));
            if stack.len() > open {
                continue;
            }
            stack.pop();
            let r = self.compute(a, t, &kids);
            self.poly[t.0 as usize] = Some(r);
        }
        self.poly[root.0 as usize].unwrap_or_else(|| unreachable!("the loop fills the root"))
    }

    fn compute(&mut self, a: &mut Arena, t: TermId, kids: &[TermId]) -> Range {
        let n = a.node(t);
        let w = n.width;
        self.scratch.clear();
        if self.work > MAX_WORK || self.stored() - self.asked > MAX_QUESTION || self.full(a) {
            return self.atom(t, w);
        }
        if self.wide.is_some()
            && let Some(r) = self.compute_wide(a, t, kids)
        {
            return r;
        }
        let of = |s: &Self, k: TermId| s.poly[k.0 as usize].unwrap_or(Range { at: 0, len: 0 });
        let ones = Bv::ones(w);
        let r = match n.op {
            Op::Const => {
                if let Some(c) = a.value(t) {
                    if !c.is_zero() {
                        self.emit_const(c.limbs());
                    }
                    self.finish(w)
                } else {
                    None
                }
            }
            Op::Add => {
                let (p, q) = (of(self, kids[0]), of(self, kids[1]));
                self.emit(p, w, None);
                self.emit(q, w, None);
                self.finish(w)
            }
            Op::Mul => {
                let (p, q) = (of(self, kids[0]), of(self, kids[1]));
                self.product(p, q, w)
            }
            Op::Not => {
                // ~x = -x - 1.
                let p = of(self, kids[0]);
                self.emit(p, w, Some(ones.limbs()));
                self.emit_const(ones.limbs());
                self.finish(w)
            }
            Op::Concat if !kids.is_empty() => {
                let k = shift_form(a, t).map_or(0, |s| s.1);
                let p = of(self, kids[0]);
                self.emit(p, w, Some(Bv::one_hot(w, k).limbs()));
                self.finish(w)
            }
            _ => None,
        };
        r.unwrap_or_else(|| {
            self.scratch.clear();
            self.atom(t, w)
        })
    }

    /// The polynomial of a term that is already made.
    pub(crate) fn poly_of(&self, t: TermId) -> Range {
        self.poly[t.0 as usize].unwrap_or(Range { at: 0, len: 0 })
    }

    pub(crate) fn product(&mut self, p: Range, q: Range, w: u32) -> Option<Range> {
        let pairs = p.len as usize * q.len as usize;
        let atoms = |r: Range| -> usize {
            let rows = &self.pool.rows[r.at as usize..(r.at + r.len) as usize];
            rows.iter().map(|r| r.n as usize).sum()
        };
        let copied = atoms(p) * q.len as usize + atoms(q) * p.len as usize;
        if pairs > MAX_PRODUCTS || copied > MAX_QUESTION {
            return None;
        }
        let n = limbs_of(w);
        self.work += pairs as u64 * (1 + (n * n) as u64 / WORK_UNIT);
        for i in p.at..p.at + p.len {
            for j in q.at..q.at + q.len {
                let (x, y) = (self.pool.rows[i as usize], self.pool.rows[j as usize]);
                let start = self.scratch.atoms.len();
                if !times(
                    &mut self.scratch.atoms,
                    self.pool.mono(x),
                    self.pool.mono(y),
                ) {
                    return None;
                }
                let at = self.scratch.limbs.len();
                self.scratch.limbs.resize(at + n, 0);
                mul_into(
                    self.pool.coef(x, n),
                    self.pool.coef(y, n),
                    &mut self.scratch.limbs[at..],
                    w,
                );
                self.scratch.rows.push(Row {
                    atoms: start as u32,
                    n: (self.scratch.atoms.len() - start) as u32,
                    coef: at as u32,
                });
            }
        }
        self.finish(w)
    }

    /// The rows of a polynomial as owned values.
    pub(crate) fn rows(&self, r: Range, w: u32) -> Vec<(Mono, Bv)> {
        let n = limbs_of(w);
        (r.at..r.at + r.len)
            .map(|i| {
                let row = self.pool.rows[i as usize];
                (
                    self.pool.mono(row).to_vec(),
                    Bv::from_limbs(w, self.pool.coef(row, n).to_vec()),
                )
            })
            .collect()
    }

    /// The term written from the polynomial of `t`.
    ///
    /// # Panics
    ///
    /// Never for a term of the arena.
    pub fn rewrite(&mut self, a: &mut Arena, t: TermId) -> TermId {
        if let Some(Some(r)) = self.form.get(t.0 as usize) {
            return *r;
        }
        if a.width(t) > MAX_POLY_WIDTH {
            return t;
        }
        self.trim();
        let r = self.poly(a, t);
        let w = a.width(t);
        let rows = self.rows(r, w);
        let out = side(a, w, rows);
        if self.form.len() <= t.0 as usize {
            self.form.resize(a.len().max(t.0 as usize + 1), None);
        }
        self.form[t.0 as usize] = Some(out);
        out
    }

    /// The rows of `x - y`, or `None` past a limit.
    pub(crate) fn difference(
        &mut self,
        a: &mut Arena,
        x: TermId,
        y: TermId,
        cap: usize,
    ) -> Option<Vec<(Mono, Bv)>> {
        let w = a.width(x);
        self.trim();
        let (px, py) = (self.poly(a, x), self.poly(a, y));
        self.scratch.clear();
        self.emit(px, w, None);
        self.emit(py, w, Some(Bv::ones(w).limbs()));
        let r = self.finish(w)?;
        (r.len as usize <= cap).then(|| self.rows(r, w))
    }

    /// The equality of `x` and `y` in normal form, when it is simpler: a truth value, or the two
    /// sides of the difference with the negative terms moved across.
    pub fn eq(&mut self, a: &mut Arena, x: TermId, y: TermId) -> Option<TermId> {
        if let Some(&r) = self.eqs.get(&(x, y)) {
            return r;
        }
        let r = self.eq_new(a, x, y);
        self.eqs.insert((x, y), r);
        r
    }

    fn eq_new(&mut self, a: &mut Arena, x: TermId, y: TermId) -> Option<TermId> {
        let w = a.width(x);
        if w == 1 || w > MAX_POLY_WIDTH {
            return None;
        }
        let decided = |s: &mut Self, a: &mut Arena| s.decide(a, x, y).map(|b| a.truth(b));
        if !(is_arith(a, x) || is_arith(a, y)) {
            return decided(self, a);
        }
        let Some(rows) = self.difference(a, x, y, MAX_TERMS) else {
            return decided(self, a);
        };
        if !(rows.is_empty() || rows.len() == 1 && rows[0].0.is_empty())
            && let Some(t) = decided(self, a)
        {
            return Some(t);
        }
        if rows.is_empty() {
            return Some(a.truth(true));
        }
        if rows.len() == 1 && rows[0].0.is_empty() {
            return Some(a.truth(false));
        }
        // An odd first coefficient has an inverse: the equation is the same with it 1.
        let rows = match rows.first() {
            Some((_, c)) if c.bit(0) => {
                let k = inverse(c);
                rows.into_iter().map(|(m, d)| (m, d.mul(&k))).collect()
            }
            _ => rows,
        };
        let (l, r) = sides(a, w, rows);
        let (atom, mut visited) = (|t| self.is_atom(t), 0);
        let (new, old) = (
            cost(a, &[l, r], atom, &mut visited),
            cost(a, &[x, y], atom, &mut visited),
        );
        self.visited += visited;
        if new > old {
            return None;
        }
        Some(a.mk_eq(l, r))
    }

    /// The value of `x = y` for all values, by the rules of [`crate::wide`], when they decide it.
    fn decide(&mut self, a: &mut Arena, x: TermId, y: TermId) -> Option<bool> {
        if self.wide.is_some() {
            return None;
        }
        let ext = self.ext.get_or_insert_with(|| {
            let mut n = Normalizer::with_pool_limit(self.limit);
            n.wide = Some(Box::new(crate::wide::Memo::new(a)));
            Box::new(n)
        });
        ext.decide_wide(a, x, y)
    }

    /// A variable and a term that the equation `x = y` is solved for: a variable that occurs in
    /// one monomial only, alone and with an odd coefficient, has an inverse.
    pub fn solve(&mut self, a: &mut Arena, x: TermId, y: TermId) -> Option<(TermId, TermId)> {
        if let Some(&r) = self.solved.get(&(x, y)) {
            return r;
        }
        let r = self.solve_new(a, x, y);
        self.solved.insert((x, y), r);
        r
    }

    fn solve_new(&mut self, a: &mut Arena, x: TermId, y: TermId) -> Option<(TermId, TermId)> {
        let w = a.width(x);
        if w == 1 || w > MAX_POLY_WIDTH || !(is_arith(a, x) || is_arith(a, y)) {
            return None;
        }
        let mut rows = self.difference(a, x, y, MAX_SOLVE_TERMS)?;
        let uses = |v: u32| {
            rows.iter()
                .filter(|(m, _)| m.iter().any(|&(u, _)| u == v))
                .count()
        };
        let i = rows.iter().position(|(m, c)| {
            m.len() == 1
                && m[0].1 == 1
                && c.bit(0)
                && a.node(TermId(m[0].0)).op == Op::Var
                && uses(m[0].0) == 1
        })?;
        let (m, c) = rows.remove(i);
        // c v + rest = 0, so v = -rest / c.
        let k = inverse(&c).neg();
        for (_, d) in &mut rows {
            *d = d.mul(&k);
        }
        let t = side(a, w, rows);
        Some((TermId(m[0].0), t))
    }
}

/// The two sides of `p = 0`: the terms with a coefficient up to half go left, the others
/// negated go right, and the constant goes right. `p` or `-p` is taken, the one with the
/// smaller coefficients in the order of the terms, so that `x = y` and `y = x` agree.
fn sides(a: &mut Arena, w: u32, rows: Vec<(Mono, Bv)>) -> (TermId, TermId) {
    let flip = rows
        .iter()
        .map(|(_, c)| (c, c.neg()))
        .find(|(c, d)| *c != d)
        .is_some_and(|(c, d)| d.ult(c));
    let half = Bv::one_hot(w, w - 1);
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for (m, c) in rows {
        let c = if flip { c.neg() } else { c };
        if m.is_empty() || (c.msb() && c != half) {
            right.push((m, c.neg()));
        } else {
            left.push((m, c));
        }
    }
    (side(a, w, left), side(a, w, right))
}

/// The term of the rows of a polynomial, with the common factor of all terms taken out.
pub(crate) fn side(a: &mut Arena, w: u32, mut terms: Vec<(Mono, Bv)>) -> TermId {
    let konst = terms
        .iter()
        .position(|(m, _)| m.is_empty())
        .map(|i| terms.remove(i).1);
    if konst.is_none() && terms.len() >= 2 {
        let g = common_factor(&terms);
        if !g.is_empty() {
            for (m, _) in &mut terms {
                *m = quotient(m, &g);
            }
            let inner = side(a, w, terms);
            let f = monomial(a, &g);
            return a.mk_mul(f, inner);
        }
    }
    let mut res: Option<TermId> = None;
    for (m, c) in terms {
        let mt = monomial(a, &m);
        let t = if c.is_one() {
            mt
        } else {
            let k = a.constant(&c);
            a.mk_mul(k, mt)
        };
        res = Some(res.map_or(t, |r| a.mk_add(r, t)));
    }
    if let Some(k) = konst {
        let k = a.constant(&k);
        res = Some(res.map_or(k, |r| a.mk_add(k, r)));
    }
    res.unwrap_or_else(|| a.small(w, 0))
}

/// The atoms that every term has, with the least exponent.
fn common_factor(terms: &[(Mono, Bv)]) -> Mono {
    let mut g: Mono = terms[0].0.clone();
    for (m, _) in &terms[1..] {
        g = g
            .iter()
            .filter_map(|&(v, e)| {
                let i = m.binary_search_by_key(&v, |t| t.0).ok()?;
                Some((v, e.min(m[i].1)))
            })
            .collect();
    }
    g
}

fn quotient(m: &Mono, g: &Mono) -> Mono {
    m.iter()
        .filter_map(|&(v, e)| {
            let f = g.binary_search_by_key(&v, |t| t.0).map_or(0, |i| g[i].1);
            (e > f).then_some((v, e - f))
        })
        .collect()
}

/// The product of the atoms of a monomial, each power by repeated squaring.
fn monomial(a: &mut Arena, m: &Mono) -> TermId {
    let mut res: Option<TermId> = None;
    for &(v, mut e) in m {
        let mut base = TermId(v);
        let mut power: Option<TermId> = None;
        while e > 0 {
            if e & 1 == 1 {
                power = Some(power.map_or(base, |r| a.mk_mul(r, base)));
            }
            e >>= 1;
            if e > 0 {
                base = a.mk_mul(base, base);
            }
        }
        if let Some(p) = power {
            res = Some(res.map_or(p, |r| a.mk_mul(r, p)));
        }
    }
    res.unwrap_or_else(|| unreachable!("the constant monomial is a constant term"))
}
