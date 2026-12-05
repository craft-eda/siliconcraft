//! `csa_merge`: the sums that are real addend trees become one `macc` op.
//!
//! The frontend writes `a + b + c` as two nested two-operand `add` ops and `a * b + c` as a
//! `mul` under an `add`. A carry-propagate adder in the middle of such a sum is waste, because
//! the sum modulo `2^w` of the root does not depend on where the carries are resolved. The pass
//! finds the maximal tree of ops that are only addends of a root and rewrites the root, in
//! place ([`WordIr::rewrite_op`]: the same `OpId` and result, so every reader stays and no op
//! is moved), into one `macc` with a term for each addend. The ops inside the tree are killed.
//! The lowering then makes one counter tree and one final adder of it (`lower/macc.rs`).
//!
//! The rules are the ones the lowering applied before the pass existed (`lower/tree.rs`):
//!
//! - A tree is made of `add`, `sub`, `neg` (a sign for each branch), `mul` (a product term),
//!   `shl` by a constant (the shift of a term) and the zero or sign extension of a narrower
//!   value (one term with an extension; a narrower value under it stays one operand whatever op
//!   makes it, because the truncation at its own width does not commute with the sum of the
//!   root). Every other value is one plain term. Constants are plain terms.
//! - Every value inside a tree has exactly one reader, which is the next node of the tree, and
//!   the width of the root. A value with another reader ends the tree there and is lowered
//!   once, by its own tree or op, so no logic is duplicated.
//! - A tree is formed with three terms or more, or with a product (a `neg` of a product is one
//!   term). A lone `mul`, a two-operand `add` of plain values and a `neg` of a plain value are
//!   never touched.
//! - An inner op joins only when it has the region tag of the root, and an op is no root when its
//!   only reader would take it in (the same rule, `absorbed`). The verifier allows no anchor on
//!   an `add`, `sub`, `neg`, `mul`, `shl`, `zext` or `sext` (`WRD0156`), so no op of a tree has
//!   one; the pass tests for it all the same (an anchored op is never rewritten or joined: a
//!   record names the free values of an anchor), and no case can state it.
//!
//! Sources: the sum of the rows of a counter tree is independent of where the carries are
//! resolved (Dadda, `[@dadda65]`; Wallace 1964); the op and its terms follow `$macc` of Yosys
//! (`alumacc`, `maccmap`).
//!
//! Parallel work. The reader counts of a module are a dense table of atomics sized by the
//! values of the module (one count and one sum of reader IDs per value: with a count of one,
//! the sum is the one reader). The chunks of ops are read in parallel by `sc_kernel::map_range`
//! (`CHUNK` ops each, read-only, results in chunk order, so the plans do not depend on the
//! thread count); each chunk finds its roots and walks their trees. The rewrites are serial and
//! edit-sized: one `rewrite_op` for each root in op order and one `kill_ops` for each module
//! that has a tree (it is O(ops of the module), run only when a tree exists). Peak memory is
//! the table of the module plus the plans of the chunks in flight (each at most the terms of the
//! trees it found).

#![allow(
    clippy::many_single_char_names,
    reason = "w width, m module, a b factors, k shift, v value, x operand"
)]

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU32, Ordering};

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_core::id::DpRegionId;
use sc_kernel::{Env, map_range};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use sc_word::{
    Ext, MaccTerm, OpId, OpKind, OpSpec, Stage, ValueId, ValueRank, WModuleId, WordIr, check_stage,
};

use crate::codes::SYN1723;
use crate::word::WordSubject;

/// The ops of one chunk that the pass reads together.
pub const CHUNK: usize = 1 << 10;

/// The widest plain root that the golden side takes (the proof of a counter tree reads sums of
/// at most this many bits).
pub const GOLDEN_PLAIN_LIMIT: u32 = 127;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CsaFault {
    /// Every term after the first that a `sub` or `neg` makes negative keeps its sign.
    SignFlip,
    /// The constant shift of a term is dropped.
    ShiftDropped,
    /// A value with two readers joins the tree (the other reader keeps its op).
    TwoReaders,
    /// A sign extension is taken as a zero extension.
    ExtensionIgnored,
}

impl CsaFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [CsaFault] = &[
        CsaFault::SignFlip,
        CsaFault::ShiftDropped,
        CsaFault::TwoReaders,
        CsaFault::ExtensionIgnored,
    ];

    /// The name after `csa_merge.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            CsaFault::SignFlip => "sign_flip",
            CsaFault::ShiftDropped => "shift_dropped",
            CsaFault::TwoReaders => "two_readers",
            CsaFault::ExtensionIgnored => "extension_ignored",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<CsaFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the pass does.
#[derive(Clone, Debug, Default)]
pub struct CsaCfg {
    /// The pattern set `trees` is off: the pass changes nothing (`synth.word.csa_merge.trees`
    /// on is the default of the flow; this is the switch, so the field is `off`).
    pub off: bool,
    /// A fault for the tests.
    pub fault: Option<CsaFault>,
    /// Roots that stay as they are (the exclusion set of the golden side: the roots that could
    /// not be proved).
    pub exclude: BTreeSet<OpId>,
    /// A root without a product wider than this is not rewritten (the golden side).
    pub plain_limit: Option<u32>,
}

/// What a run hands over as its evidence.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CsaEvidence {
    /// The roots it rewrote, in module order and then op order.
    pub roots: Vec<OpId>,
    /// The roots without a product that `plain_limit` kept out.
    pub wide: u64,
    /// The ops it killed.
    pub killed: u64,
}

/// One tree found: the root, its terms in the order of the sum, the ops inside it.
#[derive(Clone, Debug)]
struct Plan {
    root: OpId,
    width: u32,
    terms: Vec<MaccTerm>,
    inner: Vec<OpId>,
}

/// The readers of the values of a module: how many, and the sum of their op IDs (the one
/// reader when the count is one).
struct Readers {
    rank: ValueRank,
    count: Vec<AtomicU32>,
    sum: Vec<AtomicU32>,
}

impl Readers {
    fn new(ir: &WordIr, ops: &[OpId]) -> Readers {
        let rank = ValueRank::of_results(ir, ops);
        let n = rank.len();
        let count: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(0)).collect();
        let sum: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(0)).collect();
        let chunks = ops.len().div_ceil(CHUNK);
        let _done: Vec<()> = map_range(chunks, |c| {
            for op in &ops[c * CHUNK..((c + 1) * CHUNK).min(ops.len())] {
                for a in ir.op_args(*op) {
                    if let Some(r) = rank.rank(a.raw()) {
                        count[r as usize].fetch_add(1, Ordering::Relaxed);
                        sum[r as usize].fetch_add(op.raw(), Ordering::Relaxed);
                    }
                }
            }
        });
        Readers { rank, count, sum }
    }

    /// The number of reads of `v`.
    fn count(&self, v: ValueId) -> u32 {
        self.rank
            .rank(v.raw())
            .map_or(0, |r| self.count[r as usize].load(Ordering::Relaxed))
    }

    /// The only reader of `v`, when it has exactly one.
    fn only(&self, v: ValueId) -> Option<OpId> {
        let r = self.rank.rank(v.raw())? as usize;
        (self.count[r].load(Ordering::Relaxed) == 1)
            .then(|| OpId::new(self.sum[r].load(Ordering::Relaxed)))
    }
}

/// One walk: the module's reader table and the rules.
struct Walk<'a> {
    ir: &'a WordIr,
    rd: &'a Readers,
    fault: Option<CsaFault>,
}

impl Walk<'_> {
    /// The shift of a `shl` whose amount is a constant (`u32::MAX` for a huge one), or `None`.
    fn const_shift(&self, op: OpId) -> Option<u32> {
        if self.ir.op_kind(op) != OpKind::Shl {
            return None;
        }
        let args = self.ir.op_args(op);
        let amount = self.ir.value_op(*args.get(1)?);
        if self.ir.op_kind(amount) != OpKind::Const {
            return None;
        }
        let bits = self.ir.const_bits(amount);
        Some(match bits.words() {
            [] => 0,
            [x, rest @ ..] if rest.iter().all(|r| *r == 0) => *x,
            _ => u32::MAX,
        })
    }

    /// True when the value `v` is a node inside a tree: its only reader is an `add`, `sub` or
    /// `neg`, or a constant `shl` that is inside one in turn.
    fn absorbed(&self, v: ValueId) -> bool {
        let Some(r) = self.rd.only(v) else {
            return false;
        };
        // The reader takes the value in only when `collect` would: the same tag, no anchor (an
        // anchor on these ops is `WRD0156`, so the test is a guard).
        let own = self.ir.value_op(v);
        if self.ir.op_dp_region(r) != self.ir.op_dp_region(own)
            || self.ir.op_anchor(r).is_some()
            || self.ir.op_anchor(own).is_some()
        {
            return false;
        }
        match self.ir.op_kind(r) {
            OpKind::Add | OpKind::Sub | OpKind::Neg => true,
            OpKind::Shl => {
                self.const_shift(r).is_some()
                    && self.ir.op_args(r).first() == Some(&v)
                    && self
                        .ir
                        .op_results(r)
                        .next()
                        .is_some_and(|x| self.absorbed(ValueId::new(x)))
            }
            _ => false,
        }
    }

    /// Whether the value `v` is inside the tree of a root of width `w` and tag `tag`: one
    /// reader (two under the fault `TwoReaders`), the width of the root, the tag of the root, no
    /// anchor.
    fn inner(&self, v: ValueId, w: u32, tag: Option<DpRegionId>) -> bool {
        let n = self.rd.count(v);
        let readers = n == 1 || (n == 2 && self.fault == Some(CsaFault::TwoReaders));
        let op = self.ir.value_op(v);
        readers
            && self.ir.value_width(v) == w
            && self.ir.op_dp_region(op) == tag
            && self.ir.op_anchor(op).is_none()
    }

    /// Collects the terms of the value `v` (negated when `neg`, shifted by `shift`) into `out`,
    /// and the ops that are inside the tree into `skip`.
    #[allow(
        clippy::too_many_arguments,
        reason = "the tree walk: root width and tag, value, sign, shift and the two outputs"
    )]
    fn collect(
        &self,
        (w, tag): (u32, Option<DpRegionId>),
        v: ValueId,
        neg: bool,
        shift: u32,
        out: &mut Vec<MaccTerm>,
        skip: &mut Vec<OpId>,
    ) {
        let op = self.ir.value_op(v);
        let plain = |out: &mut Vec<MaccTerm>| {
            out.push(MaccTerm {
                sub: neg,
                a: v,
                b: None,
                ext: Ext::None,
                shift,
            });
        };
        if !self.inner(v, w, tag) {
            plain(out);
            return;
        }
        let args = self.ir.op_args(op);
        match self.ir.op_kind(op) {
            OpKind::Add => {
                skip.push(op);
                for a in args {
                    self.collect((w, tag), a, neg, shift, out, skip);
                }
            }
            OpKind::Sub if args.len() == 2 => {
                skip.push(op);
                self.collect((w, tag), args[0], neg, shift, out, skip);
                self.collect((w, tag), args[1], !neg, shift, out, skip);
            }
            OpKind::Neg if args.len() == 1 => {
                skip.push(op);
                self.collect((w, tag), args[0], !neg, shift, out, skip);
            }
            OpKind::Mul if args.len() == 2 => {
                skip.push(op);
                out.push(MaccTerm {
                    sub: neg,
                    a: args[0],
                    b: Some(args[1]),
                    ext: Ext::None,
                    shift,
                });
            }
            OpKind::Shl => match self.const_shift(op) {
                Some(k) => {
                    skip.push(op);
                    // A shift of `w` or more leaves nothing: the addend is 0.
                    if let Some(s) = shift.checked_add(k).filter(|s| *s < w) {
                        self.collect((w, tag), args[0], neg, s, out, skip);
                    }
                }
                None => plain(out),
            },
            k @ (OpKind::Zext | OpKind::Sext) if args.len() == 1 => {
                let x = args[0];
                if self.ir.value_width(x) < w {
                    skip.push(op);
                    let sign = k == OpKind::Sext && self.fault != Some(CsaFault::ExtensionIgnored);
                    out.push(MaccTerm {
                        sub: neg,
                        a: x,
                        b: None,
                        ext: if sign { Ext::Sext } else { Ext::Zext },
                        shift,
                    });
                } else {
                    plain(out);
                }
            }
            _ => plain(out),
        }
    }

    /// The tree of `root`, when it is a real one and no rule keeps it out.
    fn plan(&self, root: OpId, cfg: &CsaCfg, wide: &mut u64) -> Option<Plan> {
        let kind = self.ir.op_kind(root);
        if !matches!(kind, OpKind::Add | OpKind::Sub | OpKind::Neg) {
            return None;
        }
        let res = ValueId::new(self.ir.op_results(root).next()?);
        if self.absorbed(res) || cfg.exclude.contains(&root) || self.ir.op_anchor(root).is_some() {
            return None;
        }
        let w = self.ir.value_width(res);
        let tag = self.ir.op_dp_region(root);
        let args = self.ir.op_args(root);
        let (mut terms, mut skip) = (Vec::new(), Vec::new());
        match kind {
            OpKind::Add => {
                for a in args {
                    self.collect((w, tag), a, false, 0, &mut terms, &mut skip);
                }
            }
            OpKind::Sub if args.len() == 2 => {
                self.collect((w, tag), args[0], false, 0, &mut terms, &mut skip);
                self.collect((w, tag), args[1], true, 0, &mut terms, &mut skip);
            }
            OpKind::Neg if args.len() == 1 => {
                self.collect((w, tag), args[0], true, 0, &mut terms, &mut skip);
            }
            _ => return None,
        }
        let product = terms.iter().any(|t| t.b.is_some());
        // A real tree, as the lowering always took it: three terms or more, or a product.
        if terms.len() < 3 && !product {
            return None;
        }
        if !product && cfg.plain_limit.is_some_and(|l| w > l) {
            *wide += 1;
            return None;
        }
        if cfg.fault == Some(CsaFault::SignFlip) {
            for t in terms.iter_mut().skip(1) {
                t.sub = !t.sub;
            }
        }
        if cfg.fault == Some(CsaFault::ShiftDropped) {
            for t in &mut terms {
                t.shift = 0;
            }
        }
        Some(Plan {
            root,
            width: w,
            terms,
            inner: skip,
        })
    }
}

/// The trees of one module, in op order.
fn plans_of(ir: &WordIr, ops: &[OpId], cfg: &CsaCfg) -> (Vec<Plan>, u64) {
    let rd = Readers::new(ir, ops);
    let walk = Walk {
        ir,
        rd: &rd,
        fault: cfg.fault,
    };
    let chunks = ops.len().div_ceil(CHUNK);
    let found: Vec<(Vec<Plan>, u64)> = map_range(chunks, |c| {
        let mut wide = 0;
        let plans = ops[c * CHUNK..((c + 1) * CHUNK).min(ops.len())]
            .iter()
            .filter_map(|op| walk.plan(*op, cfg, &mut wide))
            .collect();
        (plans, wide)
    });
    let mut plans = Vec::new();
    let mut wide = 0;
    for (p, w) in found {
        plans.extend(p);
        wide += w;
    }
    // With the fault of two readers a tree may hold a value that another op reads: that op
    // keeps it, so it is not killed.
    if cfg.fault == Some(CsaFault::TwoReaders) {
        for p in &mut plans {
            // The ops that another op reads stay, and so does everything they read.
            let set: BTreeSet<OpId> = p.inner.iter().copied().collect();
            let mut keep: Vec<OpId> = p
                .inner
                .iter()
                .copied()
                .filter(|o| ir.op_results(*o).any(|v| rd.count(ValueId::new(v)) != 1))
                .collect();
            let mut at = 0;
            while at < keep.len() {
                for a in ir.op_args(keep[at]) {
                    let owner = ir.value_op(a);
                    if set.contains(&owner) && !keep.contains(&owner) {
                        keep.push(owner);
                    }
                }
                at += 1;
            }
            p.inner.retain(|o| !keep.contains(o));
        }
    }
    (plans, wide)
}

/// The sums of `ir` that are real addend trees as `macc` ops, and the roots it rewrote.
///
/// # Errors
/// `WRD0140` for an input that the stage `expand_shiftx` refuses, `SYN1723` when an edit is
/// refused (a fault of the pass).
pub fn csa_merge(ir: &WordIr, cfg: &CsaCfg) -> Result<(WordIr, CsaEvidence), Diagnostic> {
    if let Some(d) = check_stage(ir, Stage::ExpandShiftx).into_iter().next() {
        return Err(d);
    }
    let mut out = ir.clone();
    let mut ev = CsaEvidence::default();
    if cfg.off {
        return Ok((out, ev));
    }
    for m in ir.modules() {
        if ir.is_library(m) {
            continue;
        }
        merge_module(ir, &mut out, m, cfg, &mut ev)?;
    }
    Ok((out, ev))
}

fn merge_module(
    ir: &WordIr,
    out: &mut WordIr,
    m: WModuleId,
    cfg: &CsaCfg,
    ev: &mut CsaEvidence,
) -> Result<(), Diagnostic> {
    let ops = ir.ops_of(m);
    let (plans, wide) = plans_of(ir, &ops, cfg);
    ev.wide += wide;
    if plans.is_empty() {
        return Ok(());
    }
    let refused = |what: &str, d: Diagnostic| {
        Diagnostic::new(
            SYN1723,
            format!("module {}: {what}: {}", ir.module_name(m), d.message),
        )
    };
    let mut kill: Vec<OpId> = Vec::new();
    for p in &plans {
        out.rewrite_op(
            p.root,
            OpSpec::Macc {
                terms: &p.terms,
                width: p.width,
            },
        )
        .map_err(|d| refused(&format!("{} cannot be rewritten into a macc", p.root), d))?;
        kill.extend(p.inner.iter().copied());
        ev.roots.push(p.root);
    }
    kill.sort_unstable();
    kill.dedup();
    out.kill_ops(&kill)
        .map_err(|d| refused("the ops inside the trees cannot be killed", d))?;
    ev.killed += kill.len() as u64;
    Ok(())
}

/// The pass `csa_merge`.
#[derive(Debug, Default)]
pub struct CsaMerge {
    /// What the pass does.
    pub cfg: CsaCfg,
    /// What the last run did.
    pub last: CsaEvidence,
}

impl CsaMerge {
    /// The pass with `cfg`.
    #[must_use]
    pub fn with(cfg: CsaCfg) -> CsaMerge {
        CsaMerge {
            cfg,
            last: CsaEvidence::default(),
        }
    }

    /// The pass with the settings of the knob `synth.word.csa_merge.trees`.
    ///
    /// # Errors
    /// `API0003` for a knob that is missing or has a bad value.
    pub fn from_knobs(knobs: &sc_api::knob::KnobValues) -> Result<CsaMerge, Diagnostic> {
        let own = crate::knobs::CsaMergeKnobs::from_values(knobs)?;
        Ok(CsaMerge::with(CsaCfg {
            off: !own.trees,
            ..CsaCfg::default()
        }))
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "csa_merge",
        "Make each sum of three terms or more, or of a product and another term, one macc",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_codes(&["SYN1723", "WRD0140"])
    .with_facts(&[Fact::Word], &[], &[])
    .with_input_kinds(&["add", "sub", "neg"])
    .with_after(&["expand_shiftx"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for CsaMerge {
    type Evidence = CsaEvidence;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(
        &mut self,
        subject: &mut WordSubject,
        _env: &mut Env,
    ) -> Result<CsaEvidence, Diagnostic> {
        let (ir, ev) = csa_merge(&subject.ir, &self.cfg)?;
        subject.ir = ir;
        self.last = ev.clone();
        Ok(ev)
    }
}

/// The self-check of the pass: the simulation of [`crate::word::WordRefinement`] (the evidence
/// is what the golden side reads).
#[derive(Debug, Default, Clone, Copy)]
pub struct CsaRefinement;

impl sc_pass::Check<WordSubject> for CsaRefinement {
    type Evidence = CsaEvidence;

    fn check(
        &self,
        before: &WordSubject,
        after: &WordSubject,
        _: &CsaEvidence,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<sc_pass::Mismatch>, Diagnostic> {
        crate::word::WordRefinement.check(before, after, &(), env, patterns)
    }
}

/// The ops of one module that differ between `before` and `after` must be roots the pass listed
/// or ops the proof of a listed root reached (`reached`): the golden side does not trust the
/// pass to touch nothing else.
///
/// # Errors
/// `SYN1721` for an op that is added, killed or changed and belongs to no listed root.
pub fn check_edits(
    before: &WordIr,
    after: &WordIr,
    roots: &[OpId],
    reached: &BTreeSet<OpId>,
) -> Result<(), Diagnostic> {
    let listed: BTreeSet<OpId> = roots.iter().copied().collect();
    let same = |op: OpId| {
        before.op_kind(op) == after.op_kind(op)
            && before.op_args(op) == after.op_args(op)
            && before.op_attr(op) == after.op_attr(op)
            && before.op_dp_region(op) == after.op_dp_region(op)
            && before.op_anchor(op) == after.op_anchor(op)
            && before.op_results(op) == after.op_results(op)
    };
    let modules: Vec<WModuleId> = before
        .modules()
        .into_iter()
        .filter(|m| !before.is_library(*m))
        .collect();
    sc_kernel::try_map_costed(
        &modules,
        |m| before.ops_of(*m).len() as u64,
        |_, m| {
            let bad = |op: OpId, what: &str| {
                Diagnostic::new(
                    crate::codes::SYN1721,
                    format!(
                        "module {}: {op} is {what} and belongs to no listed root",
                        before.module_name(*m)
                    ),
                )
            };
            let ops_b = before.ops_of(*m);
            let ops_a = after.ops_of(*m);
            let set_b: BTreeSet<OpId> = ops_b.iter().copied().collect();
            let set_a: BTreeSet<OpId> = ops_a.iter().copied().collect();
            if let Some(op) = ops_a.iter().find(|o| !set_b.contains(o)) {
                return Err(bad(*op, "added"));
            }
            for op in ops_b {
                if !set_a.contains(&op) {
                    if !reached.contains(&op) {
                        return Err(bad(op, "killed"));
                    }
                } else if !listed.contains(&op) && !same(op) {
                    return Err(bad(op, "changed"));
                }
            }
            Ok(())
        },
    )?;
    Ok(())
}
