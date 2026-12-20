//! `expand_mul`: the form of a product by a constant, chosen by the count of gates.
//!
//! The pass runs in the stage `lower` after `csa_merge` and before `Lower`. `lower` makes every
//! `mul` by a constant one counter tree over the canonical signed digits of the constant (the
//! general form). A product that `csa_merge` left alone (a lone `mul`) may be cheaper as Word
//! ops, which `lower` makes of one fixed form each, so the choice is a pass:
//!
//! - one positive digit `2^k` is `shl(x, k)` (`x` for `k = 0`): no gate, never more than the tree;
//! - one negative digit is `neg(shl(x, k))`;
//! - two digits (not both negative) are `add(shl(x, k1), shl(x, k2))` or `sub(shl(x, k1),
//!   shl(x, k2))`;
//! - every other constant (no digit, three or more, two negative) stays the `mul`, the tree.
//!
//! The count model is the gate count of each form built for the product: the AND nodes of the
//! form in a scratch lowering of `x`, `c.len()` free bits, with the builders of the lowering
//! itself (`lower::const_form_gates`: `adder` for the three Word ops, `mul_const` for the tree), so
//! the count is the one `lower` makes for the same ops with an `x` of free bits. It does not
//! see the bits of `x` that are constant or shared; those only make both forms smaller. The form
//! of fewer gates wins; a tie goes to the Word ops (the plain form). No threshold and no knob.
//!
//! Cost and parallelism: one read-only scan of each module in parallel (`try_map_costed`, costed
//! by the op count); each distinct constant (width and digits) is counted once for each module,
//! two scratch lowerings of `O(w log w)` gates each, so the work is that of the products the
//! module has, never of the design. The edits are serial and edit-sized: new ops for each changed
//! product, one `replace_uses_map`, `kill_ops` and `reorder_module` for each module that has one
//! (O(module), run only when a product changes). The Word IR is cloned once. Peak memory is one
//! plan and one scratch lowering for each module in flight. The output is the same at any thread
//! count: plans follow op order and every map is a `BTreeMap`.
//!
//! The new ops carry the region tag of the `mul`. The golden side of `synth.check` does not run
//! the pass: it lowers the `mul` as the tree, and the comparison is by function.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::id::DpRegionId;
use sc_kernel::{Env, try_map_costed};
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use sc_word::{Bits, OpId, OpKind, OpSpec, Stage, ValueId, WModuleId, WordIr, check_stage};

use crate::codes::SYN1729;
use crate::lower::{ConstForm, const_digits, const_form_gates};
use crate::word::WordSubject;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MulFault {
    /// A shift is one position too high.
    WrongShift,
    /// A `sub` is an `add`.
    SubAsAdd,
    /// A `neg` of the shifted value is the shifted value.
    NegDropped,
    /// The form of more gates is taken.
    FlipChoice,
    /// The ops made do not carry the region tag of the `mul`.
    DropTag,
    /// The old `mul` stays and keeps its readers.
    KeepOld,
}

impl MulFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [MulFault] = &[
        MulFault::WrongShift,
        MulFault::SubAsAdd,
        MulFault::NegDropped,
        MulFault::FlipChoice,
        MulFault::DropTag,
        MulFault::KeepOld,
    ];

    /// The name after `expand_mul.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            MulFault::WrongShift => "wrong_shift",
            MulFault::SubAsAdd => "sub_as_add",
            MulFault::NegDropped => "neg_dropped",
            MulFault::FlipChoice => "flip_choice",
            MulFault::DropTag => "drop_tag",
            MulFault::KeepOld => "keep_old",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<MulFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the last run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MulCounts {
    /// Products that became a shift (or the value itself).
    pub shifts: u32,
    /// Products that became a `neg`.
    pub negs: u32,
    /// Products that became an `add` or a `sub`.
    pub adders: u32,
    /// Products that stayed the tree.
    pub trees: u32,
}

/// The pass.
#[derive(Debug, Default)]
pub struct ExpandMul {
    /// A fault for the tests.
    pub fault: Option<MulFault>,
    /// What the last run did.
    pub counts: MulCounts,
}

/// The form of the product with the constant `bits`: `None` is the tree.
///
/// Ties go to the Word ops. With `flip` the form of more gates is taken (the fault of the tests).
#[must_use]
pub fn choose(bits: &[bool], flip: bool) -> Option<ConstForm> {
    let form = ConstForm::of_digits(&const_digits(bits))?;
    if let ConstForm::Shift(_) = form {
        // No gate: never more than the tree.
        return if flip { None } else { Some(form) };
    }
    let (forms, tree) = (
        const_form_gates(bits, Some(form)),
        const_form_gates(bits, None),
    );
    ((forms <= tree) != flip).then_some(form)
}

/// One product that becomes Word ops.
#[derive(Debug)]
struct Plan {
    op: OpId,
    result: ValueId,
    x: ValueId,
    form: ConstForm,
    tag: Option<DpRegionId>,
    /// The constant operand.
    konst: ValueId,
}

fn result(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// The value of a `const` op as bits at its own width.
fn const_bits(ir: &WordIr, v: ValueId) -> Option<Vec<bool>> {
    let op = ir.value_op(v);
    if ir.op_kind(op) != OpKind::Const {
        return None;
    }
    let bits = ir.const_bits(op);
    Some((0..ir.value_width(v)).map(|i| bits.bit(i)).collect())
}

fn plan_module(ir: &WordIr, m: WModuleId, fault: Option<MulFault>) -> (Vec<Plan>, u32) {
    let mut plans = Vec::new();
    let mut trees = 0;
    let mut cache: BTreeMap<(usize, ConstForm), bool> = BTreeMap::new();
    let flip = fault == Some(MulFault::FlipChoice);
    for op in ir.ops_of(m) {
        if ir.op_kind(op) != OpKind::Mul {
            continue;
        }
        let args = ir.op_args(op);
        if args.len() != 2 {
            continue;
        }
        let (x, konst, bits) = match (const_bits(ir, args[0]), const_bits(ir, args[1])) {
            (_, Some(b)) => (args[0], args[1], b),
            (Some(b), None) => (args[1], args[0], b),
            (None, None) => continue,
        };
        let digits = const_digits(&bits);
        let Some(form) = ConstForm::of_digits(&digits) else {
            trees += 1;
            continue;
        };
        let w = bits.len();
        let take = *cache
            .entry((w, form))
            .or_insert_with(|| choose(&bits, flip).is_some());
        if !take {
            trees += 1;
            continue;
        }
        plans.push(Plan {
            op,
            result: result(ir, op),
            x,
            form,
            tag: ir.op_dp_region(op),
            konst,
        });
    }
    (plans, trees)
}

/// The ops made so far in one module, so that equal ones are made once.
#[derive(Default)]
struct Built {
    amounts: BTreeMap<usize, ValueId>,
    shifts: BTreeMap<(ValueId, usize), ValueId>,
}

impl Built {
    /// `x << k` (`x` for `k = 0`).
    #[allow(
        clippy::many_single_char_names,
        reason = "m is the module, x the value, k the shift"
    )]
    fn shifted(
        &mut self,
        out: &mut WordIr,
        m: WModuleId,
        (x, k): (ValueId, usize),
        tag: Option<DpRegionId>,
    ) -> Result<ValueId, Diagnostic> {
        if k == 0 {
            return Ok(x);
        }
        if let Some(v) = self.shifts.get(&(x, k)) {
            return Ok(*v);
        }
        let amount = if let Some(a) = self.amounts.get(&k) {
            *a
        } else {
            // `shl` takes operands of one width.
            let bits = Bits::from_u64(out.value_width(x), k as u64)?;
            let o = out.add_op(m, OpSpec::Const(&bits), None, None)?;
            let a = result(out, o);
            self.amounts.insert(k, a);
            a
        };
        let o = out.add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Shl,
                args: &[x, amount],
            },
            tag,
            None,
        )?;
        let v = result(out, o);
        self.shifts.insert((x, k), v);
        Ok(v)
    }
}

#[allow(
    clippy::many_single_char_names,
    reason = "m is the module, b the cache, p a plan, y and c values"
)]
fn apply_module(
    out: &mut WordIr,
    m: WModuleId,
    plans: &[Plan],
    fault: Option<MulFault>,
) -> Result<MulCounts, Diagnostic> {
    let mut counts = MulCounts::default();
    let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let mut dead: Vec<OpId> = Vec::new();
    let mut b = Built::default();
    let bump = usize::from(fault == Some(MulFault::WrongShift));
    for p in plans {
        let tag = if fault == Some(MulFault::DropTag) {
            None
        } else {
            p.tag
        };
        let mut shl = |out: &mut WordIr, k: usize| b.shifted(out, m, (p.x, k + bump), tag);
        let binary = |out: &mut WordIr, kind: OpKind, a: ValueId, c: ValueId| {
            let o = out.add_op(
                m,
                OpSpec::Nary {
                    kind,
                    args: &[a, c],
                },
                tag,
                None,
            )?;
            Ok::<_, Diagnostic>(result(out, o))
        };
        let v = match p.form {
            ConstForm::Shift(k) => {
                counts.shifts += 1;
                shl(out, k)?
            }
            ConstForm::Neg(k) => {
                counts.negs += 1;
                let y = shl(out, k)?;
                if fault == Some(MulFault::NegDropped) {
                    y
                } else {
                    let o = out.add_op(
                        m,
                        OpSpec::Nary {
                            kind: OpKind::Neg,
                            args: &[y],
                        },
                        tag,
                        None,
                    )?;
                    result(out, o)
                }
            }
            ConstForm::Add(k1, k2) => {
                counts.adders += 1;
                let (y1, y2) = (shl(out, k1)?, shl(out, k2)?);
                binary(out, OpKind::Add, y1, y2)?
            }
            ConstForm::Sub(k1, k2) => {
                counts.adders += 1;
                let (y1, y2) = (shl(out, k1)?, shl(out, k2)?);
                let kind = if fault == Some(MulFault::SubAsAdd) {
                    OpKind::Add
                } else {
                    OpKind::Sub
                };
                binary(out, kind, y1, y2)?
            }
        };
        map.insert(p.result, v);
        dead.push(p.op);
    }
    // The constants that only the replaced products read go with them.
    let mut readers: BTreeMap<ValueId, usize> = BTreeMap::new();
    for op in out.ops_of(m) {
        let mut args = out.op_args(op);
        args.sort_unstable();
        args.dedup();
        for a in args {
            *readers.entry(a).or_default() += 1;
        }
    }
    let mut own: BTreeMap<ValueId, usize> = BTreeMap::new();
    for p in plans {
        *own.entry(p.konst).or_default() += 1;
    }
    let konsts: BTreeSet<OpId> = own
        .iter()
        .filter(|(c, n)| readers.get(c).copied().unwrap_or(0) == **n)
        .map(|(c, _)| out.value_op(*c))
        .collect();
    out.replace_uses_map(&map)?;
    if fault != Some(MulFault::KeepOld) {
        dead.extend(konsts);
        dead.sort_unstable();
        dead.dedup();
        out.kill_ops(&dead)?;
    }
    let order = out.topological_order(m);
    out.reorder_module(m, &order)?;
    Ok(counts)
}

fn refused(name: &str, d: &Diagnostic) -> Diagnostic {
    Diagnostic::new(SYN1729, format!("module {name}: an edit: {}", d.message))
}

impl ExpandMul {
    /// The pass without a fault.
    #[must_use]
    pub fn new() -> ExpandMul {
        ExpandMul::default()
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "expand_mul",
        "Choose a shift, one adder or the counter tree for each product by a constant",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_metrics(&["shifts", "negs", "adders", "trees"])
    .with_codes(&["SYN1729"])
    .with_facts(&[Fact::Word], &[], &[])
    .with_input_kinds(&["mul"])
    .with_after(&["csa_merge"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for ExpandMul {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.counts = MulCounts::default();
        if let Some(d) = check_stage(&subject.ir, Stage::ExpandShiftx)
            .into_iter()
            .next()
        {
            return Err(d);
        }
        let fault = self.fault;
        let ir = &subject.ir;
        let modules: Vec<WModuleId> = ir
            .modules()
            .into_iter()
            .filter(|m| !ir.is_library(*m))
            .collect();
        let plans = try_map_costed(
            &modules,
            |m| ir.ops_of(*m).len() as u64,
            |_, m| Ok::<_, Diagnostic>(plan_module(ir, *m, fault)),
        )?;
        let mut out = subject.ir.clone();
        let mut counts = MulCounts::default();
        for (m, (plan, trees)) in modules.iter().zip(plans) {
            counts.trees += trees;
            if plan.is_empty() {
                continue;
            }
            let name = out.module_name(*m).to_owned();
            let c = apply_module(&mut out, *m, &plan, fault).map_err(|d| refused(&name, &d))?;
            counts.shifts += c.shifts;
            counts.negs += c.negs;
            counts.adders += c.adders;
        }
        if let Some(d) = check_stage(&out, Stage::ExpandShiftx).into_iter().next() {
            return Err(d);
        }
        subject.ir = out;
        self.counts = counts;
        for (k, v) in [
            ("shifts", counts.shifts),
            ("negs", counts.negs),
            ("adders", counts.adders),
            ("trees", counts.trees),
        ] {
            env.events
                .metric(None, &format!("synth.expand_mul.{k}"), f64::from(v));
        }
        Ok(())
    }
}
