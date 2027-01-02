//! More rules for the polynomial of [`crate::normalize`], used only to decide an equality: true
//! when the polynomial of the difference is 0, false when it is a non-zero constant. A normaliser
//! with these rules never writes a term back into the formula.
//!
//! Each rule holds for all values, a divisor of 0 included:
//!
//! - Remainder: `urem(a, b) = a - b * udiv(a, b)`, with `udiv(a, b)` an atom. For `b = 0` both
//!   sides are `a`. This is the rule `BV_ADD_UREM` of Bitwuzla 0.9.1 (`rewrites_bv.cpp`, MIT, see
//!   `LICENSE-BITWUZLA`) read from right to left.
//! - Bitwise operators: a tree of `and`, `xor` and `not` over leaves `x_1 .. x_t` is
//!   `sum_S a_S * and_S`, over the sets `S` of leaves, with `and_S` the conjunction of the leaves
//!   of `S` as an atom, `and_{x_i} = x_i` and `and_{} = -1` (all ones). The coefficients are the
//!   Moebius transform of the truth table of the tree. This is the basis of conjunctions of `SiMBA`
//!   (B. Reichenwallner, P. Meerwald-Stadler, "Efficient Deobfuscation of Linear Mixed
//!   Boolean-Arithmetic Expressions", arXiv 2209.06335, 2022: Theorem 2 on p. 6, the basis in
//!   section 3.2.3 on p. 8), after Y. Zhou et al., "Information Hiding in Software with Mixed
//!   Boolean-Arithmetic Transforms", WISA 2007. A leaf stands for the one of its polynomial `p`
//!   and of `-p - 1` (its complement, `~x = -x - 1`) that comes first in a fixed order, so that a
//!   leaf and a sum written for its complement are one variable. At most [`MAX_VARS`] variables.
//! - Slices: `concat(h, c)` with a constant `c` of `k` bits is `2^k * l + c`, with `l` any term
//!   of the full width whose low bits are `h`. `l` is found by `setWidth` of Lean 4
//!   (`Init/Data/BitVec/Lemmas.lean`, Apache-2.0): the low bits of a sum, product, conjunction,
//!   exclusive or, complement and if-then-else depend only on the low bits of the operands
//!   (`setWidth_add`, `setWidth_mul`, `setWidth_and`, `setWidth_xor`, `setWidth_not`), and
//!   `extract(v, lo, n)` is the low bits of `extract(v, lo, w)`; any other term is zero-extended.
//!   With `c = 0` this is `shiftLeft_eq_concat_of_lt` of the same file.
//!
//! When the difference is not decided, [`crate::cases`] tries the cases of the conditions of the
//! if-then-else terms.

use rustc_hash::FxHashMap;

use crate::normalize::{Mono, Normalizer, side};
use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// The most variables of a tree of bitwise operators: the truth table has `2^MAX_VARS` bits.
pub(crate) const MAX_VARS: usize = 8;
/// The most operators and leaves of a tree of bitwise operators.
const MAX_TREE: usize = 256;
/// The deepest term that is lifted to a wider width; a deeper one is zero-extended.
const MAX_LIFT_DEPTH: u32 = 64;

/// The terms that the wide rules may make for a formula, besides as many as it has. A lifted term
/// has concatenations that are lifted again, and each case of a condition makes its terms again, so
/// a chain of `n` of them has some thousand terms for each level.
const MAX_MADE: usize = 1 << 16;

/// What the wide rules keep by term, and the terms that they made.
pub(crate) struct Memo {
    /// The most terms that the rules may make.
    room: usize,
    /// The terms that the questions before this one made.
    made: usize,
    /// The terms of the arena at the start of this question.
    start: usize,
    /// The leaves of the tree of bitwise operators at a term, or `None` past the limits.
    leaves: FxHashMap<TermId, Option<Vec<TermId>>>,
    /// The variable of a leaf, and whether the leaf is its complement.
    reps: FxHashMap<TermId, (TermId, bool)>,
    /// A term of a wider width whose low bits are the term.
    lifts: FxHashMap<(TermId, u32), TermId>,
}

impl Memo {
    /// For the formula in `a`.
    pub(crate) fn new(a: &Arena) -> Self {
        Self {
            room: MAX_MADE + a.len(),
            made: 0,
            start: a.len(),
            leaves: FxHashMap::default(),
            reps: FxHashMap::default(),
            lifts: FxHashMap::default(),
        }
    }
}

fn is_bitwise(op: Op) -> bool {
    matches!(op, Op::And | Op::Xor | Op::Not)
}

/// The leaves under a tree of bitwise operators, in the order of a walk from the root.
fn leaves_of(a: &Arena, t: TermId) -> Option<Vec<TermId>> {
    let mut seen = rustc_hash::FxHashSet::default();
    let mut stack = vec![t];
    let mut leaves = Vec::new();
    while let Some(u) = stack.pop() {
        if !seen.insert(u) {
            continue;
        }
        if seen.len() > MAX_TREE {
            return None;
        }
        let n = a.node(u);
        if is_bitwise(n.op) {
            stack.extend(n.children().collect::<Vec<_>>().into_iter().rev());
        } else {
            leaves.push(u);
        }
    }
    Some(leaves)
}

/// A truth table: bit `j` is the value where variable `i` is bit `i` of `j`.
type Table = Vec<u64>;

/// The truth table of the tree at `t`. `known` holds the table of each leaf, and gets the one of
/// each operator.
fn table(a: &Arena, t: TermId, known: &mut FxHashMap<TermId, Table>) -> Table {
    if let Some(v) = known.get(&t) {
        return v.clone();
    }
    let n = a.node(t);
    let x = table(a, TermId(n.args[0]), known);
    let r: Table = match n.op {
        Op::Not => x.iter().map(|&p| !p).collect(),
        Op::And | Op::Xor => {
            let y = table(a, TermId(n.args[1]), known);
            let f = |(&p, &q): (&u64, &u64)| if n.op == Op::And { p & q } else { p ^ q };
            x.iter().zip(&y).map(f).collect()
        }
        _ => unreachable!("a node of the tree is a leaf or a bitwise operator"),
    };
    known.insert(t, r.clone());
    r
}

/// The coefficient `c` as a value of width `w`.
fn signed(w: u32, c: i64) -> Bv {
    let m = Bv::from_u64(w, c.unsigned_abs());
    if c < 0 { m.neg() } else { m }
}

/// The rows of `-p - 1`.
fn complement(w: u32, rows: &[(Mono, Bv)]) -> Vec<(Mono, Bv)> {
    let mut out: Vec<(Mono, Bv)> = Vec::with_capacity(rows.len() + 1);
    let k = rows
        .first()
        .filter(|(m, _)| m.is_empty())
        .map_or_else(|| Bv::zero(w), |(_, c)| c.clone());
    if !k.is_ones() {
        out.push((Vec::new(), k.not()));
    }
    out.extend(
        rows.iter()
            .filter(|(m, _)| !m.is_empty())
            .map(|(m, c)| (m.clone(), c.neg())),
    );
    out
}

/// True when `p` comes before `-p - 1`: at the first term with `c != -c`, the smaller of `c` and
/// `-c`, else the smaller constant. The two never tie, as `k = -k - 1` has no solution.
fn first(w: u32, rows: &[(Mono, Bv)]) -> bool {
    if let Some((_, c)) = rows.iter().find(|(m, c)| !m.is_empty() && *c != c.neg()) {
        return c.ult(&c.neg());
    }
    let k = rows
        .first()
        .filter(|(m, _)| m.is_empty())
        .map_or_else(|| Bv::zero(w), |(_, c)| c.clone());
    k.ult(&k.not())
}

impl Normalizer {
    /// True when the wide rules made as many terms as they may. Every term without a polynomial
    /// is an atom then.
    pub(crate) fn full(&self, a: &Arena) -> bool {
        self.wide
            .as_ref()
            .is_some_and(|m| m.made + (a.len() - m.start) > m.room)
    }

    /// The operands whose polynomials a term needs under the wide rules, or `None` for those of
    /// [`crate::normalize`].
    pub(crate) fn wide_kids(&mut self, a: &mut Arena, t: TermId) -> Option<Vec<TermId>> {
        let n = a.node(t);
        let w = n.width;
        let (x, y) = (TermId(n.args[0]), TermId(n.args[1]));
        match n.op {
            Op::Urem => {
                self.work += 1;
                let q = a.mk_udiv(x, y);
                Some(vec![x, y, q])
            }
            Op::And | Op::Xor => {
                let memo = self.wide.as_mut()?;
                let l = memo.leaves.entry(t).or_insert_with(|| leaves_of(a, t));
                Some(l.clone().unwrap_or_default())
            }
            Op::Concat if a.value(y).is_some() && a.value(x).is_none() => {
                Some(vec![self.lift(a, x, w, 0)])
            }
            _ => None,
        }
    }

    /// The polynomial of a term under the wide rules, or `None` for the rules of
    /// [`crate::normalize`]. A term that a limit stops is an atom.
    pub(crate) fn compute_wide(
        &mut self,
        a: &mut Arena,
        t: TermId,
        kids: &[TermId],
    ) -> Option<crate::normalize::Range> {
        let w = a.width(t);
        let r = self.wide_rule(a, t, kids)?;
        Some(r.unwrap_or_else(|| {
            self.scratch.clear();
            self.atom(t, w)
        }))
    }

    #[allow(
        clippy::option_option,
        reason = "no rule, a rule that gives an atom, or a polynomial"
    )]
    fn wide_rule(
        &mut self,
        a: &mut Arena,
        t: TermId,
        kids: &[TermId],
    ) -> Option<Option<crate::normalize::Range>> {
        let n = a.node(t);
        let w = n.width;
        match n.op {
            Op::Urem => {
                let (p, q, d) = (
                    self.poly_of(kids[0]),
                    self.poly_of(kids[1]),
                    self.poly_of(kids[2]),
                );
                let Some(m) = self.product(q, d, w) else {
                    return Some(None);
                };
                self.scratch.clear();
                self.emit(p, w, None);
                self.emit(m, w, Some(Bv::ones(w).limbs()));
                Some(self.finish(w))
            }
            Op::And | Op::Xor => Some(self.bitwise(a, t, kids)),
            Op::Concat if a.value(TermId(n.args[1])).is_some() && kids.len() == 1 => {
                let c = a.value(TermId(n.args[1]))?;
                let p = self.poly_of(kids[0]);
                self.scratch.clear();
                self.emit(p, w, Some(Bv::one_hot(w, c.width()).limbs()));
                let c = c.resize(w);
                if !c.is_zero() {
                    self.emit_const(c.limbs());
                }
                Some(self.finish(w))
            }
            _ => None,
        }
    }

    /// The linear combination of conjunctions of a tree of bitwise operators.
    fn bitwise(
        &mut self,
        a: &mut Arena,
        t: TermId,
        leaves: &[TermId],
    ) -> Option<crate::normalize::Range> {
        let w = a.width(t);
        if leaves.is_empty() {
            return None;
        }
        // The variable of each leaf: the term of its polynomial or of the complement.
        let mut vars: Vec<(TermId, TermId, bool)> = Vec::new();
        let mut of_leaf: Vec<(usize, bool)> = Vec::with_capacity(leaves.len());
        for &l in leaves {
            let (rep, neg) = self.rep(a, l, w)?;
            let i = vars.iter().position(|v| v.0 == rep).unwrap_or_else(|| {
                vars.push((rep, l, neg));
                vars.len() - 1
            });
            if vars.len() > MAX_VARS {
                return None;
            }
            of_leaf.push((i, neg));
        }
        let nv = vars.len();
        let size = 1usize << nv;
        // Bits past `size` in the last word are never read.
        let pattern = |i: usize| -> Table {
            let mut p = vec![0u64; size.div_ceil(64)];
            for j in (0..size).filter(|j| j >> i & 1 == 1) {
                p[j / 64] |= 1 << (j % 64);
            }
            p
        };
        let mut known = FxHashMap::default();
        for (&l, &(i, neg)) in leaves.iter().zip(&of_leaf) {
            let p = pattern(i);
            known.insert(
                l,
                if neg {
                    p.iter().map(|&q| !q).collect()
                } else {
                    p
                },
            );
        }
        let f = table(a, t, &mut known);
        self.work += (size * (nv + known.len())) as u64;
        // Moebius transform: f(T) = sum over S in T of c_S.
        let mut c: Vec<i64> = (0..size)
            .map(|j| i64::from((f[j / 64] >> (j % 64) & 1) as u8))
            .collect();
        for i in 0..nv {
            for j in 0..size {
                if j >> i & 1 == 1 {
                    c[j] -= c[j ^ (1 << i)];
                }
            }
        }
        self.scratch.clear();
        for (s, &k) in c.iter().enumerate() {
            if k == 0 {
                continue;
            }
            let k = signed(w, k);
            match s.count_ones() {
                0 => {
                    let v = k.neg();
                    self.emit_const(v.limbs());
                }
                1 => {
                    let (_, l, neg) = vars[s.trailing_zeros() as usize];
                    let p = self.poly_of(l);
                    if neg {
                        // The variable is ~l = -l - 1.
                        self.emit(p, w, Some(k.neg().limbs()));
                        self.emit_const(k.neg().limbs());
                    } else {
                        self.emit(p, w, Some(k.limbs()));
                    }
                }
                _ => {
                    let mut reps: Vec<TermId> = (0..nv)
                        .filter(|i| s >> i & 1 == 1)
                        .map(|i| vars[i].0)
                        .collect();
                    let key = |a: &Arena, t: TermId| (a.node(t).op != Op::Const, t);
                    reps.sort_by_key(|&r| key(a, r));
                    let mut conj = reps[0];
                    for &r in &reps[1..] {
                        let (p, q) = if key(a, conj) <= key(a, r) {
                            (conj, r)
                        } else {
                            (r, conj)
                        };
                        conj = a.intern(Op::And, w, [p.0, q.0, 0]);
                    }
                    self.scratch.push(&[(conj.0, 1)], k.limbs());
                }
            }
        }
        self.finish(w)
    }

    /// The variable of a leaf and whether the leaf is its complement.
    fn rep(&mut self, a: &mut Arena, l: TermId, w: u32) -> Option<(TermId, bool)> {
        if let Some(&r) = self.wide.as_ref()?.reps.get(&l) {
            return Some(r);
        }
        let p = self.poly_of(l);
        let rows = self.rows(p, w);
        let (rows, neg) = if first(w, &rows) {
            (rows, false)
        } else {
            (complement(w, &rows), true)
        };
        let r = (side(a, w, rows), neg);
        self.wide.as_mut()?.reps.insert(l, r);
        Some(r)
    }

    /// A term of width `w` whose low bits are `h`.
    fn lift(&mut self, a: &mut Arena, h: TermId, w: u32, depth: u32) -> TermId {
        let n = a.node(h);
        if n.width == w {
            return h;
        }
        if let Some(&r) = self.wide.as_ref().and_then(|m| m.lifts.get(&(h, w))) {
            return r;
        }
        self.work += 1;
        let (x, y) = (TermId(n.args[0]), TermId(n.args[1]));
        let r = match n.op {
            _ if depth > MAX_LIFT_DEPTH || self.full(a) => None,
            Op::Const => a.value(h).map(|v| a.constant(&v.resize(w))),
            Op::Extract if n.args[1] + w <= a.width(x) => Some(a.mk_extract(x, n.args[1], w)),
            Op::Not => {
                let p = self.lift(a, x, w, depth + 1);
                Some(a.intern(Op::Not, w, [p.0, 0, 0]))
            }
            Op::Add | Op::Mul | Op::And | Op::Xor => {
                let (p, q) = (self.lift(a, x, w, depth + 1), self.lift(a, y, w, depth + 1));
                Some(a.intern(n.op, w, [p.0, q.0, 0]))
            }
            Op::Ite => {
                let z = TermId(n.args[2]);
                let (p, q) = (self.lift(a, y, w, depth + 1), self.lift(a, z, w, depth + 1));
                Some(a.intern(Op::Ite, w, [x.0, p.0, q.0]))
            }
            Op::Concat => {
                let k = a.width(y);
                let p = self.lift(a, x, w - k, depth + 1);
                Some(a.intern(Op::Concat, w, [p.0, y.0, 0]))
            }
            _ => None,
        };
        let r = r.unwrap_or_else(|| {
            let z = a.small(w - n.width, 0);
            a.intern(Op::Concat, w, [z.0, h.0, 0])
        });
        if let Some(m) = self.wide.as_mut() {
            m.lifts.insert((h, w), r);
        }
        r
    }

    /// The value of `x = y` for all values, when the wide rules decide it.
    pub(crate) fn decide_wide(&mut self, a: &mut Arena, x: TermId, y: TermId) -> Option<bool> {
        if let Some(m) = self.wide.as_mut() {
            m.start = a.len();
        }
        let r = self.decide_open(a, x, y);
        if let Some(m) = self.wide.as_mut() {
            m.made += a.len() - m.start;
            m.start = a.len();
        }
        r
    }

    fn decide_open(&mut self, a: &mut Arena, x: TermId, y: TermId) -> Option<bool> {
        if let Some(rows) = self.difference(a, x, y, crate::normalize::MAX_TERMS) {
            if rows.is_empty() {
                return Some(true);
            }
            if rows.len() == 1 && rows[0].0.is_empty() {
                return Some(false);
            }
        }
        crate::cases::by_cases(self, a, x, y)
    }
}
