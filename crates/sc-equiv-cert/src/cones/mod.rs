//! The check of a proof by cones: one claim about one step for each cone, and the reset phase.
//!
//! The design says what has to hold ([`mod@design`]); the certificate says why ([`mod@file`]). The checker
//! makes the claims itself, so a claim that the search forgot is one that is not proved here.
//!
//! 1. The claims about one step, as pairs of literals of a graph that the checker builds.
//! 2. The sections of the certificate about one step: every step of the proof is checked
//!    (`proof`), by structure, truth tables, sums over GF(2), sums modulo `2^w`, and `CaDiCaL` with
//!    lrat-trim for the rest (`cnf`).
//! 3. The graph is read into the classes of the section (`closed`). A pair that meets is proved.
//! 4. The reset phase: the same for each step that is not decided by the claims of 1.
//!
//! The certificate is accepted when every claim is proved, every step of every section that is used
//! holds, and the map holds after the reset phase.
//!
//! A claim that nothing proves for all values of the undefined bits of gold is made again with the
//! values that the certificate chooses for them (`choice`), and is counted.
//!
//! A certificate can say that groups of flops of the netlist hold listed values only (`fact`). The checker
//! makes the claims that this is so after the reset phase and that a step keeps it. A claim that nothing
//! proves for every state is made again for the states in which these facts hold.
//!
//! What is trusted beside this module and the solver with lrat-trim: the two files of the design,
//! which the encoder writes.
//!
//! Parallel: the steps, the words and the solver calls. Serial: reading the files, the classes, the
//! graph of the claims and the reading of it into the classes; one visit of each node, with a small
//! constant. Memory: about 24 bytes for each node of a section, 16 for each step, the graph of the
//! claims with 20 bytes for each node, and for each thread the logic of one claim, or what is near to
//! those of one question. Nothing depends on the thread count.

#![allow(
    clippy::many_single_char_names,
    reason = "a, b, p, q and s are literals of a rule, k and n numbers of steps and nodes"
)]

pub mod design;
pub mod file;
pub mod logic;
pub mod order;

mod choice;
mod closed;
mod cnf;
mod fact;
mod poly;
mod proof;

use std::fmt;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use crate::pool;
use crate::solver::{Answer, SolveError, Solver};
use choice::Chosen;
use closed::Closed;
use cnf::Asked;
use design::unordered::Unordered;
use design::{Design, Half, Map, Phase, Point, What};
use file::{Certificate, Claims, FileError, Section};
use proof::{Proof, Question};

/// The steps that one task checks without a solver.
const BLOCK: u32 = 4096;
/// The claims of the solver in one question.
const ASKS: usize = 64;
/// The adders of a word in one CNF.
const ADDERS: usize = 128;

/// The options of a check.
#[derive(Clone, Copy, Default)]
pub struct Options<'a> {
    /// The worker threads, at least one.
    pub threads: usize,
    /// Set by the caller to stop the check.
    pub cancel: Option<&'a AtomicBool>,
    /// The compared bits that have to be proved, by position: all without a list.
    pub want: Option<&'a [bool]>,
}

/// The counts of a check.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stats {
    /// The claims about one step.
    pub points: u64,
    /// The claims that the graph of the claims decides alone.
    pub folded: u64,
    /// The claims of the reset phase that one step does not decide, and those that the graph decides.
    pub reset_claims: u64,
    /// See `reset_claims`.
    pub reset_folded: u64,
    /// The claims about one step, and those of the reset phase, that hold for the chosen values of the
    /// undefined bits only.
    pub chosen: u64,
    /// See `chosen`.
    pub reset_chosen: u64,
    /// The facts that the claims read, and the claims about one step that are proved only for the states
    /// in which the facts hold.
    pub facts: u64,
    /// See `facts`.
    pub on_facts: u64,
    /// The steps of the proofs.
    pub steps: u64,
    /// The steps that went to the solver.
    pub asked: u64,
    /// The words, and their adders.
    pub words: u64,
    /// See `words`.
    pub adders: u64,
    /// The solver calls, and those about one claim with all of its logic.
    pub calls: u64,
    /// See `calls`.
    pub again: u64,
    /// In a run with several clocks the edges of each clock after which the map holds, in a reset phase
    /// of at least that many edges of each clock in any order.
    pub needs: Vec<u32>,
}

/// Why a certificate is not accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// A file is not read.
    File(FileError),
    /// A section does not hold: the section, by position, and why.
    Proof(usize, String),
    /// Claims that nothing proves: their number and the first ones.
    Open(usize, Vec<What>),
    /// Register bits whose entry, and facts that do not hold after the reset phase: their number and the
    /// first.
    Reset(usize, Vec<What>),
    /// An input pin of a cell that is not proved in this step of the reset phase.
    Pin(u32, What),
    /// An input pin of a cell that is not proved in every step of a reset phase with several clocks.
    Pins(What),
    /// A solver call gave no answer.
    Solve(SolveError),
    /// The caller cancelled the check.
    Cancelled,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let list = |v: &[What]| {
            let v: Vec<String> = v
                .iter()
                .map(|w| match w {
                    What::Compare(k) => format!("compared bit {k}"),
                    What::Register(k) => format!("register bit {k}"),
                    What::Flop(l) => format!("flop {l} of the netlist"),
                    What::Fact(k) => format!("fact {k}"),
                })
                .collect();
            v.join(", ")
        };
        match self {
            Self::File(e) => write!(f, "{e}"),
            Self::Proof(s, why) => write!(f, "section {s}: {why}"),
            Self::Open(n, v) => write!(f, "{n} claims are not proved: {}", list(v)),
            Self::Reset(n, v) => write!(
                f,
                "the register map is not proved after the reset phase for {n} bits or facts: {}",
                list(v)
            ),
            Self::Pin(t, w) => write!(
                f,
                "a cell input is not proved in step {t} of the reset phase: {}",
                list(&[*w])
            ),
            Self::Pins(w) => write!(
                f,
                "a cell input is not proved in every step of the reset phase: {}",
                list(&[*w])
            ),
            Self::Solve(e) => write!(f, "{e}"),
            Self::Cancelled => write!(f, "cancelled"),
        }
    }
}

impl From<SolveError> for Refusal {
    fn from(e: SolveError) -> Refusal {
        Refusal::Solve(e)
    }
}

/// The positions that a refusal lists at most.
const LISTED: usize = 8;

fn listed(v: impl Iterator<Item = What>) -> (usize, Vec<What>) {
    let all: Vec<What> = v.collect();
    (all.len(), all.into_iter().take(LISTED).collect())
}

struct Run<'a> {
    solver: &'a dyn Solver,
    opts: Options<'a>,
    stats: Stats,
}

/// Refuses a question that DIMACS cannot number. Every variable and every clause has a literal, so the
/// number of literals bounds both.
fn sized(q: &Asked) -> Result<(), Refusal> {
    if i32::try_from(q.cnf.lits.len()).is_ok() {
        Ok(())
    } else {
        Err(Refusal::Solve(SolveError::Tool(
            "a question has more literals than DIMACS can number".to_owned(),
        )))
    }
}

/// Refuses a graph that had no number left for a gate: a literal means nothing then.
fn sized_graph(graph: &logic::Graph) -> Result<(), Refusal> {
    if graph.full {
        let why = "the claims have too many gates".to_owned();
        return Err(Refusal::File(FileError::Claims(why)));
    }
    Ok(())
}

/// The counts of a task: calls, and calls that asked again.
type Calls = [u64; 2];

impl Run<'_> {
    fn pool<T: Send>(
        &self,
        n: usize,
        job: impl Fn(usize, usize) -> Result<T, Refusal> + Sync,
    ) -> Result<Vec<T>, Refusal> {
        pool::run(n, self.opts.threads, self.opts.cancel, job).map_err(|e| match e {
            pool::Stop::Cancelled => Refusal::Cancelled,
            pool::Stop::Failed(e) => e,
        })
    }

    /// Asks about `n` claims that rest on each other: `ask(apart, None)` gives the question about all of
    /// them but those in `apart`, `ask(_, Some(i))` the full one about claim `i`. A claim for which the
    /// first question fails is set apart and gets the second. Gives the claim that fails there.
    fn claims(
        &self,
        n: usize,
        slot: usize,
        ask: impl Fn(&[usize], Option<usize>) -> Asked,
    ) -> Result<Result<Calls, usize>, Refusal> {
        let mut calls = [0; 2];
        let mut apart: Vec<usize> = Vec::new();
        while apart.len() < n {
            let q = ask(&apart, None);
            calls[0] += 1;
            let wanted: Vec<i32> = q.fails.iter().map(|f| f.1).collect();
            sized(&q)?;
            let (answer, values) = self.solver.solve_values(&q.cnf, slot, &wanted)?;
            if answer == Answer::Unsat {
                break;
            }
            // The claims that fail by the answer; without values each of them can.
            let values = values.filter(|v| v.len() == wanted.len() && v.contains(&true));
            let values = values.unwrap_or_else(|| vec![true; wanted.len()]);
            for ((i, _), _) in q.fails.iter().zip(values).filter(|(_, fails)| *fails) {
                calls[1] += 1;
                let one = ask(&[], Some(*i));
                sized(&one)?;
                if self.solver.solve(&one.cnf, slot)? == Answer::Sat {
                    return Ok(Err(*i));
                }
                apart.push(*i);
            }
        }
        Ok(Ok(calls))
    }

    /// Checks every step of a section and gives its classes.
    fn section(&mut self, at: usize, section: &Section) -> Result<Closed, Refusal> {
        let refuse = |why: String| Refusal::Proof(at, why);
        let proof = Proof::new(section).map_err(refuse)?;
        let blocks = proof.len().div_ceil(BLOCK) as usize;
        let asked = self.pool(blocks, |b, _| {
            let from = u32::try_from(b).unwrap_or(u32::MAX).saturating_mul(BLOCK);
            let mut asks = Vec::new();
            for k in from..proof.len().min(from.saturating_add(BLOCK)) {
                asks.extend(proof.step(k).map_err(refuse)?.map(|q| (k, q)));
            }
            Ok(asks)
        })?;
        let asked = asked.concat();
        self.pool(section.words.len(), |w, _| {
            proof.word(&section.words[w]).map_err(refuse)
        })?;

        let units: Vec<&[(u32, Question)]> = asked.chunks(ASKS).collect();
        let mut calls = self.pool(units.len(), |u, slot| {
            let unit = units[u];
            let ask = |apart: &[usize], one: Option<usize>| match one {
                None => cnf::steps(&proof, unit, apart),
                Some(i) => cnf::steps(&proof, &unit[i..=i], &[]),
            };
            self.claims(unit.len(), slot, ask)?
                .map_err(|i| refuse(format!("the solver refutes step {}", unit[i].0)))
        })?;
        let words = section.words.iter().enumerate();
        let units: Vec<(usize, (usize, usize))> = words
            .flat_map(|(w, word)| {
                let n = word.adders.len();
                (0..n)
                    .step_by(ADDERS)
                    .map(move |k| (w, (k, n.min(k + ADDERS))))
            })
            .collect();
        calls.extend(self.pool(units.len(), |u, slot| {
            let (w, part) = units[u];
            let word = &section.words[w];
            let ask = |apart: &[usize], one: Option<usize>| match one {
                None => cnf::adders(&proof, word, part, apart, false),
                Some(i) => {
                    let k = part.0 + i;
                    cnf::adders(&proof, word, (k, k + 1), &[], true)
                }
            };
            self.claims(part.1 - part.0, slot, ask)?.map_err(|i| {
                let k = part.0 + i;
                refuse(format!("adder {k} of word {w} is none"))
            })
        })?);

        let s = &mut self.stats;
        s.steps += u64::from(proof.len());
        s.asked += asked.len() as u64;
        s.words += section.words.len() as u64;
        s.adders += section
            .words
            .iter()
            .map(|w| w.adders.len() as u64)
            .sum::<u64>();
        for [n, again] in calls {
            s.calls += n + again;
            s.again += again;
        }
        Ok(Closed::new(&proof))
    }

    /// For each pair of a question whether it is proved, by the graph alone or by the sections of
    /// `kind`: the step of the reset phase, whether the choices are put in, and whether the question is
    /// about the states in which the facts hold.
    fn decide(
        &mut self,
        cert: &Certificate,
        kind: (Option<u32>, bool, bool),
        graph: &logic::Graph,
        pairs: &[(logic::Lit, logic::Lit)],
    ) -> Result<(Vec<bool>, u64), Refusal> {
        sized_graph(graph)?;
        let mut holds: Vec<bool> = pairs.iter().map(|(a, b)| a == b).collect();
        let folded = holds.iter().filter(|h| **h).count() as u64;
        for (s, at) in cert.sections.iter().zip(0..) {
            let left: Vec<usize> = (0..pairs.len()).filter(|k| !holds[*k]).collect();
            if left.is_empty() {
                break;
            }
            if (s.reset_step, s.chosen, s.facts) != kind {
                continue;
            }
            let mut closed = self.section(at, s)?;
            let asked: Vec<_> = left.iter().map(|k| pairs[*k]).collect();
            for (k, h) in left.into_iter().zip(closed.equal(graph, &asked)) {
                holds[k] = h;
            }
        }
        Ok((holds, folded))
    }

    /// Checks the claims about one step: for all states and values, then for the states in which the
    /// facts hold, then for the chosen values in these states. Gives for each claim whether it rests on
    /// the facts that it reads.
    fn points(
        &mut self,
        (design, map): (&Design, &Map<'_>),
        cert: &Certificate,
        points: &[Point],
        chosen: &Chosen<'_>,
    ) -> Result<Vec<bool>, Refusal> {
        // The claims, and with one clock that a step can be without the halves of each.
        let halves = design.halves(points);
        let q = design.question(map, points, &halves, (None, false));
        let (mut holds, _) = self.decide(cert, (None, false, false), &q.graph, &q.pairs)?;
        self.stats.points = points.len() as u64;
        let folded = q.pairs.iter().zip(&halves);
        let folded = folded.filter(|((a, b), h)| a == b && h.edge != Some(false));
        self.stats.folded = folded.count() as u64;
        drop(q);
        let is_fact = |p: &&Point| matches!(p.what, What::Fact(_));
        self.stats.facts = points.iter().filter(is_fact).count() as u64;
        let facts = map.has_facts();
        let passes = [
            facts.then_some(None),
            (!chosen.is_empty()).then_some(Some(chosen)),
        ];
        let mut on_facts = vec![false; points.len()];
        for with in passes.into_iter().flatten() {
            let left: Vec<usize> = (0..halves.len()).filter(|k| !holds[*k]).collect();
            if left.is_empty() {
                break;
            }
            let again: Vec<Half> = left.iter().map(|k| halves[*k]).collect();
            let q = design.question(map, points, &again, (with, facts));
            let kind = (None, with.is_some(), facts);
            let (now, _) = self.decide(cert, kind, &q.graph, &q.pairs)?;
            let rests = with.map(|c| design.rests(map, points, c));
            for ((k, now), half) in left.into_iter().zip(now).zip(&again) {
                holds[k] = now;
                on_facts[half.point] |= now && facts;
                let rests = rests.as_ref().is_some_and(|r| r[half.point]);
                self.stats.chosen += u64::from(now && rests && half.edge != Some(false));
            }
        }
        self.stats.on_facts = on_facts.iter().filter(|f| **f).count() as u64;
        let mut open = vec![false; points.len()];
        for (half, holds) in halves.iter().zip(&holds) {
            open[half.point] |= !holds;
        }
        let open = points.iter().zip(&open).filter(|(_, open)| **open);
        match listed(open.map(|(p, _)| p.what)) {
            (0, _) => Ok(on_facts),
            (n, first) => Err(Refusal::Open(n, first)),
        }
    }

    fn reset_phase(
        &mut self,
        (design, map): (&Design, &Map<'_>),
        cert: &Certificate,
        points: (&[Point], &[bool]),
        chosen: &Chosen<'_>,
    ) -> Result<(), Refusal> {
        if design.has_clocks() {
            return self.any_order((design, map), cert, points, chosen);
        }
        let mut phase = Phase::new(design, map, points, chosen);
        sized_graph(phase.graph())?;
        while let Some(asked) = phase.ask() {
            let t = phase.step();
            let kind = (Some(t), false, false);
            let (mut holds, folded) = self.decide(cert, kind, phase.graph(), &asked.pairs)?;
            let carried = holds.iter().zip(&asked.carried);
            self.stats.reset_chosen += carried.filter(|(h, c)| **h && **c).count() as u64;
            if let Some(pairs) = asked.chosen.as_ref().filter(|_| holds.contains(&false)) {
                let left: Vec<usize> = (0..holds.len()).filter(|k| !holds[*k]).collect();
                let pairs: Vec<_> = left.iter().map(|k| pairs[*k]).collect();
                let kind = (Some(t), true, false);
                let (now, _) = self.decide(cert, kind, phase.graph(), &pairs)?;
                for (k, now) in left.into_iter().zip(now) {
                    holds[k] = now;
                    self.stats.reset_chosen += u64::from(now && asked.rests[k]);
                }
            }
            self.stats.reset_claims += holds.len() as u64;
            self.stats.reset_folded += folded;
            phase.take(&asked, &holds).map_err(|w| Refusal::Pin(t, w))?;
        }
        match listed(phase.open().into_iter()) {
            (0, _) => Ok(()),
            (n, first) => Err(Refusal::Reset(n, first)),
        }
    }

    /// The reset phase of a run with several clocks.
    fn any_order(
        &mut self,
        (design, map): (&Design, &Map<'_>),
        cert: &Certificate,
        (points, on_facts): (&[Point], &[bool]),
        chosen: &Chosen<'_>,
    ) -> Result<(), Refusal> {
        let phase = Unordered::new(design, map, (points, on_facts));
        let clocks = u32::try_from(design.claims.clocks.len()).unwrap_or(u32::MAX);
        let steps = design.claims.reset_steps;
        let mut ask = AnyOrder {
            rests: design.rests(map, points, chosen),
            run: self,
            cert,
            chosen,
            phase: &phase,
        };
        let settled = order::settle(&phase.claims, (clocks, steps, steps), &mut ask)?;
        if let Some(k) = settled.pins.first() {
            return Err(Refusal::Pins(points[*k].what));
        }
        self.stats.needs = settled.needs;
        match listed(settled.open.iter().map(|k| points[*k].what)) {
            (0, _) => Ok(()),
            (n, first) => Err(Refusal::Reset(n, first)),
        }
    }
}

/// The checker as the one that answers the questions of a reset phase with several clocks.
struct AnyOrder<'a, 'b> {
    run: &'a mut Run<'b>,
    cert: &'a Certificate,
    chosen: &'a Chosen<'a>,
    phase: &'a Unordered<'a>,
    /// For each claim whether it reads a chosen value.
    rests: Vec<bool>,
}

impl order::Ask for AnyOrder<'_, '_> {
    type Error = Refusal;

    fn reads_outside(&mut self, inside: &[bool]) -> Vec<bool> {
        self.phase.reads_outside(inside)
    }

    fn ask(&mut self, q: &order::Question<'_>) -> Result<Vec<bool>, Refusal> {
        let all = self.phase.question(q, None);
        let kind = (Some(q.number), false, false);
        let (mut holds, folded) = self.run.decide(self.cert, kind, &all.graph, &all.pairs)?;
        drop(all);
        if !self.chosen.is_empty() && holds.contains(&false) {
            let left: Vec<usize> = (0..holds.len()).filter(|k| !holds[*k]).collect();
            let claims: Vec<usize> = left.iter().map(|k| q.claims[*k]).collect();
            let q = order::Question {
                claims: &claims,
                ..*q
            };
            let with = self.phase.question(&q, Some(self.chosen));
            let kind = (Some(q.number), true, false);
            let (now, _) = self.run.decide(self.cert, kind, &with.graph, &with.pairs)?;
            for ((k, now), claim) in left.into_iter().zip(now).zip(&claims) {
                holds[k] = now;
                self.run.stats.reset_chosen += u64::from(now && self.rests[*claim]);
            }
        }
        self.run.stats.reset_claims += holds.len() as u64;
        self.run.stats.reset_folded += folded;
        Ok(holds)
    }
}

/// Checks a certificate of a design.
///
/// # Errors
/// [`Refusal`] when it is not accepted.
pub fn check(
    design: &Design,
    cert: &Certificate,
    solver: &dyn Solver,
    opts: &Options<'_>,
) -> Result<Stats, Refusal> {
    let map = design.map(cert).map_err(Refusal::File)?;
    let chosen = Chosen::new(design, &map, &cert.choices).map_err(Refusal::File)?;
    let want = |k: usize| opts.want.is_none_or(|w| w.get(k) == Some(&true));
    let points = design.points(&map, &want).map_err(Refusal::File)?;
    let mut run = Run {
        solver,
        opts: *opts,
        stats: Stats::default(),
    };
    let on_facts = run.points((design, &map), cert, &points, &chosen)?;
    run.reset_phase((design, &map), cert, (&points, &on_facts), &chosen)?;
    Ok(run.stats)
}

/// Checks a certificate from files: `step.aig`, `step.claims` and `cones.cert`.
///
/// # Errors
/// As [`check`], and [`Refusal::File`] for a file that is not read.
pub fn check_files(
    [graph, claims, cert]: [&Path; 3],
    solver: &dyn Solver,
    opts: &Options<'_>,
) -> Result<Stats, Refusal> {
    let open = |p: &Path| {
        let f = std::fs::File::open(p);
        f.map(|f| std::io::BufReader::with_capacity(1 << 16, f))
            .map_err(|e| Refusal::File(FileError::Io(e.to_string())))
    };
    let aig = crate::aiger::read(open(graph)?).map_err(|e| Refusal::File(FileError::Graph(e)))?;
    let claims = Claims::read(open(claims)?).map_err(Refusal::File)?;
    let design = Design::new(aig, claims).map_err(Refusal::File)?;
    let cert = Certificate::read(open(cert)?).map_err(Refusal::File)?;
    check(&design, &cert, solver, opts)
}
