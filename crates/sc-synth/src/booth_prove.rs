//! The golden side of `synth.check` for the products that `legalize_booth` rewrote: the same
//! rewrite, used only where a proof that shares no builder with the pass says it is the
//! product.
//!
//! The stage `lower` records how it ran the pass (`Tops::booth`: the knobs and the delays of
//! the estimate), so [`golden_booth`] runs the pass on the merged Word IR of the golden side with
//! the same settings and makes the same choices, whatever the knobs and the library say at check
//! time. The pass hands over its claims (`BoothEvidence`: for each rewritten product the op, the
//! index of the term, the range of the new terms, the factors as it read them, and the
//! renumbering of each module). [`prove_booth`] proves each product from the Word IR before and
//! after the pass and from nothing else of the pass; a claim is only a guess at where to look.
//! A product that is not proved is put in the exclusion set of the pass, which runs again from
//! the same Word IR, so it stays the product and `lower` makes its AND rows, as `prove_macc`
//! treats a root it does not prove. The proof never refutes: the note `SYN1734` says why, and
//! the comparison of the netlist with this side decides.
//!
//! The proof of one product `(+/-) (X * Y) << shift` modulo `2^w` (`w` at most 256, the width of
//! a coefficient of `craft_prove::linear`), with the multiplicand `x` of `n` bits and the
//! multiplier `y` of `k` bits. No step builds a circuit or calls a solver; each is linear in the
//! bits of the rows.
//!
//! - The factors. The claimed `x` and `y` must read the two factors of the term in the Word IR
//!   before the pass: the factor itself, at its width and, when it is narrower than `w`, with the
//!   signedness of the extension of the term; or, for a factor of `w` bits that a `sext` or
//!   `zext` op makes, the operand of that op with the signedness of the op. `x` and `y` must be
//!   two values.
//! - (d) Placement. The terms of the op after the pass are the terms before it with each
//!   rewritten product replaced by its range, every other term the same (through the
//!   renumbering), and every other op of the design is the same ([`changed_outside`]). In the range every term is plain, has the sign of the product and sits at a
//!   column `shift + 2i` below `w`. The digits are those the columns show: `m = 1 +` the
//!   highest `i`.
//! - (a) Digits and (b) rows. Digit `i` has the window `y[2i-1], y[2i], y[2i+1]` (`y[-1] = 0`,
//!   above the top the sign bit or 0). For each value of the bits of the window that are not
//!   constants (at most 8) the terms at column `shift + 2i` are read back by an evaluation of
//!   their cones in the Word IR after the pass, bit by bit, with the bits of the window as
//!   constants and the bits of `x` as variables: each bit of a term must be a constant or one
//!   bit of `x` or its complement. The sum of the terms, with their extensions, signs and the
//!   column, is then a linear form over the bits of `x` modulo `2^w`, and it must be the form of
//!   `(+/-) d * X << (shift + 2i)` with `d = y[2i-1] + y[2i] - 2 y[2i+1]`. A term that reads a
//!   bit of `y` outside the window, or a sum that is a multiple of `X` for another digit, fails
//!   (a); a bit that is no bit of `x` (an AND of two signals, an op the evaluation does not read)
//!   or a sum that is no multiple of `X` fails (b). So each row and its carry-in are checked
//!   against the digit on every row of the truth table of the window, and algebraically in `x`.
//! - (c) Recoding. `sum_{i < m} d_i 4^i = Y` modulo `2^(w - shift)`, as a linear identity over
//!   the bits of `y` (exact coefficients, no search).
//!
//! Then the sum of the new terms is `sum_i (+/-) d_i X 4^i << shift = (+/-) (X * Y) << shift`
//! modulo `2^w` as functions of the bits of `x` and `y` (each digit as an identity over its
//! window and `x`, then (c)), which is the product the term stood for.
//!
//! Cost and parallelism: the products are proved in parallel (`craft_kernel::map_range`, in product
//! order, so the verdicts and the notes are the same at any thread count); one product costs at
//! most 8 evaluations of the cones of each digit, each cone visited once per evaluation and
//! bounded by [`MAX_STEPS`] ops. Memory: per thread, the memo of one evaluation (a vector of
//! bits per value of the cone).

#![allow(
    clippy::many_single_char_names,
    reason = "the names of the module documentation: w the width, t a term, x and y the factors, p a product, c and k coefficients"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_prove::linear::{Coef, Form};
use craft_word::{Ext, MaccTerm, OpId, OpKind, ValueId, WordIr};

use crate::codes::SYN1734;
use crate::legalize_booth::{
    BoothEvidence, BoothFault, BoothProduct, FactorRead, legalize_booth_with_evidence,
};
use crate::tops::BoothRecord;

/// The widest result the proof reads: the width of a coefficient.
const MAX_WIDTH: u32 = Coef::BITS;

/// The most ops one evaluation of the terms of one digit visits.
pub const MAX_STEPS: usize = 1 << 16;

/// The step of the proof that did not hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// The claimed factors do not read the term, or the product is of one value with itself,
    /// or the result is wider than the proof reads.
    Factors,
    /// (a) A term reads a bit of the multiplier outside its window, or the terms of a digit are
    /// the multiple of another digit.
    Digits,
    /// (b) A term is no linear form of the multiplicand, or the terms of a digit are no
    /// multiple of it.
    Rows,
    /// (c) The digits the columns show do not sum to the multiplier.
    Recoding,
    /// (d) The terms are not where they must be: another list, a product left, another sign,
    /// another column.
    Placement,
}

impl Step {
    /// The name in a note.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Step::Factors => "factors",
            Step::Digits => "(a) digits",
            Step::Rows => "(b) rows",
            Step::Recoding => "(c) recoding",
            Step::Placement => "(d) placement",
        }
    }
}

/// Why a product is not proved.
type Fail = (Step, String);

/// The verdict of each product of `ev`, in order: proved, or the step that failed and why.
#[must_use]
pub fn prove_booth(before: &WordIr, after: &WordIr, ev: &BoothEvidence) -> Vec<Result<(), Fail>> {
    // The layout of each rewritten op, once.
    let mut by_op: BTreeMap<OpId, Vec<&BoothProduct>> = BTreeMap::new();
    for p in &ev.products {
        by_op.entry(p.op).or_default().push(p);
    }
    let layouts: BTreeMap<OpId, Result<(), Fail>> = by_op
        .iter()
        .map(|(op, ps)| (*op, layout(before, after, ev, *op, ps)))
        .collect();
    let changed = changed_outside(before, after, ev);
    craft_kernel::map_range(ev.products.len(), |i| {
        let p = &ev.products[i];
        if let Some(why) = changed.get(&p.module.raw()) {
            return Err((Step::Placement, why.clone()));
        }
        layouts
            .get(&p.op)
            .cloned()
            .unwrap_or_else(|| Err((Step::Placement, "the op has no layout".to_owned())))?;
        prove_one(before, after, ev, p)
    })
}

/// (d), the part of the rest of the design: every op of the Word IR before the pass that is no
/// rewritten op is in the Word IR after it (through the renumbering of its module) with the same
/// kind, attributes, width and operands, or it is a `sext` or `zext` that nothing reads any more
/// and is gone. The ops the pass added are read only by the rewritten ops, whose terms the
/// layout and the proof of each product check. The modules where this does not hold, with the
/// reason; one task for each module (`craft_kernel::map_range`, in module order).
#[must_use]
pub fn changed_outside(
    before: &WordIr,
    after: &WordIr,
    ev: &BoothEvidence,
) -> BTreeMap<u32, String> {
    let modules = before.modules();
    let verdicts = craft_kernel::map_range(modules.len(), |k| {
        let m = modules[k];
        let rm = ev.remaps.get(&m.raw());
        let rewritten: BTreeSet<OpId> = ev
            .products
            .iter()
            .filter(|p| p.module == m)
            .map(|p| p.op)
            .collect();
        let live: BTreeSet<OpId> = after.ops_of(m).into_iter().collect();
        let after_value = |v: ValueId| rm.map_or(v, |r| r.after(v));
        for o in before.ops_of(m) {
            if rewritten.contains(&o) {
                continue;
            }
            let a = rm.map_or(o, |r| r.after_op(o));
            if !live.contains(&a) {
                if matches!(before.op_kind(o), OpKind::Sext | OpKind::Zext) {
                    continue;
                }
                return Some(format!("{o} ({}) is gone", before.op_kind(o).name()));
            }
            let args: Vec<ValueId> = before.op_args(o).iter().map(|v| after_value(*v)).collect();
            let same = after.op_kind(a) == before.op_kind(o)
                && after.op_attr(a) == before.op_attr(o)
                && after.op_args(a)[..] == args[..]
                && after.op_results(a).len() == before.op_results(o).len()
                && before.op_results(o).zip(after.op_results(a)).all(|(x, y)| {
                    before.value_width(ValueId::new(x)) == after.value_width(ValueId::new(y))
                });
            if !same {
                return Some(format!("{o} ({}) changed", before.op_kind(o).name()));
            }
        }
        None
    });
    modules
        .iter()
        .zip(verdicts)
        .filter_map(|(m, v)| {
            v.map(|why| {
                (
                    m.raw(),
                    format!(
                        "in module {}, outside the rewritten products: {why}",
                        before.module_name(*m)
                    ),
                )
            })
        })
        .collect()
}

fn result(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// The terms of a `macc`, or of a lone `mul` as one product term.
fn terms_of(ir: &WordIr, op: OpId) -> Option<Vec<MaccTerm>> {
    match ir.op_kind(op) {
        OpKind::Macc => ir.macc_terms_checked(op).ok(),
        OpKind::Mul => match ir.op_args(op)[..] {
            [a, b] => Some(vec![MaccTerm {
                sub: false,
                a,
                b: Some(b),
                ext: Ext::None,
                shift: 0,
            }]),
            _ => None,
        },
        _ => None,
    }
}

/// The renumbering of the module of `p` (none when the module did not change).
fn remap_of<'a>(
    ev: &'a BoothEvidence,
    p: &BoothProduct,
) -> Option<&'a craft_word::order::ReorderMap> {
    ev.remaps.get(&p.module.raw())
}

/// (d), the part of one op: its terms after the pass are those before with each rewritten
/// product replaced by its range.
fn layout(
    before: &WordIr,
    after: &WordIr,
    ev: &BoothEvidence,
    op: OpId,
    ps: &[&BoothProduct],
) -> Result<(), Fail> {
    let fail = |why: String| Err((Step::Placement, why));
    let Some(old) = terms_of(before, op) else {
        return fail(format!("{op} is no macc or mul before the pass"));
    };
    let Some(rm) = ps.first().and_then(|p| remap_of(ev, p)) else {
        return fail("the module has no renumbering".to_owned());
    };
    let new_op = rm.after_op(op);
    if after.op_kind(new_op) != OpKind::Macc {
        return fail(format!("{op} is no macc after the pass"));
    }
    let Ok(new) = after.macc_terms_checked(new_op) else {
        return fail(format!("the terms of {op} after the pass do not read"));
    };
    if after.value_width(result(after, new_op)) != before.value_width(result(before, op)) {
        return fail("the width of the op changed".to_owned());
    }
    let mut at = 0usize;
    for (i, t) in (0u32..).zip(&old) {
        if let Some(p) = ps.iter().find(|p| p.term == i) {
            if p.first as usize != at {
                return fail(format!(
                    "the rows of term {i} start at {}, not {at}",
                    p.first
                ));
            }
            at += p.count as usize;
            continue;
        }
        let kept = MaccTerm {
            a: rm.after(t.a),
            b: t.b.map(|b| rm.after(b)),
            ..*t
        };
        if new.get(at) != Some(&kept) {
            return fail(format!("term {i} is not kept at {at}"));
        }
        at += 1;
    }
    if at != new.len() {
        return fail(format!("the op has {} terms, the layout {at}", new.len()));
    }
    Ok(())
}

/// Whether the claim `c` reads the factor `v` of a term with the extension `ext` of a result of
/// `w` bits, in the Word IR before the pass.
fn reads(ir: &WordIr, c: &FactorRead, v: ValueId, ext: Ext, w: u32) -> bool {
    let wv = ir.value_width(v);
    if c.value == v && c.width == wv {
        return wv == w || c.signed == (ext == Ext::Sext);
    }
    if wv != w {
        return false;
    }
    let op = ir.value_op(v);
    let kind = ir.op_kind(op);
    matches!(kind, OpKind::Sext | OpKind::Zext)
        && ir.op_args(op).first() == Some(&c.value)
        && ir.value_width(c.value) == c.width
        && c.signed == (kind == OpKind::Sext)
}

/// A bit of a term while it is read back: a constant, a bit of `x`, or a bit of `y` that is
/// not in the window; with its complement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lit {
    C(bool),
    X(u32, bool),
    Y(u32, bool),
}

impl Lit {
    fn not(self) -> Lit {
        match self {
            Lit::C(b) => Lit::C(!b),
            Lit::X(j, c) => Lit::X(j, !c),
            Lit::Y(j, c) => Lit::Y(j, !c),
        }
    }

    fn same_signal(self, o: Lit) -> Option<bool> {
        match (self, o) {
            (Lit::X(a, p), Lit::X(b, q)) | (Lit::Y(a, p), Lit::Y(b, q)) if a == b => Some(p == q),
            _ => None,
        }
    }
}

/// The bits of the multiplicand and of the multiplier, and the constants of a window.
struct Leaves<'a> {
    x: ValueId,
    y: ValueId,
    window: &'a BTreeMap<u32, bool>,
}

/// The evaluation of the cones of the terms of one digit under one window.
struct Eval<'a> {
    ir: &'a WordIr,
    leaves: Leaves<'a>,
    memo: BTreeMap<ValueId, Vec<Lit>>,
    steps: usize,
}

fn gate(kind: OpKind, a: Lit, b: Lit) -> Result<Lit, Fail> {
    let out = match (kind, a, b) {
        (OpKind::And, Lit::C(false), _) | (OpKind::And, _, Lit::C(false)) => Lit::C(false),
        (OpKind::Or, Lit::C(true), _) | (OpKind::Or, _, Lit::C(true)) => Lit::C(true),
        (OpKind::And, Lit::C(true), l)
        | (OpKind::And, l, Lit::C(true))
        | (OpKind::Or, Lit::C(false), l)
        | (OpKind::Or, l, Lit::C(false)) => l,
        (OpKind::Xor, Lit::C(c), l) | (OpKind::Xor, l, Lit::C(c)) => {
            if c {
                l.not()
            } else {
                l
            }
        }
        _ => match (kind, a.same_signal(b)) {
            (OpKind::And | OpKind::Or, Some(true)) => a,
            (OpKind::And, Some(false)) => Lit::C(false),
            (OpKind::Or, Some(false)) => Lit::C(true),
            (OpKind::Xor, Some(same)) => Lit::C(!same),
            _ => {
                if let (Lit::Y(j, _), _) | (_, Lit::Y(j, _)) = (a, b) {
                    return Err((
                        Step::Digits,
                        format!("a term reads bit {j} of the multiplier outside the window"),
                    ));
                }
                return Err((
                    Step::Rows,
                    format!("a bit of a term is the {} of two signals", kind.name()),
                ));
            }
        },
    };
    Ok(out)
}

impl Eval<'_> {
    fn value(&mut self, v: ValueId) -> Result<Vec<Lit>, Fail> {
        if let Some(bits) = self.memo.get(&v) {
            return Ok(bits.clone());
        }
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err((
                Step::Rows,
                format!("the cones of a digit have more than {MAX_STEPS} ops"),
            ));
        }
        let ir = self.ir;
        let w = ir.value_width(v) as usize;
        let bits: Vec<Lit> = if v == self.leaves.x {
            (0..ir.value_width(v)).map(|j| Lit::X(j, false)).collect()
        } else if v == self.leaves.y {
            (0..ir.value_width(v))
                .map(|j| match self.leaves.window.get(&j) {
                    Some(b) => Lit::C(*b),
                    None => Lit::Y(j, false),
                })
                .collect()
        } else {
            let op = ir.value_op(v);
            let kind = ir.op_kind(op);
            let args = ir.op_args(op);
            let attr = ir.op_attr(op);
            match kind {
                OpKind::Const => {
                    let c = ir.const_bits(op);
                    (0..ir.value_width(v)).map(|j| Lit::C(c.bit(j))).collect()
                }
                OpKind::Extract => {
                    let a = self.value(args[0])?;
                    let low = attr[0] as usize;
                    a.get(low..low + w)
                        .map(<[Lit]>::to_vec)
                        .ok_or_else(|| (Step::Rows, "an extract past its operand".to_owned()))?
                }
                OpKind::Concat => {
                    let mut out = Vec::with_capacity(w);
                    for a in args.iter().rev() {
                        out.extend(self.value(*a)?);
                    }
                    out
                }
                OpKind::Replicate => {
                    let a = self.value(args[0])?;
                    let mut out = Vec::with_capacity(w);
                    for _ in 0..attr[0] {
                        out.extend_from_slice(&a);
                    }
                    out
                }
                OpKind::Zext | OpKind::Sext => {
                    let mut a = self.value(args[0])?;
                    let fill = if kind == OpKind::Sext {
                        *a.last().unwrap_or(&Lit::C(false))
                    } else {
                        Lit::C(false)
                    };
                    a.resize(w, fill);
                    a
                }
                OpKind::Not => self.value(args[0])?.into_iter().map(Lit::not).collect(),
                OpKind::And | OpKind::Or | OpKind::Xor => {
                    let mut acc = self.value(args[0])?;
                    for a in &args[1..] {
                        let b = self.value(*a)?;
                        for (x, y) in acc.iter_mut().zip(b) {
                            *x = gate(kind, *x, y)?;
                        }
                    }
                    acc
                }
                other => {
                    return Err((
                        Step::Rows,
                        format!(
                            "a term reads a {} op, which the proof does not read",
                            other.name()
                        ),
                    ));
                }
            }
        };
        if bits.len() != w {
            return Err((Step::Rows, "a value of another width".to_owned()));
        }
        self.memo.insert(v, bits.clone());
        Ok(bits)
    }
}

/// `2^j` modulo `2^256`.
fn pow2(j: u32) -> Coef {
    if j >= Coef::BITS {
        Coef::ZERO
    } else {
        Coef::ONE.wrapping_shl(j)
    }
}

/// `(+/-) c * X << col` modulo `2^w` over the bits of `x`.
fn multiple(w: u32, x: &FactorRead, c: i128, sub: bool, col: u32) -> Form<u32> {
    let mut f = Form::new(w);
    let c = Coef::from_i128(if sub { -c } else { c });
    for j in 0..x.width {
        let mut k = c.wrapping_mul(pow2(j + col));
        if x.signed && j + 1 == x.width {
            k = k.wrapping_neg();
        }
        f.add(j, k);
    }
    f
}

/// The window bit `j` of the multiplier: a constant 0, or the bit of `y` it reads.
fn window_bit(y: &FactorRead, j: i64) -> Option<u32> {
    let j = u32::try_from(j).ok()?;
    if j < y.width {
        Some(j)
    } else if y.signed {
        Some(y.width - 1)
    } else {
        None
    }
}

/// The proof of one product: the steps in the order of the module documentation.
fn prove_one(
    before: &WordIr,
    after: &WordIr,
    ev: &BoothEvidence,
    p: &BoothProduct,
) -> Result<(), Fail> {
    let w = before.value_width(result(before, p.op));
    if w == 0 || w > MAX_WIDTH {
        return Err((
            Step::Factors,
            format!("the result has {w} bits, above {MAX_WIDTH}"),
        ));
    }
    let Some(t) = terms_of(before, p.op).and_then(|ts| ts.get(p.term as usize).copied()) else {
        return Err((Step::Factors, "no such term before the pass".to_owned()));
    };
    let Some(b) = t.b else {
        return Err((Step::Factors, "the term is no product".to_owned()));
    };
    let (x, y) = (&p.x, &p.y);
    let claimed = (reads(before, x, t.a, t.ext, w) && reads(before, y, b, t.ext, w))
        || (reads(before, x, b, t.ext, w) && reads(before, y, t.a, t.ext, w));
    if !claimed {
        return Err((Step::Factors, "the factors do not read the term".to_owned()));
    }
    if x.value == y.value {
        return Err((
            Step::Factors,
            "the product is of one value with itself".to_owned(),
        ));
    }
    let Some(rm) = remap_of(ev, p) else {
        return Err((Step::Placement, "the module has no renumbering".to_owned()));
    };
    let new_op = rm.after_op(p.op);
    let Ok(new) = after.macc_terms_checked(new_op) else {
        return Err((
            Step::Placement,
            "the terms after the pass do not read".to_owned(),
        ));
    };
    let Some(range) = new.get(p.first as usize..(p.first + p.count) as usize) else {
        return Err((
            Step::Placement,
            "the range of the rows is past the terms".to_owned(),
        ));
    };
    let groups = placement(range, &t, w)?;
    let m = groups.keys().next_back().map_or(0, |i| i + 1);
    let (xa, ya) = (rm.after(x.value), rm.after(y.value));
    if after.value_width(xa) != x.width || after.value_width(ya) != y.width {
        return Err((
            Step::Factors,
            "the factors have other widths after the pass".to_owned(),
        ));
    }
    digits_and_rows(after, (x, xa), (y, ya), &groups, &t, w)?;
    recoding(y, m, t.shift, w)
}

/// Step (d): the rows of the range are plain terms with the sign of the product `t` at the
/// columns `shift + 2i` below `w`; the terms by digit.
fn placement(
    range: &[MaccTerm],
    t: &MaccTerm,
    w: u32,
) -> Result<BTreeMap<u32, Vec<MaccTerm>>, Fail> {
    // (d) Plain terms with the sign of the product at the columns `shift + 2i`.
    let mut groups: BTreeMap<u32, Vec<MaccTerm>> = BTreeMap::new();
    for n in range {
        if n.b.is_some() {
            return Err((
                Step::Placement,
                "a product term is left in its rows".to_owned(),
            ));
        }
        if n.sub != t.sub {
            return Err((
                Step::Placement,
                "a row has another sign than the product".to_owned(),
            ));
        }
        if n.shift < t.shift || !(n.shift - t.shift).is_multiple_of(2) || n.shift >= w {
            return Err((
                Step::Placement,
                format!(
                    "a row at column {}, no column shift + 2i below {w}",
                    n.shift
                ),
            ));
        }
        groups.entry((n.shift - t.shift) / 2).or_default().push(*n);
    }
    Ok(groups)
}

/// Steps (a) and (b): the terms of each digit are the digit times the multiplicand on every
/// value of its window. `x` and `y` come with their values after the pass.
fn digits_and_rows(
    after: &WordIr,
    (x, xa): (&FactorRead, ValueId),
    (y, ya): (&FactorRead, ValueId),
    groups: &BTreeMap<u32, Vec<MaccTerm>>,
    t: &MaccTerm,
    w: u32,
) -> Result<(), Fail> {
    let m = groups.keys().next_back().map_or(0, |i| i + 1);
    // (a) and (b): each digit on every value of its window.
    let empty = Vec::new();
    for i in 0..m {
        let col = t.shift + 2 * i;
        let terms = groups.get(&i).unwrap_or(&empty);
        let at = [-1i64, 0, 1].map(|o| window_bit(y, 2 * i64::from(i) + o));
        let mut vars: Vec<u32> = at.iter().flatten().copied().collect();
        vars.sort_unstable();
        vars.dedup();
        for pattern in 0..(1u32 << vars.len()) {
            let window: BTreeMap<u32, bool> = vars
                .iter()
                .enumerate()
                .map(|(k, j)| (*j, (pattern >> k) & 1 == 1))
                .collect();
            let bit = |o: Option<u32>| o.map_or(0i128, |j| i128::from(window[&j]));
            let d = bit(at[0]) + bit(at[1]) - 2 * bit(at[2]);
            let mut ev = Eval {
                ir: after,
                leaves: Leaves {
                    x: xa,
                    y: ya,
                    window: &window,
                },
                memo: BTreeMap::new(),
                steps: 0,
            };
            let mut sum = Form::new(w);
            for n in terms {
                let bits = ev.value(n.a)?;
                let wa = u32::try_from(bits.len()).unwrap_or(u32::MAX);
                for (j, l) in (0u32..).zip(&bits) {
                    let mut c = pow2(j + col);
                    if n.ext == Ext::Sext && j + 1 == wa {
                        c = c.wrapping_neg();
                    }
                    if n.sub {
                        c = c.wrapping_neg();
                    }
                    match *l {
                        Lit::C(true) => sum.add_constant(c),
                        Lit::C(false) => {}
                        Lit::X(k, compl) => sum.add_bit(k, compl, c),
                        Lit::Y(k, _) => {
                            return Err((
                                Step::Digits,
                                format!(
                                    "digit {i} reads bit {k} of the multiplier outside its window"
                                ),
                            ));
                        }
                    }
                }
            }
            if sum != multiple(w, x, d, t.sub, col) {
                let other = (-2..=2).find(|c| sum == multiple(w, x, *c, t.sub, col));
                return Err(match other {
                    Some(c) => (
                        Step::Digits,
                        format!("digit {i} is {c}, not {d}, on the window {pattern:03b}"),
                    ),
                    None => (
                        Step::Rows,
                        format!(
                            "the terms of digit {i} are no multiple of the multiplicand on the window {pattern:03b}"
                        ),
                    ),
                });
            }
        }
    }
    Ok(())
}

/// Step (c): the `m` digits sum to the multiplier `y`, modulo the columns below `w`.
fn recoding(y: &FactorRead, m: u32, shift: u32, w: u32) -> Result<(), Fail> {
    // (c) The digits sum to the multiplier, modulo the columns below `w`.
    let mut digits: Form<u32> = Form::new(w - shift);
    for i in 0..m {
        let four = pow2(2 * i);
        for (o, k) in [(-1i64, 1i128), (0, 1), (1, -2)] {
            if let Some(j) = window_bit(y, 2 * i64::from(i) + o) {
                digits.add(j, four.wrapping_mul(Coef::from_i128(k)));
            }
        }
    }
    let mut value: Form<u32> = Form::new(w - shift);
    for j in 0..y.width {
        let mut c = pow2(j);
        if y.signed && j + 1 == y.width {
            c = c.wrapping_neg();
        }
        value.add(j, c);
    }
    if digits != value {
        return Err((
            Step::Recoding,
            format!("the {m} digits of the rows do not sum to the multiplier"),
        ));
    }
    Ok(())
}

/// What [`golden_booth`] did.
#[derive(Debug)]
pub struct GoldenBooth {
    /// The Word IR with the proved products as Booth rows, and the claims of that run; `None`
    /// when the pass does not run on the golden side or rewrote nothing.
    pub rewritten: Option<(WordIr, BoothEvidence)>,
    /// The products proved and rewritten.
    pub proved: u64,
    /// The products that were not proved and stay products (`SYN1734`).
    pub excluded: u64,
    /// The notes `SYN1734`, in the order of the rounds and of the products.
    pub notes: Vec<Diagnostic>,
}

/// The pass `legalize_booth` on `merged` as the record `rec` says the stage `lower` ran it,
/// with the products of `exclude` left alone (the caller's: the roots whose counter tree was not
/// proved), each rewritten product proved by [`prove_booth`], and the pass run again without
/// the products that are not. `fault` is the test hook: a fault of the pass on this side only.
///
/// # Errors
/// The errors of the pass (`SYN1731`, `WRD0140`).
pub fn golden_booth(
    merged: &WordIr,
    rec: &BoothRecord,
    exclude: &BTreeSet<(OpId, u32)>,
    fault: Option<BoothFault>,
) -> Result<GoldenBooth, Diagnostic> {
    let mut out = GoldenBooth {
        rewritten: None,
        proved: 0,
        excluded: 0,
        notes: Vec::new(),
    };
    if !rec.rewrites() {
        return Ok(out);
    }
    let mut cfg = rec.cfg();
    cfg.exclude.clone_from(exclude);
    cfg.fault = fault;
    loop {
        let (ir, _, ev) = legalize_booth_with_evidence(merged, &cfg)?;
        if ev.products.is_empty() {
            return Ok(out);
        }
        let changed = changed_outside(merged, &ir, &ev);
        if let Some((m, why)) = changed
            .iter()
            .find(|(m, _)| !ev.products.iter().any(|p| p.module.raw() == **m))
        {
            // A change that no product explains: the run is not used at all.
            out.excluded += ev.products.len() as u64;
            out.notes.push(Diagnostic::new(
                SYN1734,
                format!(
                    "the run is not used, a module with no rewritten product changed ({m}): {why}"
                ),
            ));
            return Ok(out);
        }
        let verdicts = prove_booth(merged, &ir, &ev);
        let mut missed = false;
        for (p, v) in ev.products.iter().zip(&verdicts) {
            if let Err((step, why)) = v {
                missed = true;
                out.excluded += 1;
                cfg.exclude.insert((p.op, p.term));
                out.notes.push(Diagnostic::new(
                    SYN1734,
                    format!(
                        "the product {} of {} in module {}: {}: {why}",
                        p.term,
                        p.op,
                        merged.module_name(p.module),
                        step.name()
                    ),
                ));
            }
        }
        if !missed {
            out.proved = ev.products.len() as u64;
            out.rewritten = Some((ir, ev));
            return Ok(out);
        }
    }
}

/// The op of `merged` (the Word IR before the pass) whose result is the result of `op` of the
/// Word IR after it.
#[must_use]
pub fn op_before(merged: &WordIr, after: &WordIr, ev: &BoothEvidence, op: OpId) -> OpId {
    let m = after.op_module(op);
    let v = result(after, op);
    ev.remaps
        .get(&m.raw())
        .map_or(op, |rm| merged.value_op(rm.before(v)))
}
