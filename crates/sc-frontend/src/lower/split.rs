//! Per-bit rewriting of word ops that form a cycle only by their width.
//!
//! A vector form such as `assign c[8:1] = g | (p & c[7:0]);` reads bits of `c` that its own
//! `or` writes, so the word-level graph has a cycle, although each bit of `c` depends on the
//! bit below it only. [`split_cycles`] finds the strongly connected sets of the bitwise ops
//! (`and`, `or`, `xor`, `not`, `mux`, `onehot_mux` (per bit over its data operands, with every bit of its select), `extract`, `concat`, `replicate`, `zext`, `sext`, `bitcast`,
//! `array_create`, `array_get` (bit `j` is the `array_get` of the array of the bits `j` of the elements, with every bit of the index), `array_inject` (bit `b` of element `k` is `index == k ? e[b] : a[k][b]`, or the array's own bit when the injected element keeps `array_get(a, i)` at that bit), and a shift or `shiftx`
//! by a constant) of a module
//! and rewrites each set bit by bit: a bit of a bitwise op is a one-bit op of the same bits of
//! its operands, and a bit of an `extract`, `concat`, `replicate`, extension or shift by a constant is the
//! bit it selects, with no op. A set that nothing outside it reads is dead and is killed. A set
//! whose results have more than [`MAX_SPLIT_BITS`] bits together is not split (note `RTL0233`).
//! A bit of a `mux` whose two data bits are the same signal (the same one-bit value, or bits
//! of one source seen through `extract`, `concat`, `bitcast` and muxes whose two data bits are the same
//! signal) is that signal and does not read the select: the merge of a guarded write muxes a whole register, and the fields that the
//! write leaves alone are equal in both arms.
//! If the bit-level graph still has a cycle, the set is left as it is and
//! the verifier reports the cycle (`WRD0104`). A set may also hold ops that are not bitwise (an
//! `add`, a comparison, a shift by a variable amount): such an op stays, reads
//! every bit of its operands, and gets its operands as a `concat` of the bit values (cast back to
//! `!array` when a needed bitwise result has array type, while array boundary operands and opaque
//! array results are cast once to integers before bit extraction). A cycle through a register or
//! an instance is not touched. Every walk uses an explicit stack.

#![allow(
    clippy::many_single_char_names,
    reason = "a value `v`, a bit `j` and the operands `a`, `t` and `f`, as in the IR rules"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_word::{Bits, OpId, OpKind, OpSpec, SrcSpan, ValueId, ValueRank, WordIr};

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
        | OpKind::OnehotMux
        | OpKind::Extract
        | OpKind::Concat
        | OpKind::Replicate
        | OpKind::Zext
        | OpKind::Sext
        | OpKind::Bitcast
        | OpKind::ArrayCreate
        | OpKind::ArrayGet
        | OpKind::ArrayInject => true,
        // A shift or `shiftx` by a constant selects bits.
        OpKind::Shl | OpKind::ShrU | OpKind::ShrS | OpKind::Shiftx => ir
            .op_args(op)
            .get(1)
            .is_some_and(|a| ir.op_kind(ir.value_op(*a)) == OpKind::Const),
        _ => false,
    }
}

/// Whether an op is combinational and not a bitwise op: it reads all bits of its operands to
/// make each of its results. It stays as it is in a split set, and the bits of its operands
/// are joined again.
fn opaque(ir: &WordIr, op: OpId) -> bool {
    !bitwise(ir, op)
        && !matches!(
            ir.op_kind(op),
            OpKind::Input
                | OpKind::Output
                | OpKind::Const
                | OpKind::Undef
                | OpKind::Reg
                | OpKind::Latch
                | OpKind::ClockGate
                | OpKind::Inst
        )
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

/// The bit of the first operand that bit `j` of a constant-start `shiftx` reads, or `None` when
/// it is past the width `w`.
fn shiftx_src(ir: &WordIr, op: OpId, w: u32, j: u32) -> Option<u32> {
    u64::from(j)
        .checked_add(u64::from(shift_amount(ir, op)))
        .filter(|&s| s < u64::from(w))
        .and_then(|s| u32::try_from(s).ok())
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
    /// The opaque ops whose operand bits are being worked out, and those that are done.
    open_ops: BTreeSet<u32>,
    done_ops: BTreeSet<u32>,
    /// The bits of a `mux` whose two data bits are the same one-bit value: the bit is that
    /// value and does not read the select.
    same: BTreeSet<(u32, u32)>,
    /// The answers of `root_bit`, of the whole module: they are about the ops as they are, which
    /// a split does not change for the bits it asks about.
    roots: BTreeMap<(u32, u32), (u32, u32)>,
    /// Integer views of array values already cast by [`Self::extract_bit`].
    flats: BTreeMap<u32, ValueId>,
    /// The index values joined again by [`Self::joined_index`].
    indices: BTreeMap<u32, ValueId>,
    /// The one-bit `index == k` values per `(index, k)`, made by [`Self::index_is`].
    index_eq: BTreeMap<(u32, u32), ValueId>,
}

/// Whether bit `b` of `v` is bit `b` of `array_get(a, i)` (seen through `root_bit`), so
/// `array_inject(a, i, v)` leaves bit `b` of every element unchanged.
fn unchanged_lane(
    ir: &WordIr,
    roots: &mut BTreeMap<(u32, u32), (u32, u32)>,
    a: ValueId,
    i: ValueId,
    v: ValueId,
    b: u32,
) -> bool {
    let (rv, rb) = root_bit(ir, roots, v, b);
    if rb != b {
        return false;
    }
    let op = ir.value_op(ValueId::new(rv));
    if ir.op_kind(op) != OpKind::ArrayGet {
        return false;
    }
    let gargs = ir.op_args(op);
    gargs[0] == a && gargs[1] == i
}

/// The signal that bit `j` of `v` is, as a (value, bit) that is not made by an `extract`, a
/// `concat` or a `mux` whose two data bits are the same signal. `cache` holds the answers, and
/// a bit is its own signal while its sources are being worked out, so a bit that depends on
/// itself ends the walk as its own signal (the answer is then a different signal, never a
/// wrong equal one). Every (value, bit) is expanded once. Walks with an explicit stack.
pub(super) fn root_bit(
    ir: &WordIr,
    cache: &mut BTreeMap<(u32, u32), (u32, u32)>,
    v0: ValueId,
    j0: u32,
) -> (u32, u32) {
    // The operand bits that a bit comes from, or none when the bit is a signal of its own.
    let sources = |v: ValueId, j: u32| -> Vec<(ValueId, u32)> {
        let op = ir.value_op(v);
        let args = ir.op_args(op);
        match ir.op_kind(op) {
            OpKind::Extract => vec![(args[0], ir.op_attr(op)[0] + j)],
            OpKind::Concat => {
                // The first operand is the most significant.
                let mut rest = j;
                for a in args.iter().rev() {
                    let w = ir.value_width(*a);
                    if rest < w {
                        return vec![(*a, rest)];
                    }
                    rest -= w;
                }
                Vec::new()
            }
            OpKind::Bitcast => vec![(args[0], j)],
            OpKind::Mux => vec![(args[1], j), (args[2], j)],
            _ => Vec::new(),
        }
    };
    // (value, bit, whether its sources are done)
    let mut stack = vec![(v0, j0, false)];
    while let Some((v, j, done)) = stack.pop() {
        ir.probes().root_steps.add(1);
        let key = (v.raw(), j);
        if !done && cache.contains_key(&key) {
            continue;
        }
        let from = sources(v, j);
        if from.is_empty() {
            cache.insert(key, key);
        } else if !done {
            cache.insert(key, key);
            stack.push((v, j, true));
            for (a, b) in &from {
                stack.push((*a, *b, false));
            }
        } else {
            let roots: Vec<(u32, u32)> = from
                .iter()
                .map(|(a, b)| cache.get(&(a.raw(), *b)).copied().unwrap_or((a.raw(), *b)))
                .collect();
            let is_mux = from.len() == 2;
            let root = match roots.as_slice() {
                [one] => *one,
                [t, f] if is_mux && t == f => *t,
                _ => key,
            };
            cache.insert(key, root);
        }
    }
    cache
        .get(&(v0.raw(), j0))
        .copied()
        .unwrap_or((v0.raw(), j0))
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

/// Whether an index of `iw` bits can hold the value `k`.
fn holds(iw: u32, k: u32) -> bool {
    iw >= 32 || k >> iw == 0
}

/// A stack step of [`BitOps::bit`].
enum Step {
    Enter(ValueId, u32),
    Exit(ValueId, u32),
    /// The operands of an opaque op are done.
    ExitOp(OpId),
    /// The data bits of a `mux` are done: its select is needed only if they differ.
    MuxSelect(ValueId, u32),
    /// The one-bit view of a result of an opaque op.
    View(ValueId, u32),
}

/// Pushes bit `lane` of every element of `arr` (each `ew` bits) and every bit of `idx`.
fn push_lane_steps(
    ir: &WordIr,
    steps: &mut Vec<Step>,
    arr: ValueId,
    idx: ValueId,
    ew: u32,
    lane: u32,
) {
    let n = ir.value_width(arr) / ew;
    for m in 0..n {
        steps.push(Step::Enter(arr, m * ew + lane));
    }
    for bit in 0..ir.value_width(idx) {
        steps.push(Step::Enter(idx, bit));
    }
}

impl BitOps {
    fn made(&mut self, cx: &Cx<'_>, v: ValueId) {
        self.created.push(cx.ir.value_op(v));
    }

    /// Returns a 1-bit integer value for bit `j` of a value `v` that is not rewritten bit by bit
    /// (a boundary value outside the cyclic set or a result of an opaque op), casting an array
    /// value to its flat integer representation first.
    fn extract_bit(&mut self, cx: &mut Cx<'_>, v: ValueId, j: u32) -> Result<ValueId, Diagnostic> {
        let is_array = cx.ir.value_ty(v).is_array();
        let w = cx.ir.value_width(v);
        if w == 1 && !is_array {
            return Ok(v);
        }
        let sp = span_of(cx, cx.ir.value_op(v));
        let a = if is_array {
            if let Some(&flat) = self.flats.get(&v.raw()) {
                flat
            } else {
                let flat = make(
                    cx,
                    OpSpec::Bitcast {
                        a: v,
                        to: sc_word::Ty::Int(w),
                    },
                    &sp,
                )?;
                self.made(cx, flat);
                self.flats.insert(v.raw(), flat);
                flat
            }
        } else {
            v
        };
        if w == 1 {
            return Ok(a);
        }
        let b = make(
            cx,
            OpSpec::Extract {
                a,
                low: j,
                width: 1,
            },
            &sp,
        )?;
        self.made(cx, b);
        Ok(b)
    }

    /// Builds a 1-bit-element array for bit lane `b` of `a` (elements of width `ew`) and joins
    /// the index bits of `i`, returning `None` if any bit is missing.
    fn lane_array_and_index(
        &mut self,
        cx: &mut Cx<'_>,
        a: ValueId,
        i: ValueId,
        ew: u32,
        b: u32,
        sp: &Span3,
    ) -> Result<Option<(ValueId, ValueId)>, Diagnostic> {
        let n = cx.ir.value_width(a) / ew;
        let at = |me: &BitOps, v: ValueId, bit: u32| me.memo.get(&(v.raw(), bit)).copied();
        let elems: Option<Vec<ValueId>> = (0..n).map(|m| at(self, a, m * ew + b)).collect();
        let Some(elems) = elems else {
            return Ok(None);
        };
        let Some(idx_v) = self.joined_index(cx, i, sp)? else {
            return Ok(None);
        };
        let arr = make(cx, OpSpec::ArrayCreate { args: &elems }, sp)?;
        self.made(cx, arr);
        Ok(Some((arr, idx_v)))
    }

    /// The bits of the index `i` joined again (once per index), or `None` if any bit is
    /// missing.
    fn joined_index(
        &mut self,
        cx: &mut Cx<'_>,
        i: ValueId,
        sp: &Span3,
    ) -> Result<Option<ValueId>, Diagnostic> {
        if let Some(&c) = self.indices.get(&i.raw()) {
            return Ok(Some(c));
        }
        let idx: Option<Vec<ValueId>> = (0..cx.ir.value_width(i))
            .rev()
            .map(|bit| self.memo.get(&(i.raw(), bit)).copied())
            .collect();
        let Some(idx) = idx else {
            return Ok(None);
        };
        let idx_v = if let [one] = idx.as_slice() {
            *one
        } else {
            let c = make(
                cx,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &idx,
                },
                sp,
            )?;
            self.made(cx, c);
            c
        };
        self.indices.insert(i.raw(), idx_v);
        Ok(Some(idx_v))
    }

    /// Whether the index `i` is `k`, as a one-bit value made once per `(i, k)`, or `None` if a
    /// bit of `i` is missing. `i` holds `k` ([`holds`]).
    fn index_is(
        &mut self,
        cx: &mut Cx<'_>,
        i: ValueId,
        k: u32,
        sp: &Span3,
    ) -> Result<Option<ValueId>, Diagnostic> {
        let iw = cx.ir.value_width(i);
        if let Some(&e) = self.index_eq.get(&(i.raw(), k)) {
            return Ok(Some(e));
        }
        let Some(idx) = self.joined_index(cx, i, sp)? else {
            return Ok(None);
        };
        let bits = Bits::from_u64(iw, u64::from(k))?;
        let kv = make(cx, OpSpec::Const(&bits), sp)?;
        self.made(cx, kv);
        let eq = make(
            cx,
            OpSpec::Icmp {
                pred: sc_word::Pred::Eq,
                a: idx,
                b: kv,
            },
            sp,
        )?;
        self.made(cx, eq);
        self.index_eq.insert((i.raw(), k), eq);
        Ok(Some(eq))
    }

    /// The one-bit value of bit `j` of `v`, or `None` when the bits depend on themselves.
    #[allow(clippy::too_many_lines, reason = "one arm per kind of op")]
    fn bit(
        &mut self,
        cx: &mut Cx<'_>,
        in_set: &BTreeSet<u32>,
        opaque_set: &BTreeSet<u32>,
        v0: ValueId,
        j0: u32,
    ) -> Result<Option<ValueId>, Diagnostic> {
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
                    if opaque_set.contains(&op.raw()) {
                        // Every bit of every operand is needed once; the op stays.
                        if self.done_ops.contains(&op.raw()) {
                            steps.push(Step::View(v, j));
                        } else if self.open_ops.contains(&op.raw()) {
                            return Ok(None);
                        } else {
                            self.open_ops.insert(op.raw());
                            steps.push(Step::View(v, j));
                            steps.push(Step::ExitOp(op));
                            for a in cx.ir.op_args(op) {
                                // An operand from outside the set stays as it is.
                                let from = cx.ir.value_op(a).raw();
                                if !in_set.contains(&from) && !opaque_set.contains(&from) {
                                    continue;
                                }
                                for b in 0..cx.ir.value_width(a) {
                                    steps.push(Step::Enter(a, b));
                                }
                            }
                        }
                        continue;
                    }
                    if !in_set.contains(&op.raw()) {
                        // A value that is not in the set is a boundary: its bit is an extract.
                        let b = self.extract_bit(cx, v, j)?;
                        self.memo.insert(key, b);
                        continue;
                    }
                    self.open.insert(key);
                    steps.push(Step::Exit(v, j));
                    let args = cx.ir.op_args(op);
                    let wa = |cx: &Cx<'_>, i: usize| cx.ir.value_width(args[i]);
                    match cx.ir.op_kind(op) {
                        OpKind::Extract => {
                            steps.push(Step::Enter(args[0], cx.ir.op_attr(op)[0] + j));
                        }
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
                            // The data bits first: a bit that is the same in both is that
                            // bit for either select, and then the select is not read.
                            steps.push(Step::MuxSelect(v, j));
                            steps.push(Step::Enter(args[1], j));
                            steps.push(Step::Enter(args[2], j));
                        }
                        OpKind::OnehotMux => {
                            // Bit `j` reads bit `j` of every data value and every bit of the
                            // select, which is one value.
                            for k in 0..wa(cx, 0) {
                                steps.push(Step::Enter(args[0], k));
                            }
                            for a in &args[1..] {
                                steps.push(Step::Enter(*a, j));
                            }
                        }
                        OpKind::Shl | OpKind::ShrU | OpKind::ShrS => {
                            let w = wa(cx, 0);
                            if let Some(src) =
                                shifted(cx.ir.op_kind(op), shift_amount(cx.ir, op), w, j)
                            {
                                steps.push(Step::Enter(args[0], src));
                            }
                        }
                        OpKind::Bitcast => steps.push(Step::Enter(args[0], j)),
                        OpKind::ArrayCreate => {
                            let ew = wa(cx, 0);
                            steps.push(Step::Enter(args[(j / ew) as usize], j % ew));
                        }
                        OpKind::Shiftx => {
                            if let Some(src) = shiftx_src(cx.ir, op, wa(cx, 0), j) {
                                steps.push(Step::Enter(args[0], src));
                            }
                        }
                        OpKind::ArrayGet => {
                            // Bit `j` of every element, and every bit of the index.
                            let ew = cx.ir.value_width(v);
                            push_lane_steps(cx.ir, &mut steps, args[0], args[1], ew, j);
                        }
                        OpKind::ArrayInject => {
                            let ew = wa(cx, 2);
                            let b = j % ew;
                            if unchanged_lane(cx.ir, &mut self.roots, args[0], args[1], args[2], b)
                            {
                                steps.push(Step::Enter(args[0], j));
                            } else {
                                // Bit `j` of element `j / ew` reads that bit of `a`, bit `b`
                                // of the new element and every bit of the index.
                                steps.push(Step::Enter(args[0], j));
                                steps.push(Step::Enter(args[2], b));
                                for bit in 0..cx.ir.value_width(args[1]) {
                                    steps.push(Step::Enter(args[1], bit));
                                }
                            }
                        }
                        _ => steps.extend(args.iter().map(|a| Step::Enter(*a, j))),
                    }
                }
                Step::ExitOp(op) => {
                    self.open_ops.remove(&op.raw());
                    self.done_ops.insert(op.raw());
                }
                Step::MuxSelect(v, j) => {
                    let args = cx.ir.op_args(cx.ir.value_op(v));
                    let bit = |me: &BitOps, a: ValueId| me.memo.get(&(a.raw(), j)).copied();
                    let (t, f) = (bit(self, args[1]), bit(self, args[2]));
                    // The roots are asked for only here, where a select may be left out.
                    let same_bit = t.is_some()
                        && f.is_some()
                        && (t == f
                            || root_bit(cx.ir, &mut self.roots, args[1], j)
                                == root_bit(cx.ir, &mut self.roots, args[2], j));
                    if same_bit {
                        self.same.insert((v.raw(), j));
                    } else {
                        steps.push(Step::Enter(args[0], 0));
                    }
                }
                Step::View(v, j) => {
                    let key = (v.raw(), j);
                    if self.memo.contains_key(&key) {
                        continue;
                    }
                    let b = self.extract_bit(cx, v, j)?;
                    self.memo.insert(key, b);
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
                        OpKind::Extract => at(self, args[0], cx.ir.op_attr(op)[0] + j),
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
                        OpKind::Zext | OpKind::Bitcast => at(self, args[0], j),
                        OpKind::ArrayCreate => {
                            let ew = cx.ir.value_width(args[0]);
                            at(self, args[(j / ew) as usize], j % ew)
                        }
                        OpKind::Shiftx => {
                            if let Some(src) = shiftx_src(cx.ir, op, cx.ir.value_width(args[0]), j)
                            {
                                at(self, args[0], src)
                            } else {
                                let u = make(cx, OpSpec::Undef { width: 1 }, &sp)?;
                                self.made(cx, u);
                                Some(u)
                            }
                        }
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
                        OpKind::ArrayGet => {
                            let ew = cx.ir.value_width(v);
                            if let Some((arr, i)) =
                                self.lane_array_and_index(cx, args[0], args[1], ew, j, &sp)?
                            {
                                let g = make(cx, OpSpec::ArrayGet { a: arr, i }, &sp)?;
                                self.made(cx, g);
                                Some(g)
                            } else {
                                None
                            }
                        }
                        OpKind::ArrayInject => {
                            let ew = cx.ir.value_width(args[2]);
                            let k = j / ew;
                            let b = j % ew;
                            if unchanged_lane(cx.ir, &mut self.roots, args[0], args[1], args[2], b)
                            {
                                at(self, args[0], j)
                            } else {
                                // `index == k ? e[b] : a[j]`: element `k` is `e` when the
                                // index is `k`, and keeps `a` for every other index.
                                match (at(self, args[0], j), at(self, args[2], b)) {
                                    (Some(f), _) if !holds(cx.ir.value_width(args[1]), k) => {
                                        Some(f)
                                    }
                                    (Some(f), Some(t)) => {
                                        match self.index_is(cx, args[1], k, &sp)? {
                                            Some(sel) => {
                                                let m = make(cx, OpSpec::Mux { sel, t, f }, &sp)?;
                                                self.made(cx, m);
                                                Some(m)
                                            }
                                            None => None,
                                        }
                                    }
                                    _ => None,
                                }
                            }
                        }
                        OpKind::OnehotMux => {
                            let w0 = cx.ir.value_width(args[0]);
                            let sel_bits: Option<Vec<ValueId>> =
                                (0..w0).map(|k| at(self, args[0], k)).collect();
                            let data: Option<Vec<ValueId>> =
                                args[1..].iter().map(|a| at(self, *a, j)).collect();
                            match (sel_bits, data) {
                                (Some(mut sel_bits), Some(data)) => {
                                    // The first operand of a concat is its top bit.
                                    sel_bits.reverse();
                                    let sel = make(
                                        cx,
                                        OpSpec::Nary {
                                            kind: OpKind::Concat,
                                            args: &sel_bits,
                                        },
                                        &sp,
                                    )?;
                                    self.made(cx, sel);
                                    let m = make(cx, OpSpec::OnehotMux { sel, data: &data }, &sp)?;
                                    self.made(cx, m);
                                    if cx.ir.is_array_read(op) {
                                        let new_op = cx.ir.value_op(m);
                                        cx.ir.set_array_read(new_op)?;
                                    }
                                    Some(m)
                                }
                                _ => None,
                            }
                        }
                        OpKind::Mux => {
                            let (t, f) = (at(self, args[1], j), at(self, args[2], j));
                            let sel = at(self, args[0], 0);
                            match (sel, t, f) {
                                _ if self.same.contains(&key) => t,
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
        .filter(|o| bitwise(cx.ir, *o) || opaque(cx.ir, *o))
        .collect();
    // The ops are in ID order, so an op finds its index by its rank.
    let rank = ValueRank::counted(
        ops.iter().map(|o| o.raw()).collect(),
        &cx.ir.probes().sparse,
    );
    let index = |o: OpId| rank.rank(o.raw()).unwrap_or(u32::MAX);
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
    let mut roots: BTreeMap<(u32, u32), (u32, u32)> = BTreeMap::new();
    for set in sets {
        let all_ops: Vec<OpId> = set.iter().map(|i| ops[*i]).collect();
        let (set_ops, opaque_ops): (Vec<OpId>, Vec<OpId>) =
            all_ops.iter().partition(|o| bitwise(cx.ir, **o));
        if set_ops.is_empty() {
            continue;
        }
        let in_set: BTreeSet<u32> = set_ops.iter().map(|o| o.raw()).collect();
        let opaque_set: BTreeSet<u32> = opaque_ops.iter().map(|o| o.raw()).collect();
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
        if needed.is_empty() && !opaque_ops.is_empty() {
            continue;
        }
        if needed.is_empty() {
            // Nothing outside the set reads it: it is dead.
            cx.ir.kill_ops(&set_ops)?;
            continue;
        }
        // The bits of the ops that are rewritten, and the one-bit views of the results of the
        // ops that stay.
        let bits_of_set: u64 = all_ops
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
            open_ops: BTreeSet::new(),
            done_ops: BTreeSet::new(),
            same: BTreeSet::new(),
            roots: std::mem::take(&mut roots),
            flats: BTreeMap::new(),
            indices: BTreeMap::new(),
            index_eq: BTreeMap::new(),
        };
        let mut split = true;
        'values: for v in &needed {
            for j in 0..cx.ir.value_width(*v) {
                if bits.bit(cx, &in_set, &opaque_set, *v, j)?.is_none() {
                    split = false;
                    break 'values;
                }
            }
        }
        if !split {
            // The bits depend on themselves: the cycle is real and the verifier reports it. Keep
            // `roots`, since no live ops changed here.
            roots = std::mem::take(&mut bits.roots);
            cx.ir.kill_ops(&bits.created)?;
            continue;
        }
        // A split replaces and kills `set_ops`, so start `roots` fresh for later SCCs.
        roots.clear();
        let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
        for v in &needed {
            let ty = cx.ir.value_ty(*v);
            let w = cx.ir.value_width(*v);
            let sp = span_of(cx, cx.ir.value_op(*v));
            let parts: Vec<ValueId> = (0..w)
                .rev()
                .filter_map(|j| bits.memo.get(&(v.raw(), j)).copied())
                .collect();
            let flat = if let [one] = parts.as_slice() {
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
            let new = if ty.is_array() {
                make(cx, OpSpec::Bitcast { a: flat, to: ty }, &sp)?
            } else {
                flat
            };
            map.insert(*v, new);
        }
        cx.ir.replace_uses_map(&map)?;
        cx.ir.kill_ops(&set_ops)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use sc_word::{Bits, OpKind, OpSpec, ValueId};

    use super::root_bit;
    use crate::exchange::build::ExBuilder;
    use crate::exchange::model::VarKind;
    use crate::lower::{Cx, LowerOptions, lower};

    /// `assign x = s ? x : y;` (two bits) is a loop through the data operand of a mux. The walk
    /// for the signal of its bits must end, and a bit that depends on itself is its own signal:
    /// without the mark of a bit whose sources are being worked out the walk never ends (a
    /// thread that is given 30 seconds, so that it fails the test instead of hanging it).
    #[test]
    fn the_signal_walk_ends_on_a_bit_that_depends_on_itself() {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("root-bit".to_owned())
            .spawn(move || {
                let mut b = ExBuilder::new();
                let (t1, t2) = (b.bits(1, false, false), b.bits(2, false, false));
                let mut m = b.module("core");
                let s = m.input("s", t1);
                let y = m.input("y", t2);
                let o = m.output("o", t2);
                let x = m.var("x", VarKind::Wire, t2);
                let (rs, rx2, ry) = (m.refv(s), m.refv(x), m.refv(y));
                let c = m.cond(rs, rx2, ry);
                let lx = m.refv(x);
                m.assign(lx, c);
                let (lo, rx3) = (m.refv(o), m.refv(x));
                m.assign(lo, rx3);
                m.done();
                let l = lower(&b.finish(&[0]), &LowerOptions::defaults(), None).unwrap();
                let module = *l.ir.modules().last().unwrap();
                let mut found = 0;
                for op in l.ir.ops_of(module) {
                    if l.ir.op_kind(op) != OpKind::Mux {
                        continue;
                    }
                    let v = ValueId::new(l.ir.op_results(op).start);
                    for j in 0..l.ir.value_width(v) {
                        let mut cache = BTreeMap::new();
                        // A bit that depends on itself is its own signal.
                        assert_eq!(root_bit(&l.ir, &mut cache, v, j), (v.raw(), j));
                        found += 1;
                    }
                }
                let _ = tx.send(found);
            })
            .expect("the thread starts");
        match rx.recv_timeout(std::time::Duration::from_secs(30)) {
            Ok(found) => assert_eq!(found, 2),
            Err(e) => panic!("the signal walk did not end: {e}"),
        }
    }

    #[test]
    fn split_cycles_handles_one_bit_array_opaque_op_and_needed_array() {
        use sc_db::Design;
        use sc_word::{VerifyOptions, WordIr, verify};

        use crate::fold::Fold;
        use crate::lower::{Cx, Layouts, LowerOptions};

        let mut b = ExBuilder::new();
        b.module("m").done();
        let ex = b.finish(&[0]);
        let layouts = Layouts::new(&ex);
        let opts = LowerOptions::defaults();
        let mut fold = Fold::default();
        let mut diags = Vec::new();
        let mut ir = WordIr::new();
        let m = ir.add_module("m").unwrap();
        let add = |ir: &mut WordIr, spec: OpSpec<'_>| -> ValueId {
            let op = ir.add_op(m, spec, None, None).unwrap();
            ValueId::new(ir.op_results(op).start)
        };
        let [a, idx, d] =
            ["a", "idx", "d"].map(|name| add(&mut ir, OpSpec::Input { name, width: 1 }));
        let ph = add(&mut ir, OpSpec::Undef { width: 2 });
        let low = add(
            &mut ir,
            OpSpec::Extract {
                a: ph,
                low: 0,
                width: 1,
            },
        );
        let arr_ty = sc_word::Ty::array(1, 1).unwrap();
        let arr = add(&mut ir, OpSpec::Bitcast { a: low, to: arr_ty });
        let inj = add(
            &mut ir,
            OpSpec::ArrayInject {
                a: arr,
                i: idx,
                v: d,
            },
        );
        let inj_int = add(
            &mut ir,
            OpSpec::Bitcast {
                a: inj,
                to: sc_word::Ty::Int(1),
            },
        );
        let whole = add(
            &mut ir,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &[inj_int, a],
            },
        );
        ir.add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: whole,
            },
            None,
            None,
        )
        .unwrap();
        let ph_op = ir.value_op(ph);
        ir.replace_uses(ph, whole).unwrap();
        ir.kill_ops(&[ph_op]).unwrap();

        let mut cx = Cx {
            ex: &ex,
            md: &ex.modules[0],
            ir: &mut ir,
            m,
            fold: &mut fold,
            diags: &mut diags,
            opts: &opts,
            layouts: &layouts,
            known: BTreeMap::new(),
            known_expr: BTreeMap::new(),
            roots: BTreeMap::new(),
            kept: BTreeSet::new(),
            x_reads: 0,
            array_casts: Vec::new(),
        };
        super::split_cycles(&mut cx).unwrap();
        let report = verify(
            &ir,
            &Design::new().dp_regions,
            &VerifyOptions::structural(0),
        );
        assert!(report.diags.is_empty(), "{:#?}", report.diags);
    }

    fn build_const_shiftx_cycle(real_loop: bool) -> (sc_word::WordIr, sc_word::WModuleId) {
        let mut ir = sc_word::WordIr::new();
        let m = ir.add_module("top").unwrap();
        let emit = |ir: &mut sc_word::WordIr, spec: OpSpec<'_>| -> ValueId {
            let op = ir.add_op(m, spec, None, None).unwrap();
            ValueId::new(ir.op_results(op).start)
        };
        let din = emit(
            &mut ir,
            OpSpec::Input {
                name: "din",
                width: 1,
            },
        );
        let x0 = emit(
            &mut ir,
            OpSpec::Input {
                name: "x0",
                width: 1,
            },
        );
        let x1 = emit(
            &mut ir,
            OpSpec::Input {
                name: "x1",
                width: 1,
            },
        );
        let c1_bits = Bits::from_u64(4, 1).unwrap();
        let c1 = emit(&mut ir, OpSpec::Const(&c1_bits));
        let dummy2 = emit(&mut ir, OpSpec::Undef { width: 2 });
        let y0_op = ir
            .add_op(
                m,
                OpSpec::Extract {
                    a: dummy2,
                    low: 0,
                    width: 1,
                },
                None,
                None,
            )
            .unwrap();
        let y0v = ValueId::new(ir.op_results(y0_op).start);
        let e0 = emit(
            &mut ir,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &[if real_loop { y0v } else { x1 }, din],
            },
        );
        let e1 = emit(
            &mut ir,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &[y0v, x0],
            },
        );
        let arr = emit(&mut ir, OpSpec::ArrayCreate { args: &[e0, e1] });
        let flat = emit(
            &mut ir,
            OpSpec::Bitcast {
                a: arr,
                to: sc_word::Ty::Int(4),
            },
        );
        let shv = emit(
            &mut ir,
            OpSpec::Shiftx {
                a: flat,
                start: c1,
                width: 2,
            },
        );
        ir.set_arg(y0_op, 0, shv).unwrap();
        ir.add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: shv,
            },
            None,
            None,
        )
        .unwrap();
        (ir, m)
    }

    fn run_split_cycles(mut ir: sc_word::WordIr, m: sc_word::WModuleId) -> sc_word::WordIr {
        let mut b = ExBuilder::new();
        let mb = b.module("top");
        mb.done();
        let ex = b.finish(&[0]);
        let layouts = super::super::name::Layouts::new(&ex);
        let mut fold = crate::fold::Fold::default();
        let mut diags = Vec::new();
        let opts = LowerOptions::defaults();
        let mut cx = Cx {
            ex: &ex,
            md: &ex.modules[0],
            ir: &mut ir,
            m,
            fold: &mut fold,
            diags: &mut diags,
            opts: &opts,
            layouts: &layouts,
            known: BTreeMap::new(),
            known_expr: BTreeMap::new(),
            roots: BTreeMap::new(),
            kept: BTreeSet::new(),
            x_reads: 0,
            array_casts: Vec::new(),
        };
        super::split_cycles(&mut cx).unwrap();
        assert!(diags.is_empty(), "{diags:?}");
        ir
    }

    #[test]
    fn split_cycles_splits_array_create_and_const_shiftx_width_cycle() {
        let verify_ir = |ir: &sc_word::WordIr| {
            sc_word::verify(
                ir,
                &sc_db::Design::new().dp_regions,
                &sc_word::VerifyOptions::structural(0),
            )
            .diags
        };

        // Before split_cycles, the word cycle gives WRD0104.
        let (before, _) = build_const_shiftx_cycle(false);
        let before_diags = verify_ir(&before);
        assert_eq!(before_diags.len(), 1, "{before_diags:#?}");
        assert_eq!(before_diags[0].code().as_str(), "WRD0104");
        assert!(
            before_diags[0]
                .message
                .starts_with("combinational cycle in top: "),
            "{before_diags:#?}"
        );

        // After split_cycles, the acyclic case splits cleanly and evaluates `{x0, x1}`.
        let (raw, m) = build_const_shiftx_cycle(false);
        let after = run_split_cycles(raw, m);
        let after_diags = verify_ir(&after);
        assert!(after_diags.is_empty(), "{after_diags:#?}");
        let eval_built = super::super::eval::Built {
            ir: after,
            m,
            reads: Vec::new(),
            diags: Vec::new(),
        };
        for (din, x0, x1) in [(0, 0, 0), (1, 0, 1), (0, 1, 0), (1, 1, 1)] {
            let out = super::super::eval::eval(
                &eval_built,
                &[("din", din), ("x0", x0), ("x1", x1)],
                super::super::eval::Dc::Zero,
            );
            assert_eq!(out["y"], (x0 << 1) | x1);
        }

        // The real bit loop (`y0` in bit 1 = `flat[1]`, read by bit 0 of `shiftx(..., 1)`) stays WRD0104.
        let (cyc_raw, cm) = build_const_shiftx_cycle(true);
        let cyclic = run_split_cycles(cyc_raw, cm);
        let cyc_diags = verify_ir(&cyclic);
        assert_eq!(cyc_diags.len(), 1, "{cyc_diags:#?}");
        assert_eq!(cyc_diags[0].code().as_str(), "WRD0104");
        assert!(
            cyc_diags[0]
                .message
                .starts_with("combinational cycle in top: "),
            "{cyc_diags:#?}"
        );
    }

    /// What bit 1 of the injected element is in [`build_unchanged_lane_cycle`].
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Lane {
        /// Bit 1 of `array_get(arr, s)`: the lane is unchanged.
        Same,
        /// Its inverse.
        Inverted,
        /// Bit 1 of `array_get(arr, sel)`: another index.
        OtherIndex,
        /// Bit 1 of `array_get(arr2, s)`, `arr2` another array whose elements are both `e0`.
        OtherArray,
        /// Bit 0 of `array_get(arr, s)`: another lane.
        Crossed,
    }

    fn build_unchanged_lane_cycle(lane: Lane) -> (sc_word::WordIr, sc_word::WModuleId) {
        let mut ir = sc_word::WordIr::new();
        let m = ir.add_module("top").unwrap();
        let emit = |ir: &mut sc_word::WordIr, spec: OpSpec<'_>| -> ValueId {
            let op = ir.add_op(m, spec, None, None).unwrap();
            ValueId::new(ir.op_results(op).start)
        };
        let cat = |ir: &mut sc_word::WordIr, a, b| {
            emit(
                ir,
                OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &[a, b],
                },
            )
        };
        let [s, sel, x0, x1, in0] = ["s", "sel", "x0", "x1", "in0"]
            .map(|name| emit(&mut ir, OpSpec::Input { name, width: 1 }));
        let z_bits = Bits::from_u64(1, 0).unwrap();
        let z = emit(&mut ir, OpSpec::Const(&z_bits));
        let dummy4 = emit(&mut ir, OpSpec::Undef { width: 4 });
        let y11_op = ir
            .add_op(
                m,
                OpSpec::Extract {
                    a: dummy4,
                    low: 3,
                    width: 1,
                },
                None,
                None,
            )
            .unwrap();
        let y11 = ValueId::new(ir.op_results(y11_op).start);
        // elem 0 = {y11, in0}, elem 1 = {x1, 0}: only elem 0's lane 1 reads output elem 1's lane 1.
        let e0 = cat(&mut ir, y11, in0);
        let e1 = cat(&mut ir, x1, z);
        let arr = emit(&mut ir, OpSpec::ArrayCreate { args: &[e0, e1] });
        let from = if lane == Lane::OtherArray {
            emit(&mut ir, OpSpec::ArrayCreate { args: &[e0, e0] })
        } else {
            arr
        };
        let at = if lane == Lane::OtherIndex { sel } else { s };
        let got = emit(&mut ir, OpSpec::ArrayGet { a: from, i: at });
        let g_hi = emit(
            &mut ir,
            OpSpec::Extract {
                a: got,
                low: u32::from(lane != Lane::Crossed),
                width: 1,
            },
        );
        // Pass g_hi through a same-signal Mux (and Not when testing the broken case).
        let lane1 = emit(
            &mut ir,
            OpSpec::Mux {
                sel,
                t: g_hi,
                f: g_hi,
            },
        );
        let lane1 = if lane == Lane::Inverted {
            emit(
                &mut ir,
                OpSpec::Nary {
                    kind: OpKind::Not,
                    args: &[lane1],
                },
            )
        } else {
            lane1
        };
        let new_elem = cat(&mut ir, lane1, x0);
        let put = emit(
            &mut ir,
            OpSpec::ArrayInject {
                a: arr,
                i: s,
                v: new_elem,
            },
        );
        let flat = emit(
            &mut ir,
            OpSpec::Bitcast {
                a: put,
                to: sc_word::Ty::Int(4),
            },
        );
        ir.set_arg(y11_op, 0, flat).unwrap();
        ir.add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: flat,
            },
            None,
            None,
        )
        .unwrap();
        (ir, m)
    }

    #[test]
    fn split_cycles_unchanged_lane_keeps_unwritten_field_acyclic() {
        let verify_ir = |ir: &sc_word::WordIr| {
            sc_word::verify(
                ir,
                &sc_db::Design::new().dp_regions,
                &sc_word::VerifyOptions::structural(0),
            )
            .diags
        };

        // Before split_cycles, the word cycle gives WRD0104.
        let (before, _) = build_unchanged_lane_cycle(Lane::Same);
        let before_diags = verify_ir(&before);
        assert_eq!(before_diags.len(), 1, "{before_diags:#?}");
        assert_eq!(before_diags[0].code().as_str(), "WRD0104");
        assert!(
            before_diags[0]
                .message
                .starts_with("combinational cycle in top: "),
            "{before_diags:#?}"
        );

        // With unchanged lane 1 preserved via `unchanged_lane`, elem 1 lane 1 stays independent of
        // elem 0 lane 1 (= out[1][1]), so split_cycles resolves the cycle and computes exact values.
        let (raw, m) = build_unchanged_lane_cycle(Lane::Same);
        let after = run_split_cycles(raw, m);
        let after_diags = verify_ir(&after);
        assert!(after_diags.is_empty(), "{after_diags:#?}");
        let eval_built = super::super::eval::Built {
            ir: after,
            m,
            reads: Vec::new(),
            diags: Vec::new(),
        };
        for s in 0..=1u128 {
            for sel in 0..=1u128 {
                for x0 in 0..=1u128 {
                    for x1 in 0..=1u128 {
                        for in0 in 0..=1u128 {
                            let e0_lo = if s == 0 { x0 } else { in0 };
                            let e1_lo = if s == 1 { x0 } else { 0 };
                            // Both elements keep their original lane 1 (elem 1 -> x1, elem 0 -> y11 = x1).
                            let want = (x1 << 3) | (e1_lo << 2) | (x1 << 1) | e0_lo;
                            let out = super::super::eval::eval(
                                &eval_built,
                                &[("s", s), ("sel", sel), ("x0", x0), ("x1", x1), ("in0", in0)],
                                super::super::eval::Dc::Zero,
                            );
                            assert_eq!(out["y"], want);
                        }
                    }
                }
            }
        }

        // If lane 1 is modified (`!g_hi`), read at another index, or read from another array,
        // `unchanged_lane` is false, lane 1 reads all elements, and the self-dependency on y[3]
        // (real for the index `sel` and the array of `e0` twice) remains WRD0104.
        for lane in [Lane::Inverted, Lane::OtherIndex, Lane::OtherArray] {
            let (cyc_raw, cm) = build_unchanged_lane_cycle(lane);
            let cyclic = run_split_cycles(cyc_raw, cm);
            let cyc_diags = verify_ir(&cyclic);
            assert_eq!(cyc_diags.len(), 1, "{cyc_diags:#?}");
            assert_eq!(cyc_diags[0].code().as_str(), "WRD0104");
            assert!(
                cyc_diags[0]
                    .message
                    .starts_with("combinational cycle in top: "),
                "{cyc_diags:#?}"
            );
        }
    }

    /// Bit 1 of the injected element is bit 0 of `array_get(arr, s)`: the lane changes, so it
    /// reads lane 0 of every element, which has no loop, and the split gives the exact value.
    #[test]
    fn split_cycles_crossed_lane_is_not_unchanged() {
        let (raw, m) = build_unchanged_lane_cycle(Lane::Crossed);
        let after = run_split_cycles(raw, m);
        let diags = sc_word::verify(
            &after,
            &sc_db::Design::new().dp_regions,
            &sc_word::VerifyOptions::structural(0),
        )
        .diags;
        assert!(diags.is_empty(), "{diags:#?}");
        let built = super::super::eval::Built {
            ir: after,
            m,
            reads: Vec::new(),
            diags: Vec::new(),
        };
        for s in 0..=1u128 {
            for x0 in 0..=1u128 {
                for x1 in 0..=1u128 {
                    for in0 in 0..=1u128 {
                        // elem 0 = {y11, in0}, elem 1 = {x1, 0}, new element = {arr[s][0], x0}.
                        let want = if s == 0 {
                            (x1 << 3) | (in0 << 1) | x0
                        } else {
                            (x0 << 2) | in0
                        };
                        let out = super::super::eval::eval(
                            &built,
                            &[("s", s), ("sel", 0), ("x0", x0), ("x1", x1), ("in0", in0)],
                            super::super::eval::Dc::Zero,
                        );
                        assert_eq!(out["y"], want, "s={s} x0={x0} x1={x1} in0={in0}");
                    }
                }
            }
        }
    }

    /// `y = array_inject(array_create(x0, .., x(n-2), y[0]), i, v)` with one-bit elements and an
    /// `iw`-bit index: the last element reads bit 0 of the result, a cycle by width only.
    fn build_inject_index_cycle(n: u32, iw: u32) -> (sc_word::WordIr, sc_word::WModuleId) {
        let mut ir = sc_word::WordIr::new();
        let m = ir.add_module("top").unwrap();
        let emit = |ir: &mut sc_word::WordIr, spec: OpSpec<'_>| -> ValueId {
            let op = ir.add_op(m, spec, None, None).unwrap();
            ValueId::new(ir.op_results(op).start)
        };
        let mut elems: Vec<ValueId> = (0..n - 1)
            .map(|k| {
                emit(
                    &mut ir,
                    OpSpec::Input {
                        name: &format!("x{k}"),
                        width: 1,
                    },
                )
            })
            .collect();
        let i = emit(
            &mut ir,
            OpSpec::Input {
                name: "i",
                width: iw,
            },
        );
        let v = emit(
            &mut ir,
            OpSpec::Input {
                name: "v",
                width: 1,
            },
        );
        let dummy = emit(&mut ir, OpSpec::Undef { width: n });
        let fb_op = ir
            .add_op(
                m,
                OpSpec::Extract {
                    a: dummy,
                    low: 0,
                    width: 1,
                },
                None,
                None,
            )
            .unwrap();
        elems.push(ValueId::new(ir.op_results(fb_op).start));
        let arr = emit(&mut ir, OpSpec::ArrayCreate { args: &elems });
        let put = emit(&mut ir, OpSpec::ArrayInject { a: arr, i, v });
        let flat = emit(
            &mut ir,
            OpSpec::Bitcast {
                a: put,
                to: sc_word::Ty::Int(n),
            },
        );
        ir.set_arg(fb_op, 0, flat).unwrap();
        ir.add_op(
            m,
            OpSpec::Output {
                name: "y",
                value: flat,
            },
            None,
            None,
        )
        .unwrap();
        (ir, m)
    }

    /// The split of `array_inject` keeps every element that the index cannot name (too narrow
    /// to hold it, or a value past the end) and writes the named one, on every input.
    #[test]
    fn split_inject_keeps_elements_the_index_does_not_name() {
        for (n, iw) in [(4u32, 1u32), (3, 2)] {
            let (raw, m) = build_inject_index_cycle(n, iw);
            let after = run_split_cycles(raw, m);
            let diags = sc_word::verify(
                &after,
                &sc_db::Design::new().dp_regions,
                &sc_word::VerifyOptions::structural(0),
            )
            .diags;
            assert!(diags.is_empty(), "n={n} iw={iw}: {diags:#?}");
            let built = super::super::eval::Built {
                ir: after,
                m,
                reads: Vec::new(),
                diags: Vec::new(),
            };
            let names: Vec<String> = (0..n - 1).map(|k| format!("x{k}")).collect();
            for xs in 0..1u128 << (n - 1) {
                for i in 0..1u128 << iw {
                    for v in 0..=1u128 {
                        let mut ins: Vec<(&str, u128)> = names
                            .iter()
                            .enumerate()
                            .map(|(k, s)| (s.as_str(), (xs >> k) & 1))
                            .collect();
                        ins.push(("i", i));
                        ins.push(("v", v));
                        // Element k is v where i == k, else its old value; the last element
                        // is bit 0 of the result.
                        let at = |k: u32, old: u128| if i == u128::from(k) { v } else { old };
                        let y0 = at(0, xs & 1);
                        let mut want = y0;
                        for k in 1..n {
                            let old = if k == n - 1 { y0 } else { (xs >> k) & 1 };
                            want |= at(k, old) << k;
                        }
                        let out =
                            super::super::eval::eval(&built, &ins, super::super::eval::Dc::Zero);
                        assert_eq!(out["y"], want, "n={n} iw={iw} xs={xs} i={i} v={v}");
                    }
                }
            }
        }
    }
}
