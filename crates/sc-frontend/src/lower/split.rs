//! Per-bit rewriting of word ops that form a cycle only by their width.
//!
//! A vector form such as `assign c[8:1] = g | (p & c[7:0]);` reads bits of `c` that its own
//! `or` writes, so the word-level graph has a cycle, although each bit of `c` depends on the
//! bit below it only. [`split_cycles`] finds the strongly connected sets of the bitwise ops
//! (`and`, `or`, `xor`, `not`, `mux`, `slice`, `concat`, `replicate`, `zext`, `sext`, and a shift
//! by a constant) of a module
//! and rewrites each set bit by bit: a bit of a bitwise op is a one-bit op of the same bits of
//! its operands, and a bit of a `slice`, `concat`, `replicate`, extension or shift by a constant is the
//! bit it selects, with no op. A set that nothing outside it reads is dead and is killed. A set
//! whose results have more than [`MAX_SPLIT_BITS`] bits together is not split (note `RTL0233`).
//! If the bit-level graph still has a cycle, the set is left as it is and
//! the verifier reports the cycle (`WRD0104`). A cycle through another op (an `add`, a shift, a
//! register) is not touched. Every walk uses an explicit stack.

#![allow(
    clippy::many_single_char_names,
    reason = "a value `v`, a bit `j` and the operands `a`, `t` and `f`, as in the IR rules"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_word::{Bits, OpId, OpKind, OpSpec, SrcSpan, ValueId, WordIr};

use super::Cx;
use crate::codes::RTL0233;

/// The most result bits that the ops of one set may have together (proposed, 2^20). The split
/// makes at most one one-bit op per result bit, so the work of a split is bounded by a constant;
/// a set above the limit is kept for the verifier. To be measured on the corpus.
pub const MAX_SPLIT_BITS: u64 = 1 << 20;

/// Whether an op is a bitwise op for the split: a bit of its result is a bit of its operands.
fn bitwise(ir: &WordIr, op: OpId) -> bool {
    match ir.op_kind(op) {
        OpKind::And
        | OpKind::Or
        | OpKind::Xor
        | OpKind::Not
        | OpKind::Mux
        | OpKind::Slice
        | OpKind::Concat
        | OpKind::Replicate
        | OpKind::Zext
        | OpKind::Sext => true,
        // A shift by a constant selects bits.
        OpKind::Shl | OpKind::ShrU | OpKind::ShrS => ir
            .op_args(op)
            .get(1)
            .is_some_and(|a| ir.op_kind(ir.value_op(*a)) == OpKind::Const),
        _ => false,
    }
}

/// The amount of a shift by a constant, saturated at `u32::MAX`.
fn shift_amount(ir: &WordIr, op: OpId) -> u32 {
    let amount = ir.value_op(ir.op_args(op)[1]);
    let bits = ir.const_bits(amount);
    let words = bits.words();
    if words.iter().skip(1).any(|w| *w != 0) {
        u32::MAX
    } else {
        words.first().copied().unwrap_or(0)
    }
}

/// The strongly connected sets of a graph in compressed form that are cycles: of two or more
/// nodes, or of one node with an edge to itself.
fn cyclic_sets(n: usize, offsets: &[usize], targets: &[u32]) -> Vec<Vec<usize>> {
    const NONE: u32 = u32::MAX;
    let mut index = vec![NONE; n];
    let mut low = vec![0u32; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut calls: Vec<(usize, usize)> = Vec::new();
    let mut counter = 0u32;
    let mut out = Vec::new();
    for root in 0..n {
        if index[root] != NONE {
            continue;
        }
        index[root] = counter;
        low[root] = counter;
        counter += 1;
        stack.push(root);
        on_stack[root] = true;
        calls.push((root, offsets[root]));
        while let Some(&mut (v, ref mut next)) = calls.last_mut() {
            if *next < offsets[v + 1] {
                let w = targets[*next] as usize;
                *next += 1;
                if index[w] == NONE {
                    index[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    stack.push(w);
                    on_stack[w] = true;
                    calls.push((w, offsets[w]));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            calls.pop();
            if let Some(&(parent, _)) = calls.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                let mut set = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    set.push(w);
                    if w == v {
                        break;
                    }
                }
                let self_loop = u32::try_from(v).is_ok_and(|v| {
                    targets[offsets[v as usize]..offsets[v as usize + 1]].contains(&v)
                });
                if set.len() > 1 || self_loop {
                    set.sort_unstable();
                    out.push(set);
                }
            }
        }
    }
    out
}

/// The bit of the operand that bit `j` of a shift by `k` of a `w`-bit value is, or `None` for a
/// 0 that is shifted in. `kind` is a shift.
fn shifted(kind: OpKind, k: u32, w: u32, j: u32) -> Option<u32> {
    let (j, k, w) = (u64::from(j), u64::from(k), u64::from(w));
    let bit = match kind {
        OpKind::Shl => j.checked_sub(k),
        OpKind::ShrU => (j + k < w).then_some(j + k),
        // The sign bit is shifted in.
        _ => Some((j + k).min(w - 1)),
    };
    bit.and_then(|b| u32::try_from(b).ok())
}

/// A one-bit op that is made for the bit of another.
struct BitOps {
    /// The one-bit value of `(value, bit)`.
    memo: BTreeMap<(u32, u32), ValueId>,
    /// The bits that are being worked out: a bit that asks for itself is a cycle of bits.
    open: BTreeSet<(u32, u32)>,
    /// Every op made, to remove them when the set cannot be split.
    created: Vec<OpId>,
}

type Span3 = Option<(String, u32, u32)>;

fn span_of(cx: &Cx<'_>, op: OpId) -> Span3 {
    cx.ir
        .op_span(op)
        .map(|s| (s.file.to_owned(), s.start, s.end))
}

fn make(cx: &mut Cx<'_>, spec: OpSpec<'_>, span: &Span3) -> Result<ValueId, Diagnostic> {
    let sp = span.as_ref().map(|(f, s, e)| SrcSpan {
        file: f,
        start: *s,
        end: *e,
    });
    let op = cx.ir.add_op(cx.m, spec, None, sp)?;
    Ok(ValueId::new(cx.ir.op_results(op).start))
}

impl BitOps {
    fn made(&mut self, cx: &Cx<'_>, v: ValueId) {
        self.created.push(cx.ir.value_op(v));
    }

    /// The one-bit value of bit `j` of `v`, or `None` when the bits depend on themselves.
    #[allow(clippy::too_many_lines, reason = "one arm per kind of op")]
    fn bit(
        &mut self,
        cx: &mut Cx<'_>,
        in_set: &BTreeSet<u32>,
        v0: ValueId,
        j0: u32,
    ) -> Result<Option<ValueId>, Diagnostic> {
        enum Step {
            Enter(ValueId, u32),
            Exit(ValueId, u32),
        }
        let mut steps = vec![Step::Enter(v0, j0)];
        while let Some(step) = steps.pop() {
            match step {
                Step::Enter(v, j) => {
                    let key = (v.raw(), j);
                    if self.memo.contains_key(&key) {
                        continue;
                    }
                    if self.open.contains(&key) {
                        return Ok(None);
                    }
                    let op = cx.ir.value_op(v);
                    if !in_set.contains(&op.raw()) {
                        // A value that is not in the set is a boundary: its bit is a slice.
                        let b = if cx.ir.value_width(v) == 1 {
                            v
                        } else {
                            let sp = span_of(cx, op);
                            let b = make(
                                cx,
                                OpSpec::Slice {
                                    a: v,
                                    low: j,
                                    width: 1,
                                },
                                &sp,
                            )?;
                            self.made(cx, b);
                            b
                        };
                        self.memo.insert(key, b);
                        continue;
                    }
                    self.open.insert(key);
                    steps.push(Step::Exit(v, j));
                    let args = cx.ir.op_args(op);
                    let wa = |cx: &Cx<'_>, i: usize| cx.ir.value_width(args[i]);
                    match cx.ir.op_kind(op) {
                        OpKind::Slice => steps.push(Step::Enter(args[0], cx.ir.op_attr(op)[0] + j)),
                        OpKind::Concat => {
                            let mut offset = j;
                            for i in (0..args.len()).rev() {
                                let w = wa(cx, i);
                                if offset < w {
                                    steps.push(Step::Enter(args[i], offset));
                                    break;
                                }
                                offset -= w;
                            }
                        }
                        OpKind::Replicate => {
                            steps.push(Step::Enter(args[0], j % wa(cx, 0)));
                        }
                        OpKind::Zext => {
                            if j < wa(cx, 0) {
                                steps.push(Step::Enter(args[0], j));
                            }
                        }
                        OpKind::Sext => {
                            steps.push(Step::Enter(args[0], j.min(wa(cx, 0) - 1)));
                        }
                        OpKind::Mux => {
                            steps.push(Step::Enter(args[0], 0));
                            steps.push(Step::Enter(args[1], j));
                            steps.push(Step::Enter(args[2], j));
                        }
                        OpKind::Shl | OpKind::ShrU | OpKind::ShrS => {
                            let w = wa(cx, 0);
                            if let Some(src) =
                                shifted(cx.ir.op_kind(op), shift_amount(cx.ir, op), w, j)
                            {
                                steps.push(Step::Enter(args[0], src));
                            }
                        }
                        _ => steps.extend(args.iter().map(|a| Step::Enter(*a, j))),
                    }
                }
                Step::Exit(v, j) => {
                    let key = (v.raw(), j);
                    self.open.remove(&key);
                    let op = cx.ir.value_op(v);
                    let args = cx.ir.op_args(op);
                    let sp = span_of(cx, op);
                    let at = |me: &BitOps, a: ValueId, b: u32| me.memo.get(&(a.raw(), b)).copied();
                    let kind = cx.ir.op_kind(op);
                    let value = match kind {
                        OpKind::Slice => at(self, args[0], cx.ir.op_attr(op)[0] + j),
                        OpKind::Concat => {
                            let mut offset = j;
                            let mut found = None;
                            for a in args.iter().rev() {
                                let w = cx.ir.value_width(*a);
                                if offset < w {
                                    found = at(self, *a, offset);
                                    break;
                                }
                                offset -= w;
                            }
                            found
                        }
                        OpKind::Replicate => at(self, args[0], j % cx.ir.value_width(args[0])),
                        OpKind::Zext if j >= cx.ir.value_width(args[0]) => {
                            let zero = Bits::from_u64(1, 0)?;
                            let z = make(cx, OpSpec::Const(&zero), &sp)?;
                            self.made(cx, z);
                            Some(z)
                        }
                        OpKind::Zext => at(self, args[0], j),
                        OpKind::Shl | OpKind::ShrU | OpKind::ShrS => {
                            let w = cx.ir.value_width(args[0]);
                            if let Some(src) = shifted(kind, shift_amount(cx.ir, op), w, j) {
                                at(self, args[0], src)
                            } else {
                                let zero = Bits::from_u64(1, 0)?;
                                let z = make(cx, OpSpec::Const(&zero), &sp)?;
                                self.made(cx, z);
                                Some(z)
                            }
                        }
                        OpKind::Sext => at(self, args[0], j.min(cx.ir.value_width(args[0]) - 1)),
                        OpKind::Mux => {
                            let (t, f) = (at(self, args[1], j), at(self, args[2], j));
                            let sel = at(self, args[0], 0);
                            match (sel, t, f) {
                                (Some(sel), Some(t), Some(f)) => {
                                    let m = make(cx, OpSpec::Mux { sel, t, f }, &sp)?;
                                    self.made(cx, m);
                                    Some(m)
                                }
                                _ => None,
                            }
                        }
                        _ => {
                            let bits: Option<Vec<ValueId>> =
                                args.iter().map(|a| at(self, *a, j)).collect();
                            match bits {
                                Some(bits) => {
                                    let n = make(cx, OpSpec::Nary { kind, args: &bits }, &sp)?;
                                    self.made(cx, n);
                                    Some(n)
                                }
                                None => None,
                            }
                        }
                    };
                    let Some(value) = value else {
                        return Ok(None);
                    };
                    self.memo.insert(key, value);
                }
            }
        }
        Ok(self.memo.get(&(v0.raw(), j0)).copied())
    }
}

/// Rewrites the cycles of the module of `cx` that are cycles of its width only. See the module
/// documentation.
///
/// # Errors
/// The errors of the ops that it makes.
#[allow(
    clippy::too_many_lines,
    reason = "one pass to find the sets and one to rewrite each"
)]
pub(super) fn split_cycles(cx: &mut Cx<'_>) -> Result<(), Diagnostic> {
    let ops: Vec<OpId> = cx
        .ir
        .ops_of(cx.m)
        .into_iter()
        .filter(|o| bitwise(cx.ir, *o))
        .collect();
    // The ops are in ID order, so an op finds its index by search.
    let raws: Vec<u32> = ops.iter().map(|o| o.raw()).collect();
    let index = |o: OpId| {
        raws.binary_search(&o.raw())
            .map_or(u32::MAX, |i| u32::try_from(i).unwrap_or(u32::MAX))
    };
    // The edges run from the op that makes a value to the op that reads it.
    let mut edges: Vec<(u32, u32)> = Vec::new();
    for (i, o) in ops.iter().enumerate() {
        for a in cx.ir.op_args(*o) {
            let from = index(cx.ir.value_op(a));
            if from != u32::MAX {
                edges.push((from, u32::try_from(i).unwrap_or(u32::MAX)));
            }
        }
    }
    edges.sort_unstable();
    edges.dedup();
    let mut offsets = vec![0usize; ops.len() + 1];
    for (from, _) in &edges {
        offsets[*from as usize + 1] += 1;
    }
    for i in 0..ops.len() {
        offsets[i + 1] += offsets[i];
    }
    let targets: Vec<u32> = edges.iter().map(|e| e.1).collect();
    let sets = cyclic_sets(ops.len(), &offsets, &targets);
    if sets.is_empty() {
        return Ok(());
    }
    // The ops outside a set that read a value of it.
    let cyclic: BTreeSet<u32> = sets
        .iter()
        .flatten()
        .flat_map(|i| cx.ir.op_results(ops[*i]))
        .collect();
    let mut readers: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for o in cx.ir.ops_of(cx.m) {
        for a in cx.ir.op_args(o) {
            if cyclic.contains(&a.raw()) {
                readers.entry(a.raw()).or_default().push(o.raw());
            }
        }
    }
    for set in sets {
        let set_ops: Vec<OpId> = set.iter().map(|i| ops[*i]).collect();
        let in_set: BTreeSet<u32> = set_ops.iter().map(|o| o.raw()).collect();
        let needed: Vec<ValueId> = set_ops
            .iter()
            .flat_map(|o| cx.ir.op_results(*o))
            .filter(|v| {
                readers
                    .get(v)
                    .is_some_and(|rs| rs.iter().any(|r| !in_set.contains(r)))
            })
            .map(ValueId::new)
            .collect();
        if needed.is_empty() {
            // Nothing outside the set reads it: it is dead.
            cx.ir.kill_ops(&set_ops)?;
            continue;
        }
        let bits_of_set: u64 = set_ops
            .iter()
            .flat_map(|o| cx.ir.op_results(*o))
            .map(|v| u64::from(cx.ir.value_width(ValueId::new(v))))
            .sum();
        cx.fold.peak_split(bits_of_set);
        if bits_of_set > MAX_SPLIT_BITS {
            let at = cx
                .ir
                .op_span(set_ops[0])
                .map(|s| sc_api::diag::Location::Span {
                    file: s.file.to_owned(),
                    start: s.start,
                    end: s.end,
                });
            let mut note = Diagnostic::new(
                RTL0233,
                format!(
                    "a cycle of bitwise ops with {bits_of_set} result bits is not split bit by bit because it is above the limit of {MAX_SPLIT_BITS} result bits; the verifier reports it as a cycle"
                ),
            )
            .with_payload(serde_json::json!({"bits": bits_of_set, "limit": MAX_SPLIT_BITS}));
            if let Some(at) = at {
                note = note.at(at);
            }
            cx.diags.push(note);
            continue;
        }
        let mut bits = BitOps {
            memo: BTreeMap::new(),
            open: BTreeSet::new(),
            created: Vec::new(),
        };
        let mut split = true;
        'values: for v in &needed {
            for j in 0..cx.ir.value_width(*v) {
                if bits.bit(cx, &in_set, *v, j)?.is_none() {
                    split = false;
                    break 'values;
                }
            }
        }
        if !split {
            // The bits depend on themselves: the cycle is real and the verifier reports it.
            cx.ir.kill_ops(&bits.created)?;
            continue;
        }
        let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
        for v in &needed {
            let w = cx.ir.value_width(*v);
            let sp = span_of(cx, cx.ir.value_op(*v));
            let parts: Vec<ValueId> = (0..w)
                .rev()
                .filter_map(|j| bits.memo.get(&(v.raw(), j)).copied())
                .collect();
            let new = if let [one] = parts.as_slice() {
                *one
            } else {
                make(
                    cx,
                    OpSpec::Nary {
                        kind: OpKind::Concat,
                        args: &parts,
                    },
                    &sp,
                )?
            };
            map.insert(*v, new);
        }
        cx.ir.replace_uses_map(&map)?;
        cx.ir.kill_ops(&set_ops)?;
    }
    Ok(())
}
