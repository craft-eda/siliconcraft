//! The check of one cone at a time: a fixed register map, one claim of
//! one step for each cone, and the base after the reset phase.
//!
//! 1. The map gives what stands for each gold register bit in a state of the netlist (`map`,
//!    `guess`).
//! 2. The points are the compared bits and the gold register bits that a cone reads
//!    (`points`). An undefined bit of gold is a free variable of them.
//! 3. One run of the proof engine `sc-prove` decides all points together.
//! 4. The base checks that the map holds after the reset phase (`base`).
//! 5. A walk over the graph takes out what rests on a point that is not proved (`exact`).
//! 6. A proof says nothing about a compared bit that gold never defines. A run from reset shows that
//!    gold defines the bit (`cover`), or a proof that it never does (`vacuous`).
//!
//! Why this proves the netlist: with the base and all points, gold can follow each run of the
//! netlist. It starts where the map says, and where a register bit or an output is undefined it
//! takes the value of the netlist. So gold has a run with the same outputs.
//!
//! What is trusted here: the graph of the step and its lists (`sc_equiv_model::step`) and the file
//! that says what its literals are (`certify::claims`). Everything else only has to find a proof: the
//! map, the proof steps and the reset phase go to the checker as a certificate (`certify`), and it
//! makes the claims itself (`sc_equiv_cert::cones`).
//!
//! A point that stays open for free values of the undefined bits is asked once more with chosen ones
//! (`fill`). The checker makes that claim itself too.
//!
//! A point that is not proved for every state of the netlist is asked again for those in which the facts
//! of the RTL hold that it reads (`facts`): that a register has one of the values of its enum type. The
//! facts are points themselves, proved together for a step and in the base, and a false one is dropped.
//! They come at once when a point fails, and after the chosen values when one is only open.
//!
//! A guess of the samples whose point fails is taken back and the points that read it are asked
//! again, a bounded number of times. A wrong entry of the record or of the names is left out and the
//! check starts again (`wrong`), a bounded number of times too.
//!
//! Parallel: the samples, the guesses and the proof. Serial:
//! the encoding of the step and of the cover model, the building of the two sides of the question
//! (one task each), the walks, the copy and the file of the cover model (`cover`). They
//! grow with the design with a small constant for each gate; the design page has the measured
//! share.

mod base;
mod between;
pub(crate) mod certify;
pub(crate) mod cover;
mod exact;
mod facts;
mod fill;
pub(crate) mod graph;
mod guess;
pub(crate) mod hunt;
pub(crate) mod made;
mod map;
mod points;
mod program;
pub(crate) mod report;
mod samples;
mod vacuous;
mod values;
mod view;
mod wrong;

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_equiv_aig::Lit;
use sc_equiv_cert::cones::file::{Certificate, Section};
use sc_equiv_model::facts::Facts;
use sc_equiv_model::miter::{Cover, RegBitRef};
use sc_equiv_model::step::Step;
use sc_equiv_search::record::Record;
use sc_kernel::Job;
use sc_prove::{Carries, Conflicts, Spent};

use base::Base;
use facts::{Candidate, Fact};
use fill::Choices;
use map::{Entry, Line, RegisterMap, Source};
use points::{Answer, Cut, Effort, Point, Points, Proved, What, Work};
use report::{Defined, Outcome, Row, Status, name_of};
use wrong::Without;

/// The times that all points are asked at most: again only when a guess of the samples failed.
const TRIES: u32 = 4;

/// The times that the facts are asked for a step at most, and the failures that are looked at each time to
/// tell which part of a joined fact is false. What is left after the last time is dropped.
const FACT_ROUNDS: usize = 32;
const FACT_FAILURES: usize = 64;

/// The times that facts are dropped at most because they do not hold after the reset phase. Then there are
/// none.
const FACT_TRIES: u32 = 8;

/// The settings of the check.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Config<'a> {
    /// The rounds of 64 patterns of the samples from reset.
    pub(crate) rounds: u32,
    pub(crate) reset_steps: u32,
    pub(crate) seed: u64,
    /// The conflicts of a first call of the solver.
    pub(crate) conflicts: u64,
    pub(crate) record: Option<&'a Record>,
    /// The facts that the RTL mapping reads off the source.
    pub(crate) facts: &'a Facts,
    /// The search for a run from reset that defines a compared bit.
    pub(crate) search: cover::Search,
    /// Seeded errors of a test.
    pub(crate) faults: &'a [Fault],
}

/// A seeded error of a test: something that the check must notice.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Fault {
    /// The entry of the gold register bit `gold` is the flop bit `flop` of the netlist, or its
    /// complement.
    Entry {
        /// The name of the gold bit.
        gold: String,
        /// The name of the netlist bit.
        flop: String,
        /// Whether the entry is the complement.
        inverted: bool,
    },
    /// The entry of the gold register bit is a constant.
    Constant {
        /// The name of the gold bit.
        gold: String,
        /// The constant.
        value: bool,
    },
    /// The flop bit `flop` of the netlist has an entry: the flop bit `other`, or the constant 0 without
    /// one, or the complement.
    Flop {
        /// The name of the netlist bit.
        flop: String,
        /// The name of the other netlist bit.
        other: Option<String>,
        /// Whether the entry is the complement.
        inverted: bool,
    },
    /// The gold register bit has no entry.
    NoEntry {
        /// The name of the gold bit.
        gold: String,
    },
    /// The point of the gold register bit is dropped after the points are collected.
    NoRegisterPoint {
        /// The name of the gold bit.
        gold: String,
    },
    /// The points of the flops with an entry are dropped after the points are collected.
    NoFlopPoints,
    /// Every fact counts as proved, for a step and after the reset phase, and the points of the facts are
    /// dropped after the points are collected.
    NoFactPoints,
    /// The point of the compared bit is dropped after the points are collected.
    NoComparePoint {
        /// The bit as the report names it.
        bit: String,
    },
    /// The netlist has other content when the run reads it again.
    OtherInput,
    /// The certificate has no proof steps.
    LostSteps,
    /// The runs from reset of the samples end after their first step.
    CutRuns,
    /// When a claim reads an undefined bit, no claim but those about flops and those that folding decides is
    /// proved for all values.
    OpenForFree,
    /// A claim about every state that fails counts as open, as if the solver had given up.
    FailuresAreOpen,
    /// A first call of the solver has this many conflicts, so its work ends early.
    Conflicts(u64),
    /// The chosen values are random functions of the netlist and the inputs, by this seed.
    AnyChoice(u64),
    /// Every point that rests on a chosen value counts as one that changes with it.
    Leak,
}

/// The position of the register bit with the declared name `name`, for the seeded errors.
///
/// # Panics
/// When there is none: a test that seeds nothing says nothing.
fn gold_named(step: &Step, name: &str) -> usize {
    let want = format!("gold.{name}");
    let found = step
        .gold
        .iter()
        .position(|g| name_of(step, g.latch.var()) == want);
    found.unwrap_or_else(|| panic!("no register bit `{want}` to seed"))
}

/// The register bit of the netlist with the declared name `name`, for the seeded errors.
///
/// # Panics
/// When there is none.
fn flop_named(step: &Step, name: &str) -> Lit {
    let want = format!("impl.{name}");
    let to = step.imp.iter().find(|l| name_of(step, l.var()) == want);
    *to.unwrap_or_else(|| panic!("no register bit `{want}` to seed"))
}

/// Puts the seeded errors of the map in.
fn spoil_map(step: &Step, map: &mut RegisterMap, faults: &[Fault]) {
    for f in faults {
        let (gold, to) = match f {
            Fault::Entry {
                gold,
                flop,
                inverted,
            } => {
                let to = flop_named(step, flop);
                (gold, if *inverted { !to } else { to })
            }
            Fault::Flop {
                flop,
                other,
                inverted,
            } => {
                let to = other.as_ref().map_or(Lit::FALSE, |o| flop_named(step, o));
                let to = if *inverted { !to } else { to };
                map.join_flops(&[(flop_named(step, flop), to)], Source::Seeded);
                continue;
            }
            Fault::Constant { gold, value } => (gold, map::constant(*value)),
            Fault::NoEntry { gold } => {
                map.remove(gold_named(step, gold));
                continue;
            }
            Fault::NoRegisterPoint { .. }
            | Fault::NoFlopPoints
            | Fault::NoFactPoints
            | Fault::NoComparePoint { .. }
            | Fault::OtherInput
            | Fault::OpenForFree
            | Fault::FailuresAreOpen
            | Fault::Conflicts(_)
            | Fault::AnyChoice(_)
            | Fault::Leak
            | Fault::LostSteps
            | Fault::CutRuns => continue,
        };
        let source = Source::Seeded;
        map.set(gold_named(step, gold), Entry { to, source });
    }
}

/// Drops the points that the seeded errors name.
fn spoil_points(step: &Step, points: &mut Points, faults: &[Fault]) {
    for f in faults {
        let n = points.list.len();
        match f {
            Fault::NoRegisterPoint { gold } => {
                let k = gold_named(step, gold);
                points.list.retain(|p| p.what != What::Register(k));
            }
            Fault::NoFlopPoints => {
                points.list.retain(|p| !matches!(p.what, What::Flop(_)));
                continue;
            }
            Fault::NoFactPoints => {
                points.list.retain(|p| !matches!(p.what, What::Fact(_)));
                continue;
            }
            Fault::NoComparePoint { bit } => {
                points.list.retain(
                    |p| !matches!(p.what, What::Compare(k) if step.compares[k].bit == *bit),
                );
            }
            Fault::Entry { .. }
            | Fault::Flop { .. }
            | Fault::Constant { .. }
            | Fault::NoEntry { .. }
            | Fault::OtherInput
            | Fault::OpenForFree
            | Fault::FailuresAreOpen
            | Fault::Conflicts(_)
            | Fault::AnyChoice(_)
            | Fault::Leak
            | Fault::LostSteps
            | Fault::CutRuns => continue,
        }
        assert!(points.list.len() < n, "no point to drop for {f:?}");
    }
}

/// The answers so far, by what a point is about.
type Answers = BTreeMap<(u8, usize), Answer>;

/// The kind of the answers about facts.
const FACT: u8 = 3;

fn slot(w: What) -> (u8, usize) {
    match w {
        What::Compare(k) => (0, k),
        What::Register(k) => (1, k),
        What::Flop(v) => (2, v as usize),
        What::Fact(k) => (FACT, k),
    }
}

/// The words that are asked apart from the others, at most: each question reads the whole step once.
const PARTS: usize = 64;

/// The points of a run with their answers.
struct Asked {
    points: Points,
    answers: Vec<Answer>,
    /// The points that were asked for the states of the facts only.
    on_facts: Vec<bool>,
    base: Base,
    /// The points that read a chosen value and change with it where gold is defined.
    leaks: Vec<Point>,
}

/// The state of a run.
struct Run<'a> {
    step: &'a Step,
    cfg: &'a Config<'a>,
    effort: Effort,
    job: &'a Job,
    map: RegisterMap,
    known: Answers,
    /// The answers that are about the states of the facts of the map only.
    on_facts: BTreeSet<(u8, usize)>,
    /// The facts of the RTL, and those about flops that are not asked again: they are false, share a
    /// flop with one that is not proved after the reset phase, or are too hard.
    candidates: Vec<Candidate>,
    dropped_facts: BTreeSet<Fact>,
    /// The proofs of the points so far. One of an earlier round still has the points that did not
    /// change since.
    sections: Vec<Section>,
    work: Work,
    /// The questions in their order, each with what it is about.
    questions: Vec<(&'static str, Work)>,
    /// The values of undefined bits, for the points that stayed open without.
    choices: Choices,
    /// The points whose proof is in a question with chosen values, also those that read none.
    beside_choices: BTreeSet<(u8, usize)>,
    /// The points of `beside_choices` that were proved again for the states of facts.
    again: u64,
    /// With one clock that a step can be without, the answers of the claims about a step without the edge
    /// ([`Point::resting`]), and whether they are about the states of the facts only.
    rested: BTreeMap<(u8, usize), (Answer, bool)>,
    /// What the lines of the record say, and whether runs of gold were tried to refute them.
    lines: Vec<Line>,
    refuted: bool,
    /// The flops whose entry from the record was taken back because its own claim did not hold.
    gone: BTreeSet<u32>,
    /// What the map leaves out. The check starts again when this grows.
    without: Without,
}

/// The number of the claims that fail and of the bits for which the map does not hold after the reset
/// phase. A claim that is only open says nothing about the map, and neither does the phase then.
fn failures(asked: &Asked) -> usize {
    let fails = asked.answers.iter();
    let fails = fails.filter(|a| matches!(a, Answer::Fails(_))).count();
    if fails == 0 && asked.answers.contains(&Answer::Open) {
        return 0;
    }
    let b = &asked.base;
    fails + b.registers.len() + b.flops.len() + b.pins.len()
}

/// The state of a run that a trial of another map changes.
struct Before {
    map: RegisterMap,
    known: Answers,
    on_facts: BTreeSet<(u8, usize)>,
    dropped_facts: BTreeSet<Fact>,
    candidates: Vec<Candidate>,
    sections: usize,
    gone: BTreeSet<u32>,
    rested: BTreeMap<(u8, usize), (Answer, bool)>,
}

impl Run<'_> {
    /// Collects the points and asks those that have no answer.
    fn ask(&mut self) -> Result<(Points, Vec<Answer>), Diagnostic> {
        let step = self.step;
        let mut points = points::collect(step, &self.map);
        spoil_points(step, &mut points, self.cfg.faults);
        let ask: Vec<Point> = points
            .list
            .iter()
            .filter(|p| !self.known.contains_key(&slot(p.what)))
            .copied()
            .collect();
        // A claim about a flop reads no undefined bit, so the fault leaves it alone.
        let of_fault = self.cfg.faults.contains(&Fault::OpenForFree);
        let (flops, others): (Vec<Point>, Vec<Point>) =
            (ask.into_iter()).partition(|p| of_fault && matches!(p.what, What::Flop(_)));
        if !flops.is_empty() {
            self.answer(&flops, false, false)?;
        }
        self.answer(&others, of_fault, false)?;
        // Only a fact can help a point that fails. The others may be proved for chosen values (`last`).
        let answers = self.answers(&points);
        let fails = answers.iter().any(|a| matches!(a, Answer::Fails(_)));
        if fails && self.map.facts().is_empty() && !self.candidates.is_empty() {
            let open = self.open(&points);
            self.find_facts(&open)?;
            if !self.map.facts().is_empty() {
                points = self.with_new_points()?;
                let open = self.open(&points);
                self.answer(&open, of_fault, true)?;
            }
        }
        let answers = self.answers(&points);
        Ok((points, answers))
    }

    /// Keeps the answers that a question about `ask` had when it was cut short, for the report, and gives
    /// the reason. Only with `free` is a failure an answer: for chosen values or for the states of
    /// facts it says nothing.
    fn keep(&mut self, ask: &[Point], free: bool, cut: Cut<Answer>) -> Diagnostic {
        cut.after(|so_far| {
            let is_answer = |a: &Answer| a.is_proved() || free && matches!(a, Answer::Fails(_));
            let answers = ask.iter().zip(so_far).filter(|(_, a)| is_answer(a));
            self.known.extend(answers.map(|(p, a)| (slot(p.what), a)));
        })
    }

    /// The answers of `points`.
    fn answers(&self, points: &Points) -> Vec<Answer> {
        let answer = |p: &Point| self.known.get(&slot(p.what)).cloned();
        let points = points.list.iter();
        points.map(|p| answer(p).unwrap_or(Answer::Open)).collect()
    }

    /// Those of `points` that are not proved.
    fn open(&self, points: &Points) -> Vec<Point> {
        let is_open = |p: &&Point| !(self.known.get(&slot(p.what))).is_some_and(Answer::is_proved);
        points.list.iter().filter(is_open).copied().collect()
    }

    /// Puts the facts that the logic of the points `open` reads into the map, without those that a step
    /// does not keep.
    ///
    /// All facts are asked together, for the states in which all of them hold. The false ones are taken out
    /// and the others asked again, until a step keeps all of them.
    fn find_facts(&mut self, open: &[Point]) -> Result<(), Diagnostic> {
        let step = self.step;
        // The facts about flops, each with the constructs that say it.
        let mut all: BTreeMap<Fact, BTreeSet<&str>> = BTreeMap::new();
        for c in &self.candidates {
            if let Some(f) = c
                .on_flops(&self.map)
                .filter(|f| !self.dropped_facts.contains(f))
            {
                all.entry(f).or_default().insert(&c.source);
            }
        }
        let sources: Vec<String> = { all.values() }
            .map(|s| s.iter().copied().collect::<Vec<_>>().join(" and "))
            .collect();
        let all: Vec<Fact> = all.into_keys().collect();
        let mut which = facts::select(step, &self.map, open.iter(), (&all, false));
        for round in 0.. {
            if round == FACT_ROUNDS {
                self.dropped_facts
                    .extend(which.iter().map(|k| all[*k].clone()));
                which.clear();
            }
            let joined = facts::join(&all, &which);
            let source = |parts: &[usize]| {
                let of: Vec<&str> = parts.iter().map(|k| sources[*k].as_str()).collect();
                of.join(" and ")
            };
            let new = joined.iter().map(|j| (j.fact.clone(), source(&j.parts)));
            self.map.set_facts(step, new.collect());
            if joined.is_empty() {
                return Ok(());
            }
            let ask: Vec<Point> = (0..joined.len()).map(Point::fact).collect();
            let how = (None, true);
            let r = points::prove(step, &self.map, &ask, how, &self.effort, self.job);
            let mut r = r.map_err(|c| self.keep(&ask, false, c))?;
            self.did("facts", r.work);
            if self.cfg.faults.contains(&Fault::NoFactPoints) {
                r.answers.fill(Answer::Holds);
            }
            let mut wrong = BTreeSet::new();
            let mut looked_at = 0;
            for (k, a) in r
                .answers
                .iter()
                .enumerate()
                .filter(|a| *a.1 != Answer::Holds)
            {
                let parts = &joined[k].parts;
                let mut fails: Vec<usize> = Vec::new();
                if let Answer::Fails(Some(values)) = a
                    && parts.len() > 1
                    && looked_at < FACT_FAILURES
                {
                    looked_at += 1;
                    let next = &self.map.facts()[k].next;
                    let next = points::evaluate(step, &self.map, next, values, true);
                    let flops = &joined[k].fact.flops;
                    let has = |f: &Fact| {
                        let at = f.flops.iter().filter_map(|v| flops.binary_search(v).ok());
                        f.has(&at.map(|n| next[n]).collect::<Vec<bool>>())
                    };
                    fails.extend(parts.iter().filter(|p| !has(&all[**p])));
                }
                // Without a state that shows which part is false, all of them go.
                wrong.extend(if fails.is_empty() {
                    parts.clone()
                } else {
                    fails
                });
            }
            if wrong.is_empty() {
                for (p, a) in ask.iter().zip(r.answers) {
                    self.known.insert(slot(p.what), a);
                    self.on_facts.insert(slot(p.what));
                }
                self.sections.push(r.section);
                return Ok(());
            }
            self.dropped_facts
                .extend(wrong.iter().map(|k| all[*k].clone()));
            which.retain(|k| !wrong.contains(k));
        }
        Ok(())
    }

    /// Takes all facts out of the map, with the answers that are about their states.
    fn without_facts(&mut self) {
        for s in std::mem::take(&mut self.on_facts) {
            self.known.remove(&s);
            self.rested.remove(&s);
        }
        self.rested.retain(|s, _| s.0 != FACT);
        self.map.set_facts(self.step, Vec::new());
    }

    /// Drops the facts `broken`, which do not hold after the reset phase, and takes the others out of the
    /// map to be asked again.
    fn drop_facts(&mut self, broken: &[usize]) {
        // Each fact that shares a flop with one of them was joined to it, or left out for it.
        let flops = { broken.iter() }.flat_map(|k| &self.map.facts()[*k].fact.flops);
        let flops: BTreeSet<u32> = flops.copied().collect();
        let all = { self.candidates.iter() }.filter_map(|c| c.on_flops(&self.map));
        let wrong: Vec<Fact> = all
            .filter(|f| f.flops.iter().any(|v| flops.contains(v)))
            .collect();
        self.dropped_facts.extend(wrong);
        self.without_facts();
    }

    /// Asks `ask` and keeps the answers. With `open` none of them is proved when one reads an undefined
    /// bit. With `facts` the points are asked for the states of the facts of the map.
    fn answer(&mut self, ask: &[Point], open: bool, facts: bool) -> Result<(), Diagnostic> {
        if ask.is_empty() {
            return Ok(());
        }
        let step = self.step;
        let how = (None, facts);
        // What stays open is asked again (`passes`), with the values that decide it where gold is undefined. A
        // long search before that is for a question that can be the wrong one.
        let effort = Effort {
            most: points::FEW,
            ..self.effort
        };
        let r = points::prove(step, &self.map, ask, how, &effort, self.job);
        let mut r = r.map_err(|c| self.keep(ask, !facts, c))?;
        if open {
            let undefined: BTreeSet<u32> = step.undefined.iter().map(|l| l.var()).collect();
            if (self.reads(ask, &|v| undefined.contains(&v))).contains(&true) {
                r.section.steps.clear();
                // The checker needs no step for a claim that folding decides, so it proves it all the same. Called
                // open here, the two would ask other questions about the reset phase.
                let holds = r.answers.iter_mut().zip(&r.folded);
                let holds = holds.filter(|(a, folded)| **a == Answer::Holds && !**folded);
                holds.for_each(|(a, _)| *a = Answer::Open);
            }
        }
        if !facts && self.cfg.faults.contains(&Fault::FailuresAreOpen) {
            let fails = r.answers.iter_mut();
            let fails = fails.filter(|a| matches!(a, Answer::Fails(_)));
            fails.for_each(|a| *a = Answer::Open);
        }
        self.did("claims", r.work);
        self.sections.push(r.section);
        for (p, a) in ask.iter().zip(r.answers) {
            self.known.insert(slot(p.what), a);
            if facts {
                self.on_facts.insert(slot(p.what));
            }
        }
        Ok(())
    }

    /// Takes back the guesses of the samples that failed and the entries of flops that are not proved,
    /// with the answers that read them. `false` when there is none.
    ///
    /// The claim of a flop can hold only because of a wrong entry that it reads. Each round finds the next
    /// one, and there are few rounds. So in the `last` one every entry of a flop goes that rests on an
    /// open claim: one wrong entry costs no more than the entries that rest on it.
    fn take_back(&mut self, asked: &Asked, last: bool) -> bool {
        let walk = exact::Walk::new(self.step, &self.map, &asked.points.list);
        let after_reset: BTreeSet<usize> = asked.base.registers.iter().copied().collect();
        let apart: BTreeSet<u32> = asked.base.flops.iter().copied().collect();
        let mut wrong = BTreeSet::new();
        let mut flops = BTreeSet::new();
        let open = |p: &Point, a: &Answer| {
            let in_base = match p.what {
                What::Register(k) => after_reset.contains(&k),
                What::Flop(v) => apart.contains(&v),
                What::Compare(_) | What::Fact(_) => false,
            };
            *a != Answer::Holds || in_base
        };
        let points = asked.points.list.iter().zip(&asked.answers);
        let mut gone: Vec<bool> = points.map(|(p, a)| open(p, a)).collect();
        if last {
            let open: Vec<usize> = (0..gone.len()).filter(|k| gone[*k]).collect();
            gone = walk.lost(&open);
        }
        for ((p, a), gone) in asked.points.list.iter().zip(&asked.answers).zip(&gone) {
            if let (What::Flop(v), true) = (p.what, gone) {
                flops.insert(v);
                let of_record = self.map.flop(v).is_some_and(|e| e.source == Source::Record);
                if of_record && open(p, a) {
                    self.gone.insert(v);
                }
            }
        }
        for (p, a) in asked.points.list.iter().zip(&asked.answers) {
            if let What::Register(k) = p.what
                && let Some(e) = self.map.entry(k)
                && e.source == Source::Samples
                && (matches!(a, Answer::Fails(_)) || after_reset.contains(&k))
            {
                wrong.insert(k);
            }
        }
        if wrong.is_empty() && flops.is_empty() {
            return false;
        }
        // The facts are about the flops that the entries name.
        self.without_facts();
        // The gold bits whose entry was read through one of the flops have another entry now.
        let other = if flops.is_empty() {
            Vec::new()
        } else {
            self.map.remove_flops(&flops)
        };
        let changed: BTreeSet<usize> = wrong.iter().copied().chain(other).collect();
        self.forget(&asked.points.list, &walk, (&changed, &flops));
        for k in wrong {
            self.map.remove(k);
        }
        true
    }

    /// Forgets the answers of the points about the gold bits and flops `changed`, whose entries are other
    /// ones now, and of those that read one.
    fn forget(
        &mut self,
        points: &[Point],
        walk: &exact::Walk<'_>,
        (bits, flops): (&BTreeSet<usize>, &BTreeSet<u32>),
    ) {
        let latches = bits.iter().map(|k| self.step.gold[*k].latch);
        let reads = walk.reading(latches.chain(flops.iter().map(|v| Lit::new(*v, false))));
        for (p, r) in points.iter().zip(reads) {
            let gone = match p.what {
                What::Register(k) => bits.contains(&k),
                What::Flop(v) => flops.contains(&v),
                What::Compare(_) | What::Fact(_) => false,
            };
            if r || gone {
                self.known.remove(&slot(p.what));
                self.rested.remove(&slot(p.what));
            }
        }
    }

    /// Leaves out the lines of the record that a run of gold alone refutes, once. `true` when there is
    /// one.
    fn refute(&mut self) -> Result<bool, Diagnostic> {
        if std::mem::replace(&mut self.refuted, true) {
            return Ok(false);
        }
        let (steps, seed) = (self.cfg.reset_steps, self.cfg.seed);
        let lines = wrong::refuted(self.step, &self.lines, steps, seed)?;
        Ok(self.without.leave_out_lines(&lines))
    }

    /// The gold register bits whose entry by a name or the record may be wrong: those whose claims fail
    /// first, and the bits without an initial value that such claims read. Such a bit can hold the wrong
    /// value for ever, and only what reads it says so. Then the flops whose entry from the record such a
    /// claim reads, by variable.
    fn suspects(&self, asked: &Asked) -> (BTreeSet<usize>, BTreeSet<u32>) {
        let list = &asked.points.list;
        let own = report::own_status(asked);
        let first = report::look_first(self, list, &own);
        let is_bad = |i: &usize| matches!(own[*i], Status::Fails | Status::Base);
        let bad: Vec<usize> = (0..list.len()).filter(is_bad).collect();
        // In a circle of claims that read each other none is the first.
        let any = bad.iter().any(|i| first[*i]);
        let bad: Vec<&Point> = { bad.iter() }
            .filter(|i| first[**i] || !any)
            .map(|i| &list[*i])
            .collect();
        let of = |k: usize| self.map.entry(k).map(|e| e.source);
        let own = bad.iter().filter_map(|p| match p.what {
            What::Register(k) => Some(k),
            _ => None,
        });
        let own = own.filter(|k| matches!(of(*k), Some(Source::Name | Source::Record)));
        let mut out: BTreeSet<usize> = own.collect();
        let is_free = |k: &usize| {
            let g = &self.step.gold[*k];
            of(*k) == Some(Source::Record) && !g.has_init && g.start == sc_equiv_aig::Init::Free
        };
        let free: Vec<usize> = (0..self.step.gold.len()).filter(is_free).collect();
        let of_record = self.map.flops().filter(|f| f.1.source == Source::Record);
        let mut flops: BTreeSet<u32> = of_record.map(|f| f.0).collect();
        if !free.is_empty() || !flops.is_empty() {
            let read = view::reached(self.step, bad.iter().flat_map(|p| p.roots(&self.map)));
            let is_read = |k: &usize| read[self.step.gold[*k].latch.var() as usize];
            let gold = (0..self.step.gold.len()).filter(|k| is_read(k) || out.contains(k));
            let named = gold.filter_map(|k| self.map.named(k));
            let named: BTreeSet<u32> = named.map(|e| e.to.var()).collect();
            flops.retain(|v| read[*v as usize] || named.contains(v));
            out.extend(free.into_iter().filter(is_read));
        }
        (out, flops)
    }

    /// The number of the compared bits that `asked` proves.
    fn proved(&self, asked: &Asked) -> usize {
        let own = report::own_status(asked);
        let list = &asked.points.list;
        let open: Vec<usize> = (0..own.len())
            .filter(|k| own[*k] != Status::Holds)
            .collect();
        let gone = exact::Walk::new(self.step, &self.map, list).lost(&open);
        let points = list.iter().zip(gone);
        let points = points.filter(|(p, gone)| matches!(p.what, What::Compare(_)) && !gone);
        points.count()
    }

    /// Those of `bits` whose entry the samples from reset contradict: gold computes other values than those
    /// of the entry. An error of the netlist that needs a rare state leaves none, and then no other entry
    /// is looked for.
    fn contradicted(&self, mut bits: BTreeSet<usize>) -> Result<BTreeSet<usize>, Diagnostic> {
        if bits.is_empty() {
            return Ok(bits);
        }
        let step = self.step;
        let mut map = self.map.clone();
        for k in &bits {
            map.remove(*k);
        }
        let open: Vec<usize> = bits.iter().copied().collect();
        let (steps, seed) = (self.cfg.reset_steps, self.cfg.seed);
        let trail = samples::beside(step, &map, &open, steps, seed)?;
        let agrees = |k: usize| {
            let own = trail.of(&step.aig, step.gold[k].latch.var())?;
            let to = self.map.entry(k)?.to;
            if to.is_const() {
                return Some(!own.changes && own.first == (to == Lit::TRUE));
            }
            let flop = trail.of(&step.aig, to.var())?;
            let same = own.first == (flop.first != to.is_negated());
            Some(own.shape == flop.shape && same)
        };
        bits.retain(|k| agrees(*k) != Some(true));
        Ok(bits)
    }

    /// Looks for other entries of the register bits whose claims fail first. When more compared bits are
    /// proved with them, or fewer claims fail, what gave the old ones is left out, and the answer is
    /// `true`. Otherwise nothing changes.
    fn other_entries(&mut self, asked: &Asked, live: &Live) -> Result<bool, Diagnostic> {
        let (bits, flops) = self.suspects(asked);
        // The samples have an edge in every step, so they say nothing about an entry that is wrong without one.
        let at_rest = asked.points.list.iter().filter(|p| p.at_rest);
        let at_rest = at_rest.filter_map(|p| match p.what {
            What::Register(k) => Some(k),
            _ => None,
        });
        let at_rest: BTreeSet<usize> = at_rest.filter(|k| bits.contains(k)).collect();
        let mut bits = self.contradicted(&bits - &at_rest)?;
        bits.extend(at_rest);
        if !bits.is_empty() && self.trial(asked, (&bits, &BTreeSet::new()), live)? {
            return Ok(true);
        }
        // An entry of a flop that holds after the reset phase can be wrong before: it gives gold a start, and
        // the input of a cell shows it.
        let no_reason = bits.is_empty() && asked.base.pins.is_empty();
        if flops.is_empty() || no_reason {
            return Ok(false);
        }
        self.trial(asked, (&bits, &flops), live)
    }

    /// [`Run::other_entries`] for the register bits `taken` and the entries of `flops`.
    fn trial(
        &mut self,
        asked: &Asked,
        (taken, flops): (&BTreeSet<usize>, &BTreeSet<u32>),
        live: &Live,
    ) -> Result<bool, Diagnostic> {
        let step = self.step;
        let before = Before {
            map: self.map.clone(),
            known: self.known.clone(),
            on_facts: self.on_facts.clone(),
            dropped_facts: self.dropped_facts.clone(),
            candidates: self.candidates.clone(),
            sections: self.sections.len(),
            gone: self.gone.clone(),
            rested: self.rested.clone(),
        };
        let walk = exact::Walk::new(step, &before.map, &asked.points.list);
        let walk_proved = self.proved(asked);
        self.without_facts();
        self.map.remove_flops(flops);
        for k in taken {
            self.map.remove(*k);
        }
        let old = (&before.map, &walk, walk_proved);
        let better = self.trial_rounds(asked, (taken, flops), old, live);
        // After a stop too: the report is about the map from before.
        self.map = before.map;
        self.known = before.known;
        self.on_facts = before.on_facts;
        self.dropped_facts = before.dropped_facts;
        self.candidates = before.candidates;
        self.sections.truncate(before.sections);
        self.gone = before.gone;
        self.rested = before.rested;
        better
    }

    /// The rounds of [`Run::trial`] on the changed map. `old` is the map before with the walk over it and
    /// the number of compared bits proved.
    fn trial_rounds(
        &mut self,
        asked: &Asked,
        (taken, flops): (&BTreeSet<usize>, &BTreeSet<u32>),
        (old, walk, walk_proved): (&RegisterMap, &exact::Walk<'_>, usize),
        live: &Live,
    ) -> Result<bool, Diagnostic> {
        let step = self.step;
        let steps = self.cfg.reset_steps;
        guess::complete(step, &mut self.map, steps, &self.effort, self.job)?;
        let to = |m: &RegisterMap, k: usize| m.entry(k).map(|e| e.to);
        let is_new = |k: &usize| to(&self.map, *k) != to(old, *k);
        let changed: BTreeSet<usize> = (0..step.gold.len()).filter(is_new).collect();
        self.forget(&asked.points.list, walk, (&changed, flops));
        let mut better = false;
        // A guess of the samples that fails too is taken back.
        if let Some((new, _)) = self.rounds(live)? {
            let proved = (self.proved(&new), walk_proved);
            // A claim that is not made any more is no claim that holds.
            let removed = taken.iter().filter(|k| self.map.entry(**k).is_none());
            let fewer = failures(&new) + removed.count() < failures(asked);
            better = proved.0 > proved.1 || (proved.0 == proved.1 && fewer);
        }
        if better {
            let maps = (old, &self.map);
            better = self.without.blame(&self.lines, maps, (taken, flops));
        }
        Ok(better)
    }

    /// With one clock that a step can be without, asks the claims about a step without the edge for the
    /// `points` that are proved with it: together they are the claim about every step. One that is not
    /// proved takes the place of its point, with its answer.
    ///
    /// Folding decides nearly all of them, because without an edge a register keeps its value or takes that of
    /// its asynchronous reset.
    fn at_rest(
        &mut self,
        points: &mut [Point],
        answers: &mut [Answer],
        on_facts: &mut [bool],
    ) -> Result<(), Diagnostic> {
        let step = self.step;
        if step.halves.is_empty() {
            return Ok(());
        }
        let is_new = |(p, a): &(&Point, &Answer)| {
            a.is_proved() && !p.at_rest && !self.rested.contains_key(&slot(p.what))
        };
        let new = points.iter().zip(&*answers).filter(is_new);
        let mut ask: Vec<Point> = new
            .filter_map(|(p, _)| p.resting(step, &self.map))
            .collect();
        for facts in [false, true] {
            if ask.is_empty() || facts && self.map.facts().is_empty() {
                break;
            }
            let how = (None, facts);
            let r = points::prove(step, &self.map, &ask, how, &self.effort, self.job);
            let r = r.map_err(|c| {
                // For the report of a stopped run, as [`Run::keep`]: with facts only a proof says something.
                c.after(|so_far| {
                    let of = ask.iter().map(|p| slot(p.what)).zip(so_far);
                    let of = of.filter(|(_, a)| !facts || a.is_proved());
                    self.rested.extend(of.map(|(p, a)| (p, (a, facts))));
                })
            })?;
            self.did("at-rest", r.work);
            self.sections.push(r.section);
            for (p, a) in ask.iter().zip(&r.answers) {
                self.rested.insert(slot(p.what), (a.clone(), facts));
            }
            let open = ask.iter().zip(r.answers);
            ask = { open.filter(|(_, a)| *a != Answer::Holds) }
                .map(|(p, _)| *p)
                .collect();
        }
        for ((p, a), on) in points.iter_mut().zip(answers).zip(on_facts) {
            let of = slot(p.what);
            let Some((rest, facts)) = self.rested.get(&of).filter(|_| a.is_proved()) else {
                continue;
            };
            if *rest == Answer::Holds {
                if *facts {
                    *on = true;
                    self.on_facts.insert(of);
                }
            } else if let Some(r) = p.resting(step, &self.map).filter(|_| !p.at_rest) {
                *p = r;
                *a = rest.clone();
            }
        }
        Ok(())
    }

    /// The points with their answers and the base.
    fn with_base(
        &mut self,
        mut points: Points,
        mut answers: Vec<Answer>,
    ) -> Result<Asked, Diagnostic> {
        let on_facts = points.list.iter();
        let on_facts = on_facts.map(|p| self.on_facts.contains(&slot(p.what)));
        let mut on_facts: Vec<bool> = on_facts.collect();
        self.at_rest(&mut points.list, &mut answers, &mut on_facts)?;
        let proved: Vec<bool> = answers.iter().map(Answer::is_proved).collect();
        Ok(Asked {
            base: self.base(&points.list, (&proved, &on_facts))?,
            points,
            answers,
            on_facts,
            leaks: Vec::new(),
        })
    }

    /// Takes the facts out of the map that no proved point needs, and the base again without them. A fact
    /// makes the points that read it rest on its own point, and on what that rests on.
    fn only_needed_facts(&mut self, asked: Asked) -> Result<Asked, Diagnostic> {
        let step = self.step;
        let facts: Vec<Fact> = self.map.facts().iter().map(|h| h.fact.clone()).collect();
        let points = asked.points.list.iter().zip(&asked.answers);
        let needs = points
            .zip(&asked.on_facts)
            .filter(|((p, a), on)| **on && a.is_proved() && !matches!(p.what, What::Fact(_)));
        // Either half of a claim can need a fact.
        let needs: Vec<Point> = needs
            .flat_map(|((p, _), _)| [Some(*p), p.resting(step, &self.map)])
            .flatten()
            .collect();
        let needed = facts::select(step, &self.map, needs.iter(), (&facts, true));
        if needed.len() == facts.len() {
            return Ok(asked);
        }
        let new = needed.iter().map(|k| {
            let h = &self.map.facts()[*k];
            (h.fact.clone(), h.source.clone())
        });
        let new = new.collect();
        self.map.set_facts(step, new);
        let of_facts: Vec<Answer> = needed
            .iter()
            .filter_map(|k| self.known.get(&(FACT, *k)).cloned())
            .collect();
        // The other answers stay: those that `last` found are in `asked` only.
        let points = asked.points.list.iter().zip(asked.answers);
        for (p, a) in points.filter(|(p, _)| !p.at_rest) {
            self.known.insert(slot(p.what), a);
        }
        self.rested.retain(|s, _| s.0 != FACT);
        self.known.retain(|s, _| s.0 != FACT);
        self.on_facts.retain(|s| s.0 != FACT);
        if needed.is_empty() {
            self.on_facts.clear();
        }
        for (a, k) in of_facts.into_iter().zip(0..) {
            self.known.insert((FACT, k), a);
            self.on_facts.insert((FACT, k));
        }
        let mut points = points::collect(step, &self.map);
        spoil_points(step, &mut points, self.cfg.faults);
        let answers = self.answers(&points);
        let leaks = asked.leaks;
        let new = self.with_base(points, answers)?;
        Ok(Asked { leaks, ..new })
    }

    /// Asks the points and the base until no guess has to be taken back, with the number of rounds.
    /// `None` when a line of the record is refuted, which a round asks for only when a claim fails.
    fn rounds(&mut self, live: &Live) -> Result<Option<(Asked, u32)>, Diagnostic> {
        let mut rounds = 0;
        let mut fact_rounds = 0;
        loop {
            rounds += 1;
            let phase = live.phase("points");
            let (points, answers) = self.ask()?;
            drop(phase);
            let phase = live.phase("base");
            let asked = self.with_base(points, answers)?;
            drop(phase);
            if failures(&asked) > 0 && self.refute()? {
                return Ok(None);
            }
            if asked.base.pins.is_empty() && !asked.base.facts.is_empty() {
                fact_rounds += 1;
                rounds -= 1;
                self.drop_facts(&asked.base.facts);
                if fact_rounds == FACT_TRIES {
                    self.candidates.clear();
                }
                continue;
            }
            if rounds == TRIES || !self.take_back(&asked, rounds + 1 == TRIES) {
                return Ok(Some((asked, rounds)));
            }
        }
    }

    /// Asks all claims: the rounds, other entries for what fails, and the last means for what stays open.
    /// `None` when what the map leaves out has grown, which only happens with `again`. `named` and
    /// `guessed` are for the end.
    fn claims(
        &mut self,
        (named, guessed): (usize, guess::Guessed),
        again: bool,
        live: &Live,
    ) -> Result<Option<End>, Diagnostic> {
        let Some((mut asked, rounds)) = self.rounds(live)? else {
            return Ok(None);
        };
        if again && failures(&asked) > 0 {
            let _phase = live.phase("other-entries");
            if self.other_entries(&asked, live)? {
                return Ok(None);
            }
        }
        // With a claim that fails the netlist is not proved, whatever a hard claim beside it says.
        let fails = asked.answers.iter().any(|a| matches!(a, Answer::Fails(_)));
        let ask = !fails || self.cfg.faults.contains(&Fault::OpenForFree);
        if ask && asked.answers.contains(&Answer::Open) {
            let _phase = live.phase("last");
            if let Err(d) = self.last(&mut asked) {
                // For the report: the answers of the passes are in `asked` only.
                let had = asked.points.list.iter().zip(&asked.answers);
                let had = had.filter(|(_, a)| **a != Answer::Open);
                self.known
                    .extend(had.map(|(p, a)| (slot(p.what), a.clone())));
                return Err(d);
            }
        }
        if !self.map.facts().is_empty() {
            asked = self.only_needed_facts(asked)?;
        }
        let mut own = report::own_status(&asked).into_iter();
        let is_whole = own.all(|s| s == Status::Holds);
        let mut cleaner = None;
        if again && is_whole {
            let mut without = self.without.clone();
            let lines = wrong::of_flops(&self.lines, &self.map, &self.gone);
            cleaner = without.leave_out_lines(&lines).then_some(without);
        } else if again && self.refute()? {
            return Ok(None);
        }
        Ok(Some(End {
            asked,
            rounds,
            named,
            guessed,
            is_whole,
            cleaner,
        }))
    }

    /// Asks the points that stayed open once more, with the carries inside the words: for free values
    /// of the undefined bits first, and those that are still open for chosen ones. Where the
    /// implementation has free values of its own that a chosen one names, the chosen ones come first. A
    /// failure for those says nothing: the point stays open. Facts come after that, when a point is still open. Then the
    /// base again, for the run of gold with these values.
    fn last(&mut self, asked: &mut Asked) -> Result<(), Diagnostic> {
        let step = self.step;
        let list = asked.points.list.iter().zip(&asked.answers);
        let open: Vec<Point> = list
            .filter(|(_, a)| **a == Answer::Open)
            .map(|(p, _)| *p)
            .collect();
        // The map is final here: the values read it, and no entry comes or goes after them.
        self.choose(&open)?;
        self.passes(asked)?;
        let is_open = asked.answers.iter().any(|a| !a.is_proved());
        if is_open && self.map.facts().is_empty() && !self.candidates.is_empty() {
            self.facts_after_all(asked, &open)?;
        }
        self.at_rest(
            &mut asked.points.list,
            &mut asked.answers,
            &mut asked.on_facts,
        )?;
        let list = &asked.points.list;
        // Simulation: does a defined bit change with one of these bits all the same? All points that
        // read one are looked at: a claim of the reset phase can rest on a value too.
        let reads = self.reads(list, &|v| self.choices.has(v));
        let chosen: Vec<Point> = { list.iter().zip(reads) }
            .filter(|(_, reads)| *reads)
            .map(|(p, _)| *p)
            .collect();
        let mut leaks = fill::leaks(step, &self.map, &self.choices, &chosen, self.effort.seed)?;
        if self.cfg.faults.contains(&Fault::Leak) {
            leaks = (0..chosen.len()).collect();
        }
        asked.leaks = leaks.into_iter().map(|k| chosen[k]).collect();
        let proved: Vec<bool> = asked.answers.iter().map(Answer::is_proved).collect();
        asked.base = self.base(list, (&proved, &asked.on_facts))?;
        Ok(())
    }

    /// Chooses the values of the undefined bits that `points` read, with the present facts.
    fn choose(&mut self, points: &[Point]) -> Result<(), Diagnostic> {
        self.choices = fill::choices(self.step, &self.map, points, self.effort.seed)?;
        for f in self.cfg.faults {
            if let Fault::AnyChoice(seed) = f {
                self.choices.randomize(self.step, &self.map, *seed);
            }
        }
        Ok(())
    }

    /// Asks the open points in the order of [`Run::last`], for the states of the facts when
    /// the map has some.
    fn passes(&mut self, asked: &mut Asked) -> Result<(), Diagnostic> {
        let step = self.step;
        let choices = (!self.choices.is_empty()).then(|| self.choices.names_signals());
        let mut passes = passes_of(&self.effort, choices);
        let facts = !self.map.facts().is_empty();
        if choices.is_some() && self.cfg.faults.contains(&Fault::OpenForFree) {
            passes.retain(|p| p.0);
        }
        self.parts(asked)?;
        for (chosen, effort) in passes {
            let list = &asked.points.list;
            let open: Vec<usize> = (0..list.len())
                .filter(|k| asked.answers[*k] == Answer::Open)
                .collect();
            if open.is_empty() {
                break;
            }
            let points: Vec<Point> = open.iter().map(|k| list[*k]).collect();
            let choices = chosen.then_some(&self.choices);
            let how = (choices, facts);
            let r = points::prove(step, &self.map, &points, how, &effort, self.job);
            let r = r.map_err(|c| self.keep(&points, !chosen && !facts, c))?;
            let what = if chosen { "chosen" } else { "again" };
            self.take(asked, (&open, &points), r, (what, chosen));
        }
        Ok(())
    }

    /// Asks the open points of each register and port whose low bits are proved as a question of its own, when
    /// the netlist does not have the low bits of a sum in it. In one question two such words with equal low
    /// bits hide each other's counters. A word needs no repeated calls, so these questions have none.
    fn parts(&mut self, asked: &mut Asked) -> Result<(), Diagnostic> {
        let list = &asked.points.list;
        let is_open = |k: &usize| asked.answers[*k] == Answer::Open;
        let open: Vec<usize> = (0..list.len()).filter(is_open).collect();
        let points: Vec<Point> = open.iter().map(|k| list[*k]).collect();
        let facts = !self.map.facts().is_empty();
        let effort = Effort {
            again: 0,
            carries: Carries::All,
            ..self.effort
        };
        for part in points::parts(self.step, &points).into_iter().take(PARTS) {
            let own: Vec<Point> = part.iter().map(|i| points[*i]).collect();
            let r = points::prove_part(self.step, &self.map, &own, facts, &effort, self.job);
            if let Some(r) = r.map_err(|c| self.keep(&own, !facts, c))? {
                let at: Vec<usize> = part.iter().map(|i| open[*i]).collect();
                self.take(asked, (&at, &own), r, ("word", false));
            }
        }
        Ok(())
    }

    /// Checks the reset phase ([`base::check`]).
    fn base(
        &mut self,
        points: &[Point],
        (proved, on_facts): (&[bool], &[bool]),
    ) -> Result<Base, Diagnostic> {
        let base = base::check(self, points, (proved, on_facts))?;
        self.questions.push(("base", base.work));
        Ok(base)
    }

    /// Takes the work of a question into the counts.
    fn did(&mut self, what: &'static str, work: Work) {
        self.work = self.work.plus(work);
        self.questions.push((what, work));
    }

    /// Takes the answers `r` about `points`, which are at the places `at` of the list.
    fn take(
        &mut self,
        asked: &mut Asked,
        (at, points): (&[usize], &[Point]),
        r: Proved,
        (what, chosen): (&'static str, bool),
    ) {
        let facts = !self.map.facts().is_empty();
        // A failure in a state that no fact allows is no last word.
        let hide = !facts && self.cfg.faults.contains(&Fault::FailuresAreOpen);
        self.did(what, r.work);
        self.sections.push(r.section);
        let list = &asked.points.list;
        let rests = self.reads(points, &|v| chosen && self.choices.has(v));
        for ((k, a), rests) in at.iter().copied().zip(r.answers).zip(rests) {
            let of = slot(list[k].what);
            if facts && a == Answer::Holds {
                asked.on_facts[k] = true;
                self.on_facts.insert(of);
            }
            if chosen && a == Answer::Holds {
                self.beside_choices.insert(of);
            }
            match a {
                Answer::Holds if rests => asked.answers[k] = Answer::Chosen,
                Answer::Holds => asked.answers[k] = Answer::Holds,
                // A failure for all values is one of the design.
                Answer::Fails(_) if !chosen && !hide => asked.answers[k] = a,
                _ => {}
            }
        }
    }

    /// Asks for the facts that the open points read, and these points again. `chosen_for` are the points
    /// whose undefined bits have values.
    ///
    /// The checker asks for chosen values in the states of the facts. A proof that was made before in a
    /// question with chosen values is one of the same claim when neither the point nor one of its values
    /// reads a fact. The other ones are made again. When all of that proves no more points than before, nothing changes.
    fn facts_after_all(
        &mut self,
        asked: &mut Asked,
        chosen_for: &[Point],
    ) -> Result<(), Diagnostic> {
        let proved = |a: &Asked| {
            let points = a.points.list.iter().zip(&a.answers);
            let of_both = |w: What| matches!(w, What::Compare(_) | What::Register(_));
            points
                .filter(|(p, a)| of_both(p.what) && a.is_proved())
                .count()
        };
        let answers = asked.points.list.iter().zip(&asked.answers);
        for (p, a) in answers.filter(|(p, _)| !p.at_rest) {
            self.known.insert(slot(p.what), a.clone());
        }
        let open = self.open(&asked.points);
        // The answers without the edge go with the proofs that this adds.
        let (sections, rested) = (self.sections.len(), self.rested.clone());
        let mut now = None;
        for _ in 0..FACT_TRIES {
            self.find_facts(&open)?;
            if self.map.facts().is_empty() {
                break;
            }
            let points = self.with_new_points()?;
            let answers = self.answers(&points);
            let with = self.with_base(points, answers)?;
            if with.base.facts.is_empty() || !with.base.pins.is_empty() {
                now = Some(with);
                break;
            }
            self.drop_facts(&with.base.facts);
        }
        if let Some(mut now) = now {
            let choices = self.choices.clone();
            self.choose(chosen_for)?;
            let map = &self.map;
            let of_facts = self.choices.reading(&|v| map.fact_at(v).is_some());
            let reads = self.reads(&now.points.list, &|v| {
                map.fact_of(v).is_some() || of_facts.contains(&v)
            });
            let mut again = 0;
            let points = now.points.list.iter().zip(reads);
            for (a, (p, reads)) in now.answers.iter_mut().zip(points) {
                // A failure was one for a state that the facts may not allow.
                let redo = reads && self.beside_choices.contains(&slot(p.what));
                again += u64::from(redo);
                if redo || matches!(a, Answer::Fails(_)) {
                    *a = Answer::Open;
                }
            }
            self.passes(&mut now)?;
            if proved(&now) > proved(asked) {
                self.again += again;
                *asked = now;
                return Ok(());
            }
            self.choices = choices;
        }
        self.sections.truncate(sections);
        self.rested = rested;
        self.without_facts();
        Ok(())
    }

    /// The points with those that the facts of the map add, which are asked.
    fn with_new_points(&mut self) -> Result<Points, Diagnostic> {
        // The facts read flops of their own, with entries that have points too.
        let mut points = points::collect(self.step, &self.map);
        spoil_points(self.step, &mut points, self.cfg.faults);
        let is_new = |p: &&Point| !self.known.contains_key(&slot(p.what));
        let new: Vec<Point> = points.list.iter().filter(is_new).copied().collect();
        self.answer(&new, self.cfg.faults.contains(&Fault::OpenForFree), false)?;
        Ok(points)
    }

    /// For each of `points` whether it reads a variable that is no gate and for which `is` holds.
    fn reads(&self, points: &[Point], is: &dyn Fn(u32) -> bool) -> Vec<bool> {
        let live = view::reached(self.step, points.iter().flat_map(|p| p.roots(&self.map)));
        let read = view::run(self.step, &live, &mut view::Any, &mut |_, v| is(v));
        let any = |p: &Point| p.roots(&self.map).any(|l| read[l.var() as usize]);
        points.iter().map(any).collect()
    }
}

/// The questions of [`Run::passes`] with their effort, and whether each is for chosen values. `choices` is
/// none without a chosen value, else whether one names a signal of the implementation.
fn passes_of(effort: &Effort, choices: Option<bool>) -> Vec<(bool, Effort)> {
    let free = Effort {
        carries: Carries::All,
        ..*effort
    };
    let more = Effort {
        again: 4 * effort.again,
        ..free
    };
    // A failure for chosen values says that the choice is wrong and nothing about the netlist, so it
    // does not end the search for the other claims.
    let chosen = |e: Effort| Effort {
        refuted: u64::MAX,
        // The value is a signal of the implementation, with its logic.
        copied: choices == Some(true),
        ..e
    };
    match choices {
        None => vec![(false, more)],
        Some(false) => vec![(false, free), (true, chosen(more))],
        // The two sides have the same undefined values then, so this is the cheap question.
        Some(true) => vec![(true, chosen(free)), (false, free), (true, chosen(more))],
    }
}

/// The register bits of the netlist that a claim reads on its side and that no entry of the map
/// names.
fn without_partner(step: &Step, map: &RegisterMap, points: &[Point]) -> Vec<usize> {
    let mut named = vec![false; step.aig.num_vars() as usize + 1];
    for e in (0..step.gold.len()).filter_map(|k| map.entry(k)) {
        named[e.to.var() as usize] = true;
    }
    for (v, _) in map.flops() {
        named[v as usize] = true;
    }
    let read = view::reached(step, points.iter().map(|p| p.imp));
    (0..step.imp.len())
        .filter(|k| {
            let v = step.imp[*k].var() as usize;
            read[v] && !named[v]
        })
        .collect()
}

/// Encodes the step again with some gold register bits that read as x.
pub(crate) type Encode<'a> = &'a mut dyn FnMut(&BTreeSet<RegBitRef>) -> Result<Step, Diagnostic>;

/// Which compared bits gold defines, for the result `out`: a run from reset, a proof that there is
/// none, or a bounded search for one.
fn defined(
    run: &Run<'_>,
    out: &mut Outcome,
    cover: Cover,
    encode: Encode<'_>,
) -> Result<(), Diagnostic> {
    let (step, cfg, job) = (run.step, run.cfg, run.job);
    let n = (cfg.rounds, cfg.reset_steps, cfg.seed);
    let mut runs = cover::Runs::take(cover, step, &run.map, n, job)?;
    if cfg.faults.contains(&Fault::CutRuns) {
        runs.cut(job)?;
    }
    let missed = |runs: &cover::Runs, never: &BTreeSet<usize>| -> Vec<usize> {
        let open = |k: &usize| !runs.shows.defined[*k] && !never.contains(k);
        (0..step.compares.len()).filter(open).collect()
    };
    let mut never = BTreeSet::new();
    let left = missed(&runs, &never);
    if !left.is_empty() {
        // "Never" is about the states that the map gives. So only the entries that hold in every
        // reachable state count, those with a claim that is proved and rests on nothing open, and
        // every other bit has any value. (Bits that read as x can show one that no claim reads.) The
        // flops of the netlist have any values.
        let mut proved = run.map.without_flops();
        for k in (0..step.gold.len()).filter(|k| !out.held[*k]) {
            proved.remove(k);
        }
        // With several clocks the phase can be longer than its number.
        let least = if step.ticks.is_empty() { 2 } else { 1 };
        let is_early = |k: &usize| step.compares[*k].kind.is_pin() && cfg.reset_steps >= least;
        let (early, after): (Vec<usize>, Vec<usize>) = left.iter().copied().partition(is_early);
        let ask = vacuous::Asked {
            after: &after,
            early: &early,
        };
        let mut again = |stuck: &BTreeSet<RegBitRef>| {
            let new = encode(stuck)?;
            let map = proved.carry(step, &new);
            Ok((new, map))
        };
        // A register that stores an x at each edge keeps it without one. So one clock gives a step for each
        // of its edges, and of several there is one edge at least.
        let before = match step.ticks.len() {
            0 => cfg.reset_steps.max(1),
            1 => cfg.reset_steps,
            _ => cfg.reset_steps.min(1),
        };
        never = vacuous::find(step, &proved, ask, before, (&run.effort, job), &mut again)?;
    }
    let open: Vec<u32> = (missed(&runs, &never).into_iter())
        .map(|k| u32::try_from(k).unwrap_or(u32::MAX))
        .collect();
    runs.search(&open, &cfg.search, job)?;
    let shows = std::mem::take(&mut runs.shows);
    let status = |(k, shown): (usize, &bool)| match shown {
        true => Defined::Somewhere,
        false if never.contains(&k) => Defined::Never,
        false => Defined::Unknown,
    };
    out.defined = shows.defined.iter().enumerate().map(status).collect();
    let is_open = |d: &&Defined| **d == Defined::Unknown;
    let unknown = out.defined.iter().filter(is_open).count();
    for (name, n) in [
        ("defined-by-samples", step.compares.len() - left.len()),
        ("defined-by-search", open.len() - unknown),
        ("defined-never", never.len()),
        ("defined-unknown", unknown),
        ("defined-runs", shows.runs.len()),
    ] {
        out.counts.push((name.to_owned(), n as u64));
    }
    if let Some(steps) = shows.searched {
        let name = "defined-search-steps".to_owned();
        out.counts.push((name, u64::from(steps)));
    }
    out.undefined.clone_from(&shows.undefined);
    out.shows = shows;
    Ok(())
}

/// Adds what the run `run` did and how it ended to the counts of `out`.
fn count(run: &Run<'_>, end: &Asked, out: &mut Outcome) {
    let step = run.step;
    let base = &end.base;
    for (name, n) in [
        ("map-without-entry", run.map.without_entry() as u64),
        ("map-flops", run.map.flops().count() as u64),
        ("facts-dropped", run.dropped_facts.len() as u64),
        ("facts", run.map.facts().len() as u64),
        ("points-again-for-facts", run.again),
        (
            "points-on-facts",
            end.on_facts.iter().filter(|x| **x).count() as u64,
        ),
        ("points", end.points.list.len() as u64),
        ("points-free-register-bits", end.points.free.len() as u64),
        (
            "netlist-without-partner",
            without_partner(step, &run.map, &end.points.list).len() as u64,
        ),
        ("prove-leaves", run.work.leaves),
        ("prove-gates", run.work.gates),
        ("prove-merged", run.work.merged),
        ("prove-hashed", run.work.hashed),
        ("prove-work", run.work.units),
        ("base-asked", base.asked),
        ("base-folded", base.folded),
        ("base-gates", base.work.gates),
        ("base-work", base.work.units),
        ("hunt-runs", out.hunt.runs),
        ("hunt-asked", out.hunt.asked),
        ("hunt-trails", out.hunt.trails.len() as u64),
        (
            "hunt-sure",
            out.hunt.trails.iter().filter(|t| t.sure).count() as u64,
        ),
        ("undefined-bits", step.undefined.len() as u64),
        ("undefined-trials", run.choices.search().trials),
        ("undefined-unsettled", run.choices.search().unsettled),
    ] {
        out.counts.push((name.to_owned(), n));
    }
    count_conflicts(run, out);
}

/// Adds the conflicts by step, and those of each question that needed any. `charged` are taken from the
/// allowance of the repeated calls, and nothing but the size of the question bounds the others.
fn count_conflicts(run: &Run<'_>, out: &mut Outcome) {
    let all = { run.questions.iter() }.fold(Work::default(), |all, q| all.plus(q.1));
    let asked = { run.questions.iter() }.filter(|q| q.1.conflicts != Conflicts::default());
    let named = { (1..).zip(asked) }.map(|(n, (what, w))| (format!("question-{n}-{what}"), w));
    for (name, w) in std::iter::once(("conflicts".to_owned(), &all)).chain(named) {
        let c = &w.conflicts;
        let mut push = |of: &str, n| out.counts.push((format!("{name}-{of}"), n));
        push("claims", w.claims);
        push("copies", w.copies);
        push("charged", c.sum(true));
        push("not-charged", c.sum(false));
        push("spots", w.spots[0]);
        push("spots-at-end", w.spots[1]);
        push("words-alone", w.words);
        for s in Spent::ALL.into_iter().filter(|s| c.of(*s) > 0) {
            push(s.as_str(), c.of(s));
        }
    }
}

/// How a run ended.
struct End {
    asked: Asked,
    rounds: u32,
    /// The entries of the names and the record, and what the samples did.
    named: usize,
    guessed: guess::Guessed,
    /// Whether every claim holds.
    is_whole: bool,
    /// What to leave out for the same proof without the parts from before an entry was taken back.
    cleaner: Option<Without>,
}

/// Makes the map without `without` and asks the claims. `None` for the end when what the map leaves out
/// has grown, which happens a few times at most.
fn attempt<'a>(
    step: &'a Step,
    (cfg, job, live): (&'a Config<'a>, &'a Job, &Live),
    candidates: &[Candidate],
    without: Without,
) -> Result<(Run<'a>, Option<End>), Stopped> {
    let effort = Effort {
        conflicts: cfg.conflicts,
        again: 1,
        most: usize::MAX,
        seed: cfg.seed,
        carries: Carries::Read,
        refuted: points::REFUTED,
        copied: false,
    };
    let phase = live.phase("map");
    let mut map = RegisterMap::empty(step);
    let lines = map.add_named(step, cfg.record, &without);
    let named = step.gold.len() - map.without_entry();
    let again = without.can_grow();
    let mut run = Run {
        step,
        cfg,
        effort,
        job,
        map,
        known: Answers::new(),
        on_facts: BTreeSet::new(),
        candidates: candidates.to_vec(),
        dropped_facts: BTreeSet::new(),
        sections: Vec::new(),
        rested: BTreeMap::new(),
        work: Work::default(),
        questions: Vec::new(),
        choices: Choices::default(),
        beside_choices: BTreeSet::new(),
        again: 0,
        lines,
        refuted: !again,
        gone: BTreeSet::new(),
        without,
    };
    let guessed = guess::complete(step, &mut run.map, cfg.reset_steps, &effort, job);
    let end = guessed.and_then(|guessed| {
        spoil_map(step, &mut run.map, cfg.faults);
        drop(phase);
        run.claims((named, guessed), again, live)
    });
    match end {
        Ok(end) => Ok((run, end)),
        Err(why) => {
            let rows = report::so_far(&run);
            Err(Stopped { why, rows })
        }
    }
}

/// What the checker has to repeat.
fn certificate(run: &mut Run<'_>, end: &mut Asked) -> Certificate {
    let step = run.step;
    let mut out = Certificate {
        map: certify::map(step, &run.map),
        flops: certify::flops(step, &run.map),
        facts: certify::facts(step, &run.map),
        sections: std::mem::take(&mut run.sections),
        choices: run.choices.certificate(step),
    };
    // Without a fact the claims are about every state. A proof that was made while there were facts stays
    // right for a point that reads none, because its question was the same.
    if run.map.facts().is_empty() {
        out.sections.iter_mut().for_each(|s| s.facts = false);
    } else {
        // The checker asks for chosen values in the states of the facts (`Run::facts_after_all`).
        let sections = out.sections.iter_mut();
        sections.filter(|s| s.chosen).for_each(|s| s.facts = true);
    }
    out.sections.append(&mut end.base.sections);
    if run.cfg.faults.contains(&Fault::LostSteps) {
        out.sections.iter_mut().for_each(|s| s.steps.clear());
    }
    out
}

/// Why the check ended without a result.
pub(crate) struct Stopped {
    pub(crate) why: Diagnostic,
    /// The claims with what was known about each, once the register map was made.
    pub(crate) rows: Vec<Row>,
}

impl From<Diagnostic> for Stopped {
    fn from(why: Diagnostic) -> Stopped {
        let rows = Vec::new();
        Stopped { why, rows }
    }
}

/// Runs the check. `live` opens the phases `map`, `points`, `base`, `other-entries`, `last`, `defined`
/// and `hunt`.
///
/// # Errors
/// A diagnostic of the job (a cancel), or of a question that is too large.
pub(crate) fn check(
    step: &Step,
    cover: Cover,
    cfg: &Config<'_>,
    job: &Job,
    live: &Live,
    encode: Encode<'_>,
) -> Result<Outcome, Stopped> {
    let (candidates, too_many) = facts::candidates(step, cfg.facts);
    let found = candidates.len() as u64;
    let mut without = Without::default();
    // A whole proof is kept until the one without the wrong entries is whole too.
    let mut whole = None;
    let (mut run, end) = loop {
        let how = (cfg, job, live);
        match attempt(step, how, &candidates, without)? {
            (run, Some(mut end)) => match (end.cleaner.take(), whole.take()) {
                (Some(cleaner), _) => {
                    without = cleaner;
                    whole = Some((run, end));
                }
                (None, Some(whole)) if !end.is_whole => break whole,
                (None, _) => break (run, end),
            },
            (run, None) => without = run.without,
        }
    };
    let End {
        asked: mut end,
        rounds,
        named,
        guessed,
        ..
    } = end;

    let mut out = report::make(&run, &end);
    out.left_out = run.without.describe(step, cfg.record);
    if out.refused.is_some() {
        return Ok(out);
    }
    out.certificate = certificate(&mut run, &mut end);
    let phase = live.phase("defined");
    if let Err(why) = defined(&run, &mut out, cover, encode) {
        return Err(out.stopped(why));
    }
    drop(phase);
    if out.may_differ() {
        let phase = live.phase("hunt");
        let open = |p: &&Point| matches!(p.what, What::Compare(k) if !out.proved[k]);
        let list: Vec<Point> = end.points.list.iter().filter(open).copied().collect();
        // The step does not say when a made clock has its edges. The runs of the miter do ([`made`]).
        out.on_miter = !step.made.is_empty();
        if !out.on_miter {
            out.hunt = match hunt::search(&run, &list) {
                Ok(h) => h,
                Err(why) => return Err(out.stopped(why)),
            };
        }
        out.look = report::look(&run, &end, &out);
        drop(phase);
    }
    count(&run, &end, &mut out);
    for (name, n) in [
        ("map-names-and-record", named as u64),
        ("map-open", guessed.open),
        ("map-guessed", guessed.made),
        ("map-rounds", guessed.rounds),
        ("map-left-out", out.left_out.len() as u64),
        ("facts-candidates", found),
        ("facts-too-many", too_many),
        ("points-rounds", u64::from(rounds)),
    ] {
        out.counts.push((name.to_owned(), n));
    }
    out.count_rows();
    Ok(out)
}

/// The check on two models, for tests that build their designs by hand.
#[cfg(any(test, feature = "testing"))]
pub mod testing {
    use std::collections::BTreeSet;

    use sc_api::diag::Diagnostic;
    use sc_api::live::Live;
    use sc_equiv_cert::cones::design::Design;
    use sc_equiv_cert::cones::file::{Certificate, Claims};
    use sc_equiv_cert::cones::{Options, Refusal, Stats};
    use sc_equiv_model::facts::Facts;
    use sc_equiv_model::ir::Model;
    use sc_equiv_model::miter::{MiterSpec, RegBitRef};
    use sc_equiv_model::rules::Rules;
    use sc_equiv_model::step::{Step, one_step};
    use sc_equiv_search::SearchBudget;
    use sc_equiv_search::record::Record;
    use sc_kernel::Job;

    use super::report::Defined;
    use super::{Config, Fault, check};
    use crate::testing::EngineSolver;

    /// What the check found.
    #[derive(Clone, Debug)]
    pub struct Found {
        /// For each compared bit, in the order of the bads of the miter, whether it is proved and
        /// rests on nothing open.
        pub proved: Vec<bool>,
        /// For each compared bit whether it is never defined.
        pub never_defined: Vec<bool>,
        /// For each compared bit whether it counts as compared: a replayed run from reset defines it.
        pub defined: Vec<bool>,
        /// The compared bits that only the bounded search defines.
        pub searched: u64,
        /// The register bits of the netlist that a claim reads and that no entry of the map names.
        pub without_partner: u64,
        /// The claims of the reset phase that were asked and those that folding decided.
        pub base: (u64, u64),
        /// The rows of the report.
        pub table: String,
        /// The runs from reset that the search for a difference found: the inputs with their names
        /// in each step.
        pub runs: Vec<Vec<Vec<(String, bool)>>>,
        /// For each of `runs` the compared bits that it shows, and whether they differ for every start
        /// that gold may choose and every value of an undefined bit.
        pub shows: Vec<(Vec<usize>, bool)>,
        /// The same runs, for [`Found::replay`].
        trails: Vec<super::hunt::Trail>,
        /// The mismatch to look at first.
        pub look: Option<String>,
        /// What the checker reads.
        pub files: Files,
        /// For each gold register bit whether its entry of the map holds.
        pub held: Vec<bool>,
        /// The flops of the netlist whose entry of the map holds, by latch.
        pub flops_held: Vec<u32>,
        /// The facts of the certificate that hold, by position.
        pub facts_held: Vec<usize>,
        /// The points that were proved for chosen values and again for the states of facts.
        pub again: u64,
        /// The facts about flops that the check dropped.
        pub facts_dropped: u64,
        /// The entries of the record and the names that the register map leaves out.
        pub left_out: Vec<String>,
        /// The pairs of made clocks, for the miter.
        pub clock_pairs: Option<Vec<sc_equiv_model::miter::ClockPair>>,
        /// Whether some claim is not proved.
        may_differ: bool,
    }

    impl Found {
        /// For each of `runs` the compared bits that differ in its last step on the miter `m`, as the run
        /// of a job replays it.
        #[must_use]
        pub fn replay(&self, m: &sc_equiv_model::miter::Miter) -> Vec<Vec<usize>> {
            let of = |t: &super::hunt::Trail| {
                let trace = crate::run::miter_trace(m, t);
                let values = sc_equiv_aig::eval(&m.model, &trace);
                let last = trace.steps.len().saturating_sub(1);
                let bads = 0..m.outputs.len();
                bads.filter(|k| values.bad_at(*k, last)).collect()
            };
            self.trails.iter().map(of).collect()
        }

        /// For designs that make clocks the bits that runs of the miter show to be different, as a job finds them. `m` is
        /// made with [`Found::clock_pairs`].
        ///
        /// # Panics
        /// Never: nothing cancels the job.
        #[must_use]
        pub fn shown_on(&self, m: &sc_equiv_model::miter::Miter, reset_steps: u32) -> Vec<usize> {
            let open = |k: &usize| !self.proved[*k] && super::made::can_show(m, *k);
            let open: Vec<usize> = (0..self.proved.len()).filter(open).collect();
            if !self.may_differ || open.is_empty() {
                return Vec::new();
            }
            let runs = super::made::search(m, &open, (reset_steps, 1), &Job::new(None));
            let mut out = BTreeSet::new();
            for r in runs.unwrap_or_else(|e| panic!("{e:?}")) {
                let sure = crate::run::is_sure(m, &r.trace, &r.bits);
                out.extend({ r.bits.iter().zip(sure) }.filter_map(|(k, sure)| sure.then_some(*k)));
            }
            out.into_iter().collect()
        }

        /// Those of [`Found::replay`] that differ for every start of gold and every reading of a clock at its own
        /// edge: the bits that a job would call different.
        #[must_use]
        pub fn confirmed(&self, m: &sc_equiv_model::miter::Miter) -> Vec<Vec<usize>> {
            let of = |(t, bits): (&super::hunt::Trail, Vec<usize>)| {
                let sure = crate::run::is_sure(m, &crate::run::miter_trace(m, t), &bits);
                bits.into_iter()
                    .zip(sure)
                    .filter_map(|(k, sure)| sure.then_some(k))
                    .collect()
            };
            self.trails.iter().zip(self.replay(m)).map(of).collect()
        }
    }

    /// The design and the certificate of a check, as the checker reads them from their files.
    #[derive(Clone, Debug)]
    pub struct Files {
        /// The design.
        pub design: Design,
        /// The certificate.
        pub certificate: Certificate,
    }

    impl Files {
        /// Whether the checker accepts `certificate` for the compared bits in `want`, with the solver
        /// in this process.
        ///
        /// # Errors
        /// Why it does not.
        pub fn check(&self, certificate: &Certificate, want: &[bool]) -> Result<Stats, Refusal> {
            let opts = Options {
                threads: 1,
                cancel: None,
                want: Some(want),
            };
            sc_equiv_cert::cones::check(&self.design, certificate, &EngineSolver, &opts)
        }
    }

    /// The files of `step` written and read again.
    fn files(step: &Step, reset_steps: u32, certificate: &Certificate) -> Files {
        let mut graph = Vec::new();
        let mut list = Vec::new();
        let mut cert = Vec::new();
        let mut write = || -> std::io::Result<()> {
            sc_equiv_aig::write(&step.aig, &mut graph, sc_equiv_aig::Form::Binary)?;
            let claims = super::certify::claims(step, reset_steps);
            claims.unwrap_or_else(|e| panic!("{e}")).write(&mut list)?;
            certificate.write(&mut cert)
        };
        write().unwrap_or_else(|e| panic!("{e}"));
        let graph = sc_equiv_cert::aiger::read(&graph[..]).unwrap_or_else(|e| panic!("{e}"));
        let claims = Claims::read(&list[..]).unwrap_or_else(|e| panic!("{e}"));
        let read = Certificate::read(&cert[..]).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(read, *certificate);
        Files {
            design: Design::new(graph, claims).unwrap_or_else(|e| panic!("{e}")),
            certificate: read,
        }
    }

    /// Runs the check on `gold` and `imp` without a record.
    ///
    /// # Errors
    /// As [`check_with`].
    ///
    /// # Panics
    /// As [`check_with`].
    pub fn check_models(
        gold: &Model,
        imp: &Model,
        spec: &MiterSpec,
        rules: &Rules,
        seed: u64,
        faults: &[Fault],
    ) -> Result<Found, Vec<Diagnostic>> {
        let none = Facts::default();
        check_with((gold, imp), spec, rules, seed, (faults, None, &none))
    }

    /// Runs the check on gold and the netlist.
    ///
    /// # Errors
    /// The diagnostics of the encoder or of the job.
    ///
    /// # Panics
    /// When the set of points is not complete, which no design may reach.
    pub fn check_with(
        (gold, imp): (&Model, &Model),
        spec: &MiterSpec,
        rules: &Rules,
        seed: u64,
        (faults, record, facts): (&[Fault], Option<&Record>, &Facts),
    ) -> Result<Found, Vec<Diagnostic>> {
        let none = BTreeSet::new();
        let mut step = one_step(gold, imp, spec, rules, &none)?;
        let mut spec = spec.clone();
        if let Some(pairs) = super::made::pairs(&step, record, seed) {
            spec.clock_pairs = Some(pairs);
            step = one_step(gold, imp, &spec, rules, &none)?;
        }
        let spec = &spec;
        let cover = sc_equiv_model::miter::cover(gold, imp, spec, rules)?;
        let cover = super::cover::gold_only(cover).map_err(|d| vec![d])?;
        let few = faults.iter().find_map(|f| match f {
            Fault::Conflicts(n) => Some(*n),
            _ => None,
        });
        let conflicts = few.unwrap_or(1000);
        let cfg = Config {
            rounds: 1,
            reset_steps: spec.reset_steps,
            seed,
            conflicts,
            record,
            facts,
            search: super::cover::Search {
                depth: 8,
                budget: SearchBudget {
                    conflicts: Some(1000),
                    work: 10_000,
                    backstop: std::time::Duration::from_secs(3600),
                },
            },
            faults,
        };
        let mut again = |stuck: &BTreeSet<RegBitRef>| {
            one_step(gold, imp, spec, rules, stuck).map_err(|mut d| d.remove(0))
        };
        let live = Live::none();
        let job = Job::new(None);
        let out = check(&step, cover, &cfg, &job, &live, &mut again).map_err(|s| vec![s.why])?;
        assert!(out.refused.is_none(), "{:?}", out.refused);
        assert!(out.unconfirmed.is_empty(), "{:?}", out.unconfirmed);
        let bad = &out.shows.unconfirmed;
        assert!(bad.is_empty(), "{bad:?}");
        let count = |name: &str| {
            let found = out.counts.iter().find(|c| c.0 == name);
            found.map_or(0, |c| c.1)
        };
        let table = out.table();
        let runs = out.hunt.trails.iter().map(|t| {
            let names = t.inputs.iter().map(|n| n.0.clone());
            let row = |row: &Vec<bool>| names.clone().zip(row.iter().copied()).collect();
            t.steps.iter().map(row).collect()
        });
        Ok(Found {
            files: files(&step, spec.reset_steps, &out.certificate),
            runs: runs.collect(),
            shows: { out.hunt.trails.iter() }
                .map(|t| (t.shows.clone(), t.sure))
                .collect(),
            trails: out.hunt.trails.clone(),
            look: out.look.clone(),
            defined: out
                .defined
                .iter()
                .map(|d| *d == Defined::Somewhere)
                .collect(),
            never_defined: out.defined.iter().map(|d| *d == Defined::Never).collect(),
            searched: count("defined-by-search"),
            without_partner: count("netlist-without-partner"),
            base: (count("base-asked"), count("base-folded")),
            table,
            left_out: out.left_out,
            clock_pairs: spec.clock_pairs.clone(),
            may_differ: out.on_miter,
            held: out.held,
            flops_held: super::certify::latches(&step, &out.flops_held),
            facts_held: out.facts_held,
            again: count("points-again-for-facts"),
            facts_dropped: count("facts-dropped"),
            proved: out.proved,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failure bounds the search for the other claims only in a question for all values.
    #[test]
    fn a_failure_for_chosen_values_ends_no_search() {
        const NONE: u64 = u64::MAX;
        let effort = Effort {
            conflicts: 1000,
            again: 1,
            most: usize::MAX,
            seed: 1,
            carries: Carries::None,
            refuted: points::REFUTED,
            copied: false,
        };
        let of = |choices| -> Vec<(bool, u64, u64)> {
            let passes = passes_of(&effort, choices).into_iter();
            passes.map(|(c, e)| (c, e.again, e.refuted)).collect()
        };
        assert_eq!(of(None), [(false, 4, 8192)]);
        assert_eq!(of(Some(false)), [(false, 1, 8192), (true, 4, NONE)]);
        let named = [(true, 1, NONE), (false, 1, 8192), (true, 4, NONE)];
        assert_eq!(of(Some(true)), named);
        // Only a value that is a signal of the implementation brings its logic to gold.
        let copied = |choices| -> Vec<bool> {
            let passes = passes_of(&effort, choices).into_iter();
            passes.map(|(_, e)| e.copied).collect()
        };
        assert_eq!(copied(None), [false]);
        assert_eq!(copied(Some(false)), [false, false]);
        assert_eq!(copied(Some(true)), [true, false, true]);
    }
}
