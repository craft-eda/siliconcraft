//! Test support: a harness that lowers the continuous assignments of one module to output
//! ports, and evaluates the Word IR that it builds with `craft_word::Evaluator`, the one Word IR
//! interpreter.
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

use craft_api::diag::Diagnostic;
use craft_db::Design;
use craft_word::{Bits, OpId, OpKind, StrId, Val, ValueId, VerifyOptions, WModuleId, WordIr};

use super::{Cx, LowerOptions, Reads, expr::expr, lower};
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
        craft_word::print(&self.ir, &Design::new())
    }

    /// The ops of a kind, in ID order.
    pub fn ops(&self, kind: OpKind) -> Vec<craft_word::OpId> {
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
        let v = *self
            .values
            .get(&var)
            .unwrap_or_else(|| panic!("variable {var} is not an input of the harness"));
        if lo == 0 && cx.ir.value_width(v) == width {
            return Ok(v);
        }
        let file = super::file_path(cx.ex, span);
        let op = cx.ir.add_op(
            cx.m,
            craft_word::OpSpec::Extract {
                a: v,
                low: lo,
                width,
            },
            None,
            Some(craft_word::SrcSpan {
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
                craft_word::OpSpec::Input {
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
            panic!("the harness needs a variable target");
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
            known_expr: std::collections::BTreeMap::new(),
            roots: std::collections::BTreeMap::new(),
            kept: std::collections::BTreeSet::new(),
            x_reads: 0,
            array_casts: Vec::new(),
            mems: super::memory::Mems::default(),
        };
        let v = expr(&mut cx, &mut inputs, a.rhs).map_err(|d| vec![d])?;
        ir.add_op(
            m,
            craft_word::OpSpec::Output {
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
    let report = craft_word::verify(&ir, &design.dp_regions, &VerifyOptions::structural(0));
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

/// What the harness reads for a don't-care bit of an output or of the state.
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

/// `v` as a value of `w` bits.
fn to_bits(w: u32, v: u128) -> Bits {
    assert!(w <= 128, "the harness holds 128 bits");
    let words: Vec<u32> = (0..4).map(|i| (v >> (32 * i)) as u32).collect();
    Bits::from_words(w, &words[..(w as usize).div_ceil(32)]).unwrap()
}

fn from_bits(b: &Bits) -> u128 {
    assert!(b.width() <= 128, "the harness holds 128 bits");
    b.words()
        .iter()
        .enumerate()
        .fold(0, |v, (i, w)| v | u128::from(*w) << (32 * i))
}

/// A value with its don't-care bits read as `dc`.
fn fill(v: &Val, dc: Dc) -> u128 {
    let bits = from_bits(&v.bits);
    if dc == Dc::Ones {
        bits | (!from_bits(&v.care) & mask(v.bits.width()))
    } else {
        bits
    }
}

fn find(vals: &[(ValueId, Val)], v: ValueId) -> &Val {
    &vals[vals.binary_search_by_key(&v, |(k, _)| *k).unwrap()].1
}

/// `vals` with the value of `v` replaced by the known `x`.
fn with(vals: &[(ValueId, Val)], v: ValueId, x: u128) -> Vec<(ValueId, Val)> {
    let mut out = vals.to_vec();
    let i = out.binary_search_by_key(&v, |(k, _)| *k).unwrap();
    out[i].1 = Val::known(to_bits(out[i].1.bits.width(), x));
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
/// active; at the edge it takes `craft_word::reg_next`. A latch shows `craft_word::latch_next`.
pub(crate) fn eval_state(
    b: &Built,
    ins: &[(&str, u128)],
    dc: Dc,
    state: &Storage,
) -> (BTreeMap<String, u128>, Storage) {
    eval_module(&b.ir, b.m, ins, dc, state)
}

/// Evaluates module `m` of `ir` with `craft_word::Evaluator`. The free values are the inputs, the
/// shown values of registers and latches, and the outputs of instances, whose callees the harness
/// evaluates on the arguments, without state. They are found by repeating the evaluation until
/// no free value changes.
fn eval_module(
    ir: &WordIr,
    m: WModuleId,
    ins: &[(&str, u128)],
    dc: Dc,
    state: &Storage,
) -> (BTreeMap<String, u128>, Storage) {
    let ops = ir.ops_of(m);
    let result = |op: OpId| ValueId::new(ir.op_results(op).start);
    let mut free: BTreeMap<ValueId, u128> = BTreeMap::new();
    let mut sources = 0usize;
    for op in &ops {
        let held = state.get(&op.raw()).copied().unwrap_or(0);
        match ir.op_kind(*op) {
            OpKind::Input => {
                let name = ir.str(StrId::new(ir.op_attr(*op)[0]));
                let v = ins
                    .iter()
                    .find(|(n, _)| *n == name)
                    .unwrap_or_else(|| panic!("no value for input {name}"));
                let w = ir.value_width(result(*op));
                free.insert(result(*op), v.1 & mask(w));
            }
            OpKind::Reg | OpKind::Latch => {
                free.insert(result(*op), held);
                sources += ir.value_width(result(*op)) as usize;
            }
            OpKind::Inst => {
                for v in ir.op_results(*op) {
                    free.insert(ValueId::new(v), 0);
                    sources += ir.value_width(ValueId::new(v)) as usize;
                }
            }
            k @ OpKind::ClockGate => panic!("the harness does not know {}", k.name()),
            _ => {}
        }
    }
    let evaluator = craft_word::Evaluator::new(ir, m)
        .unwrap_or_else(|d| panic!("the evaluator refuses the module: {d:?}"));
    let mut rounds = 0;
    let vals = loop {
        let given: Vec<(ValueId, Bits)> = free
            .iter()
            .map(|(v, x)| (*v, to_bits(ir.value_width(*v), *x)))
            .collect();
        let vals = evaluator
            .eval(&given)
            .unwrap_or_else(|d| panic!("the evaluator refuses the values: {d:?}"));
        let mut again = free.clone();
        for op in &ops {
            let held = state.get(&op.raw()).copied().unwrap_or(0);
            match ir.op_kind(*op) {
                OpKind::Reg => {
                    let args = ir.op_args(*op);
                    let flags = ir.op_attr(*op)[0];
                    let shown =
                        if flags & 4 != 0 && fill(find(&vals, args[args.len() - 2]), dc) == 1 {
                            fill(&craft_word::reg_next(ir, *op, &vals).unwrap(), dc)
                        } else {
                            held
                        };
                    again.insert(result(*op), shown);
                }
                OpKind::Latch => {
                    let at_held = with(&vals, result(*op), held);
                    let shown = fill(&craft_word::latch_next(ir, *op, &at_held).unwrap(), dc);
                    again.insert(result(*op), shown);
                }
                OpKind::Inst => {
                    // The callee's inputs take the arguments in order; its outputs are the
                    // results.
                    let callee = WModuleId::new(ir.op_attr(*op)[0]);
                    let names: Vec<String> = ir
                        .ops_of(callee)
                        .into_iter()
                        .filter(|o| ir.op_kind(*o) == OpKind::Input)
                        .map(|o| ir.str(StrId::new(ir.op_attr(o)[0])).to_owned())
                        .collect();
                    let given: Vec<(&str, u128)> = names
                        .iter()
                        .zip(ir.op_args(*op))
                        .map(|(n, a)| (n.as_str(), fill(find(&vals, a), dc)))
                        .collect();
                    let (outs, _) = eval_module(ir, callee, &given, dc, &Storage::new());
                    let order_out = ir
                        .ops_of(callee)
                        .into_iter()
                        .filter(|o| ir.op_kind(*o) == OpKind::Output)
                        .map(|o| ir.str(StrId::new(ir.op_attr(o)[0])).to_owned());
                    for (k, n) in order_out.enumerate() {
                        let v = ValueId::new(ir.op_results(*op).start + k as u32);
                        again.insert(v, outs[&n]);
                    }
                }
                _ => {}
            }
        }
        if again == free {
            break vals;
        }
        rounds += 1;
        // Each round settles at least one more bit of the free values: they follow each other
        // through the logic without a cycle, and a path may pass one instance several times.
        assert!(rounds <= sources + 1, "the free values do not settle");
        free = again;
    };
    let mut out = BTreeMap::new();
    let mut next = Storage::new();
    for op in &ops {
        let held = state.get(&op.raw()).copied().unwrap_or(0);
        match ir.op_kind(*op) {
            OpKind::Output => {
                let v = find(&vals, ir.op_args(*op)[0]);
                let name = ir.str(StrId::new(ir.op_attr(*op)[0])).to_owned();
                out.insert(name, fill(v, dc));
            }
            OpKind::Reg => {
                let at_held = with(&vals, result(*op), held);
                next.insert(
                    op.raw(),
                    fill(&craft_word::reg_next(ir, *op, &at_held).unwrap(), dc),
                );
            }
            OpKind::Latch => {
                next.insert(op.raw(), free[&result(*op)]);
            }
            _ => {}
        }
    }
    (out, next)
}

/// Sign-extends a value of width `w` to an `i128`.
pub(crate) fn signed(v: u128, w: u32) -> i128 {
    sx(v, w)
}
