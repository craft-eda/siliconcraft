//! Compared bits that gold never defines: a proof says nothing about them, so the report must
//! name them.
//!
//! The cone of a bit shows only the x that starts in it. A register that stores an x in every step
//! holds x from the next step on, and the cone that reads it does not show that. So the search
//! goes through the registers: the bits whose next value is always undefined are encoded as x
//! ([`sc_equiv_model::step::one_step`] with `stuck`), which can make more bits undefined, once for
//! each step before the first compared one. That is where the cover of the miter begins too (an
//! input pin of a cell is compared in the reset phase as well, but the report is about the steps
//! after it).
//!
//! "Always" is for every state that the map allows and every input: random states first, and a
//! question to the proof engine for what they leave. A state that defines a bit may be out of
//! reach, so such a bit counts as compared only when a sample from reset defines it too
//! ([`super::check`]).
//!
//! Cost: one simulation of the "undefined" logic. The logic is encoded again only when a register
//! bit is always undefined.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_equiv_aig::Lit;
use sc_equiv_model::miter::RegBitRef;
use sc_equiv_model::step::Step;
use sc_kernel::{Job, try_map};
use sc_prove::Verdict;

use super::base::cone_of;
use super::fill::{Forms, Word};
use super::graph::{Edge, Graph, mix};
use super::map::RegisterMap;
use super::points::{Effort, ask};
use super::report::Defined;
use super::view::{Logic, get, reached, run};

/// The words of 64 states.
const WORDS: u64 = 16;

/// What is always undefined in one encoding of the step.
#[derive(Clone, Debug)]
pub(crate) struct Always {
    /// For each compared bit whether some state defines it.
    pub(crate) compared: Vec<Defined>,
    /// The gold register bits whose next value no state defines.
    pub(crate) registers: BTreeSet<RegBitRef>,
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

/// Decides which bits no state defines. For a register bit every state of gold counts, not only
/// those of the map: the reset phase, in which the map need not hold yet, stores the first x.
///
/// # Errors
/// A diagnostic of the job.
pub(super) fn find(
    step: &Step,
    map: &RegisterMap,
    effort: &Effort,
    job: &Job,
) -> Result<Always, Diagnostic> {
    let compared: Vec<Lit> = step.compares.iter().map(|c| c.undefined).collect();
    let next: Vec<Lit> = step.gold.iter().map(|g| g.undefined).collect();
    let any = RegisterMap::empty(step);
    let registers = step
        .gold
        .iter()
        .zip(decide(step, &any, &next, effort, job)?)
        .filter(|(_, a)| *a == Defined::Never)
        .map(|(g, _)| g.bit)
        .collect();
    Ok(Always {
        compared: decide(step, map, &compared, effort, job)?,
        registers,
    })
}

/// For each "undefined" literal whether some state that `map` allows makes it 0.
fn decide(
    step: &Step,
    map: &RegisterMap,
    all: &[Lit],
    effort: &Effort,
    job: &Job,
) -> Result<Vec<Defined>, Diagnostic> {
    let forms = Forms::zero(step);
    let live = reached(step, &forms, all.iter().copied());
    let words: Vec<u64> = (0..WORDS).collect();
    let resets: Vec<(u32, bool)> = step.resets.iter().map(|r| (r.2.var(), r.1)).collect();
    let seen = try_map(&words, |_, w| {
        let vals = run(step, &forms, &live, &mut Word, &mut |g, v| {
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
    let live = reached(step, &forms, left.iter().map(|k| all[*k]));
    let mut leaves = BTreeMap::new();
    let vals = run(step, &forms, &live, &mut graph, &mut |g, v| {
        stands(g, map, v, &mut |g, v| {
            *leaves.entry(v).or_insert_with(|| g.leaf())
        })
    });
    let mut answers = vec![Defined::Somewhere; all.len()];
    let mut claims = Vec::new();
    for k in left {
        let e = get(&graph, &vals, all[k]);
        if e == Edge::TRUE {
            answers[k] = Defined::Never;
        } else {
            claims.push((k, e, Edge::TRUE));
        }
    }
    if !claims.is_empty() {
        let (cone, goals) = cone_of(&graph, &claims)?;
        let (verdicts, _) = ask(&cone, &goals, effort, job)?;
        for ((k, _, _), v) in claims.iter().zip(verdicts) {
            answers[*k] = match v {
                Verdict::Proved { .. } => Defined::Never,
                Verdict::Refuted(_) => Defined::Somewhere,
                Verdict::Open(_) => Defined::Unknown,
            };
        }
    }
    Ok(answers)
}

/// Encodes the step again with the register bits that read as x, and gives the map on it.
pub(super) type Again<'a> =
    &'a mut dyn FnMut(&BTreeSet<RegBitRef>) -> Result<(Step, RegisterMap), Diagnostic>;

/// The compared bits that are undefined in every compared step, through the registers. `before` is
/// the number of steps before the first compared one, `encode` encodes the step again with the
/// register bits that read as x.
///
/// # Errors
/// A diagnostic of the job or of the encoder.
pub(super) fn through_registers(
    first: Always,
    before: u32,
    effort: &Effort,
    job: &Job,
    encode: Again<'_>,
) -> Result<Vec<Defined>, Diagnostic> {
    let mut now = first;
    let mut stuck: BTreeSet<RegBitRef> = BTreeSet::new();
    for _ in 0..before {
        if now.registers == stuck {
            break;
        }
        stuck.clone_from(&now.registers);
        let (step, map) = encode(&stuck)?;
        now = find(&step, &map, effort, job)?;
    }
    Ok(now.compared)
}
