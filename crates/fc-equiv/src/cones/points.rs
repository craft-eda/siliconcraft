//! The points of the check: one claim for one step for each compared bit and for each gold
//! register bit that a cone reads.
//!
//! With `s = M(n)` (the gold state that the register map `M` gives for the state `n` of the
//! netlist) and the inputs `i`, the claim of a point is `undefined(s, i) | (gold(s, i) == t(n, i))`.
//! For a compared bit `t` is the bit of the netlist, for a gold register bit it is `M` of the next
//! state of the netlist. A gold register bit without an entry is a free variable of its own, so
//! a point that holds holds for each of its values.
//!
//! An undefined bit of gold is a free variable too, so a point holds for every value of it: a value
//! that has no meaning reaches nothing that is defined. A point that stays open is asked again with
//! a chosen value for these bits (`fill`).
//!
//! The checker makes the set of points again and takes nothing from here.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_kernel::{Job, map_range};
use craft_model::step::Step;
use craft_model_aig::Lit;
use craft_model_aig::aig::Node;
use craft_prove::{
    Budget, Carries, Cone, Conflicts, Goal, MEMBER_TRIES, Proof, ProveError, ProveOpts, SharedOpts,
    Task, Verdict, add_low_sums, prove_shared_so_far,
};
use fc_cert::cones::file::Section;

use super::certify;
use super::facts::Fact;
use super::fill::Choices;
use super::graph::{Edge, Graph, literal};
use super::map::RegisterMap;
use super::view::{Logic, get, next_of, reached, run};

/// What a point is about.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum What {
    /// A compared bit, by position in [`Step::compares`].
    Compare(usize),
    /// A gold register bit, by position in [`Step::gold`].
    Register(usize),
    /// A flop of the netlist with an entry, by variable.
    Flop(u32),
    /// A fact about flops of the netlist, by position in the map.
    Fact(usize),
}

/// One claim, in literals of the graph of the step.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Point {
    pub(super) what: What,
    pub(super) gold: Lit,
    pub(super) undefined: Lit,
    /// The value on the netlist side.
    pub(super) imp: Lit,
    /// Whether the claim is about a step without the edge of the one clock. A run with one clock that a step can
    /// be without has two claims for each register bit, flop and fact: with the edge, the logic of a
    /// run in which every step has it, and without.
    pub(super) at_rest: bool,
}

impl Point {
    /// The three values. For a fact they say nothing: see [`Point::roots`].
    pub(super) fn lits(&self) -> [Lit; 3] {
        [self.gold, self.undefined, self.imp]
    }

    /// What the claim reads: the three values, or the next values of the flops of a fact.
    pub(super) fn roots<'a>(&self, map: &'a RegisterMap) -> impl Iterator<Item = Lit> + use<'a> {
        let (lits, next) = match self.what {
            What::Fact(k) if self.at_rest => (None, map.facts()[k].rest.as_slice()),
            What::Fact(k) => (None, map.facts()[k].next.as_slice()),
            What::Compare(_) | What::Register(_) | What::Flop(_) => (Some(self.lits()), &[][..]),
        };
        lits.into_iter().flatten().chain(next.iter().copied())
    }

    /// The point of a fact of the map: a step gives its flops one of its values.
    pub(super) fn fact(k: usize) -> Point {
        Point {
            what: What::Fact(k),
            gold: Lit::TRUE,
            undefined: Lit::FALSE,
            imp: Lit::FALSE,
            at_rest: false,
        }
    }

    /// The point of a compared bit.
    pub(super) fn compare(step: &Step, k: usize) -> Point {
        let c = &step.compares[k];
        Point {
            what: What::Compare(k),
            gold: c.gold,
            undefined: c.undefined,
            imp: c.imp,
            at_rest: false,
        }
    }

    /// The point of a gold register bit with an entry.
    pub(super) fn register(step: &Step, map: &RegisterMap, k: usize) -> Option<Point> {
        let next = Point::next(step, map.entry(k)?.to)?;
        let g = &step.gold[k];
        Some(Point {
            what: What::Register(k),
            gold: g.next,
            undefined: g.undefined,
            imp: next,
            at_rest: false,
        })
    }

    /// The point of the flop of variable `v`, when it has an entry: a step keeps the relation. Both
    /// sides are logic of the netlist, which has no undefined bit.
    pub(super) fn flop(step: &Step, map: &RegisterMap, v: u32) -> Option<Point> {
        Some(Point {
            what: What::Flop(v),
            gold: step.next_of(v)?,
            undefined: Lit::FALSE,
            imp: Point::next(step, map.flop(v)?.to)?,
            at_rest: false,
        })
    }

    /// The same claim for a step without the edge of the one clock. `None` for a compared bit, which does
    /// not read the edge.
    pub(super) fn resting(&self, step: &Step, map: &RegisterMap) -> Option<Point> {
        let next = |to: Lit| {
            if to.is_const() {
                return Some(to);
            }
            let n = step.rest_of(to.var())?;
            Some(if to.is_negated() { !n } else { n })
        };
        let (gold, undefined, imp) = match self.what {
            What::Compare(_) => return None,
            What::Register(k) => {
                let (gold, undefined) = step.gold[k].rest;
                (gold, undefined, next(map.entry(k)?.to)?)
            }
            What::Flop(v) => (step.rest_of(v)?, Lit::FALSE, next(map.flop(v)?.to)?),
            What::Fact(_) => (self.gold, self.undefined, self.imp),
        };
        Some(Point {
            what: self.what,
            gold,
            undefined,
            imp,
            at_rest: true,
        })
    }

    /// The claim of [`Point::resting`] for a step with the edge again.
    pub(super) fn with_edge(self, step: &Step, map: &RegisterMap) -> Point {
        let of = match self.what {
            _ if !self.at_rest => None,
            What::Compare(_) => None,
            What::Register(k) => Point::register(step, map, k),
            What::Flop(v) => Point::flop(step, map, v),
            What::Fact(k) => Some(Point::fact(k)),
        };
        of.unwrap_or(self)
    }

    /// The point of a gold register bit with an entry for a step that has the edge or not.
    pub(super) fn any(step: &Step, map: &RegisterMap, k: usize) -> Option<Point> {
        let to = map.entry(k)?.to;
        let g = &step.gold[k];
        let imp = if to.is_const() {
            to
        } else {
            let n = next_of(&step.aig, to.var())?;
            if to.is_negated() { !n } else { n }
        };
        Some(Point {
            what: What::Register(k),
            gold: next_of(&step.aig, g.latch.var())?,
            undefined: g.any_undefined,
            imp,
            at_rest: false,
        })
    }

    /// The next value of an entry.
    fn next(step: &Step, to: Lit) -> Option<Lit> {
        if to.is_const() {
            return Some(to);
        }
        let n = step.next_of(to.var())?;
        Some(if to.is_negated() { !n } else { n })
    }
}

/// The points, and the gold register bits without an entry that some cone reads.
#[derive(Clone, Debug, Default)]
pub(super) struct Points {
    pub(super) list: Vec<Point>,
    pub(super) free: Vec<usize>,
}

/// The points of the compared bits, then those of the gold register bits that a cone reads,
/// directly or through the point of another register bit, then those of the flops with an entry and of
/// the facts that a cone reads. In the order of the step.
pub(super) fn collect(step: &Step, map: &RegisterMap) -> Points {
    let compares: Vec<Point> = (0..step.compares.len())
        .map(|k| Point::compare(step, k))
        .collect();
    closure(step, map, compares)
}

/// The gold register bits without an entry that a cone reads, through the logic of such bits too:
/// the bits for which an entry would help.
pub(super) fn without_entry(step: &Step, map: &RegisterMap) -> Vec<usize> {
    let mut found = Vec::new();
    let mut seen = vec![false; step.aig.num_vars() as usize + 1];
    let mut stack: Vec<u32> = (0..step.compares.len())
        .flat_map(|k| Point::compare(step, k).lits())
        .map(Lit::var)
        .collect();
    while let Some(v) = stack.pop() {
        if std::mem::replace(&mut seen[v as usize], true) {
            continue;
        }
        if let Some(Node::And(a, b)) = step.aig.node(v) {
            stack.extend([a.var(), b.var()]);
        } else if let Some(k) = map.bit(v) {
            let g = &step.gold[k];
            stack.extend([g.next.var(), g.undefined.var()]);
            if map.entry(k).is_none() {
                found.push(k);
            }
        }
    }
    found.sort_unstable();
    found
}

/// `list` and the points of every register bit that a cone reads.
fn closure(step: &Step, map: &RegisterMap, mut list: Vec<Point>) -> Points {
    let mut seen = vec![false; step.aig.num_vars() as usize + 1];
    let mut read = vec![false; step.gold.len()];
    let mut flops = Vec::new();
    let mut facts = vec![false; map.facts().len()];
    let mut stack: Vec<u32> = list.iter().flat_map(Point::lits).map(Lit::var).collect();
    while let Some(v) = stack.pop() {
        if std::mem::replace(&mut seen[v as usize], true) {
            continue;
        }
        if let Some(Node::And(a, b)) = step.aig.node(v) {
            stack.extend([a.var(), b.var()]);
            continue;
        }
        if let Some(k) = map.fact_of(v)
            && !std::mem::replace(&mut facts[k], true)
        {
            stack.extend(Point::fact(k).roots(map).map(Lit::var));
        }
        if let Some(k) = map.bit(v) {
            read[k] = true;
            let p = Point::register(step, map, k);
            stack.extend(p.iter().flat_map(Point::lits).map(Lit::var));
        } else if let Some(p) = Point::flop(step, map, v) {
            stack.extend(p.lits().map(Lit::var));
            flops.push((v, p));
        }
    }
    let mut free = Vec::new();
    for k in (0..read.len()).filter(|k| read[*k]) {
        match Point::register(step, map, k) {
            Some(p) => list.push(p),
            None => free.push(k),
        }
    }
    flops.sort_unstable_by_key(|f| f.0);
    list.extend(flops.into_iter().map(|f| f.1));
    list.extend((0..facts.len()).filter(|k| facts[*k]).map(Point::fact));
    Points { list, free }
}

/// The failures of one run whose values are kept.
const KEPT: usize = 1024;

/// The values of a failure: the variables that the question has, shared by all of its failures, and the
/// answer of the engine with a bit for each ([`Verdict::Refuted`]).
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) struct Values {
    vars: Arc<[u32]>,
    refuted: Verdict,
}

impl Values {
    pub(super) fn iter(&self) -> impl Iterator<Item = (u32, bool)> + '_ {
        let bits = match &self.refuted {
            Verdict::Refuted(bits) => Some(bits.iter()),
            Verdict::Proved { .. } | Verdict::Open(_) => None,
        };
        self.vars.iter().copied().zip(bits.into_iter().flatten())
    }
}

/// How a point ended.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(super) enum Answer {
    /// The claim holds for every state of the netlist and every input.
    Holds,
    /// It does with the chosen values of the undefined bits that it reads. Nothing proved it for
    /// all values.
    Chosen,
    /// It fails for these values of the variables of the step that it reads. The state of the
    /// netlist may be out of reach. The values are kept for the first [`KEPT`] failures of a run:
    /// each holds a bit for every register bit and input of the question.
    Fails(Option<Values>),
    /// The budget was used.
    Open,
}

impl Answer {
    pub(super) fn is_proved(&self) -> bool {
        matches!(self, Answer::Holds | Answer::Chosen)
    }
}

/// The effort of a run of the proof engine.
#[derive(Clone, Copy, Debug)]
pub(super) struct Effort {
    /// The conflicts of a first call.
    pub(super) conflicts: u64,
    /// The first calls for each claim that the repeated calls may cost.
    pub(super) again: u64,
    /// The claims that the allowance of the repeated calls grows with, at most.
    pub(super) most: usize,
    pub(super) seed: u64,
    /// The carries inside a word that are asked ([`SharedOpts::carries`]).
    pub(super) carries: Carries,
    /// The conflicts for what is hard once a claim fails, in those of a first call ([`REFUTED`]);
    /// `u64::MAX` for no bound.
    pub(super) refuted: u64,
    /// Whether gold holds a copy of logic of the implementation ([`SharedOpts::copied`]).
    pub(super) copied: bool,
}

/// The bits below a bit of a register or a port that are looked at as its word.
const WORD: usize = 256;

/// The claims that a question has at least for the allowance of its repeated calls. A question of a
/// few claims can be as hard as one of many.
pub(super) const FEW: usize = 4096;

/// The gates of a claim that is asked before any search ([`SharedOpts::small`]): the claim about a bit of a
/// memory with 16,384 words has some 200.
const SMALL: u32 = 256;

impl Effort {
    /// The conflicts that all repeated calls of a question of `claims` claims may use together: those
    /// of `again` first calls for each claim. So the work is bounded by the size of the question, and a few hard
    /// claims of a large design get what the many easy ones leave.
    fn escalation(&self, claims: usize) -> u64 {
        let each = self.conflicts.saturating_mul(self.again);
        each.saturating_mul(claims.min(self.most).max(FEW) as u64)
    }
}

/// What the engine did, for the counts of the run.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(super) struct Work {
    pub(super) leaves: u64,
    pub(super) gates: u64,
    pub(super) merged: u64,
    pub(super) hashed: u64,
    pub(super) units: u64,
    /// The claims asked.
    pub(super) claims: u64,
    pub(super) conflicts: Conflicts,
    /// The open pairs without an open pair below them ([`craft_prove::Stats::spots`]).
    pub(super) spots: [u64; 2],
    /// The words asked alone ([`craft_prove::Stats::words_alone`]).
    pub(super) words: u64,
    /// The claims that are copies of others ([`craft_prove::Stats::copies`]).
    pub(super) copies: u64,
}

impl Work {
    pub(super) fn plus(self, o: Work) -> Work {
        Work {
            leaves: self.leaves + o.leaves,
            gates: self.gates + o.gates,
            merged: self.merged + o.merged,
            hashed: self.hashed + o.hashed,
            units: self.units + o.units,
            claims: self.claims + o.claims,
            conflicts: self.conflicts.plus(o.conflicts),
            spots: [0, 1].map(|k| self.spots[k] + o.spots[k]),
            words: self.words + o.words,
            copies: self.copies + o.copies,
        }
    }
}

fn job_error(e: ProveError) -> Diagnostic {
    match e {
        ProveError::Job(d) => *d,
        ProveError::TooLarge => Diagnostic::new(
            crate::codes::EQV0004,
            "the points have more values than the proof engine can index",
        ),
    }
}

/// The conflicts for what is hard once a claim fails for all values, in those of a first call. The netlist
/// is not proved then, and a hard claim beside it can be a wrong one that no call decides.
pub(super) const REFUTED: u64 = 1 << 13;

/// Why a question ended without a result, with the answers that it had by then.
///
/// The answers are for the report of a run that a limit stops, and prove nothing: their proof is lost,
/// and they depend on when the limit came.
pub(super) struct Cut<T> {
    why: Diagnostic,
    so_far: Vec<T>,
}

impl<T> From<Diagnostic> for Cut<T> {
    fn from(why: Diagnostic) -> Cut<T> {
        let so_far = Vec::new();
        Cut { why, so_far }
    }
}

impl<T> From<Cut<T>> for Diagnostic {
    fn from(c: Cut<T>) -> Diagnostic {
        c.why
    }
}

impl<T> Cut<T> {
    /// The reason, after `take` has seen the answers so far.
    pub(super) fn after(self, take: impl FnOnce(Vec<T>)) -> Diagnostic {
        take(self.so_far);
        self.why
    }
}

/// Asks the engine, with one answer for each goal and the proof. `words` are those of [`Task::words`].
pub(super) fn ask(
    cone: &Cone,
    (goals, words): (&[Goal], &[u32]),
    effort: &Effort,
    job: &Job,
) -> Result<(Vec<Verdict>, Proof, Work), Cut<Verdict>> {
    let opts = ProveOpts {
        sim_words: 16,
        budget: Budget::conflicts(effort.conflicts),
        escalation: effort.escalation(goals.len()),
        members: MEMBER_TRIES,
        local: true,
        seed: effort.seed,
    };
    let task = Task {
        cone,
        goals,
        hints: &[],
        opts: &opts,
        stop_at_open: false,
        words,
    };
    let shared = SharedOpts {
        carries: effort.carries,
        refuted: effort.refuted.saturating_mul(effort.conflicts),
        copied: effort.copied,
        small: SMALL,
        ..SharedOpts::default()
    };
    let before = job.progress().done;
    let out = prove_shared_so_far(&task, &shared, job).map_err(|s| Cut {
        why: job_error(s.why),
        so_far: s.verdicts,
    })?;
    let work = Work {
        leaves: u64::from(cone.leaves()),
        gates: cone.len() as u64,
        merged: u64::from(out.stats.merged),
        hashed: u64::from(out.stats.hashed),
        units: job.progress().done.saturating_sub(before),
        claims: goals.len() as u64,
        conflicts: out.stats.conflicts,
        spots: out.stats.spots.map(u64::from),
        words: u64::from(out.stats.words_alone),
        copies: u64::from(out.stats.copies),
    };
    Ok((out.verdicts, out.proof, work))
}

/// One side of the points with its own hashing. Both sides number the leaves alike.
struct Side {
    graph: Graph,
    vals: Vec<Edge>,
}

impl Side {
    fn lit(&self, l: Lit) -> Edge {
        get(&self.graph, &self.vals, l)
    }

    /// The literals of the points on this side: `undefined | value`, and for a fact 1 on the first side
    /// and whether the next values are one of its values on the second.
    fn outs(&mut self, map: &RegisterMap, points: &[Point], second: bool) -> Vec<Edge> {
        let mut out = Vec::with_capacity(points.len());
        for p in points {
            out.push(match p.what {
                What::Fact(_) if !second => Edge::TRUE,
                What::Fact(k) => {
                    let next: Vec<Edge> = p.roots(map).map(|l| self.lit(l)).collect();
                    map.facts()[k].fact.holds(&mut self.graph, &next)
                }
                What::Compare(_) | What::Register(_) | What::Flop(_) => {
                    let (v, u) = (if second { p.imp } else { p.gold }, p.undefined);
                    let (v, u) = (self.lit(v), self.lit(u));
                    self.graph.or(v, u)
                }
            });
        }
        out
    }
}

/// The question of a list of points: the first side is `undefined | gold`, the second
/// `undefined | netlist`, over the state of the netlist, the inputs and the free register bits.
struct Question {
    cone: Cone,
    goals: Vec<Goal>,
    /// The literals of the first side of the low bits that the question was made with.
    low: Vec<craft_prove::Lit>,
    /// The variable of the step behind each leaf.
    leaves: Arc<[u32]>,
    /// Per goal its word ([`Task::words`]), empty when they are all of one.
    words: Vec<u32>,
}

/// The variables behind the leaves of a question whose two sides read the variables `live`, and by
/// variable the position there. A variable with a value (`chosen`) is none.
fn leaves_of(
    step: &Step,
    map: &RegisterMap,
    live: &[Vec<bool>; 2],
    chosen: &dyn Fn(u32) -> bool,
    facts: bool,
) -> (Vec<u32>, Vec<u32>) {
    // The variable that stands for a variable that is no gate.
    let stands = |v: u32| map.stands_for(v).unwrap_or(Lit::new(v, false));
    let mut number = vec![u32::MAX; live[0].len()];
    let mut leaves = Vec::new();
    for v in 1..u32::try_from(live[0].len()).unwrap_or(u32::MAX) {
        let gate = matches!(step.aig.node(v), Some(Node::And(..)));
        if gate || chosen(v) || !(live[0][v as usize] || live[1][v as usize]) {
            continue;
        }
        let l = stands(v);
        if l.is_const() {
            continue;
        }
        // The legal value of a flop reads all flops of its fact.
        let fact = map.fact_at(l.var()).filter(|_| facts);
        let group = fact.map_or(&[][..], |(k, _)| map.facts()[k].fact.flops.as_slice());
        for v in std::iter::once(&l.var()).chain(group) {
            if number[*v as usize] == u32::MAX {
                number[*v as usize] = u32::try_from(leaves.len()).unwrap_or(u32::MAX);
                leaves.push(*v);
            }
        }
    }
    (leaves, number)
}

/// The question of `points`. An undefined bit of gold with a value in `choices` is that value. With
/// `facts` a flop of a fact is read as its legal value ([`super::facts::Fact::legal`]), so the question
/// is about the states in which the facts of the map hold. Of the points `low` only gold is in the
/// question, and no goal.
fn question(
    step: &Step,
    map: &RegisterMap,
    (points, low): (&[Point], &[Point]),
    choices: Option<&Choices>,
    facts: bool,
) -> Result<Question, Diagnostic> {
    let roots = |second: bool| {
        points.iter().flat_map(move |p| {
            let own = [if second { p.imp } else { p.gold }, p.undefined];
            // The logic of a fact is that of the netlist.
            let next = matches!(p.what, What::Fact(_)).then(|| p.roots(map));
            own.into_iter()
                .chain(next.into_iter().flatten().filter(move |_| second))
        })
    };
    let first = roots(false).chain(low.iter().flat_map(|p| [p.gold, p.undefined]));
    let mut live = [reached(step, first), reached(step, roots(true))];
    // Both sides have the chosen values, one for "undefined".
    let chosen = |v: u32| choices.is_some_and(|c| c.has(v));
    for live in &mut live {
        for v in choices.iter().flat_map(|c| c.leaves()) {
            live[*v as usize] = true;
        }
    }
    let stands = |v: u32| map.stands_for(v).unwrap_or(Lit::new(v, false));
    let (leaves, number) = leaves_of(step, map, &live, &chosen, facts);
    let side = |live: &[bool]| {
        let mut graph = Graph::new();
        let nodes: Vec<Edge> = leaves.iter().map(|_| graph.leaf()).collect();
        let node = |v: u32| nodes[number[v as usize] as usize];
        let mut legal: BTreeMap<usize, Vec<Edge>> = BTreeMap::new();
        let mut leaf = |g: &mut Graph, v: u32| {
            let l = stands(v);
            if l.is_const() {
                return Edge::FALSE.flip(l == Lit::TRUE);
            }
            let own = match map.fact_at(l.var()).filter(|_| facts) {
                Some((k, at)) => legal.entry(k).or_insert_with(|| {
                    let f = &map.facts()[k].fact;
                    let bits: Vec<Edge> = f.flops.iter().map(|v| node(*v)).collect();
                    f.legal(g, &bits)
                })[at],
                None => node(l.var()),
            };
            own.flip(l.is_negated())
        };
        // The values read the flops themselves, and no flop with an entry.
        let values = choices.map(|c| (c, c.values(&mut graph, &mut |_, v| node(v))));
        let vals = run(step, live, &mut graph, &mut |g, v| {
            let value = values.as_ref().and_then(|(c, x)| c.get(g, x, v));
            value.unwrap_or_else(|| leaf(g, v))
        });
        Side { graph, vals }
    };
    // The two sides are apart: one task each.
    let sides = craft_kernel::try_map(&live, |_, l| Ok(side(l)))?;
    let [mut first, mut second] = <[Side; 2]>::try_from(sides).unwrap_or_else(|_| unreachable!());
    let (a, b) = (
        first.outs(map, points, false),
        second.outs(map, points, true),
    );
    let low = first.outs(map, low, false);
    let too_large = |_| job_error(ProveError::TooLarge);
    let live = [
        first.graph.reached(a.iter().chain(&low).copied()),
        second.graph.reached(b.iter().copied()),
    ];
    let n = u32::try_from(leaves.len()).unwrap_or(u32::MAX);
    let mut cone = Cone::new(n, first.graph.len() + second.graph.len());
    let mut at = [
        vec![craft_prove::Lit::FALSE; first.graph.len()],
        vec![craft_prove::Lit::FALSE; second.graph.len()],
    ];
    for k in 0..n {
        // Leaf `k` is node `k + 1` of both graphs.
        let node = k as usize + 1;
        if live[0][node] || live[1][node] {
            let l = cone.leaf(k).map_err(too_large)?;
            at[0][node] = l;
            at[1][node] = l;
        }
    }
    let [at0, at1] = &mut at;
    first
        .graph
        .copy(&live[0], &mut cone, at0)
        .map_err(too_large)?;
    cone.second_side();
    second
        .graph
        .copy(&live[1], &mut cone, at1)
        .map_err(too_large)?;
    let goals: Vec<Goal> = a
        .iter()
        .zip(&b)
        .map(|(a, b)| Goal::Equal(literal(at0, *a), literal(at1, *b)))
        .collect();
    Ok(Question {
        cone,
        goals,
        low: low.iter().map(|l| literal(at0, *l)).collect(),
        leaves: leaves.into(),
        words: Vec::new(),
    })
}

/// The places of the points of one register or one port in `points`, for each one that has bits below
/// them which are no points here. Only claims about a step with the edge are of a word.
pub(super) fn parts(step: &Step, points: &[Point]) -> Vec<Vec<usize>> {
    let mut words: BTreeMap<(bool, usize), Vec<usize>> = BTreeMap::new();
    for (i, w) in words_of(step, points).into_iter().enumerate() {
        if let Some(w) = w {
            words.entry(w).or_default().push(i);
        }
    }
    let has_low = |w: &Vec<usize>| {
        let own: BTreeSet<_> = w.iter().filter_map(|i| place(&points[*i])).collect();
        !low_bits(step, &own).is_empty()
    };
    words.into_values().filter(has_low).collect()
}

/// Per point the word that it is a bit of: its register or its port, by the first bit of it. The bits below
/// one are looked at up to [`WORD`]. None for a flop, a fact and a step without the edge.
fn words_of(step: &Step, points: &[Point]) -> Vec<Option<(bool, usize)>> {
    map_range(points.len(), |i| {
        let (register, k) = place(&points[i]).filter(|_| !points[i].at_rest)?;
        let first = first_bit(k, |a, b| one_word(step, register, a, b));
        Some((register, first))
    })
}

/// The lowest bit of the word of bit `k`, at most [`WORD`] below it. `is_one` says whether two bits are of
/// one word.
fn first_bit(k: usize, is_one: impl Fn(usize, usize) -> bool) -> usize {
    let below = (k.saturating_sub(WORD)..k).rev();
    below.take_while(|b| is_one(*b, k)).last().unwrap_or(k)
}

/// Whether the point is about a register, and the number of its bit. None for a flop and a fact.
fn place(p: &Point) -> Option<(bool, usize)> {
    match p.what {
        What::Register(k) => Some((true, k)),
        What::Compare(k) => Some((false, k)),
        What::Flop(_) | What::Fact(_) => None,
    }
}

/// Whether two register bits are of one register, or two compared bits of one port.
fn one_word(step: &Step, register: bool, a: usize, b: usize) -> bool {
    if register {
        step.gold[a].bit.reg == step.gold[b].bit.reg
    } else {
        let (a, b) = (&step.compares[a], &step.compares[b]);
        a.kind == b.kind && a.port == b.port
    }
}

/// The bits below those of `own` in their registers and ports that are not in it.
fn low_bits(step: &Step, own: &BTreeSet<(bool, usize)>) -> BTreeSet<(bool, usize)> {
    let below = own.iter().flat_map(|&(register, k)| {
        let all = (k.saturating_sub(WORD)..k).rev();
        let all = all.take_while(move |m| one_word(step, register, *m, k));
        all.map(move |m| (register, m))
    });
    below.filter(|b| !own.contains(b)).collect()
}

/// The answer of one goal. `kept` counts the failures so far.
fn answer(v: Verdict, leaves: &Arc<[u32]>, kept: &mut usize) -> Answer {
    match v {
        Verdict::Proved { .. } => Answer::Holds,
        refuted @ Verdict::Refuted(_) => {
            *kept += 1;
            let vars = leaves.clone();
            Answer::Fails((*kept <= KEPT).then_some(Values { vars, refuted }))
        }
        Verdict::Open(_) => Answer::Open,
    }
}

/// What [`prove`] found.
pub(super) struct Proved {
    /// One answer for each point.
    pub(super) answers: Vec<Answer>,
    /// For each point whether folding decides the claim: its two sides are one literal.
    pub(super) folded: Vec<bool>,
    /// The proof for the checker.
    pub(super) section: Section,
    pub(super) work: Work,
}

/// Asks all `points` in one run of the engine, with the values of `choices` for the undefined bits, and with
/// `facts` for the states in which the facts of the map hold. The values of a failure are of such a
/// state then.
///
/// # Errors
/// A diagnostic of the job, or of a question that is too large.
pub(super) fn prove(
    step: &Step,
    map: &RegisterMap,
    points: &[Point],
    (choices, facts): (Option<&Choices>, bool),
    effort: &Effort,
    job: &Job,
) -> Result<Proved, Cut<Answer>> {
    let mut q = question(step, map, (points, &[]), choices, facts)?;
    let word = |w: Option<(bool, usize)>| {
        let (register, first) = w?;
        u32::try_from(2 * first + usize::from(register)).ok()
    };
    let words = words_of(step, points).into_iter();
    q.words = words.map(|w| word(w).unwrap_or(Task::NO_WORD)).collect();
    solve(
        step,
        map,
        (points, q),
        (choices.is_some(), facts),
        effort,
        job,
    )
}

/// Asks the points of one word ([`parts`]) with the low sums that the netlist does not have, written as gates
/// of the question. None when no sum is missing.
pub(super) fn prove_part(
    step: &Step,
    map: &RegisterMap,
    points: &[Point],
    facts: bool,
    effort: &Effort,
    job: &Job,
) -> Result<Option<Proved>, Cut<Answer>> {
    let low = low_bits(step, &points.iter().filter_map(place).collect());
    let low = low.into_iter().filter_map(|(register, k)| {
        if register {
            Point::register(step, map, k)
        } else {
            Some(Point::compare(step, k))
        }
    });
    let low: Vec<Point> = low.collect();
    let mut q = question(step, map, (points, &low), None, facts)?;
    let new = add_low_sums(&mut q.cone, &q.goals, &q.low, effort.seed, job).map_err(job_error)?;
    if new.is_empty() {
        return Ok(None);
    }
    q.goals.extend(new);
    solve(step, map, (points, q), (false, facts), effort, job).map(Some)
}

/// Asks the question `q` of `points`, which has more goals after theirs or none.
fn solve(
    step: &Step,
    map: &RegisterMap,
    (points, q): (&[Point], Question),
    (chosen, facts): (bool, bool),
    effort: &Effort,
    job: &Job,
) -> Result<Proved, Cut<Answer>> {
    let mut kept = 0;
    let mut answers = |verdicts: Vec<Verdict>| -> Vec<Answer> {
        // The goals about new gates are after those of the points.
        let verdicts = verdicts.into_iter().take(points.len());
        verdicts.map(|v| answer(v, &q.leaves, &mut kept)).collect()
    };
    let (verdicts, proof, work) = match ask(&q.cone, (&q.goals, &q.words), effort, job) {
        Ok(x) => x,
        Err(Cut { why, so_far }) => {
            // The values of a failure are not those of the facts yet, and nobody reads them.
            let so_far = answers(so_far).into_iter().map(|a| match a {
                Answer::Fails(_) => Answer::Fails(None),
                a => a,
            });
            let so_far = so_far.collect();
            return Err(Cut { why, so_far });
        }
    };
    let mut answers = answers(verdicts);
    // The question reads the legal values of the facts.
    let places = if facts {
        legal_places(map, &q.leaves)
    } else {
        Vec::new()
    };
    for a in &mut answers {
        let Answer::Fails(Some(values)) = a else {
            continue;
        };
        let mut all: Vec<bool> = Vec::new();
        for (f, of) in &places {
            if all.is_empty() {
                all.extend(values.iter().map(|v| v.1));
            }
            let bits: Vec<bool> = of.iter().map(|k| all[*k]).collect();
            for (k, x) in of.iter().zip(f.legal(&mut Bits, &bits)) {
                all[*k] = x;
            }
        }
        if !all.is_empty() {
            values.refuted = Verdict::Refuted(all.into_iter().collect());
        }
    }
    let name = |i: u32| certify::name(step, q.leaves[i as usize], 0);
    let one = |g: &Goal| matches!(g, Goal::Equal(a, b) if a == b);
    Ok(Proved {
        answers,
        folded: q.goals.iter().take(points.len()).map(one).collect(),
        section: certify::section(&q.cone, proof, name, (None, chosen, facts))
            .map_err(|_| job_error(ProveError::TooLarge))?,
        work,
    })
}

/// The positions in `leaves` of the flops of each fact of `map` that has all of them there.
fn legal_places<'a>(map: &'a RegisterMap, leaves: &[u32]) -> Vec<(&'a Fact, Vec<usize>)> {
    let at: BTreeMap<u32, usize> = { leaves.iter().copied().zip(0..) }
        .filter(|(v, _)| map.fact_at(*v).is_some())
        .collect();
    let of = |f: &'a Fact| {
        let places: Option<Vec<usize>> = f.flops.iter().map(|v| at.get(v).copied()).collect();
        Some((f, places?))
    };
    map.facts().iter().filter_map(|h| of(&h.fact)).collect()
}

/// What the values of a failed point show on the graph of the step.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Replay {
    /// The two sides differ.
    Fails,
    /// They do not: a defect of this check.
    Holds,
    /// Gold is defined and changes with the value of an undefined bit: a defect of its encoding.
    Leaks,
}

/// Looks at the values of a failed point on the graph of the step itself, which shares no code with
/// the building of the question but the reading of the step.
pub(super) fn replay(step: &Step, map: &RegisterMap, point: &Point, values: &Values) -> Replay {
    let see = |with_undefined| self::values(step, map, point, values, with_undefined);
    let [g, u, i] = see(true);
    if u || g == i {
        Replay::Holds
    } else if see(false) == [g, u, i] {
        Replay::Fails
    } else {
        Replay::Leaks
    }
}

/// The value of gold, whether it is undefined, and the value of the netlist in a point, for values
/// of the variables of the step. The undefined bits of gold are 0 unless `with_undefined`.
pub(super) fn values(
    step: &Step,
    map: &RegisterMap,
    point: &Point,
    values: &Values,
    with_undefined: bool,
) -> [bool; 3] {
    let roots: Vec<Lit> = point.roots(map).collect();
    let is = evaluate(step, map, &roots, values, with_undefined);
    match (point.what, &is[..]) {
        (What::Fact(k), next) => [true, false, map.facts()[k].fact.has(next)],
        (_, &[gold, undefined, imp]) => [gold, undefined, imp],
        _ => [false; 3],
    }
}

/// One pattern.
struct Bits;

impl Logic for Bits {
    type V = bool;
    fn constant(&mut self, one: bool) -> bool {
        one
    }
    fn not(&self, v: &bool) -> bool {
        !v
    }
    fn and(&mut self, a: &bool, b: &bool) -> bool {
        *a && *b
    }
}

/// The values of `roots` for values of the variables of the step. See [`values`].
pub(super) fn evaluate(
    step: &Step,
    map: &RegisterMap,
    roots: &[Lit],
    values: &Values,
    with_undefined: bool,
) -> Vec<bool> {
    let of: BTreeMap<u32, bool> = values.iter().collect();
    let live = reached(step, roots.iter().copied());
    let hidden: BTreeSet<u32> = step.undefined.iter().map(|l| l.var()).collect();
    let vals = run(step, &live, &mut Bits, &mut |_, v| {
        let l = map.stands_for(v).unwrap_or(Lit::new(v, false));
        let x = !l.is_const() && of.get(&l.var()).copied().unwrap_or(false);
        x != l.is_negated() && (with_undefined || !hidden.contains(&v))
    });
    roots.iter().map(|l| get(&Bits, &vals, *l)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_prove::Cause;

    /// The bits of one register have one first bit, and only those.
    #[test]
    fn the_bits_of_a_register_are_one_word() {
        let of = [0, 0, 0, 1, 2, 2];
        let first = |k| first_bit(k, |a, b| of[a] == of[b]);
        assert_eq!([0, 1, 2, 3, 4, 5].map(first), [0, 0, 0, 3, 4, 4]);
        // No walk over a whole memory for each of its bits.
        let looked = std::cell::Cell::new(0);
        let is_one = |_, _| {
            looked.set(looked.get() + 1);
            true
        };
        assert_eq!(first_bit(100_000, is_one), 100_000 - WORD);
        assert_eq!(looked.get(), WORD);
    }

    /// The allowance of the repeated calls grows with the claims, and has a least value.
    #[test]
    fn the_allowance_grows_with_the_claims() {
        let effort = Effort {
            conflicts: 1000,
            again: 1,
            most: usize::MAX,
            seed: 1,
            carries: Carries::None,
            refuted: REFUTED,
            copied: false,
        };
        let of = [1, FEW, 2 * FEW, 64_000].map(|n| effort.escalation(n));
        assert_eq!(of, [4_096_000, 4_096_000, 8_192_000, 64_000_000]);
        let more = Effort { again: 4, ..effort };
        assert_eq!(more.escalation(FEW), 16_384_000);
        let first = Effort {
            most: FEW,
            ..effort
        };
        assert_eq!([1, 64_000].map(|n| first.escalation(n)), [4_096_000; 2]);
    }

    /// A claim that needs a long search beside one that fails: the bound leaves it open, and without a
    /// bound it is proved.
    #[test]
    fn a_failure_ends_the_long_search_only_with_a_bound() {
        const WIDTH: u32 = 8;
        let mut c = Cone::new(6 * WIDTH, 0);
        let x: Vec<craft_prove::Lit> = (0..6 * WIDTH).map(|k| c.leaf(k).unwrap()).collect();
        // Whether at least half of `x` are 1, by a table of the inputs so far and the ones among them.
        let half = |c: &mut Cone, x: &[craft_prove::Lit]| {
            let mut least = vec![craft_prove::Lit::FALSE; x.len() / 2 + 1];
            least[0] = craft_prove::Lit::TRUE;
            for &l in x {
                for k in (1..least.len()).rev() {
                    let one = c.and(l, least[k - 1]).unwrap();
                    least[k] = !c.and(!one, !least[k]).unwrap();
                }
            }
            least[x.len() / 2]
        };
        let up: Vec<_> = { x.chunks(WIDTH as usize) }
            .map(|x| half(&mut c, x))
            .collect();
        c.second_side();
        let down: Vec<_> = { x.chunks(WIDTH as usize) }
            .map(|x| half(&mut c, &x.iter().rev().copied().collect::<Vec<_>>()))
            .collect();
        let mut goals: Vec<Goal> = { up.iter().zip(&down) }
            .map(|(a, b)| Goal::Equal(*a, *b))
            .collect();
        goals[0] = Goal::Equal(up[0], !down[0]);
        let open = |refuted: u64| {
            let effort = Effort {
                conflicts: 1,
                again: 1000,
                most: usize::MAX,
                seed: 1,
                carries: Carries::None,
                refuted,
                copied: false,
            };
            let (verdicts, _, _) = ask(&c, (&goals, &[]), &effort, &Job::default())
                .ok()
                .unwrap();
            assert!(matches!(verdicts[0], Verdict::Refuted(_)));
            verdicts.iter().filter(|v| v.is_open()).count()
        };
        // Without a bound the five right claims are proved.
        assert_eq!([open(u64::MAX), open(0)], [0, 5]);
    }

    /// Only a proof counts as one: a goal without an answer stays open, and a failure keeps its
    /// values up to the limit.
    #[test]
    fn only_a_proof_holds() {
        let mut kept = 0;
        let vars: Arc<[u32]> = [7, 9].into();
        let mut ask = |v| answer(v, &vars, &mut kept);
        assert_eq!(ask(Verdict::Proved { steps: 3 }), Answer::Holds);
        assert_eq!(ask(Verdict::Open(Cause::Budget)), Answer::Open);
        let fails = |ask: &mut dyn FnMut(Verdict) -> Answer| {
            ask(Verdict::Refuted([true, false].into_iter().collect()))
        };
        for _ in 0..KEPT {
            assert_eq!(
                fails(&mut ask),
                Answer::Fails(Some(Values {
                    vars: vars.clone(),
                    refuted: Verdict::Refuted([true, false].into_iter().collect())
                }))
            );
        }
        assert_eq!(fails(&mut ask), Answer::Fails(None));
    }
}
