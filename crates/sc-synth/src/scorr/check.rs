//! The register correspondence step of `synth.check`.
//!
//! The stage `dce` runs [`super::Scorr`], so the netlist lacks flops that
//! the frozen Word IR has and that something reads: the constant and the merged registers. The
//! pass records every relation it applied (`SeqRelations`: run, module, register name, kind,
//! representative, by name). This step takes that record and shows that the golden side may be
//! compared with the relations applied. It does not search: the representatives are the pass's,
//! so the two sides cannot choose differently, and nothing is trusted that is not proved here.
//!
//! The steps, in order:
//!
//! 1. Resolve the names on the golden side as the lowering made it (`GoldBase`). With the modules kept (not flat) a
//!    row names a module and a register of it; in flat mode a row of the flat body names a flat
//!    register and a row of a module is expanded over every occurrence of the module (the
//!    path of the occurrence and the register name, the representative in the same
//!    occurrence). In shared mode a row of a module that the copy put into its parents is
//!    expanded the same way over its occurrences in each parent (`Copies`). A name that is no live flop is `SYN1106`, a module that is a boundary,
//!    missing or without an occurrence `SYN1113`, a flat body that is not one module `SYN1115`;
//!    two rows for one register are `SYN1109`.
//! 2. The key guard, on the golden side after the hold step, one task per module: an equal or
//!    complement row joins two flops with the same clock and the same asynchronous control
//!    literal (`Model::merge_key`), else `SYN1107`; a module with no model of its flops is
//!    `SYN1114`.
//! 3. The base, on the golden side before any substitution, with nothing assumed (`base.rs`):
//!    every row must hold at the end of the reset phase whatever the start (`SYN1110`); a row
//!    not decided within the budget and its escalation is assumed and reported with
//!    `SYN1112`.
//! 4. Chains: each row is followed to its root through later and earlier rows with the parity
//!    of the path (a constant ends a path). A cycle is `SYN1108`. A register that the hold step
//!    replaced is no obligation and a root it replaced by `c` turns each member into the
//!    constant `c` with the parity of its path.
//! 5. The step, per module in parallel: the whole set with the hold constants substituted,
//!    dropping what fails and proving the rest again until a round drops nothing
//!    (`induct::fixed_point`). Only the set of that closing round is substituted, so no
//!    relation is applied that was proved assuming one that was dropped; no row is
//!    substituted before it is proved, in any step, except the rows that stay open after the
//!    escalation (assumed, frozen). A failure of the first round is the hard
//!    error `SYN1111` only when every claim of the hold step was proved and no row was dropped
//!    before the round; otherwise it is a dependent, dropped and counted in `SYN1104`. A
//!    refuted register stays on the golden side and ends as `SYN0530`. A call that the budget
//!    leaves open is asked again with the budget doubled (`check.escalation_conflicts`); a
//!    relation still open is assumed as the pass has it and reported (`SYN1112`, `SYN1122`).
//!
//! Soundness: the argument is on the design page "Register correspondence" ("What is claimed").
//! Every removed gold flop has a root, a constant or a kept flop; give it the start its
//! relation names and every other gold flop the start of the netlist flop of its name. The
//! relations hold at step 0, the induction step holds for every state that satisfies them and
//! every input (the reset phase included), so gold equals gold with the relations substituted
//! in every step, and the netlist equals that reduced gold as functions of the cut points. So
//! the behaviours of the netlist are a subset of those of the netlist before the pass. The
//! base case (step `N`) plays no part in this; it selects the relations that hold from the end
//! of the reset phase on whatever the start, so that a sign-off from the reset sequence can
//! decide them. Trusted: that the model of a flop matches the flop within one key, the
//! substitution and the solver. Not trusted: the simulation of the pass, its search, its
//! choice of representatives and the record.
//!
//! Parallel: the models and the key guard run one task per module (costed by node count), the
//! base one task per module and inside it per group of relations, the step one task per module
//! and inside it per group of obligations. The serial parts are the resolution of the names
//! (one pass over the rows, and in flat mode over the occurrences of their modules), the chain
//! walk (linear in the rows) and the merge of the notes, each one pass over the rows. Memory:
//! the golden side twice (before and after the hold step) with the models of all modules, plus
//! threads times the larger of the base unrolling and one induction task.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId};
use sc_check::CheckOpts;
use sc_kernel::{Job, try_map_costed};

use super::base::{GoldBase, Miss, Status, Want};
use super::induct::{self, Rel, Why};
use super::model::Model;
use crate::codes::{
    SYN1104, SYN1106, SYN1107, SYN1108, SYN1109, SYN1110, SYN1111, SYN1112, SYN1113, SYN1114,
    SYN1115, SYN1122,
};
use crate::seq_constprop::HoldInputs;
use crate::stored::{RelationKind, RelationRow};

/// The paths of the occurrences of each module in the flat body (`hier.mode = flat`), by module
/// name; the path of the top is empty.
pub type Occurrences = BTreeMap<String, Vec<String>>;

/// The occurrences of the modules of `ir` in the flat body that `plan` builds, by the rule that
/// builds the flat names (`FlatPlan::path`): the check expands a recorded row of a module over
/// them.
#[must_use]
pub fn occurrences_of(plan: &sc_bit::flat::FlatPlan<'_>, ir: &BitIr) -> Occurrences {
    let mut occ = Occurrences::new();
    for o in 0..u32::try_from(plan.occurrences()).unwrap_or(u32::MAX) {
        let name = ir.module_name(plan.module(o)).to_owned();
        occ.entry(name).or_default().push(plan.path(o));
    }
    occ
}

/// The occurrences of the modules that the shared copy of `hier.mode = shared` copied into a
/// parent content, by module name: for each occurrence, the parent (a module of the golden side
/// after the copy) and the path of the occurrence inside it. The check expands a recorded row of
/// such a module over them, as it expands a row over the occurrences of the flat body.
pub type Copies = BTreeMap<String, Vec<(BModuleId, String)>>;

/// Adds to `out` the occurrences that `plan` (the plan of one parent of the shared copy) puts into
/// its parent, by the rule that builds the names of the copy (`FlatPlan::path`); the parent
/// itself is not one of them.
pub fn add_copies(plan: &sc_bit::flat::FlatPlan<'_>, ir: &BitIr, out: &mut Copies) {
    for o in 1..u32::try_from(plan.occurrences()).unwrap_or(u32::MAX) {
        let name = ir.module_name(plan.module(o)).to_owned();
        out.entry(name)
            .or_default()
            .push((plan.top(), plan.path(o)));
    }
}

/// Where the golden side holds the registers of the modules that the record names.
#[derive(Clone, Debug)]
pub enum Placement {
    /// `hier.mode = flat`: one flat body, with the occurrences of every module in it.
    Flat(Occurrences),
    /// `hier.mode = shared`: the modules of the golden side, and the occurrences of each module
    /// that the copy put into a parent (empty before the stage `lower`).
    Shared(Copies),
}

/// What the step did.
#[derive(Clone, Debug, Default)]
pub struct Merged {
    /// The registers substituted (constants and merged).
    pub registers: u64,
    /// The registers among them that were substituted on the word of the pass because the
    /// budget and its escalation left them open (`SYN1122`): the verdict is then open.
    pub assumed: u64,
    /// The notes: `SYN1104` per module, and the warning `SYN1112`.
    pub notes: Vec<Diagnostic>,
}

/// What the step is given besides the golden Bit IR.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Given<'a> {
    /// The rows of the record, in order.
    pub rows: &'a [RelationRow],
    /// The registers the hold step replaced, with their value.
    pub held: &'a [(BModuleId, NodeId, bool)],
    /// Whether every claim of the hold step that was started was proved.
    pub hold_complete: bool,
    /// The reset ports, the clock and the steps of the reset phase.
    pub inputs: &'a HoldInputs,
}

type Key = (u32, u32);

#[derive(Clone, Debug)]
struct Item {
    want: Want,
    label: String,
    /// The module name of the row, for the notes.
    module: String,
}

/// The end of a chain.
#[derive(Copy, Clone, Debug)]
enum Res {
    Const(bool),
    Reg(Key, bool),
}

fn flip(r: Res, inv: bool) -> Res {
    match r {
        Res::Const(v) => Res::Const(v ^ inv),
        Res::Reg(k, i) => Res::Reg(k, i ^ inv),
    }
}

/// The root of the chain from `start`: the register that has no relation and is not replaced,
/// or the constant that ends it, with the parity of the path. `Err` names a register of a
/// cycle. Memoised, so a chain is walked once.
fn root_of(
    start: Key,
    items: &BTreeMap<Key, Item>,
    held: &HashMap<Key, bool>,
    memo: &mut HashMap<Key, Res>,
) -> Result<Res, Key> {
    let mut path: Vec<(Key, bool)> = Vec::new();
    let mut on_path: HashSet<Key> = HashSet::new();
    let mut cur = start;
    let end = loop {
        if let Some(&r) = memo.get(&cur) {
            break r;
        }
        if !on_path.insert(cur) {
            return Err(cur);
        }
        if let Some(&v) = held.get(&cur) {
            break Res::Const(v);
        }
        match items.get(&cur).map(|i| &i.want) {
            None => break Res::Reg(cur, false),
            Some(Want::Const(v)) => break Res::Const(*v),
            Some(Want::Eq { rep, inv }) => {
                path.push((cur, *inv));
                cur = (cur.0, rep.raw());
            }
        }
    };
    let mut res = end;
    memo.insert(cur, end);
    for &(k, inv) in path.iter().rev() {
        res = flip(res, inv);
        memo.insert(k, res);
    }
    Ok(memo[&start])
}

fn rname(r: &RelationRow) -> String {
    format!("{}.{} (run {})", r.module, r.register, r.run)
}

/// What one module did in the step.
#[derive(Default)]
struct ModuleOut {
    errors: Vec<Diagnostic>,
    notes: Vec<Diagnostic>,
    pairs: Vec<(Lit, Lit)>,
    /// The relations of `pairs` that are assumed, not proved.
    assumed: u32,
}

/// The model of a module after the hold step, or the reason it has none, and the key guard.
struct Guarded {
    model: Option<Model>,
    errors: Vec<Diagnostic>,
}

/// Proves the recorded relations on `gold` and substitutes the set of the closing round.
/// `base` is the golden side before any substitution.
///
/// # Errors
/// `SYN1106` to `SYN1111` and `SYN1113` to `SYN1115` as above, and the errors of the job and of
/// the substitution.
#[allow(clippy::too_many_lines, reason = "one step in phases, each commented")]
pub(crate) fn seq_golden(
    gold: &mut BitIr,
    base: &GoldBase,
    given: &Given<'_>,
    opts: &CheckOpts,
    job: &Job,
) -> Result<Merged, Vec<Diagnostic>> {
    let one = |d: Diagnostic| vec![d];
    if given.rows.is_empty() {
        return Ok(Merged::default());
    }
    let mut errors: Vec<Diagnostic> = Vec::new();
    // 1. The names.
    let mut items: BTreeMap<Key, Item> = BTreeMap::new();
    let mut module_of: BTreeMap<u32, BModuleId> = BTreeMap::new();
    for row in given.rows {
        let targets = match base.targets(&row.module, row.flat, &row.register, &row.rep) {
            Ok(t) => t,
            Err((miss, why)) => {
                let code = match miss {
                    Miss::Place => SYN1113,
                    Miss::Flat => SYN1115,
                    Miss::Name => SYN1106,
                };
                errors.push(Diagnostic::new(
                    code,
                    format!("the recorded relation of {}: {why}", rname(row)),
                ));
                continue;
            }
        };
        for (m, node, rep) in targets {
            let want = match (row.kind, rep) {
                (RelationKind::Zero, _) => Want::Const(false),
                (RelationKind::One, _) => Want::Const(true),
                (_, Some(rep)) => Want::Eq {
                    rep,
                    inv: row.kind == RelationKind::Complement,
                },
                (_, None) => continue,
            };
            let key = (m.raw(), node.raw());
            let label = format!(
                "{}.{}",
                base.module_name(m),
                base.label(m, node).unwrap_or("?")
            );
            if let Some(first) = items.get(&key) {
                errors.push(Diagnostic::new(
                    SYN1109,
                    format!(
                        "two recorded relations for {label}: a row of {} and the row of {}",
                        first.module,
                        rname(row)
                    ),
                ));
                continue;
            }
            module_of.insert(m.raw(), m);
            items.insert(
                key,
                Item {
                    want,
                    label,
                    module: row.module.clone(),
                },
            );
        }
    }
    // 2. The models of the golden side after the hold step and the key guard, per module.
    let ir: &BitIr = gold;
    let mods: Vec<(BModuleId, u64)> = module_of
        .values()
        .map(|&m| (m, ir.nodes_of(m).len() as u64))
        .collect();
    let guarded = try_map_costed(
        &mods,
        |x| x.1,
        |_, &(m, _)| {
            let mut errs = Vec::new();
            let model = Model::new(ir, m);
            let Some(mdl) = model.as_ref() else {
                errs.push(Diagnostic::new(
                    SYN1114,
                    format!(
                        "module {} has no model of its flops, so its recorded relations cannot be proved",
                        ir.module_name(m)
                    ),
                ));
                return Ok(Guarded { model, errors: errs });
            };
            for (key, item) in items.range((m.raw(), 0)..=(m.raw(), u32::MAX)) {
                let Want::Eq { rep, .. } = &item.want else {
                    continue;
                };
                let idx = |n: NodeId| -> Option<usize> {
                    mdl.ids
                        .binary_search(&n)
                        .ok()
                        .map(|k| mdl.reg_of[k])
                        .filter(|&r| r != u32::MAX)
                        .map(|r| r as usize)
                };
                match (idx(NodeId::new(key.1)), idx(*rep)) {
                    (Some(a), Some(b)) => {
                        if mdl.merge_key(a) != mdl.merge_key(b) {
                            errs.push(Diagnostic::new(
                                SYN1107,
                                format!(
                                    "the recorded relation of {} joins flops with another clock or asynchronous control than its representative",
                                    item.label
                                ),
                            ));
                        }
                    }
                    _ => errs.push(Diagnostic::new(
                        SYN1106,
                        format!(
                            "the recorded relation of {} names a node that is no flop",
                            item.label
                        ),
                    )),
                }
            }
            Ok(Guarded { model, errors: errs })
        },
    )
    .map_err(one)?;
    let mut models: BTreeMap<u32, Model> = BTreeMap::new();
    for (&(m, _), g) in mods.iter().zip(guarded) {
        errors.extend(g.errors);
        if let Some(model) = g.model {
            models.insert(m.raw(), model);
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    // 3. The base on the golden side before any substitution, nothing assumed. A register that
    // the hold step replaced is no obligation of its own.
    let held: HashMap<Key, bool> = given
        .held
        .iter()
        .map(|&(m, n, v)| ((m.raw(), n.raw()), v))
        .collect();
    let asked: Vec<Key> = items
        .keys()
        .filter(|k| !held.contains_key(k))
        .copied()
        .collect();
    let rows: Vec<(BModuleId, NodeId, Want)> = asked
        .iter()
        .map(|k| (module_of[&k.0], NodeId::new(k.1), items[k].want.clone()))
        .collect();
    let mut status = base.failing(&rows, opts.budget, job).map_err(one)?;
    // A row that the budget leaves open is asked again with the budget doubled, within the
    // allowance of the check.
    let mut ladder = induct::ladder(opts.budget, opts.escalation);
    loop {
        let open: Vec<usize> = (0..rows.len())
            .filter(|&i| status[i] == Status::Undecided)
            .collect();
        let Some(more) = ladder.next(open.len()) else {
            break;
        };
        let again: Vec<_> = open.iter().map(|&i| rows[i].clone()).collect();
        let answers = base.failing(&again, more, job).map_err(one)?;
        for (i, a) in open.into_iter().zip(answers) {
            status[i] = a;
        }
    }
    let mut undecided_by_module: BTreeMap<String, u32> = BTreeMap::new();
    let mut dropped_early: BTreeSet<Key> = BTreeSet::new();
    let mut early_nodes: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
    for (k, st) in asked.iter().zip(status) {
        let item = &items[k];
        match st {
            Status::Holds => {}
            Status::Fails => errors.push(Diagnostic::new(
                SYN1110,
                format!(
                    "the recorded relation of {} does not hold after {} steps of the reset phase from a free start, on the golden side before any substitution",
                    item.label, given.inputs.reset_steps
                ),
            )),
            Status::Undecided => {
                *undecided_by_module
                    .entry(ir.module_name(module_of[&k.0]).to_owned())
                    .or_default() += 1;
                dropped_early.insert(*k);
                early_nodes.entry(k.0).or_default().insert(k.1);
            }
            Status::NoModel => errors.push(Diagnostic::new(
                SYN1114,
                format!(
                    "the recorded relation of {} cannot be unrolled: its module has no model of its flops",
                    item.label
                ),
            )),
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    // A row the base leaves open after the escalation stays in the set, frozen in the step: it
    // is assumed as the pass has it, so that the comparison is not made against a register the
    // netlist lacks, and reported (`SYN1112`).
    // 4. The chains.
    let mut memo: HashMap<Key, Res> = HashMap::new();
    let mut resolved: BTreeMap<Key, Res> = BTreeMap::new();
    let mut cyclic: HashSet<Key> = HashSet::new();
    for (&key, item) in &items {
        if held.contains_key(&key) {
            continue;
        }
        match root_of(key, &items, &held, &mut memo) {
            Ok(r) => {
                resolved.insert(key, r);
            }
            Err(at) => {
                if cyclic.insert(at) {
                    errors.push(Diagnostic::new(
                        SYN1108,
                        format!(
                            "the recorded relations of {} lead back to themselves",
                            item.label
                        ),
                    ));
                }
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    // 5. The step, per module.
    let mut per_module: BTreeMap<u32, Vec<(NodeId, Res)>> = BTreeMap::new();
    for (&(m, n), &r) in &resolved {
        per_module.entry(m).or_default().push((NodeId::new(n), r));
    }
    let mut rows_of: BTreeMap<u32, u32> = BTreeMap::new();
    for (k, _) in items.iter().filter(|(k, _)| !held.contains_key(k)) {
        *rows_of.entry(k.0).or_default() += 1;
    }
    let steps: Vec<(BModuleId, u64)> = per_module
        .keys()
        .filter_map(|m| Some((*module_of.get(m)?, models.get(m)?.ids.len() as u64)))
        .collect();
    let hold_complete = given.hold_complete;
    let done = try_map_costed(
        &steps,
        |x| x.1,
        |_, &(m, _)| {
            let child = job.child(None);
            let early = early_nodes.get(&m.raw()).cloned().unwrap_or_default();
            prove_module(
                ir,
                m,
                &models[&m.raw()],
                &per_module[&m.raw()],
                (rows_of.get(&m.raw()).copied().unwrap_or(0), &early),
                hold_complete && undecided_by_module.is_empty(),
                (opts, &child),
            )
        },
    )
    .map_err(one)?;
    let mut merged = Merged::default();
    let mut pairs: Vec<(Lit, Lit)> = Vec::new();
    for (name, n) in &undecided_by_module {
        merged.notes.push(Diagnostic::new(
            SYN1112,
            format!(
                "module {name}: {n} recorded relations were not decided at the reference point within the budget and its escalation; they are assumed as the pass has them, and the check is no proof of them"
            ),
        ));
    }
    for out in done {
        errors.extend(out.errors);
        merged.notes.extend(out.notes);
        pairs.extend(out.pairs);
        merged.assumed += u64::from(out.assumed);
    }
    merged.assumed += undecided_by_module
        .values()
        .map(|&n| u64::from(n))
        .sum::<u64>();
    if !errors.is_empty() {
        return Err(errors);
    }
    merged.registers = pairs.len() as u64;
    if !pairs.is_empty() {
        gold.replace_uses_many(&pairs).map_err(one)?;
    }
    Ok(merged)
}

/// `SYN1122` for `n` relations of a module that the budget and its escalation left open.
fn open_note(module: &str, n: u32) -> Diagnostic {
    Diagnostic::new(
        SYN1122,
        format!(
            "module {module}: {n} recorded relations were not decided in the step within the budget and its escalation; they are assumed as the pass has them, and the check is no proof of them"
        ),
    )
    .with_payload(serde_json::json!({ "module": module, "relations": n }))
}

/// The fixed point of `rel`, with the relations that stay open after the escalation assumed: they
/// stay in the set, frozen (not asked), and the rest is proved again with them, so that a
/// relation that rests on an open one is judged as it would be if the open one held. `frozen`
/// starts with the rows that the base left open. A relation that a run refuted is never frozen.
/// One ladder serves all runs, so the allowance is the one of the module. Gives the closing set,
/// the last outcome and the number of relations that this step froze.
fn close_assuming(
    model: &Model,
    rel: &[Rel],
    mut frozen: Vec<bool>,
    (opts, job): (&CheckOpts, &Job),
) -> Result<(Vec<Rel>, induct::Outcome, u32), Diagnostic> {
    let mut ladder = induct::ladder(opts.budget, opts.escalation);
    let before = frozen.iter().filter(|f| **f).count();
    let mut refuted = vec![false; rel.len()];
    loop {
        let (closing, outcome) = induct::fixed_point(
            model,
            rel.to_vec(),
            &frozen,
            opts.budget,
            &mut ladder,
            (None, job),
        )?;
        for d in &outcome.dropped {
            if d.why == Why::Refuted {
                refuted[d.reg as usize] = true;
            }
        }
        let open: Vec<u32> = outcome
            .dropped
            .iter()
            .filter(|d| d.why == Why::Undecided && !refuted[d.reg as usize])
            .map(|d| d.reg)
            .collect();
        if open.is_empty() {
            let now = frozen.iter().filter(|f| **f).count();
            return Ok((
                closing,
                outcome,
                u32::try_from(now - before).unwrap_or(u32::MAX),
            ));
        }
        for r in open {
            frozen[r as usize] = true;
        }
    }
}

/// The step of the induction for the relations of one module.
fn prove_module(
    ir: &BitIr,
    m: BModuleId,
    model: &Model,
    set: &[(NodeId, Res)],
    (total, early_nodes): (u32, &BTreeSet<u32>),
    clean: bool,
    (opts, job): (&CheckOpts, &Job),
) -> Result<ModuleOut, Diagnostic> {
    let (mut out, name, nr) = (
        ModuleOut::default(),
        ir.module_name(m).to_owned(),
        model.regs.len(),
    );
    let mut rel = vec![Rel::Keep; nr];
    let idx = |n: NodeId| -> Option<usize> {
        model
            .ids
            .binary_search(&n)
            .ok()
            .map(|k| model.reg_of[k])
            .filter(|&r| r != u32::MAX)
            .map(|r| r as usize)
    };
    for &(n, res) in set {
        let Some(r) = idx(n) else { continue };
        rel[r] = match res {
            Res::Const(v) => Rel::Const(v),
            Res::Reg(k, inv) => match idx(NodeId::new(k.1)) {
                Some(rep) if rep != r => Rel::Eq {
                    rep: u32::try_from(rep).unwrap_or(u32::MAX),
                    inv,
                },
                _ => Rel::Keep,
            },
        };
    }
    let label = |r: u32| {
        let reg = ir.leaf_label(model.regs[r as usize].id);
        format!("{name}.{}", reg.map_or("?", |l| l.0))
    };
    let early = early_nodes.len() as u32;
    let mut frozen0 = vec![false; nr];
    for r in early_nodes.iter().filter_map(|&n| idx(NodeId::new(n))) {
        frozen0[r] = true;
    }
    let (closing, outcome, assumed) = close_assuming(model, &rel, frozen0, (opts, job))?;
    let mut dependents = 0u32;
    let mut undecided = early;
    for d in &outcome.dropped {
        match d.why {
            Why::Refuted if d.round == 1 && clean => {
                out.errors.push(Diagnostic::new(
                    SYN1111,
                    format!(
                        "the recorded relation of {} is not closed under the step although every relation was assumed",
                        label(d.reg)
                    ),
                ));
            }
            Why::Refuted => dependents += 1,
            Why::Undecided | Why::Capped => undecided += 1,
        }
    }
    undecided += assumed;
    out.assumed = assumed;
    if assumed > 0 {
        out.notes.push(open_note(&name, assumed));
    }
    let proved = closing
        .iter()
        .filter(|x| **x != Rel::Keep)
        .count()
        .saturating_sub(assumed as usize);
    for (r, x) in closing.iter().enumerate() {
        let id = model.regs[r].id;
        match *x {
            Rel::Keep => {}
            Rel::Const(v) => out
                .pairs
                .push((Lit::new(id, false), if v { Lit::TRUE } else { Lit::FALSE })),
            Rel::Eq { rep, inv } => out.pairs.push((
                Lit::new(id, false),
                Lit::new(model.regs[rep as usize].id, inv),
            )),
        }
    }
    if total > 0 {
        out.notes.push(
            Diagnostic::new(
                SYN1104,
                format!(
                    "module {name}: {proved} of {total} recorded relations were proved ({} dropped, {dependents} of them as dependents), in {} rounds",
                    total as usize - proved.min(total as usize),
                    outcome.rounds
                ),
            )
            .with_payload(serde_json::json!({
                "module": name,
                "rows": total,
                "proved": proved,
                "dropped": total as usize - proved.min(total as usize),
                "dependents": dependents,
                "undecided": undecided,
                "rounds": outcome.rounds,
            })),
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use sc_bit::{DffSpec, Lit};
    use sc_check::CheckOpts;
    use sc_sat::Budget;

    use super::*;
    use crate::inline::{build_flat, plan_flat};

    fn row(flat: bool, module: &str, reg: &str) -> RelationRow {
        RelationRow {
            run: 0,
            flat,
            module: module.to_owned(),
            register: reg.to_owned(),
            kind: RelationKind::Zero,
            rep: String::new(),
        }
    }

    /// `top(clk, d)` with two instances `u1`, `u2` of `leaf(clk, d)`, which has the flop `q`.
    fn two_level() -> (BitIr, BModuleId) {
        let mut ir = BitIr::new();
        let leaf = ir.add_module("leaf");
        let clk = ir.add_input(leaf, "clk", 0).unwrap();
        let d = ir.add_input(leaf, "d", 0).unwrap();
        let spec = DffSpec {
            clk,
            d,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (_, q) = ir.dff(leaf, spec, "q", None).unwrap();
        ir.add_output(leaf, "o", 0, q).unwrap();
        let top = ir.add_module("top");
        let clk = ir.add_input(top, "clk", 0).unwrap();
        let d = ir.add_input(top, "d", 0).unwrap();
        for name in ["u1", "u2"] {
            let (_, outs) = ir.inst(top, leaf, name, &[clk, d]).unwrap();
            ir.add_output(top, &format!("o_{name}"), 0, outs[0])
                .unwrap();
        }
        let _ = Lit::FALSE;
        (ir, top)
    }

    #[test]
    fn a_row_of_a_module_and_a_row_of_the_flat_body_for_one_register_are_a_duplicate() {
        let (ir, top) = two_level();
        let plan = plan_flat(&ir, top, &[], None).unwrap();
        let flat = build_flat(&plan, None).unwrap();
        let occ = occurrences_of(&plan, &ir);
        let inputs = HoldInputs::default();
        let base = GoldBase::new(flat.clone(), &inputs, &[], Some(Placement::Flat(occ))).unwrap();
        let opts = CheckOpts {
            sim_words: 4,
            budget: Budget::conflicts(1000),
            escalation: 0,
            members: 1,
            local: false,
            seed: 1,
        };
        let top_name = flat.module_name(flat.modules()[0]).to_owned();
        // `leaf.q` is `u1/q` and `u2/q`; the flat row names `u1/q` again.
        let rows = [row(false, "leaf", "q"), row(true, &top_name, "u1/q")];
        let given = Given {
            rows: &rows,
            held: &[],
            hold_complete: true,
            inputs: &inputs,
        };
        let mut gold = flat;
        let errs = seq_golden(&mut gold, &base, &given, &opts, &Job::default()).unwrap_err();
        let dup: Vec<_> = errs
            .iter()
            .filter(|d| d.code().as_str() == "SYN1109")
            .collect();
        assert_eq!(dup.len(), 1, "{errs:?}");
        assert!(dup[0].message.contains("u1/q"), "{}", dup[0].message);
    }
}
