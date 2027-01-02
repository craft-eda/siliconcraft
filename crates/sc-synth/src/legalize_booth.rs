//! `legalize_booth`: a product of two factors that are no constants as the rows of its radix-4
//! Booth digits, written as plain terms of a `macc`, where a delay estimate from the library
//! says the sum gets faster.
//!
//! The pass runs in the stage `lower` after `csa_merge` and `expand_mul`, before `Lower`. It
//! reads every product term of a `macc` and every lone `mul`; a product with a constant factor
//! (a `const` op, or a `sext` or `zext` of one: the reading of `lower`'s product form) stays as
//! it is. `lower` makes a `macc` of plain terms one counter tree and one final adder, so the
//! rows below reach the same tree as the AND rows do, and `lower` makes no choice. The choice
//! reads the cells of the target, so the pass is a `legalize_*` pass (the naming rule of the
//! root `AGENTS.md`).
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
//! n + 2)` bits (`X1`). With `one = y[2i] ^ y[2i-1]`, `two = y[2i+1] & !y[2i] & !y[2i-1] |
//! !y[2i+1] & y[2i] & y[2i-1]` and `neg = y[2i+1]`, the complement comes first: `t = X1 ^ neg`
//! (`neg` replicated to `R` bits), once per row, and `t2 = (t << 1) | neg` cut to `R` bits (a
//! `concat` of the low `R - 1` bits of `t` and the bit `neg`: bit 0 of `X1 << 1` is 0 and `0 ^
//! neg = neg`, so `t2 = (X1 << 1) ^ neg` with no gate). The row is `(one & t) | (two & t2)`, each
//! select replicated. Bit `j` of the row is then one AND-OR of the four signals `one`, `two`,
//! `t[j]` and `t[j-1]`, one cell of the AND-OR-invert class of any library, and the XOR of bit
//! `j` is shared by two neighbouring bits; a path from the selects crosses one cell. (Bit 0
//! reads `neg` itself for `t2[0]`, so a cover that wants `neg` in the other phase takes a NAND2
//! beside the cell; the bits above the top of `x` read one bit of `t` twice and are one AND-OR of
//! three signals.) For a digit that is not 0, `sext(row) = |d_i| x ^ neg`, the one's complement
//! of the multiple when the digit is negative; for the digit 0 (windows `000` and `111`) the row is 0. So the
//! carry-in of the row is `neg & (one | two) = y[2i+1] & !(y[2i] & y[2i-1])`, a plain term with
//! `zext` at the column of the row, and `sext(row) + carry_in = d_i * x` exactly for every
//! window. The row is a plain term with `sext` (none when `R = w`); the sign bit of the row
//! weighs negative in the tree of `lower` \[@bewick94\]. The new terms replace the product term
//! at its place in the list, digit by digit, the row before its carry-in. A bit of the window
//! that is a constant (`y[-1]`, the 0 above an unsigned multiplier) and a bit that is the same
//! sign bit twice are folded as the selects are made, so no op reads a constant select; a row
//! that is 0 is no term, and an op is made only when a select reads it.
//!
//! The choice (`mode`: `auto`, the default, `always` or `never`). `auto` estimates the delay of
//! the sum both ways with the cells of the library: `T_and = d(and2) + stages(h_and) * d_fa`
//! and `T_booth = d(xor2) + d(select) + stages(h_booth) * d_fa`, and takes the product when
//! `T_booth + margin_pct / 100 * T_and <= T_and` (knob `margin_pct`, 0 by default). `stages(h)`
//! is the count of the numbers of the series 2, 3, 4, 6, 9, 13, 19, ... (`d_{j+1} = floor(3 d_j
//! / 2)`) below `h`, the stages of a Dadda tree of height `h` \[@dadda65\]. With `others` = 1
//! (the constant row) + 1 for each other plain term + the rows of each other product (the AND
//! rows, or the canonical signed digits of a constant factor), `h_and = rows + others` (`rows`
//! = the AND rows of the multiplier, its stated width cut to the columns below `w`) and
//! `h_booth = digits + 1 + others` (the `+ 1` is the row of the carry-ins). `d_fa` is the
//! delay of the full adder from its slowest input to the sum (`tdm::CounterModel::full_adder_sum`,
//! the arcs of the smallest full adder cell at the gain of the cover, or `2 * d(xor2)` when the
//! library has no full adder cell with every arc), `d(and2)` and `d(xor2)` the delays of the
//! smallest cells of the classes of the 2-input AND and XOR, and `d(select)` that of the
//! smallest cell of the class of `a & b | c & d`, or `2 * d(and2)` (its cover by two levels of
//! the AND class, NAND2 included) when the library has none (`DelayEstimate`). A library
//! without an AND or XOR cell gives the unit delays of `CounterModel::gates` (XOR 2, AND 1,
//! select 2, full adder 4) and the note `SYN1732`: no
//! silent fallback. The first few products of a run get the note `SYN1733` with both
//! estimates. `rows = false` (the default) and `mode = never` turn the pass off; off it
//! changes nothing, so a run without it is reproduced bit for bit.
//!
//! The edits. A `macc` and a lone `mul` are rewritten in place (`WordIr::rewrite_op`: the same
//! op and result, its region tag kept), so a lone `mul` becomes a `macc` of plain terms of its
//! width. An op with an anchor is left alone (`rewrite_op` refuses it) and counted. The
//! `sext` and `zext` ops that were looked through and that nothing reads any more are killed.
//! The new ops carry the region tag of the op. The evidence of a run
//! ([`legalize_booth_with_evidence`]) lists each rewritten product (its op, its term, the range
//! of its new terms, the factors as read) and the renumbering of each module that changed; the
//! golden side of `synth.check` proves each product from it (`booth_prove.rs`) and never trusts
//! it.
//!
//! Cost and parallelism: one read-only scan of each module in parallel (`try_map_costed`,
//! costed by the op count) makes the plans; the edits are serial and edit-sized: the ops of the
//! rows of each rewritten product, one `rewrite_op` for each op, then one `kill_unread_among`
//! and `reorder_module` for each module that changed (O(module), only when a product changed).
//! The Word IR is cloned once. Peak memory is one plan for each module in flight. The output is
//! the same at any thread count: plans follow op order and every map is a `BTreeMap`.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::id::DpRegionId;
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::order::ReorderMap;
use craft_word::{
    Bits, Ext, MaccTerm, OpId, OpKind, OpSpec, Stage, ValueId, WModuleId, WordIr, check_stage,
};

use crate::codes::{SYN1731, SYN1732, SYN1733};
use crate::lower::const_digits;
use crate::matchlib::MatchLib;
use crate::tdm::{AND_DELAY, CounterModel, XOR_DELAY};
use crate::word::WordSubject;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoothFault {
    /// The carry-in terms are left out.
    NegDropped,
    /// The select of the double multiple takes `t`, not `t2`.
    TwoAsOne,
    /// A row term is a zero extension, not a sign extension.
    SignPositive,
    /// Digit `i` reads the window one bit too high.
    WindowShifted,
    /// The old product term stays beside its rows.
    KeepOld,
    /// The ops made do not carry the region tag of the op.
    DropTag,
    /// The carry-in is `neg` for every digit, also for the digit 0 of the window `111`.
    CarryInUnmasked,
    /// The terms of the highest digit made are left out.
    TopDigitDropped,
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
        BoothFault::CarryInUnmasked,
        BoothFault::TopDigitDropped,
    ];

    /// The name after `legalize_booth.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            BoothFault::NegDropped => "neg_dropped",
            BoothFault::TwoAsOne => "two_as_one",
            BoothFault::SignPositive => "sign_positive",
            BoothFault::WindowShifted => "window_shifted",
            BoothFault::KeepOld => "keep_old",
            BoothFault::DropTag => "drop_tag",
            BoothFault::CarryInUnmasked => "carry_in_unmasked",
            BoothFault::TopDigitDropped => "top_digit_dropped",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<BoothFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// Which products the pass takes (knob `synth.word.legalize_booth.mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BoothMode {
    /// The delay estimate decides.
    #[default]
    Auto,
    /// Every product of two factors that are no constants.
    Always,
    /// None: the pass changes nothing.
    Never,
}

impl BoothMode {
    /// Every mode, in a fixed order.
    pub const ALL: &'static [BoothMode] = &[BoothMode::Auto, BoothMode::Always, BoothMode::Never];

    /// The value of the knob.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            BoothMode::Auto => "auto",
            BoothMode::Always => "always",
            BoothMode::Never => "never",
        }
    }

    /// The mode called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<BoothMode> {
        Self::ALL.iter().copied().find(|m| m.name() == name)
    }
}

/// The delays of the estimate, in fs (in the units of [`CounterModel::gates`] when `unit`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoothDelays {
    /// The smallest cell of the 2-input AND class.
    pub and2_fs: u64,
    /// The smallest cell of the 2-input XOR class.
    pub xor2_fs: u64,
    /// The smallest cell of the class of `a & b | c & d`, else two levels of the AND class.
    pub select_fs: u64,
    /// The full adder from its slowest input to the sum.
    pub counter_fs: u64,
    /// The unit delays of [`CounterModel::gates`], not the cells of a library.
    pub unit: bool,
}

impl BoothDelays {
    /// The unit delays of the lowering: XOR 2, AND 1, a select of two levels 2, and the full
    /// adder of [`CounterModel::gates`] from its slowest input to the sum.
    #[must_use]
    pub fn units() -> BoothDelays {
        BoothDelays {
            and2_fs: AND_DELAY,
            xor2_fs: XOR_DELAY,
            select_fs: 2 * AND_DELAY,
            counter_fs: sum_arc(&CounterModel::gates()),
            unit: true,
        }
    }

    /// The delays of the cells of `lib` (see the module documentation).
    ///
    /// # Errors
    /// Why the library gives no delays: no usable cell of the 2-input AND or XOR class. The full
    /// adder is its cell, or two XOR when the library has no full adder cell with every arc. The caller takes [`BoothDelays::units`]
    /// and says so with `SYN1732`.
    pub fn from_lib(lib: &MatchLib) -> Result<BoothDelays, String> {
        let d = lib.delays();
        let fs = |ps: f64| crate::map::fs_of_ps(ps).and_then(|v| u64::try_from(v).ok());
        let (Some(and2), Some(xor2)) = (d.and2_ps.and_then(fs), d.xor2_ps.and_then(fs)) else {
            return Err(
                "the library has no usable cell of the 2-input AND or XOR class".to_owned(),
            );
        };
        Ok(BoothDelays {
            and2_fs: and2,
            xor2_fs: xor2,
            select_fs: d.and_or_ps.and_then(fs).unwrap_or(2 * and2),
            // A library with no full adder cell builds the sum of a counter as two XOR.
            counter_fs: CounterModel::full_adder_sum(lib).unwrap_or(2 * xor2),
            unit: false,
        })
    }
}

/// The delay of a full adder from its slowest input to the sum.
fn sum_arc(m: &CounterModel) -> u64 {
    m.fa.iter().map(|p| p[0]).max().unwrap_or(0)
}

/// The two estimates of one product.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoothEstimate {
    /// The height of the tree with the AND rows.
    pub h_and: u64,
    /// The height of the tree with the Booth rows and the row of the carry-ins.
    pub h_booth: u64,
    /// `d(and2) + stages(h_and) * d_fa`.
    pub t_and: u64,
    /// `d(xor2) + d(select) + stages(h_booth) * d_fa`.
    pub t_booth: u64,
}

impl BoothEstimate {
    /// The estimates of a product whose sum has the heights `h_and` and `h_booth`.
    #[must_use]
    pub fn of(d: &BoothDelays, h_and: u64, h_booth: u64) -> BoothEstimate {
        let t = |first: u64, h: u64| {
            first.saturating_add(u64::from(stages(h)).saturating_mul(d.counter_fs))
        };
        BoothEstimate {
            h_and,
            h_booth,
            t_and: t(d.and2_fs, h_and),
            t_booth: t(d.xor2_fs.saturating_add(d.select_fs), h_booth),
        }
    }

    /// Whether Booth wins by the share `margin_pct` (percent) of `t_and`.
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "delays in fs, far below 2^52")]
    pub fn takes(&self, margin_pct: f64) -> bool {
        // In hundredths, so an integral margin of integral delays is exact.
        self.t_booth as f64 * 100.0 + margin_pct * self.t_and as f64 <= self.t_and as f64 * 100.0
    }
}

/// The settings of the pass.
#[derive(Clone, Debug, PartialEq)]
pub struct BoothCfg {
    /// The pass rewrites products (knob `synth.word.legalize_booth.rows`); off it changes
    /// nothing.
    pub rows: bool,
    /// Which products it takes (knob `synth.word.legalize_booth.mode`).
    pub mode: BoothMode,
    /// The share of `T_and`, in percent, that Booth must win by (knob
    /// `synth.word.legalize_booth.margin_pct`).
    pub margin_pct: f64,
    /// The delays of the estimate.
    pub delays: BoothDelays,
    /// The products left alone: `(op, index of the term)`; a lone `mul` is its term 0. The
    /// golden side of `synth.check` puts a product here that it did not prove.
    pub exclude: BTreeSet<(OpId, u32)>,
    /// A fault for the tests.
    pub fault: Option<BoothFault>,
}

impl Default for BoothCfg {
    /// The pass on (the knob `rows` is off by default), with the defaults of the other knobs:
    /// `auto`, no margin, the unit delays.
    fn default() -> BoothCfg {
        BoothCfg {
            rows: true,
            mode: BoothMode::Auto,
            margin_pct: 0.0,
            delays: BoothDelays::units(),
            exclude: BTreeSet::new(),
            fault: None,
        }
    }
}

impl BoothCfg {
    /// Whether the pass changes anything: `rows` on and a mode that is not `never`.
    #[must_use]
    pub fn active(&self) -> bool {
        self.rows && self.mode != BoothMode::Never
    }
}

/// What the last run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BoothCounts {
    /// Products of two factors that are no constants.
    pub seen: u32,
    /// Products that became Booth rows.
    pub rewritten: u32,
    /// Products the estimate kept as AND rows.
    pub rejected: u32,
    /// Products with a constant factor, left alone.
    pub constant: u32,
    /// Products the choice took that stay, because their op has an anchor.
    pub anchored: u32,
    /// Products of the exclusion set, left alone.
    pub excluded: u32,
}

impl BoothCounts {
    fn add(&mut self, o: BoothCounts) {
        self.seen += o.seen;
        self.rewritten += o.rewritten;
        self.rejected += o.rejected;
        self.constant += o.constant;
        self.anchored += o.anchored;
        self.excluded += o.excluded;
    }
}

/// One factor as the pass read it: the value, its stated width and its signedness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FactorRead {
    /// The value (in the Word IR before the pass).
    pub value: ValueId,
    /// The stated width.
    pub width: u32,
    /// Signed (two's complement) or unsigned.
    pub signed: bool,
}

/// One rewritten product, as the pass claims it. IDs are those of the Word IR before the pass;
/// the new terms are terms `first .. first + count` of the op after it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoothProduct {
    /// The module.
    pub module: WModuleId,
    /// The `macc` or lone `mul`.
    pub op: OpId,
    /// The index of the product among the terms of the op (0 for a lone `mul`).
    pub term: u32,
    /// The first new term.
    pub first: u32,
    /// The number of new terms.
    pub count: u32,
    /// The multiplicand.
    pub x: FactorRead,
    /// The multiplier.
    pub y: FactorRead,
}

/// What a run claims: the rewritten products and the renumbering of each module that changed.
#[derive(Clone, Debug, Default)]
pub struct BoothEvidence {
    /// The rewritten products in module and op order.
    pub products: Vec<BoothProduct>,
    /// The renumbering of `reorder_module`, by the raw ID of each module that changed.
    pub remaps: BTreeMap<u32, ReorderMap>,
    /// The estimates of the first products of the run (`mode = auto` only): module, op, term,
    /// the two estimates and whether the product was taken.
    pub estimates: Vec<(WModuleId, OpId, u32, BoothEstimate, bool)>,
}

/// The most estimates a run keeps for its notes.
pub const NOTED_ESTIMATES: usize = 8;

/// The pass.
#[derive(Debug, Default)]
pub struct LegalizeBooth {
    /// The settings.
    pub cfg: BoothCfg,
    /// Why the estimate takes the unit delays (`SYN1732`), `None` for the cells of a library.
    pub unit_reason: Option<String>,
    /// What the last run did.
    pub counts: BoothCounts,
}

/// One factor read, and the extension op that was looked through to get it.
#[derive(Clone, Copy, Debug)]
struct Factor {
    v: ValueId,
    n: u32,
    signed: bool,
    through: Option<OpId>,
}

impl Factor {
    fn read(&self) -> FactorRead {
        FactorRead {
            value: self.v,
            width: self.n,
            signed: self.signed,
        }
    }
}

/// One term of the new list: kept, or a product made Booth rows with its multiplicand `x` and
/// multiplier `y`.
#[derive(Clone, Copy, Debug)]
enum Slot {
    Keep(MaccTerm),
    Booth {
        t: MaccTerm,
        index: u32,
        x: Factor,
        y: Factor,
    },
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
#[must_use]
pub fn stages(h: u64) -> u32 {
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

/// The terms of an op that may hold products: a `macc`, or a lone `mul` as one term.
fn terms_of(ir: &WordIr, op: OpId) -> Option<Vec<MaccTerm>> {
    match ir.op_kind(op) {
        OpKind::Mul => {
            let args = ir.op_args(op);
            let [a, b] = args[..] else { return None };
            Some(vec![MaccTerm {
                sub: false,
                a,
                b: Some(b),
                ext: Ext::None,
                shift: 0,
            }])
        }
        OpKind::Macc => ir.macc_terms_checked(op).ok(),
        _ => None,
    }
}

/// The plans of module `m`, what the choice did, and the first estimates.
type ModulePlan = (
    Vec<Plan>,
    BoothCounts,
    Vec<(WModuleId, OpId, u32, BoothEstimate, bool)>,
);

#[allow(
    clippy::many_single_char_names,
    reason = "m is the module, t a term, w the width, a and b the factors, x and y the roles, d the digits"
)]
fn plan_module(ir: &WordIr, m: WModuleId, cfg: &BoothCfg) -> ModulePlan {
    let mut plans = Vec::new();
    let mut counts = BoothCounts::default();
    let mut noted = Vec::new();
    for op in ir.ops_of(m) {
        let Some(terms) = terms_of(ir, op) else {
            continue;
        };
        let w = ir.value_width(result(ir, op));
        let rows: Vec<u32> = terms.iter().map(|t| rows_of(ir, t, w)).collect();
        let all: u64 = rows.iter().map(|r| u64::from(*r)).sum();
        let mut slots = Vec::with_capacity(terms.len());
        let mut taken = 0u32;
        for (index, (t, own)) in (0u32..).zip(terms.iter().zip(&rows)) {
            let Some(b) = t.b else {
                slots.push(Slot::Keep(*t));
                continue;
            };
            if const_value(ir, t.a).is_some() || const_value(ir, b).is_some() {
                counts.constant += 1;
                slots.push(Slot::Keep(*t));
                continue;
            }
            counts.seen += 1;
            if cfg.exclude.contains(&(op, index)) {
                counts.excluded += 1;
                slots.push(Slot::Keep(*t));
                continue;
            }
            let (fa, fb) = (factor(ir, t.a, t.ext, w), factor(ir, b, t.ext, w));
            let (da, db) = (digits(&fa, t.shift, w), digits(&fb, t.shift, w));
            let (x, y, d) = if da < db { (fb, fa, da) } else { (fa, fb, db) };
            let take = match cfg.mode {
                BoothMode::Always => true,
                BoothMode::Never => false,
                BoothMode::Auto => {
                    // The constant row and the rows of the other terms.
                    let others = 1 + all - u64::from(*own);
                    let h_and = u64::from(and_rows(&y, t.shift, w)) + others;
                    let h_booth = u64::from(d) + 1 + others;
                    let e = BoothEstimate::of(&cfg.delays, h_and, h_booth);
                    let take = e.takes(cfg.margin_pct);
                    if noted.len() < NOTED_ESTIMATES {
                        noted.push((m, op, index, e, take));
                    }
                    take
                }
            };
            if take {
                taken += 1;
                slots.push(Slot::Booth { t: *t, index, x, y });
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
    (plans, counts, noted)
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

    /// `x` where `s` is 1, else 0; `None` for a select that is 0. `x` is made only when the
    /// select may be 1.
    fn select(
        &mut self,
        s: Sig,
        r: u32,
        x: impl FnOnce(&mut Self) -> Result<ValueId, Diagnostic>,
    ) -> Result<Option<ValueId>, Diagnostic> {
        match s {
            Sig::C(false) => Ok(None),
            Sig::C(true) => Ok(Some(x(self)?)),
            Sig::P(..) => {
                let v = self.value(s)?;
                let rep = self.replicate(v, r)?;
                let x = x(self)?;
                Ok(Some(self.nary(OpKind::And, &[rep, x])?))
            }
        }
    }

    /// `x ^ s` on all `r` bits of `x`.
    fn complement_if(&mut self, x: ValueId, s: Sig, r: u32) -> Result<ValueId, Diagnostic> {
        match s {
            Sig::C(false) => Ok(x),
            Sig::C(true) => self.nary(OpKind::Not, &[x]),
            Sig::P(..) => {
                let v = self.value(s)?;
                let rep = self.replicate(v, r)?;
                self.nary(OpKind::Xor, &[x, rep])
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

/// The row `(one & t) | (two & t2)` of `r` bits, `t = X1 ^ neg` and `t2 = concat(t[r-2:0], neg)`,
/// `None` when it is 0.
#[allow(
    clippy::many_single_char_names,
    reason = "b is the builder, r the row width, t the complemented multiplicand"
)]
fn booth_row(
    b: &mut Build<'_>,
    (x1, r): (ValueId, u32),
    (one, two, neg): (Sig, Sig, Sig),
    fault: Option<BoothFault>,
) -> Result<Option<ValueId>, Diagnostic> {
    if one == Sig::C(false) && two == Sig::C(false) {
        return Ok(None);
    }
    let t = b.complement_if(x1, neg, r)?;
    let m1 = b.select(one, r, |_| Ok(t))?;
    let m2 = b.select(two, r, |b| {
        if fault == Some(BoothFault::TwoAsOne) {
            return Ok(t);
        }
        // `t2 = (t << 1) | neg`: the low `r - 1` bits of `t` above the bit `neg`.
        let nb = b.value(neg)?;
        if r == 1 {
            return Ok(nb);
        }
        let below = b.op(OpSpec::Extract {
            a: t,
            low: 0,
            width: r - 1,
        })?;
        b.nary(OpKind::Concat, &[below, nb])
    })?;
    Ok(match (m1, m2) {
        (Some(u), Some(v)) => Some(b.nary(OpKind::Or, &[u, v])?),
        (u, v) => u.or(v),
    })
}

/// The bits of the window of a digit: `(neg, y0, ym1)`, `neg` the top one.
type Window = (Sig, Sig, Sig);

/// The window of the digit at the bits `at - 1`, `at` and `at + 1` of `y` and its selects
/// `(one, two)`.
fn digit_selects(
    b: &mut Build<'_>,
    y: &Factor,
    at: i64,
) -> Result<((Sig, Sig), Window), Diagnostic> {
    let ym1 = window_bit(b, y, at - 1)?;
    let y0 = window_bit(b, y, at)?;
    let neg = window_bit(b, y, at + 1)?;
    let one = b.xor(y0, ym1)?;
    let plus = b.and_all(&[neg, y0.not(), ym1.not()])?;
    let minus = b.and_all(&[neg.not(), y0, ym1])?;
    let two = b.or(plus, minus)?;
    Ok(((one, two), (neg, y0, ym1)))
}

/// The carry-in of the row of a digit with the window bits `(neg, y0, ym1)`: `neg` when the
/// digit is not 0.
fn carry_in(
    b: &mut Build<'_>,
    (neg, y0, ym1): Window,
    fault: Option<BoothFault>,
) -> Result<Sig, Diagnostic> {
    if fault == Some(BoothFault::CarryInUnmasked) {
        return Ok(neg);
    }
    let zero_digit = b.and(y0, ym1)?;
    b.and(neg, zero_digit.not())
}

/// The terms of the Booth rows of the product term `t` of a result of `w` bits.
#[allow(
    clippy::many_single_char_names,
    reason = "b is the builder, t the term, x and y the factors, w the width, r the row width"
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
    let row_ext = match (r < w, fault) {
        (false, _) => Ext::None,
        (true, Some(BoothFault::SignPositive)) => Ext::Zext,
        (true, _) => Ext::Sext,
    };
    let carry_ext = if w == 1 { Ext::None } else { Ext::Zext };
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
        let ((one, two), window) = digit_selects(b, y, at)?;
        let row = booth_row(b, (x1, r), (one, two, window.0), fault)?;
        if let Some(row) = row {
            out.push(MaccTerm {
                sub: t.sub,
                a: row,
                b: None,
                ext: row_ext,
                shift: col,
            });
        }
        let carry = carry_in(b, window, fault)?;
        if carry != Sig::C(false) && fault != Some(BoothFault::NegDropped) {
            let a = b.value(carry)?;
            out.push(MaccTerm {
                sub: t.sub,
                a,
                b: None,
                ext: carry_ext,
                shift: col,
            });
        }
    }
    if fault == Some(BoothFault::TopDigitDropped)
        && let Some(top) = out.iter().map(|n| n.shift).max()
    {
        out.retain(|n| n.shift != top);
    }
    if fault == Some(BoothFault::KeepOld) {
        out.push(*t);
    }
    Ok(out)
}

/// Applies the plans of module `m`; gives the claims of the rewritten products and the
/// renumbering of the module.
fn apply_module(
    out: &mut WordIr,
    m: WModuleId,
    plans: &[Plan],
    fault: Option<BoothFault>,
) -> Result<(Vec<BoothProduct>, ReorderMap), Diagnostic> {
    let mut through: Vec<OpId> = Vec::new();
    let mut products = Vec::new();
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
                Slot::Booth { t, index, x, y } => {
                    through.extend(x.through.into_iter().chain(y.through));
                    let made = booth_terms(&mut b, (t, x, y), p.w, fault)?;
                    products.push(BoothProduct {
                        module: m,
                        op: p.op,
                        term: *index,
                        first: u32::try_from(terms.len()).unwrap_or(u32::MAX),
                        count: u32::try_from(made.len()).unwrap_or(u32::MAX),
                        x: x.read(),
                        y: y.read(),
                    });
                    terms.extend(made);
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
    let remap = out.reorder_module(m, &order)?;
    Ok((products, remap))
}

fn refused(name: &str, d: &Diagnostic) -> Diagnostic {
    Diagnostic::new(SYN1731, format!("module {name}: an edit: {}", d.message))
}

/// The products of `ir` that the choice takes as Booth rows, and what the run did.
///
/// # Errors
/// `WRD0140` for an input or output that the stage `refine_undef` refuses, `SYN1731` when an
/// edit is refused (a fault of the pass).
pub fn legalize_booth(ir: &WordIr, cfg: &BoothCfg) -> Result<(WordIr, BoothCounts), Diagnostic> {
    legalize_booth_with_evidence(ir, cfg).map(|(out, counts, _)| (out, counts))
}

/// As [`legalize_booth`], with the claims of the run.
///
/// # Errors
/// As [`legalize_booth`].
pub fn legalize_booth_with_evidence(
    ir: &WordIr,
    cfg: &BoothCfg,
) -> Result<(WordIr, BoothCounts, BoothEvidence), Diagnostic> {
    if let Some(d) = check_stage(ir, Stage::RefineUndef).into_iter().next() {
        return Err(d);
    }
    let mut counts = BoothCounts::default();
    let mut evidence = BoothEvidence::default();
    if !cfg.active() {
        return Ok((ir.clone(), counts, evidence));
    }
    let modules: Vec<WModuleId> = ir
        .modules()
        .into_iter()
        .filter(|m| !ir.is_library(*m))
        .collect();
    let plans = try_map_costed(
        &modules,
        |m| ir.ops_of(*m).len() as u64,
        |_, m| Ok::<_, Diagnostic>(plan_module(ir, *m, cfg)),
    )?;
    let mut out = ir.clone();
    for (m, (plan, c, noted)) in modules.iter().zip(plans) {
        counts.add(c);
        let room = NOTED_ESTIMATES.saturating_sub(evidence.estimates.len());
        evidence.estimates.extend(noted.into_iter().take(room));
        if plan.is_empty() {
            continue;
        }
        let name = out.module_name(*m).to_owned();
        let (products, remap) =
            apply_module(&mut out, *m, &plan, cfg.fault).map_err(|d| refused(&name, &d))?;
        evidence.products.extend(products);
        evidence.remaps.insert(m.raw(), remap);
    }
    if let Some(d) = check_stage(&out, Stage::RefineUndef).into_iter().next() {
        return Err(d);
    }
    Ok((out, counts, evidence))
}

impl LegalizeBooth {
    /// The pass with the settings `cfg`.
    #[must_use]
    pub fn with(cfg: BoothCfg) -> LegalizeBooth {
        LegalizeBooth {
            cfg,
            unit_reason: None,
            counts: BoothCounts::default(),
        }
    }

    /// The pass with the settings of the knobs `synth.word.legalize_booth.*` and the unit
    /// delays; the stage sets the delays of its library with [`LegalizeBooth::with_lib`].
    ///
    /// # Errors
    /// `API0003` for a knob that is missing or has a bad value.
    pub fn from_knobs(knobs: &craft_api::knob::KnobValues) -> Result<LegalizeBooth, Diagnostic> {
        let own = crate::knobs::LegalizeBoothKnobs::from_values(knobs)?;
        Ok(LegalizeBooth::with(BoothCfg {
            rows: own.rows,
            // The knob holds one of the names (`one_of`).
            mode: BoothMode::parse(&own.mode).unwrap_or_default(),
            margin_pct: own.margin_pct,
            ..BoothCfg::default()
        }))
    }

    /// The pass with the delays of the cells of `lib`, or the unit delays and the reason
    /// (`SYN1732`) when the library gives none.
    #[must_use]
    pub fn with_lib(mut self, lib: &MatchLib) -> LegalizeBooth {
        match BoothDelays::from_lib(lib) {
            Ok(d) => {
                self.cfg.delays = d;
                self.unit_reason = None;
            }
            Err(why) => self.with_units(why),
        }
        self
    }

    /// Takes the unit delays for the reason `why` (`SYN1732`).
    pub fn with_units(&mut self, why: String) {
        self.cfg.delays = BoothDelays::units();
        self.unit_reason = Some(why);
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "legalize_booth",
        "Rewrite a product of two factors that are no constants as radix-4 Booth rows where the delay estimate of the library takes it",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_metrics(&[
        "seen",
        "rewritten",
        "rejected",
        "constant",
        "anchored",
    ])
    .with_codes(&["SYN1731", "SYN1732", "SYN1733", "WRD0140"])
    .with_facts(&[Fact::Word], &[], &[])
    .with_input_kinds(&["mul", "macc"])
    .with_after(&["csa_merge"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for LegalizeBooth {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.counts = BoothCounts::default();
        let (out, counts, evidence) = legalize_booth_with_evidence(&subject.ir, &self.cfg)?;
        subject.ir = out;
        self.counts = counts;
        if self.cfg.active()
            && self.cfg.mode == BoothMode::Auto
            && let Some(why) = &self.unit_reason
        {
            env.emit(Diagnostic::new(
                SYN1732,
                format!("the estimate of the Booth rows takes the unit delays: {why}"),
            ));
        }
        for (m, op, term, e, take) in &evidence.estimates {
            env.emit(Diagnostic::new(
                SYN1733,
                format!(
                    "the product {term} of {op} in module {}: T_and = {} and T_booth = {} {} (heights {} and {}, margin {} %): {}",
                    subject.ir.module_name(*m),
                    e.t_and,
                    e.t_booth,
                    if self.cfg.delays.unit { "units" } else { "fs" },
                    e.h_and,
                    e.h_booth,
                    self.cfg.margin_pct,
                    if *take { "Booth rows" } else { "AND rows" }
                ),
            ));
        }
        for (k, v) in [
            ("seen", counts.seen),
            ("rewritten", counts.rewritten),
            ("rejected", counts.rejected),
            ("constant", counts.constant),
            ("anchored", counts.anchored),
        ] {
            env.events
                .metric(None, &format!("synth.legalize_booth.{k}"), f64::from(v));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{BoothDelays, BoothEstimate, stages};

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

    #[test]
    fn the_unit_estimate_is_the_gates_of_the_lowering() {
        let d = BoothDelays::units();
        assert_eq!(
            (d.and2_fs, d.xor2_fs, d.select_fs, d.counter_fs),
            (1, 2, 2, 4)
        );
        // Heights 18 and 11: 6 and 5 stages.
        let e = BoothEstimate::of(&d, 18, 11);
        assert_eq!((e.t_and, e.t_booth), (1 + 6 * 4, 4 + 5 * 4));
        assert!(e.takes(0.0));
        // 24 against 25: a margin of 4 % (1 fs) takes it, 5 % does not.
        assert!(e.takes(4.0));
        assert!(!e.takes(5.0));
    }
}
