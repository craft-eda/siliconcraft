//! Hold arms inside a `onehot_mux`.
//!
//! The merge of the paths of a `case` is one `onehot_mux` over the hits, and a path that keeps
//! the register is an entry that is the register output `q`. The control pass sees a hold only as
//! a `mux` with `q` as an arm, so such an entry hides it. [`normalise_module`] splits the entry
//! off: for a `onehot_mux` of the data of a register (reached through the holds and constant
//! branches as `ff_extract` peels them) whose select is proved exclusive by its decode
//! (`sc_word::select_decode_under`) and whose entry `k` is `q`,
//!
//! ```text
//! onehot_mux(sel, d0, .., q, .., dn)  =  mux(sel[k], q, onehot_mux(sel without bit k, d without k))
//! ```
//!
//! With the bit `k` set the select is not set elsewhere (exclusive), so both sides are `q`; with
//! it clear the select of the rest is the select of the original, and both are `undef` together
//! where it has no bit or the value of the one set bit. With one entry left the value is that
//! entry, which is exact only where the select is also total (some bit always set). The
//! controls then take `mux(sel[k], q, rest)` as a hold. When several entries are `q`, all of them
//! go at once and `sel[k]` is the flat `or` of their select bits (the select is exclusive, so
//! the register holds when any is set). One split for each entry would join each removed bit
//! into the residual select, and the bit of the next entry would be that nested chain: the
//! enable would read a chain as deep as the number of entries. The rewrite is checked by the runner of
//! the pass against the input, like the rest of the pass.
//!
//! Totality under the path. The data of the register only matters where the register takes it:
//! the enable of the register is set, and each multiplexer of the peeled chain (an earlier
//! split `mux(sel[j], q, rest)` or a hold) picks the arm on the path to the `onehot_mux`. Those
//! conditions hold wherever the value of the `onehot_mux` is read, so the select needs to be
//! total only there (`sc_word::select_decode_under` with the conditions as assumptions). The
//! argument for the entry that is left alone: at a point where the conditions hold and a bit
//! of the select is set, the exclusive select has one bit, so `mux(sel[k], q, e)` is `q` when
//! that bit is `k` and `e` when it is the other; at a point where the conditions do not hold
//! the value of the `onehot_mux` is not read, because the multiplexers above it or the enable
//! take another arm, so both sides of the register agree there. The two forms of the next state
//! of the register are equal at every point, with no refinement of `undef`: a select that is
//! not total even under the conditions stays, and `undef` stays for the pass `refine_undef`.
//! Each condition that is no decode of constants is dropped, which keeps the answer sound.
//!
//! Shared multiplexers. The split of the last two entries is exact only under the conditions of
//! the path, so a multiplexer of the path that another op reads would show that reader a value
//! where it had `undef`. When any multiplexer from the register down to the entry has another
//! reader, the split builds a private copy of the path for the register and leaves the shared
//! ops as they are. A split that leaves two or more entries is an equality everywhere (the
//! residual select keeps its decode: the dropped bit is joined to another positive bit of it, so
//! it stays total whenever the select was), and edits the parent in place.
//!
//! Conditional hold entries. A register file written from a `case` is one array register, and
//! after `sroa` each row reads the one wide `onehot_mux` of the paths through an `extract`; the
//! entry of path `k` is a `concat` of the rows, and the part of the row is `mux(c, x, q)`: the
//! path writes the row when `c` and keeps it otherwise. The walk goes through the `extract` and
//! reads the part of the row of each entry (a part of a `concat` that the window of the `extract`
//! covers exactly). An entry that is `mux(c, x, q)` (or with the arms swapped) holds when its
//! select bit is set and `c` takes the arm `q`; with an exclusive select that makes it the same
//! split as an entry that is `q`: the hold bit gets `and(sel[k], hold condition)`, and the entry
//! stays in the rest with the value `x`, which is the value of the entry wherever the bit is
//! clear and `sel[k]` is set. The same argument as above gives the equality, `undef` included.
//! The bit of the row is then the flat `or` of its paths, so each row has the enable of its write.
//!
//! Two arms of a `mux`. After `canonicalize` has joined the equal entries, the two paths of a
//! `case` are `mux(c, a, b)`, not a `onehot_mux`. When no arm is `q` but an arm (or its part in
//! the window) holds, the `mux` is the same split with the select `(c, !c)`, which is exclusive
//! and total: the hold bit is the `or` of `c` (or `!c`) and the condition of each arm that holds,
//! and the rest is `mux(c, x_a, x_b)`. It is an equality everywhere, so a shared multiplexer needs
//! no copy.
//!
//! The run-time check (`verify_splits` of `split_check.rs`) compares the module before and after
//! exactly, two-valued under one completion of every free value: the outputs, the operands of
//! the other sinks and the next state of each register, on the same patterns.
//!
//! Cost. The walk of at most [`MAX_DEPTH`] multiplexers and the decode (linear in the trees of
//! the select bits) of each register are one task each (`sc_kernel::try_map`, read-only). The
//! edits are applied in register order in rounds: a register whose walk a shared op made stale
//! is walked again in the next round, and a round applies at least the first edit, so the rounds
//! are at most the `onehot_mux` ops on the data of one register plus one. The reader counts of a module are one sorted
//! list of its operands, made only when a split needs them; every edit is a few ops. The check
//! runs only on modules that were split: the patterns times twice the ops of the module, with
//! one task for each module.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_word::{OpId, OpKind, OpSpec, ValueId, WModuleId, WordIr, select_decode_under};

use super::{ControlFault, Step, step};

/// The most multiplexers of the data of one register that the walk goes through.
const MAX_DEPTH: usize = 256;

/// An entry of a `onehot_mux` that keeps the register.
struct Held {
    /// The index of the entry.
    k: usize,
    /// `None` when the entry is `q`; else the entry is `mux(c, ..)` with the arm `q` taken when
    /// `c` is this value.
    cond: Option<(ValueId, bool)>,
    /// The value of the entry where it does not hold (`cond` is set).
    other: Option<ValueId>,
}

/// A `onehot_mux` that holds `q` as the entries `held`, reached from the data of a register
/// through the multiplexers of `chain` and, when set, the `extract` of `window`.
struct Hold {
    /// The value the register reads as its data when the walk is made.
    top: ValueId,
    /// The multiplexers from the register down: each with the operand that leads on.
    chain: Vec<(OpId, u32)>,
    onehot: OpId,
    /// The `extract` between the last multiplexer and the `onehot_mux`: the op, its lowest bit
    /// and its width.
    window: Option<(OpId, u32, u32)>,
    /// Every entry of the `onehot_mux` that keeps the register, ascending.
    held: Vec<Held>,
}

impl Hold {
    /// The entries that are `q` itself: they leave the `onehot_mux`.
    fn pure(&self) -> impl Iterator<Item = usize> + '_ {
        self.held.iter().filter(|h| h.cond.is_none()).map(|h| h.k)
    }
}

/// The part of `v` at bits `low..low + width` when it is `v` itself or one part of a `concat`
/// that the window covers exactly.
fn part(ir: &WordIr, v: ValueId, low: u32, width: u32) -> Option<ValueId> {
    if low == 0 && ir.value_width(v) == width {
        return Some(v);
    }
    let op = ir.value_op(v);
    if ir.op_kind(op) != OpKind::Concat {
        return None;
    }
    let mut at = 0;
    for p in ir.op_args(op).iter().rev() {
        let w = ir.value_width(*p);
        if at == low && w == width {
            return Some(*p);
        }
        at += w;
    }
    None
}

/// The entries of `onehot` (operands after the select) that keep `q` in the window.
fn held_entries(
    ir: &WordIr,
    args: &[ValueId],
    q: ValueId,
    window: Option<(OpId, u32, u32)>,
    fault: ControlFault,
) -> Vec<Held> {
    let mut held = Vec::new();
    for (k, a) in args[1..].iter().enumerate() {
        let entry = match window {
            None => Some(*a),
            Some((_, low, width)) => part(ir, *a, low, width),
        };
        let Some(entry) = entry else { continue };
        if entry == q {
            held.push(Held {
                k,
                cond: None,
                other: None,
            });
            continue;
        }
        let op = ir.value_op(entry);
        if fault == ControlFault::OnehotNoCondEntry || ir.op_kind(op) != OpKind::Mux {
            continue;
        }
        let arms = ir.op_args(op);
        let (cond, on_true, on_false) = (arms[0], arms[1], arms[2]);
        if on_true == on_false {
            continue;
        }
        let (when, other) = if on_false == q {
            (false, on_true)
        } else if on_true == q {
            (true, on_false)
        } else {
            continue;
        };
        held.push(Held {
            k,
            cond: Some((cond, when != (fault == ControlFault::OnehotCondFlip))),
            other: Some(other),
        });
    }
    held
}

/// The first `onehot_mux` on the peeled data of register `op` that holds its output, if the
/// select proves exclusive (and total, under the conditions of the path, when the rest is one
/// entry).
fn find(ir: &WordIr, op: OpId, q: ValueId, fault: ControlFault) -> Option<Hold> {
    let top = ir.op_args(op)[1];
    let mut d = top;
    let mut chain = Vec::new();
    let mut window = None;
    // What holds wherever the value of the data is read: the enable of the register, and the
    // select of each multiplexer on the path with the value that takes the arm on the path.
    let mut path: Vec<(ValueId, bool)> = Vec::new();
    if ir.reg_shape(op).is_some_and(|s| s.enable) {
        path.push((ir.op_args(op)[2], true));
    }
    for _ in 0..MAX_DEPTH {
        let o = ir.value_op(d);
        match ir.op_kind(o) {
            OpKind::Extract
                if window.is_none()
                    && fault != ControlFault::OnehotNoWindow
                    && matches!(
                        ir.op_kind(ir.value_op(ir.op_args(o)[0])),
                        OpKind::OnehotMux | OpKind::Mux
                    ) =>
            {
                window = Some((o, ir.op_attr(o)[0], ir.value_width(d)));
                d = ir.op_args(o)[0];
            }
            OpKind::OnehotMux => {
                let args = ir.op_args(o);
                let mut held = held_entries(ir, &args, q, window, fault);
                if held.is_empty() {
                    return None;
                }
                let assumed: &[(ValueId, bool)] = if fault == ControlFault::OnehotNoAssumptions {
                    &[]
                } else {
                    &path
                };
                let decode = select_decode_under(ir, args[0], assumed);
                let proved = decode.exclusive || fault == ControlFault::OnehotUnproved;
                let total = decode.total || fault == ControlFault::OnehotTotal;
                // Every entry is `q`: the last stays as the one residual entry, which is exact
                // where the select is total.
                if held.len() == args.len() - 1 && held.iter().all(|h| h.cond.is_none()) {
                    held.pop();
                }
                let pure = held.iter().filter(|h| h.cond.is_none()).count();
                let rest = args.len() - 1 - pure;
                let ok = !held.is_empty() && proved && (rest > 1 || total);
                return ok.then_some(Hold {
                    top,
                    chain,
                    onehot: o,
                    window,
                    held,
                });
            }
            OpKind::Mux => {
                let args = ir.op_args(o);
                let Some(st) = step(ir, d, q) else {
                    // No arm is `q` (or only a part of the row is): two arms that may each hold
                    // are the two entries of a select `(c, !c)`, exclusive and total.
                    if window.is_none() && args[1] == args[2] {
                        return None;
                    }
                    let mut held = held_entries(ir, &args, q, window, fault);
                    if held.len() == 2 && held.iter().all(|h| h.cond.is_none()) {
                        held.pop();
                    }
                    return (!held.is_empty()).then_some(Hold {
                        top,
                        chain,
                        onehot: o,
                        window,
                        held,
                    });
                };
                let next = match st {
                    Step::Hold(sel, take, x) => {
                        path.push((sel, take != (fault == ControlFault::OnehotFlipHold)));
                        x
                    }
                    Step::Reset(sel, active, _, x) => {
                        path.push((sel, active == (fault == ControlFault::OnehotFlipReset)));
                        x
                    }
                };
                let at = if args[1] == next { 1 } else { 2 };
                chain.push((o, at));
                d = next;
            }
            _ => return None,
        }
    }
    None
}

/// The number of reads of each value of a module: the operands of its ops, sorted, and the
/// reads of the ops made since.
struct Reads {
    base: Vec<u32>,
    extra: BTreeMap<u32, u32>,
}

impl Reads {
    fn of(ir: &WordIr, m: WModuleId) -> Reads {
        let mut base: Vec<u32> = ir
            .ops_of(m)
            .into_iter()
            .flat_map(|o| ir.op_args(o).iter().map(|a| a.raw()).collect::<Vec<_>>())
            .collect();
        base.sort_unstable();
        Reads {
            base,
            extra: BTreeMap::new(),
        }
    }

    /// The reads of `v`; a read that an edit took away still counts, which only makes a copy
    /// more likely.
    fn count(&self, v: ValueId) -> usize {
        let r = v.raw();
        let lo = self.base.partition_point(|x| *x < r);
        let hi = self.base.partition_point(|x| *x <= r);
        hi - lo + self.extra.get(&r).map_or(0, |n| *n as usize)
    }

    fn note(&mut self, args: &[ValueId]) {
        for a in args {
            *self.extra.entry(a.raw()).or_insert(0) += 1;
        }
    }
}

/// Adds an op, counts its reads and returns its first result.
fn add(
    ir: &mut WordIr,
    reads: &mut Option<Reads>,
    m: WModuleId,
    spec: OpSpec<'_>,
    region: Option<sc_core::id::DpRegionId>,
) -> Result<ValueId, Diagnostic> {
    let op = ir.add_op(m, spec, region, None)?;
    if let Some(r) = reads {
        r.note(&ir.op_args(op));
    }
    Ok(ValueId::new(ir.op_results(op).start))
}

/// The module that the split builds ops in.
struct Cx<'a> {
    ir: &'a mut WordIr,
    reads: &'a mut Option<Reads>,
    m: WModuleId,
    region: Option<sc_core::id::DpRegionId>,
}

impl Cx<'_> {
    fn add(&mut self, spec: OpSpec<'_>) -> Result<ValueId, Diagnostic> {
        add(self.ir, self.reads, self.m, spec, self.region)
    }

    fn nary(&mut self, kind: OpKind, args: &[ValueId]) -> Result<ValueId, Diagnostic> {
        self.add(OpSpec::Nary { kind, args })
    }
}

/// Splits the `q` entries off the `onehot_mux` of `hold` and returns the value that takes the
/// place of the `onehot_mux`: `mux(bit, q, rest)`.
fn split(
    ir: &mut WordIr,
    reads: &mut Option<Reads>,
    m: WModuleId,
    hold: &Hold,
    q: ValueId,
    fault: ControlFault,
) -> Result<ValueId, Diagnostic> {
    let args = ir.op_args(hold.onehot);
    let n = args.len() - 1;
    let region = ir.op_dp_region(hold.onehot);
    let is_mux = ir.op_kind(hold.onehot) == OpKind::Mux;
    let mut cx = Cx {
        ir,
        reads,
        m,
        region,
    };
    // The select bits of the entries, as the operands of the `concat` of a `onehot_mux`
    // (entry `k` is operand `n - 1 - k`); a `mux` has the select `(!c, c)` for `(f, t)`.
    let parts = if is_mux {
        let not_c = if hold.held.iter().any(|h| h.k == 1) {
            cx.nary(OpKind::Not, &[args[0]])?
        } else {
            args[0]
        };
        vec![not_c, args[0]]
    } else {
        cx.ir.op_args(cx.ir.value_op(args[0]))
    };
    // The bit of entry `k` is operand `n - 1 - k` of the `concat`. A hold bit is the select bit
    // of an entry that is `q`, or the select bit and the condition that the entry takes `q`
    // (see the module doc); the bits are one flat `or`.
    let mut bits: Vec<ValueId> = Vec::new();
    let mut ats: Vec<usize> = Vec::new();
    for h in hold.held.iter().rev() {
        let at = n - 1 - h.k;
        match h.cond {
            None => {
                ats.push(at);
                bits.push(parts[at]);
            }
            Some((c, when)) => {
                let c = if when { c } else { cx.nary(OpKind::Not, &[c])? };
                bits.push(cx.nary(OpKind::And, &[parts[at], c])?);
            }
        }
    }
    if fault == ControlFault::OnehotDropHoldBit && bits.len() > 1 {
        bits.pop();
    }
    let bit = if let [one] = bits[..] {
        one
    } else {
        cx.nary(OpKind::Or, &bits)?
    };
    let mut rest_sel: Vec<ValueId> = parts
        .iter()
        .enumerate()
        .filter(|(i, _)| !ats.contains(i))
        .map(|(_, p)| *p)
        .collect();
    let mut rest_data: Vec<ValueId> = Vec::new();
    for (k, d) in args[1..].iter().enumerate() {
        if hold.held.iter().any(|h| h.k == k && h.cond.is_none()) {
            continue;
        }
        let d = if let Some(o) = hold.held.iter().find(|h| h.k == k).and_then(|h| h.other) {
            o
        } else if let Some((_, low, width)) = hold.window {
            match part(cx.ir, *d, low, width) {
                Some(p) => p,
                None => cx.add(OpSpec::Extract { a: *d, low, width })?,
            }
        } else {
            *d
        };
        rest_data.push(d);
    }
    let rest = if let [one] = rest_data[..] {
        one
    } else if is_mux {
        cx.add(OpSpec::Mux {
            sel: args[0],
            t: rest_data[0],
            f: rest_data[1],
        })?
    } else {
        rest_onehot(&mut cx, hold, bit, &mut rest_sel, &rest_data)?
    };
    cx.add(OpSpec::Mux {
        sel: bit,
        t: q,
        f: rest,
    })
}

/// The `onehot_mux` of the entries that stay, on the select without the bits of the `q` entries.
fn rest_onehot(
    cx: &mut Cx<'_>,
    hold: &Hold,
    bit: ValueId,
    rest_sel: &mut [ValueId],
    rest_data: &[ValueId],
) -> Result<ValueId, Diagnostic> {
    let whole_sel = cx.ir.op_args(hold.onehot)[0];
    // The residual select: where the bit is clear it is the select without the bit. Where
    // the bit is set its value is not read (the outer multiplexer takes `q`), so the bit is
    // joined to another positive part, which gives the decode back the cubes of the entry
    // and keeps the select total when the whole one was.
    let positive = |ir: &WordIr, v: ValueId| ir.op_kind(ir.value_op(v)) != OpKind::Not;
    let whole = select_decode_under(cx.ir, whole_sel, &[]);
    if whole.exclusive
        && whole.total
        && positive(cx.ir, bit)
        && let Some(j) = rest_sel.iter().position(|p| positive(cx.ir, *p))
    {
        rest_sel[j] = cx.nary(OpKind::Or, &[rest_sel[j], bit])?;
    }
    let sel = cx.nary(OpKind::Concat, rest_sel)?;
    let rest = cx.add(OpSpec::OnehotMux {
        sel,
        data: rest_data,
    })?;
    // The residual select is still the read of the array that the whole one was.
    if cx.ir.is_array_read(hold.onehot) {
        let op = cx.ir.value_op(rest);
        cx.ir.set_array_read(op)?;
    }
    Ok(rest)
}

#[allow(
    clippy::many_single_char_names,
    reason = "the module, the register output, the arms of a multiplexer"
)]
/// Applies the split of `hold` to register `reg`. False when an earlier edit of the round
/// changed what the walk read: the register is walked again.
fn apply(
    ir: &mut WordIr,
    m: WModuleId,
    reg: OpId,
    hold: &Hold,
    reads: &mut Option<Reads>,
    dead: &mut Vec<OpId>,
    fault: ControlFault,
) -> Result<bool, Diagnostic> {
    let q = ValueId::new(ir.op_results(reg).start);
    let mut want = hold.top;
    if ir.op_args(reg)[1] != hold.top {
        return Ok(false);
    }
    for (o, at) in &hold.chain {
        if ir.value_op(want) != *o {
            return Ok(false);
        }
        want = ir.op_args(*o)[*at as usize];
    }
    if let Some((ext, _, _)) = hold.window {
        if ir.value_op(want) != ext {
            return Ok(false);
        }
        want = ir.op_args(ext)[0];
    }
    if ir.value_op(want) != hold.onehot {
        return Ok(false);
    }
    let single = ir.op_kind(hold.onehot) == OpKind::OnehotMux
        && ir.op_args(hold.onehot).len() - 1 - hold.pure().count() == 1;
    let sel = ir.value_op(ir.op_args(hold.onehot)[0]);
    if single && reads.is_none() {
        *reads = Some(Reads::of(ir, m));
    }
    let value = split(ir, reads, m, hold, q, fault)?;
    dead.extend(hold.window.map(|w| w.0));
    // The entries and the multiplexers of their rows are read by no one once every row has its
    // own copy; `kill_unread_among` keeps what another row still reads.
    let combinational =
        |ir: &WordIr, o: OpId| matches!(ir.op_kind(o), OpKind::Mux | OpKind::Concat);
    for a in &ir.op_args(hold.onehot)[1..] {
        let entry = ir.value_op(*a);
        if combinational(ir, entry) {
            dead.push(entry);
        }
        if ir.op_kind(entry) == OpKind::Concat {
            dead.extend(
                ir.op_args(entry)
                    .iter()
                    .map(|p| ir.value_op(*p))
                    .filter(|o| combinational(ir, *o)),
            );
        }
    }
    dead.push(hold.onehot);
    // The select of a `onehot_mux` is its `concat`; that of a `mux` is a value of the module.
    if ir.op_kind(hold.onehot) == OpKind::OnehotMux {
        dead.push(sel);
    }
    // The split of the last two entries holds under the conditions of the path only: a
    // multiplexer of the path that something else reads stays as it is.
    let shared = single
        && fault != ControlFault::OnehotInPlace
        && reads.as_ref().is_some_and(|r| {
            hold.chain
                .iter()
                .any(|(o, _)| r.count(ValueId::new(ir.op_results(*o).start)) > 1)
        });
    if shared {
        let mut cur = value;
        for (o, at) in hold.chain.iter().rev() {
            let a = ir.op_args(*o);
            let (t, f) = if *at == 1 { (cur, a[2]) } else { (a[1], cur) };
            let region = ir.op_dp_region(*o);
            cur = add(ir, reads, m, OpSpec::Mux { sel: a[0], t, f }, region)?;
            dead.push(*o);
        }
        ir.set_arg(reg, 1, cur)?;
    } else {
        let (parent, at) = hold.chain.last().map_or((reg, 1), |(o, at)| (*o, *at));
        ir.set_arg(parent, at, value)?;
    }
    Ok(true)
}

/// Splits the hold entries off the `onehot_mux` of the data of every register of module `m`.
/// Returns the number of entries split.
///
/// # Errors
/// A diagnostic of the Word IR builder, which would be a fault of this pass: an input that the
/// verifier accepts gives none.
pub(super) fn normalise_module(
    ir: &mut WordIr,
    m: WModuleId,
    fault: ControlFault,
) -> Result<u32, Diagnostic> {
    let mut active: Vec<OpId> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Reg && ir.reg_shape(*o).is_some())
        .collect();
    let mut done = 0;
    let mut dead = Vec::new();
    while !active.is_empty() {
        // A split takes every `q` entry of its `onehot_mux`; a register whose walk a split
        // made stale is walked again in the next round.
        let found = {
            let r: &WordIr = ir;
            sc_kernel::try_map(&active, |_, op| {
                let q = ValueId::new(r.op_results(*op).start);
                Ok(find(r, *op, q, fault))
            })?
        };
        let mut reads = None;
        let mut next = Vec::new();
        let before = done;
        for (op, hold) in active.iter().zip(found) {
            let Some(hold) = hold else { continue };
            next.push(*op);
            if apply(ir, m, *op, &hold, &mut reads, &mut dead, fault)? {
                done += 1;
            }
        }
        if done == before {
            break;
        }
        active = next;
    }
    if !dead.is_empty() {
        ir.kill_unread_among(m, dead)?;
    }
    Ok(done)
}
