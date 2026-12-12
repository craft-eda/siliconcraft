//! Register correspondence: constant registers and equal or opposite registers, found by
//! simulation and proved by induction.
//!
//! The method is signal correspondence restricted to registers \[@vaneijk00; @mishchenko08,
//! sections 3.2 and 3.3\]: random simulation forms the candidate classes (`sim.rs`), the
//! classes are proved together by induction and refined to a fixed point (`induct.rs`), and
//! the proved relations are applied: a constant register is replaced by its constant, an equal
//! or opposite register by the representative of its class (or its complement). The gates and
//! registers that nothing reads then go with `Dce`.
//!
//! The reference point (design page "Register correspondence", rules "Free start", "Reset
//! phase" and "Paired start" of the equivalence check): the relations are claimed from step
//! `N = equiv.reset_steps` on, with the listed resets active in the first `N` steps. The proof
//! is the induction of `induct.rs` plus a base at that point (`base.rs`): every relation holds
//! in the state after `N` steps from any start. A register without a reset that only holds its
//! start is therefore no constant, and with `N = 0` nothing is kept. A register is a candidate
//! only when it is a flop; latches, clock gates, cell and instance outputs and module inputs
//! are free in every step.
//!
//! Relation to `SeqConstprop`: this pass finds in one module what the hold pass finds there
//! (a register that holds its reset value is a constant that is closed under the step) and
//! also registers without a reset and equal registers. The hold pass stays for what this one
//! does not do: the facts that cross module boundaries (a constant port of an instance that
//! every parent ties, the reset facts that give the value a register starts at) and runs first.
//! After the stage `lower` the body is one module, so this pass sees every instance in its own
//! context.
//!
//! Soundness: nothing is applied without the base and an induction in which every obligation is
//! proved against the very set that is applied (`induct::fixed_point`: a round re-asks the
//! dependents of the last drops, and `dependents` covers every register that enters an
//! obligation). A candidate that is refuted or not decided within the conflict budget is dropped.
//! `SeqRefinement`, the self-check of the runner, proves the final set again on the input with
//! no search and rebuilds the result as the input with the proved registers replaced; `synth.check` proves the set again on the golden side
//! (`check.rs`), where the registers that the netlist lacks are the ones to remove.
//!
//! Parallel: one task per module (costed by node count), inside a module the simulation runs
//! `sim::COLUMNS` columns in parallel and the induction runs one task per cost-packed group of
//! obligations; the result does not depend on the thread count. The serial parts are the
//! topological order of a module (one pass over its gates), the sort of the class keys of a
//! simulation round, the cutting of the obligations into tasks and the merge of verdicts, each
//! one pass over the registers or the gates of the module. Memory: threads times the larger of
//! the simulation tables (`COLUMNS * nodes * 8` bytes) and one induction task (`induct`).

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "short names for the nodes of the formulas; the node count of a design is below 2^32 (`MAX_NODES`), so a local number fits a `u32`"
)]

pub(crate) mod base;
pub(crate) mod check;
mod induct;
mod model;
mod sim;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeId};
use sc_check::CheckOpts;
use sc_kernel::{Env, Job, try_map, try_map_costed};

use self::base::{GoldBase, Status, Want};
use self::induct::{Rel, Verified};
use self::model::{Kind, Model};
use crate::codes::{SYN1101, SYN1102, SYN1103, SYN1120, SYN1121};
use crate::dce::BitSubject;
use crate::stored::{RelationKind, RelationRow};
use sc_api::fact::Fact;
use sc_pass::{Check, CheckKind, InPassRule, IrKind, Mismatch, Pass, PassMeta};
use sc_sim::mix;

/// A proved relation of one register, by node ID.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Proved {
    /// The register is this constant.
    Const(bool),
    /// The register equals `rep`, complemented when `inv`.
    Eq {
        /// The representative.
        rep: NodeId,
        /// Whether the register is the complement.
        inv: bool,
    },
}

/// What the analysis of one module found and did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModuleSweep {
    /// The module name.
    pub module: String,
    /// The flops of the module.
    pub registers: u32,
    /// Constant candidates of the simulation.
    pub candidate_const: u32,
    /// Merge candidates (registers that join a class of another).
    pub candidate_merge: u32,
    /// Constants proved and applied.
    pub proved_const: u32,
    /// Registers merged into another (equal or opposite) and applied.
    pub proved_merge: u32,
    /// Of the proved registers (constants and merged), those without any reset control: their
    /// start is free, which the sign-off pairing by name does not express (design page).
    pub proved_no_reset: u32,
    /// Of the proved registers (constants and merged), those without an asynchronous reset: a
    /// register that the external sign-off cannot pair by name and whose start before the end
    /// of the reset phase it does not know (design page). Includes `proved_no_reset`.
    pub proved_no_async: u32,
    /// Obligations refuted by a counterexample.
    pub refuted: u32,
    /// Obligations dropped on the conflict budget or the round cap.
    pub undecided: u32,
    /// Simulation rounds, steps per lane, induction rounds, solver calls and conflicts.
    pub sim_rounds: u32,
    /// Steps run in every lane.
    pub sim_steps: u64,
    /// The last simulation round that changed the classes (the last round that changed the number
    /// of classes or of constant candidates).
    pub sim_last_change: u32,
    /// Rounds of the fixed point.
    pub rounds: u32,
    /// Solver calls.
    pub calls: u64,
    /// Conflicts of all calls.
    pub conflicts: u64,
    /// Tasks of all rounds.
    pub tasks: u64,
    /// Flops whose asynchronous control reads their own output: the pass reads their output as
    /// a free value (`Reg::cut`, `SYN1120`).
    pub async_loops: u32,
    /// The names of the first of them.
    pub async_loop_names: Vec<String>,
}

/// The final set of a module: the relation of each register that has one, by node ID, sorted.
pub type ModuleSet = Vec<(NodeId, Proved)>;

/// The result of the analysis of one module.
pub(crate) struct Analysis {
    pub(crate) set: ModuleSet,
    pub(crate) sweep: ModuleSweep,
    pub(crate) work: u64,
}

/// Which registers may be removed and which may only serve as representatives.
#[derive(Clone, Debug, Default)]
pub(crate) struct Scope {
    /// The registers that are not candidates at all: nothing reads them.
    pub unread: BTreeSet<NodeId>,
}

/// The most times the refuted registers of a class are tried against another representative
/// (our own value; a retry proves only the new relations, see `induct::fixed_point`).
const RETRIES: u32 = 64;

/// The candidates of `rel` (not frozen) that do not hold at the reference point on the golden
/// side before any substitution, and those that are not decided (`base.rs`): the registers are
/// found there by name, in every occurrence of the module under `hier.mode = flat`. A name the
/// golden side does not have counts as failing.
fn gold_base(
    (gold, flat): (&GoldBase, bool),
    (ir, m, model): (&BitIr, BModuleId, &Model),
    rel: &[Rel],
    frozen: &[bool],
    budget: sc_sat::Budget,
    job: &Job,
) -> Result<(Vec<u32>, Vec<u32>), Diagnostic> {
    let module = ir.module_name(m);
    let name = |r: u32| ir.leaf_label(model.regs[r as usize].id).map(|l| l.0);
    let mut rows: Vec<(BModuleId, NodeId, Want)> = Vec::new();
    let mut of_row: Vec<u32> = Vec::new();
    let mut failed: Vec<u32> = Vec::new();
    for (r, x) in rel.iter().enumerate() {
        if *x == Rel::Keep || frozen[r] {
            continue;
        }
        let r = u32::try_from(r).unwrap_or(u32::MAX);
        let rep = match *x {
            Rel::Eq { rep, .. } => name(rep),
            _ => Some(""),
        };
        let (Some(reg), Some(rep)) = (name(r), rep) else {
            failed.push(r);
            continue;
        };
        match gold.targets(module, flat, reg, rep) {
            Err(_) => failed.push(r),
            Ok(ts) => {
                for (gm, node, repn) in ts {
                    let want = match (*x, repn) {
                        (Rel::Const(v), _) => Want::Const(v),
                        (Rel::Eq { inv, .. }, Some(q)) => Want::Eq { rep: q, inv },
                        _ => {
                            failed.push(r);
                            continue;
                        }
                    };
                    rows.push((gm, node, want));
                    of_row.push(r);
                }
            }
        }
    }
    let mut undecided: Vec<u32> = Vec::new();
    for (r, st) in of_row.iter().zip(gold.failing(&rows, budget, job)?) {
        match st {
            Status::Holds => {}
            Status::Fails | Status::NoModel => failed.push(*r),
            Status::Undecided => undecided.push(*r),
        }
    }
    failed.sort_unstable();
    failed.dedup();
    undecided.sort_unstable();
    undecided.dedup();
    undecided.retain(|r| failed.binary_search(r).is_err());
    Ok((failed, undecided))
}

/// Two 64-lane simulation words: word 0 holds SAT counterexamples, word 1 random inputs.
type WordPair = (u64, u64);

/// Buckets of class members keyed by `(base_sim_key, next_state_signature)`.
type ClassBuckets = BTreeMap<(Option<u64>, Option<WordPair>), Vec<usize>>;

/// Initializes 2x64-lane input and stored-register words from SAT counterexamples (`cex`, word 0)
/// and deterministic random bits (word 1 and unused word-0 entries), respecting `next` and
/// `before` equivalences.
fn seed_cex_state(
    m: &Model,
    before: &[Rel],
    next: &[Rel],
    refuted: &[usize],
    cex: &[induct::Cex],
    seed: u64,
) -> (Vec<WordPair>, Vec<WordPair>) {
    let mut val: Vec<(u64, u64)> = Vec::with_capacity(m.kind.len());
    for (k, kind) in m.kind.iter().enumerate() {
        let w = if *kind == Kind::Const {
            (0, 0)
        } else {
            let h = mix(seed ^ mix(k as u64 + 1));
            (h, mix(h ^ 0xA5A5_5A5A_1234_5678))
        };
        val.push(w);
    }
    for (b, c) in cex.iter().take(64).enumerate() {
        let mask = 1u64 << b;
        for &(k, v) in &c.free {
            let slot = &mut val[k as usize].0;
            if v {
                *slot |= mask;
            } else {
                *slot &= !mask;
            }
        }
        for &(r, v) in &c.regs {
            let k = m.regs[r as usize].node;
            let slot = &mut val[k].0;
            if v {
                *slot |= mask;
            } else {
                *slot &= !mask;
            }
        }
    }
    let mut stored: Vec<(u64, u64)> = m.regs.iter().map(|g| val[g.node]).collect();
    for (r, x) in next.iter().enumerate() {
        if let Rel::Const(v) = *x {
            stored[r] = if v { (!0, !0) } else { (0, 0) };
        }
    }
    for (r, x) in next.iter().enumerate() {
        if let Rel::Eq { rep, inv } = *x {
            let mut cur = rep as usize;
            let mut parity = inv;
            while let Rel::Eq { rep: nxt, inv: i2 } = next[cur] {
                if cur == nxt as usize {
                    break;
                }
                cur = nxt as usize;
                parity ^= i2;
            }
            let base = if let Rel::Const(v) = next[cur] {
                if v { (!0, !0) } else { (0, 0) }
            } else {
                stored[cur]
            };
            stored[r] = if parity { (!base.0, !base.1) } else { base };
        }
    }
    // Every refuted register in `before` assumed `r == rep ^ inv` at the start of the step.
    for &r in refuted {
        if let Rel::Eq { rep, inv } = before[r]
            && !m.regs[r].cut
        {
            let base = stored[rep as usize];
            stored[r] = if inv { (!base.0, !base.1) } else { base };
        }
    }
    for (r, g) in m.regs.iter().enumerate() {
        if !g.cut {
            val[g.node] = stored[r];
        }
    }
    (val, stored)
}

/// Simulation class partition inputs passed to [`split_by_cex`].
struct CandClasses<'a> {
    by_key: &'a [(WordPair, u32)],
    reference: &'a [bool],
    key: &'a [WordPair],
}

/// Evaluates 1 step of `m` over two 64-lane words from `seed_cex_state` and computes the next-state
/// signature for each `Rel::Keep` register in classes with a refuted member.
fn split_by_cex(
    m: &Model,
    before: &[Rel],
    next: &[Rel],
    cands: &CandClasses<'_>,
    refuted: &[usize],
    cex: &[induct::Cex],
    seed: u64,
) -> Vec<Option<WordPair>> {
    let (by_key, cand_ref, cand_key) = (cands.by_key, cands.reference, cands.key);
    let nr = m.regs.len();
    let (mut val, stored) = seed_cex_state(m, before, next, refuted, cex, seed);
    let lit = |val: &[(u64, u64)], l: model::Ll| -> (u64, u64) {
        let v = val[l.node()];
        if l.neg() { (!v.0, !v.1) } else { v }
    };
    let mux = |c: (u64, u64), a: (u64, u64), b: (u64, u64)| -> (u64, u64) {
        ((c.0 & a.0) | (!c.0 & b.0), (c.1 & a.1) | (!c.1 & b.1))
    };
    for &g in &m.order {
        let g = g as usize;
        if m.kind[g] == Kind::Reg {
            let r = m.reg_of[g] as usize;
            if let Some((c, sets)) = m.regs[r].asynch {
                let a = lit(&val, c);
                let aval = if sets { (!0, !0) } else { (0, 0) };
                val[g] = mux(a, aval, stored[r]);
            }
            continue;
        }
        let [a, b] = m.fan[g];
        let (x, y) = (lit(&val, a), lit(&val, b));
        val[g] = if m.kind[g] == Kind::And {
            (x.0 & y.0, x.1 & y.1)
        } else {
            (x.0 ^ y.0, x.1 ^ y.1)
        };
    }
    let mut sig = vec![None; nr];
    let mut done_class = BTreeSet::new();
    for &r in refuted {
        let lo = by_key.partition_point(|x| x.0 < cand_key[r]);
        if !done_class.insert(lo) {
            continue;
        }
        let hi = by_key.partition_point(|x| x.0 <= cand_key[r]);
        for &(_, c) in &by_key[lo..hi] {
            let c = c as usize;
            if next[c] != Rel::Keep {
                continue;
            }
            let g = &m.regs[c];
            let mut n = lit(&val, g.d);
            if let Some(e) = g.en {
                n = mux(lit(&val, e), n, stored[c]);
            }
            for (ctrl, sets) in [g.sync, g.asynch].into_iter().flatten() {
                let cval = if sets { (!0, !0) } else { (0, 0) };
                n = mux(lit(&val, ctrl), cval, n);
            }
            if cand_ref[c] {
                n = (!n.0, !n.1);
            }
            sig[c] = Some(n);
        }
    }
    sig
}

/// Finds and proves the relations of module `m`.
///
/// # Errors
/// The errors of the job (`KRN0002`, `KRN0003`).
#[allow(
    clippy::too_many_lines,
    reason = "one analysis in phases, each commented"
)]
pub(crate) fn analyse(
    ir: &BitIr,
    m: BModuleId,
    opts: &CheckOpts,
    scope: &Scope,
    (gold, flat, facts): (&GoldBase, bool, &crate::seq_constprop::facts::Facts),
    job: &Job,
) -> Result<Option<Analysis>, Diagnostic> {
    let Some(model) = Model::new(ir, m) else {
        return Ok(None);
    };
    let nr = model.regs.len();
    if nr == 0 {
        return Ok(None);
    }
    let live = |r: usize| !scope.unread.contains(&model.regs[r].id);
    let seed = mix(opts.seed ^ mix(u64::from(m.raw()) + 1));
    let ctx = base::BaseCtx::new(gold.inputs(), facts, ir, m, &model);
    let cand = sim::candidates(&model, seed, &ctx);
    let mut rel = vec![Rel::Keep; nr];
    let cut: Vec<usize> = (0..nr).filter(|&r| model.regs[r].cut).collect();
    let mut sweep = ModuleSweep {
        async_loops: u32::try_from(cut.len()).unwrap_or(u32::MAX),
        async_loop_names: cut
            .iter()
            .take(3)
            .filter_map(|&r| reg_name(ir, model.regs[r].id).ok())
            .collect(),
        module: ir.module_name(m).to_owned(),
        registers: u32::try_from(nr).unwrap_or(u32::MAX),
        sim_rounds: cand.rounds,
        sim_steps: cand.steps,
        sim_last_change: cand.last_change,
        ..ModuleSweep::default()
    };
    // The classes: registers with equal keys that are not constant, in register order.
    let mut by_key: Vec<((u64, u64), u32)> = (0..nr)
        .filter(|&r| live(r) && !cand.constant[r])
        .map(|r| (cand.key[r], u32::try_from(r).unwrap_or(u32::MAX)))
        .collect();
    by_key.sort_unstable();
    let mut i = 0;
    while i < by_key.len() {
        let mut j = i + 1;
        while j < by_key.len() && by_key[j].0 == by_key[i].0 {
            j += 1;
        }
        if j - i >= 2 {
            let class = &by_key[i..j];
            // The representative is the first register of the class.
            let rep = class[0].1 as usize;
            for &(_, r) in class {
                let r = r as usize;
                if r != rep {
                    rel[r] = Rel::Eq {
                        rep: u32::try_from(rep).unwrap_or(u32::MAX),
                        inv: cand.reference[r] ^ cand.reference[rep],
                    };
                    sweep.candidate_merge += 1;
                }
            }
        }
        i = j;
    }
    for (r, slot) in rel.iter_mut().enumerate() {
        if live(r) && cand.constant[r] {
            *slot = Rel::Const(cand.reference[r]);
            sweep.candidate_const += 1;
        }
    }
    // The fixed point, then a new representative for each register that was refuted against its
    // one: a class of the simulation can hold registers that differ (the simulation has not
    // told them apart) and the representative is only the first of them. The refuted registers
    // are tried against the next register of the class that has no relation of its own
    // [@vaneijk00, p. 816: the class is refined]; the relations proved so far are proved again.
    let mut tried: Vec<Vec<u32>> = vec![Vec::new(); nr];
    for (r, x) in rel.iter().enumerate() {
        if let Rel::Eq { rep, .. } = *x {
            tried[r].push(rep);
        }
    }
    let mut total = induct::Outcome::default();
    let mut frozen = vec![false; nr];
    let module_name = ir.module_name(m);
    let reg_label = |r: usize| ir.leaf_label(model.regs[r].id).map(|l| l.0);
    // Lazily bucket a class's members by their golden free-start simulation key at step `N` so
    // retries never re-test pairs that already differ in `BaseSim`.
    let mut sim_buckets: BTreeMap<usize, BTreeMap<Option<u64>, Vec<usize>>> = BTreeMap::new();
    for attempt in 0..RETRIES {
        // The relations that are not proved yet must first hold at the reference point.
        let before = rel.clone();
        let (failed, undecided) = gold_base(
            (gold, flat),
            (ir, m, &model),
            &rel,
            &frozen,
            opts.budget,
            job,
        )?;
        total.refuted += u32::try_from(failed.len()).unwrap_or(u32::MAX);
        total.undecided += u32::try_from(undecided.len()).unwrap_or(u32::MAX);
        for r in failed.iter().chain(&undecided) {
            rel[*r as usize] = Rel::Keep;
        }
        let (next, out) = induct::fixed_point(
            &model,
            rel.clone(),
            &frozen,
            opts.budget,
            // The pass never escalates: what it keeps is what the plain budget decides.
            &mut induct::Ladder::new(opts.budget, 0),
            job,
        )?;
        total.rounds += out.rounds;
        total.refuted += out.refuted;
        total.undecided += out.undecided;
        total.capped += out.capped;
        total.calls += out.calls;
        total.conflicts += out.conflicts;
        total.tasks += out.tasks;
        let refuted: Vec<usize> = (0..nr)
            .filter(|&r| matches!(before[r], Rel::Eq { .. }) && next[r] == Rel::Keep)
            .collect();
        rel = next;
        for (f, x) in frozen.iter_mut().zip(&rel) {
            *f = *x != Rel::Keep;
        }
        if refuted.is_empty() || attempt + 1 == RETRIES {
            break;
        }
        let ind_sig = split_by_cex(
            &model,
            &before,
            &rel,
            &CandClasses {
                by_key: &by_key,
                reference: &cand.reference,
                key: &cand.key,
            },
            &refuted,
            &out.cex,
            seed ^ mix(u64::from(attempt) + 1),
        );
        let mut refuted_mark = vec![false; nr];
        for &r in &refuted {
            refuted_mark[r] = true;
        }
        let mut class_ind: BTreeMap<usize, ClassBuckets> = BTreeMap::new();
        let mut any = false;
        for &r in &refuted {
            let lo = by_key.partition_point(|x| x.0 < cand.key[r]);
            let hi = by_key.partition_point(|x| x.0 <= cand.key[r]);
            if let std::collections::btree_map::Entry::Vacant(slot) = sim_buckets.entry(lo) {
                let mut map: BTreeMap<Option<u64>, Vec<usize>> = BTreeMap::new();
                for &(_, c) in &by_key[lo..hi] {
                    let c = c as usize;
                    let k = match reg_label(c) {
                        Some(name) => {
                            gold.base_sim_key(module_name, flat, name, cand.reference[c])?
                        }
                        None => None,
                    };
                    map.entry(k).or_default().push(c);
                }
                slot.insert(map);
            }
            let base_buckets = &sim_buckets[&lo];
            let buckets = class_ind.entry(lo).or_insert_with(|| {
                let mut map: ClassBuckets = BTreeMap::new();
                for (&bk, list) in base_buckets {
                    for &c in list {
                        map.entry((bk, ind_sig[c])).or_default().push(c);
                    }
                }
                map
            });
            let Some(my_name) = reg_label(r) else {
                continue;
            };
            let my_base = gold.base_sim_key(module_name, flat, my_name, cand.reference[r])?;
            let pick_from = |list: &[usize]| -> Result<Option<usize>, Diagnostic> {
                for &c in list {
                    if c != r
                        && rel[c] == Rel::Keep
                        && !tried[r].contains(&(c as u32))
                        && (!refuted_mark[c] || c < r)
                        && let Some(c_name) = reg_label(c)
                        && !gold.eq_fails_sim(
                            module_name,
                            flat,
                            my_name,
                            c_name,
                            cand.reference[r] ^ cand.reference[c],
                        )?
                    {
                        return Ok(Some(c));
                    }
                }
                Ok(None)
            };
            let mut rep = match buckets.get(&(my_base, ind_sig[r])) {
                Some(list) => pick_from(list)?,
                None => None,
            };
            if rep.is_none()
                && my_base.is_some()
                && let Some(list) = buckets.get(&(None, ind_sig[r]))
            {
                rep = pick_from(list)?;
            }
            if let Some(m) = rep {
                rel[r] = Rel::Eq {
                    rep: m as u32,
                    inv: cand.reference[r] ^ cand.reference[m],
                };
                tried[r].push(m as u32);
                any = true;
            }
        }
        if !any {
            break;
        }
    }
    let out = total;
    sweep.refuted = out.refuted;
    sweep.undecided = out.undecided + out.capped;
    sweep.rounds = out.rounds;
    sweep.calls = out.calls;
    sweep.conflicts = out.conflicts;
    sweep.tasks = out.tasks;
    let mut set: ModuleSet = Vec::new();
    for (r, x) in rel.iter().enumerate() {
        let id = model.regs[r].id;
        if *x != Rel::Keep && model.regs[r].asynch.is_none() && model.regs[r].sync.is_none() {
            sweep.proved_no_reset += 1;
        }
        if *x != Rel::Keep && model.regs[r].asynch.is_none() {
            sweep.proved_no_async += 1;
        }
        match *x {
            Rel::Keep => {}
            Rel::Const(v) => {
                sweep.proved_const += 1;
                set.push((id, Proved::Const(v)));
            }
            Rel::Eq { rep, inv } => {
                sweep.proved_merge += 1;
                set.push((
                    id,
                    Proved::Eq {
                        rep: model.regs[rep as usize].id,
                        inv,
                    },
                ));
            }
        }
    }
    set.sort_by_key(|x| x.0);
    Ok(Some(Analysis {
        set,
        sweep,
        work: job.progress().done,
    }))
}

/// The literal that replaces a proved register.
fn replacement(p: Proved) -> Lit {
    match p {
        Proved::Const(false) => Lit::FALSE,
        Proved::Const(true) => Lit::TRUE,
        Proved::Eq { rep, inv } => Lit::new(rep, inv),
    }
}

/// The substitution pairs of the sets, in module order.
fn pairs_of(sets: &[(BModuleId, ModuleSet)]) -> Vec<(Lit, Lit)> {
    sets.iter()
        .flat_map(|(_, s)| s.iter())
        .map(|&(id, p)| (Lit::new(id, false), replacement(p)))
        .collect()
}

/// The proved sets that the pass hands to its refinement: the evidence of one run.
pub type Record = Vec<(BModuleId, ModuleSet)>;

/// A relation of the last run, by name.
#[derive(Clone, Debug)]
struct Row {
    module: String,
    register: String,
    kind: RelationKind,
    rep: String,
}

/// The name of register `id` of the module that holds it, or an error naming the node.
fn reg_name(ir: &BitIr, id: NodeId) -> Result<String, Diagnostic> {
    ir.leaf_label(id).map(|l| l.0.to_owned()).ok_or_else(|| {
        Diagnostic::new(
            SYN1103,
            format!("the register {id} has no name, so its relation cannot be recorded"),
        )
    })
}

/// The pass: finds the relations of every module that is not a keep boundary and applies them.
#[derive(Debug)]
pub struct Scorr {
    opts: CheckOpts,
    gold: Arc<GoldBase>,
    flat: bool,
    /// The relations of the last run by name, sorted by module and register.
    rows: Vec<Row>,
    /// What the last run did, by module in ID order, modules with a flop only.
    pub modules: Vec<ModuleSweep>,
}

impl Scorr {
    /// The pass and its refinement. `opts.budget` is the conflict budget of one solver call;
    /// `gold` is the golden side before any substitution, on which the base of every relation
    /// is asked (`base.rs`); `flat` says that the module of the run is the flat body.
    #[must_use]
    pub fn new(opts: CheckOpts, gold: Arc<GoldBase>, flat: bool) -> (Scorr, SeqRefinement) {
        (
            Scorr {
                opts,
                gold: gold.clone(),
                flat,
                rows: Vec::new(),
                modules: Vec::new(),
            },
            SeqRefinement::new(opts, gold, flat),
        )
    }

    /// The relations of the last run as rows of the record: `run` is the number of this run
    /// (`SeqRelations::next_run`) and `flat` says whether the module is the flat body.
    #[must_use]
    pub fn rows(&self, run: u32, flat: bool) -> Vec<RelationRow> {
        self.rows
            .iter()
            .map(|r| RelationRow {
                run,
                flat,
                module: r.module.clone(),
                register: r.register.clone(),
                kind: r.kind,
                rep: r.rep.clone(),
            })
            .collect()
    }

    /// The register bits replaced by a constant by the last run.
    #[must_use]
    pub fn constants(&self) -> u32 {
        self.modules.iter().map(|m| m.proved_const).sum()
    }

    /// The register bits merged into another by the last run.
    #[must_use]
    pub fn merged(&self) -> u32 {
        self.modules.iter().map(|m| m.proved_merge).sum()
    }

    /// The sum of a count over the modules.
    #[must_use]
    pub fn total(&self, f: impl Fn(&ModuleSweep) -> u64) -> u64 {
        self.modules.iter().map(f).sum()
    }

    /// The notes of the last run: `SYN1101` per module that lost register bits, `SYN1102`
    /// per module with obligations that were not decided and `SYN1120` per module with flops
    /// whose asynchronous control reads their own output.
    #[must_use]
    pub fn notes(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for s in &self.modules {
            if s.proved_const + s.proved_merge > 0 {
                out.push(
                    Diagnostic::new(
                        SYN1101,
                        format!(
                            "module {}: {} register bits replaced by a constant and {} merged into another, of {} candidates, in {} rounds",
                            s.module,
                            s.proved_const,
                            s.proved_merge,
                            s.candidate_const + s.candidate_merge,
                            s.rounds
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "module": s.module,
                        "constants": s.proved_const,
                        "merged": s.proved_merge,
                        "candidates": s.candidate_const + s.candidate_merge,
                        "refuted": s.refuted,
                        "rounds": s.rounds,
                    })),
                );
            }
            if s.async_loops > 0 {
                out.push(
                    Diagnostic::new(
                        SYN1120,
                        format!(
                            "module {}: {} flops whose asynchronous control reads their own output are read as a free value (first: {})",
                            s.module,
                            s.async_loops,
                            s.async_loop_names.join(", ")
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "module": s.module,
                        "flops": s.async_loops,
                        "names": s.async_loop_names,
                    })),
                );
            }
            if s.undecided > 0 {
                out.push(Diagnostic::new(
                    SYN1102,
                    format!(
                        "module {}: {} candidates were dropped on the conflict budget or the round cap",
                        s.module, s.undecided
                    ),
                ));
            }
        }
        out
    }
}

/// The unread registers of module `m`, which are no candidates.
fn unread_regs(ir: &BitIr, mods: &[BModuleId]) -> BTreeSet<NodeId> {
    // One walk of the module boundary; instance inputs count as read (the walk is per
    // module and does not look into the instance tree), so this is the conservative side.
    let _ = mods;
    ir.unread_nodes()
        .map(|v| {
            v.into_iter()
                .filter(|&n| ir.node_kind(n) == sc_bit::NodeKind::Dff)
                .collect()
        })
        .unwrap_or_default()
}

impl Scorr {
    /// The description of the pass. The id keeps the metric names `synth.scorr.*`. The
    /// relations are proved by induction, and an obligation that is undecided is dropped.
    pub const META: PassMeta = PassMeta::new(
        "scorr",
        "Merge the constant and the equal or opposite registers that induction proves",
        IrKind::Bit,
    )
    .with_parts(&[Fact::Bit], &[Fact::Bit])
    .with_knobs(&[
        "synth",
        "run.self_check",
        "equiv.reset_steps",
        "check",
        "sat",
    ])
    .with_codes(&[
        "SYN1101", "SYN1102", "SYN1103", "SYN1119", "SYN1120", "SYN1121",
    ])
    .with_facts(&[Fact::Bit], &[], &[Fact::Netlist])
    .with_after(&["seq_constprop"])
    .with_gate("synth.scorr")
    .with_check(CheckKind::Claims {
        in_pass: InPassRule::DropUndecided,
        conflicts: "sat.inproc_conflicts",
    });
}

impl Pass<BitSubject> for Scorr {
    type Evidence = Record;

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut BitSubject, env: &mut Env) -> Result<Record, Diagnostic> {
        self.modules.clear();
        self.rows.clear();
        let ir = &subject.ir;
        let kept: BTreeSet<u32> = subject.kept.iter().map(|m| m.raw()).collect();
        let mods: Vec<BModuleId> = ir
            .modules()
            .into_iter()
            .filter(|m| !kept.contains(&m.raw()))
            .collect();
        let scope = Scope {
            unread: unread_regs(ir, &mods),
        };
        let facts =
            crate::seq_constprop::facts::Facts::compute(ir, self.gold.inputs(), &subject.kept);
        let cost: Vec<u64> = mods.iter().map(|&m| ir.nodes_of(m).len() as u64).collect();
        let items: Vec<(BModuleId, u64)> = mods.iter().copied().zip(cost).collect();
        let job = &env.job;
        let done = try_map_costed(
            &items,
            |x| x.1,
            |_, &(m, _)| {
                let child = job.child(None);
                analyse(
                    ir,
                    m,
                    &self.opts,
                    &scope,
                    (&self.gold, self.flat, &facts),
                    &child,
                )
            },
        )?;
        let mut sets: Vec<(BModuleId, ModuleSet)> = Vec::new();
        for (&(m, _), a) in items.iter().zip(done) {
            let Some(a) = a else { continue };
            job.charge(a.work)?;
            self.modules.push(a.sweep);
            if !a.set.is_empty() {
                let module = ir.module_name(m).to_owned();
                for &(id, p) in &a.set {
                    let register = reg_name(ir, id)?;
                    let (kind, rep) = match p {
                        Proved::Const(false) => (RelationKind::Zero, String::new()),
                        Proved::Const(true) => (RelationKind::One, String::new()),
                        Proved::Eq { rep, inv } => (
                            if inv {
                                RelationKind::Complement
                            } else {
                                RelationKind::Equal
                            },
                            reg_name(ir, rep)?,
                        ),
                    };
                    self.rows.push(Row {
                        module: module.clone(),
                        register,
                        kind,
                        rep,
                    });
                }
                sets.push((m, a.set));
            }
        }
        self.rows
            .sort_by(|a, b| (&a.module, &a.register).cmp(&(&b.module, &b.register)));
        let pairs = pairs_of(&sets);
        if !pairs.is_empty() {
            subject.ir.replace_uses_many(&pairs)?;
        }
        Ok(sets)
    }
}

/// The self-check of the pass: the final set is proved again on the input with no search, and
/// the result is the input with the proved registers replaced.
#[derive(Debug)]
pub struct SeqRefinement {
    opts: CheckOpts,
    gold: Arc<GoldBase>,
    flat: bool,
    /// What the last check could not decide again, by module in module order.
    open: Mutex<Vec<Open>>,
}

/// The relations that the re-proof left open in one module.
#[derive(Clone, Debug)]
struct Open {
    module: String,
    count: u32,
    first: String,
}

impl SeqRefinement {
    fn new(opts: CheckOpts, gold: Arc<GoldBase>, flat: bool) -> SeqRefinement {
        SeqRefinement {
            opts,
            gold,
            flat,
            open: Mutex::new(Vec::new()),
        }
    }

    /// The same check with another conflict budget for the proofs it asks again.
    #[must_use]
    pub fn with_budget(mut self, budget: sc_sat::Budget) -> SeqRefinement {
        self.opts.budget = budget;
        self
    }

    fn open_rows(&self) -> Vec<Open> {
        self.open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// `SYN1121` per module with relations that the last check did not decide again within
    /// the budget, in module order (empty when none).
    #[must_use]
    pub fn notes(&self) -> Vec<Diagnostic> {
        let c = self
            .opts
            .budget
            .conflicts
            .map_or_else(|| "an unlimited number of".to_owned(), |c| c.to_string());
        self.open_rows()
            .iter()
            .map(|o| {
                Diagnostic::new(
                    SYN1121,
                    format!(
                        "module {}: {} of the relations the pass applied were not decided again within {c} conflicts ({})",
                        o.module, o.count, o.first
                    ),
                )
                .with_payload(serde_json::json!({
                    "module": o.module,
                    "relations": o.count,
                    "first": o.first,
                }))
            })
            .collect()
    }

    /// The relations that the last check did not decide again.
    #[must_use]
    pub fn undecided(&self) -> u32 {
        self.open_rows().iter().map(|o| o.count).sum()
    }
}

/// The relations of `set` as a table over the registers of `model`, or the first ID that is
/// not a flop of the module.
fn table(model: &Model, set: &ModuleSet) -> Result<Vec<Rel>, NodeId> {
    let find = |id: NodeId| model.ids.binary_search(&id).ok();
    let reg_at = |id: NodeId| find(id).map(|k| model.reg_of[k]).filter(|&r| r != u32::MAX);
    let mut rel = vec![Rel::Keep; model.regs.len()];
    for &(id, p) in set {
        let r = reg_at(id).ok_or(id)? as usize;
        rel[r] = match p {
            Proved::Const(v) => Rel::Const(v),
            Proved::Eq { rep, inv } => Rel::Eq {
                rep: reg_at(rep).ok_or(rep)?,
                inv,
            },
        };
    }
    Ok(rel)
}

impl Check<BitSubject> for SeqRefinement {
    type Evidence = Record;

    fn check(
        &self,
        before: &BitSubject,
        after: &BitSubject,
        sets: &Record,
        env: &Env,
        _patterns: u32,
    ) -> Result<Vec<Mismatch>, Diagnostic> {
        let fail = |what: String| Err(Diagnostic::new(SYN1103, what));
        if sets.is_empty() {
            return if before.ir.content_eq(&after.ir) {
                Ok(Vec::new())
            } else {
                fail("the pass proved nothing and still changed the Bit IR".to_owned())
            };
        }
        let job = &env.job;
        let verdicts = try_map(sets, |_, (m, set)| {
            let Some(model) = Model::new(&before.ir, *m) else {
                return Ok(Err("the module has no model".to_owned()));
            };
            let rel = match table(&model, set) {
                Ok(r) => r,
                Err(id) => return Ok(Err(format!("{id} is not a flop of the module"))),
            };
            let child = job.child(None);
            let none = vec![false; rel.len()];
            let (failed, undecided) = gold_base(
                (&self.gold, self.flat),
                (&before.ir, *m, &model),
                &rel,
                &none,
                self.opts.budget,
                &child,
            )?;
            let name = |r: u32| model.ids[model.regs[r as usize].node];
            if let Some(&r) = failed.first() {
                return Ok(Err(format!(
                    "module {}: register {} does not hold at the reference point",
                    before.ir.module_name(*m),
                    name(r)
                )));
            }
            let mut open = undecided;
            match induct::verify(&model, &rel, self.opts.budget, &child)? {
                Verified::Proved => {}
                Verified::Failed(e) => {
                    return Ok(Err(format!("module {}: {e}", before.ir.module_name(*m))));
                }
                Verified::Open(more) => open.extend(more),
            }
            // A register that the base and the step both left open counts once.
            open.sort_unstable();
            open.dedup();
            Ok(Ok(open.first().map(|&r| Open {
                module: before.ir.module_name(*m).to_owned(),
                count: u32::try_from(open.len()).unwrap_or(u32::MAX),
                first: format!("register {}", name(r)),
            })))
        })?;
        let mut rows = Vec::new();
        for v in verdicts {
            match v {
                Err(why) => return fail(format!("the final set is not proved again: {why}")),
                Ok(Some(o)) => rows.push(o),
                Ok(None) => {}
            }
        }
        *self
            .open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = rows;
        let mut expect = before.ir.clone();
        expect.replace_uses_many(&pairs_of(sets))?;
        if !expect.content_eq(&after.ir) {
            return fail(
                "the result is not the input with the proved registers replaced".to_owned(),
            );
        }
        Ok(Vec::new())
    }
}
