//! The reference evaluator of the Word IR: the one interpreter that every pass and test
//! compares against.
//!
//! [`eval_comb`] evaluates the combinational ops of one module. Every value carries a care
//! mask: a care bit of 0 marks a don't-care bit, which `dontcare`, a division by zero, a
//! `onehot_mux` whose select is not one-hot and a `tristate` that is off produce, and which
//! reaches the result bits it can change, conservatively per op. The evaluator does not cross
//! instances and holds no state: module inputs and the outputs of `reg`, `latch`,
//! `clock_gate`, `inst` (and of a library module) are free values that the caller gives.
//! [`reg_next`] and [`latch_next`] give the next value of a register and the value of a latch
//! from the evaluated operands.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "operands a, x, y with bits b and care c follow the arithmetic notation"
)]

use std::collections::BTreeSet;

use num_bigint::{BigInt, BigUint, Sign};
use sc_api::diag::Diagnostic;

use crate::bits::Bits;
use crate::codes::{WRD0104, WRD0301, WRD0302};
use crate::ids::{OpId, ValueId, WModuleId};
use crate::ir::WordIr;
use crate::op::{OpKind, Pred};

/// An evaluated value: its bits and its care mask, of the same width.
///
/// A care bit of 0 marks a don't-care bit; its bit in `bits` is 0. Two values agree when
/// they are equal on the bits that both care about.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Val {
    /// The value bits; 0 where `care` is 0.
    pub bits: Bits,
    /// The care mask; bit 0 means don't-care.
    pub care: Bits,
}

impl Val {
    /// A value whose every bit is cared about.
    #[must_use]
    pub fn known(bits: Bits) -> Val {
        let care = to_bits(bits.width(), &mask(bits.width()));
        Val { bits, care }
    }

    /// A value whose every bit is don't-care.
    #[must_use]
    pub fn dont_care(width: u32) -> Val {
        Val {
            bits: Bits::zero(width),
            care: Bits::zero(width),
        }
    }

    /// Whether every bit is cared about.
    #[must_use]
    pub fn is_known(&self) -> bool {
        to_big(&self.care) == mask(self.care.width())
    }
}

/// The internal form of a value: `b` is a subset of `c`, both below `2^width`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct V {
    b: BigUint,
    c: BigUint,
}

impl V {
    fn known(b: BigUint, w: u32) -> V {
        V { b, c: mask(w) }
    }

    fn unknown() -> V {
        V {
            b: BigUint::ZERO,
            c: BigUint::ZERO,
        }
    }

    fn of(v: &Val) -> V {
        let c = to_big(&v.care);
        V {
            b: to_big(&v.bits) & &c,
            c,
        }
    }

    fn val(&self, w: u32) -> Val {
        Val {
            bits: to_bits(w, &self.b),
            care: to_bits(w, &self.c),
        }
    }
}

/// `2^w - 1`.
fn mask(w: u32) -> BigUint {
    (BigUint::from(1u8) << w) - 1u8
}

fn to_big(b: &Bits) -> BigUint {
    BigUint::from_slice(b.words())
}

/// `x` as `Bits` of width `w`; `x` is below `2^w`.
fn to_bits(w: u32, x: &BigUint) -> Bits {
    let mut words = x.to_u32_digits();
    words.resize((w as usize).div_ceil(32), 0);
    Bits::from_raw(w, words)
}

/// The bits below the lowest don't-care bit of `c`.
fn low(c: &BigUint, w: u32) -> BigUint {
    let n = u32::try_from(c.trailing_ones()).unwrap_or(w).min(w);
    mask(n)
}

/// `x` of width `w` as a signed integer.
fn signed(x: &BigUint, w: u32) -> BigInt {
    let v = BigInt::from_biguint(Sign::Plus, x.clone());
    if x.bit(u64::from(w - 1)) {
        v - (BigInt::from(1u8) << w)
    } else {
        v
    }
}

/// `x` modulo `2^w`.
fn wrap(x: &BigInt, w: u32) -> BigUint {
    let m = BigInt::from(1u8) << w;
    let r = ((x % &m) + &m) % &m;
    r.to_biguint().unwrap_or_default()
}

/// `sel ? t : f`, where a don't-care `sel` keeps the bits on which `t` and `f` agree.
fn select(sel: &V, t: &V, f: &V) -> V {
    if sel.c.bit(0) {
        return if sel.b.bit(0) { t.clone() } else { f.clone() };
    }
    let both = &t.c & &f.c;
    let c = &both ^ (&both & (&t.b ^ &f.b));
    let b = &t.b & &c;
    V { b, c }
}

/// The kinds whose results the caller gives: ports, state and instances.
fn is_source(kind: OpKind) -> bool {
    matches!(
        kind,
        OpKind::Input
            | OpKind::Output
            | OpKind::Reg
            | OpKind::Latch
            | OpKind::ClockGate
            | OpKind::Inst
    )
}

/// Evaluates one op whose operands are known. `a` holds the operands, `wa` their widths and
/// `w` the result width.
#[allow(
    clippy::too_many_lines,
    reason = "one match arm per op kind reads best in one place"
)]
fn step(ir: &WordIr, op: OpId, a: &[&V], wa: &[u32], w: u32) -> V {
    let m = mask(w);
    let full = |v: &V, w: u32| v.c == mask(w);
    let kind = ir.op_kind(op);
    match kind {
        OpKind::Const => V::known(to_big(&ir.const_bits(op)), w),
        OpKind::Add | OpKind::Sub | OpKind::Neg | OpKind::Mul => {
            // Bit i of the result depends on bits 0 to i of every operand.
            let c = a.iter().fold(m.clone(), |c, x| c & low(&x.c, w));
            let b = match kind {
                OpKind::Add => a.iter().fold(BigUint::ZERO, |s, x| s + &x.b),
                OpKind::Sub => &a[0].b + (&m + 1u8) - &a[1].b,
                OpKind::Neg => (&m + 1u8) - &a[0].b,
                _ => &a[0].b * &a[1].b,
            };
            V { b: b & &m & &c, c }
        }
        OpKind::DivU | OpKind::DivS | OpKind::ModU | OpKind::ModS => {
            if !full(a[0], w) || !full(a[1], w) || a[1].b == BigUint::ZERO {
                return V::unknown();
            }
            let b = match kind {
                OpKind::DivU => &a[0].b / &a[1].b,
                OpKind::ModU => &a[0].b % &a[1].b,
                // Truncates toward zero; the remainder takes the sign of the dividend.
                OpKind::DivS => wrap(&(signed(&a[0].b, w) / signed(&a[1].b, w)), w),
                _ => wrap(&(signed(&a[0].b, w) % signed(&a[1].b, w)), w),
            };
            V::known(b, w)
        }
        OpKind::And => {
            // A known 0 decides the bit.
            let all = a.iter().fold(m.clone(), |c, x| c & &x.c);
            let zero = a.iter().fold(BigUint::ZERO, |z, x| z | (&x.c ^ &x.b));
            let c = all | zero;
            let b = a.iter().fold(m.clone(), |s, x| s & &x.b) & &c;
            V { b, c }
        }
        OpKind::Or => {
            // A known 1 decides the bit.
            let all = a.iter().fold(m.clone(), |c, x| c & &x.c);
            let one = a.iter().fold(BigUint::ZERO, |s, x| s | &x.b);
            V {
                b: one.clone(),
                c: all | one,
            }
        }
        OpKind::Xor => {
            let c = a.iter().fold(m.clone(), |c, x| c & &x.c);
            let b = a.iter().fold(BigUint::ZERO, |s, x| s ^ &x.b) & &c;
            V { b, c }
        }
        OpKind::Not => V {
            b: &a[0].c ^ &a[0].b,
            c: a[0].c.clone(),
        },
        OpKind::AndR => {
            if a[0].c != a[0].b {
                V::known(BigUint::ZERO, 1)
            } else if full(a[0], wa[0]) {
                V::known(BigUint::from(1u8), 1)
            } else {
                V::unknown()
            }
        }
        OpKind::OrR => {
            if a[0].b != BigUint::ZERO {
                V::known(BigUint::from(1u8), 1)
            } else if full(a[0], wa[0]) {
                V::known(BigUint::ZERO, 1)
            } else {
                V::unknown()
            }
        }
        OpKind::XorR => {
            if full(a[0], wa[0]) {
                V::known(BigUint::from(a[0].b.count_ones() % 2), 1)
            } else {
                V::unknown()
            }
        }
        OpKind::Icmp => icmp(ir.op_attr(op)[0], a[0], a[1], wa[0]),
        OpKind::Shl | OpKind::ShrU | OpKind::ShrS => shift(kind, a[0], a[1], w),
        OpKind::Slice => {
            let low = ir.op_attr(op)[0];
            V {
                b: (&a[0].b >> low) & &m,
                c: (&a[0].c >> low) & &m,
            }
        }
        OpKind::Concat => {
            let mut out = V {
                b: BigUint::ZERO,
                c: BigUint::ZERO,
            };
            for (x, xw) in a.iter().zip(wa) {
                out.b = (out.b << *xw) | &x.b;
                out.c = (out.c << *xw) | &x.c;
            }
            out
        }
        OpKind::Replicate => {
            let mut out = V {
                b: BigUint::ZERO,
                c: BigUint::ZERO,
            };
            for _ in 0..ir.op_attr(op)[0] {
                out.b = (out.b << wa[0]) | &a[0].b;
                out.c = (out.c << wa[0]) | &a[0].c;
            }
            out
        }
        OpKind::Zext => V {
            b: a[0].b.clone(),
            c: &a[0].c | (&m ^ mask(wa[0])),
        },
        OpKind::Sext => {
            let top = &m ^ mask(wa[0]);
            let sign = u64::from(wa[0] - 1);
            let fill = |x: &BigUint| {
                if x.bit(sign) { x | &top } else { x.clone() }
            };
            V {
                b: fill(&a[0].b),
                c: fill(&a[0].c),
            }
        }
        OpKind::Mux => select(a[0], a[1], a[2]),
        OpKind::OnehotMux => {
            // With a don't-care select bit, some choice of it is not one-hot.
            if full(a[0], wa[0]) && a[0].b.count_ones() == 1 {
                let i = a[0].b.trailing_zeros().unwrap_or(0);
                usize::try_from(i)
                    .ok()
                    .and_then(|i| a.get(i + 1))
                    .map_or_else(V::unknown, |d| (*d).clone())
            } else {
                V::unknown()
            }
        }
        OpKind::Tristate => {
            if a[0].c.bit(0) && a[0].b.bit(0) {
                a[1].clone()
            } else {
                V::unknown()
            }
        }
        // `dontcare`; the sources never reach here.
        _ => V::unknown(),
    }
}

/// `icmp` with predicate code `pred` on operands of width `w`.
fn icmp(pred: u32, x: &V, y: &V, w: u32) -> V {
    let full = mask(w);
    let known = x.c == full && y.c == full;
    let p = Pred::from_code(pred).unwrap_or(Pred::Eq);
    if matches!(p, Pred::Eq | Pred::Ne) {
        // One bit that both know and that differs decides it.
        let differs = (&x.b ^ &y.b) & &x.c & &y.c != BigUint::ZERO;
        if !differs && !known {
            return V::unknown();
        }
        let eq = !differs;
        return V::known(BigUint::from(u8::from(eq == (p == Pred::Eq))), 1);
    }
    if !known {
        return V::unknown();
    }
    let (sx, sy) = (signed(&x.b, w), signed(&y.b, w));
    let r = match p {
        Pred::Ult => x.b < y.b,
        Pred::Ule => x.b <= y.b,
        Pred::Ugt => x.b > y.b,
        Pred::Uge => x.b >= y.b,
        Pred::Slt => sx < sy,
        Pred::Sle => sx <= sy,
        Pred::Sgt => sx > sy,
        _ => sx >= sy,
    };
    V::known(BigUint::from(u8::from(r)), 1)
}

/// `shl`, `shru` or `shrs` of `x` by `by`, width `w`.
fn shift(kind: OpKind, x: &V, by: &V, w: u32) -> V {
    let m = mask(w);
    if by.c != m {
        return V::unknown();
    }
    let sign = u64::from(w - 1);
    // The fill of `shrs`: copies of the sign bit and of its care bit.
    let (sign_b, sign_c) = if kind == OpKind::ShrS {
        (x.b.bit(sign), x.c.bit(sign))
    } else {
        (false, true)
    };
    let s = match u32::try_from(&by.b) {
        Ok(s) if s < w => s,
        _ => {
            let fill = |on: bool| if on { m.clone() } else { BigUint::ZERO };
            return V {
                b: fill(sign_b),
                c: fill(sign_c),
            };
        }
    };
    if kind == OpKind::Shl {
        return V {
            b: (&x.b << s) & &m,
            c: ((&x.c << s) | mask(s)) & &m,
        };
    }
    let top = &m ^ mask(w - s);
    let fill = |on: bool| if on { top.clone() } else { BigUint::ZERO };
    V {
        b: (&x.b >> s) | fill(sign_b),
        c: (&x.c >> s) | fill(sign_c),
    }
}

/// Evaluates the combinational ops of module `m`.
///
/// `free` gives the value of every source the evaluation reads: the module inputs and the
/// results of `reg`, `latch`, `clock_gate` and `inst` ops (and the outputs of a library
/// module), all with every bit cared about. The evaluator does not cross instances. The
/// result holds every free value and every value computed from them, ascending by
/// `ValueId`. A source that no op reads may be left out.
///
/// # Errors
/// `WRD0302` when an entry of `free` is not a source value of `m`, has another width than
/// its value, or is given twice. `WRD0301` when an op reads a source that `free` does not
/// give. `WRD0104` when ops form a combinational cycle.
pub fn eval_comb(
    ir: &WordIr,
    m: WModuleId,
    free: &[(ValueId, Bits)],
) -> Result<Vec<(ValueId, Val)>, Diagnostic> {
    let mut vals = take_free(ir, m, free)?;
    let ops: Vec<OpId> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| {
            let k = ir.op_kind(*o);
            !is_source(k) || (k == OpKind::Output && ir.op_results(*o).is_empty())
        })
        .collect();
    let done = run(ir, m, &ops, &mut vals)?;
    if let Some(start) = done.iter().position(|d| !d) {
        return Err(cycle(ir, &ops, &done, start));
    }
    Ok(vals
        .into_iter()
        .enumerate()
        .filter_map(|(i, v)| {
            let id = ValueId::new(u32::try_from(i).ok()?);
            Some((id, v?.val(ir.value_width(id))))
        })
        .collect())
}

/// The free values as a table by `ValueId`, after the checks of `WRD0302`.
fn take_free(
    ir: &WordIr,
    m: WModuleId,
    free: &[(ValueId, Bits)],
) -> Result<Vec<Option<V>>, Diagnostic> {
    let n = ir.value_count() as usize;
    let mut vals: Vec<Option<V>> = vec![None; n];
    for (v, bits) in free {
        let bad = |why: &str| Diagnostic::new(WRD0302, format!("free value {v} {why}"));
        if v.raw() as usize >= n {
            return Err(bad("does not exist"));
        }
        let op = ir.value_op(*v);
        if !ir.is_alive(op) || ir.op_module(op) != m || !is_source(ir.op_kind(op)) {
            return Err(bad(&format!(
                "is not an input, state or instance output of {}",
                ir.module_name(m)
            )));
        }
        let w = ir.value_width(*v);
        if bits.width() != w {
            return Err(bad(&format!(
                "has {} bits, and the value has {w}",
                bits.width()
            )));
        }
        let slot = &mut vals[v.raw() as usize];
        if slot.is_some() {
            return Err(bad("is given twice"));
        }
        *slot = Some(V::known(to_big(bits), w));
    }
    Ok(vals)
}

/// Evaluates `ops` into `vals` and returns which ops ran: an op that did not run is on a
/// combinational cycle or reads one.
fn run(
    ir: &WordIr,
    m: WModuleId,
    ops: &[OpId],
    vals: &mut [Option<V>],
) -> Result<Vec<bool>, Diagnostic> {
    // Kahn's order over the ops that are not sources, lowest op ID first among the ready.
    let index = |o: OpId| ops.binary_search(&o).ok();
    let mut waiting = vec![0usize; ops.len()];
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); ops.len()];
    let mut ready = BTreeSet::new();
    for (i, op) in ops.iter().enumerate() {
        let producers: BTreeSet<usize> = ir
            .op_args(*op)
            .iter()
            .filter_map(|a| index(ir.value_op(*a)))
            .collect();
        waiting[i] = producers.len();
        for p in producers {
            readers[p].push(i);
        }
        if waiting[i] == 0 {
            ready.insert(i);
        }
    }
    let mut done = vec![false; ops.len()];
    while let Some(i) = ready.pop_first() {
        done[i] = true;
        let op = ops[i];
        let args = ir.op_args(op);
        for v in &args {
            if vals[v.raw() as usize].is_none() {
                return Err(Diagnostic::new(
                    WRD0301,
                    format!(
                        "{op} ({}) of {} reads {v}, the result of {} ({}), which is not a free value",
                        ir.op_kind(op).name(),
                        ir.module_name(m),
                        ir.value_op(*v),
                        ir.op_kind(ir.value_op(*v)).name(),
                    ),
                ));
            }
        }
        let rs = ir.op_results(op);
        if !rs.is_empty() {
            let a: Vec<&V> = args
                .iter()
                .filter_map(|v| vals[v.raw() as usize].as_ref())
                .collect();
            let wa: Vec<u32> = args.iter().map(|v| ir.value_width(*v)).collect();
            let w = ir.value_width(ValueId::new(rs.start));
            let r = step(ir, op, &a, &wa, w);
            vals[rs.start as usize] = Some(r);
        }
        for r in std::mem::take(&mut readers[i]) {
            waiting[r] -= 1;
            if waiting[r] == 0 {
                ready.insert(r);
            }
        }
    }
    Ok(done)
}

/// `WRD0104` for one cycle among the ops left over: each has an operand made by another one
/// left over, so following those operands from `start` closes a loop.
fn cycle(ir: &WordIr, ops: &[OpId], done: &[bool], start: usize) -> Diagnostic {
    let left = |o: OpId| ops.binary_search(&o).ok().filter(|i| !done[*i]);
    let mut path = vec![start];
    let mut seen = vec![usize::MAX; ops.len()];
    seen[start] = 0;
    let mut at = start;
    let first = loop {
        let next = ir
            .op_args(ops[at])
            .iter()
            .find_map(|a| left(ir.value_op(*a)))
            .unwrap_or(start);
        if seen[next] != usize::MAX {
            break seen[next];
        }
        seen[next] = path.len();
        path.push(next);
        at = next;
    };
    let mut on: Vec<OpId> = path[first..].iter().map(|i| ops[*i]).collect();
    on.sort();
    let list: Vec<String> = on.iter().map(ToString::to_string).collect();
    Diagnostic::new(
        WRD0104,
        format!(
            "combinational cycle in {} through {}",
            ir.module_name(ir.op_module(ops[start])),
            list.join(", ")
        ),
    )
}

/// The value of `v` in `vals`, which is sorted by `ValueId` as [`eval_comb`] returns it.
fn lookup(vals: &[(ValueId, Val)], v: ValueId) -> Option<V> {
    vals.binary_search_by_key(&v, |(k, _)| *k)
        .ok()
        .map(|i| V::of(&vals[i].1))
}

/// The value of the operands of `op` in `vals`, then the value of its result.
fn operands(ir: &WordIr, op: OpId, vals: &[(ValueId, Val)]) -> (Vec<V>, V) {
    let get = |v: ValueId| lookup(vals, v).unwrap_or_else(V::unknown);
    let args = ir.op_args(op).into_iter().map(get).collect();
    let out = get(ValueId::new(ir.op_results(op).start));
    (args, out)
}

/// The value a `reg` takes at the next rising clock edge.
///
/// `vals` holds the evaluated operands and the present value of the register, sorted by
/// `ValueId` as [`eval_comb`] returns them. The register takes `d`, keeps its value while the
/// enable is 0, and takes the reset value while the reset (sync or async) is 1; reset has
/// priority over enable. A don't-care enable or reset keeps the bits on which both choices
/// agree. A value missing from `vals` counts as don't-care.
///
/// # Panics
/// Panics when `op` is not a `reg`.
#[must_use]
pub fn reg_next(ir: &WordIr, op: OpId, vals: &[(ValueId, Val)]) -> Val {
    assert_eq!(ir.op_kind(op), OpKind::Reg, "{op} is not a register");
    let flags = ir.op_attr(op)[0];
    let (a, held) = operands(ir, op, vals);
    let mut next = a[1].clone();
    let mut i = 2;
    if flags & 1 != 0 {
        next = select(&a[i], &next, &held);
        i += 1;
    }
    if flags & 2 != 0 {
        next = select(&a[i], &a[i + 1], &next);
    }
    next.val(ir.value_width(ValueId::new(ir.op_results(op).start)))
}

/// The value of a `latch`: `d` while the enable is 1, else its present value.
///
/// `vals` holds the evaluated operands and the present value of the latch, sorted by
/// `ValueId` as [`eval_comb`] returns them. A don't-care enable keeps the bits on which both
/// choices agree. A value missing from `vals` counts as don't-care.
///
/// # Panics
/// Panics when `op` is not a `latch`.
#[must_use]
pub fn latch_next(ir: &WordIr, op: OpId, vals: &[(ValueId, Val)]) -> Val {
    assert_eq!(ir.op_kind(op), OpKind::Latch, "{op} is not a latch");
    let (a, held) = operands(ir, op, vals);
    select(&a[0], &a[1], &held).val(ir.value_width(ValueId::new(ir.op_results(op).start)))
}
