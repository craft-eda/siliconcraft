//! `predecode`: the equality tests of one value against constants (the outputs of a decoder)
//! share their field compares.
//!
//! The pass runs in the stage `lower` after `expand_shiftx`. The `eq(x, c)` ops of one value `x`
//! with two or more constants form a group (`craft_word::decoder_groups`). The count of gates
//! decides the form of a group: one AND tree of the bits for each constant (`m (n - 1)` two-input
//! gates for `m` constants of `n` bits) against a split of `x` into two or three fields, each
//! field compared once for each distinct field value (`f - 1` gates), and `j - 1` gates for
//! each constant to join its field compares (the predecoded decoder of Weste and Harris, CMOS VLSI
//! Design). Ties go to the plain form, which the pass leaves as it is. No threshold and no knob.
//!
//! A group with a split becomes, for each distinct constant `c`, one `and` of the field compares
//! `eq(extract(x, lo, fw), field value of c)`. The pass shares the field compares itself: one
//! `extract` for each field, one `const` and one `eq` for each distinct field value, and one
//! `and` for each distinct constant, so no later pass has to merge them. The old `eq` ops and the
//! constants that only they read are removed.
//!
//! Cost and parallelism: one read-only scan of each module in parallel (`try_map_costed`, costed
//! by the op count), then the edits one module after the other in module order, which is serial
//! and O(group) for each module that holds a split group (the new ops, one `replace_uses_map`,
//! `kill_ops` and one `reorder_module`, which gives the moved ops new IDs). The Word IR is cloned
//! once. Peak memory is one plan for each module in flight. The output is the same at any
//! thread count: plans follow op order and every map is a `BTreeMap`.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::{Env, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::{
    Bits, OpId, OpKind, OpSpec, Pred, Stage, ValueId, WModuleId, WordIr, check_stage,
    decoder_groups,
};

use crate::codes::SYN1727;
use crate::word::WordSubject;

/// A test-only fault of the pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PredecodeFault {
    /// The lowest bit of the first field has the wrong polarity.
    Polarity,
    /// The second field takes the low bits of the constant, not its own bits.
    SharedTerm,
    /// Every constant builds its own `extract`, field constant and field compare.
    NoShareFields,
    /// Two ops with one constant get one `and` each.
    NoShareConstants,
    /// A group whose plain form is not more expensive is split in two at its lowest bit.
    AlwaysSplit,
    /// The old `eq` ops stay.
    KeepOld,
}

impl PredecodeFault {
    /// Every fault, in a fixed order.
    pub const ALL: &'static [PredecodeFault] = &[
        PredecodeFault::Polarity,
        PredecodeFault::SharedTerm,
        PredecodeFault::NoShareFields,
        PredecodeFault::NoShareConstants,
        PredecodeFault::AlwaysSplit,
        PredecodeFault::KeepOld,
    ];

    /// The name after `predecode.` in a `MUTATE:` line.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PredecodeFault::Polarity => "polarity",
            PredecodeFault::SharedTerm => "shared_term",
            PredecodeFault::NoShareFields => "no_share_fields",
            PredecodeFault::NoShareConstants => "no_share_constants",
            PredecodeFault::AlwaysSplit => "always_split",
            PredecodeFault::KeepOld => "keep_old",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<PredecodeFault> {
        Self::ALL.iter().copied().find(|f| f.name() == name)
    }
}

/// What the last run did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PredecodeCounts {
    /// Groups that were split.
    pub groups: u32,
    /// `eq` ops that became a join of field compares.
    pub eqs: u32,
    /// Field compares that were built.
    pub fields: u32,
}

/// The pass.
#[derive(Debug, Default)]
pub struct Predecode {
    /// A fault for the tests.
    pub fault: Option<PredecodeFault>,
    /// What the last run did.
    pub counts: PredecodeCounts,
}

/// One group that is built through field compares.
#[derive(Debug)]
struct GroupPlan {
    x: ValueId,
    /// The fields `(low, width)` from the low bits up.
    split: Vec<(u32, u32)>,
    /// The ops of each distinct constant, in order of the constant.
    consts: BTreeMap<u64, Vec<OpId>>,
    /// The constants that only the ops of the group read: they go with the ops.
    dead: Vec<OpId>,
}

fn plan_module(ir: &WordIr, m: WModuleId, fault: Option<PredecodeFault>) -> Vec<GroupPlan> {
    let ops = ir.ops_of(m);
    let groups = decoder_groups(ir, &ops);
    let mut plans = Vec::new();
    let mut readers: Option<BTreeMap<ValueId, usize>> = None;
    for g in groups {
        let split = if g.shared() {
            g.split.clone()
        } else if fault == Some(PredecodeFault::AlwaysSplit) {
            vec![(0, 1), (1, g.width - 1)]
        } else {
            continue;
        };
        let readers = readers.get_or_insert_with(|| {
            let mut r: BTreeMap<ValueId, usize> = BTreeMap::new();
            for &op in &ops {
                let mut args = ir.op_args(op);
                args.sort_unstable();
                args.dedup();
                for a in args {
                    *r.entry(a).or_default() += 1;
                }
            }
            r
        });
        let mut consts: BTreeMap<u64, Vec<OpId>> = BTreeMap::new();
        let mut own: BTreeMap<ValueId, usize> = BTreeMap::new();
        for mem in &g.members {
            consts.entry(mem.value).or_default().push(mem.op);
            let args = ir.op_args(mem.op);
            let c = if mem.x_first { args[1] } else { args[0] };
            *own.entry(c).or_default() += 1;
        }
        let dead: BTreeSet<OpId> = own
            .iter()
            .filter(|(c, n)| readers.get(c).copied().unwrap_or(0) == **n)
            .map(|(c, _)| ir.value_op(*c))
            .collect();
        plans.push(GroupPlan {
            x: g.x,
            split,
            consts,
            dead: dead.into_iter().collect(),
        });
    }
    plans
}

/// The bits `lo .. lo + fw` of `value`.
fn field_value(value: u64, lo: u32, fw: u32) -> u64 {
    let shifted = value >> lo;
    if fw >= 64 {
        shifted
    } else {
        shifted & ((1u64 << fw) - 1)
    }
}

/// The ops made so far in one module, so that equal ones are made once.
#[derive(Default)]
struct Built {
    consts: BTreeMap<(u32, u64), ValueId>,
    extracts: BTreeMap<(ValueId, u32, u32), ValueId>,
    eqs: BTreeMap<(ValueId, u32, u32, u64), ValueId>,
    fields: u32,
}

fn result(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

impl Built {
    /// The compare of the field `(lo, fw)` of `x` with the value `fv`.
    #[allow(
        clippy::many_single_char_names,
        reason = "m is the module, x the value, o an op, e and c operands"
    )]
    fn field_eq(
        &mut self,
        out: &mut WordIr,
        m: WModuleId,
        (x, lo, fw): (ValueId, u32, u32),
        fv: u64,
        share: bool,
    ) -> Result<ValueId, Diagnostic> {
        let key = (x, lo, fw, fv);
        if share && let Some(t) = self.eqs.get(&key) {
            return Ok(*t);
        }
        let ek = (x, lo, fw);
        let ext = if let Some(e) = self.extracts.get(&ek).copied().filter(|_| share) {
            e
        } else {
            let spec = OpSpec::Extract {
                a: x,
                low: lo,
                width: fw,
            };
            let o = out.add_op(m, spec, None, None)?;
            let e = result(out, o);
            self.extracts.insert(ek, e);
            e
        };
        let ck = (fw, fv);
        let cst = if let Some(c) = self.consts.get(&ck).copied().filter(|_| share) {
            c
        } else {
            let bits = Bits::from_u64(fw, fv)?;
            let o = out.add_op(m, OpSpec::Const(&bits), None, None)?;
            let c = result(out, o);
            self.consts.insert(ck, c);
            c
        };
        let spec = OpSpec::Icmp {
            pred: Pred::Eq,
            a: ext,
            b: cst,
        };
        let o = out.add_op(m, spec, None, None)?;
        let t = result(out, o);
        self.eqs.insert(key, t);
        self.fields += 1;
        Ok(t)
    }
}

/// The edits of one module. Gives the counts.
fn apply_module(
    out: &mut WordIr,
    m: WModuleId,
    plans: &[GroupPlan],
    fault: Option<PredecodeFault>,
) -> Result<PredecodeCounts, Diagnostic> {
    let mut counts = PredecodeCounts::default();
    let mut map: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let mut dead: Vec<OpId> = Vec::new();
    let mut b = Built::default();
    let share = fault != Some(PredecodeFault::NoShareFields);
    for g in plans {
        counts.groups += 1;
        for (value, members) in &g.consts {
            let mut terms: Vec<ValueId> = Vec::with_capacity(g.split.len());
            for (fi, (lo, fw)) in g.split.iter().enumerate() {
                let mut fv = field_value(*value, *lo, *fw);
                if fault == Some(PredecodeFault::Polarity) && fi == 0 {
                    fv ^= 1;
                }
                if fault == Some(PredecodeFault::SharedTerm) && fi == 1 {
                    fv = field_value(*value, 0, *fw);
                }
                terms.push(b.field_eq(out, m, (g.x, *lo, *fw), fv, share)?);
            }
            let mut joined: Option<ValueId> = None;
            for op in members {
                let v = match joined {
                    Some(v) if fault != Some(PredecodeFault::NoShareConstants) => v,
                    _ => {
                        let o = out.add_op(
                            m,
                            OpSpec::Nary {
                                kind: OpKind::And,
                                args: &terms,
                            },
                            None,
                            None,
                        )?;
                        let v = result(out, o);
                        joined = Some(v);
                        v
                    }
                };
                map.insert(result(out, *op), v);
                counts.eqs += 1;
                dead.push(*op);
            }
        }
        dead.extend(g.dead.iter().copied());
    }
    counts.fields = b.fields;
    out.replace_uses_map(&map)?;
    if fault != Some(PredecodeFault::KeepOld) {
        dead.sort_unstable();
        dead.dedup();
        out.kill_ops(&dead)?;
    }
    let order = out.topological_order(m);
    out.reorder_module(m, &order)?;
    Ok(counts)
}

fn refused(name: &str, d: &Diagnostic) -> Diagnostic {
    Diagnostic::new(SYN1727, format!("module {name}: an edit: {}", d.message))
}

impl Predecode {
    /// The pass without a fault.
    #[must_use]
    pub fn new() -> Predecode {
        Predecode::default()
    }

    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "predecode",
        "Build the equality tests of a value with constants through shared field compares",
        IrKind::Word,
    )
    .with_parts(&[Fact::Word], &[Fact::Word])
    .with_knobs(&["synth", "run.self_check"])
    .with_metrics(&["groups", "eqs", "fields"])
    .with_codes(&["SYN1727"])
    .with_facts(&[Fact::Word], &[], &[])
    .with_input_kinds(&["icmp"])
    .with_after(&["expand_shiftx"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for Predecode {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.counts = PredecodeCounts::default();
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
        let mut counts = PredecodeCounts::default();
        for (m, plan) in modules.iter().zip(plans) {
            if plan.is_empty() {
                continue;
            }
            let name = out.module_name(*m).to_owned();
            let c = apply_module(&mut out, *m, &plan, fault).map_err(|d| refused(&name, &d))?;
            counts.groups += c.groups;
            counts.eqs += c.eqs;
            counts.fields += c.fields;
        }
        if let Some(d) = check_stage(&out, Stage::ExpandShiftx).into_iter().next() {
            return Err(d);
        }
        subject.ir = out;
        self.counts = counts;
        for (k, v) in [
            ("groups", counts.groups),
            ("eqs", counts.eqs),
            ("fields", counts.fields),
        ] {
            env.events
                .metric(None, &format!("synth.predecode.{k}"), f64::from(v));
        }
        Ok(())
    }
}
