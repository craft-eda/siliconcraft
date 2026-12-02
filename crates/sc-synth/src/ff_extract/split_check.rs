//! The run-time check of the split of hold entries (`SYN0137`).
//!
//! The split is an equality: every op that something reads has the same value before and after,
//! on every completion of the values that the format leaves open. The reference evaluator is
//! three-valued, and a bit that is open before a split can be cared about after it where the
//! arms agree, so a comparison of its values would reject a correct split. So both modules are
//! completed first ([`complete`]): each `dontcare`, each `onehot_mux` whose select is not
//! one-hot and each division by zero becomes `mux(defined, value, free)` with one free input,
//! and the free input of a `dontcare` is keyed by the `dontcare` (the same op on both sides),
//! the one of a `onehot_mux` or a division by its width (the residual `onehot_mux` of a split
//! is open where the whole one was, and gets the value of the whole one). Both completed
//! modules then run on the same free values and are compared two-valued: a difference is a
//! real difference.
//!
//! Compared: the operands of the outputs, latches, clock gates, instances, memories and write
//! ports, the operands of a register that has no valid shape, the next state of every other
//! register and the asynchronous reset signal and value.
//!
//! Cost. The patterns times twice the ops of the module (the completion adds about ten ops for
//! each open source), one task for each module that was split.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_word::{
    Bits, Evaluator, OpId, OpKind, OpSpec, Pred, ResetKind, Val, ValueId, WModuleId, WordIr,
    reg_next,
};

use crate::codes::SYN0137;

/// The random patterns of the check of a module, after the all-zeros and all-ones ones.
const PATTERNS: u32 = 96;

/// What a free input stands for: a source of the module (0, its value), a `dontcare` (1, its
/// value) or an open `onehot_mux` or division of a width (2, the width).
type Key = (u32, u32);

/// A module with its open values completed.
struct Completed {
    ir: WordIr,
    /// The inputs the completion made, by value.
    extra: BTreeMap<ValueId, Key>,
}

fn new_value(ir: &mut WordIr, m: WModuleId, spec: OpSpec<'_>) -> Result<ValueId, Diagnostic> {
    let op = ir.add_op(m, spec, None, None)?;
    Ok(ValueId::new(ir.op_results(op).start))
}

/// The state of a completion: the inputs made, by value, and the free input of each width.
#[derive(Default)]
struct Made {
    extra: BTreeMap<ValueId, Key>,
    widths: BTreeMap<u32, ValueId>,
}

impl Made {
    /// The free input of width `w` that every open `onehot_mux` and division of that width
    /// reads, made once.
    fn width(&mut self, ir: &mut WordIr, m: WModuleId, w: u32) -> Result<ValueId, Diagnostic> {
        if let Some(v) = self.widths.get(&w) {
            return Ok(*v);
        }
        let name = format!("__free_w{w}");
        let v = new_value(
            ir,
            m,
            OpSpec::Input {
                name: &name,
                width: w,
            },
        )?;
        self.extra.insert(v, (2, w));
        self.widths.insert(w, v);
        Ok(v)
    }

    /// Replaces `v` for its readers by `mux(c, v, free)` (`defined_when` true) or
    /// `mux(c, free, v)`, with `c` made by `cond`.
    fn guard(
        &mut self,
        ir: &mut WordIr,
        m: WModuleId,
        v: ValueId,
        defined_when: bool,
        cond: impl FnOnce(&mut WordIr) -> Result<ValueId, Diagnostic>,
    ) -> Result<(), Diagnostic> {
        let free = self.width(ir, m, ir.value_width(v))?;
        let sel = cond(ir)?;
        let mux = ir.add_op(
            m,
            OpSpec::Mux {
                sel,
                t: free,
                f: free,
            },
            None,
            None,
        )?;
        let res = ValueId::new(ir.op_results(mux).start);
        // The readers take the mux; the mux itself reads the value on its defined arm.
        ir.replace_uses(v, res)?;
        ir.set_arg(mux, if defined_when { 1 } else { 2 }, v)
    }
}

/// A copy of `ir` whose open values in module `m` are completed.
#[allow(
    clippy::many_single_char_names,
    reason = "module, copy, value, width and operands, as in the rest of the pass"
)]
fn complete(ir: &WordIr, m: WModuleId) -> Result<Completed, Diagnostic> {
    let mut c = ir.clone();
    let mut made = Made::default();
    for op in ir.ops_of(m) {
        let Some(v) = ir.op_results(op).next().map(ValueId::new) else {
            continue;
        };
        let w = ir.value_width(v);
        // The operands as the completion has left them: an earlier open value is completed.
        let args = c.op_args(op);
        match ir.op_kind(op) {
            OpKind::DontCare => {
                let name = format!("__dc{}", v.raw());
                let i = new_value(
                    &mut c,
                    m,
                    OpSpec::Input {
                        name: &name,
                        width: w,
                    },
                )?;
                made.extra.insert(i, (1, v.raw()));
                c.replace_uses(v, i)?;
            }
            OpKind::OnehotMux => {
                let sel = args[0];
                let sw = c.value_width(sel);
                made.guard(&mut c, m, v, true, |c| {
                    // Exactly one bit set: `sel != 0 && sel & (sel - 1) == 0`.
                    let z = new_value(c, m, OpSpec::Const(&Bits::zero(sw)))?;
                    let one = new_value(c, m, OpSpec::Const(&Bits::from_u64(sw, 1)?))?;
                    let nz = new_value(
                        c,
                        m,
                        OpSpec::Icmp {
                            pred: Pred::Ne,
                            a: sel,
                            b: z,
                        },
                    )?;
                    let dec = new_value(
                        c,
                        m,
                        OpSpec::Nary {
                            kind: OpKind::Sub,
                            args: &[sel, one],
                        },
                    )?;
                    let low = new_value(
                        c,
                        m,
                        OpSpec::Nary {
                            kind: OpKind::And,
                            args: &[sel, dec],
                        },
                    )?;
                    let single = new_value(
                        c,
                        m,
                        OpSpec::Icmp {
                            pred: Pred::Eq,
                            a: low,
                            b: z,
                        },
                    )?;
                    new_value(
                        c,
                        m,
                        OpSpec::Nary {
                            kind: OpKind::And,
                            args: &[nz, single],
                        },
                    )
                })?;
            }
            OpKind::DivU | OpKind::DivS | OpKind::ModU | OpKind::ModS => {
                let d = args[1];
                made.guard(&mut c, m, v, false, |c| {
                    let z = new_value(c, m, OpSpec::Const(&Bits::zero(w)))?;
                    new_value(
                        c,
                        m,
                        OpSpec::Icmp {
                            pred: Pred::Eq,
                            a: d,
                            b: z,
                        },
                    )
                })?;
            }
            _ => {}
        }
    }
    Ok(Completed {
        ir: c,
        extra: made.extra,
    })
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

/// The sources of module `m`: the inputs and the results of state and instance ops.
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

/// The bits of free value `key` of width `w` on pattern `n`: zeros, ones, then random, by the
/// key alone, so that both sides of the check read the same bits.
fn bits(n: u32, key: Key, w: u32) -> Result<Bits, Diagnostic> {
    let count = w.div_ceil(32) as usize;
    let mut rng = Rng(u64::from(n).wrapping_mul(0xA24B_AED4_963E_E407)
        ^ u64::from(key.0).wrapping_mul(0x9FB2_1C65_1E98_DF25)
        ^ u64::from(key.1).wrapping_mul(0xD6E8_FEB8_6659_FD93));
    let mut words: Vec<u32> = (0..count)
        .map(|_| match n {
            0 => 0,
            1 => u32::MAX,
            _ => u32::try_from(rng.next() >> 32).unwrap_or(0),
        })
        .collect();
    if !w.is_multiple_of(32)
        && let Some(last) = words.last_mut()
    {
        *last &= (1u32 << (w % 32)) - 1;
    }
    Bits::from_words(w, &words)
}

/// What a module shows outside itself: the value each operand of a port, latch, clock gate,
/// instance, memory, write port and register without a shape reads, and the next state and the
/// asynchronous reset of each register.
fn shown(
    ir: &WordIr,
    m: WModuleId,
    vals: &[(ValueId, Val)],
) -> Result<Vec<(String, Val)>, Diagnostic> {
    let get = |v: ValueId| -> Val {
        vals.binary_search_by_key(&v, |x| x.0)
            .map_or_else(|_| Val::dont_care(ir.value_width(v)), |i| vals[i].1.clone())
    };
    let operands = |o: OpId, out: &mut Vec<(String, Val)>| {
        for (i, a) in ir.op_args(o).iter().enumerate() {
            out.push((format!("operand {i} of {o}"), get(*a)));
        }
    };
    let mut out = Vec::new();
    for o in ir.ops_of(m) {
        match ir.op_kind(o) {
            OpKind::Reg => {
                let Some(shape) = ir.reg_shape(o) else {
                    operands(o, &mut out);
                    continue;
                };
                let name = ir.str(sc_word::StrId::new(ir.op_attr(o)[1])).to_owned();
                out.push((
                    format!("the next state of register {name:?}"),
                    reg_next(ir, o, vals)?,
                ));
                if shape.reset == Some(ResetKind::Async) {
                    let a = ir.op_args(o);
                    let at = 2 + usize::from(shape.enable);
                    out.push((format!("the reset of register {name:?}"), get(a[at])));
                    out.push((
                        format!("the reset value of register {name:?}"),
                        get(a[at + 1]),
                    ));
                }
            }
            OpKind::Output
            | OpKind::Latch
            | OpKind::ClockGate
            | OpKind::Inst
            | OpKind::Memory
            | OpKind::WritePort => operands(o, &mut out),
            _ => {}
        }
    }
    Ok(out)
}

/// The free values of a completed module on pattern `n`.
fn free_values(c: &Completed, m: WModuleId, n: u32) -> Result<Vec<(ValueId, Bits)>, Diagnostic> {
    sources(&c.ir, m)
        .into_iter()
        .map(|(v, w)| {
            let key = c.extra.get(&v).copied().unwrap_or((0, v.raw()));
            Ok((v, bits(n, key, w)?))
        })
        .collect()
}

/// Checks that the split made no change that a reader of the module can see: on the same
/// completions, `before` and `after` show the same values (see the module doc).
///
/// # Errors
/// `SYN0137` for the first difference; a diagnostic of the evaluator when the module cannot be
/// evaluated.
pub(super) fn verify_splits(
    before: &WordIr,
    after: &WordIr,
    m: WModuleId,
) -> Result<(), Diagnostic> {
    let (cb, ca) = (complete(before, m)?, complete(after, m)?);
    let (eb, ea) = (Evaluator::new(&cb.ir, m)?, Evaluator::new(&ca.ir, m)?);
    for n in 0..PATTERNS + 2 {
        let vb = eb.eval(&free_values(&cb, m, n)?)?;
        let va = ea.eval(&free_values(&ca, m, n)?)?;
        let (sb, sa) = (shown(&cb.ir, m, &vb)?, shown(&ca.ir, m, &va)?);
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
