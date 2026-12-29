//! Which compared bits gold defines, with a run from reset as the evidence.
//!
//! A claim says nothing about a bit that gold never defines, so a bit counts as compared only when a
//! run from reset defines it. The runs are those of the cover model
//! ([`sc_equiv_model::miter::cover`]), which has the x rail in the registers of gold: a stored x is
//! an x here. In the graph of one step it is not.
//!
//! 1. Random runs from reset, 64 lanes in a word. They give the x rate too.
//! 2. A few lanes that together define every bit that the runs define, the lane with the most new
//!    bits first. Each is written as a witness of the bits that it stands for and replayed on the
//!    file of the model, by the reader and the evaluation that check the traces of the other
//!    engines. The simulation is not trusted; the replay is.
//! 3. A bit that no run defines can be proved to be never defined ([`super::vacuous`]). For the
//!    others a bounded search ([`sc_equiv_search::bmc`]) looks for a run, which is replayed too.
//!
//! Cost: the simulation, in parallel over the graph; one replay for each run that is taken, in
//! parallel; and the search, on the logic of the bits that are left, with at most [`SEARCHED`]
//! variables in all steps together. Serial, and growing with the design: the copy of the model
//! without the netlist, its file and the reading of it, one visit of each variable each; and the
//! choice of the runs, one visit of each open bit for each run. Memory: the model and its file, 24
//! bytes for each compared bit, the witnesses of at most [`RUNS`] runs, and two rows of values for
//! each replay that runs at once.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Form, Init, Lit, Model as TraceModel, Trace, write_trace};
use sc_equiv_model::miter::{Cover, RegBitRef};
use sc_equiv_model::step::Step;
use sc_equiv_search::bmc::{BmcResult, covers_with_job};
use sc_equiv_search::simulate::{Hold, RunKind, SimModel, run_trace, sample_run};
use sc_equiv_search::{SearchBudget, SearchStop};
use sc_kernel::{Job, for_chunks_mut, try_map};

use super::map::RegisterMap;

/// The steps after the reset phase, a value of our own.
const STEPS: u32 = 64;

/// The variables of a search, in all of its steps together. A larger search takes fewer steps. A
/// value of our own.
const SEARCHED: usize = 8_000_000;

/// The most runs that are taken from the samples. The first ones stand for the most bits; a bit
/// that needs a later one is left to the proof and the search. A value of our own.
const RUNS: usize = 128;

/// The compared bits of one task of the counting.
const CHUNK: usize = 256;

/// The limits of the bounded search.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Search {
    /// The last step.
    pub(crate) depth: u32,
    pub(crate) budget: SearchBudget,
}

/// What the runs from reset show.
#[derive(Clone, Debug, Default)]
pub(crate) struct Shows {
    /// For each compared bit whether a checked run defines it.
    pub(crate) defined: Vec<bool>,
    /// For each compared bit the samples after the reset phase in which it is undefined, and all
    /// samples.
    pub(crate) undefined: Vec<(u64, u64)>,
    /// The runs that were confirmed, each as the witness of the bits that it stands for.
    pub(crate) runs: Vec<String>,
    /// The file of the cover model that the runs were replayed on.
    pub(crate) model: Vec<u8>,
    /// Why a run was not confirmed: a defect of the simulation or of the search.
    pub(crate) unconfirmed: Vec<String>,
    /// The steps that the bounded search was allowed to take, when there was one: 0 when the logic is
    /// too large for a single step.
    pub(crate) searched: Option<u32>,
    /// Why the bounded search ended early.
    pub(crate) stopped: Option<SearchStop>,
}

/// The runs of a cover model with the starts of a register map.
pub(super) struct Runs {
    /// The model as the reader gives it back.
    file: TraceModel,
    pub(super) shows: Shows,
}

fn index(k: usize) -> u32 {
    u32::try_from(k).unwrap_or(u32::MAX)
}

/// A part of a graph.
struct Part {
    aig: Aig,
    /// The literal of each variable of the whole graph; `None` for one that is not read.
    to: Vec<Option<Lit>>,
    /// The position of each latch and input in the whole graph.
    latches: Vec<usize>,
    inputs: Vec<usize>,
}

/// The start that a register map gives a latch.
#[derive(Clone, Copy, Debug)]
enum Start {
    /// That of another latch, by variable, or its complement.
    Latch(u32, bool),
    /// A constant.
    Value(bool),
}

/// The part of `aig` that the targets `keep` read, with only these targets. `starts` has the latches
/// (by variable) with another start than their own: a constant, or in step 0 they read the latch that it
/// names.
fn part(
    aig: &Aig,
    keep: &[u32],
    first: Option<Lit>,
    starts: &BTreeMap<u32, Start>,
) -> Result<Part, String> {
    let target = |k: &u32| aig.bads()[*k as usize].1;
    let mut seen = vec![false; aig.num_vars() as usize + 1];
    let mut stack: Vec<u32> = keep.iter().map(|k| target(k).var()).collect();
    while let Some(v) = stack.pop() {
        if std::mem::replace(&mut seen[v as usize], true) {
            continue;
        }
        match aig.node(v) {
            Some(Node::And(a, b)) => stack.extend([a.var(), b.var()]),
            Some(Node::Latch(id)) => {
                stack.push(aig.latches()[id.index()].next.var());
                if let Some(Start::Latch(from, _)) = starts.get(&v) {
                    stack.extend(first.map(Lit::var).into_iter().chain([*from]));
                }
            }
            Some(Node::Input(_)) | None => {}
        }
    }
    let mut b = Aig::builder();
    let mut to = vec![Lit::FALSE; seen.len()];
    let get = |to: &[Lit], l: Lit| {
        let x = to[l.var() as usize];
        if l.is_negated() { !x } else { x }
    };
    let (mut inputs, mut latches, mut ids) = (Vec::new(), Vec::new(), Vec::new());
    for (k, (name, v)) in aig.inputs().enumerate() {
        if seen[v as usize] {
            to[v as usize] = b.input(name);
            inputs.push(k);
        }
    }
    for (k, l) in aig.latches().iter().enumerate() {
        if seen[l.var as usize] {
            let init = match starts.get(&l.var) {
                Some(Start::Value(false)) => Init::Zero,
                Some(Start::Value(true)) => Init::One,
                Some(Start::Latch(..)) | None => l.init,
            };
            let id = b.latch(l.name.clone(), init);
            to[l.var as usize] = b.latch_lit(id);
            latches.push(k);
            ids.push(id);
        }
    }
    if let Some(first) = first {
        let first = get(&to, first);
        // A latch that is named has no entry of its own, so the order does not matter.
        for (v, start) in starts.iter().filter(|(v, _)| seen[**v as usize]) {
            let Start::Latch(from, inverted) = start else {
                continue;
            };
            let own = to[*v as usize];
            let start = get(&to, Lit::new(*from, *inverted));
            let (p, q) = (b.and(first, start), b.and(!first, own));
            to[*v as usize] = !b.and(!p, !q);
        }
    }
    for v in 1..=aig.num_vars() {
        if let (true, Some(Node::And(x, y))) = (seen[v as usize], aig.node(v)) {
            to[v as usize] = b.and(get(&to, x), get(&to, y));
        }
    }
    for (id, k) in ids.iter().zip(&latches) {
        b.set_next(*id, get(&to, aig.latches()[*k].next));
    }
    for k in keep {
        b.bad(aig.bads()[*k as usize].0.clone(), get(&to, target(k)));
    }
    let to = to.into_iter().zip(seen).map(|(l, s)| s.then_some(l));
    Ok(Part {
        to: to.collect(),
        aig: b.finish().map_err(|e| e.to_string())?,
        latches,
        inputs,
    })
}

/// The model without the logic of the netlist, which no target reads: a run keeps it until the claims
/// are decided.
pub(crate) fn gold_only(cover: Cover) -> Result<Cover, Diagnostic> {
    let all: Vec<u32> = (0..index(cover.aig.bads().len())).collect();
    let part = part(&cover.aig, &all, None, &BTreeMap::new()).map_err(|e| bad(&e))?;
    let to = |l: &Lit| part.to[l.var() as usize].map(|x| if l.is_negated() { !x } else { x });
    let starts = cover.free_starts.iter();
    Ok(Cover {
        first: cover.first.as_ref().and_then(to),
        free_starts: starts.filter_map(|(k, l)| Some((*k, to(l)?))).collect(),
        reset_inputs: cover.reset_inputs,
        changes: cover.changes.iter().filter_map(to).collect(),
        aig: part.aig,
    })
}

/// The starts that the rule "paired start" gives the gold register bits without an initial value: the
/// bits whose entry is one flop start at one value, that of the flop if it has one, and a bit whose
/// entry is a constant starts at it. Every other start is a value of its own.
fn chosen_starts(cover: &Cover, step: &Step, map: &RegisterMap) -> BTreeMap<u32, Start> {
    let init = |l: Lit| match step.aig.node(l.var()) {
        Some(Node::Latch(id)) => step.aig.latches()[id.index()].init,
        _ if l == Lit::TRUE => Init::One,
        _ => Init::Zero,
    };
    let latch = |bit: &RegBitRef| cover.free_starts.get(bit).map(|l| l.var());
    let mut leader: BTreeMap<u32, (u32, bool)> = BTreeMap::new();
    let mut out = BTreeMap::new();
    for (k, g) in step.gold.iter().enumerate() {
        let to = map.entry(k).map(|e| e.to);
        let (Some(to), Some(own)) = (to, latch(&g.bit)) else {
            continue;
        };
        let not = to.is_negated() && !to.is_const();
        match init(to) {
            Init::Free => {
                let (l, inverted) = *leader.entry(to.var()).or_insert((own, not));
                if l != own {
                    out.insert(own, Start::Latch(l, inverted != not));
                }
            }
            known => _ = out.insert(own, Start::Value((known == Init::One) != not)),
        }
    }
    out
}

/// What the samples show about one compared bit.
#[derive(Clone, Copy, Default)]
struct Seen {
    undefined: u64,
    /// The first round in which some lane defines it, and these lanes; no lane when there is none.
    round: u32,
    lanes: u64,
}

impl Seen {
    fn add(&mut self, round: u32, lanes: u64) {
        if lanes != 0 && (self.lanes == 0 || round < self.round) {
            (self.round, self.lanes) = (round, lanes);
        } else if round == self.round {
            self.lanes |= lanes;
        }
    }
}

/// The lanes (round and number) that together define each bit that some lane defines, with the bits
/// that each stands for: at most [`RUNS`]. The lane with the most bits that have none yet is next,
/// the first one of equal ones.
fn choose(seen: &[Seen]) -> Vec<((u32, u32), Vec<u32>)> {
    let mut open: Vec<usize> = (0..seen.len()).filter(|k| seen[*k].lanes != 0).collect();
    let mut out = Vec::new();
    while !open.is_empty() && out.len() < RUNS {
        let mut count: BTreeMap<(u32, u32), u32> = BTreeMap::new();
        for k in &open {
            let mut w = seen[*k].lanes;
            while w != 0 {
                *count
                    .entry((seen[*k].round, w.trailing_zeros()))
                    .or_default() += 1;
                w &= w - 1;
            }
        }
        let mut best = ((0, 0), 0);
        for (lane, n) in count {
            if n > best.1 {
                best = (lane, n);
            }
        }
        let (round, lane) = best.0;
        let has = |k: &usize| seen[*k].round == round && seen[*k].lanes >> lane & 1 == 1;
        let (now, rest): (Vec<usize>, Vec<usize>) = open.into_iter().partition(has);
        open = rest;
        out.push(((round, lane), now.into_iter().map(index).collect()));
    }
    out
}

/// The witness of `trace` for `bits`, as a file has it.
fn witness(trace: &Trace, bits: &[u32]) -> String {
    let named: Vec<usize> = bits.iter().map(|b| *b as usize).collect();
    let mut out = Vec::new();
    match write_trace(trace, &named, &mut out) {
        Ok(()) => String::from_utf8_lossy(&out).into_owned(),
        Err(e) => unreachable!("a write into a vector: {e}"),
    }
}

/// A defect of the encoder or of a copy here.
fn bad(why: &str) -> Diagnostic {
    let text = format!("the model of the runs from reset: {why}");
    Diagnostic::new(sc_equiv_model::codes::EQV0320, text)
}

/// `EQV0034` when the targets of the model are not the compared bits, one to one.
fn check_targets(aig: &Aig, step: &Step) -> Result<(), Diagnostic> {
    let same = aig.bads().len() == step.compares.len()
        && (aig.bads().iter().zip(&step.compares)).all(|(b, c)| b.0 == c.bit);
    if same {
        return Ok(());
    }
    let why = "the model of the runs from reset has other targets than the claims";
    Err(Diagnostic::new(crate::codes::EQV0034, why))
}

impl Runs {
    /// Runs `rounds` rounds of 64 lanes from reset, with the starts of `map`.
    ///
    /// # Errors
    /// A diagnostic of the job. `EQV0320` or `EQV0034` for a defect of the model.
    pub(super) fn take(
        cover: Cover,
        step: &Step,
        map: &RegisterMap,
        (rounds, reset_steps, seed): (u32, u32, u64),
        job: &Job,
    ) -> Result<Runs, Diagnostic> {
        check_targets(&cover.aig, step)?;
        let all: Vec<u32> = (0..index(cover.aig.bads().len())).collect();
        let starts = chosen_starts(&cover, step, map);
        let part = part(&cover.aig, &all, cover.first, &starts).map_err(|e| bad(&e))?;
        // The steps in which a clock that is read as data has two values, and in which nothing is compared.
        let to = |l: &Lit| part.to[l.var() as usize].map(|x| if l.is_negated() { !x } else { x });
        let changes: Vec<Lit> = cover.changes.iter().filter_map(to).collect();
        let aig = part.aig;
        let resets = cover.reset_inputs;
        drop(cover.aig);
        // With several clocks the phase ends when each edge came often enough. An edge comes in every
        // fourth step at least: two edges of one port alternate.
        let reset_steps = if step.ticks.is_empty() {
            reset_steps
        } else {
            reset_steps.saturating_mul(8).saturating_add(32)
        };
        let steps = STEPS.saturating_add(reset_steps);
        let (model, kind) = if resets.is_empty() {
            (SimModel::new(&aig), RunKind::Random)
        } else {
            let hold = Hold {
                resets,
                reset_steps: reset_steps as usize,
                steps,
            };
            (SimModel::held(&aig, &hold), RunKind::Held)
        };
        let targets: Vec<Lit> = aig.bads().iter().map(|b| b.1).collect();
        let mut shown = vec![Seen::default(); targets.len()];
        // The first step of the report.
        let from = reset_steps.max(1) as usize;
        let mut total = 0;
        sample_run(&model, rounds, steps, seed, kind, |s| {
            let after = s.step >= from;
            let quiet = |w: usize| changes.iter().fold(u64::MAX, |q, l| q & !s.word(*l, w));
            if after {
                let steps = (0..s.words()).map(|w| u64::from(quiet(w).count_ones()));
                total += steps.sum::<u64>();
            }
            for_chunks_mut(&mut shown, CHUNK, |start, chunk| {
                for (n, l) in chunk.iter_mut().zip(&targets[start..]) {
                    for w in 0..s.words() {
                        let word = s.word(*l, w);
                        n.add(index(s.first_round + w), word);
                        if after {
                            n.undefined += u64::from((!word & quiet(w)).count_ones());
                        }
                    }
                }
            });
        });
        // The witness of a run has every input in every step, so only one of them is made at a time.
        let runs: Vec<String> = choose(&shown)
            .into_iter()
            .map(|(at, bits)| witness(&run_trace(&model, seed, kind, at, steps as usize), &bits))
            .collect();
        drop(model);
        let mut file = Vec::new();
        sc_equiv_aig::write(&aig, &mut file, Form::Binary).map_err(|e| bad(&e.to_string()))?;
        drop(aig);
        let mut out = Runs {
            file: TraceModel::read(&file).map_err(|e| bad(&e.to_string()))?,
            shows: Shows {
                defined: vec![false; targets.len()],
                undefined: shown.iter().map(|s| (s.undefined, total)).collect(),
                model: file,
                ..Shows::default()
            },
        };
        out.replay(runs, job)?;
        Ok(out)
    }

    /// Replays the runs, each a witness that names its bits, and keeps those that show all of them.
    fn replay(&mut self, runs: Vec<String>, job: &Job) -> Result<(), Diagnostic> {
        let file = &self.file;
        let checked = try_map(&runs, |_, text| {
            job.check()?;
            Ok(file.hits(text).map_err(|e| e.to_string()))
        })?;
        for (text, hits) in runs.into_iter().zip(checked) {
            let hits = match hits {
                Ok(h) => h,
                Err(why) => {
                    self.shows.unconfirmed.push(why);
                    continue;
                }
            };
            if let Some((k, _)) = hits.iter().find(|h| !h.1) {
                let why = format!("a run does not define target {k}, which it names");
                self.shows.unconfirmed.push(why);
                continue;
            }
            for (k, _) in hits {
                self.shows.defined[k as usize] = true;
            }
            self.shows.runs.push(text);
        }
        Ok(())
    }

    /// A seeded error of a test: the runs end after their first step and are replayed again.
    pub(super) fn cut(&mut self, job: &Job) -> Result<(), Diagnostic> {
        // The status, the bits, the start and one step.
        let first = |t: &String| {
            t.lines()
                .take(4)
                .flat_map(|l| [l, "\n"])
                .collect::<String>()
                + ".\n"
        };
        let runs = self.shows.runs.iter().map(first).collect();
        self.shows.runs.clear();
        self.shows.defined.fill(false);
        self.replay(runs, job)
    }

    /// Looks for runs that define the bits `open`, step by step from reset.
    ///
    /// # Errors
    /// A diagnostic of the job.
    pub(super) fn search(
        &mut self,
        open: &[u32],
        limits: &Search,
        job: &Job,
    ) -> Result<(), Diagnostic> {
        if open.is_empty() {
            return Ok(());
        }
        let Some(aig) = self.file.graph() else {
            return Ok(());
        };
        let small = part(aig, open, None, &BTreeMap::new()).map_err(|e| bad(&e))?;
        let most = index(SEARCHED / (small.aig.num_vars() as usize + 1));
        let steps = limits.depth.saturating_add(1).min(most);
        self.shows.searched = Some(steps);
        let Some(depth) = steps.checked_sub(1) else {
            return Ok(());
        };
        let found = covers_with_job(&small.aig, depth, &limits.budget, job);
        job.check()?;
        // What the part does not read has its reset value or 0.
        let latches = aig.latches().iter().map(|l| l.init == Init::One);
        let latches: Vec<bool> = latches.collect();
        let inputs = vec![false; aig.num_inputs()];
        let spread = |of: &[usize], values: &[bool], mut row: Vec<bool>| {
            for (k, v) in of.iter().zip(values) {
                row[*k] = *v;
            }
            row
        };
        let mut runs = Vec::new();
        for (k, r) in found {
            match r {
                BmcResult::Trace(t) => {
                    let steps = t.steps.iter();
                    let whole = Trace {
                        init: spread(&small.latches, &t.init, latches.clone()),
                        steps: steps
                            .map(|s| spread(&small.inputs, s, inputs.clone()))
                            .collect(),
                    };
                    runs.push(witness(&whole, &[open[k as usize]]));
                }
                BmcResult::Stopped(why) => self.shows.stopped = Some(why),
                BmcResult::NoneUpTo(_) => {}
            }
        }
        self.replay(runs, job)
    }
}
