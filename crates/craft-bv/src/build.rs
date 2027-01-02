//! Makes terms and rewrites them on the way: each `mk_*` returns a term equal to the operator on
//! its operands.
//!
//! The rules are local and look at most a few levels deep. They are the rules of the rewriter of
//! Bitwuzla 0.9.1 at its default level 2 (`src/rewrite/rewriter.cpp`, `rewrites_bv.cpp`,
//! `rewrites_core.cpp` and `rewrites_bool.cpp`, MIT, see `LICENSE-BITWUZLA`). Each rule names its
//! source rule, and the rules of an operator run in the order of `rewriter.cpp`. A truth value is a
//! bit-vector of 1 bit, so the rules for truth values are those of the bit-vector operators at
//! width 1, and the complement of an exclusive or stands for an equality of two of them. The
//! operators that the rewriter of Bitwuzla eliminates (or, negation, difference, the signed
//! divisions and the comparisons `<=`) are written with the others, as it writes them. The one rule
//! that is not from Bitwuzla is the swap of the branches of an ite with a complemented condition
//! (`Bool.cond_not` of Lean 4, Apache-2.0, `Std/Tactic/BVDecide/Normalize`).
//!
//! The rules of the level for arithmetic (sums and products as polynomials) are in `normalize.rs`.
//! `tests/it/rules.rs` has a test for each rule.

use crate::eval::apply;
use crate::term::{Arena, Op, TermId};
use crate::value::Bv;

/// How a term is written: the operands of a binary operator with this name.
fn args2(a: &Arena, t: TermId, op: Op) -> Option<(TermId, TermId)> {
    let n = a.node(t);
    (n.op == op).then_some((TermId(n.args[0]), TermId(n.args[1])))
}

fn not_of(a: &Arena, t: TermId) -> Option<TermId> {
    let n = a.node(t);
    (n.op == Op::Not).then_some(TermId(n.args[0]))
}

/// True when `x` is the complement of `y` by its form.
fn complement(a: &Arena, x: TermId, y: TermId) -> bool {
    not_of(a, x) == Some(y) || not_of(a, y) == Some(x)
}

/// The open calls of [`Arena::deep`] that the stack of the caller holds: less than 2 MiB, the
/// stack of a thread of the standard library.
const FIRST_LEVELS: u32 = 256;
/// The open calls that one further stack holds, and its size: 16 KiB for each call.
const LEVELS: u32 = 4096;
const STACK_BYTES: usize = 64 << 20;

impl Arena {
    /// Runs a rule that goes down the operands of a term. The depth comes from the formula and has
    /// no limit, so after a number of open calls the rule goes on with the stack of a new thread.
    /// The system commits the pages that are used only.
    #[allow(
        clippy::disallowed_methods,
        reason = "one thread, joined before the return, so the result does not depend on \
                  scheduling; it is scoped to borrow the arena"
    )]
    fn deep<T: Send>(&mut self, f: impl FnOnce(&mut Self) -> T + Send) -> T {
        self.depth += 1;
        let t = if self.depth % LEVELS == FIRST_LEVELS {
            std::thread::scope(|s| {
                let run = std::thread::Builder::new()
                    .name("craft-bv".to_owned())
                    .stack_size(STACK_BYTES)
                    .spawn_scoped(s, || f(self))
                    .unwrap_or_else(|e| panic!("cannot start a thread for a deep term: {e}"));
                run.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
            })
        } else {
            f(self)
        };
        self.depth -= 1;
        t
    }

    /// The operator on operands that a rule found below its term, which is one more step down. A
    /// term that the formula shares is reached on many ways, so each result is kept and made once.
    fn again(&mut self, op: Op, x: &[TermId]) -> TermId {
        let mut key = (op, [u32::MAX; 3]);
        for (k, t) in key.1.iter_mut().zip(x) {
            *k = t.0;
        }
        if let Some(&t) = self.made.get(&key) {
            return t;
        }
        let w = self.width(x[x.len() - 1]);
        let t = self.deep(|s| s.mk(op, w, 0, x));
        self.made.insert(key, t);
        t
    }

    /// The constant `v` modulo `2^width`.
    pub fn small(&mut self, width: u32, v: u64) -> TermId {
        self.constant(&Bv::from_u64(width, v))
    }

    fn zero(&mut self, width: u32) -> TermId {
        self.small(width, 0)
    }

    /// The constant of a truth value.
    pub fn truth(&mut self, b: bool) -> TermId {
        self.small(1, u64::from(b))
    }

    /// The operands in a fixed order: a constant first, then by id.
    fn ordered(&self, x: TermId, y: TermId) -> (TermId, TermId) {
        let key = |t: TermId| (self.node(t).op != Op::Const, t);
        if key(x) <= key(y) { (x, y) } else { (y, x) }
    }

    fn folded(&mut self, op: Op, width: u32, x: TermId, y: TermId) -> Option<TermId> {
        let (p, q) = (self.value(x)?, self.value(y)?);
        Some(self.constant(&apply(op, width, 0, &[&p, &q])))
    }

    /// The operator on rewritten operands, for every operator.
    pub fn mk(&mut self, op: Op, width: u32, lo: u32, x: &[TermId]) -> TermId {
        match op {
            Op::Not => self.mk_not(x[0]),
            Op::And => self.mk_and(x[0], x[1]),
            Op::Or => self.mk_or(x[0], x[1]),
            Op::Xor => self.mk_xor(x[0], x[1]),
            Op::Neg => self.mk_neg(x[0]),
            Op::Add => self.mk_add(x[0], x[1]),
            // BV_SUB_ELIM.
            Op::Sub => {
                let n = self.mk_neg(x[1]);
                self.mk_add(x[0], n)
            }
            Op::Mul => self.mk_mul(x[0], x[1]),
            Op::Udiv => self.mk_udiv(x[0], x[1]),
            Op::Urem => self.mk_urem(x[0], x[1]),
            Op::Sdiv | Op::Srem | Op::Smod => self.mk_signed_div(op, x[0], x[1]),
            Op::Shl | Op::Lshr | Op::Ashr => self.mk_shift(op, x[0], x[1]),
            Op::Eq => self.mk_eq(x[0], x[1]),
            Op::Ult => self.mk_ult(x[0], x[1]),
            // BV_ULE_ELIM.
            Op::Ule => {
                let t = self.mk_ult(x[1], x[0]);
                self.mk_not(t)
            }
            Op::Slt => self.mk_slt(x[0], x[1]),
            // BV_SLE_ELIM.
            Op::Sle => {
                let t = self.mk_slt(x[1], x[0]);
                self.mk_not(t)
            }
            Op::Ite => self.mk_ite(x[0], x[1], x[2]),
            Op::Concat => self.mk_concat(x[0], x[1]),
            Op::Extract => self.mk_extract(x[0], lo, width),
            Op::Sext => self.mk_sext(x[0], width),
            Op::Const | Op::Var => unreachable!("a leaf has no operands"),
        }
    }

    /// Complement.
    ///
    /// The rules of Bitwuzla 0.9.1: `BV_NOT_EVAL`, `BV_NOT_BV_NOT` and `BV_NOT_BV_NEG`.
    pub fn mk_not(&mut self, x: TermId) -> TermId {
        let w = self.width(x);
        if let Some(v) = self.value(x) {
            return self.constant(&v.not());
        }
        if let Some(y) = not_of(self, x) {
            return y;
        }
        // BV_NOT_BV_NEG: ~(1 + y) = ~y - 1.
        if let Some((c, y)) = args2(self, x, Op::Add)
            && let Some(c) = self.value(c)
            && c.is_one()
        {
            let (c, y) = (self.constant(&c.neg()), self.mk_not(y));
            return self.mk_add(c, y);
        }
        self.intern(Op::Not, w, [x.0, 0, 0])
    }

    /// Negation, as `~x + 1` (`BV_NEG_ELIM`).
    pub fn mk_neg(&mut self, x: TermId) -> TermId {
        let w = self.width(x);
        let (n, one) = (self.mk_not(x), self.small(w, 1));
        self.mk_add(one, n)
    }

    /// Conjunction.
    ///
    /// The rules of Bitwuzla 0.9.1 for the bit-vector and (`BV_AND_*`) and for the truth value
    /// (`AND_BV_LT_FALSE`, `AND_BV_LT`), in the order of `rewriter.cpp`.
    pub fn mk_and(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        let (x, y) = self.ordered(x, y);
        // EVAL, IDEM1, SPECIAL_CONST and CONST.
        if let Some(t) = self.folded(Op::And, w, x, y) {
            return t;
        }
        if x == y {
            return x;
        }
        if let Some(c) = self.value(x) {
            if c.is_zero() {
                return x;
            }
            if c.is_ones() {
                return y;
            }
            if let Some((d, z)) = args2(self, y, Op::And)
                && let Some(d) = self.value(d)
            {
                let c = self.constant(&c.and(&d));
                return self.mk_and(c, z);
            }
        }
        if let Some(t) = self.and_of_and(x, y) {
            return t;
        }
        if let Some(t) = self.and_of_concat(x, y) {
            return t;
        }
        if let Some(t) = self.and_of_xor(x, y) {
            return t;
        }
        if w == 1
            && let Some(t) = self.and_of_orders(x, y)
        {
            return t;
        }
        self.intern(Op::And, w, [x.0, y.0, 0])
    }

    /// `BV_AND_IDEM2`, `IDEM3`, `CONTRA1`, `CONTRA2` and `CONTRA3`: the and of terms that are ands,
    /// and of a term and its complement.
    fn and_of_and(&mut self, x: TermId, y: TermId) -> Option<TermId> {
        let w = self.width(x);
        let pairs = [(x, y), (y, x)];
        // IDEM2: (a & b) & (a & c) = (a & b) & c.
        for (p, q) in pairs {
            if let (Some((p0, p1)), Some((q0, q1))) =
                (args2(self, p, Op::And), args2(self, q, Op::And))
            {
                if p0 == q0 || p1 == q0 {
                    return Some(self.again(Op::And, &[p, q1]));
                }
                if p0 == q1 || p1 == q1 {
                    return Some(self.again(Op::And, &[p, q0]));
                }
            }
        }
        // IDEM3: a & (a & b) = a & b.
        for (p, q) in pairs {
            if let Some((q0, q1)) = args2(self, q, Op::And)
                && (q0 == p || q1 == p)
            {
                return Some(q);
            }
        }
        // CONTRA1: a & ~a.
        if complement(self, x, y) {
            return Some(self.zero(w));
        }
        // CONTRA2: (a & b) & (~a & c).
        if let (Some((x0, x1)), Some((y0, y1))) = (args2(self, x, Op::And), args2(self, y, Op::And))
            && [(x0, y0), (x0, y1), (x1, y0), (x1, y1)]
                .into_iter()
                .any(|(u, v)| complement(self, u, v))
        {
            return Some(self.zero(w));
        }
        // CONTRA3: a & (~a & b).
        for (p, q) in pairs {
            if let Some((q0, q1)) = args2(self, q, Op::And)
                && (complement(self, q0, p) || complement(self, q1, p))
            {
                return Some(self.zero(w));
            }
        }
        self.and_of_not_and(x, y)
    }

    /// `BV_AND_RESOL1`, `SUBSUM1`, `SUBSUM2`, `NOT_AND1` and `NOT_AND2`: the and of terms that are
    /// complements of ands, and ors.
    fn and_of_not_and(&mut self, x: TermId, y: TermId) -> Option<TermId> {
        let pairs = [(x, y), (y, x)];
        // The operands of the or that a term is, as complements of the operands of its and.
        let or_of = |s: &Self, t: TermId| {
            not_of(s, t)
                .and_then(|n| args2(s, n, Op::And))
                .map(|(u, v)| {
                    // `a` is an operand of the or when it is the complement of `u` or of `v`.
                    move |s: &Self, a: TermId| complement(s, a, u) || complement(s, a, v)
                })
        };
        // RESOL1: ~(a & b) & ~(a & ~b) = ~a.
        if let (Some(m), Some(n)) = (not_of(self, x), not_of(self, y))
            && let (Some((m0, m1)), Some((n0, n1))) =
                (args2(self, m, Op::And), args2(self, n, Op::And))
        {
            for (u, v, r, t) in [
                (m0, m1, n0, n1),
                (m0, m1, n1, n0),
                (m1, m0, n0, n1),
                (m1, m0, n1, n0),
            ] {
                if u == r && complement(self, v, t) {
                    return Some(self.mk_not(u));
                }
            }
        }
        // SUBSUM1: (a & b) & (a | c) = a & b.
        for (p, q) in pairs {
            if let Some((p0, p1)) = args2(self, p, Op::And)
                && let Some(is_operand) = or_of(self, q)
                && (is_operand(self, p0) || is_operand(self, p1))
            {
                return Some(p);
            }
        }
        // SUBSUM2: a & (a | b) = a.
        for (p, q) in pairs {
            if let Some(is_operand) = or_of(self, q)
                && is_operand(self, p)
            {
                return Some(p);
            }
        }
        // NOT_AND1: (a & b) & ~(a & c) = (a & b) & ~c.
        for (p, q) in pairs {
            if let Some((p0, p1)) = args2(self, p, Op::And)
                && let Some(n) = not_of(self, q)
                && let Some((n0, n1)) = args2(self, n, Op::And)
            {
                if p0 == n0 || p1 == n0 {
                    let r = self.mk_not(n1);
                    return Some(self.again(Op::And, &[p, r]));
                }
                if p0 == n1 || p1 == n1 {
                    let r = self.mk_not(n0);
                    return Some(self.again(Op::And, &[p, r]));
                }
            }
        }
        // NOT_AND2: a & ~(a & b) = a & ~b.
        for (p, q) in pairs {
            if let Some(n) = not_of(self, q)
                && let Some((n0, n1)) = args2(self, n, Op::And)
            {
                if p == n0 {
                    let r = self.mk_not(n1);
                    return Some(self.again(Op::And, &[p, r]));
                }
                if p == n1 {
                    let r = self.mk_not(n0);
                    return Some(self.again(Op::And, &[p, r]));
                }
            }
        }
        None
    }

    /// `BV_AND_CONCAT`: the and of two concatenations with a value at the ends.
    fn and_of_concat(&mut self, x: TermId, y: TermId) -> Option<TermId> {
        for (p, q) in [(x, y), (y, x)] {
            // Concatenations with a value on top of the first and at the bottom of the second.
            if let (Some((ph, pl)), Some((qh, ql))) =
                (args2(self, p, Op::Concat), args2(self, q, Op::Concat))
                && self.width(ph) == self.width(qh)
                && let (Some(vh), Some(vl)) = (self.value(ph), self.value(ql))
            {
                if vh.is_zero() && vl.is_zero() {
                    return Some(self.zero(self.width(p)));
                }
                if vh.is_zero() && vl.is_ones() {
                    return Some(p);
                }
                if vh.is_ones() && vl.is_ones() {
                    return Some(self.mk_concat(qh, pl));
                }
            }
            // The same, complemented.
            if let (Some(m), Some(n)) = (not_of(self, p), not_of(self, q))
                && let (Some((ph, pl)), Some((qh, ql))) =
                    (args2(self, m, Op::Concat), args2(self, n, Op::Concat))
                && self.width(ph) == self.width(qh)
                && let (Some(vh), Some(vl)) = (self.value(ph), self.value(ql))
            {
                let r = if vh.is_ones() {
                    if vl.is_ones() {
                        return Some(self.zero(self.width(p)));
                    }
                    vl.is_zero().then_some(m)
                } else if vh.is_zero() && vl.is_zero() {
                    Some(self.mk_concat(qh, pl))
                } else {
                    None
                };
                if let Some(r) = r {
                    return Some(if r == m { p } else { self.mk_not(r) });
                }
            }
        }
        None
    }

    /// `BV_AND_XOR` and `BV_AND_XNOR`: `a & (a ^ b) = a & ~b`, `~a & (a ^ b) = ~a & b`, and the
    /// same with the complement of the exclusive or.
    fn and_of_xor(&mut self, x: TermId, y: TermId) -> Option<TermId> {
        for (inv, (p, q)) in [false, true]
            .into_iter()
            .flat_map(|inv| [(inv, (x, y)), (inv, (y, x))])
        {
            // `p` is the other operand, `q` the exclusive or with a complement when `inv`.
            let Some(x) = (if inv { not_of(self, q) } else { Some(q) }) else {
                continue;
            };
            let Some((x0, x1)) = args2(self, x, Op::Xor) else {
                continue;
            };
            for (u, v) in [(x0, x1), (x1, x0)] {
                if p == u {
                    // a & (a ^ b) = a & ~b; a & ~(a ^ b) = a & b.
                    let r = if inv { v } else { self.mk_not(v) };
                    return Some(self.again(Op::And, &[p, r]));
                }
                if complement(self, p, u) {
                    let r = if inv { self.mk_not(v) } else { v };
                    return Some(self.again(Op::And, &[p, r]));
                }
            }
        }
        None
    }

    /// `AND_BV_LT_FALSE` and `AND_BV_LT` on truth values: `a < b` and `b < a` is false, and
    /// neither is `a = b`.
    fn and_of_orders(&mut self, x: TermId, y: TermId) -> Option<TermId> {
        for o in [Op::Ult, Op::Slt] {
            if let (Some((a, b)), Some((c, d))) = (args2(self, x, o), args2(self, y, o))
                && a == d
                && b == c
            {
                return Some(self.zero(1));
            }
            if let (Some(m), Some(n)) = (not_of(self, x), not_of(self, y))
                && let (Some((a, b)), Some((c, d))) = (args2(self, m, o), args2(self, n, o))
                && a == d
                && b == c
            {
                return Some(self.again(Op::Eq, &[a, b]));
            }
        }
        None
    }

    /// Disjunction, as `~(~x & ~y)` (`BV_OR_ELIM`).
    pub fn mk_or(&mut self, x: TermId, y: TermId) -> TermId {
        let (x, y) = (self.mk_not(x), self.mk_not(y));
        let t = self.mk_and(x, y);
        self.mk_not(t)
    }

    /// Exclusive or.
    ///
    /// The rules of Bitwuzla 0.9.1 in its order: `BV_XOR_EVAL`, `SAME`, `SPECIAL_CONST` and `NOT`.
    pub fn mk_xor(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        let (x, y) = self.ordered(x, y);
        if let Some(t) = self.folded(Op::Xor, w, x, y) {
            return t;
        }
        if x == y {
            return self.zero(w);
        }
        if let Some(c) = self.value(x) {
            if c.is_zero() {
                return y;
            }
            if c.is_ones() {
                return self.mk_not(y);
            }
        }
        // `BV_XOR_NOT`: the complements move to the outside.
        match (not_of(self, x), not_of(self, y)) {
            (Some(p), Some(q)) => return self.mk_xor(p, q),
            (Some(p), None) => {
                let t = self.mk_xor(p, y);
                return self.mk_not(t);
            }
            (None, Some(q)) => {
                let t = self.mk_xor(x, q);
                return self.mk_not(t);
            }
            (None, None) => {}
        }
        self.intern(Op::Xor, w, [x.0, y.0, 0])
    }

    /// The operator on the branches of an ite that has a 0 in one of them, and a term:
    /// `(op a (ite c 0 e)) = (ite c a (op a e))` (`BV_ADD_ITE2`, `BV_MUL_ITE`).
    fn op_of_zero_ite(&mut self, o: Op, x: TermId, y: TermId) -> Option<TermId> {
        for (p, q) in [(x, y), (y, x)] {
            if let Some((c, t, e)) = self.ite_of(p)
                && [t, e]
                    .iter()
                    .any(|&b| self.value(b).is_some_and(|v| v.is_zero()))
            {
                let (u, v) = (self.again(o, &[t, q]), self.again(o, &[e, q]));
                return Some(self.mk_ite(c, u, v));
            }
        }
        None
    }

    /// The `r` of a term `1 + r`, which is the negation of the complement of `r` (`is_bv_neg`).
    fn neg_operand(&self, t: TermId) -> Option<TermId> {
        let (c, r) = args2(self, t, Op::Add)?;
        self.value(c).is_some_and(|v| v.is_one()).then_some(r)
    }

    /// The term that `t` is the negation of, when `t` is `1 + r`.
    fn negated(&mut self, t: TermId) -> Option<TermId> {
        let r = self.neg_operand(t)?;
        Some(self.mk_not(r))
    }

    /// Sum.
    ///
    /// The rules of Bitwuzla 0.9.1 in its order: `BV_ADD_EVAL`, `SPECIAL_CONST`, `CONST`, `BV1`,
    /// `SAME`, `NOT`, `NEG`, `UREM`, `ITE1`, `ITE2` and `NEG_MUL`.
    pub fn mk_add(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        let (x, y) = self.ordered(x, y);
        if let Some(t) = self.folded(Op::Add, w, x, y) {
            return t;
        }
        if let Some(c) = self.value(x) {
            if c.is_zero() {
                return y;
            }
            if let Some((d, z)) = args2(self, y, Op::Add)
                && let Some(d) = self.value(d)
            {
                let c = self.constant(&c.add(&d));
                return self.mk_add(c, z);
            }
        }
        if w == 1 {
            return self.mk_xor(x, y);
        }
        if x == y {
            // BV_ADD_SAME: twice a term is a shift by one.
            let low = self.mk_extract(x, 0, w - 1);
            let z = self.zero(1);
            return self.mk_concat(low, z);
        }
        // BV_ADD_NOT: a + ~a.
        if complement(self, x, y) {
            return self.constant(&Bv::ones(w));
        }
        // BV_ADD_NEG: a + -a.
        for (p, q) in [(x, y), (y, x)] {
            if self.neg_operand(q).is_some_and(|r| complement(self, p, r)) {
                return self.zero(w);
            }
        }
        // BV_ADD_UREM: a + -((a / b) * b) = a % b.
        for (p, q) in [(x, y), (y, x)] {
            if let Some(m) = self.neg_operand(q).and_then(|r| not_of(self, r))
                && let Some((m0, m1)) = args2(self, m, Op::Mul)
            {
                for (u, b) in [(m0, m1), (m1, m0)] {
                    if let Some((n, d)) = args2(self, u, Op::Udiv)
                        && n == p
                        && d == b
                    {
                        return self.mk_urem(p, b);
                    }
                }
            }
        }
        if let Some(t) = self.lift_ite(x, y, Op::Add) {
            return t;
        }
        if let Some(t) = self.op_of_zero_ite(Op::Add, x, y) {
            return t;
        }
        // BV_ADD_NEG_MUL: -(a + a * b) = a * ~b.
        if self.value(x).is_some_and(|v| v.is_one())
            && let Some(n) = not_of(self, y)
            && let Some((a0, a1)) = args2(self, n, Op::Add)
        {
            for (u, m) in [(a0, a1), (a1, a0)] {
                if let Some((m0, m1)) = args2(self, m, Op::Mul) {
                    for (v, r) in [(m0, m1), (m1, m0)] {
                        if v == u {
                            let r = self.mk_not(r);
                            return self.again(Op::Mul, &[u, r]);
                        }
                    }
                }
            }
        }
        self.intern(Op::Add, w, [x.0, y.0, 0])
    }

    /// Product.
    ///
    /// The rules of Bitwuzla 0.9.1 in its order: `BV_MUL_EVAL`, `ZERO`, `ONE`, `ONES`, `POW2`,
    /// `CONST`, `BV1`, `CONST_ADD`, `CONST_SHL`, `NEG` and `ITE`.
    pub fn mk_mul(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        let (x, y) = self.ordered(x, y);
        if let Some(t) = self.folded(Op::Mul, w, x, y) {
            return t;
        }
        if let Some(c) = self.value(x) {
            if c.is_zero() {
                return x;
            }
            if c.is_one() {
                return y;
            }
            if c.is_ones() {
                return self.mk_neg(y);
            }
            // A power of two is a shift, and minus one is a shift of the negation.
            if let Some(k) = c.log2() {
                let (l, z) = (self.mk_extract(y, 0, w - k), self.zero(k));
                return self.mk_concat(l, z);
            }
            if let Some(k) = c.neg().log2() {
                let n = self.mk_neg(y);
                let (l, z) = (self.mk_extract(n, 0, w - k), self.zero(k));
                return self.mk_concat(l, z);
            }
            if let Some((d, z)) = args2(self, y, Op::Mul)
                && let Some(d) = self.value(d)
            {
                let c = self.constant(&c.mul(&d));
                return self.mk_mul(c, z);
            }
        }
        if w == 1 {
            return self.mk_and(x, y);
        }
        if let Some(c) = self.value(x) {
            // BV_MUL_CONST_ADD: c * (a + d) = c * a + c * d.
            if let Some((a0, a1)) = args2(self, y, Op::Add)
                && (self.value(a0).is_some() || self.value(a1).is_some())
            {
                let (u, v) = (self.again(Op::Mul, &[x, a0]), self.again(Op::Mul, &[x, a1]));
                return self.mk_add(u, v);
            }
            // BV_MUL_CONST_SHL: c * (d << a) = (c * d) << a.
            if let Some((d, a)) = args2(self, y, Op::Shl)
                && let Some(d) = self.value(d)
            {
                let k = self.constant(&c.mul(&d));
                return self.mk_shift(Op::Shl, k, a);
            }
        }
        // BV_MUL_NEG: (-a) * b = -(a * b), and (-a) * (-b) = a * b.
        let (nx, ny) = (self.negated(x), self.negated(y));
        match (nx, ny) {
            (Some(a), Some(b)) => return self.again(Op::Mul, &[a, b]),
            (Some(a), None) => {
                let m = self.again(Op::Mul, &[a, y]);
                return self.mk_neg(m);
            }
            (None, Some(b)) => {
                let m = self.again(Op::Mul, &[x, b]);
                return self.mk_neg(m);
            }
            (None, None) => {}
        }
        if let Some(t) = self.op_of_zero_ite(Op::Mul, x, y) {
            return t;
        }
        self.intern(Op::Mul, w, [x.0, y.0, 0])
    }

    /// Unsigned quotient.
    ///
    /// The rules of Bitwuzla 0.9.1 in its order: `BV_UDIV_EVAL`, `SPECIAL_CONST`, `BV1`, `SAME`,
    /// `POW2` (by the shift of `SPECIAL_CONST`) and `ITE`.
    pub fn mk_udiv(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        if let Some(t) = self.folded(Op::Udiv, w, x, y) {
            return t;
        }
        if self.value(x).is_some_and(|c| c.is_zero()) {
            // 0 / a is all ones for a = 0, and 0 otherwise.
            let (z, o) = (self.zero(w), self.constant(&Bv::ones(w)));
            let e = self.again(Op::Eq, &[y, z]);
            return self.mk_ite(e, o, z);
        }
        if let Some(d) = self.value(y) {
            if d.is_zero() {
                return self.constant(&Bv::ones(w));
            }
            if let Some(k) = d.log2() {
                return self.shift_right_by(x, k);
            }
        }
        // `BV_UDIV_BV1`.
        if w == 1 {
            let n = self.mk_not(x);
            let t = self.mk_and(n, y);
            return self.mk_not(t);
        }
        // `BV_UDIV_SAME`: a / a is 1, and all ones for a = 0.
        if x == y {
            let (z, o, one) = (self.zero(w), self.constant(&Bv::ones(w)), self.small(w, 1));
            let e = self.again(Op::Eq, &[x, z]);
            return self.mk_ite(e, o, one);
        }
        if let Some(t) = self.lift_ite(x, y, Op::Udiv) {
            return t;
        }
        self.intern(Op::Udiv, w, [x.0, y.0, 0])
    }

    /// Unsigned remainder.
    ///
    /// The rules of Bitwuzla 0.9.1 in its order: `BV_UREM_EVAL`, `SPECIAL_CONST`, `BV1` and
    /// `SAME`.
    pub fn mk_urem(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        if let Some(t) = self.folded(Op::Urem, w, x, y) {
            return t;
        }
        if self.value(x).is_some_and(|c| c.is_zero()) {
            return x;
        }
        if let Some(d) = self.value(y) {
            if d.is_zero() {
                return x;
            }
            if let Some(k) = d.log2() {
                if k == 0 {
                    return self.zero(w);
                }
                let (z, l) = (self.zero(w - k), self.mk_extract(x, 0, k));
                return self.mk_concat(z, l);
            }
        }
        // `BV_UREM_BV1`.
        if w == 1 {
            let n = self.mk_not(y);
            return self.mk_and(x, n);
        }
        if x == y {
            return self.zero(w);
        }
        self.intern(Op::Urem, w, [x.0, y.0, 0])
    }

    /// The absolute value of a term, from its sign bit.
    fn absolute(&mut self, x: TermId, sign: TermId) -> TermId {
        let n = self.mk_neg(x);
        self.mk_ite(sign, n, x)
    }

    /// The signed divisions by the unsigned ones on absolute values (`BV_SDIV_ELIM`,
    /// `BV_SREM_ELIM` and `BV_SMOD_ELIM` of Bitwuzla 0.9.1).
    fn mk_signed_div(&mut self, op: Op, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        // The quotient and the remainder of truth values are the unsigned ones.
        if w == 1 && op != Op::Smod {
            return if op == Op::Sdiv {
                self.mk_udiv(x, y)
            } else {
                self.mk_urem(x, y)
            };
        }
        let (sx, sy) = (self.mk_extract(x, w - 1, 1), self.mk_extract(y, w - 1, 1));
        let (ax, ay) = (self.absolute(x, sx), self.absolute(y, sy));
        if op == Op::Sdiv {
            let q = self.mk_udiv(ax, ay);
            let (nq, s) = (self.mk_neg(q), self.mk_xor(sx, sy));
            return self.mk_ite(s, nq, q);
        }
        let u = self.mk_urem(ax, ay);
        let nu = self.mk_neg(u);
        if op == Op::Srem {
            return self.mk_ite(sx, nu, u);
        }
        // The remainder is `u` for 0 or equal signs, `-u + y` for a negative dividend and a
        // positive divisor, `u + y` for the other signs, and `-u` for two negative terms.
        let z = self.zero(w);
        let (nsx, nsy) = (self.mk_not(sx), self.mk_not(sy));
        let (both_pos, neg_pos, pos_neg) = (
            self.mk_and(nsx, nsy),
            self.mk_and(sx, nsy),
            self.mk_and(nsx, sy),
        );
        let e = self.mk_eq(u, z);
        let keep = self.mk_or(e, both_pos);
        let (a, b) = (self.mk_add(nu, y), self.mk_add(u, y));
        let inner = self.mk_ite(pos_neg, b, nu);
        let outer = self.mk_ite(neg_pos, a, inner);
        self.mk_ite(keep, u, outer)
    }

    /// Logical shift right by a number below the width.
    fn shift_right_by(&mut self, x: TermId, k: u32) -> TermId {
        let w = self.width(x);
        if k == 0 {
            return x;
        }
        let (z, h) = (self.zero(k), self.mk_extract(x, k, w - k));
        self.mk_concat(z, h)
    }

    /// The three shifts.
    ///
    /// The rules of Bitwuzla 0.9.1: `BV_SHL_*`, `BV_SHR_*` (`EVAL`, `SPECIAL_CONST`, `CONST`,
    /// `SAME` and `NOT`) and `BV_ASHR_*` (`EVAL` and `SPECIAL_CONST`).
    fn mk_shift(&mut self, op: Op, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        if let Some(t) = self.folded(op, w, x, y) {
            return t;
        }
        if let Some(c) = self.value(x)
            && c.is_zero()
        {
            return x;
        }
        if let Some(c) = self.value(y) {
            let far = !c.ult(&Bv::from_u64(w.max(64), u64::from(w)).resize(w))
                && (w >= 32 || c.limbs()[0] >= u64::from(w));
            let k = if far { w } else { c.limbs()[0] as u32 };
            return match op {
                _ if k == 0 => x,
                // No rule of Bitwuzla 0.9.1 (`BV_ASHR_CONST` is disabled) rewrites an arithmetic shift
                // by a value, other than by 0.
                Op::Ashr => return self.intern(op, w, [x.0, y.0, 0]),
                _ if k >= w => self.zero(w),
                Op::Lshr => self.shift_right_by(x, k),
                _ => {
                    let (l, z) = (self.mk_extract(x, 0, w - k), self.zero(k));
                    self.mk_concat(l, z)
                }
            };
        }
        if op == Op::Lshr {
            // BV_SHR_SAME: a >> a is 0.
            if x == y {
                return self.zero(w);
            }
            // BV_SHR_NOT: ~a >> a is ones >> a, and a >> ~a the same.
            if complement(self, x, y) {
                let o = self.constant(&Bv::ones(w));
                return self.mk_shift(op, o, y);
            }
        }
        self.intern(op, w, [x.0, y.0, 0])
    }

    /// Equality.
    ///
    /// The rules of Bitwuzla 0.9.1 in its order (`EQUAL_*`), except `EQUAL_BV_CONCAT`, which it
    /// disables. A truth value is a bit-vector of 1 bit, so an equality of two of them is the
    /// complement of their exclusive or, after the rules.
    pub fn mk_eq(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        let (x, y) = self.ordered(x, y);
        // EQUAL_EVAL, and EQUAL_SPECIAL_CONST on a truth value.
        if let Some(t) = self.folded(Op::Eq, 1, x, y) {
            return t;
        }
        if w == 1
            && let Some(c) = self.value(x)
        {
            return if c.is_one() { y } else { self.mk_not(y) };
        }
        if let Some(c) = self.value(x)
            && let Some(t) = self.eq_value(&c, x, y)
        {
            return t;
        }
        // EQUAL_TRUE.
        if x == y {
            return self.truth(true);
        }
        if let Some(t) = self.eq_ites(x, y) {
            return t;
        }
        // EQUAL_FALSE.
        if self.always_disequal(x, y) {
            return self.truth(false);
        }
        // EQUAL_INV.
        if let (Some(p), Some(q)) = (not_of(self, x), not_of(self, y)) {
            return self.again(Op::Eq, &[p, q]);
        }
        if let Some(t) = self.eq_arith(x, y) {
            return t;
        }
        if let Some(t) = self.eq_ite_branch(x, y) {
            return t;
        }
        // EQUAL_BV_UDIV1: 0 = ~0 / t is false.
        for (p, q) in [(x, y), (y, x)] {
            if self.value(p).is_some_and(|c| c.is_zero())
                && let Some((n, _)) = args2(self, q, Op::Udiv)
                && self.value(n).is_some_and(|c| c.is_ones())
            {
                return self.truth(false);
            }
        }
        if w == 1 {
            let t = self.mk_xor(x, y);
            return self.mk_not(t);
        }
        self.intern(Op::Eq, 1, [x.0, y.0, 0])
    }

    /// True when the two terms differ in every assignment by their form: a term and its
    /// complement, a sum with a value and the term, or two sums of a term with different values
    /// (`rewrite::utils::is_always_disequal`).
    fn always_disequal(&self, a: TermId, b: TermId) -> bool {
        for (p, q) in [(a, b), (b, a)] {
            if not_of(self, p) == Some(q) {
                return true;
            }
            let (p0, inv_p) = self.uninverted(p);
            let Some((p00, p01)) = args2(self, p0, Op::Add) else {
                continue;
            };
            let nonzero = |s: &Self, t: TermId| s.value(t).is_some_and(|c| !c.is_zero());
            let other = if nonzero(self, p00) {
                Some(p01)
            } else if nonzero(self, p01) {
                Some(p00)
            } else {
                None
            };
            if let Some(o) = other
                && (if inv_p {
                    complement(self, o, q)
                } else {
                    o == q
                })
            {
                return true;
            }
            let (q0, inv_q) = self.uninverted(q);
            if let Some((q00, q01)) = args2(self, q0, Op::Add)
                && inv_p == inv_q
            {
                let split = |s: &Self, u: TermId, v: TermId| {
                    if s.value(u).is_some() {
                        Some((u, v))
                    } else {
                        s.value(v).is_some().then_some((v, u))
                    }
                };
                if let (Some((c0, n0)), Some((c1, n1))) =
                    (split(self, p00, p01), split(self, q00, q01))
                    && n0 == n1
                    && c0 != c1
                {
                    return true;
                }
            }
        }
        false
    }

    /// `EQUAL_SPECIAL_CONST`, `EQUAL_CONST` and the value rules: a value `x` and a term `y`.
    fn eq_value(&mut self, c: &Bv, x: TermId, y: TermId) -> Option<TermId> {
        let w = self.width(x);
        let ny = self.node(y);
        let not_and = not_of(self, y).and_then(|n| args2(self, n, Op::And));
        if c.is_zero() {
            if ny.op == Op::Xor {
                return Some(self.again(Op::Eq, &[TermId(ny.args[0]), TermId(ny.args[1])]));
            }
            if not_and.is_some() {
                return Some(self.eq_push_ones(not_of(self, y)?));
            }
        } else if c.is_ones() {
            if ny.op == Op::And {
                return Some(self.eq_push_ones(y));
            }
            // A complemented exclusive or.
            if let Some((p, q)) = not_of(self, y).and_then(|n| args2(self, n, Op::Xor)) {
                return Some(self.again(Op::Eq, &[p, q]));
            }
        } else {
            // EQUAL_CONST: the runs of equal bits of the value.
            if ny.op == Op::And {
                let (p, q) = (TermId(ny.args[0]), TermId(ny.args[1]));
                return Some(self.eq_runs(c, w, p, q, true));
            }
            if let Some((u, v)) = not_and {
                let (p, q) = (self.mk_not(u), self.mk_not(v));
                return Some(self.eq_runs(c, w, p, q, false));
            }
        }
        // EQUAL_CONST_BV_ADD.
        if let Some((d, z)) = args2(self, y, Op::Add)
            && let Some(d) = self.value(d)
        {
            let r = self.constant(&c.sub(&d));
            return Some(self.again(Op::Eq, &[r, z]));
        }
        // EQUAL_CONST_BV_MUL: an odd factor has an inverse.
        if let Some((d, z)) = args2(self, y, Op::Mul)
            && let Some(d) = self.value(d)
            && d.bit(0)
        {
            let r = self.constant(&c.mul(&crate::normalize::inverse(&d)));
            return Some(self.again(Op::Eq, &[r, z]));
        }
        // EQUAL_CONST_BV_NOT.
        if let Some(q) = not_of(self, y) {
            let r = self.constant(&c.not());
            return Some(self.again(Op::Eq, &[r, q]));
        }
        None
    }

    /// `EQUAL_SPECIAL_CONST` with an and: each leaf of the and tree is all ones.
    fn eq_push_ones(&mut self, root: TermId) -> TermId {
        let ones = self.constant(&Bv::ones(self.width(root)));
        let mut seen = rustc_hash::FxHashSet::default();
        let (mut stack, mut eqs) = (vec![root], Vec::new());
        while let Some(t) = stack.pop() {
            if !seen.insert(t) {
                continue;
            }
            if let Some((p, q)) = args2(self, t, Op::And) {
                stack.extend([p, q]);
            } else {
                eqs.push(self.again(Op::Eq, &[t, ones]));
            }
        }
        let mut it = eqs.into_iter();
        let first = it
            .next()
            .unwrap_or_else(|| unreachable!("an and has two leaves"));
        it.fold(first, |acc, e| self.mk_and(acc, e))
    }

    /// `EQUAL_CONST`: a value against an and (`is_and`) or an or of `p` and `q`, one run of equal
    /// bits of the value at a time, from the top.
    fn eq_runs(&mut self, c: &Bv, w: u32, p: TermId, q: TermId, is_and: bool) -> TermId {
        let (mut rest, mut i, mut parts) = (c.clone(), 0, Vec::new());
        while i < w {
            let vw = rest.width();
            let bit = rest.bit(vw - 1);
            let cnt = if bit {
                rest.not().leading_zeros()
            } else {
                rest.leading_zeros()
            };
            let (hi, lo) = (w - 1 - i, w - i - cnt);
            let (ep, eq) = (
                self.mk_extract(p, lo, hi - lo + 1),
                self.mk_extract(q, lo, hi - lo + 1),
            );
            let (zero, ones) = (self.zero(cnt), self.constant(&Bv::ones(cnt)));
            // A run of ones of an and, or of zeros of an or, is a run in each operand.
            if bit == is_and {
                let k = if bit { ones } else { zero };
                parts.extend([ep, eq].map(|t| self.again(Op::Eq, &[k, t])));
            } else {
                let o = if is_and { Op::And } else { Op::Or };
                let t = self.again(o, &[ep, eq]);
                let k = if bit { ones } else { zero };
                parts.push(self.again(Op::Eq, &[k, t]));
            }
            i += cnt;
            if vw > cnt {
                rest = rest.extract(0, vw - cnt);
            }
        }
        let mut it = parts.into_iter();
        let first = it
            .next()
            .unwrap_or_else(|| unreachable!("a value has a run"));
        it.fold(first, |acc, e| self.mk_and(acc, e))
    }

    /// `EQUAL_ITE`: two ites with one condition and a common branch.
    fn eq_ites(&mut self, x: TermId, y: TermId) -> Option<TermId> {
        let (p, inv_p) = self.uninverted(x);
        let (q, inv_q) = self.uninverted(y);
        let (np, nq) = (self.node(p), self.node(q));
        if np.op == Op::Ite
            && nq.op == Op::Ite
            && np.args[0] == nq.args[0]
            && (np.args[1] == nq.args[1] || np.args[2] == nq.args[2])
        {
            let flip = |s: &mut Self, t: u32, inv: bool| {
                let t = TermId(t);
                if inv { s.mk_not(t) } else { t }
            };
            let (t0, t1) = (flip(self, np.args[1], inv_p), flip(self, nq.args[1], inv_q));
            let (e0, e1) = (flip(self, np.args[2], inv_p), flip(self, nq.args[2], inv_q));
            let (t, e) = (self.again(Op::Eq, &[t0, t1]), self.again(Op::Eq, &[e0, e1]));
            return Some(self.mk_ite(TermId(np.args[0]), t, e));
        }
        None
    }

    /// `EQUAL_BV_ADD`, `EQUAL_BV_ADD_ADD`, `EQUAL_BV_SUB` and `EQUAL_BV_MUL_UDIV_ZERO`.
    fn eq_arith(&mut self, x: TermId, y: TermId) -> Option<TermId> {
        let w = self.width(x);
        // a + b = a is b = 0.
        for (p, q) in [(x, y), (y, x)] {
            if let Some((a, b)) = args2(self, p, Op::Add)
                && (a == q || b == q)
            {
                let z = self.zero(w);
                return Some(self.again(Op::Eq, &[if a == q { b } else { a }, z]));
            }
        }
        // a + b = a + c is b = c.
        if let (Some((a, b)), Some((c, d))) = (args2(self, x, Op::Add), args2(self, y, Op::Add)) {
            for (s, t, u, v) in [(a, c, b, d), (a, d, b, c), (b, c, a, d), (b, d, a, c)] {
                if s == t {
                    return Some(self.again(Op::Eq, &[u, v]));
                }
            }
        }
        // a - b = c is a = b + c, where a difference is a sum with 1 + ~b.
        for (p, q) in [(x, y), (y, x)] {
            if let Some((a, b)) = args2(self, p, Op::Add) {
                for (u, n) in [(b, a), (a, b)] {
                    if let Some((o, r)) = args2(self, n, Op::Add)
                        && self.value(o).is_some_and(|c| c.is_one())
                    {
                        let r = self.mk_not(r);
                        let s = self.mk_add(r, q);
                        return Some(self.again(Op::Eq, &[u, s]));
                    }
                }
            }
        }
        // (a / b) * b = 0 is b = 0 or a < b.
        for (p, q) in [(x, y), (y, x)] {
            if self.value(q).is_some_and(|c| c.is_zero())
                && let Some((m0, m1)) = args2(self, p, Op::Mul)
            {
                for (u, t) in [(m0, m1), (m1, m0)] {
                    if let Some((a, b)) = args2(self, u, Op::Udiv)
                        && b == t
                    {
                        let (e, l) = (self.again(Op::Eq, &[t, q]), self.again(Op::Ult, &[a, t]));
                        return Some(self.mk_or(e, l));
                    }
                }
            }
        }
        None
    }

    /// `EQUAL_ITE_SAME` and `EQUAL_ITE_INVERTED`: a term and an ite with the term as a branch.
    fn eq_ite_branch(&mut self, x: TermId, y: TermId) -> Option<TermId> {
        for (p, q) in [(x, y), (y, x)] {
            // `p` is the ite, `q` the other side.
            if let Some((c, t, e)) = self.ite_of(p) {
                if t == q {
                    let r = self.again(Op::Eq, &[q, e]);
                    return Some(self.mk_or(c, r));
                }
                if e == q {
                    let (r, n) = (self.again(Op::Eq, &[q, t]), self.mk_not(c));
                    return Some(self.mk_or(n, r));
                }
            }
            if let Some(n) = not_of(self, p)
                && let Some((c, t, e)) = self.ite_of(n)
            {
                if t == q {
                    let (r, k) = (self.mk_not(e), self.mk_not(c));
                    let r = self.again(Op::Eq, &[q, r]);
                    return Some(self.mk_and(k, r));
                }
                if e == q {
                    let r = self.mk_not(t);
                    let r = self.again(Op::Eq, &[q, r]);
                    return Some(self.mk_and(c, r));
                }
            }
        }
        None
    }

    /// The condition and the branches of an ite.
    fn ite_of(&self, t: TermId) -> Option<(TermId, TermId, TermId)> {
        let n = self.node(t);
        (n.op == Op::Ite).then_some((TermId(n.args[0]), TermId(n.args[1]), TermId(n.args[2])))
    }

    /// Unsigned less than.
    pub fn mk_ult(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        if let Some(t) = self.folded(Op::Ult, 1, x, y) {
            return t;
        }
        if x == y {
            return self.truth(false);
        }
        if w == 1 {
            let n = self.mk_not(x);
            return self.mk_and(n, y);
        }
        // urem(a, b) < b exactly when b != 0: the lemmas UREM_REF1 and UREM_REF3 of the
        // abstraction of Bitwuzla (`abstraction_lemmas.h`), `umod_lt` of Lean.
        if args2(self, x, Op::Urem).is_some_and(|(_, b)| b == y) {
            let z = self.zero(w);
            let e = self.again(Op::Eq, &[y, z]);
            return self.mk_not(e);
        }
        if let Some(c) = self.value(x) {
            if c.is_ones() {
                return self.truth(false);
            }
            if c.is_zero() {
                let e = self.again(Op::Eq, &[x, y]);
                return self.mk_not(e);
            }
        }
        if let Some(c) = self.value(y) {
            if c.is_zero() {
                return self.truth(false);
            }
            if c.is_one() {
                let z = self.zero(w);
                return self.again(Op::Eq, &[z, x]);
            }
            if c.is_ones() {
                let e = self.again(Op::Eq, &[x, y]);
                return self.mk_not(e);
            }
        }
        if let Some(t) = self.lift_ite(x, y, Op::Ult) {
            return t;
        }
        // `BV_ULT_CONCAT`: equal high or low parts drop out.
        if let (Some((xh, xl)), Some((yh, yl))) =
            (args2(self, x, Op::Concat), args2(self, y, Op::Concat))
        {
            if xh == yh {
                return self.again(Op::Ult, &[xl, yl]);
            }
            if xl == yl {
                return self.again(Op::Ult, &[xh, yh]);
            }
        }
        self.intern(Op::Ult, 1, [x.0, y.0, 0])
    }

    /// `(op (ite c a b) (ite c d e))` with `a = d` or `b = e`, and the same for complements, is
    /// `(ite c (op a d) (op b e))`: `BV_ULT_ITE`, `BV_SLT_ITE`, `BV_ADD_ITE1` and `BV_UDIV_ITE`.
    fn lift_ite(&mut self, x: TermId, y: TermId, o: Op) -> Option<TermId> {
        let (p, inv_p) = self.uninverted(x);
        let (q, inv_q) = self.uninverted(y);
        let inverted = inv_p && inv_q;
        let (p, q) = if inverted { (p, q) } else { (x, y) };
        let ((c, t0, e0), (d, t1, e1)) = (self.ite_of(p)?, self.ite_of(q)?);
        if c != d || (t0 != t1 && e0 != e1) {
            return None;
        }
        let flip = |s: &mut Self, t: TermId| if inverted { s.mk_not(t) } else { t };
        let (a0, a1) = (flip(self, t0), flip(self, t1));
        let (b0, b1) = (flip(self, e0), flip(self, e1));
        let (t, e) = (self.again(o, &[a0, a1]), self.again(o, &[b0, b1]));
        Some(self.mk_ite(c, t, e))
    }

    /// Signed less than.
    ///
    /// The rules of Bitwuzla 0.9.1: `BV_SLT_EVAL`, `SPECIAL_CONST`, `SAME`, `BV1`, `ITE`,
    /// `CONCAT` and `BV_UDIV1`.
    pub fn mk_slt(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        if let Some(t) = self.folded(Op::Slt, 1, x, y) {
            return t;
        }
        // The smallest and the largest signed values.
        let (min, max) = (Bv::one_hot(w, w - 1), Bv::one_hot(w, w - 1).not());
        if let Some(c) = self.value(x) {
            if c == max {
                return self.truth(false);
            }
            if c == min {
                let e = self.again(Op::Eq, &[x, y]);
                return self.mk_not(e);
            }
        }
        if let Some(c) = self.value(y) {
            if c == max {
                let e = self.again(Op::Eq, &[x, y]);
                return self.mk_not(e);
            }
            if c == min {
                return self.truth(false);
            }
        }
        if x == y {
            return self.truth(false);
        }
        if w == 1 {
            let n = self.mk_not(y);
            return self.mk_and(x, n);
        }
        if let Some(t) = self.lift_ite(x, y, Op::Slt) {
            return t;
        }
        // Equal low parts: the order of the upper parts.
        if let (Some((xh, xl)), Some((yh, yl))) =
            (args2(self, x, Op::Concat), args2(self, y, Op::Concat))
            && xl == yl
        {
            return self.again(Op::Slt, &[xh, yh]);
        }
        // 0 < c / t for a value c that is not negative.
        if self.value(x).is_some_and(|c| c.is_zero())
            && let Some((c, t)) = args2(self, y, Op::Udiv)
            && self.value(c).is_some_and(|c| !c.msb())
        {
            let (le, nz) = (self.again(Op::Ult, &[c, t]), self.again(Op::Ult, &[x, t]));
            let le = self.mk_not(le);
            return self.mk_and(le, nz);
        }
        self.intern(Op::Slt, 1, [x.0, y.0, 0])
    }

    /// `c ? x : y`.
    ///
    /// The rules of Bitwuzla 0.9.1 in its order: `ITE_EVAL`, `ITE_SAME`, `ITE_THEN_ITE1` to
    /// `ITE_ELSE_ITE3`, `ITE_BOOL`, `ITE_BV_CONCAT` and `ITE_BV_OP`. An ite with a complemented
    /// condition is the ite with the branches swapped (`Bool.cond_not` of Lean 4).
    pub fn mk_ite(&mut self, c: TermId, x: TermId, y: TermId) -> TermId {
        let w = self.width(x);
        if let Some(v) = self.value(c) {
            return if v.is_one() { x } else { y };
        }
        if x == y {
            return x;
        }
        if let Some(n) = not_of(self, c) {
            return self.mk_ite(n, y, x);
        }
        if let Some(t) = self.ite_of_ite(c, x, y) {
            return t;
        }
        // ITE_BOOL: a truth value is the and of two ors.
        if w == 1 {
            let n = self.mk_not(c);
            let (p, q) = (self.mk_or(n, x), self.mk_or(c, y));
            return self.mk_and(p, q);
        }
        if let Some(t) = self.ite_of_concats(c, x, y) {
            return t;
        }
        if let Some(t) = self.ite_of_ops(c, x, y) {
            return t;
        }
        self.intern(Op::Ite, w, [c.0, x.0, y.0])
    }

    /// `ITE_THEN_ITE1` to `ITE_ELSE_ITE3`: a branch that is an ite, or the complement of one.
    fn ite_of_ite(&mut self, c: TermId, x: TermId, y: TermId) -> Option<TermId> {
        let flip = |s: &mut Self, t: TermId, inv: bool| if inv { s.mk_not(t) } else { t };
        let (px, inv_x) = self.uninverted(x);
        if let Some((d, a, b)) = self.ite_of(px) {
            // (ite c (ite c a b) y) = (ite c a y).
            if d == c {
                let a = flip(self, a, inv_x);
                return Some(self.again(Op::Ite, &[c, a, y]));
            }
            // (ite c (ite d a b) a) = (ite (c & ~d) b a), and with b = (ite (c & d) a' a).
            let (matches_a, matches_b) = if inv_x {
                (complement(self, a, y), complement(self, b, y))
            } else {
                (a == y, b == y)
            };
            if matches_a {
                let (nd, rest) = (self.mk_not(d), flip(self, b, inv_x));
                let k = self.mk_and(c, nd);
                return Some(self.again(Op::Ite, &[k, rest, y]));
            }
            if matches_b {
                let rest = flip(self, a, inv_x);
                let k = self.mk_and(c, d);
                return Some(self.again(Op::Ite, &[k, rest, y]));
            }
        }
        let (py, inv_y) = self.uninverted(y);
        if let Some((d, a, b)) = self.ite_of(py) {
            // (ite c x (ite c a b)) = (ite c x b).
            if d == c {
                let b = flip(self, b, inv_y);
                return Some(self.again(Op::Ite, &[c, x, b]));
            }
            // (ite c a (ite d a b)) = (ite (~c & ~d) b a), and with (ite d b a) the condition
            // is (~c & d).
            let (matches_a, matches_b) = if inv_y {
                (complement(self, a, x), complement(self, b, x))
            } else {
                (a == x, b == x)
            };
            if matches_a {
                let (nc, nd) = (self.mk_not(c), self.mk_not(d));
                let (k, rest) = (self.mk_and(nc, nd), flip(self, b, inv_y));
                return Some(self.again(Op::Ite, &[k, rest, x]));
            }
            if matches_b {
                let (nc, rest) = (self.mk_not(c), flip(self, a, inv_y));
                let k = self.mk_and(nc, d);
                return Some(self.again(Op::Ite, &[k, rest, x]));
            }
        }
        None
    }

    /// `ITE_BV_CONCAT`: two concatenations, or complements of them, with a common part.
    fn ite_of_concats(&mut self, c: TermId, x: TermId, y: TermId) -> Option<TermId> {
        let (px, inv_x) = self.uninverted(x);
        let (py, inv_y) = self.uninverted(y);
        let ((xh, xl), (yh, yl)) = (args2(self, px, Op::Concat)?, args2(self, py, Op::Concat)?);
        let common = if inv_x == inv_y {
            xh == yh || xl == yl
        } else {
            complement(self, xh, yh) || complement(self, xl, yl)
        };
        if !common {
            return None;
        }
        let flip = |s: &mut Self, t: TermId, inv: bool| if inv { s.mk_not(t) } else { t };
        let (a0, a1) = (flip(self, xh, inv_x), flip(self, yh, inv_y));
        let (b0, b1) = (flip(self, xl, inv_x), flip(self, yl, inv_y));
        let (h, l) = (
            self.again(Op::Ite, &[c, a0, a1]),
            self.again(Op::Ite, &[c, b0, b1]),
        );
        Some(self.mk_concat(h, l))
    }

    /// `ITE_BV_OP`: two sums, ands, products, quotients or remainders with a common operand.
    fn ite_of_ops(&mut self, c: TermId, x: TermId, y: TermId) -> Option<TermId> {
        let (n, m) = (self.node(x), self.node(y));
        if n.op != m.op || !matches!(n.op, Op::Add | Op::And | Op::Mul | Op::Udiv | Op::Urem) {
            return None;
        }
        let o = n.op;
        let w = n.width;
        let t = |i: usize| TermId(n.args[i]);
        let e = |i: usize| TermId(m.args[i]);
        let commutes = !matches!(o, Op::Udiv | Op::Urem);
        let (u, v) = if t(0) == e(0) {
            (t(0), self.again(Op::Ite, &[c, t(1), e(1)]))
        } else if t(1) == e(1) {
            (self.again(Op::Ite, &[c, t(0), e(0)]), t(1))
        } else if commutes && t(0) == e(1) {
            (t(0), self.again(Op::Ite, &[c, t(1), e(0)]))
        } else if commutes && t(1) == e(0) {
            (self.again(Op::Ite, &[c, t(0), e(1)]), t(1))
        } else {
            return None;
        };
        Some(self.mk(o, w, 0, &[u, v]))
    }

    /// `x` above `y`.
    ///
    /// The rules of Bitwuzla 0.9.1 in its order: `BV_CONCAT_EVAL`, `BV_CONCAT_CONST`,
    /// `BV_CONCAT_EXTRACT`, `BV_CONCAT_AND` and `NORM_BV_CONCAT_BV_NOT`.
    pub fn mk_concat(&mut self, x: TermId, y: TermId) -> TermId {
        let w = self.width(x) + self.width(y);
        if let Some(t) = self.folded(Op::Concat, w, x, y) {
            return t;
        }
        // Constants next to each other join; the lower part never is a concatenation, except
        // with a constant on top of it.
        if let Some((h, l)) = args2(self, x, Op::Concat)
            && self.value(l).is_some()
            && self.value(y).is_some()
        {
            let l = self.mk_concat(l, y);
            return self.mk_concat(h, l);
        }
        if let Some((h, l)) = args2(self, y, Op::Concat)
            && self.value(x).is_some()
            && self.value(h).is_some()
        {
            let h = self.mk_concat(x, h);
            return self.mk_concat(h, l);
        }
        // Neighbouring bits of one term, or of its complement.
        let (inv_x, inv_y) = (not_of(self, x), not_of(self, y));
        let inverted = inv_x.is_some() && inv_y.is_some();
        let (nx, ny) = (
            self.node(inv_x.filter(|_| inverted).unwrap_or(x)),
            self.node(inv_y.filter(|_| inverted).unwrap_or(y)),
        );
        if nx.op == Op::Extract
            && ny.op == Op::Extract
            && nx.args[0] == ny.args[0]
            && nx.args[1] == ny.args[1] + ny.width
        {
            let t = self.mk_extract(TermId(nx.args[0]), ny.args[1], w);
            return if inverted { self.mk_not(t) } else { t };
        }
        // A concatenation with an and that has a value or a variable operand goes into the and.
        let leaf = |s: &Self, t: TermId| matches!(s.node(t).op, Op::Const | Op::Var);
        for (t, upper) in [(x, true), (y, false)] {
            let (p, inv) = self.uninverted(t);
            if let Some((a, b)) = args2(self, p, Op::And)
                && (leaf(self, a) || leaf(self, b))
            {
                let other = if upper { y } else { x };
                let other = if inv { self.mk_not(other) } else { other };
                let (l, r) = if upper {
                    (
                        self.again(Op::Concat, &[a, other]),
                        self.again(Op::Concat, &[b, other]),
                    )
                } else {
                    (
                        self.again(Op::Concat, &[other, a]),
                        self.again(Op::Concat, &[other, b]),
                    )
                };
                let t = self.mk_and(l, r);
                return if inv { self.mk_not(t) } else { t };
            }
        }
        if let (Some(p), Some(q)) = (inv_x, inv_y) {
            let t = self.mk_concat(p, q);
            return self.mk_not(t);
        }
        self.intern(Op::Concat, w, [x.0, y.0, 0])
    }

    /// The operand of a complement, and whether there is one.
    fn uninverted(&self, t: TermId) -> (TermId, bool) {
        not_of(self, t).map_or((t, false), |p| (p, true))
    }

    /// The `w` bits from `lo` up.
    ///
    /// The rules are those of Bitwuzla 0.9.1, each with its complemented form: the evaluation,
    /// the full extract, extract of extract, of a part of a concatenation, of an operand of a
    /// concatenation, of an and, of an ite and of a sum or product from bit 0 (`BV_EXTRACT_*`).
    pub fn mk_extract(&mut self, x: TermId, lo: u32, w: u32) -> TermId {
        let (mut x, mut lo) = (x, lo);
        // Down to the term that the bits are a part of.
        let (base, inv) = loop {
            if w == self.width(x) {
                return x;
            }
            if let Some(v) = self.value(x) {
                return self.constant(&v.extract(lo, w));
            }
            let (b, inv) = self.uninverted(x);
            let n = self.node(b);
            let (p, q) = (TermId(n.args[0]), TermId(n.args[1]));
            let flip = |s: &mut Self, t: TermId| if inv { s.mk_not(t) } else { t };
            match n.op {
                Op::Extract => {
                    lo += n.args[1];
                    x = flip(self, p);
                }
                Op::Concat if lo >= self.width(q) => {
                    lo -= self.width(q);
                    x = flip(self, p);
                }
                Op::Concat if lo + w <= self.width(q) => x = flip(self, q),
                _ => break (b, inv),
            }
        };
        let n = self.node(base);
        // A value, a variable or an extract: the parts of it do not grow the term.
        let plain = |s: &Self, t: TermId| matches!(s.node(t).op, Op::Const | Op::Var | Op::Extract);
        let down = match n.op {
            // BV_EXTRACT_AND, BV_EXTRACT_ITE.
            Op::And => plain(self, TermId(n.args[0])) || plain(self, TermId(n.args[1])),
            Op::Ite => plain(self, TermId(n.args[1])) || plain(self, TermId(n.args[2])),
            // BV_EXTRACT_ADD_MUL: the low bits of a sum or a product need only the low bits of
            // the operands.
            // `BV_EXTRACT_CONCAT` is the same test: a part from bit 0 that reaches into the upper
            // operand.
            Op::Add | Op::Mul | Op::Concat => lo == 0,
            _ => false,
        };
        if !down {
            return self.intern(Op::Extract, w, [x.0, lo, 0]);
        }
        // A term with many uses is reached on many ways: each part of it is made once.
        let shared = n.op != Op::Concat;
        if shared && let Some(&t) = self.parts.get(&(x, lo, w)) {
            return t;
        }
        let t = self.deep(|s| s.extract_operands(x, base, inv, lo, w));
        if shared {
            self.parts.insert((x, lo, w), t);
        }
        t
    }

    /// The operator of `base` on the parts of its operands, complemented when `inv`.
    fn extract_operands(&mut self, x: TermId, base: TermId, inv: bool, lo: u32, w: u32) -> TermId {
        let n = self.node(base);
        let (p, q) = (TermId(n.args[0]), TermId(n.args[1]));
        let t = match n.op {
            Op::Ite => {
                let r = TermId(n.args[2]);
                let (q, r) = (self.mk_extract(q, lo, w), self.mk_extract(r, lo, w));
                self.mk_ite(p, q, r)
            }
            Op::Concat => {
                // The part reaches into the upper operand, and starts at bit 0.
                let cut = self.width(q);
                let (p, q) = if inv {
                    (self.mk_not(p), self.mk_not(q))
                } else {
                    (p, q)
                };
                let h = self.mk_extract(p, 0, w - cut);
                self.mk_concat(h, q)
            }
            Op::Add | Op::Mul => return self.extract_chain(x, w),
            _ => {
                let (p, q) = (self.mk_extract(p, lo, w), self.mk_extract(q, lo, w));
                self.mk_and(p, q)
            }
        };
        if inv && n.op != Op::Concat {
            self.mk_not(t)
        } else {
            t
        }
    }

    /// The low `w` bits of a tree of sums, products and complements, made on the low bits of its
    /// leaves.
    fn extract_chain(&mut self, root: TermId, w: u32) -> TermId {
        let mut done: rustc_hash::FxHashMap<TermId, TermId> = rustc_hash::FxHashMap::default();
        let mut stack = vec![root];
        while let Some(&t) = stack.last() {
            if done.contains_key(&t) {
                stack.pop();
                continue;
            }
            let n = self.node(t);
            if !matches!(n.op, Op::Add | Op::Mul | Op::Not) {
                let r = self.deep(|s| s.mk_extract(t, 0, w));
                done.insert(t, r);
                stack.pop();
                continue;
            }
            if let Some(&r) = self.parts.get(&(t, 0, w)) {
                done.insert(t, r);
                stack.pop();
                continue;
            }
            let open = stack.len();
            stack.extend(n.children().filter(|c| !done.contains_key(c)));
            if stack.len() > open {
                continue;
            }
            let c: Vec<TermId> = n.children().map(|c| done[&c]).collect();
            let r = self.mk(n.op, w, 0, &c);
            if n.op != Op::Not {
                self.parts.insert((t, 0, w), r);
            }
            done.insert(t, r);
            stack.pop();
        }
        done[&root]
    }

    /// Sign extension to `w` bits (`BV_SIGN_EXTEND_ELIM`).
    pub fn mk_sext(&mut self, x: TermId, w: u32) -> TermId {
        let from = self.width(x);
        if from == w {
            return x;
        }
        let s = self.mk_extract(x, from - 1, 1);
        let (o, z) = (self.constant(&Bv::ones(w - from)), self.zero(w - from));
        let h = self.mk_ite(s, o, z);
        self.mk_concat(h, x)
    }
}
