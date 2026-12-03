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

/// A `onehot_mux` that holds `q` as the entries `ks`, reached from the data of a register
/// through the multiplexers of `chain`.
struct Hold {
    /// The value the register reads as its data when the walk is made.
    top: ValueId,
    /// The multiplexers from the register down: each with the operand that leads on.
    chain: Vec<(OpId, u32)>,
    onehot: OpId,
    /// Every entry of the `onehot_mux` that is `q`, ascending.
    ks: Vec<usize>,
}

/// The first `onehot_mux` on the peeled data of register `op` that holds its output, if the
/// select proves exclusive (and total, under the conditions of the path, when the rest is one
/// entry).
fn find(ir: &WordIr, op: OpId, q: ValueId, fault: ControlFault) -> Option<Hold> {
    let top = ir.op_args(op)[1];
    let mut d = top;
    let mut chain = Vec::new();
    // What holds wherever the value of the data is read: the enable of the register, and the
    // select of each multiplexer on the path with the value that takes the arm on the path.
    let mut path: Vec<(ValueId, bool)> = Vec::new();
    if ir.reg_shape(op).is_some_and(|s| s.enable) {
        path.push((ir.op_args(op)[2], true));
    }
    for _ in 0..MAX_DEPTH {
        let o = ir.value_op(d);
        match ir.op_kind(o) {
            OpKind::OnehotMux => {
                let args = ir.op_args(o);
                let mut ks: Vec<usize> = args[1..]
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| **a == q)
                    .map(|(i, _)| i)
                    .collect();
                if ks.is_empty() {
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
                if ks.len() == args.len() - 1 {
                    ks.pop();
                }
                let rest = args.len() - 1 - ks.len();
                let ok = !ks.is_empty() && proved && (rest > 1 || total);
                return ok.then_some(Hold {
                    top,
                    chain,
                    onehot: o,
                    ks,
                });
            }
            OpKind::Mux => {
                let args = ir.op_args(o);
                let next = match step(ir, d, q)? {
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
    let parts = ir.op_args(ir.value_op(args[0]));
    // The bit of entry `k` is operand `n - 1 - k` of the `concat`; the bits of the `q` entries
    // are one flat `or` (see the module doc).
    let ats: Vec<usize> = hold.ks.iter().rev().map(|k| n - 1 - k).collect();
    let bit = if let [one] = ats[..] {
        parts[one]
    } else {
        let mut bits: Vec<ValueId> = ats.iter().map(|at| parts[*at]).collect();
        if fault == ControlFault::OnehotDropHoldBit {
            bits.pop();
        }
        if let [one] = bits[..] {
            one
        } else {
            add(
                ir,
                reads,
                m,
                OpSpec::Nary {
                    kind: OpKind::Or,
                    args: &bits,
                },
                region,
            )?
        }
    };
    let mut rest_sel: Vec<ValueId> = parts
        .iter()
        .enumerate()
        .filter(|(i, _)| !ats.contains(i))
        .map(|(_, p)| *p)
        .collect();
    let rest_data: Vec<ValueId> = args[1..]
        .iter()
        .enumerate()
        .filter(|(i, _)| !hold.ks.contains(i))
        .map(|(_, d)| *d)
        .collect();
    let rest = if let [one] = rest_data[..] {
        one
    } else {
        // The residual select: where the bit is clear it is the select without the bit. Where
        // the bit is set its value is not read (the outer multiplexer takes `q`), so the bit is
        // joined to another positive part, which gives the decode back the cubes of the entry
        // and keeps the select total when the whole one was.
        let positive = |v: ValueId| ir.op_kind(ir.value_op(v)) != OpKind::Not;
        let whole = select_decode_under(ir, args[0], &[]);
        if whole.exclusive
            && whole.total
            && positive(bit)
            && let Some(j) = rest_sel.iter().position(|p| positive(*p))
        {
            rest_sel[j] = add(
                ir,
                reads,
                m,
                OpSpec::Nary {
                    kind: OpKind::Or,
                    args: &[rest_sel[j], bit],
                },
                region,
            )?;
        }
        let sel = add(
            ir,
            reads,
            m,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &rest_sel,
            },
            region,
        )?;
        let rest = add(
            ir,
            reads,
            m,
            OpSpec::OnehotMux {
                sel,
                data: &rest_data,
            },
            region,
        )?;
        // The residual select is still the read of the array that the whole one was.
        if ir.is_array_read(hold.onehot) {
            ir.set_array_read(ir.value_op(rest))?;
        }
        rest
    };
    add(
        ir,
        reads,
        m,
        OpSpec::Mux {
            sel: bit,
            t: q,
            f: rest,
        },
        region,
    )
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
    if ir.value_op(want) != hold.onehot {
        return Ok(false);
    }
    let single = ir.op_args(hold.onehot).len() - 1 - hold.ks.len() == 1;
    let sel = ir.value_op(ir.op_args(hold.onehot)[0]);
    if single && reads.is_none() {
        *reads = Some(Reads::of(ir, m));
    }
    let value = split(ir, reads, m, hold, q, fault)?;
    dead.extend([hold.onehot, sel]);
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
