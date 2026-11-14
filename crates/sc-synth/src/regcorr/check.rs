//! The register correspondence step of `synth.check`.
//!
//! `synth.remove_unread` runs [`super::RegisterCorrespondence`], so the netlist lacks flops that
//! the frozen Word IR has and that something reads: the constant and the merged registers. The
//! pass records every relation it applied (`SeqRelations`: run, module, register, kind,
//! representative, by name). This step takes that record and shows that the golden side may be
//! compared with the relations applied. It does not search: the representatives are the pass's,
//! so the two sides cannot choose differently, and nothing is trusted that is not proved here.
//!
//! The steps, in order:
//!
//! 1. Resolve the names. In keep mode a row names a module and a register of it; in flat mode
//!    a row of the flat body names a flat register and a row of a module is expanded over every
//!    occurrence of the module (the occurrence's path and the register name, the representative
//!    in the same occurrence). A name that is no live flop of the golden side, a module that is
//!    a keep boundary and a module with no occurrence are `SYN1106`.
//! 2. The key guard: an equal or complement row joins two flops with the same clock and the
//!    same asynchronous control literal (`Model::merge_key`), else `SYN1107`. Inside one key
//!    the induction's model of a flop matches the flop; across keys it would not (an
//!    asynchronous and a synchronous reset on one signal differ in the step in which the reset
//!    rises).
//! 3. Chains: each row is followed to its root through the later and earlier rows with the
//!    parity of the path (a constant ends a path). A cycle is `SYN1108`, two rows for one
//!    register `SYN1109`. A register that the hold step replaced is no obligation (its proof
//!    covers it) and a root it replaced by `c` turns each member into the constant `c` with
//!    the parity of its path.
//! 4. The joint proof, per module in parallel: the base at the reference point (`base.rs`),
//!    then the induction with the whole set and the hold constants substituted, dropping what
//!    fails and proving the rest again until a round drops nothing (`induct::fixed_point`).
//!    Only the set of that closing round is substituted, so no relation is applied that was
//!    proved assuming one that was dropped. A failure is `SYN1110` (base) or `SYN1111` (step)
//!    only when nothing else could explain it: every row resolved, every claim of the hold
//!    step proved and nothing dropped before it; otherwise it is a dependent, dropped and
//!    counted in `SYN1104`. A relation not decided within the budget is dropped with `SYN1112`.
//!    A dropped register stays on the golden side and ends as `SYN0530`.
//!
//! Soundness: the argument is on the design page "Register correspondence": the relations and
//! the hold constants hold in every state from step `N` on (`equiv.reset_steps`), the netlist
//! and the golden side with them substituted are equal as functions of the cut points, so the
//! outputs are equal from step `N` on. Trusted: that the model of a flop matches the flop
//! within one key, the substitution and the solver. Not trusted: the simulation of the pass,
//! its search, its choice of representatives and the record.
//!
//! Parallel: one task per module (costed by node count), inside it the base and the induction
//! run one task per cost-packed group of obligations. The resolution is one pass over the rows
//! and, in flat mode, over the occurrences of the modules the rows name; the serial parts are
//! the name maps (one pass over the flops of a module), the chain walk (linear in the rows)
//! and the merge of the notes. Memory: threads times the larger of the base unrolling and one
//! induction task.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_check::CheckOpts;
use sc_kernel::{Job, try_map_costed};

use super::base::{self, BaseCtx};
use super::induct::{self, Rel, Why};
use super::model::Model;
use crate::codes::{SYN1104, SYN1106, SYN1107, SYN1108, SYN1109, SYN1110, SYN1111, SYN1112};
use crate::hold::{Facts, HoldInputs};
use crate::stored::{RelationKind, RelationRow};

/// The paths of the occurrences of each module in the flat body (`hier.mode = flat`), by module
/// name; the path of the top is empty.
pub type Occurrences = BTreeMap<String, Vec<String>>;

/// What the step did.
#[derive(Clone, Debug, Default)]
pub struct Merged {
    /// The registers substituted (constants and merged).
    pub registers: u64,
    /// The notes: `SYN1104` per module, and the warning `SYN1112`.
    pub notes: Vec<Diagnostic>,
}

/// What the step is given besides the golden Bit IR.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Given<'a> {
    /// The rows of the record, in order.
    pub rows: &'a [RelationRow],
    /// The occurrences of the modules, in flat mode.
    pub flat: Option<&'a Occurrences>,
    /// The registers the hold step replaced, with their value.
    pub held: &'a [(BModuleId, NodeId, bool)],
    /// Whether every claim of the hold step that was started was proved.
    pub hold_complete: bool,
    /// The reset ports, the clock and the steps of the reset phase.
    pub inputs: &'a HoldInputs,
    /// The keep boundaries (never swept).
    pub kept: &'a [BModuleId],
}

type Key = (u32, u32);

/// What one row says, resolved to nodes.
#[derive(Clone, Debug)]
enum Want {
    Const(bool),
    Eq { rep: NodeId, inv: bool },
}

#[derive(Clone, Debug)]
struct Item {
    want: Want,
    label: String,
    run: u32,
}

/// The base of the relations of one run: what the runs before it left (their relations, to
/// their roots) and the rows of the run itself.
struct RunBase {
    sub: Vec<(NodeId, Res)>,
    rows: Vec<(NodeId, Want)>,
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

/// The flops of module `m` by name.
fn flops(ir: &BitIr, m: BModuleId) -> BTreeMap<String, NodeId> {
    let mut out = BTreeMap::new();
    for n in ir.nodes_of(m) {
        if ir.is_alive(n)
            && ir.node_kind(n) == NodeKind::Dff
            && let Some((name, _)) = ir.leaf_label(n)
        {
            out.insert(name.to_owned(), n);
        }
    }
    out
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

/// What one module did.
#[derive(Default)]
struct ModuleOut {
    errors: Vec<Diagnostic>,
    notes: Vec<Diagnostic>,
    pairs: Vec<(Lit, Lit)>,
}

/// Proves the recorded relations on `gold` and substitutes the set of the closing round.
///
/// # Errors
/// `SYN1106` to `SYN1111` as above, and the errors of the job and of the substitution.
#[allow(clippy::too_many_lines, reason = "one step in phases, each commented")]
pub(crate) fn seq_golden(
    gold: &mut BitIr,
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
    let modules: BTreeMap<String, BModuleId> = gold
        .modules()
        .into_iter()
        .map(|m| (gold.module_name(m).to_owned(), m))
        .collect();
    let flat_module = if given.flat.is_some() {
        let all = gold.modules();
        (all.len() == 1).then(|| all[0])
    } else {
        None
    };
    let mut names: HashMap<u32, BTreeMap<String, NodeId>> = HashMap::new();
    let mut items: BTreeMap<Key, Item> = BTreeMap::new();
    let mut by_key: HashMap<Key, BModuleId> = HashMap::new();
    for row in given.rows {
        // The (module, register, representative) of each occurrence.
        let mut targets: Vec<(BModuleId, String, String)> = Vec::new();
        let bad = |why: &str| {
            Diagnostic::new(
                SYN1106,
                format!("the recorded relation of {} {why}", rname(row)),
            )
        };
        match (given.flat, flat_module, row.flat) {
            (Some(_), Some(m), true) => {
                targets.push((m, row.register.clone(), row.rep.clone()));
            }
            (Some(occ), Some(m), false) => match occ.get(&row.module) {
                Some(paths) if !paths.is_empty() => {
                    for p in paths {
                        let join = |n: &str| {
                            if p.is_empty() {
                                n.to_owned()
                            } else {
                                format!("{p}/{n}")
                            }
                        };
                        let rep = if row.rep.is_empty() {
                            String::new()
                        } else {
                            join(&row.rep)
                        };
                        targets.push((m, join(&row.register), rep));
                    }
                }
                _ => {
                    errors.push(bad("names a module with no occurrence in the flat body"));
                    continue;
                }
            },
            (Some(_), None, _) => {
                errors.push(bad(
                    "cannot be resolved: the golden side is not one flat module",
                ));
                continue;
            }
            (None, _, _) => match modules.get(&row.module) {
                Some(&m) if !given.kept.contains(&m) => {
                    targets.push((m, row.register.clone(), row.rep.clone()));
                }
                Some(_) => {
                    errors.push(bad(
                        "names a module that is a keep boundary, which the pass never sweeps",
                    ));
                    continue;
                }
                None => {
                    errors.push(bad("names a module that the golden side lacks"));
                    continue;
                }
            },
        }
        for (m, reg, rep) in targets {
            let flops_m = names.entry(m.raw()).or_insert_with(|| flops(gold, m));
            let Some(&node) = flops_m.get(&reg) else {
                errors.push(bad(&format!("names {reg}, which is no live flop")));
                continue;
            };
            let want = match row.kind {
                RelationKind::Zero => Want::Const(false),
                RelationKind::One => Want::Const(true),
                RelationKind::Equal | RelationKind::Complement => {
                    let Some(&r) = flops_m.get(&rep) else {
                        errors.push(bad(&format!(
                            "names the representative {rep}, which is no live flop"
                        )));
                        continue;
                    };
                    Want::Eq {
                        rep: r,
                        inv: row.kind == RelationKind::Complement,
                    }
                }
            };
            let key = (m.raw(), node.raw());
            let label = format!("{}.{reg}", gold.module_name(m));
            if let Some(first) = items.get(&key) {
                errors.push(Diagnostic::new(
                    SYN1109,
                    format!(
                        "two recorded relations for {label}: {} and the row of {}",
                        first.label,
                        rname(row)
                    ),
                ));
                continue;
            }
            by_key.insert(key, m);
            items.insert(
                key,
                Item {
                    want,
                    label,
                    run: row.run,
                },
            );
        }
    }
    // 2. The models and the key guard.
    let mut models: BTreeMap<u32, Model> = BTreeMap::new();
    for &m in by_key.values() {
        if models.contains_key(&m.raw()) {
            continue;
        }
        match Model::new(gold, m) {
            Some(model) => {
                models.insert(m.raw(), model);
            }
            None => errors.push(Diagnostic::new(
                SYN1106,
                format!(
                    "module {} has no model of its flops, so its recorded relations cannot be proved",
                    gold.module_name(m)
                ),
            )),
        }
    }
    let reg_idx = |model: &Model, n: NodeId| -> Option<usize> {
        model
            .ids
            .binary_search(&n)
            .ok()
            .map(|k| model.reg_of[k])
            .filter(|&r| r != u32::MAX)
            .map(|r| r as usize)
    };
    for (key, item) in &items {
        let Want::Eq { rep, .. } = &item.want else {
            continue;
        };
        let Some(model) = models.get(&key.0) else {
            continue;
        };
        let (a, b) = (reg_idx(model, NodeId::new(key.1)), reg_idx(model, *rep));
        match (a, b) {
            (Some(a), Some(b)) => {
                if model.merge_key(a) != model.merge_key(b) {
                    errors.push(Diagnostic::new(
                        SYN1107,
                        format!(
                            "the recorded relation of {} joins flops with another clock or asynchronous control than its representative",
                            item.label
                        ),
                    ));
                }
            }
            _ => errors.push(Diagnostic::new(
                SYN1106,
                format!(
                    "the recorded relation of {} names a node that is no flop",
                    item.label
                ),
            )),
        }
    }
    // 3. The chains.
    let held: HashMap<Key, bool> = given
        .held
        .iter()
        .map(|&(m, n, v)| ((m.raw(), n.raw()), v))
        .collect();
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
    // The base of each run, as the pass proved it: on the circuit that the runs before it left.
    let runs: BTreeSet<u32> = items.values().map(|i| i.run).collect();
    let mut bases: BTreeMap<u32, Vec<RunBase>> = BTreeMap::new();
    for &k in &runs {
        let before: BTreeMap<Key, Item> = items
            .iter()
            .filter(|(_, i)| i.run < k)
            .map(|(&key, i)| (key, i.clone()))
            .collect();
        let mut memo_k: HashMap<Key, Res> = HashMap::new();
        let mut per: BTreeMap<u32, RunBase> = BTreeMap::new();
        for &key in before.keys() {
            if held.contains_key(&key) {
                continue;
            }
            if let Ok(r) = root_of(key, &before, &held, &mut memo_k) {
                per.entry(key.0)
                    .or_insert_with(|| RunBase {
                        sub: Vec::new(),
                        rows: Vec::new(),
                    })
                    .sub
                    .push((NodeId::new(key.1), r));
            }
        }
        for (&key, i) in &items {
            if i.run == k && !held.contains_key(&key) {
                per.entry(key.0)
                    .or_insert_with(|| RunBase {
                        sub: Vec::new(),
                        rows: Vec::new(),
                    })
                    .rows
                    .push((NodeId::new(key.1), i.want.clone()));
            }
        }
        for (m, b) in per {
            bases.entry(m).or_default().push(b);
        }
    }
    // 4. The proof, per module.
    let facts = Facts::compute(gold, given.inputs, given.kept);
    let mut per_module: BTreeMap<u32, Vec<(NodeId, Res)>> = BTreeMap::new();
    for (&(m, n), &r) in &resolved {
        per_module.entry(m).or_default().push((NodeId::new(n), r));
    }
    let by_raw: BTreeMap<u32, BModuleId> = by_key.values().map(|m| (m.raw(), *m)).collect();
    let mods: Vec<(BModuleId, u64)> = per_module
        .keys()
        .filter_map(|m| Some((*by_raw.get(m)?, models.get(m)?.ids.len() as u64)))
        .collect();
    let ir: &BitIr = gold;
    let hard_ok = given.hold_complete;
    let done = try_map_costed(
        &mods,
        |x| x.1,
        |_, &(m, _)| {
            let child = job.child(None);
            prove_module(
                ir,
                m,
                &models[&m.raw()],
                (
                    &per_module[&m.raw()],
                    bases.get(&m.raw()).map_or(&[][..], Vec::as_slice),
                ),
                (&facts, given.inputs, hard_ok),
                (opts, &child),
            )
        },
    )
    .map_err(one)?;
    let mut merged = Merged::default();
    let mut pairs: Vec<(Lit, Lit)> = Vec::new();
    for out in done {
        errors.extend(out.errors);
        merged.notes.extend(out.notes);
        pairs.extend(out.pairs);
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    merged.registers = pairs.len() as u64;
    if !pairs.is_empty() {
        gold.replace_uses_many(&pairs).map_err(one)?;
    }
    Ok(merged)
}

/// The proof of the relations of one module.
#[allow(
    clippy::too_many_lines,
    reason = "base, rounds and the account in one place"
)]
fn prove_module(
    ir: &BitIr,
    m: BModuleId,
    model: &Model,
    (set, bases): (&[(NodeId, Res)], &[RunBase]),
    (facts, inputs, hard_ok): (&Facts, &HoldInputs, bool),
    (opts, job): (&CheckOpts, &Job),
) -> Result<ModuleOut, Diagnostic> {
    let mut out = ModuleOut::default();
    let name = ir.module_name(m).to_owned();
    let nr = model.regs.len();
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
                // A relation to itself is no relation (a chain that came back with parity 0).
                _ => Rel::Keep,
            },
        };
    }
    let total = rel.iter().filter(|x| **x != Rel::Keep).count();
    let label = |r: u32| {
        format!(
            "{name}.{}",
            ir.leaf_label(model.regs[r as usize].id)
                .map_or("?", |l| l.0)
        )
    };
    let mut dependents = 0u32;
    let mut undecided: Vec<u32> = Vec::new();
    let mut refuted_hard: Vec<(u32, bool)> = Vec::new();
    // The base at the reference point, one run after the other, each on the circuit that the
    // runs before it left.
    let ctx = BaseCtx::new(inputs, facts, ir, m, model);
    let frozen = vec![false; nr];
    let to_rel = |res: Res| -> Rel {
        match res {
            Res::Const(v) => Rel::Const(v),
            Res::Reg(k, inv) => idx(NodeId::new(k.1)).map_or(Rel::Keep, |rep| Rel::Eq {
                rep: u32::try_from(rep).unwrap_or(u32::MAX),
                inv,
            }),
        }
    };
    let (mut failed, mut und) = (Vec::new(), Vec::new());
    for b in bases {
        let mut c = ctx.clone();
        c.sub = vec![Rel::Keep; nr];
        for &(n, res) in &b.sub {
            if let Some(r) = idx(n) {
                c.sub[r] = to_rel(res);
            }
        }
        let mut direct = vec![Rel::Keep; nr];
        for (n, w) in &b.rows {
            let Some(r) = idx(*n) else { continue };
            direct[r] = match w {
                Want::Const(v) => Rel::Const(*v),
                Want::Eq { rep, inv } => idx(*rep).map_or(Rel::Keep, |q| Rel::Eq {
                    rep: u32::try_from(q).unwrap_or(u32::MAX),
                    inv: *inv,
                }),
            };
        }
        let (f, u) = base::failing(model, &direct, &frozen, &c, opts.budget, job)?;
        failed.extend(f);
        und.extend(u);
    }
    failed.sort_unstable();
    failed.dedup();
    und.sort_unstable();
    und.dedup();
    let base_clean = und.is_empty();
    for &r in &failed {
        rel[r as usize] = Rel::Keep;
        if hard_ok {
            refuted_hard.push((r, true));
        } else {
            dependents += 1;
        }
    }
    for &r in &und {
        rel[r as usize] = Rel::Keep;
        undecided.push(r);
    }
    // The induction.
    let (closing, outcome) = induct::fixed_point(model, rel, &frozen, opts.budget, job)?;
    for d in &outcome.dropped {
        match d.why {
            Why::Refuted if d.round == 1 && hard_ok && base_clean && failed.is_empty() => {
                refuted_hard.push((d.reg, false));
            }
            Why::Refuted => dependents += 1,
            Why::Undecided | Why::Capped => undecided.push(d.reg),
        }
    }
    for (r, base_fails) in &refuted_hard {
        out.errors.push(if *base_fails {
            Diagnostic::new(
                SYN1110,
                format!(
                    "the recorded relation of {} does not hold at the end of the reset phase ({} steps), whatever the start",
                    label(*r),
                    inputs.reset_steps
                ),
            )
        } else {
            Diagnostic::new(
                SYN1111,
                format!(
                    "the recorded relation of {} is not closed under the step although every relation was assumed",
                    label(*r)
                ),
            )
        });
    }
    if !undecided.is_empty() {
        out.notes.push(Diagnostic::new(
            SYN1112,
            format!(
                "module {name}: {} recorded relations were not decided within the conflict budget or the rounds of the induction",
                undecided.len()
            ),
        ));
    }
    let proved = closing.iter().filter(|x| **x != Rel::Keep).count();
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
                    total - proved,
                    outcome.rounds
                ),
            )
            .with_payload(serde_json::json!({
                "module": name,
                "rows": total,
                "proved": proved,
                "dropped": total - proved,
                "dependents": dependents,
                "undecided": undecided.len(),
                "rounds": outcome.rounds,
            })),
        );
    }
    Ok(out)
}
