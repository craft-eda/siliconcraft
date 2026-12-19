//! `expand_array_get`: the read of an array with a computed index, as selects of its elements.
//!
//! The pass runs after `sroa`, where an array value is made by `array_create`, a constant of
//! array type or `bitcast` of an integer and is read by `array_get` only, and leaves no array op
//! and no array type (`Stage::Expand`), removing pre-existing unread array ops and their unread
//! dependencies too. Each `array_get` becomes one of two equal forms, the
//! choice being [`sc_word::select_form::decoded_is_smaller`] (the count of AND nodes of each):
//!
//! - the tree ([`mech`]): a balanced tree of `mux` on the low bits of the index, from the least
//!   significant, `l = ceil(log2 n)` of them. An odd chunk is padded with a free value (`undef`):
//!   `mux(sel, d, lo)`. An index of more than `l` bits has `mux(or_r(high), d_high, tree)`.
//! - the decoded form: the AND-OR of the entries over the hits `eq(low, k)` of the low `l` bits,
//!   marked as the read of an array (one `onehot_mux`) as the frontend marks it
//!   (`frontend.array_marks`, `frontend.array_min_rows`, a table of constants never).
//!
//! The mechanical form, the tree with its free values, is the one place that says what an
//! `array_get` is; `golden_bit` of `synth.check` reuses it. The output is the mechanical form with
//! some free values refined, and each refinement is a record ([`UndefRecord`]): the decoded form
//! has no padding, so each padding op of the tree is `(Pad(d), 0)`, and a form that does not
//! decode the high bits of the index takes the tree there, `(High, OtherArm)`. The tree form
//! keeps its padding as `undef` ops, anchored by `(anchor of the op, Pad(d))`.
//!
//! Every op the pass makes for an `array_get` carries its region tag, the padding its anchor. The
//! terms are built with the constructor of the fold graph (`sc_word::TermBuilder`) with
//! `NoUndefArm`, in parallel by chunks of ops costed by entries times width, and interned
//! against the module in the serial splice (`rewrite/word.rs`), so the output is a fixpoint of
//! `canonicalize{undef=false}`. A constant index is the mechanical form at that index, folded: an
//! element, or the free value of the padding or of the high bits that the index reaches (no
//! record, the free value stays as `mech` has it).
//!
//! The input is checked against the stage after `sroa` first (`WRD0140`); `SYN1708` is a legal
//! source the pass cannot read. Each chunk is read in parallel by the generator (`read_item`)
//! from the Word IR as it was when the round began.
//!
//! Serial parts: the seeds (one scan of each module, in parallel across modules), the splice (linear
//! in the ops added), the duplicate check of the records (one hash lookup for each record) and the
//! one `replace_uses_map`, `kill_unread_among` and reorder of each module (edit-sized). Peak
//! memory is the items of a wave: `4 * threads` chunks of at most [`CHUNK`] entry bits, and the
//! terms built for them.
//!
//! [`ExpandRefinement`] is the self-check: [`WordRefinement`], then R4 (`SYN1704`): the mechanical
//! form with its records applied and the output are each lowered by the lowering of this crate
//! (its fill of a free value is the one place that says what an open bit becomes) and compared
//! over all values of every free input by `sc_check` (the outputs in check units, `units::run_plans`) with the budget
//! `sat.inproc_conflicts` (conflicts, never time). An answer the solver does not reach is
//! `SYN1706` (a warning and a count).

use std::collections::BTreeMap;
use std::sync::Mutex;

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_bit::name_key;
use sc_check::{
    CheckKnobs, CheckOpts, CheckReport, OutStatus, PairIndex, Pairs, check_comb,
    check_comb_outputs, comb_cut, pair,
};
use sc_core::id::DpRegionId;
use sc_db::LibSet;
use sc_kernel::{Env, Job, try_map_costed};
use sc_pass::rewrite::{RoundCfg, run_round};
use sc_pass::{Check, CheckKind, IrKind, Mismatch, OutputBy, Pass, PassMeta};
use sc_sat::{BatSolver, SatKnobs};
use sc_word::select_form::decoded_is_smaller;
use sc_word::{
    Anchor, Bits, Built, FoldFlag, FoldOpts, Leaf, Node, OpId, OpKind, OpSpec, Pred, Stage,
    TermBuilder, UndefRecord, UndefValue, ValueId, WModuleId, WordIr, check_stage,
};

use crate::codes::{SYN1704, SYN1706};
use crate::lower::{LowerOpts, Lowered, lower};
use crate::map::units::{Plan, UNIT_COST, merge, plan, run_plans};
use crate::matchlib::MatchLib;
use crate::rewrite::{ExpandGen, ExpandTarget, RuleGen, resolve_chains};
use crate::word::{WordRefinement, WordSubject};

/// The cost of one chunk of ops, in entry bits (entries times width): the unit of the balance.
pub const CHUNK: u64 = 1 << 15;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpandFault {
    /// The records are not written.
    DropRecord,
    /// The ops made for an op do not carry its region tag.
    DropTag,
    /// The decoded form of a large read is not marked as the read of an array.
    DropMark,
    /// The other form is chosen.
    FlipForm,
    /// The two arms of every `mux` of the tree are swapped.
    SwapLeaves,
    /// The walk below an expanded op that offers ops to be freed stops after 64 visits.
    KillWalkCapped,
    /// Pre-existing unread array ops and the ops reachable only from them are left alive.
    KeepUnreadArrays,
}

impl ExpandFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [ExpandFault] = &[
        ExpandFault::DropRecord,
        ExpandFault::DropTag,
        ExpandFault::DropMark,
        ExpandFault::FlipForm,
        ExpandFault::SwapLeaves,
        ExpandFault::KillWalkCapped,
        ExpandFault::KeepUnreadArrays,
    ];

    /// The name after `expand_array_get.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ExpandFault::DropRecord => "drop_record",
            ExpandFault::DropTag => "drop_tag",
            ExpandFault::DropMark => "drop_mark",
            ExpandFault::FlipForm => "flip_form",
            ExpandFault::SwapLeaves => "swap_leaves",
            ExpandFault::KillWalkCapped => "kill_walk_capped",
            ExpandFault::KeepUnreadArrays => "keep_unread_arrays",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<ExpandFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the pass does, as the knobs give it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "the knobs of the pass, the golden switch and the evidence flag"
)]
pub struct ExpandCfg {
    /// Take the decoded form where it has fewer AND nodes (`synth.word.expand_array_get.decoded`);
    /// off, every read is the tree.
    pub decoded: bool,
    /// Mark a large decoded read as the read of an array (`frontend.array_marks`).
    pub marks: bool,
    /// The fewest rows that get the mark (`frontend.array_min_rows`).
    pub min_rows: u64,
    /// A fault for the tests.
    pub fault: Option<ExpandFault>,
    /// Keep what the check needs: the mechanical form of each op.
    pub evidence: bool,
    /// The cost of one chunk of ops, in entry bits ([`CHUNK`]; a test makes it smaller to get
    /// many chunks from a small design).
    pub chunk: u64,
    /// The golden side of `synth.check`: every read is its mechanical form (the tree with the
    /// free value of the high index bits, constant indices folded), no decoded form, no record.
    pub golden: bool,
}

impl ExpandCfg {
    /// The configuration of the golden side: [`ExpandCfg::golden`] set, the rest as the flow
    /// has it by default.
    #[must_use]
    pub fn for_golden() -> ExpandCfg {
        ExpandCfg {
            decoded: false,
            marks: false,
            min_rows: u64::MAX,
            fault: None,
            evidence: true,
            chunk: CHUNK,
            golden: true,
        }
    }
}

/// How the elements of the array of an `array_get` are read.
#[derive(Clone, Debug)]
pub enum Src {
    /// The operands of an `array_create`.
    Elements(Vec<ValueId>),
    /// A constant of array type: all the bits, element 0 lowest.
    Const(Bits),
    /// A `bitcast` of this integer value of this width.
    Int(ValueId, u32),
}

/// One `array_get`, read for its expansion.
#[derive(Clone, Debug)]
pub struct Item {
    /// The module.
    pub module: WModuleId,
    /// The op.
    pub op: OpId,
    /// Its result.
    pub result: ValueId,
    /// The width of an element.
    pub w: u32,
    /// The number of elements.
    pub n: u32,
    /// The index value and its width.
    pub idx: ValueId,
    /// The width of the index.
    pub iw: u32,
    /// How the elements are read.
    pub src: Src,
    /// The region tag of the op.
    pub tag: Option<DpRegionId>,
    /// The anchor of the op.
    pub anchor: Anchor,
    /// The index when a `const` makes it and it fits 64 bits.
    pub const_index: Option<u64>,
    /// Every element is a constant (a table).
    pub all_const: bool,
    /// An element has bits that `lower` marks as don't-care (`lower::dc`), or the search for them
    /// was over its budget: the decoded form would not read them as the tree of the golden side
    /// does, so the read is the tree.
    pub free: bool,
}

impl Item {
    /// The cost of the op: entries times width.
    #[must_use]
    pub fn cost(&self) -> u64 {
        u64::from(self.n) * u64::from(self.w)
    }

    /// The number of entries a read of this index reaches, and `l`, the bits of the tree.
    #[must_use]
    pub fn reach(&self) -> (u32, u32) {
        reach(self.n, self.iw)
    }
}

/// `ceil(log2 n)`.
fn ceil_log2(n: u32) -> u32 {
    32 - n.saturating_sub(1).leading_zeros()
}

/// The entries that an index of `iw` bits reaches out of `n`, and the bits `l` of the tree.
#[must_use]
pub fn reach(n: u32, iw: u32) -> (u32, u32) {
    let n_eff = if iw >= 32 { n } else { n.min(1u32 << iw) };
    (n_eff, ceil_log2(n_eff))
}

/// The refinements of one op, as `(leaf, value)`.
pub type Refinements = Vec<(Leaf, UndefValue)>;

/// What the check needs of one expanded op.
#[derive(Clone, Debug)]
pub struct CheckItem {
    /// The module name.
    pub module: String,
    /// The anchor of the `array_get`.
    pub anchor: Anchor,
    /// The index value.
    pub idx: ValueId,
    /// The width of the index.
    pub iw: u32,
    /// The mechanical form.
    pub mech: Built,
    /// The output.
    pub out: Built,
    /// The refinements that turn the mechanical form into the output.
    pub records: Refinements,
    /// What the ops are, for the message of the check.
    pub what: &'static str,
    /// The op as the Word IR defines it, for the golden check (`golden_check.rs`): the one
    /// thing that does not come from the code that built the form.
    pub spec: Option<Spec>,
}

/// An op of the Word IR as its text defines it, read from the IR before the expansion: the
/// reference that the golden side checks the mechanical form against.
#[derive(Clone, Debug)]
pub enum Spec {
    /// `array_get(array, idx)`: `n` entries of `w` bits, an index of `idx.1` bits.
    Get {
        /// How the entries are read.
        src: Src,
        /// The width of an entry.
        w: u32,
        /// The number of entries.
        n: u32,
        /// The index value and its width.
        idx: (ValueId, u32),
        /// The index when a `const` makes it (the form is then built for that value).
        const_index: Option<u64>,
    },
    /// `shiftx(a, start)` of `n` bits.
    Shiftx {
        /// The operand and its width.
        a: (ValueId, u32),
        /// The start and its width.
        start: (ValueId, u32),
        /// The result width.
        n: u32,
        /// The start when a `const` makes it, saturated at `u64::MAX`.
        const_start: Option<u64>,
    },
}

/// What the expansion of one op made.
#[derive(Clone, Debug)]
pub struct Done {
    /// The module.
    pub module: WModuleId,
    /// The `array_get`.
    pub op: OpId,
    /// Its result, which the root of `built` replaces.
    pub result: ValueId,
    /// The terms; the one root is the value.
    pub built: Built,
    /// The tag of the new ops.
    pub tag: Option<DpRegionId>,
    /// The refinements.
    pub records: Refinements,
    /// The anchor of the op.
    pub anchor: Anchor,
    /// The index value and its width.
    pub idx: (ValueId, u32),
    /// The op took the decoded form.
    pub decoded: bool,
    /// The material of the check, when it runs.
    pub check: Option<(Built, Built)>,
    /// The op took the tree form (a `shiftx`; an `array_get` counts in `decoded`).
    pub tree: bool,
    /// The search for the free bits of the operand of a `shiftx` was over its budget.
    pub free_over_budget: bool,
    /// What the ops are, for the message of the check (`array reads`, `extracts`).
    pub what: &'static str,
    /// The op as the Word IR defines it (the golden configuration with `evidence` only).
    pub spec: Option<Spec>,
}

/// The options of the constructor: the rules of `canonicalize` with `undef_arm` off.
#[must_use]
pub fn fold_opts() -> FoldOpts {
    FoldOpts::all().with(FoldFlag::NoUndefArm, true)
}

/// The shape of a read: the width of the index, of an entry and the anchor of the op.
#[derive(Clone, Copy, Debug)]
pub struct MechShape {
    /// The width of the index.
    pub iw: u32,
    /// The width of an entry.
    pub w: u32,
    /// The anchor of the `array_get`.
    pub anchor: Anchor,
}

/// How [`mech`] builds.
#[derive(Clone, Copy, Debug, Default)]
pub struct MechOpts {
    /// Add the free value for the bits of the index above the tree.
    pub high: bool,
    /// Swap the two arms of every `mux` (a fault of the tests).
    pub swap: bool,
}

/// The mechanical form of a read: the tree of `mux` on the low bits of the index, with a free
/// value as padding. `elems` are the entries (at most `2^iw` of them), `idx` the index of `iw`
/// bits and `w` the width of an entry (`shape`). With `high` the bits of the index above the tree choose a
/// free value: `mux(or_r(high), d_high, tree)`. The padding ops are anchored `(anchor, Pad(d))`
/// in the order of their creation, the high one `(anchor, High)`. Returns the value and the
/// number of padding ops.
///
/// For a constant index the `TermBuilder` fold reduces `mux(const, pad, lo)` to the bare padding
/// undef. The golden side must build `mech` the same way (a constant index through `TermBuilder`
/// with `fold_opts()`), or it gives a `CHK0001`.
pub fn mech(
    b: &mut TermBuilder,
    elems: &[Node],
    idx: Node,
    shape: &MechShape,
    opts: MechOpts,
) -> (Node, u32) {
    let MechShape { iw, w, anchor } = *shape;
    let MechOpts { high, swap } = opts;
    let mut layer: Vec<Node> = elems.to_vec();
    let mut pads = 0u32;
    let mut j = 0u32;
    while layer.len() > 1 {
        let sel = b.extract(idx, j, 1);
        let mut next = Vec::with_capacity(layer.len().div_ceil(2));
        for pair in layer.chunks(2) {
            let lo = pair[0];
            let node = if let Some(hi) = pair.get(1) {
                if swap {
                    b.mux(sel, lo, *hi)
                } else {
                    b.mux(sel, *hi, lo)
                }
            } else {
                let d = b.undef(w, Some(anchor.with_leaf(Leaf::Pad(pads))));
                pads += 1;
                if swap {
                    b.mux(sel, lo, d)
                } else {
                    b.mux(sel, d, lo)
                }
            };
            next.push(node);
        }
        layer = next;
        j += 1;
    }
    let tree = layer[0];
    if high && iw > j {
        let hi = b.extract(idx, j, iw - j);
        let any = b.nary(OpKind::OrR, 1, &[hi]);
        let d = b.undef(w, Some(anchor.with_leaf(Leaf::High)));
        return (b.mux(any, d, tree), pads);
    }
    (tree, pads)
}

/// The entries of `item` as nodes of `b`: the first `n_eff`.
fn elements(b: &mut TermBuilder, item: &Item, n_eff: u32) -> Result<Vec<Node>, Diagnostic> {
    let w = item.w;
    let mut out = Vec::with_capacity(n_eff as usize);
    match &item.src {
        Src::Elements(vs) => {
            for v in vs.iter().take(n_eff as usize) {
                out.push(b.leaf(*v, w));
            }
        }
        Src::Const(bits) => {
            for k in 0..n_eff {
                let mut words = vec![0u32; (w as usize).div_ceil(32)];
                for i in 0..w {
                    if bits.bit(k * w + i) {
                        words[(i / 32) as usize] |= 1 << (i % 32);
                    }
                }
                out.push(b.konst(Bits::from_words(w, &words)?));
            }
        }
        Src::Int(v, width) => {
            let x = b.leaf(*v, *width);
            for k in 0..n_eff {
                out.push(b.extract(x, k * w, w));
            }
        }
    }
    Ok(out)
}

/// Whether the form of `item` is the decoded one under `cfg`.
fn decoded_form(cfg: &ExpandCfg, n_eff: u32, w: u32, free: bool) -> bool {
    let rule = cfg.decoded && !free && decoded_is_smaller(u64::from(n_eff), w);
    if cfg.fault == Some(ExpandFault::FlipForm) && n_eff >= 2 {
        !rule
    } else {
        rule
    }
}

/// Expands one `array_get`.
///
/// # Errors
/// Only an internal fault of the builders (a constant that does not fit).
pub fn expand_item(cfg: &ExpandCfg, item: &Item) -> Result<Done, Diagnostic> {
    let (n_eff, l) = item.reach();
    let w = item.w;
    let tag = if cfg.fault == Some(ExpandFault::DropTag) {
        None
    } else {
        item.tag
    };
    let mut b = TermBuilder::new(fold_opts());
    let elems = elements(&mut b, item, n_eff)?;
    let make =
        |built: Built, records: Refinements, decoded: bool, check: Option<(Built, Built)>| Done {
            module: item.module,
            op: item.op,
            result: item.result,
            built,
            tag,
            records,
            anchor: item.anchor,
            idx: (item.idx, item.iw),
            decoded,
            tree: false,
            free_over_budget: false,
            check,
            what: "array reads",
            spec: None,
        };
    let shape = MechShape {
        iw: item.iw,
        w,
        anchor: item.anchor,
    };
    if cfg.golden {
        // The golden side: the mechanical form only, for a constant index folded as above; the
        // refinements of the netlist side come from its records. The check compares it with
        // the op as the Word IR defines it (`Spec`), never with the same code again.
        let swap = cfg.fault == Some(ExpandFault::SwapLeaves);
        let built = mechanical_with(item, n_eff, &shape, swap)?;
        let mut done = make(
            built.clone(),
            Vec::new(),
            false,
            cfg.evidence.then(|| (built.clone(), built)),
        );
        done.spec = cfg.evidence.then(|| Spec::Get {
            src: item.src.clone(),
            w,
            n: item.n,
            idx: (item.idx, item.iw),
            const_index: item.const_index,
        });
        return Ok(done);
    }
    if let Some(c) = item.const_index {
        // A constant index is the mechanical form at that index, folded: an element, or the free
        // value of the padding or of the high bits that the index reaches. Nothing is refined, so
        // there is no record, and the free value stays where the mechanical form has it.
        let swap = cfg.fault == Some(ExpandFault::SwapLeaves);
        let idx = b.konst(Bits::from_u64(item.iw, c)?);
        let (root, _) = mech(&mut b, &elems, idx, &shape, MechOpts { high: true, swap });
        let built = b.finish(&[root]);
        let check = if cfg.evidence {
            Some((mechanical(item, n_eff, &shape)?, built.clone()))
        } else {
            None
        };
        return Ok(make(built, Vec::new(), false, check));
    }
    let idx = b.leaf(item.idx, item.iw);
    let decoded = decoded_form(cfg, n_eff, w, item.free);
    let root = if decoded {
        decoded_root(&mut b, cfg, item, &elems, idx)?
    } else {
        let swap = cfg.fault == Some(ExpandFault::SwapLeaves);
        mech(&mut b, &elems, idx, &shape, MechOpts { high: false, swap }).0
    };
    let built = b.finish(&[root]);
    // The records: the padding of the tree that the decoded form drops is 0, and the high bits of
    // the index that the output does not read take the tree.
    let mut records: Refinements = Vec::new();
    if decoded {
        for d in 0..pad_count(n_eff) {
            records.push((Leaf::Pad(d), UndefValue::Const(Bits::zero(w))));
        }
    }
    if item.iw > l {
        records.push((Leaf::High, UndefValue::OtherArm));
    }
    if cfg.fault == Some(ExpandFault::DropRecord) {
        records.clear();
    }
    let check = if cfg.evidence {
        Some((mechanical(item, n_eff, &shape)?, built.clone()))
    } else {
        None
    };
    Ok(make(built, records, decoded, check))
}

/// The decoded form of a read: the AND-OR of the entries over the hits of the low bits of the
/// index, or one marked `onehot_mux` for a read of rows that are no table.
fn decoded_root(
    b: &mut TermBuilder,
    cfg: &ExpandCfg,
    item: &Item,
    elems: &[Node],
    idx: Node,
) -> Result<Node, Diagnostic> {
    let (n_eff, l) = item.reach();
    let w = item.w;
    let pos = if item.iw > l {
        b.extract(idx, 0, l)
    } else {
        idx
    };
    let mut hits = Vec::with_capacity(n_eff as usize);
    for k in 0..n_eff {
        let kk = b.konst(Bits::from_u64(l, u64::from(k))?);
        hits.push(b.icmp(Pred::Eq, pos, kk));
    }
    if cfg.marks && u64::from(n_eff) >= cfg.min_rows && !item.all_const {
        let rev: Vec<Node> = hits.iter().rev().copied().collect();
        let sel = b.nary(OpKind::Concat, n_eff, &rev);
        return Ok(if cfg.fault == Some(ExpandFault::DropMark) {
            let mut args = vec![sel];
            args.extend(elems.iter().copied());
            b.nary(OpKind::OnehotMux, w, &args)
        } else {
            b.array_read(sel, elems)
        });
    }
    let mut terms = Vec::with_capacity(n_eff as usize);
    for (hit, e) in hits.iter().zip(elems) {
        let mask = if w == 1 {
            *hit
        } else {
            b.ext(OpKind::Sext, *hit, w)
        };
        terms.push(b.nary(OpKind::And, w, &[mask, *e]));
    }
    Ok(if terms.len() == 1 {
        terms[0]
    } else {
        b.nary(OpKind::Or, w, &terms)
    })
}

/// The mechanical form of `item` for the check: the tree with the free value of the high bits,
/// over the index (a constant index is the constant).
fn mechanical(item: &Item, n_eff: u32, shape: &MechShape) -> Result<Built, Diagnostic> {
    mechanical_with(item, n_eff, shape, false)
}

/// [`mechanical`] with the two arms of every select swapped when `swap` (a fault of the tests).
fn mechanical_with(
    item: &Item,
    n_eff: u32,
    shape: &MechShape,
    swap: bool,
) -> Result<Built, Diagnostic> {
    let mut m = TermBuilder::new(fold_opts());
    let elems = elements(&mut m, item, n_eff)?;
    let idx = match item.const_index {
        Some(c) => m.konst(Bits::from_u64(item.iw, c)?),
        None => m.leaf(item.idx, item.iw),
    };
    let opts = MechOpts { high: true, swap };
    let (root, _) = mech(&mut m, &elems, idx, shape, opts);
    Ok(m.finish(&[root]))
}

/// The padding ops of the tree over `n` entries: one for each odd layer.
fn pad_count(n: u32) -> u32 {
    let mut len = n;
    let mut pads = 0;
    while len > 1 {
        pads += len % 2;
        len = len.div_ceil(2);
    }
    pads
}

/// What the last run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExpandCounts {
    /// The `array_get` ops expanded.
    pub expanded: u32,
    /// Of them, the ops that took the decoded form (`expand_array_get`).
    pub decoded: u32,
    /// The ops that took the tree form (`expand_shiftx`).
    pub trees: u32,
    /// The ops whose search for the free bits of the operand was over its budget, so they are
    /// the shift (`expand_shiftx`).
    pub free_over_budget: u32,
    /// The records written.
    pub records: u32,
    /// The chunks of ops the round cut (each is one window of the driver).
    pub chunks: u32,
}

/// The pass `expand_array_get`.
#[derive(Debug)]
pub struct ExpandArrayGet {
    /// What the pass does.
    pub cfg: ExpandCfg,
    /// The records of the last run, as rows of run 0 (the caller numbers the run).
    pub records: Vec<UndefRecord>,
    /// What the last run did.
    pub counts: ExpandCounts,
}

impl ExpandArrayGet {
    /// The pass with `cfg`.
    #[must_use]
    pub fn with(cfg: ExpandCfg) -> ExpandArrayGet {
        ExpandArrayGet {
            cfg,
            records: Vec::new(),
            counts: ExpandCounts::default(),
        }
    }

    /// The pass with the settings of the knobs: `synth.word.expand_array_get.decoded`, the
    /// frontend knobs `frontend.array_marks` and `frontend.array_min_rows` (typed, as
    /// `sc_frontend::FrontendKnobs`) and the self-check knob. A knob that is missing is an error
    /// of the caller: the hosted environment registers them all.
    ///
    /// # Errors
    /// `API0003` for a knob that is missing or has a bad value.
    pub fn from_knobs(knobs: &sc_api::knob::KnobValues) -> Result<ExpandArrayGet, Diagnostic> {
        let fe = sc_frontend::FrontendKnobs::from_values(knobs)?;
        let own = crate::knobs::ExpandArrayGetKnobs::from_values(knobs)?;
        Ok(ExpandArrayGet::with(ExpandCfg {
            decoded: own.decoded,
            marks: fe.array_marks,
            min_rows: u64::try_from(fe.array_min_rows).unwrap_or(u64::MAX),
            fault: None,
            evidence: crate::knobs::self_check_on(knobs)?,
            chunk: CHUNK,
            golden: false,
        }))
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "expand_array_get",
        "Expand each array_get into selects of the elements of its array",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check", "frontend"])
    .with_codes(&[
        "SYN1704", "SYN1706", "SYN1707", "SYN1708", "SYN1709", "WRD0140",
    ])
    .with_phases(&["expand_array_get"])
    .with_facts(&[Fact::Word], &[], &[])
    .with_input_kinds(&[crate::word::ARRAY_TYPE, "array_get"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

/// What the pass hands to its check: the material of each expanded op.
#[derive(Clone, Debug, Default)]
pub struct ExpandEvidence {
    /// The ops, in the order of the splice.
    pub items: Vec<CheckItem>,
}

impl Pass<WordSubject> for ExpandArrayGet {
    type Evidence = ExpandEvidence;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(
        &mut self,
        subject: &mut WordSubject,
        env: &mut Env,
    ) -> Result<ExpandEvidence, Diagnostic> {
        self.records.clear();
        self.counts = ExpandCounts::default();
        if let Some(d) = check_stage(&subject.ir, Stage::Sroa).into_iter().next() {
            return Err(d);
        }
        let cost =
            crate::rewrite::ExpandCost::new(|ir, op| u64::from(ir.value_width(ir.op_args(op)[0])));
        let mut target =
            ExpandTarget::new(subject.ir.clone(), self.cfg.chunk, OpKind::ArrayGet, cost);
        if self.cfg.fault == Some(ExpandFault::KillWalkCapped) {
            target.cap_kill_walk(64);
        }
        if self.cfg.fault == Some(ExpandFault::KeepUnreadArrays) {
            target.keep_unread_arrays();
        }
        let generator = RuleGen {
            rule: ExpandGen { cfg: self.cfg },
        };
        run_round(
            &mut target,
            &generator,
            &env.live,
            None,
            &RoundCfg::default(),
        )
        .map_err(|mut d| d.swap_remove(0))?;
        let (ir, out) = target.finish()?;
        if let Some(d) = check_stage(&ir, Stage::Expand).into_iter().next() {
            return Err(d);
        }
        subject.ir = ir;
        self.counts = out.counts;
        self.records = out.records;
        Ok(ExpandEvidence { items: out.items })
    }
}

/// The self-check of [`ExpandArrayGet`]: the refinement check of the Word IR, and R4.
///
/// A free value that no record refines is an input shared by anchor on both sides, never filled
/// by the lowering, so R4 sees a dropped record of any kind: a constant (a padding that a form
/// reads as 0) and the other arm (`High`).
#[derive(Debug, Default)]
pub struct ExpandRefinement {
    rest: Mutex<Vec<Diagnostic>>,
}

impl ExpandRefinement {
    /// The warnings of the last run (`SYN1706`).
    pub fn take_rest(&self) -> Vec<Diagnostic> {
        std::mem::take(
            &mut *self
                .rest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

impl Check<WordSubject> for ExpandRefinement {
    type Evidence = ExpandEvidence;

    fn check(
        &self,
        before: &WordSubject,
        after: &WordSubject,
        evidence: &ExpandEvidence,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let sat = SatKnobs::from_values(&env.knobs)?;
        let check = CheckKnobs::from_values(&env.knobs)?;
        // No escalation: it is for the stage `map` and `synth.check` only (`sc-check/AGENTS.md`);
        // an answer the budget does not reach is `SYN1706`.
        let opts = CheckOpts {
            escalation: 0,
            ..crate::check_opts(env, &check, &sat)
        };
        let ph = env.live.phase("r4");
        let verdicts = r4_all(&evidence.items, &opts, &env.job)?;
        drop(ph);
        let mut open = 0u32;
        let mut first = None;
        for (it, v) in evidence.items.iter().zip(verdicts) {
            if !v {
                open += 1;
                first.get_or_insert_with(|| format!("{} anchor {}", it.module, it.anchor));
            }
        }
        if open > 0 {
            let at = first.unwrap_or_default();
            let what = evidence.items.first().map_or("ops", |i| i.what);
            self.rest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(Diagnostic::new(
                    SYN1706,
                    format!(
                        "{open} {what} were not proved equal to their mechanical form (the solver did not decide within `sat.inproc_conflicts`), the first {at}"
                    ),
                ));
        }
        // R4 first: it is the proof, and it names the anchor; the simulation of the refinement
        // is the second look.
        WordRefinement.check(before, after, &(), env, patterns)
    }
}

/// The replacements that apply the records to the free values of module `m`: a value to the value
/// that takes its place. The fill of the lowering is not applied here: the free values that are
/// left are filled by `lower` itself.
fn apply_records(
    ir: &mut WordIr,
    m: WModuleId,
    records: &Refinements,
) -> Result<BTreeMap<ValueId, ValueId>, Diagnostic> {
    let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let ops = ir.ops_of(m);
    // The anchored free values and the mux that reads each.
    let mut reader: BTreeMap<ValueId, (ValueId, ValueId)> = BTreeMap::new();
    for op in &ops {
        if ir.op_kind(*op) == OpKind::Mux {
            let a = ir.op_args(*op);
            let out = ValueId::new(ir.op_results(*op).start);
            if ir.op_kind(ir.value_op(a[1])) == OpKind::Undef {
                reader.insert(a[1], (out, a[2]));
            }
            if ir.op_kind(ir.value_op(a[2])) == OpKind::Undef {
                reader.insert(a[2], (out, a[1]));
            }
        }
    }
    for op in &ops {
        if ir.op_kind(*op) != OpKind::Undef {
            continue;
        }
        let Some(leaf) = ir.op_anchor(*op).and_then(|a| a.leaf) else {
            continue;
        };
        let u = ValueId::new(ir.op_results(*op).start);
        for (l, v) in records {
            if *l != leaf {
                continue;
            }
            match v {
                UndefValue::Const(b) => {
                    let c = ir.add_op(m, OpSpec::Const(b), None, None)?;
                    map.insert(u, ValueId::new(ir.op_results(c).start));
                }
                UndefValue::OtherArm => {
                    if let Some((out, other)) = reader.get(&u) {
                        map.insert(*out, *other);
                    }
                }
                UndefValue::Alias(_) => {}
            }
        }
    }
    Ok(map)
}

/// One side of R4 as a module of the scratch Word IR: the terms spliced over one input for each
/// leaf, the records applied (the mechanical side), and the value as the output `o`.
fn r4_side(
    ir: &mut WordIr,
    name: &str,
    built: &Built,
    inputs: &BTreeMap<u32, (u32, u32)>,
    free: &BTreeMap<[u32; 2], u32>,
    records: Option<&Refinements>,
) -> Result<(), Diagnostic> {
    let m = ir.add_module(name)?;
    // A free value that no record refines is one input, named by its anchor, on both sides: the
    // fill of the lowering is not applied to it, so a refinement that the output makes and no
    // record says is a difference.
    let mut free_in: BTreeMap<[u32; 2], ValueId> = BTreeMap::new();
    for (key, width) in free {
        let op = ir.add_op(
            m,
            OpSpec::Input {
                name: &format!("u{}_{}", key[0], key[1]),
                width: *width,
            },
            None,
            None,
        )?;
        free_in.insert(*key, ValueId::new(ir.op_results(op).start));
    }
    let mut by_leaf: BTreeMap<u32, ValueId> = BTreeMap::new();
    for (raw, (pos, width)) in inputs {
        let op = ir.add_op(
            m,
            OpSpec::Input {
                name: &format!("i{pos}"),
                width: *width,
            },
            None,
            None,
        )?;
        by_leaf.insert(*raw, ValueId::new(ir.op_results(op).start));
    }
    let leaves: Vec<ValueId> = built
        .leaves()
        .iter()
        .map(|(v, _)| by_leaf[&v.raw()])
        .collect();
    let roots = built.splice(ir, m, None, &leaves, None)?;
    let mut value = roots[0];
    let mut map = match records {
        Some(r) => apply_records(ir, m, r)?,
        None => BTreeMap::new(),
    };
    for op in ir.ops_of(m) {
        if ir.op_kind(op) != OpKind::Undef {
            continue;
        }
        let u = ValueId::new(ir.op_results(op).start);
        if let Some(a) = ir.op_anchor(op)
            && !map.contains_key(&u)
            && let Some(input) = free_in.get(&a.words())
            && ir.value_width(*input) == ir.value_width(u)
        {
            map.insert(u, *input);
        }
        // A free value that no anchor pairs is 0 on both sides: `lower` refuses `undef`.
        if let std::collections::btree_map::Entry::Vacant(e) = map.entry(u) {
            let zero = Bits::zero(ir.value_width(u));
            let c = ir.add_op(m, OpSpec::Const(&zero), None, None)?;
            e.insert(ValueId::new(ir.op_results(c).start));
        }
    }
    let map = resolve_chains(&map);
    value = map.get(&value).copied().unwrap_or(value);
    ir.add_op(m, OpSpec::Output { name: "o", value }, None, None)?;
    ir.replace_uses_map(&map)?;
    let free_ops: Vec<OpId> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Undef)
        .collect();
    ir.kill_ops(&free_ops)?;
    let order = ir.topological_order(m);
    ir.reorder_module(m, &order)?;
    Ok(())
}

/// The Word IR ops of the items that R4 lowers and checks together. A fixed number, so that the
/// batches do not depend on the thread count; it bounds the lowered netlists that are alive at
/// once (an item above it is a batch of its own). The ops stand for the lowered gates, which
/// follow the widths of the ops: the bound is an estimate of the memory, not a limit of it.
const R4_BATCH_OPS: u64 = 1 << 15;

/// Lowers one `CheckItem` into the two modules (`mech`, `out`) of its scratch `BitIr`.
fn lower_r4(it: &CheckItem) -> Result<Lowered, Diagnostic> {
    let mut inputs: BTreeMap<u32, (u32, u32)> = BTreeMap::new();
    for (v, width) in it.mech.leaves().iter().chain(it.out.leaves()) {
        let n = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
        inputs.entry(v.raw()).or_insert((n, *width));
    }
    let mut free: BTreeMap<[u32; 2], u32> = BTreeMap::new();
    for op in it.mech.ops().iter().chain(it.out.ops()) {
        if op.kind == OpKind::Undef
            && let Some(a) = op.anchor
        {
            free.insert(a.words(), op.width);
        }
    }
    let mut ir = WordIr::new();
    r4_side(&mut ir, "mech", &it.mech, &inputs, &free, Some(&it.records))?;
    r4_side(&mut ir, "out", &it.out, &inputs, &free, None)?;
    let libs = LibSet {
        corner: String::new(),
        libs: Vec::new(),
    };
    lower(&ir, &libs, &MatchLib::cellless(), &LowerOpts::default())
        .map_err(|mut d| d.swap_remove(0))
}

/// Converts a `CheckReport` for `it` into `true` (proved equal), `false` (undecided), or `SYN1704`.
fn report_verdict(rep: &CheckReport, it: &CheckItem) -> Result<bool, Diagnostic> {
    let mut open = false;
    for (_, status) in &rep.outputs {
        match status {
            OutStatus::Equal => {}
            OutStatus::Differs(cex) => {
                return Err(Diagnostic::new(
                    SYN1704,
                    format!(
                        "module {} anchor {}: the mechanical form with its records and the output differ for some value of the free signals (a counterexample over {} signals)",
                        it.module,
                        it.anchor,
                        cex.len()
                    ),
                ));
            }
            OutStatus::Undecided => open = true,
        }
    }
    Ok(!open)
}

/// R4 for one batch of items: each is lowered, its outputs are split into check units by the
/// cost of their cones (`units::plan`), and all units of the batch run in parallel
/// (`units::run_plans`). With a work budget on `job` the items run one after the other on `job`
/// itself, as the budget needs. One verdict for each item: `Err(SYN1704)` when the forms differ.
///
/// # Errors
/// Any error but `SYN1704` (a failed lowering, pairing or check) stops the batch.
fn r4_batch(
    items: &[CheckItem],
    opts: &CheckOpts,
    job: &Job,
) -> Result<Vec<Result<bool, Diagnostic>>, Diagnostic> {
    let cost = |it: &CheckItem| (it.mech.ops().len() + it.out.ops().len()) as u64 + 1;
    let lowered = try_map_costed(items, cost, |_, it| {
        let l = lower_r4(it)?;
        let mods = l.bit.modules();
        let (a, b) = (mods[0], mods[1]);
        let pairs = pair(
            &comb_cut(&l.bit, a),
            &comb_cut(&l.bit, b),
            &name_key(&l.bit, a),
            &name_key(&l.bit, b),
        )?;
        Ok((l, pairs))
    })?;
    let (lowered, pairs): (Vec<Lowered>, Vec<Pairs>) = lowered.into_iter().unzip();
    let reports: Vec<CheckReport> = if job.remaining().is_some() {
        let mut out = Vec::with_capacity(lowered.len());
        for (l, p) in lowered.iter().zip(&pairs) {
            let mods = l.bit.modules();
            out.push(check_comb(
                (&l.bit, mods[0]),
                (&l.bit, mods[1]),
                p,
                opts,
                &mut BatSolver::new(),
                job,
            )?);
        }
        out
    } else {
        let both: Vec<usize> = (0..lowered.len()).collect();
        let planned = try_map_costed(
            &both,
            |&i| u64::from(lowered[i].bit.node_count()) + 1,
            |_, &i| {
                let l = &lowered[i];
                let mods = l.bit.modules();
                Ok((
                    plan(
                        (&l.bit, mods[0]),
                        (&l.bit, mods[1]),
                        &pairs[i].outputs,
                        UNIT_COST,
                    ),
                    PairIndex::new(&pairs[i]),
                ))
            },
        )?;
        let (plans, indexes): (Vec<Plan>, Vec<PairIndex>) = planned.into_iter().unzip();
        let by_item = run_plans(
            &plans,
            job,
            |t, u, child| {
                let mods = lowered[t].bit.modules();
                let unit_opts = CheckOpts {
                    escalation: plans[t].share(u, opts.escalation),
                    ..*opts
                };
                check_comb_outputs(
                    (&lowered[t].bit, mods[0]),
                    (&lowered[t].bit, mods[1]),
                    (&pairs[t], &indexes[t], &plans[t].units[u]),
                    (&unit_opts, &[]),
                    &mut BatSolver::new(),
                    child,
                )
            },
            |_| {},
        )?;
        let mut out = Vec::with_capacity(by_item.len());
        for ((pl, rs), p) in plans.iter().zip(by_item).zip(&pairs) {
            let rs = rs.into_iter().collect::<Result<Vec<_>, _>>()?;
            out.push(
                merge(pl, &p.outputs, rs).map_err(|e| Diagnostic::new(crate::codes::SYN0535, e))?,
            );
        }
        out
    };
    Ok(items
        .iter()
        .zip(&reports)
        .map(|(it, rep)| report_verdict(rep, it))
        .collect())
}

/// Runs R4 over all items in batches of at most [`R4_BATCH_OPS`] ops (an item above it alone).
/// The verdicts are in item order, and so is the first `SYN1704`.
fn r4_all(items: &[CheckItem], opts: &CheckOpts, job: &Job) -> Result<Vec<bool>, Diagnostic> {
    let cost = |it: &CheckItem| (it.mech.ops().len() + it.out.ops().len()) as u64 + 1;
    let mut verdicts: Vec<Result<bool, Diagnostic>> = Vec::with_capacity(items.len());
    let mut start = 0;
    while start < items.len() {
        let mut end = start + 1;
        let mut weight = cost(&items[start]);
        while end < items.len() && weight + cost(&items[end]) <= R4_BATCH_OPS {
            weight += cost(&items[end]);
            end += 1;
        }
        let batch = r4_batch(&items[start..end], opts, job)?;
        let failed = batch.iter().any(Result::is_err);
        verdicts.extend(batch);
        if failed {
            break;
        }
        start = end;
    }
    verdicts.into_iter().collect()
}
