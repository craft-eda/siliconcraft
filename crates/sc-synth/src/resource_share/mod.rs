//! Sharing of mutually exclusive operators: a Word IR pass.
//!
//! Two ops of one kind (`add`, `sub`, `mul`, the divisions, the shifts, `icmp`) that are never
//! observed in the same cycle become one op on operands that a select chooses between, which
//! is the resource sharing of Raje and Bergamaschi (1997) and the `share` pass of Yosys.
//! Exclusion is proved, never assumed: the activation condition of each op (`cond.rs`) is
//! computed conservatively from the mux trees that lead to what the module shows, and a SAT
//! call within `sat.inproc_conflicts` conflicts (`prove.rs`) shows that two conditions are never
//! true together. An open answer shares nothing.
//!
//! - Compares. A signed compare of operands that an `ult` in the module has too becomes the
//!   sign bits and that `ult` (`signed.rs`): one carry chain for both orders (Warren, Hacker's Delight).
//! - Loops. Sharing makes the shared op read the operands of every member and the select
//!   atoms. No member may reach another member or an atom of a condition (and the merges of one
//!   run are tracked on a contracted graph, so two shares cannot close a loop together), and a
//!   later share may not read an atom downstream of an earlier one, whose value differs where
//!   it is not observed. A search that runs out of its work bound refuses the share.
//! - Marks. Members merge only with equal datapath region tags, widths, kinds and attributes.
//!   The shared op is the lowest member and keeps its tag, so the stage `lower` makes one region
//!   record for it; the operand muxes are no arithmetic. Array reads and state ops are never
//!   touched.
//! - Area. A share is made only when the estimated area falls (`cost.rs`): the cost of the ops
//!   that go, less the operand muxes and the gates of the selects.
//! - Free values. The shared op computes the same function of the chosen operands as the member
//!   it replaces, so a free value (a division by zero) of the shared op is the free value of
//!   the member that is observed; the module refines the module before.
//! - Cost and parallelism. Each module is analysed on its own, in parallel, costed by its op
//!   count (`try_map_costed`), with a child job and its own solver; the plans are applied one
//!   module after the other in module order (serial, edit-sized), and a module that got a share
//!   is put in order again (`reorder_module`). Peak memory is one graph, one formula arena and
//!   one solver per thread, so threads times the largest module. The result does not depend
//!   on the thread count: every table is ordered by node, and no step reads a clock.

#![allow(
    clippy::many_single_char_names,
    reason = "a, b are operands, s a select, t the true literal, c a condition, m a module"
)]

mod cluster;
mod cond;
mod cost;
mod graph;
mod prove;
mod signed;

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_kernel::{Env, Job, try_map_costed};
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};
use craft_word::{OpId, OpSpec, ValueId, WModuleId, WordIr};

use crate::word::WordSubject;
use cond::{Cond, CondId};

/// A test-only fault of the pass, one for each rule that keeps a share sound or a decision that
/// the cases show. No flow sets one; the cases name them as `resource_share.<name>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShareFault {
    /// Two conditions that the solver shows can hold together are shared anyway.
    OverlapShares,
    /// The loop check of a share is left out.
    NoLoopCheck,
    /// A share may read a select that an earlier share changed.
    NoTaintCheck,
    /// The area gate is left out.
    NoGainCheck,
    /// The region tag is not part of what ops must share.
    KeyIgnoresTag,
    /// The width is not part of what ops must share.
    KeyIgnoresWidth,
    /// An op of an addend tree may be split by an operand mux.
    SplitsAddendTree,
    /// A read by an output does not make an op active when something else reads it too.
    OutputNotObserved,
    /// An arm beside a `undef` arm is active under its select only.
    UndefArmConditional,
    /// The second arm of a `mux` is active under the select and the first under its complement.
    SwappedArm,
    /// The operand muxes take their arms the wrong way round.
    SwappedOperands,
    /// A signed compare reads the sign bit of one operand only.
    SignedDropsSign,
    /// A read by a write port does not make an op active when something else reads it too.
    WritePortNotObserved,
    /// A read by a latch does not make an op active when something else reads it too.
    LatchNotObserved,
    /// A read by a clock gate does not make an op active when something else reads it too.
    ClockGateNotObserved,
    /// A read by a tri-state buffer does not make an op active when something else reads it too.
    TristateNotObserved,
    /// A read as the select of a `mux` or a `onehot_mux` does not make an op active.
    SelectNotObserved,
    /// Every arm of a `onehot_mux` is active under bit 0 of its select.
    OnehotArmBitZero,
    /// A pair whose proof stops at the conflict budget is shared anyway.
    OpenShares,
    /// `sle` and `sge` are not the complement of the shared chain.
    SignedNoNegate,
    /// A signed compare shares the chain of an `ult` with another region tag.
    SignedIgnoresTag,
}

impl ShareFault {
    /// Every fault, in a fixed order.
    pub const ALL: [ShareFault; 21] = [
        ShareFault::OverlapShares,
        ShareFault::NoLoopCheck,
        ShareFault::NoTaintCheck,
        ShareFault::NoGainCheck,
        ShareFault::KeyIgnoresTag,
        ShareFault::KeyIgnoresWidth,
        ShareFault::SplitsAddendTree,
        ShareFault::OutputNotObserved,
        ShareFault::WritePortNotObserved,
        ShareFault::LatchNotObserved,
        ShareFault::ClockGateNotObserved,
        ShareFault::TristateNotObserved,
        ShareFault::SelectNotObserved,
        ShareFault::OnehotArmBitZero,
        ShareFault::OpenShares,
        ShareFault::UndefArmConditional,
        ShareFault::SwappedArm,
        ShareFault::SwappedOperands,
        ShareFault::SignedDropsSign,
        ShareFault::SignedNoNegate,
        ShareFault::SignedIgnoresTag,
    ];

    /// The name as the `MUTATE:` line of a case writes it after `resource_share.`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ShareFault::OverlapShares => "overlap_shares",
            ShareFault::NoLoopCheck => "no_loop_check",
            ShareFault::NoTaintCheck => "no_taint_check",
            ShareFault::NoGainCheck => "no_gain_check",
            ShareFault::KeyIgnoresTag => "key_ignores_tag",
            ShareFault::KeyIgnoresWidth => "key_ignores_width",
            ShareFault::SplitsAddendTree => "splits_addend_tree",
            ShareFault::OutputNotObserved => "output_not_observed",
            ShareFault::WritePortNotObserved => "write_port_not_observed",
            ShareFault::LatchNotObserved => "latch_not_observed",
            ShareFault::ClockGateNotObserved => "clock_gate_not_observed",
            ShareFault::TristateNotObserved => "tristate_not_observed",
            ShareFault::SelectNotObserved => "select_not_observed",
            ShareFault::OnehotArmBitZero => "onehot_arm_bit_zero",
            ShareFault::OpenShares => "open_shares",
            ShareFault::UndefArmConditional => "undef_arm_conditional",
            ShareFault::SwappedArm => "swapped_arm",
            ShareFault::SwappedOperands => "swapped_operands",
            ShareFault::SignedDropsSign => "signed_drops_sign",
            ShareFault::SignedNoNegate => "signed_no_negate",
            ShareFault::SignedIgnoresTag => "signed_ignores_tag",
        }
    }

    /// The fault called `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<ShareFault> {
        ShareFault::ALL.into_iter().find(|f| f.name() == name)
    }

    /// The kind of observation point that the fault makes blind, if it is one of those.
    pub(super) fn blind_kind(self) -> Option<craft_word::OpKind> {
        match self {
            ShareFault::OutputNotObserved => Some(craft_word::OpKind::Output),
            ShareFault::WritePortNotObserved => Some(craft_word::OpKind::WritePort),
            ShareFault::LatchNotObserved => Some(craft_word::OpKind::Latch),
            ShareFault::ClockGateNotObserved => Some(craft_word::OpKind::ClockGate),
            ShareFault::TristateNotObserved => Some(craft_word::OpKind::Tristate),
            _ => None,
        }
    }
}

/// What the pass may use.
#[derive(Clone, Copy, Debug)]
pub struct ShareOpts {
    /// The conflict budget of one exclusion proof (`sat.inproc_conflicts`).
    pub conflicts: u64,
    /// Share only where the estimated area falls. The unit tests of the rules switch it off to
    /// test every kind at every width.
    pub require_gain: bool,
    /// A fault for the tests of the pass; `None` in every flow.
    pub fault: Option<ShareFault>,
}

impl ShareOpts {
    /// The default options with the budget `conflicts`.
    #[must_use]
    pub fn new(conflicts: u64) -> ShareOpts {
        ShareOpts {
            conflicts,
            require_gain: true,
            fault: None,
        }
    }
}

/// What [`resource_share`] did, summed over the modules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExclusiveCounts {
    /// Ops with an activation condition that is neither always nor never.
    pub candidates: u32,
    /// Ops that went into a shared op.
    pub shared: u32,
    /// Shared ops made (each replaces two or more).
    pub clusters: u32,
    /// Operand muxes added.
    pub muxes: u32,
    /// Solver calls.
    pub proofs: u32,
    /// Pairs whose conditions can hold together.
    pub overlapping: u32,
    /// Pairs whose proof stopped at the conflict budget.
    pub open: u32,
    /// Pairs refused because the share would close a loop or read a changed value.
    pub loops: u32,
    /// Pairs refused because the estimated area does not fall.
    pub no_gain: u32,
    /// Modules whose search ran out of its work bound or whose arena was full.
    pub over_budget: u32,
    /// The estimated area saved, in AND nodes.
    pub saved: i64,
    /// Signed compares that became the sign bits and the unsigned compare of the same operands.
    pub signed: u32,
}

impl ExclusiveCounts {
    fn add(&mut self, o: &ExclusiveCounts) {
        self.candidates += o.candidates;
        self.shared += o.shared;
        self.clusters += o.clusters;
        self.muxes += o.muxes;
        self.proofs += o.proofs;
        self.overlapping += o.overlapping;
        self.open += o.open;
        self.loops += o.loops;
        self.no_gain += o.no_gain;
        self.over_budget += o.over_budget;
        self.saved += o.saved;
        self.signed += o.signed;
    }
}

/// The ops to make and the shares of one module.
struct ModulePlan {
    arena: Vec<Cond>,
    clusters: Vec<cluster::ClusterPlan>,
    counts: ExclusiveCounts,
}

fn analyse(
    ir: &WordIr,
    m: WModuleId,
    opts: &ShareOpts,
    job: &Job,
) -> Result<ModulePlan, Diagnostic> {
    let g = graph::ModGraph::load(ir, m);
    cluster::plan_module(ir, &g, opts, job)
}

/// Whether each pair of one-bit values of module `m` is never 1 together: `true` only for a pair
/// that the solver shows exclusive within `conflicts` conflicts (the same prover as the sharing of
/// operators). The second count is the pairs that stopped at the budget.
///
/// One graph and one solver for the call, so a caller makes one call for each module.
///
/// # Errors
/// A cancelled job.
pub(crate) fn exclusive_pairs(
    ir: &WordIr,
    m: WModuleId,
    pairs: &[(ValueId, ValueId)],
    conflicts: u64,
    job: &Job,
) -> Result<(Vec<bool>, u32), Diagnostic> {
    let g = graph::ModGraph::load(ir, m);
    let n = g.len();
    let mut arena = cond::Arena::new(64 * n + 4096);
    let mut prover = prove::Prover::new(
        ir,
        &g,
        u32::try_from(64 * n + 100_000).unwrap_or(u32::MAX),
        conflicts,
        job.child(None),
    );
    let mut open = 0u32;
    let mut out = Vec::with_capacity(pairs.len());
    for (a, b) in pairs {
        let (ca, cb) = (arena.atom(*a, 0), arena.atom(*b, 0));
        match prover.exclusive(&arena, ca, cb)? {
            prove::Excl::Yes => out.push(true),
            prove::Excl::No => out.push(false),
            prove::Excl::Open => {
                open += 1;
                out.push(false);
            }
        }
    }
    Ok((out, open))
}

/// Shares the exclusive operators of every module of `word`. Returns the new Word IR and the
/// counts.
///
/// # Errors
/// A diagnostic of the Word IR edits, which only a fault of the pass can cause, or of a
/// cancelled job.
pub fn resource_share(
    word: &WordIr,
    opts: &ShareOpts,
    job: &Job,
) -> Result<(WordIr, ExclusiveCounts), Diagnostic> {
    let (shared_signed, signed) = signed::share_signed(word, opts.fault)?;
    let word = &shared_signed;
    let modules: Vec<WModuleId> = word
        .modules()
        .into_iter()
        .filter(|m| !word.is_library(*m))
        .collect();
    let plans = try_map_costed(
        &modules,
        |m| word.ops_of(*m).len() as u64,
        |_, m| analyse(word, *m, opts, &job.child(None)),
    )?;
    let mut ir = word.clone();
    let mut counts = ExclusiveCounts {
        signed,
        ..ExclusiveCounts::default()
    };
    let mut grown: Vec<WModuleId> = Vec::new();
    for (m, plan) in modules.iter().zip(plans) {
        counts.add(&plan.counts);
        if plan.clusters.is_empty() {
            continue;
        }
        counts.muxes += apply(&mut ir, *m, &plan, opts.fault)?;
        grown.push(*m);
    }
    let orders = try_map_costed(
        &grown,
        |m| ir.ops_of(*m).len() as u64,
        |_, m| Ok(ir.topological_order(*m)),
    )?;
    for (m, order) in grown.iter().zip(&orders) {
        ir.reorder_module(*m, order)?;
    }
    Ok((ir, counts))
}

/// Builds the value of a condition, once per condition.
struct Builder<'a> {
    arena: &'a [Cond],
    built: BTreeMap<CondId, ValueId>,
}

fn value_of(
    ir: &mut WordIr,
    m: WModuleId,
    b: &mut Builder<'_>,
    c: CondId,
) -> Result<ValueId, Diagnostic> {
    if let Some(v) = b.built.get(&c) {
        return Ok(*v);
    }
    let v = match b.arena[c.0 as usize] {
        Cond::True | Cond::False => {
            let one = matches!(b.arena[c.0 as usize], Cond::True);
            let bits = craft_word::Bits::from_u64(1, u64::from(one))?;
            let op = ir.add_op(m, OpSpec::Const(&bits), None, None)?;
            value_of_op(ir, op)
        }
        Cond::Atom(v, bit) => {
            if ir.value_width(v) == 1 && bit == 0 {
                v
            } else {
                let op = ir.add_op(
                    m,
                    OpSpec::Extract {
                        a: v,
                        low: bit,
                        width: 1,
                    },
                    None,
                    None,
                )?;
                value_of_op(ir, op)
            }
        }
        Cond::Not(x) => {
            let a = value_of(ir, m, b, x)?;
            let op = ir.add_op(
                m,
                OpSpec::Nary {
                    kind: craft_word::OpKind::Not,
                    args: &[a],
                },
                None,
                None,
            )?;
            value_of_op(ir, op)
        }
        Cond::And(x, y) | Cond::Or(x, y) => {
            let a = value_of(ir, m, b, x)?;
            let d = value_of(ir, m, b, y)?;
            let kind = if matches!(b.arena[c.0 as usize], Cond::And(..)) {
                craft_word::OpKind::And
            } else {
                craft_word::OpKind::Or
            };
            let op = ir.add_op(
                m,
                OpSpec::Nary {
                    kind,
                    args: &[a, d],
                },
                None,
                None,
            )?;
            value_of_op(ir, op)
        }
    };
    b.built.insert(c, v);
    Ok(v)
}

fn value_of_op(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// `c ? t : f`, with a complemented atom as the select turned into swapped arms.
fn mux_by(
    ir: &mut WordIr,
    m: WModuleId,
    b: &mut Builder<'_>,
    c: CondId,
    t: ValueId,
    f: ValueId,
) -> Result<ValueId, Diagnostic> {
    let (sel, t, f) = match b.arena[c.0 as usize] {
        Cond::Not(x) => (value_of(ir, m, b, x)?, f, t),
        _ => (value_of(ir, m, b, c)?, t, f),
    };
    let op = ir.add_op(m, OpSpec::Mux { sel, t, f }, None, None)?;
    Ok(value_of_op(ir, op))
}

/// Applies the shares of one module. Returns the number of muxes added.
fn apply(
    ir: &mut WordIr,
    m: WModuleId,
    plan: &ModulePlan,
    fault: Option<ShareFault>,
) -> Result<u32, Diagnostic> {
    let mut b = Builder {
        arena: &plan.arena,
        built: BTreeMap::new(),
    };
    // The results of the ops that an earlier share removed, for the operands of a later one.
    let mut forward: BTreeMap<ValueId, ValueId> = BTreeMap::new();
    let mut muxes = 0;
    for cl in &plan.clusters {
        let rep = cl.members[0];
        let nargs = cl.operands[0].len();
        let fwd = |v: ValueId| forward.get(&v).copied().unwrap_or(v);
        let k = cl.chain.len();
        for pos in 0..nargs {
            let vals: Vec<ValueId> = cl.chain.iter().map(|i| fwd(cl.operands[*i][pos])).collect();
            let mut acc = vals[k - 1];
            for j in (0..k - 1).rev() {
                if vals[j] != acc {
                    acc = if fault == Some(ShareFault::SwappedOperands) {
                        mux_by(ir, m, &mut b, cl.selects[j], acc, vals[j])?
                    } else {
                        mux_by(ir, m, &mut b, cl.selects[j], vals[j], acc)?
                    };
                    muxes += 1;
                }
            }
            if acc != fwd(cl.operands[0][pos]) {
                ir.set_arg(rep, u32::try_from(pos).unwrap_or(u32::MAX), acc)?;
            }
        }
        let rep_val = value_of_op(ir, rep);
        let mut map = BTreeMap::new();
        for o in &cl.members[1..] {
            map.insert(value_of_op(ir, *o), rep_val);
        }
        ir.replace_uses_map(&map)?;
        ir.kill_ops(&cl.members[1..])?;
        forward.extend(map);
    }
    Ok(muxes)
}

/// The pass of [`resource_share`] for the runner.
#[derive(Debug, Default)]
pub struct ResourceShare {
    /// The conflict budget of one exclusion proof, when it is not `sat.inproc_conflicts` (the
    /// option `conflicts` of the pass on IR text).
    pub conflicts: Option<u64>,
    /// A fault for the tests of the pass; `None` in every flow.
    pub fault: Option<ShareFault>,
    /// What the last run did.
    pub counts: ExclusiveCounts,
}

impl ResourceShare {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "resource_share",
        "Share the operators of a Word IR module that are never observed together",
        IrKind::Word,
    )
    .with_parts(
        &[craft_api::fact::Fact::Word],
        &[craft_api::fact::Fact::Word],
    )
    .with_knobs(&["synth", "run.self_check", "sat"])
    .with_facts(&[craft_api::fact::Fact::Word], &[], &[])
    .with_after(&["canonicalize"])
    .with_gate("synth.word.resource_share")
    .with_gate_off_by_default()
    .with_repeatable()
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for ResourceShare {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, env: &mut Env) -> Result<(), Diagnostic> {
        let sat = craft_sat::SatKnobs::from_values(&env.knobs)?;
        let conflicts = self
            .conflicts
            .unwrap_or_else(|| u64::try_from(sat.inproc_conflicts).unwrap_or(1));
        let mut opts = ShareOpts::new(conflicts);
        opts.fault = self.fault;
        let (ir, counts) = resource_share(&subject.ir, &opts, &env.job)?;
        subject.ir = ir;
        self.counts = counts;
        Ok(())
    }
}
