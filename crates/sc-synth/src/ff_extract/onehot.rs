//! Hold arms inside a `onehot_mux`.
//!
//! The merge of the paths of a `case` is one `onehot_mux` over the hits, and a path that keeps
//! the register is an entry that is the register output `q`. [`ff_extract`] sees a hold only as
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
//! controls then take `mux(sel[k], q, rest)` as a hold. The rewrite is checked by the runner of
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
//! The run-time check ([`verify_splits`]) compares the module before and after exactly, with
//! the care bits as part of the value (`undef` is not refined): the outputs, the operands of
//! the other sinks and the next state of each register, on the same patterns.
//!
//! Cost. The walk of at most [`MAX_DEPTH`] multiplexers and the decode (linear in the trees of
//! the select bits) of each register are one task each (`sc_kernel::try_map`, read-only). The
//! edits are applied in register order in rounds: a register whose walk a shared op made stale
//! is walked again in the next round, and a round applies at least the first edit, so the rounds
//! are at most the holds of one register plus one. The reader counts of a module are one sorted
//! list of its operands, made only when a split needs them; every edit is a few ops. The check
//! runs only on modules that were split: the patterns times twice the ops of the module, with
//! one task for each module.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_word::{
    Bits, Evaluator, OpId, OpKind, OpSpec, ResetKind, Val, ValueId, WModuleId, WordIr, reg_next,
    select_decode_under,
};

use super::{ControlFault, Step, step};
use crate::codes::SYN0137;

/// The most multiplexers of the data of one register that the walk goes through.
const MAX_DEPTH: usize = 256;

/// The random patterns of the check of a module, after the all-zeros and all-ones ones.
const PATTERNS: u32 = 96;

/// A `onehot_mux` that holds `q` as entry `k`, reached from the data of a register through the
/// multiplexers of `chain`.
struct Hold {
    /// The value the register reads as its data when the walk is made.
    top: ValueId,
    /// The multiplexers from the register down: each with the operand that leads on.
    chain: Vec<(OpId, u32)>,
    onehot: OpId,
    k: usize,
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
                let k = args[1..].iter().position(|a| *a == q)?;
                let assumed: &[(ValueId, bool)] = if fault == ControlFault::OnehotNoAssumptions {
                    &[]
                } else {
                    &path
                };
                let decode = select_decode_under(ir, args[0], assumed);
                let proved = decode.exclusive || fault == ControlFault::OnehotUnproved;
                let total = decode.total || fault == ControlFault::OnehotTotal;
                let ok = proved && (args.len() > 3 || total);
                return ok.then_some(Hold {
                    top,
                    chain,
                    onehot: o,
                    k,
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

/// Splits the `q` entry off the `onehot_mux` of `hold` and returns the value that takes the
/// place of the `onehot_mux`: `mux(bit, q, rest)`.
fn split(
    ir: &mut WordIr,
    reads: &mut Option<Reads>,
    m: WModuleId,
    hold: &Hold,
    q: ValueId,
) -> Result<ValueId, Diagnostic> {
    let args = ir.op_args(hold.onehot);
    let n = args.len() - 1;
    let region = ir.op_dp_region(hold.onehot);
    let parts = ir.op_args(ir.value_op(args[0]));
    // The bit of entry `k` is operand `k` of the `concat` from the right.
    let at = n - 1 - hold.k;
    let bit = parts[at];
    let mut rest_sel: Vec<ValueId> = parts
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != at)
        .map(|(_, p)| *p)
        .collect();
    let rest_data: Vec<ValueId> = args[1..]
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != hold.k)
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
        add(
            ir,
            reads,
            m,
            OpSpec::OnehotMux {
                sel,
                data: &rest_data,
            },
            region,
        )?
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
    let single = ir.op_args(hold.onehot).len() == 3;
    let sel = ir.value_op(ir.op_args(hold.onehot)[0]);
    if single && reads.is_none() {
        *reads = Some(Reads::of(ir, m));
    }
    let value = split(ir, reads, m, hold, q)?;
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
        // One register can hold `q` in several entries: each split exposes the next, in the
        // next round.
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

/// `SplitMix64`.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// The sources of module `m`: the inputs and the results of state and instance ops, with their
/// widths.
fn sources(ir: &WordIr, m: WModuleId) -> Vec<(ValueId, u32)> {
    ir.ops_of(m)
        .into_iter()
        .filter(|o| {
            matches!(
                ir.op_kind(*o),
                OpKind::Input
                    | OpKind::Reg
                    | OpKind::Latch
                    | OpKind::ClockGate
                    | OpKind::Inst
                    | OpKind::Memory
            )
        })
        .flat_map(|o| {
            ir.op_results(o)
                .map(|v| (ValueId::new(v), ir.value_width(ValueId::new(v))))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// A pattern: every source gets random bits (`all` 0: zeros, 1: ones, else random).
fn pattern(
    srcs: &[(ValueId, u32)],
    mode: u32,
    rng: &mut Rng,
) -> Result<Vec<(ValueId, Bits)>, Diagnostic> {
    let mut out = Vec::with_capacity(srcs.len());
    for (v, w) in srcs {
        let n = w.div_ceil(32) as usize;
        let mut words: Vec<u32> = (0..n)
            .map(|_| match mode {
                0 => 0,
                1 => u32::MAX,
                _ => u32::try_from(rng.next() >> 32).unwrap_or(0),
            })
            .collect();
        if w % 32 != 0
            && let Some(last) = words.last_mut()
        {
            *last &= (1u32 << (w % 32)) - 1;
        }
        out.push((*v, Bits::from_words(*w, &words)?));
    }
    Ok(out)
}

/// What a module shows outside itself, exactly: the value each output and each operand of a
/// latch, clock gate and instance reads, and the next state of each register.
fn shown(
    ir: &WordIr,
    m: WModuleId,
    vals: &[(ValueId, Val)],
) -> Result<Vec<(String, Val)>, Diagnostic> {
    let get = |v: ValueId| -> Val {
        vals.binary_search_by_key(&v, |x| x.0)
            .map_or_else(|_| Val::dont_care(ir.value_width(v)), |i| vals[i].1.clone())
    };
    let mut out = Vec::new();
    for o in ir.ops_of(m) {
        match ir.op_kind(o) {
            OpKind::Reg if ir.reg_shape(o).is_some() => {
                let name = ir.str(sc_word::StrId::new(ir.op_attr(o)[1])).to_owned();
                out.push((
                    format!("the next state of register {name:?}"),
                    reg_next(ir, o, vals)?,
                ));
                if ir.reg_shape(o).and_then(|s| s.reset) == Some(ResetKind::Async) {
                    let a = ir.op_args(o);
                    let at = 2 + usize::from(ir.reg_shape(o).is_some_and(|s| s.enable));
                    out.push((format!("the reset of register {name:?}"), get(a[at])));
                    out.push((
                        format!("the reset value of register {name:?}"),
                        get(a[at + 1]),
                    ));
                }
            }
            OpKind::Output | OpKind::Latch | OpKind::ClockGate | OpKind::Inst => {
                for (i, a) in ir.op_args(o).iter().enumerate() {
                    out.push((format!("operand {i} of {o}"), get(*a)));
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Checks that the split made no change that a reader of the module can see: on the same
/// patterns, `before` and `after` show the same outputs, operands of the other sinks and next
/// states, including the bits that are `undef`, so a split that fixes an `undef` is found.
///
/// # Errors
/// `SYN0137` for the first difference; a diagnostic of the evaluator when the module cannot be
/// evaluated.
pub(super) fn verify_splits(
    before: &WordIr,
    after: &WordIr,
    m: WModuleId,
) -> Result<(), Diagnostic> {
    let (eb, ea) = (Evaluator::new(before, m)?, Evaluator::new(after, m)?);
    let srcs = sources(before, m);
    let mut rng = Rng(u64::from(m.raw()).wrapping_mul(0xA24B_AED4_963E_E407) ^ 0x5EED);
    for n in 0..PATTERNS + 2 {
        let free = pattern(&srcs, n.min(2), &mut rng)?;
        let (vb, va) = (eb.eval(&free)?, ea.eval(&free)?);
        let (sb, sa) = (shown(before, m, &vb)?, shown(after, m, &va)?);
        for ((what, x), (_, y)) in sb.iter().zip(&sa) {
            if x != y {
                return Err(Diagnostic::new(
                    SYN0137,
                    format!(
                        "module {}: the split of the hold entries of a onehot_mux changes {what} on pattern {n}: it was {:?} (care {:?}) and is {:?} (care {:?})",
                        before.module_name(m),
                        x.bits.words(),
                        x.care.words(),
                        y.bits.words(),
                        y.care.words()
                    ),
                ));
            }
        }
    }
    Ok(())
}
