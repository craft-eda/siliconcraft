//! `expand_booth`: a product of two factors that are no constants as the rows of its radix-4
//! Booth digits, written as plain terms of a `macc`.
//!
//! The pass runs in the stage `lower` after `csa_merge` and `expand_mul`, before `Lower`. It
//! reads every product term of a `macc` and every lone `mul`; a product with a constant factor
//! (a `const` op, or a `sext` or `zext` of one: the reading of `lower`'s product form) stays as
//! it is. `lower` makes a `macc` of plain terms one counter tree and one final adder, so the
//! rows below reach the same tree as the AND rows do, and `lower` makes no choice.
//!
//! The factors. A term is `(+/-) (ext(A) * ext(B)) << shift` modulo `2^w`, `w` the result
//! width. A factor narrower than `w` is read with the extension of the term; a factor of `w`
//! bits that a `sext` or `zext` op makes is read as the narrower operand of that op with its
//! signedness (the flags `lower` reads); any other factor of `w` bits is a `w`-bit two's
//! complement number, which is exact modulo `2^w`. A factor is then a value, a stated width `n`
//! and a signedness.
//!
//! The digits \[@macsorley61\]. The multiplier `y` of `k` bits is read as a two's complement
//! number of `k' = k` bits when signed and `k' = k + 1` bits (a 0 on top) when unsigned. Digit
//! `i < ceil(k' / 2)` is `d_i = y[2i-1] + y[2i] - 2 y[2i+1]`, with `y[-1] = 0` and `y[j]` above
//! the top the sign bit (signed) or 0 (unsigned). A digit whose column `shift + 2i` is at or
//! above `w` is not made. The factor with fewer digits is the multiplier; on a tie the second.
//!
//! The rows. The multiplicand `x` of `n` bits is extended by its own signedness to `R = min(w,
//! n + 2)` bits (`X1`), and `X2` is `X1 << 1` cut to `R` bits (a `concat` with a zero bit, no
//! gate). With `one = y[2i] ^ y[2i-1]`, `two = y[2i+1] & !y[2i] & !y[2i-1] | !y[2i+1] & y[2i] &
//! y[2i-1]` and `neg = y[2i+1]`, the row is `((one & X1) | (two & X2)) ^ neg`, each select
//! replicated to `R` bits. The row is a plain term with `sext` (none when `R = w`) and the bit
//! `neg` a plain term with `zext` at the same shift, so `sext(row) + neg = d_i * x` exactly:
//! the one's complement of a negative multiple and its carry-in, and the sign bit of the row
//! weighs negative in the tree of `lower` \[@bewick94\]. The new terms replace the product term
//! at its place in the list, digit by digit. A bit of the window that is a constant (`y[-1]`,
//! the 0 above an unsigned multiplier) and a bit that is the same sign bit twice are folded as
//! the selects are made, so no op reads a constant select; a row that is 0 is no term.
//!
//! The choice, by the stages of the Dadda tree \[@dadda65\]: `stages(h)` is the count of the
//! numbers of the series 2, 3, 4, 6, 9, 13, 19, ... (`d_{j+1} = floor(3 d_j / 2)`) below `h`.
//! With `others` = 1 (the constant row) + 1 for each other plain term + the rows of each other
//! product (the AND rows, or the canonical signed digits of a constant factor), `h_and =
//! rows + others` (`rows` = the AND rows of the multiplier, its stated width cut to the
//! columns below `w`) and `h_booth = digits + 1 + others` (the `+ 1` is the row of the `neg`
//! bits). The product is rewritten when `stages(h_and) - stages(h_booth)` is at least
//! `min_saved_stages` (knob `synth.word.expand_booth.min_saved_stages`; 0 takes every
//! product). The knob `synth.word.expand_booth.rows` (off by default) turns the pass on; off it
//! changes nothing.
//!
//! The edits. A `macc` and a lone `mul` are rewritten in place (`WordIr::rewrite_op`: the same
//! op and result, its region tag kept), so a lone `mul` becomes a `macc` of plain terms of its
//! width. An op with an anchor is left alone (`rewrite_op` refuses it) and counted. The
//! `sext` and `zext` ops that were looked through and that nothing reads any more are killed.
//! The new ops carry the region tag of the op.
//!
//! Cost and parallelism: one read-only scan of each module in parallel (`try_map_costed`,
//! costed by the op count) makes the plans; the edits are serial and edit-sized: the ops of the
//! rows of each rewritten product, one `rewrite_op` for each op, then one `kill_unread_among`
//! and `reorder_module` for each module that changed (O(module), only when a product changed).
//! The Word IR is cloned once. Peak memory is one plan for each module in flight. The output is
//! the same at any thread count: plans follow op order and every map is a `BTreeMap`.
//!
//! The golden side of `synth.check` does not run the pass: it lowers the product as its AND
//! rows, and the comparison is by function.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_core::id::DpRegionId;
use sc_kernel::{Env, try_map_costed};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use sc_word::{
    Bits, Ext, MaccTerm, OpId, OpKind, OpSpec, Stage, ValueId, WModuleId, WordIr, check_stage,
};

use crate::codes::SYN1731;
use crate::lower::const_digits;
use crate::word::WordSubject;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoothFault {
    /// The `neg` terms are left out.
    NegDropped,
    /// The select of the double multiple takes `X1`.
    TwoAsOne,
    /// A row term is a zero extension, not a sign extension.
    SignPositive,
    /// Digit `i` reads the window one bit too high.
    WindowShifted,
    /// The old product term stays beside its rows.
    KeepOld,
    /// The ops made do not carry the region tag of the op.
    DropTag,
}

impl BoothFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [BoothFault] = &[
        BoothFault::NegDropped,
        BoothFault::TwoAsOne,
        BoothFault::SignPositive,
        BoothFault::WindowShifted,
        BoothFault::KeepOld,
        BoothFault::DropTag,
    ];

    /// The name after `expand_booth.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            BoothFault::NegDropped => "neg_dropped",
            BoothFault::TwoAsOne => "two_as_one",
            BoothFault::SignPositive => "sign_positive",
            BoothFault::WindowShifted => "window_shifted",
            BoothFault::KeepOld => "keep_old",
            BoothFault::DropTag => "drop_tag",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<BoothFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// The settings of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoothCfg {
    /// The pass rewrites products (knob `synth.word.expand_booth.rows`); off it changes nothing.
    pub rows: bool,
    /// The fewest stages of the Dadda tree a product must save (knob
    /// `synth.word.expand_booth.min_saved_stages`).
    pub min_saved_stages: u32,
    /// A fault for the tests.
    pub fault: Option<BoothFault>,
}

impl Default for BoothCfg {
    /// The defaults of the knobs: off, one stage.
    fn default() -> BoothCfg {
        BoothCfg {
            rows: false,
            min_saved_stages: 1,
            fault: None,
        }
    }
}

/// What the last run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoothCounts {
    /// Products that became Booth rows.
    pub rewritten: u32,
    /// Products the choice kept as AND rows.
    pub rejected: u32,
    /// Products with a constant factor, left alone.
    pub constant: u32,
    /// Products the choice took that stay, because their op has an anchor.
    pub anchored: u32,
}

impl BoothCounts {
    fn add(&mut self, o: BoothCounts) {
        self.rewritten += o.rewritten;
        self.rejected += o.rejected;
        self.constant += o.constant;
        self.anchored += o.anchored;
    }
}

/// The pass.
#[derive(Debug, Default)]
pub struct ExpandBooth {
    /// The settings.
    pub cfg: BoothCfg,
    /// What the last run did.
    pub counts: BoothCounts,
}

/// One factor as the pass reads it: the value, its stated width and its signedness, and the
/// extension op that was looked through to get it.
#[derive(Clone, Copy, Debug)]
struct Factor {
    v: ValueId,
    n: u32,
    signed: bool,
    through: Option<OpId>,
}

/// One term of the new list: kept, or a product made Booth rows with its multiplicand `x` and
/// multiplier `y`.
#[derive(Clone, Copy, Debug)]
enum Slot {
    Keep(MaccTerm),
    Booth { t: MaccTerm, x: Factor, y: Factor },
}

/// One op that is rewritten.
#[derive(Debug)]
struct Plan {
    op: OpId,
    w: u32,
    tag: Option<DpRegionId>,
    slots: Vec<Slot>,
}

fn result(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// The value of `v` at its own width when it is a `const`, or a `sext` or `zext` of one (the
/// reading of `lower`'s product form).
fn const_value(ir: &WordIr, v: ValueId) -> Option<Vec<bool>> {
    let op = ir.value_op(v);
    let width = ir.value_width(v);
    match ir.op_kind(op) {
        OpKind::Const => {
            let c = ir.const_bits(op);
            Some((0..width).map(|i| c.bit(i)).collect())
        }
        kind @ (OpKind::Sext | OpKind::Zext) => {
            let mut inner = const_value(ir, *ir.op_args(op).first()?)?;
            let fill = kind == OpKind::Sext && inner.last().copied().unwrap_or(false);
            inner.resize(width as usize, fill);
            Some(inner)
        }
        _ => None,
    }
}

/// The factor `x` of a term with the extension `ext` of a result of `w` bits.
fn factor(ir: &WordIr, x: ValueId, ext: Ext, w: u32) -> Factor {
    let wx = ir.value_width(x);
    if wx < w {
        return Factor {
            v: x,
            n: wx,
            signed: ext == Ext::Sext,
            through: None,
        };
    }
    let op = ir.value_op(x);
    let kind = ir.op_kind(op);
    if matches!(kind, OpKind::Sext | OpKind::Zext)
        && let Some(inner) = ir.op_args(op).first().copied()
    {
        return Factor {
            v: inner,
            n: ir.value_width(inner),
            signed: kind == OpKind::Sext,
            through: Some(op),
        };
    }
    Factor {
        v: x,
        n: w,
        signed: true,
        through: None,
    }
}

/// The digits made for the multiplier `y` of a term at `shift` of a result of `w` bits.
fn digits(y: &Factor, shift: u32, w: u32) -> u32 {
    let kp = if y.signed { y.n } else { y.n + 1 };
    (0..kp.div_ceil(2))
        .filter(|i| u64::from(shift) + 2 * u64::from(*i) < u64::from(w))
        .fold(0, |c, _| c + 1)
}

/// The AND rows of the multiplier `y`: its stated width cut to the columns below `w`.
fn and_rows(y: &Factor, shift: u32, w: u32) -> u32 {
    y.n.min(w - shift)
}

/// The stages of a Dadda tree of height `h`: the numbers of the series 2, 3, 4, 6, 9, ... below
/// `h`.
fn stages(h: u64) -> u32 {
    let mut d = 2u64;
    let mut s = 0;
    while d < h {
        s += 1;
        d = d * 3 / 2;
    }
    s
}

/// A term with a constant factor, as the rows of its canonical signed digits below `w`.
fn const_rows(ir: &WordIr, t: &MaccTerm, w: u32) -> Option<u32> {
    let b = t.b?;
    let bits = const_value(ir, b).or_else(|| const_value(ir, t.a))?;
    let mut bits = bits;
    let fill = t.ext == Ext::Sext && bits.last().copied().unwrap_or(false);
    bits.resize(w as usize, fill);
    let n = const_digits(&bits)
        .iter()
        .filter(|(p, _)| u64::try_from(*p).unwrap_or(u64::MAX) + u64::from(t.shift) < u64::from(w))
        .count();
    Some(u32::try_from(n).unwrap_or(u32::MAX))
}

/// The rows a term adds to the height of the tree when it stays as it is.
fn rows_of(ir: &WordIr, t: &MaccTerm, w: u32) -> u32 {
    let Some(b) = t.b else { return 1 };
    if let Some(r) = const_rows(ir, t, w) {
        return r;
    }
    let (fa, fb) = (factor(ir, t.a, t.ext, w), factor(ir, b, t.ext, w));
    and_rows(&fa, t.shift, w).min(and_rows(&fb, t.shift, w))
}

#[allow(
    clippy::many_single_char_names,
    reason = "m is the module, t a term, w the width, a and b the factors, x and y the roles, d the digits"
)]
fn plan_module(ir: &WordIr, m: WModuleId, cfg: BoothCfg) -> (Vec<Plan>, BoothCounts) {
    let mut plans = Vec::new();
    let mut counts = BoothCounts::default();
    for op in ir.ops_of(m) {
        let terms = match ir.op_kind(op) {
            OpKind::Mul => {
                let args = ir.op_args(op);
                let [a, b] = args[..] else { continue };
                vec![MaccTerm {
                    sub: false,
                    a,
                    b: Some(b),
                    ext: Ext::None,
                    shift: 0,
                }]
            }
            OpKind::Macc => match ir.macc_terms_checked(op) {
                Ok(t) => t,
                Err(_) => continue,
            },
            _ => continue,
        };
        let w = ir.value_width(result(ir, op));
        let rows: Vec<u32> = terms.iter().map(|t| rows_of(ir, t, w)).collect();
        let all: u64 = rows.iter().map(|r| u64::from(*r)).sum();
        let mut slots = Vec::with_capacity(terms.len());
        let mut taken = 0u32;
        for (t, own) in terms.iter().zip(&rows) {
            let Some(b) = t.b else {
                slots.push(Slot::Keep(*t));
                continue;
            };
            if const_value(ir, t.a).is_some() || const_value(ir, b).is_some() {
                counts.constant += 1;
                slots.push(Slot::Keep(*t));
                continue;
            }
            let (fa, fb) = (factor(ir, t.a, t.ext, w), factor(ir, b, t.ext, w));
            let (da, db) = (digits(&fa, t.shift, w), digits(&fb, t.shift, w));
            let (x, y, d) = if da < db { (fb, fa, da) } else { (fa, fb, db) };
            // The constant row and the rows of the other terms.
            let others = 1 + all - u64::from(*own);
            let h_and = u64::from(and_rows(&y, t.shift, w)) + others;
            let h_booth = u64::from(d) + 1 + others;
            let saved = i64::from(stages(h_and)) - i64::from(stages(h_booth));
            if cfg.min_saved_stages == 0 || saved >= i64::from(cfg.min_saved_stages) {
                taken += 1;
                slots.push(Slot::Booth { t: *t, x, y });
            } else {
                counts.rejected += 1;
                slots.push(Slot::Keep(*t));
            }
        }
        if taken == 0 {
            continue;
        }
        if ir.op_anchor(op).is_some() {
            counts.anchored += taken;
            continue;
        }
        counts.rewritten += taken;
        plans.push(Plan {
            op,
            w,
            tag: ir.op_dp_region(op),
            slots,
        });
    }
    (plans, counts)
}

/// A one-bit signal while the selects are made: a constant, or a value, maybe complemented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sig {
    C(bool),
    P(ValueId, bool),
}

impl Sig {
    fn not(self) -> Sig {
        match self {
            Sig::C(b) => Sig::C(!b),
            Sig::P(v, i) => Sig::P(v, !i),
        }
    }
}

/// The ops made for one op, so that equal ones are made once.
struct Build<'a> {
    out: &'a mut WordIr,
    m: WModuleId,
    tag: Option<DpRegionId>,
    bits: BTreeMap<(ValueId, u32), ValueId>,
    nots: BTreeMap<ValueId, ValueId>,
    consts: BTreeMap<(u32, bool), ValueId>,
    reps: BTreeMap<(ValueId, u32), ValueId>,
}

impl Build<'_> {
    fn op(&mut self, spec: OpSpec<'_>) -> Result<ValueId, Diagnostic> {
        let o = self.out.add_op(self.m, spec, self.tag, None)?;
        Ok(result(self.out, o))
    }

    fn nary(&mut self, kind: OpKind, args: &[ValueId]) -> Result<ValueId, Diagnostic> {
        self.op(OpSpec::Nary { kind, args })
    }

    /// The constant of `width` bits that is all zeros or all ones.
    fn konst(&mut self, width: u32, ones: bool) -> Result<ValueId, Diagnostic> {
        if let Some(v) = self.consts.get(&(width, ones)) {
            return Ok(*v);
        }
        let bits = if ones {
            let mut words = vec![u32::MAX; width.div_ceil(32) as usize];
            if let (Some(last), r @ 1..) = (words.last_mut(), width % 32) {
                *last = (1u32 << r) - 1;
            }
            Bits::from_words(width, &words)?
        } else {
            Bits::zero(width)
        };
        let v = self.op(OpSpec::Const(&bits))?;
        self.consts.insert((width, ones), v);
        Ok(v)
    }

    /// Bit `j` of `v` (the value for a one-bit `v`).
    fn bit(&mut self, v: ValueId, j: u32) -> Result<Sig, Diagnostic> {
        if self.out.value_width(v) == 1 {
            return Ok(Sig::P(v, false));
        }
        if let Some(b) = self.bits.get(&(v, j)) {
            return Ok(Sig::P(*b, false));
        }
        let b = self.op(OpSpec::Extract {
            a: v,
            low: j,
            width: 1,
        })?;
        self.bits.insert((v, j), b);
        Ok(Sig::P(b, false))
    }

    /// The value of a signal.
    fn value(&mut self, s: Sig) -> Result<ValueId, Diagnostic> {
        match s {
            Sig::C(b) => self.konst(1, b),
            Sig::P(v, false) => Ok(v),
            Sig::P(v, true) => {
                if let Some(n) = self.nots.get(&v) {
                    return Ok(*n);
                }
                let n = self.nary(OpKind::Not, &[v])?;
                self.nots.insert(v, n);
                Ok(n)
            }
        }
    }

    #[allow(
        clippy::many_single_char_names,
        reason = "a and b are the operands, u and v their values, i and j their phases"
    )]
    fn and(&mut self, a: Sig, b: Sig) -> Result<Sig, Diagnostic> {
        Ok(match (a, b) {
            (Sig::C(false), _) | (_, Sig::C(false)) => Sig::C(false),
            (Sig::C(true), x) | (x, Sig::C(true)) => x,
            (Sig::P(u, i), Sig::P(v, j)) if u == v => {
                if i == j {
                    a
                } else {
                    Sig::C(false)
                }
            }
            _ => {
                let (x, y) = (self.value(a)?, self.value(b)?);
                Sig::P(self.nary(OpKind::And, &[x, y])?, false)
            }
        })
    }

    /// The `and` of all of `sigs`: a constant 0 or a signal and its complement give 0 before
    /// any op is made, so no op is left unread.
    fn and_all(&mut self, sigs: &[Sig]) -> Result<Sig, Diagnostic> {
        let zero = sigs.iter().any(|s| {
            *s == Sig::C(false)
                || sigs
                    .iter()
                    .any(|o| *o == s.not() && matches!(s, Sig::P(..)))
        });
        if zero {
            return Ok(Sig::C(false));
        }
        let mut acc = Sig::C(true);
        for s in sigs {
            acc = self.and(acc, *s)?;
        }
        Ok(acc)
    }

    #[allow(
        clippy::many_single_char_names,
        reason = "a and b are the operands, u and v their values, i and j their phases"
    )]
    fn or(&mut self, a: Sig, b: Sig) -> Result<Sig, Diagnostic> {
        Ok(match (a, b) {
            (Sig::C(true), _) | (_, Sig::C(true)) => Sig::C(true),
            (Sig::C(false), x) | (x, Sig::C(false)) => x,
            (Sig::P(u, i), Sig::P(v, j)) if u == v => {
                if i == j {
                    a
                } else {
                    Sig::C(true)
                }
            }
            _ => {
                let (x, y) = (self.value(a)?, self.value(b)?);
                Sig::P(self.nary(OpKind::Or, &[x, y])?, false)
            }
        })
    }

    #[allow(
        clippy::many_single_char_names,
        reason = "a and b are the operands, u and v their values, i and j their phases"
    )]
    fn xor(&mut self, a: Sig, b: Sig) -> Result<Sig, Diagnostic> {
        Ok(match (a, b) {
            (Sig::C(c), x) | (x, Sig::C(c)) => {
                if c {
                    x.not()
                } else {
                    x
                }
            }
            (Sig::P(u, i), Sig::P(v, j)) if u == v => Sig::C(i != j),
            _ => {
                let (x, y) = (self.value(a)?, self.value(b)?);
                Sig::P(self.nary(OpKind::Xor, &[x, y])?, false)
            }
        })
    }

    /// The signal `s` on all `r` bits.
    fn replicate(&mut self, s: ValueId, r: u32) -> Result<ValueId, Diagnostic> {
        if r == 1 {
            return Ok(s);
        }
        if let Some(v) = self.reps.get(&(s, r)) {
            return Ok(*v);
        }
        let v = self.op(OpSpec::Replicate { a: s, count: r })?;
        self.reps.insert((s, r), v);
        Ok(v)
    }

    /// `x` where `s` is 1, else 0; `None` for a select that is 0.
    fn select(&mut self, s: Sig, x: ValueId, r: u32) -> Result<Option<ValueId>, Diagnostic> {
        match s {
            Sig::C(false) => Ok(None),
            Sig::C(true) => Ok(Some(x)),
            Sig::P(..) => {
                let v = self.value(s)?;
                let rep = self.replicate(v, r)?;
                Ok(Some(self.nary(OpKind::And, &[rep, x])?))
            }
        }
    }
}

/// Bit `j` of the multiplier `y`: 0 below the bottom, the sign bit or 0 above the top.
fn window_bit(b: &mut Build<'_>, y: &Factor, j: i64) -> Result<Sig, Diagnostic> {
    let Ok(j) = u32::try_from(j) else {
        return Ok(Sig::C(false));
    };
    if j < y.n {
        b.bit(y.v, j)
    } else if y.signed {
        b.bit(y.v, y.n - 1)
    } else {
        Ok(Sig::C(false))
    }
}

/// The terms of the Booth rows of the product term `t` of a result of `w` bits.
#[allow(
    clippy::many_single_char_names,
    reason = "b is the builder, t the term, x and y the factors, w the width, r the row width, p and q the halves of the select"
)]
fn booth_terms(
    b: &mut Build<'_>,
    (t, x, y): (&MaccTerm, &Factor, &Factor),
    w: u32,
    fault: Option<BoothFault>,
) -> Result<Vec<MaccTerm>, Diagnostic> {
    let r = w.min(x.n.saturating_add(2));
    let x1 = if r > x.n {
        let kind = if x.signed { OpKind::Sext } else { OpKind::Zext };
        b.op(OpSpec::Ext {
            kind,
            a: x.v,
            width: r,
        })?
    } else {
        x.v
    };
    let x2 = if r == 1 {
        b.konst(1, false)?
    } else {
        let low = b.op(OpSpec::Extract {
            a: x1,
            low: 0,
            width: r - 1,
        })?;
        let zero = b.konst(1, false)?;
        b.nary(OpKind::Concat, &[low, zero])?
    };
    let double = if fault == Some(BoothFault::TwoAsOne) {
        x1
    } else {
        x2
    };
    let row_ext = match (r < w, fault) {
        (false, _) => Ext::None,
        (true, Some(BoothFault::SignPositive)) => Ext::Zext,
        (true, _) => Ext::Sext,
    };
    let neg_ext = if w == 1 { Ext::None } else { Ext::Zext };
    let off = i64::from(fault == Some(BoothFault::WindowShifted));
    let kp = if y.signed { y.n } else { y.n + 1 };
    let mut out = Vec::new();
    for i in 0..kp.div_ceil(2) {
        let col = u64::from(t.shift) + 2 * u64::from(i);
        let Ok(col) = u32::try_from(col) else { break };
        if col >= w {
            break;
        }
        let at = 2 * i64::from(i) + off;
        let ym1 = window_bit(b, y, at - 1)?;
        let y0 = window_bit(b, y, at)?;
        let y1 = window_bit(b, y, at + 1)?;
        let one = b.xor(y0, ym1)?;
        let p = b.and_all(&[y1, y0.not(), ym1.not()])?;
        let q = b.and_all(&[y1.not(), y0, ym1])?;
        let two = b.or(p, q)?;
        let neg = y1;
        let m1 = b.select(one, x1, r)?;
        let m2 = b.select(two, double, r)?;
        let mult = match (m1, m2) {
            (Some(u), Some(v)) => Some(b.nary(OpKind::Or, &[u, v])?),
            (u, v) => u.or(v),
        };
        let row = match (mult, neg) {
            (mult, Sig::C(false)) => mult,
            (Some(mv), Sig::C(true)) => Some(b.nary(OpKind::Not, &[mv])?),
            (None, Sig::C(true)) => Some(b.konst(r, true)?),
            (Some(mv), Sig::P(..)) => {
                let nv = b.value(neg)?;
                let rep = b.replicate(nv, r)?;
                Some(b.nary(OpKind::Xor, &[mv, rep])?)
            }
            (None, Sig::P(..)) => {
                let nv = b.value(neg)?;
                Some(b.replicate(nv, r)?)
            }
        };
        if let Some(row) = row {
            out.push(MaccTerm {
                sub: t.sub,
                a: row,
                b: None,
                ext: row_ext,
                shift: col,
            });
        }
        if neg != Sig::C(false) && fault != Some(BoothFault::NegDropped) {
            let a = b.value(neg)?;
            out.push(MaccTerm {
                sub: t.sub,
                a,
                b: None,
                ext: neg_ext,
                shift: col,
            });
        }
    }
    if fault == Some(BoothFault::KeepOld) {
        out.push(*t);
    }
    Ok(out)
}

fn apply_module(
    out: &mut WordIr,
    m: WModuleId,
    plans: &[Plan],
    fault: Option<BoothFault>,
) -> Result<(), Diagnostic> {
    let mut through: Vec<OpId> = Vec::new();
    for p in plans {
        let tag = if fault == Some(BoothFault::DropTag) {
            None
        } else {
            p.tag
        };
        let mut b = Build {
            out: &mut *out,
            m,
            tag,
            bits: BTreeMap::new(),
            nots: BTreeMap::new(),
            consts: BTreeMap::new(),
            reps: BTreeMap::new(),
        };
        let mut terms = Vec::new();
        for s in &p.slots {
            match s {
                Slot::Keep(t) => terms.push(*t),
                Slot::Booth { t, x, y } => {
                    through.extend(x.through.into_iter().chain(y.through));
                    terms.extend(booth_terms(&mut b, (t, x, y), p.w, fault)?);
                }
            }
        }
        out.rewrite_op(
            p.op,
            OpSpec::Macc {
                terms: &terms,
                width: p.w,
            },
        )?;
    }
    // The extensions that were looked through and that nothing reads any more go.
    out.kill_unread_among(m, through)?;
    let order = out.topological_order(m);
    out.reorder_module(m, &order)?;
    Ok(())
}

fn refused(name: &str, d: &Diagnostic) -> Diagnostic {
    Diagnostic::new(SYN1731, format!("module {name}: an edit: {}", d.message))
}

/// The products of `ir` that the choice takes as Booth rows, and what the run did.
///
/// # Errors
/// `WRD0140` for an input or output that the stage `refine_undef` refuses, `SYN1731` when an
/// edit is refused (a fault of the pass).
pub fn expand_booth(ir: &WordIr, cfg: &BoothCfg) -> Result<(WordIr, BoothCounts), Diagnostic> {
    if let Some(d) = check_stage(ir, Stage::RefineUndef).into_iter().next() {
        return Err(d);
    }
    let mut counts = BoothCounts::default();
    if !cfg.rows {
        return Ok((ir.clone(), counts));
    }
    let modules: Vec<WModuleId> = ir
        .modules()
        .into_iter()
        .filter(|m| !ir.is_library(*m))
        .collect();
    let plans = try_map_costed(
        &modules,
        |m| ir.ops_of(*m).len() as u64,
        |_, m| Ok::<_, Diagnostic>(plan_module(ir, *m, *cfg)),
    )?;
    let mut out = ir.clone();
    for (m, (plan, c)) in modules.iter().zip(plans) {
        counts.add(c);
        if plan.is_empty() {
            continue;
        }
        let name = out.module_name(*m).to_owned();
        apply_module(&mut out, *m, &plan, cfg.fault).map_err(|d| refused(&name, &d))?;
    }
    if let Some(d) = check_stage(&out, Stage::RefineUndef).into_iter().next() {
        return Err(d);
    }
    Ok((out, counts))
}

impl ExpandBooth {
    /// The pass with the settings `cfg`.
    #[must_use]
    pub fn with(cfg: BoothCfg) -> ExpandBooth {
        ExpandBooth {
            cfg,
            counts: BoothCounts::default(),
        }
    }

    /// The pass with the settings of the knobs `synth.word.expand_booth.*`.
    ///
    /// # Errors
    /// `API0003` for a knob that is missing or has a bad value.
    pub fn from_knobs(knobs: &sc_api::knob::KnobValues) -> Result<ExpandBooth, Diagnostic> {
        let own = crate::knobs::ExpandBoothKnobs::from_values(knobs)?;
        Ok(ExpandBooth::with(BoothCfg {
            rows: own.rows,
            min_saved_stages: u32::try_from(own.min_saved_stages).unwrap_or(0),
            fault: None,
        }))
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "expand_booth",
        "Rewrite a product of two factors that are no constants as radix-4 Booth rows",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_metrics(&["rewritten", "rejected", "constant", "anchored"])
    .with_codes(&["SYN1731", "WRD0140"])
    .with_facts(&[Fact::Word], &[], &[])
    .with_input_kinds(&["mul", "macc"])
    .with_after(&["csa_merge"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for ExpandBooth {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.counts = BoothCounts::default();
        let (out, counts) = expand_booth(&subject.ir, &self.cfg)?;
        subject.ir = out;
        self.counts = counts;
        for (k, v) in [
            ("rewritten", counts.rewritten),
            ("rejected", counts.rejected),
            ("constant", counts.constant),
            ("anchored", counts.anchored),
        ] {
            env.events
                .metric(None, &format!("synth.expand_booth.{k}"), f64::from(v));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::stages;

    #[test]
    fn the_stages_are_the_dadda_series_below_the_height() {
        // 2, 3, 4, 6, 9, 13, 19, 28, 42, 63.
        let want = [
            (2, 0),
            (3, 1),
            (4, 2),
            (5, 3),
            (6, 3),
            (7, 4),
            (9, 4),
            (10, 5),
            (13, 5),
        ];
        for (h, s) in want {
            assert_eq!(stages(h), s, "height {h}");
        }
        assert_eq!(stages(63), 9);
        assert_eq!(stages(64), 10);
    }
}
