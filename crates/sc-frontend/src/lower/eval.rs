//! Test support: a harness that lowers the continuous assignments of one module to output
//! ports, and an interpreter of the Word IR that it builds.
//!
//! The harness gives every variable that no assignment drives an input port, and every
//! assignment `lhs = rhs` with a plain variable as `lhs` an output port named like it. The
//! module builder replaces it.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::type_complexity,
    reason = "test arithmetic on small widths, with operands a, b and c"
)]

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_db::Design;
use sc_word::{OpKind, Pred, StrId, ValueId, VerifyOptions, WModuleId, WordIr};

use super::{Cx, LowerOptions, Reads, expr::expr, lower};
use crate::codes::RTL0223;
use crate::exchange::model::{Exchange, Expr, Span, Type};
use crate::fold::Fold;

pub(crate) const OPTS: LowerOptions = LowerOptions {
    array_warn_bits: 4096,
    unroll_limit: 65536,
};

/// One read of a variable that the lowering made.
pub(crate) type ReadLog = Vec<(u32, u32, u32)>;

/// A lowered module.
pub(crate) struct Built {
    pub ir: WordIr,
    pub m: WModuleId,
    /// The reads the expressions made through `Reads`: variable, low bit and width.
    pub reads: ReadLog,
    /// The notes that the lowering of the expressions made.
    pub diags: Vec<Diagnostic>,
}

impl Built {
    /// The canonical text of the Word IR.
    pub fn text(&self) -> String {
        sc_word::print(&self.ir, &Design::new())
    }

    /// The ops of a kind, in ID order.
    pub fn ops(&self, kind: OpKind) -> Vec<sc_word::OpId> {
        self.ir
            .ops_of(self.m)
            .into_iter()
            .filter(|o| self.ir.op_kind(*o) == kind)
            .collect()
    }

    pub fn count(&self, kind: OpKind) -> usize {
        self.ops(kind).len()
    }
}

struct Inputs {
    values: BTreeMap<u32, ValueId>,
    log: ReadLog,
}

impl Reads for Inputs {
    fn read(
        &mut self,
        cx: &mut Cx<'_>,
        var: u32,
        lo: u32,
        width: u32,
        span: &Span,
    ) -> Result<ValueId, Diagnostic> {
        self.log.push((var, lo, width));
        let v = *self.values.get(&var).ok_or_else(|| {
            Diagnostic::error(
                RTL0223,
                format!("variable {var} is not an input of the harness"),
            )
        })?;
        if lo == 0 && cx.ir.value_width(v) == width {
            return Ok(v);
        }
        let file = super::file_path(cx.ex, span);
        let op = cx.ir.add_op(
            cx.m,
            sc_word::OpSpec::Slice {
                a: v,
                low: lo,
                width,
            },
            None,
            Some(sc_word::SrcSpan {
                file,
                start: span.start,
                end: span.end,
            }),
        )?;
        Ok(ValueId::new(cx.ir.op_results(op).start))
    }
}

/// Lowers the assignments of module `midx`, after classifying the constructs.
pub(crate) fn build(ex: &Exchange, midx: usize) -> Result<Built, Vec<Diagnostic>> {
    lower(ex, &OPTS, None)?;
    let md = &ex.modules[midx];
    let mut ir = WordIr::new();
    let m = ir.add_module(&md.def).map_err(|d| vec![d])?;
    let driven: Vec<u32> = md
        .assigns
        .iter()
        .filter_map(|a| match md.exprs.get(a.lhs as usize) {
            Some(Expr::Ref { var, .. }) => Some(*var),
            _ => None,
        })
        .collect();
    let mut inputs = Inputs {
        values: BTreeMap::new(),
        log: Vec::new(),
    };
    for (i, v) in md.vars.iter().enumerate() {
        let i = u32::try_from(i).unwrap();
        let Some(Type::Bits { width, .. }) = ex.types.get(v.ty as usize) else {
            continue;
        };
        if driven.contains(&i) {
            continue;
        }
        let op = ir
            .add_op(
                m,
                sc_word::OpSpec::Input {
                    name: &v.name,
                    width: *width,
                },
                None,
                None,
            )
            .map_err(|d| vec![d])?;
        inputs
            .values
            .insert(i, ValueId::new(ir.op_results(op).start));
    }
    let layouts = super::name::Layouts::new(ex);
    let mut fold = Fold::default();
    let mut diags = Vec::new();
    for a in &md.assigns {
        let Some(Expr::Ref { var, .. }) = md.exprs.get(a.lhs as usize) else {
            return Err(vec![Diagnostic::error(
                RTL0223,
                "the harness needs a variable target",
            )]);
        };
        let mut cx = Cx {
            ex,
            md,
            ir: &mut ir,
            m,
            fold: &mut fold,
            diags: &mut diags,
            opts: &OPTS,
            layouts: &layouts,
            known: std::collections::BTreeMap::new(),
        };
        let v = expr(&mut cx, &mut inputs, a.rhs).map_err(|d| vec![d])?;
        ir.add_op(
            m,
            sc_word::OpSpec::Output {
                name: &md.vars[*var as usize].name,
                value: v,
            },
            None,
            None,
        )
        .map_err(|d| vec![d])?;
    }
    diags.extend(fold.finish());
    let design = Design::new();
    let report = sc_word::verify(&ir, &design.dp_regions, &VerifyOptions::structural(0));
    assert!(
        report.is_ok(),
        "the lowered IR does not verify: {:?}",
        report.diags
    );
    Ok(Built {
        ir,
        m,
        reads: inputs.log,
        diags,
    })
}

/// What a `dontcare` evaluates to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Dc {
    Zero,
    Ones,
}

fn mask(w: u32) -> u128 {
    if w >= 128 {
        u128::MAX
    } else {
        (1u128 << w) - 1
    }
}

fn sx(v: u128, w: u32) -> i128 {
    if w < 128 && v >> (w - 1) & 1 == 1 {
        (v | !mask(w)) as i128
    } else {
        v as i128
    }
}

/// The live ops of a module with every op after the ops that make its operands, the lowest ID
/// first among the ready ones. The lowering makes ops in the order it needs them, so a value
/// can be made after an op that reads it; the interpreter wants dependency order.
fn order(ir: &WordIr, m: WModuleId) -> Vec<sc_word::OpId> {
    use std::collections::BTreeSet;
    let ops = ir.ops_of(m);
    let mut waiting: BTreeMap<u32, usize> = BTreeMap::new();
    let mut readers: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut ready: BTreeSet<u32> = BTreeSet::new();
    for op in &ops {
        // A register is a source: its output is its state, not a function of its operands. An
        // asynchronous reset shows through at once, so the reset signal and value come first.
        let producers: BTreeSet<u32> = if ir.op_kind(*op) == OpKind::Reg {
            let args = ir.op_args(*op);
            if ir.op_attr(*op)[0] & 4 != 0 && args.len() >= 2 {
                args[args.len() - 2..]
                    .iter()
                    .map(|a| ir.value_op(*a).raw())
                    .collect()
            } else {
                BTreeSet::new()
            }
        } else {
            ir.op_args(*op)
                .iter()
                .map(|a| ir.value_op(*a).raw())
                .filter(|p| *p != op.raw())
                .collect()
        };
        if producers.is_empty() {
            ready.insert(op.raw());
        } else {
            waiting.insert(op.raw(), producers.len());
            for p in producers {
                readers.entry(p).or_default().push(op.raw());
            }
        }
    }
    let mut out = Vec::with_capacity(ops.len());
    while let Some(o) = ready.pop_first() {
        out.push(sc_word::OpId::new(o));
        for r in readers.remove(&o).unwrap_or_default() {
            if let Some(n) = waiting.get_mut(&r) {
                *n -= 1;
                if *n == 0 {
                    waiting.remove(&r);
                    ready.insert(r);
                }
            }
        }
    }
    out
}

/// The state of the storage ops of a module: registers and latches, by op ID.
pub(crate) type Storage = BTreeMap<u32, u128>;

/// Evaluates the module on inputs given by name and returns the outputs by name. A register or a
/// latch starts at 0.
pub(crate) fn eval(b: &Built, ins: &[(&str, u128)], dc: Dc) -> BTreeMap<String, u128> {
    eval_state(b, ins, dc, &Storage::new()).0
}

/// Evaluates the module for one clock cycle: the outputs before the clock edge, and the state
/// after it. A register shows its state, or its reset value while an asynchronous reset is
/// active; at the edge it takes its input, or its reset value while a reset is active, or its
/// state while its enable is 0. A latch shows its input while its enable is 1, else its state.
pub(crate) fn eval_state(
    b: &Built,
    ins: &[(&str, u128)],
    dc: Dc,
    state: &Storage,
) -> (BTreeMap<String, u128>, Storage) {
    eval_module(&b.ir, b.m, ins, dc, state)
}

/// Evaluates module `m` of `ir`; an `inst` evaluates its callee, which has no state.
fn eval_module(
    ir: &WordIr,
    m: WModuleId,
    ins: &[(&str, u128)],
    dc: Dc,
    state: &Storage,
) -> (BTreeMap<String, u128>, Storage) {
    let mut val = vec![0u128; ir.value_count() as usize];
    let mut out = BTreeMap::new();
    let mut next = Storage::new();
    let mut regs: Vec<sc_word::OpId> = Vec::new();
    for op in order(ir, m) {
        let args: Vec<ValueId> = ir.op_args(op);
        let a = |i: usize| val[args[i].raw() as usize];
        let wa = |i: usize| ir.value_width(args[i]);
        let rs = ir.op_results(op);
        let w = if rs.is_empty() {
            0
        } else {
            ir.value_width(ValueId::new(rs.start))
        };
        assert!(w <= 128, "the interpreter holds 128 bits");
        let attr = ir.op_attr(op);
        let m = mask(w);
        let r: Option<u128> = match ir.op_kind(op) {
            OpKind::Input => {
                let name = ir.str(StrId::new(attr[0]));
                let v = ins
                    .iter()
                    .find(|(n, _)| *n == name)
                    .unwrap_or_else(|| panic!("no value for input {name}"));
                Some(v.1 & m)
            }
            OpKind::Output => {
                out.insert(ir.str(StrId::new(attr[0])).to_owned(), a(0));
                None
            }
            OpKind::Const => {
                let bits = ir.const_bits(op);
                let mut v = 0u128;
                for (i, wd) in bits.words().iter().enumerate() {
                    v |= u128::from(*wd) << (32 * i);
                }
                Some(v)
            }
            OpKind::DontCare => Some(if dc == Dc::Ones { m } else { 0 }),
            OpKind::Add => Some(
                args.iter()
                    .fold(0u128, |s, v| s.wrapping_add(val[v.raw() as usize]))
                    & m,
            ),
            OpKind::Sub => Some(a(0).wrapping_sub(a(1)) & m),
            OpKind::Mul => Some(a(0).wrapping_mul(a(1)) & m),
            OpKind::DivU | OpKind::ModU => Some(if a(1) == 0 {
                if dc == Dc::Ones { m } else { 0 }
            } else if ir.op_kind(op) == OpKind::DivU {
                a(0) / a(1)
            } else {
                a(0) % a(1)
            }),
            OpKind::DivS | OpKind::ModS => Some(if a(1) == 0 {
                if dc == Dc::Ones { m } else { 0 }
            } else {
                let (x, y) = (sx(a(0), w), sx(a(1), w));
                let r = if ir.op_kind(op) == OpKind::DivS {
                    x.wrapping_div(y)
                } else {
                    x.wrapping_rem(y)
                };
                (r as u128) & m
            }),
            OpKind::Neg => Some(a(0).wrapping_neg() & m),
            OpKind::And => Some(args.iter().fold(m, |s, v| s & val[v.raw() as usize])),
            OpKind::Or => Some(args.iter().fold(0, |s, v| s | val[v.raw() as usize])),
            OpKind::Xor => Some(args.iter().fold(0, |s, v| s ^ val[v.raw() as usize])),
            OpKind::Not => Some(!a(0) & m),
            OpKind::AndR => Some(u128::from(a(0) == mask(wa(0)))),
            OpKind::OrR => Some(u128::from(a(0) != 0)),
            OpKind::XorR => Some(u128::from(a(0).count_ones() % 2 == 1)),
            OpKind::Icmp => {
                let (x, y, ww) = (a(0), a(1), wa(0));
                let (sxv, syv) = (sx(x, ww), sx(y, ww));
                let p = Pred::from_code(attr[0]).unwrap();
                Some(u128::from(match p {
                    Pred::Eq => x == y,
                    Pred::Ne => x != y,
                    Pred::Ult => x < y,
                    Pred::Ule => x <= y,
                    Pred::Ugt => x > y,
                    Pred::Uge => x >= y,
                    Pred::Slt => sxv < syv,
                    Pred::Sle => sxv <= syv,
                    Pred::Sgt => sxv > syv,
                    Pred::Sge => sxv >= syv,
                }))
            }
            OpKind::Shl => Some(if a(1) >= u128::from(w) {
                0
            } else {
                (a(0) << a(1)) & m
            }),
            OpKind::ShrU => Some(if a(1) >= u128::from(w) {
                0
            } else {
                a(0) >> a(1)
            }),
            OpKind::ShrS => {
                let s = sx(a(0), w);
                let sh = if a(1) >= u128::from(w) {
                    w.min(127)
                } else {
                    a(1) as u32
                };
                Some(((s >> sh) as u128) & m)
            }
            OpKind::Slice => Some((a(0) >> attr[0]) & m),
            OpKind::Concat => {
                let mut v = 0u128;
                for (i, x) in args.iter().enumerate() {
                    v = (v << wa(i)) | val[x.raw() as usize];
                }
                Some(v)
            }
            OpKind::Replicate => {
                let mut v = 0u128;
                for _ in 0..attr[0] {
                    v = (v << wa(0)) | a(0);
                }
                Some(v)
            }
            OpKind::Zext => Some(a(0)),
            OpKind::Sext => Some((sx(a(0), wa(0)) as u128) & m),
            OpKind::Mux => Some(if a(0) == 1 { a(1) } else { a(2) }),
            // `en ? data : dontcare`.
            OpKind::Tristate => Some(if a(0) == 1 {
                a(1)
            } else if dc == Dc::Ones {
                m
            } else {
                0
            }),
            OpKind::OnehotMux => Some(
                (1..args.len())
                    .filter(|i| a(0) >> (i - 1) & 1 == 1)
                    .fold(0, |s, i| s | a(i)),
            ),
            OpKind::Latch => {
                let held = state.get(&op.raw()).copied().unwrap_or(0);
                let v = if a(0) == 1 { a(1) } else { held };
                next.insert(op.raw(), v);
                Some(v)
            }
            OpKind::Reg => {
                // The operands are not evaluated yet: the output is the state, or the reset.
                let held = state.get(&op.raw()).copied().unwrap_or(0);
                regs.push(op);
                if attr[0] & 4 != 0 && a(args.len() - 2) == 1 {
                    Some(a(args.len() - 1))
                } else {
                    Some(held)
                }
            }
            OpKind::Inst => {
                // The callee's inputs take the arguments in order; its outputs are the results.
                let callee = WModuleId::new(attr[0]);
                let names: Vec<String> = ir
                    .ops_of(callee)
                    .into_iter()
                    .filter(|o| ir.op_kind(*o) == OpKind::Input)
                    .map(|o| ir.str(StrId::new(ir.op_attr(o)[0])).to_owned())
                    .collect();
                let given: Vec<(&str, u128)> = names
                    .iter()
                    .zip(&args)
                    .map(|(n, a)| (n.as_str(), val[a.raw() as usize]))
                    .collect();
                let (outs, _) = eval_module(ir, callee, &given, dc, &Storage::new());
                let order_out = ir
                    .ops_of(callee)
                    .into_iter()
                    .filter(|o| ir.op_kind(*o) == OpKind::Output)
                    .map(|o| ir.str(StrId::new(ir.op_attr(o)[0])).to_owned());
                for (k, n) in order_out.enumerate() {
                    val[rs.start as usize + k] = outs[&n];
                }
                None
            }
            k @ OpKind::ClockGate => panic!("the interpreter does not know {}", k.name()),
        };
        if let Some(r) = r {
            val[rs.start as usize] = r;
        }
    }
    // The clock edge.
    for op in regs {
        let args = ir.op_args(op);
        let flags = ir.op_attr(op)[0];
        let at = |i: usize| val[args[i].raw() as usize];
        let held = state.get(&op.raw()).copied().unwrap_or(0);
        let mut after = at(1);
        let mut i = 2;
        if flags & 1 != 0 {
            if at(i) == 0 {
                after = held;
            }
            i += 1;
        }
        if flags & 2 != 0 && at(i) == 1 {
            after = at(i + 1);
        }
        let w = ir.value_width(ValueId::new(ir.op_results(op).start));
        next.insert(op.raw(), after & mask(w));
    }
    (out, next)
}

/// Sign-extends a value of width `w` to an `i128`.
pub(crate) fn signed(v: u128, w: u32) -> i128 {
    sx(v, w)
}
