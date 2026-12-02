//! Hold arms inside a `onehot_mux`.
//!
//! The merge of the paths of a `case` is one `onehot_mux` over the hits, and a path that keeps
//! the register is an entry that is the register output `q`. [`ff_extract`] sees a hold only as
//! a `mux` with `q` as an arm, so such an entry hides it. [`normalise_module`] splits the entry
//! off: for a `onehot_mux` of the data of a register (reached through the holds and constant
//! branches as `ff_extract` peels them) whose select is proved exclusive by its decode
//! (`sc_word::select_decode`) and whose entry `k` is `q`,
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
//! Cost. One walk of at most [`MAX_DEPTH`] multiplexers for each register and one decode (linear
//! in the trees of the select bits) for each `onehot_mux` that holds the register, serial, since
//! each rewrite changes the data the next walk of the register reads; every edit is a few ops.

use sc_api::diag::Diagnostic;
use sc_word::{OpId, OpKind, OpSpec, ValueId, WModuleId, WordIr, select_decode_under};

use super::{ControlFault, Step, step};

/// The most multiplexers of the data of one register that the walk goes through.
const MAX_DEPTH: usize = 256;

/// A `onehot_mux` that holds `q` as entry `k`, reached from operand `at` of `parent`.
struct Hold {
    parent: OpId,
    at: u32,
    onehot: OpId,
    k: usize,
}

/// The first `onehot_mux` on the peeled data of register `op` that holds its output, if the
/// select proves exclusive (and total, under the conditions of the path, when the rest is one
/// entry).
fn find(ir: &WordIr, op: OpId, q: ValueId, fault: ControlFault) -> Option<Hold> {
    let mut parent = (op, 1u32);
    let mut d = ir.op_args(op)[1];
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
                    parent: parent.0,
                    at: parent.1,
                    onehot: o,
                    k,
                });
            }
            OpKind::Mux => {
                let args = ir.op_args(o);
                let next = match step(ir, d, q)? {
                    Step::Hold(sel, take, x) => {
                        path.push((sel, take));
                        x
                    }
                    Step::Reset(sel, active, _, x) => {
                        path.push((sel, !active));
                        x
                    }
                };
                let at = if args[1] == next { 1 } else { 2 };
                parent = (o, at);
                d = next;
            }
            _ => return None,
        }
    }
    None
}

/// Splits the `q` entry off the `onehot_mux` of `hold` and returns the new value of the
/// operand of the parent.
fn split(
    ir: &mut WordIr,
    m: WModuleId,
    hold: &Hold,
    q: ValueId,
) -> Result<(ValueId, OpId), Diagnostic> {
    let args = ir.op_args(hold.onehot);
    let n = args.len() - 1;
    let region = ir.op_dp_region(hold.onehot);
    let parts = ir.op_args(ir.value_op(args[0]));
    // The bit of entry `k` is operand `k` of the `concat` from the right.
    let bit = parts[n - 1 - hold.k];
    let rest_sel: Vec<ValueId> = parts
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != n - 1 - hold.k)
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
        let sel = ir.add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &rest_sel,
            },
            region,
            None,
        )?;
        let sel = ValueId::new(ir.op_results(sel).start);
        let mux = ir.add_op(
            m,
            OpSpec::OnehotMux {
                sel,
                data: &rest_data,
            },
            region,
            None,
        )?;
        ValueId::new(ir.op_results(mux).start)
    };
    let mux = ir.add_op(
        m,
        OpSpec::Mux {
            sel: bit,
            t: q,
            f: rest,
        },
        region,
        None,
    )?;
    Ok((ValueId::new(ir.op_results(mux).start), mux))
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
    let regs: Vec<OpId> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::Reg && ir.reg_shape(*o).is_some())
        .collect();
    let mut done = 0;
    let mut dead = Vec::new();
    for op in regs {
        let q = ValueId::new(ir.op_results(op).start);
        // One register can hold `q` in several entries: each split exposes the next.
        while let Some(hold) = find(ir, op, q, fault) {
            let sel = ir.value_op(ir.op_args(hold.onehot)[0]);
            let (value, _) = split(ir, m, &hold, q)?;
            dead.extend([hold.onehot, sel]);
            ir.set_arg(hold.parent, hold.at, value)?;
            done += 1;
        }
    }
    if !dead.is_empty() {
        ir.kill_unread_among(m, dead)?;
    }
    Ok(done)
}
