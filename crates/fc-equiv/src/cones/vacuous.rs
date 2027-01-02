//! The proof that gold never defines a compared bit, for the bits that no run from reset defines
//! ([`super::cover`]).
//!
//! The cone of a bit shows only the x that starts in it. A register that stores an x in every step
//! holds x from the next step on, and the cone that reads it does not show that. So the search
//! goes through the registers: the bits whose next value is always undefined are encoded as x
//! ([`craft_model::step::one_step`] with `stuck`), which can make more bits undefined, once for
//! each step before the first compared one. An input pin of a cell is compared in the reset phase
//! too, from step 1 on, where the map need not hold: there one step counts, and every state of gold.
//!
//! With several clocks nothing is known about the order of their edges. A register that stores an x at
//! every edge of its clock holds one after the reset phase, in which each clock has one, and that is
//! the only step through the registers. In the phase itself no register counts.
//!
//! "Always" is for every state that the map allows and every input: random states first, and a
//! question to the proof engine for what they leave. A state that defines a bit may be out of
//! reach, so a bit that some state defines is not decided here.
//!
//! Cost: nothing when every bit has a run that defines it. Else one simulation of the "undefined"
//! logic, and the logic is encoded again only when a register bit is always undefined.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_kernel::{Job, try_map};
use craft_model::miter::RegBitRef;
use craft_model::step::Step;
use craft_model_aig::Lit;
use craft_prove::Verdict;

use super::base::cone_of;
use super::graph::{Edge, Graph, mix};
use super::map::RegisterMap;
use super::points::{Effort, ask};
use super::view::{Logic, Word, get, reached, run};

/// The words of 64 states.
const WORDS: u64 = 16;

/// The compared bits that the search is about, by position.
#[derive(Clone, Copy, Debug)]
pub(super) struct Asked<'a> {
    /// The bits that are compared after the reset phase only.
    pub(super) after: &'a [usize],
    /// The bits that are compared from step 1 on, when the reset phase has more steps.
    pub(super) early: &'a [usize],
}

/// The value of a register bit or input `v` with `of` for what stands for it.
fn stands<L: Logic>(
    g: &mut L,
    map: &RegisterMap,
    v: u32,
    of: &mut dyn FnMut(&mut L, u32) -> L::V,
) -> L::V {
    let l = map.stands_for(v).unwrap_or(Lit::new(v, false));
    if l.is_const() {
        return g.constant(l == Lit::TRUE);
    }
    let x = of(g, l.var());
    if l.is_negated() { g.not(&x) } else { x }
}

/// The gold register bits whose next value no state of gold defines. Not only the states of the map
/// count: the reset phase, in which the map need not hold yet, stores the first x.
fn stores_x(step: &Step, effort: &Effort, job: &Job) -> Result<BTreeSet<RegBitRef>, Diagnostic> {
    let next: Vec<Lit> = step.gold.iter().map(|g| g.undefined).collect();
    let never = decide(step, &RegisterMap::empty(step), &next, true, (effort, job))?;
    let bits = step.gold.iter().zip(never);
    Ok(bits.filter(|b| b.1).map(|b| b.0.bit).collect())
}

/// The bits of `ask` that no state that `map` allows defines.
fn compared(
    step: &Step,
    map: &RegisterMap,
    ask: &[usize],
    effort: &Effort,
    job: &Job,
) -> Result<BTreeSet<usize>, Diagnostic> {
    let lits: Vec<Lit> = ask.iter().map(|k| step.compares[*k].undefined).collect();
    let never = decide(step, map, &lits, false, (effort, job))?;
    let bits = ask.iter().zip(never);
    Ok(bits.filter(|x| x.1).map(|x| *x.0).collect())
}

/// For each "undefined" literal whether it is proved that no state that `map` allows makes it 0. With
/// `edges` it is about a step with an edge of every clock.
fn decide(
    step: &Step,
    map: &RegisterMap,
    all: &[Lit],
    edges: bool,
    (effort, job): (&Effort, &Job),
) -> Result<Vec<bool>, Diagnostic> {
    let ticks: BTreeSet<u32> = { step.ticks.iter() }
        .filter(|_| edges)
        .map(|t| t.input.var())
        .collect();
    if all.is_empty() {
        return Ok(Vec::new());
    }
    let live = reached(step, all.iter().copied());
    let words: Vec<u64> = (0..WORDS).collect();
    let resets: Vec<(u32, bool)> = step.resets.iter().map(|r| (r.2.var(), r.1)).collect();
    let seen = try_map(&words, |_, w| {
        let vals = run(step, &live, &mut Word, &mut |g, v| {
            stands(g, map, v, &mut |_, v| {
                match resets.iter().find(|r| r.0 == v) {
                    // The resets are inactive in all words but one.
                    Some(r) if *w != 0 => {
                        if r.1 {
                            0
                        } else {
                            u64::MAX
                        }
                    }
                    _ if ticks.contains(&v) => u64::MAX,
                    _ => mix(effort.seed ^ mix(u64::from(v) << 8 ^ w)),
                }
            })
        });
        Ok(all
            .iter()
            .map(|l| get(&Word, &vals, *l) == u64::MAX)
            .collect::<Vec<bool>>())
    })?;
    let left: Vec<usize> = (0..all.len())
        .filter(|k| seen.iter().all(|s| s[*k]))
        .collect();
    let mut graph = Graph::new();
    let live = reached(step, left.iter().map(|k| all[*k]));
    let mut leaves = BTreeMap::new();
    let vals = run(step, &live, &mut graph, &mut |g, v| {
        stands(g, map, v, &mut |g, v| {
            if ticks.contains(&v) {
                return Edge::TRUE;
            }
            *leaves.entry(v).or_insert_with(|| g.leaf())
        })
    });
    let mut answers = vec![false; all.len()];
    let mut claims = Vec::new();
    for k in left {
        let e = get(&graph, &vals, all[k]);
        if e == Edge::TRUE {
            answers[k] = true;
        } else {
            claims.push((k, e, Edge::TRUE));
        }
    }
    if !claims.is_empty() {
        let (cone, goals, _) = cone_of(&graph, &claims)?;
        let (verdicts, _, _) = ask(&cone, (&goals, &[]), effort, job)?;
        for ((k, _, _), v) in claims.iter().zip(verdicts) {
            answers[*k] = matches!(v, Verdict::Proved { .. });
        }
    }
    Ok(answers)
}

/// Encodes the step again with the register bits that read as x, and gives the map on it.
pub(super) type Again<'a> =
    &'a mut dyn FnMut(&BTreeSet<RegBitRef>) -> Result<(Step, RegisterMap), Diagnostic>;

/// The compared bits of `ask` that are undefined in every compared step, through the registers.
/// `before` is the number of steps before the first compared one, `again` encodes the step again
/// with the register bits that read as x.
///
/// # Errors
/// A diagnostic of the job or of the encoder.
pub(super) fn find(
    step: &Step,
    map: &RegisterMap,
    ask: Asked<'_>,
    before: u32,
    (effort, job): (&Effort, &Job),
    again: Again<'_>,
) -> Result<BTreeSet<usize>, Diagnostic> {
    let mut stuck: BTreeSet<RegBitRef> = BTreeSet::new();
    let mut now: Option<(Step, RegisterMap)> = None;
    let mut early = None;
    if !step.ticks.is_empty() {
        let any = RegisterMap::empty(step);
        early = Some(compared(step, &any, ask.early, effort, job)?);
    }
    for _ in 0..before {
        let next = stores_x(now.as_ref().map_or(step, |n| &n.0), effort, job)?;
        if next == stuck {
            break;
        }
        stuck = next;
        let new = again(&stuck)?;
        if early.is_none() {
            let any = RegisterMap::empty(&new.0);
            early = Some(compared(&new.0, &any, ask.early, effort, job)?);
        }
        now = Some(new);
    }
    let mut out = match early {
        Some(e) => e,
        None => compared(step, &RegisterMap::empty(step), ask.early, effort, job)?,
    };
    let (step, map) = now.as_ref().map_or((step, map), |n| (&n.0, &n.1));
    out.extend(compared(step, map, ask.after, effort, job)?);
    Ok(out)
}
