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
//!   root, unless it is an exact extension, below). Every other value is one plain term.
//!   Constants are plain terms.
//! - An exact extension joins (pattern set `exact_extensions`): a `zext` or `sext` of an `add`,
//!   `sub`, `neg`, `mul` or constant `shl` tree `x` of width `n` whose inner values have one
//!   reader takes the terms of `x` into the outer sum when the integer value of `x`, with each
//!   leaf read with the extension of the join, provably lies in `[0, 2^n)` (`zext`) or
//!   `[-2^(n-1), 2^(n-1))` (`sext`): the truncation at `n` is then the identity. The bound is a
//!   signed interval over the tree of `x` only (`add`, `sub`, `neg`, constant `shl`, constants,
//!   the four corners of a product, checked in `i128`; a wider value has no bound). A `zext` of a
//!   narrower leaf is that leaf read as zero extended; a `sext` of one under a `sext` is that
//!   leaf read as sign extended. A value whose bound needs more than its own tree stays an
//!   operand: a missed merge, never a wrong result. The interval is new code: the range facts of
//!   `sc-word` describe the wrapped value of an op, not the integer sum of its leaves. Source:
//!   interval arithmetic for bitwidth analysis, `[@stephenson-bitwise-2000]`.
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
    /// The lower bound of the integer value of a joined extension is not checked.
    LowerBoundIgnored,
    /// A constant of a joined extension is emitted with the other extension.
    ConstOtherExtension,
    /// The upper bound of a joined extension may be one too large (the value `2^n` is exact).
    BoundOffByOne,
    /// The interval of a `neg` keeps its ends in place (it is not negated and swapped).
    NegIntervalNotSwapped,
    /// The interval of a constant `shl` is not scaled by `2^k`.
    ShlIntervalUnscaled,
    /// The interval of a product is `lo * lo .. hi * hi`, not the four corners.
    ProductCornersUnsorted,
}

impl CsaFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [CsaFault] = &[
        CsaFault::SignFlip,
        CsaFault::ShiftDropped,
        CsaFault::TwoReaders,
        CsaFault::ExtensionIgnored,
        CsaFault::LowerBoundIgnored,
        CsaFault::ConstOtherExtension,
        CsaFault::BoundOffByOne,
        CsaFault::NegIntervalNotSwapped,
        CsaFault::ShlIntervalUnscaled,
        CsaFault::ProductCornersUnsorted,
    ];

    /// The name after `csa_merge.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            CsaFault::SignFlip => "sign_flip",
            CsaFault::ShiftDropped => "shift_dropped",
            CsaFault::TwoReaders => "two_readers",
            CsaFault::ExtensionIgnored => "extension_ignored",
            CsaFault::LowerBoundIgnored => "lower_bound_ignored",
            CsaFault::ConstOtherExtension => "const_other_extension",
            CsaFault::BoundOffByOne => "bound_off_by_one",
            CsaFault::NegIntervalNotSwapped => "neg_interval_not_swapped",
            CsaFault::ShlIntervalUnscaled => "shl_interval_unscaled",
            CsaFault::ProductCornersUnsorted => "product_corners_unsorted",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<CsaFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the pass does.
#[derive(Clone, Debug)]
pub struct CsaCfg {
    /// The pattern set `trees` is off: the pass changes nothing (`synth.word.csa_merge.trees`
    /// on is the default of the flow; this is the switch, so the field is `off`).
    pub off: bool,
    /// The pattern set `exact_extensions` (`synth.word.csa_merge.exact_extensions`, on by
    /// default): an extension of an inner tree whose integer value provably fits its width
    /// joins the outer sum.
    pub exact: bool,
    /// A fault for the tests.
    pub fault: Option<CsaFault>,
    /// Roots that stay as they are (the exclusion set of the golden side: the roots that could
    /// not be proved).
    pub exclude: BTreeSet<OpId>,
    /// A root without a product wider than this is not rewritten (the golden side).
    pub plain_limit: Option<u32>,
}

impl Default for CsaCfg {
    fn default() -> CsaCfg {
        CsaCfg {
            off: false,
            exact: true,
            fault: None,
            exclude: BTreeSet::new(),
            plain_limit: None,
        }
    }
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
    /// The extensions that joined the outer sum (`csa_merge.joined_extensions`).
    pub joined: u64,
}

/// One tree found: the root, its terms in the order of the sum, the ops inside it.
#[derive(Clone, Debug)]
struct Plan {
    root: OpId,
    width: u32,
    terms: Vec<MaccTerm>,
    inner: Vec<OpId>,
    joined: u64,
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
    /// The pattern set `exact_extensions`.
    exact: bool,
}

/// What a walk collects: the terms, the ops inside the tree and the extensions that joined.
#[derive(Default)]
struct Acc {
    out: Vec<MaccTerm>,
    skip: Vec<OpId>,
    joined: u64,
    /// The ops of inner trees that the walk has visited (bounded by `MAX_JOIN_STEPS`).
    steps: usize,
}

/// What an extension inside an inner tree does (see `Walk::nested`).
enum Nested {
    Joined(i128, i128),
    Fail,
    No,
}

/// The most ops of inner trees that one join reads. A tree under an extension is read once for
/// `absorbed` (`joinable`) and once for `collect`, so a chain of nested extension sums of depth
/// `d` costs at most `d` walks of this bound; real designs nest a few levels.
const MAX_JOIN_STEPS: usize = 1 << 12;

/// The extension of an inner tree under a join: its width `n`, the width `w` and tag of the
/// root and the extension every leaf is read with.
#[derive(Clone, Copy)]
struct ExtCtx {
    n: u32,
    w: u32,
    e: Ext,
    tag: Option<DpRegionId>,
}

/// One leaf of an inner tree: the value of the term, its extension and the integer range of the
/// leaf read with it; `killed` is a look-through extension op that nothing else reads.
struct Leaf {
    a: ValueId,
    ext: Ext,
    lo: i128,
    hi: i128,
    killed: Vec<OpId>,
}

/// The widest inner tree whose value the bound reads: `i128` holds `2^126` exactly and the sums
/// and products of the bound are checked, so a wider value has no bound.
const MAX_EXACT_WIDTH: u32 = 126;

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
            OpKind::Zext | OpKind::Sext => {
                self.exact
                    && self.ir.op_args(r).first() == Some(&v)
                    && self.joinable(r)
                    && self
                        .ir
                        .op_results(r)
                        .next()
                        .is_some_and(|x| self.absorbed(ValueId::new(x)))
            }
            _ => false,
        }
    }

    /// Whether the extension op `r` takes the tree of its operand in: the decision of
    /// `collect`, with nothing kept.
    fn joinable(&self, r: OpId) -> bool {
        let Some(res) = self.ir.op_results(r).next().map(ValueId::new) else {
            return false;
        };
        let w = self.ir.value_width(res);
        let tag = self.ir.op_dp_region(r);
        let x = self.ir.op_args(r)[0];
        self.join(
            x,
            self.ir.op_kind(r),
            (w, tag),
            false,
            0,
            &mut Acc::default(),
        )
    }

    /// The extension `kind` (`Zext` or `Sext`) of the tree `x`, of a root of width `w` and tag
    /// `tag`, joins the outer sum when the integer value of the tree lies in the range of the
    /// width `n` of `x` read with that extension, so the truncation at `n` does nothing. Then
    /// the terms of the tree (every leaf read with the extension) and the ops inside it are in
    /// `acc` and the result is true; else `acc` is as it was.
    fn join(
        &self,
        x: ValueId,
        kind: OpKind,
        (w, tag): (u32, Option<DpRegionId>),
        neg: bool,
        shift: u32,
        acc: &mut Acc,
    ) -> bool {
        let n = self.ir.value_width(x);
        if n == 0 || n >= w || n > MAX_EXACT_WIDTH || !self.tree_op(self.ir.value_op(x)) {
            return false;
        }
        if !self.inner(x, n, tag) {
            return false;
        }
        let e = if kind == OpKind::Sext {
            Ext::Sext
        } else {
            Ext::Zext
        };
        let c = ExtCtx { n, w, e, tag };
        let (terms, skips) = (acc.out.len(), acc.skip.len());
        let fits = self
            .ext_tree(&c, x, neg, shift, acc)
            .is_some_and(|(lo, hi)| self.fits(&c, lo, hi));
        if fits {
            acc.joined += 1;
        } else {
            acc.out.truncate(terms);
            acc.skip.truncate(skips);
        }
        fits
    }

    /// Whether `op` is an op that an inner tree expands.
    fn tree_op(&self, op: OpId) -> bool {
        let n = self.ir.op_args(op).len();
        match self.ir.op_kind(op) {
            OpKind::Add => true,
            OpKind::Sub | OpKind::Mul => n == 2,
            OpKind::Neg => n == 1,
            OpKind::Shl => self.const_shift(op).is_some(),
            _ => false,
        }
    }

    /// Whether the integer range `lo..=hi` of the tree is inside the values of the width `n`
    /// read with the extension: `0..2^n` or `-2^(n-1)..2^(n-1)`.
    fn fits(&self, c: &ExtCtx, lo: i128, hi: i128) -> bool {
        let slack = i128::from(self.fault == Some(CsaFault::BoundOffByOne));
        let low_ok = self.fault == Some(CsaFault::LowerBoundIgnored);
        match c.e {
            Ext::Sext => {
                (low_ok || lo >= -(1i128 << (c.n - 1))) && hi < (1i128 << (c.n - 1)) + slack
            }
            _ => (low_ok || lo >= 0) && hi < (1i128 << c.n) + slack,
        }
    }

    /// The values of the width `n` read with the extension.
    fn full_range(c: &ExtCtx, n: u32) -> Option<(i128, i128)> {
        if n == 0 || n > MAX_EXACT_WIDTH {
            return None;
        }
        Some(match c.e {
            Ext::Sext => (-(1i128 << (n - 1)), (1i128 << (n - 1)) - 1),
            _ => (0, (1i128 << n) - 1),
        })
    }

    /// The integer value of the constant `op` of width `n` read with the extension.
    fn const_int(&self, op: OpId, n: u32, e: Ext) -> Option<i128> {
        let words = self.ir.const_bits(op).words().to_vec();
        let mut v: u128 = 0;
        for (i, w) in words.iter().enumerate() {
            if i < 4 {
                v |= u128::from(*w) << (32 * i);
            } else if *w != 0 {
                return None;
            }
        }
        let v = i128::try_from(v).ok()?;
        if e == Ext::Sext && n > 0 && v >> (n - 1) & 1 == 1 {
            Some(v - (1i128 << n))
        } else {
            Some(v)
        }
    }

    /// The leaf `v` of an inner tree. A zero extension of a narrower value is that value read
    /// with a zero extension (whatever the extension of the join: its top bit is 0) and a sign
    /// extension under a sign extension is that value read with a sign extension; this is
    /// repeated through a chain of extensions. An extension op joins only with the region tag
    /// of the root and no anchor (as `inner` says of any op of the tree), and is killed only
    /// when nothing else reads it. A constant is its value; every other value is one operand
    /// read with the extension. `look` is false for the plain reading.
    fn leaf(&self, c: &ExtCtx, v: ValueId, look: bool) -> Option<Leaf> {
        let (mut cur, mut e, mut n) = (v, c.e, c.n);
        let mut killed = Vec::new();
        loop {
            if !look {
                break;
            }
            let op = self.ir.value_op(cur);
            let args = self.ir.op_args(op);
            let k = self.ir.op_kind(op);
            let plain = self.ir.op_dp_region(op) == c.tag && self.ir.op_anchor(op).is_none();
            if !(matches!(k, OpKind::Zext | OpKind::Sext) && args.len() == 1 && plain) {
                break;
            }
            let wa = self.ir.value_width(args[0]);
            if wa >= n || !(k == OpKind::Zext || e == Ext::Sext) {
                break;
            }
            if self.rd.count(cur) == 1 {
                killed.push(op);
            }
            e = if k == OpKind::Zext {
                Ext::Zext
            } else {
                Ext::Sext
            };
            cur = args[0];
            n = wa;
        }
        let sub = ExtCtx { n, e, ..*c };
        let op = self.ir.value_op(cur);
        if self.ir.op_kind(op) == OpKind::Const {
            let x = self.const_int(op, n, e)?;
            let ext = match (self.fault, e) {
                (Some(CsaFault::ConstOtherExtension), Ext::Sext) => Ext::Zext,
                (Some(CsaFault::ConstOtherExtension), _) => Ext::Sext,
                _ => e,
            };
            return Some(Leaf {
                a: cur,
                ext,
                lo: x,
                hi: x,
                killed,
            });
        }
        let (lo, hi) = Self::full_range(&sub, n)?;
        Some(Leaf {
            a: cur,
            ext: e,
            lo,
            hi,
            killed,
        })
    }

    /// An extension `a` inside an inner tree whose operand is a tree that fits its own width:
    /// the terms of that tree join (`Nested::Joined`, with the range of its value, which is
    /// also the value of the extension). A sign extension of such a tree under a zero
    /// extension cannot join, and the tree stays a root: then the join of the outer tree fails
    /// (`Nested::Fail`), as `absorbed` assumed it would join. Anything else is a leaf
    /// (`Nested::No`).
    fn nested(&self, c: &ExtCtx, a: ValueId, neg: bool, shift: u32, acc: &mut Acc) -> Nested {
        let op = self.ir.value_op(a);
        let args = self.ir.op_args(op);
        let k = self.ir.op_kind(op);
        let same = self.ir.op_dp_region(op) == c.tag && self.ir.op_anchor(op).is_none();
        if !(matches!(k, OpKind::Zext | OpKind::Sext) && args.len() == 1 && same)
            || self.rd.count(a) != 1
        {
            return Nested::No;
        }
        let s = args[0];
        let wa = self.ir.value_width(s);
        if wa == 0 || wa >= c.n || !self.tree_op(self.ir.value_op(s)) || !self.inner(s, wa, c.tag) {
            return Nested::No;
        }
        let e2 = if k == OpKind::Zext {
            Ext::Zext
        } else {
            Ext::Sext
        };
        let nc = ExtCtx { n: wa, e: e2, ..*c };
        let (terms, skips) = (acc.out.len(), acc.skip.len());
        let Some((lo, hi)) = self.ext_tree(&nc, s, neg, shift, acc) else {
            acc.out.truncate(terms);
            acc.skip.truncate(skips);
            return Nested::No;
        };
        if !self.fits(&nc, lo, hi) {
            acc.out.truncate(terms);
            acc.skip.truncate(skips);
            return Nested::No;
        }
        if e2 == Ext::Sext && c.e == Ext::Zext {
            acc.out.truncate(terms);
            acc.skip.truncate(skips);
            return Nested::Fail;
        }
        acc.skip.push(op);
        acc.joined += 1;
        Nested::Joined(lo, hi)
    }

    /// Collects the terms of the inner tree `v` (negated when `neg`, shifted by `shift`, each
    /// leaf read with the extension of `c`) into `acc` and gives the integer range of its
    /// value, or `None` when there is no bound or the work bound `MAX_JOIN_STEPS` is spent. A
    /// term whose shift reaches the width of the root is 0 there and is left out.
    fn ext_tree(
        &self,
        c: &ExtCtx,
        v: ValueId,
        neg: bool,
        shift: u32,
        acc: &mut Acc,
    ) -> Option<(i128, i128)> {
        acc.steps += 1;
        if acc.steps > MAX_JOIN_STEPS {
            return None;
        }
        let op = self.ir.value_op(v);
        let args = self.ir.op_args(op);
        let one = |a: ValueId, neg: bool, shift: u32, acc: &mut Acc| {
            if self.inner(a, c.n, c.tag) && self.tree_op(self.ir.value_op(a)) {
                return self.ext_tree(c, a, neg, shift, acc);
            }
            match self.nested(c, a, neg, shift, acc) {
                Nested::Joined(lo, hi) => return Some((lo, hi)),
                Nested::Fail => return None,
                Nested::No => {}
            }
            let l = self.leaf(c, a, true)?;
            Self::emit(c, neg, shift, (l.a, None), l.ext, acc);
            acc.skip.extend(l.killed);
            Some((l.lo, l.hi))
        };
        match self.ir.op_kind(op) {
            OpKind::Add => {
                acc.skip.push(op);
                let (mut lo, mut hi) = (0i128, 0i128);
                for a in args {
                    let (l, h) = one(a, neg, shift, acc)?;
                    lo = lo.checked_add(l)?;
                    hi = hi.checked_add(h)?;
                }
                Some((lo, hi))
            }
            OpKind::Sub => {
                acc.skip.push(op);
                let (l0, h0) = one(args[0], neg, shift, acc)?;
                let (l1, h1) = one(args[1], !neg, shift, acc)?;
                Some((l0.checked_sub(h1)?, h0.checked_sub(l1)?))
            }
            OpKind::Neg => {
                acc.skip.push(op);
                let (l, h) = one(args[0], !neg, shift, acc)?;
                if self.fault == Some(CsaFault::NegIntervalNotSwapped) {
                    return Some((l.checked_neg()?, h.checked_neg()?));
                }
                Some((h.checked_neg()?, l.checked_neg()?))
            }
            OpKind::Shl => {
                let k = self.const_shift(op)?;
                // A shift out of the width leaves 0 there: no exact integer reading.
                if k >= c.n {
                    return None;
                }
                acc.skip.push(op);
                let (l, h) = one(args[0], neg, shift.checked_add(k)?, acc)?;
                if self.fault == Some(CsaFault::ShlIntervalUnscaled) {
                    return Some((l, h));
                }
                let f = 1i128 << k;
                Some((l.checked_mul(f)?, h.checked_mul(f)?))
            }
            OpKind::Mul => {
                acc.skip.push(op);
                let (la, lb) = (self.leaf(c, args[0], true)?, self.leaf(c, args[1], true)?);
                // One extension for both factors: else both are read plain.
                let (la, lb) = if la.ext == lb.ext {
                    (la, lb)
                } else {
                    (self.leaf(c, args[0], false)?, self.leaf(c, args[1], false)?)
                };
                Self::emit(c, neg, shift, (la.a, Some(lb.a)), la.ext, acc);
                acc.skip.extend(la.killed);
                acc.skip.extend(lb.killed);
                if self.fault == Some(CsaFault::ProductCornersUnsorted) {
                    return Some((la.lo.checked_mul(lb.lo)?, la.hi.checked_mul(lb.hi)?));
                }
                let corners = [
                    la.lo.checked_mul(lb.lo)?,
                    la.lo.checked_mul(lb.hi)?,
                    la.hi.checked_mul(lb.lo)?,
                    la.hi.checked_mul(lb.hi)?,
                ];
                Some((*corners.iter().min()?, *corners.iter().max()?))
            }
            _ => None,
        }
    }

    /// Adds the term of a leaf or product of an inner tree, unless its shift reaches the width
    /// of the root.
    fn emit(
        c: &ExtCtx,
        sub: bool,
        shift: u32,
        (a, b): (ValueId, Option<ValueId>),
        ext: Ext,
        acc: &mut Acc,
    ) {
        if shift < c.w {
            acc.out.push(MaccTerm {
                sub,
                a,
                b,
                ext,
                shift,
            });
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
        reason = "the tree walk: root width and tag, value, sign, shift and the output"
    )]
    fn collect(
        &self,
        (w, tag): (u32, Option<DpRegionId>),
        v: ValueId,
        neg: bool,
        shift: u32,
        acc: &mut Acc,
    ) {
        let op = self.ir.value_op(v);
        let plain = |acc: &mut Acc| {
            acc.out.push(MaccTerm {
                sub: neg,
                a: v,
                b: None,
                ext: Ext::None,
                shift,
            });
        };
        if !self.inner(v, w, tag) {
            plain(acc);
            return;
        }
        let args = self.ir.op_args(op);
        match self.ir.op_kind(op) {
            OpKind::Add => {
                acc.skip.push(op);
                for a in args {
                    self.collect((w, tag), a, neg, shift, acc);
                }
            }
            OpKind::Sub if args.len() == 2 => {
                acc.skip.push(op);
                self.collect((w, tag), args[0], neg, shift, acc);
                self.collect((w, tag), args[1], !neg, shift, acc);
            }
            OpKind::Neg if args.len() == 1 => {
                acc.skip.push(op);
                self.collect((w, tag), args[0], !neg, shift, acc);
            }
            OpKind::Mul if args.len() == 2 => {
                acc.skip.push(op);
                acc.out.push(MaccTerm {
                    sub: neg,
                    a: args[0],
                    b: Some(args[1]),
                    ext: Ext::None,
                    shift,
                });
            }
            OpKind::Shl => match self.const_shift(op) {
                Some(k) => {
                    acc.skip.push(op);
                    // A shift of `w` or more leaves nothing: the addend is 0.
                    if let Some(s) = shift.checked_add(k).filter(|s| *s < w) {
                        self.collect((w, tag), args[0], neg, s, acc);
                    }
                }
                None => plain(acc),
            },
            k @ (OpKind::Zext | OpKind::Sext) if args.len() == 1 => {
                let x = args[0];
                if self.ir.value_width(x) < w {
                    acc.skip.push(op);
                    // The tree of `x` joins when its value provably fits its width, so the
                    // truncation at that width does nothing; else `x` is one operand.
                    if self.exact && self.join(x, k, (w, tag), neg, shift, acc) {
                        return;
                    }
                    let sign = k == OpKind::Sext && self.fault != Some(CsaFault::ExtensionIgnored);
                    acc.out.push(MaccTerm {
                        sub: neg,
                        a: x,
                        b: None,
                        ext: if sign { Ext::Sext } else { Ext::Zext },
                        shift,
                    });
                } else {
                    plain(acc);
                }
            }
            _ => plain(acc),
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
        let mut acc = Acc::default();
        match kind {
            OpKind::Add => {
                for a in args {
                    self.collect((w, tag), a, false, 0, &mut acc);
                }
            }
            OpKind::Sub if args.len() == 2 => {
                self.collect((w, tag), args[0], false, 0, &mut acc);
                self.collect((w, tag), args[1], true, 0, &mut acc);
            }
            OpKind::Neg if args.len() == 1 => {
                self.collect((w, tag), args[0], true, 0, &mut acc);
            }
            _ => return None,
        }
        let Acc {
            out: mut terms,
            skip,
            joined,
            ..
        } = acc;
        let product = terms.iter().any(|t| t.b.is_some());
        // A real tree, as the lowering always took it: three terms or more, or a product.
        if terms.len() < 3 && !product {
            return None;
        }
        if !product && cfg.plain_limit.is_some_and(|l| w > l) {
            *wide += 1;
            return None;
        }
        // The walk of the golden side reads roots up to `MAX_WALK_WIDTH` bits and never merges a
        // product root it cannot prove, so neither side rewrites one (else the netlist would hold
        // a multiplier in one counter tree where the golden side holds a separate multiplier).
        if product && w > crate::lower::prove::MAX_WALK_WIDTH {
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
            joined,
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
        exact: cfg.exact,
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
        ev.joined += p.joined;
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
            exact: own.exact_extensions,
            ..CsaCfg::default()
        }))
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "csa_merge",
        "Make each sum of three terms or more, or a sum with a product, one macc",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_metrics(&["joined_extensions"])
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
