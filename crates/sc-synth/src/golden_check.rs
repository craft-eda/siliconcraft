//! The check of the mechanical forms of the golden side of `synth.check`.
//!
//! The golden side builds `array_get` and `shiftx` with `mech`, the code the netlist side also
//! starts from, so a fault there would be in both sides and the comparison of the netlist with
//! the golden side would not see it. This check compares each form with the op as the Word IR
//! defines it, by a route that shares no builder with the form: the op itself (`array_create`
//! or `array_inject`-free array of the entries, `array_get`; or `shiftx`) in one scratch module,
//! the spliced form in another, both mapped by `craft_word_model::to_model` and mitered by
//! `craft_word_model::model::miter` (the op is the reference, and its free bits, an index past the
//! end or a start past the operand, are don't-care; the free values of the form are inputs both
//! sides may choose), and one SAT call for each bit of the op on the one solver that holds its
//! cone (`solve_groups`, shared with the row check of `sroa`), under `sat.inproc_conflicts`
//! (conflicts, never time). A difference is `SYN1718`; a call the budget stops is the warning
//! `SYN1719` and a count ([`GoldenExpandRefinement::take_open`]) that the golden side hands to
//! `synth.check`, which reports that many outputs as not proved: the netlist side is built by the
//! same code as the form, so an op that is not decided leaves the verdict open, never equal.
//!
//! Cost: the work of one op is its entries times their width (the miter has that many gates on
//! each side), the ops are independent, one parallel task for each op costed by the ops of its
//! form (`try_map_costed`, results in the order of the splice), and the peak memory is the miters
//! of the tasks in flight, threads times the largest op. The simulation of
//! [`WordRefinement`] runs after it, as in the other expand passes.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_kernel::{Env, Job, try_map_costed};
use craft_pass::{Check, Mismatch};
use craft_sat::{Budget, SatKnobs};
use craft_word::{Bits, OpKind, OpSpec, Pred, Ty, ValueId, WModuleId, WordIr};
use craft_word_model::model::miter::{MiterSpec, build};
use craft_word_model::model::rules::Rules;
use craft_word_model::model::seq::ClockSpec;

use crate::codes::{SYN1718, SYN1719};
use crate::expand_array_get::{CheckItem, ExpandEvidence, Spec, Src};
use crate::row_check::{Answer, show, solve_bad, sweep_bads};
use crate::word::{WordRefinement, WordSubject};

/// The check of the golden configuration of `expand_array_get` and `expand_shiftx`.
#[derive(Debug, Default)]
pub struct GoldenExpandRefinement {
    rest: Mutex<Vec<Diagnostic>>,
    open: AtomicU32,
}

impl GoldenExpandRefinement {
    /// The ops of the last run that the budget did not decide (`SYN1719`).
    pub fn take_open(&self) -> u32 {
        self.open.swap(0, Ordering::SeqCst)
    }

    /// The warnings of the last run (`SYN1719`).
    pub fn take_rest(&self) -> Vec<Diagnostic> {
        std::mem::take(
            &mut *self
                .rest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }
}

impl Check<WordSubject> for GoldenExpandRefinement {
    type Evidence = ExpandEvidence;

    fn check(
        &self,
        before: &WordSubject,
        after: &WordSubject,
        evidence: &ExpandEvidence,
        env: &Env,
        patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let sat = SatKnobs::from_values(&env.knobs)?;
        let budget = Budget::conflicts(u64::try_from(sat.inproc_conflicts).unwrap_or(1));
        let verdicts = try_map_costed(
            &evidence.items,
            |it| (it.out.ops().len() + it.out.leaves().len()) as u64 + 1,
            |_, it| prove_item(it, budget, &env.job),
        )?;
        let mut open = 0u32;
        let mut first = None;
        for (it, v) in evidence.items.iter().zip(verdicts) {
            if !v {
                open += 1;
                first.get_or_insert_with(|| format!("{} anchor {}", it.module, it.anchor));
            }
        }
        if open > 0 {
            self.open.fetch_add(open, Ordering::SeqCst);
            let what = evidence.items.first().map_or("ops", |i| i.what);
            self.rest
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(Diagnostic::new(
                    SYN1719,
                    format!(
                        "{open} {what} were not proved equal to their ops (the solver did not decide within `sat.inproc_conflicts`), the first {}",
                        first.unwrap_or_default()
                    ),
                ));
        }
        WordRefinement.check(before, after, &(), env, patterns)
    }
}

/// The name of the input for the leaf `raw`.
fn leaf_name(raw: u32) -> String {
    format!("v{raw}")
}

fn input(
    ir: &mut WordIr,
    m: WModuleId,
    inputs: &mut BTreeMap<String, ValueId>,
    name: &str,
    width: u32,
) -> Result<ValueId, Diagnostic> {
    if let Some(v) = inputs.get(name) {
        return Ok(*v);
    }
    let op = ir.add_op(m, OpSpec::Input { name, width }, None, None)?;
    let v = ValueId::new(ir.op_results(op).start);
    inputs.insert(name.to_owned(), v);
    Ok(v)
}

/// One scratch module under construction: its inputs by name.
struct Side {
    ir: WordIr,
    m: WModuleId,
    inputs: BTreeMap<String, ValueId>,
    widths: BTreeMap<String, u32>,
}

impl Side {
    fn new() -> Result<Side, Diagnostic> {
        let mut ir = WordIr::new();
        let m = ir.add_module("t")?;
        Ok(Side {
            ir,
            m,
            inputs: BTreeMap::new(),
            widths: BTreeMap::new(),
        })
    }

    fn input(&mut self, name: &str, width: u32) -> Result<ValueId, Diagnostic> {
        self.widths.insert(name.to_owned(), width);
        input(&mut self.ir, self.m, &mut self.inputs, name, width)
    }

    fn add(&mut self, spec: OpSpec<'_>) -> Result<ValueId, Diagnostic> {
        let op = self.ir.add_op(self.m, spec, None, None)?;
        Ok(ValueId::new(self.ir.op_results(op).start))
    }

    fn konst(&mut self, width: u32, v: u64) -> Result<ValueId, Diagnostic> {
        let bits = Bits::from_u64(width, v)?;
        self.add(OpSpec::Const(&bits))
    }
}

/// The index of a read or the start of an extract: the constant the form was built for, else the
/// input of the leaf.
fn index_value(
    s: &mut Side,
    value: (ValueId, u32),
    constant: Option<u64>,
) -> Result<ValueId, Diagnostic> {
    match constant {
        Some(c) => {
            let c = if value.1 >= 64 {
                c
            } else {
                c.min((1u64 << value.1) - 1)
            };
            s.konst(value.1, c)
        }
        None => s.input(&leaf_name(value.0.raw()), value.1),
    }
}

/// The op as the Word IR defines it, in a scratch module `t`, with its value.
fn spec_side(spec: &Spec) -> Result<(Side, ValueId), Diagnostic> {
    let mut s = Side::new()?;
    let value = match spec {
        Spec::Get {
            src,
            w,
            n,
            idx,
            const_index,
        } => {
            let arr = match src {
                Src::Elements(vs) => {
                    let mut args = Vec::with_capacity(vs.len());
                    for v in vs {
                        args.push(s.input(&leaf_name(v.raw()), *w)?);
                    }
                    s.add(OpSpec::ArrayCreate { args: &args })?
                }
                Src::Const(bits) => s.add(OpSpec::ConstArray { bits, elem: *w })?,
                Src::Int(v, width) => {
                    let x = s.input(&leaf_name(v.raw()), *width)?;
                    s.add(OpSpec::Bitcast {
                        a: x,
                        to: Ty::Array { len: *n, elem: *w },
                    })?
                }
            };
            let i = index_value(&mut s, *idx, *const_index)?;
            s.add(OpSpec::ArrayGet { a: arr, i })?
        }
        Spec::Shiftx {
            a,
            start,
            n,
            const_start,
        } => {
            let av = s.input(&leaf_name(a.0.raw()), a.1)?;
            let sv = index_value(&mut s, *start, *const_start)?;
            s.add(OpSpec::Shiftx {
                a: av,
                start: sv,
                width: *n,
            })?
        }
    };
    Ok((s, value))
}

/// The spliced form in a scratch module `t`: one input for each leaf, and one input for each free
/// value of the form (named by its anchor), which either side may choose.
#[allow(
    clippy::many_single_char_names,
    reason = "s the side, u a free value and w its width, x and y the words of its anchor"
)]
fn form_side(it: &CheckItem) -> Result<(Side, ValueId), Diagnostic> {
    let mut s = Side::new()?;
    let mut leaves = Vec::new();
    for (v, w) in it.out.leaves() {
        leaves.push(s.input(&leaf_name(v.raw()), *w)?);
    }
    let roots = it.out.splice(&mut s.ir, s.m, None, &leaves, None)?;
    let mut value = roots[0];
    let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    for op in s.ir.ops_of(s.m) {
        if s.ir.op_kind(op) != OpKind::Undef {
            continue;
        }
        let u = ValueId::new(s.ir.op_results(op).start);
        let w = s.ir.value_width(u);
        let name = s.ir.op_anchor(op).map_or_else(
            || format!("u{}", op.raw()),
            |a| {
                let [x, y] = a.words();
                format!("u{x}_{y}")
            },
        );
        map.insert(u, s.input(&name, w)?);
    }
    if !map.is_empty() {
        value = map.get(&value).copied().unwrap_or(value);
        s.ir.replace_uses_map(&map)?;
    }
    Ok((s, value))
}

/// The output `o` of a side: the value where the op is defined and 0 elsewhere. An index at or
/// above the number of entries and the bits of an extract at or above the operand are free in the
/// op, and the form chooses them as it likes, so only the defined part is compared (the guard is
/// the same on both sides).
fn finish(s: &mut Side, value: ValueId, spec: &Spec) -> Result<(), Diagnostic> {
    let out = match spec {
        Spec::Get {
            w,
            n,
            idx,
            const_index,
            ..
        } => {
            let (iw, n) = (idx.1, u64::from(*n));
            if iw < 64 && n >= (1u64 << iw) {
                value
            } else {
                let i = index_value(s, *idx, *const_index)?;
                let bound = s.konst(iw, n)?;
                let lt = s.add(OpSpec::Icmp {
                    pred: Pred::Ult,
                    a: i,
                    b: bound,
                })?;
                let zero = s.konst(*w, 0)?;
                s.add(OpSpec::Mux {
                    sel: lt,
                    t: value,
                    f: zero,
                })?
            }
        }
        Spec::Shiftx {
            a,
            start,
            n,
            const_start,
        } => {
            let st = index_value(s, *start, *const_start)?;
            let mut parts = Vec::with_capacity(*n as usize);
            for i in (0..*n).rev() {
                let bit = s.add(OpSpec::Extract {
                    a: value,
                    low: i,
                    width: 1,
                })?;
                let zero = s.konst(1, 0)?;
                // Bit `i` is defined where `start + i < width of the operand`.
                let part = if i >= a.1 {
                    zero
                } else {
                    let room = u64::from(a.1 - i);
                    if start.1 < 64 && room >= (1u64 << start.1) {
                        bit
                    } else {
                        let bound = s.konst(start.1, room)?;
                        let lt = s.add(OpSpec::Icmp {
                            pred: Pred::Ult,
                            a: st,
                            b: bound,
                        })?;
                        s.add(OpSpec::Mux {
                            sel: lt,
                            t: bit,
                            f: zero,
                        })?
                    }
                };
                parts.push(part);
            }
            if parts.len() == 1 {
                parts[0]
            } else {
                s.add(OpSpec::Nary {
                    kind: OpKind::Concat,
                    args: &parts,
                })?
            }
        }
    };
    s.add(OpSpec::Output {
        name: "o",
        value: out,
    })?;
    let order = s.ir.topological_order(s.m);
    s.ir.reorder_module(s.m, &order)?;
    Ok(())
}

/// Proves one op: `true` when decided equal, `false` when the budget stopped the solver.
///
/// # Errors
/// `SYN1718` when the form differs from the op.
fn prove_item(it: &CheckItem, budget: Budget, job: &Job) -> Result<bool, Diagnostic> {
    let Some(spec) = &it.spec else {
        return Ok(true);
    };
    let (mut spec_side, spec_value) = spec_side(spec)?;
    let (mut form_side, form_value) = form_side(it)?;
    finish(&mut spec_side, spec_value, spec)?;
    finish(&mut form_side, form_value, spec)?;
    // One set of inputs on both sides, whichever side reads each.
    for (name, w) in form_side.widths.clone() {
        if !spec_side.widths.contains_key(&name) {
            spec_side.input(&name, w)?;
        }
    }
    for (name, w) in spec_side.widths.clone() {
        if !form_side.widths.contains_key(&name) {
            form_side.input(&name, w)?;
        }
    }
    let (spec_ir, form_ir) = (spec_side.ir, form_side.ir);
    let map = |ir: &WordIr, what: &str| {
        craft_word_model::to_model(ir, "t").map_err(|ds| {
            Diagnostic::new(
                SYN1718,
                format!(
                    "module {} anchor {}: the model of the {what} is refused: {}",
                    it.module, it.anchor, ds[0].message
                ),
            )
        })
    };
    let (gold, imp) = (map(&spec_ir, "op")?, map(&form_ir, "form")?);
    let mspec = MiterSpec {
        clock: ClockSpec::None,
        resets: Vec::new(),
        reset_steps: 0,
        start_pairs: Vec::new(),
        constants: Vec::new(),
        ignored_outputs: Vec::new(),
        clock_pairs: None,
    };
    let miter = build(gold.model(), imp.model(), &mspec, &Rules::exact()).map_err(|ds| {
        Diagnostic::new(
            SYN1718,
            format!(
                "module {} anchor {}: the miter of the op and its form is refused: {}",
                it.module, it.anchor, ds[0].message
            ),
        )
    })?;
    let aig = miter.model;
    let names: BTreeMap<u32, String> = aig.inputs().map(|(n, v)| (v, n.to_owned())).collect();
    let bads: Vec<_> = aig.bads().iter().map(|(_, l)| *l).collect();
    if bads.is_empty() {
        return Ok(true);
    }
    let rest: Vec<_> = if budget.conflicts != Some(0) && bads.len() >= 16 {
        let conflicts = budget.conflicts.unwrap_or(u64::MAX);
        let (proved, _) = sweep_bads(&aig, &[bads.as_slice()], conflicts, job)?;
        bads.iter()
            .zip(&proved[0])
            .filter(|(_, p)| !**p)
            .map(|(l, _)| *l)
            .collect()
    } else {
        bads
    };
    let ans = if rest.is_empty() {
        Answer::Proved
    } else {
        solve_bad(&aig, &names, &rest, budget, job, true)?
    };
    match ans {
        Answer::Proved => Ok(true),
        Answer::Open => Ok(false),
        Answer::Differs(assign) => Err(Diagnostic::new(
            SYN1718,
            format!(
                "module {} anchor {}: the mechanical form differs from the op for the inputs {}",
                it.module,
                it.anchor,
                show(&assign)
            ),
        )),
    }
}
