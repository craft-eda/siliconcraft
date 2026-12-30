//! Looks for a run from reset that shows a difference, from the claims that are not proved.
//!
//! A claim that fails says where the two designs differ in one step, and nothing about how a run
//! gets there; a claim that is open says nothing at all. The search goes forward from reset and uses the
//! claims as the first target (simulation and short formal searches from the states that it reached, as in
//! \[@ho00\]):
//!
//! 1. **Run.** Random runs from reset, first short and then long ones. Each word is a task of 64 runs. In
//!    most of them the inputs have the values that gold compares with ([`super::values`]), so that a
//!    processor gets instructions, and an input that is no part of a word is mostly 0 or mostly 1. A
//!    compared bit that differs ends the search.
//! 2. **Split.** From states that the runs reached, the solver looks for inputs of a few steps for
//!    which a register bit takes another value than the netlist, or a compared bit differs. All
//!    registers are constants there, so the question holds the logic of the inputs only.
//! 3. **Show.** From a state in which a register bit differs, more random runs and then the solver
//!    look for a compared bit that differs.
//!
//! The two sides run on their own registers. A gold bit that is undefined takes the value of the
//! netlist, as in the argument of the page: gold may choose it. So a difference that is found is no
//! difference of the design yet: the caller replays the run on the miter, whose registers hold an x.
//!
//! With several clocks each step has a set of edges too. The runs of a word take them all together, at
//! random, one at a time, or each clock at a rate of its own, and the solver any set. The two edges of a
//! port alternate, by a level that the state has, as in the miter: a run with other edges is none. Logic that reads a
//! clock reads this level, in a step with an edge the one before it.
//!
//! Every bound counts runs, steps, gates and conflicts. The tasks depend on the seed and the step only, and
//! the first in order wins, so the answer is the same at any thread count.
//!
//! Memory: for each thread 32 bytes for each value that [`super::program`] keeps at once, and in the solver
//! steps the logic of one question. For each word of two generations 16 bytes for each register bit, and for
//! each word of all generations 24 bytes for each of its runs and 16 for each of the [`QUIET_INPUTS`].

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Init, Lit};
use sc_equiv_model::ir::Edge as ClockEdge;
use sc_equiv_model::miter::RegBitRef;
use sc_equiv_model::seq::ClockEvent;
use sc_equiv_model::step::Step;
use sc_equiv_search::SearchBudget;
use sc_equiv_search::bmc::{BmcResult, bmc_with_job};
use sc_kernel::{Job, try_map};

use super::Run;
use super::graph::{Edge, Graph, mix};
use super::points::{Point, What};
use super::program::{Places, Program, State, Taken};
use super::values::{self, Check, Values, Way};
use super::view::{Known, Logic, WIDE, Word, Words, next_of};

/// The words of 64 runs of a generation, and the steps of one: of the first after the reset phase, and of
/// those that go on from the states of the generation before.
const RUNS: u64 = 48;
const STEPS: u32 = 192;
const LEAP: u32 = 128;

/// The generations at most, and half as many more when a register bit differs.
const GENERATIONS: u32 = 16;

/// The generations without a new value of a register bit after which they end.
const QUIET: u32 = 4;

/// One state of so many of a generation is among those that most runs of the next one go on from.
const BEST: usize = 8;

/// The states of the runs that the solver starts from, and the steps that it looks ahead.
const STARTS: usize = 64;
const AHEAD: u32 = 6;

/// The states that are asked together: a wave that finds something is the last one.
const WAVE: usize = 16;

/// The states with a register bit that differs that are followed, the words of 64 runs from all of them,
/// their steps, and the times that what differs is brought closer to a compared bit.
const SPLITS: usize = 16;
const MORE_RUNS: u64 = 64;
const MORE_STEPS: u32 = 256;
const TURNS: usize = 24;

/// The gates that the generations after the first evaluate at most before a register bit differs, and those
/// from the states with a difference: a word of values for each. A design of more than some three million
/// gates gets fewer generations.
const EVALUATED: u64 = 1 << 38;

/// An input bit that is in more sets of [`values::of_gold`] gets another one in every step. The others keep
/// theirs for a whole run, such as the value that enables a clock or a core.
const KEPT: usize = 4;

/// The sets of values that one step puts in, each in a quarter of the runs.
const PUT: u64 = 48;

/// The inputs that a run keeps at one value most of the time at most.
const QUIET_INPUTS: usize = 1 << 12;

/// The signals of a set that makes its inputs a part of a word.
const WORD: usize = 5;

/// The gates of the logic of one question at most: the next step is not added to a larger one.
const GATES: usize = 1 << 20;

/// The conflicts and the work of a call. A conflict costs more in a larger logic, so the conflicts times the
/// gates have a bound too. The time is a guard against a call that hangs and no part of a decision.
const CONFLICTS: u64 = 10_000;
const LEAST_CONFLICTS: u64 = 100;
const READ: u64 = 1 << 25;
const WORK: u64 = 20_000;
const BACKSTOP: Duration = Duration::from_hours(1);

/// The runs that show a difference that are given to the caller at most from each step of [`LATE`] on, those
/// for one bit, because the start of a register or an undefined value can excuse one, and those that one
/// word gives.
const FOUND: usize = 8;
const ALIKE: u32 = 3;
const EVENTS: usize = 16;

/// The words with a difference that are run again for one that nothing excuses, and the steps after the last
/// difference of the word.
const SURE: usize = 16;
const AFTER: u32 = 64;

/// The runs of one word that are looked at when a word goes on from others.
const FEW: usize = 8;

/// The steps after the reset phase from which on a difference counts for a run: a difference that
/// comes early can rest on the start of a register that has no reset.
const LATE: [u32; 3] = [0, 24, 96];

/// A run of the two designs from reset: values by position in [`sc_equiv_model::step::Step::imp`], [`sc_equiv_model::step::Step::gold`] and the
/// inputs of the step.
#[derive(Clone, Debug, Default)]
struct Path {
    imp: Vec<bool>,
    gold: Vec<bool>,
    levels: Vec<bool>,
    steps: Rows,
}

/// A run from reset by the names that every encoding of the designs has.
#[derive(Clone, Debug)]
pub(crate) struct Trail {
    /// The start of each register bit of the netlist and of gold.
    pub(crate) imp: Vec<(RegBitRef, bool)>,
    pub(crate) gold: Vec<(RegBitRef, bool)>,
    /// The level of each clock port with both edges at the start.
    pub(crate) levels: Vec<(String, bool)>,
    /// The inputs: the name, and how many inputs before it have the same one.
    pub(crate) inputs: Vec<(String, usize)>,
    /// Which of them are the free values of the netlist or the Word IR, in the order of
    /// [`sc_equiv_model::step::Step::free`]. Their names count all inputs in front of them, so
    /// another encoding has them under other names.
    pub(crate) free: Vec<usize>,
    /// The values of the inputs in each step.
    pub(crate) steps: Rows,
    /// The compared bits that differ in the last step, by position in
    /// [`sc_equiv_model::step::Step::compares`]. Others can differ too.
    pub(crate) shows: Vec<usize>,
    /// Whether they differ for every start that gold may choose and every value of an undefined bit.
    pub(crate) sure: bool,
}

/// What the search found.
#[derive(Clone, Debug, Default)]
pub(crate) struct Hunt {
    /// Runs whose last step shows a compared bit that differs.
    pub(crate) trails: Vec<Trail>,
    /// The first register bit that differs from the netlist after a run from reset, and that run:
    /// what is left to say when no compared bit shows it.
    pub(crate) split: Option<Split>,
    /// The runs, and the questions of the solver.
    pub(crate) runs: u64,
    pub(crate) asked: u64,
}

/// A register bit that differs after a run from reset.
#[derive(Clone, Debug)]
pub(crate) struct Split {
    /// The position of the bit in [`sc_equiv_model::step::Step::gold`].
    pub(crate) gold: usize,
    /// The steps of the run.
    pub(crate) steps: usize,
}

/// Gets each step of the runs of [`WIDE`] words: its number, what is violated in it and the state before it.
/// `false` ends the runs.
type See<'a> = &'a mut dyn FnMut(u32, &[Wide], &State<Wide>) -> bool;
type Wide = [u64; WIDE];

/// The inputs of some steps.
type Rows = Vec<Vec<bool>>;

struct Search<'a> {
    this: &'a Run<'a>,
    points: Vec<Point>,
    /// The steps from each point to a compared bit at least, 0 for a compared bit, ascending.
    far: Vec<u32>,
    /// The number of compared bits at the front of `points`.
    compares: usize,
    /// The logic of the points and of the registers under them.
    program: Program,
    /// By variable: the position plus one in the register bits of the netlist.
    imp: Vec<u32>,
    inputs: Vec<(String, usize)>,
    /// The positions of the free values of the implementation, in the order of the step.
    free: Vec<usize>,
    /// The position and the active level of each reset.
    resets: Vec<(usize, bool)>,
    edges: Edges,
    /// The sets of input values that gold compares with: those that a run keeps, and the others.
    kept: Vec<Values>,
    moving: Vec<Values>,
    /// The error codes that gold checks its inputs with.
    codes: Vec<Vec<Check>>,
    /// The inputs that are no part of a word and that a run keeps at one value most of the time.
    quiet: Vec<usize>,
    /// For each word that goes on from states of others, where each of its runs comes from.
    parents: BTreeMap<u64, Vec<Place>>,
    /// For each of these words what its runs keep, as [`Search::habits`] gives it for a word of its own. They
    /// have most of it from their parents, so a run that a quiet input lets go on stays quiet.
    habits: BTreeMap<u64, Vec<u64>>,
    /// The gates that may still be evaluated to tell which of the runs after the first generation nothing
    /// excuses.
    again: u64,
    seed: u64,
}

/// How word `w` takes several clocks: all together, at random, one edge at a time, or each clock at a rate
/// of its own. The next words have another way, and each way has words with all kinds of inputs.
fn way(w: u64) -> u64 {
    w >> 2 & 3
}

/// The inputs of the designs: by variable the position plus one, and for each its name and how many before it
/// have the same one.
fn inputs_of(step: &Step) -> (Vec<u32>, Vec<(String, usize)>) {
    let mut input = vec![0; step.aig.num_vars() as usize + 1];
    let mut inputs = Vec::new();
    let mut times: BTreeMap<&str, usize> = BTreeMap::new();
    let undefined: BTreeSet<u32> = step.undefined.iter().map(|l| l.var()).collect();
    for (name, v) in step.aig.inputs() {
        // An undefined bit of gold is an input of the graph and none of the design.
        if undefined.contains(&v) {
            continue;
        }
        let t = times.entry(name).or_default();
        inputs.push((name.to_owned(), *t));
        input[v as usize] = number(inputs.len());
        *t += 1;
    }
    (input, inputs)
}

/// The positions `input` of the inputs by variable without the edges and the levels of the clocks.
fn without_edges(step: &Step, input: &[u32]) -> Vec<u32> {
    let mut out = input.to_vec();
    let edges = step.ticks.iter().map(|t| t.input);
    let levels = step.levels.iter().chain(&step.opens).map(|l| l.1);
    for l in edges.chain(levels) {
        out[l.var() as usize] = 0;
    }
    out
}

/// The clock edges of a run with several clocks.
struct Edges {
    /// The position of the input of each edge.
    ticks: Vec<usize>,
    /// The same for the edges of the step alone.
    own: Vec<usize>,
    /// The ports with both edges: the inputs of the rising and the falling one, by position.
    both: Vec<[usize; 2]>,
    /// For each edge the first and the last one of its port, by position in `ticks`.
    port: Vec<[usize; 2]>,
    /// For each edge the name of its port.
    names: Vec<String>,
    /// The inputs that are the level of a port, by position, each with the place of the port in `both`.
    levels: Vec<(usize, usize)>,
    /// The inputs that let a latch follow its enable at the edge of its clock, by position, each with the place of the
    /// port in `both`. A reader that gets the level before the edge gets what the latch holds.
    opens: Vec<(usize, usize)>,
}

impl Edges {
    /// The edges of `step`, whose inputs are at the positions that `at` gives. A port whose level something reads
    /// has both edges, because they change the level. One that no register is on is no input of the step, and
    /// gets a place at the end of `inputs`.
    fn new(
        step: &Step,
        at: &dyn Fn(Lit) -> Option<usize>,
        inputs: &mut Vec<(String, usize)>,
    ) -> Edges {
        let mut names: Vec<String> = Vec::new();
        for port in step.ticks.iter().map(|t| &t.event.port) {
            if names.last() != Some(port) {
                names.push(port.clone());
            }
        }
        for (port, _) in &step.levels {
            if !names.contains(port) {
                names.push(port.clone());
            }
        }
        let mut out = Edges {
            ticks: Vec::new(),
            own: step.ticks.iter().filter_map(|t| at(t.input)).collect(),
            both: Vec::new(),
            port: Vec::new(),
            names: Vec::new(),
            levels: Vec::new(),
            opens: Vec::new(),
        };
        for port in names {
            let level = step.levels.iter().find(|l| l.0 == port);
            let first = out.ticks.len();
            for edge in [ClockEdge::Pos, ClockEdge::Neg] {
                let event = ClockEvent {
                    port: port.clone(),
                    edge,
                };
                let tick = step.ticks.iter().find(|t| t.event == event);
                match (tick.and_then(|t| at(t.input)), level) {
                    (Some(k), _) => out.ticks.push(k),
                    (None, Some(_)) => {
                        out.ticks.push(inputs.len());
                        inputs.push((event.to_string(), 0));
                    }
                    (None, None) => continue,
                }
                out.names.push(port.clone());
            }
            let last = out.ticks.len() - 1;
            out.port.extend((first..=last).map(|_| [first, last]));
            if last > first {
                if let Some(l) = level {
                    out.levels.extend(at(l.1).map(|k| (k, out.both.len())));
                    let own = step.opens.iter().filter(|o| o.0 == port);
                    out.opens
                        .extend(own.filter_map(|o| Some((at(o.1)?, out.both.len()))));
                }
                out.both.push([out.ticks[first], out.ticks[last]]);
            }
        }
        out
    }
}

fn number(k: usize) -> u32 {
    u32::try_from(k).unwrap_or(u32::MAX)
}

/// The inputs that are no part of a word, no reset and no edge of a clock (`others`), [`QUIET_INPUTS`] at most and those of narrow ports first:
/// an enable is worth more than a bit of a wide bus.
fn quiet(inputs: &[(String, usize)], in_word: &[bool], others: &BTreeSet<usize>) -> Vec<usize> {
    let port = |k: usize| {
        let name = inputs[k].0.as_str();
        name.rsplit_once('[').map_or(name, |n| n.0)
    };
    let mut width: BTreeMap<&str, usize> = BTreeMap::new();
    for k in 0..inputs.len() {
        *width.entry(port(k)).or_default() += 1;
    }
    let alone = (0..inputs.len()).filter(|k| !in_word[*k] && !others.contains(k));
    let mut out: Vec<usize> = alone.collect();
    out.sort_by_key(|k| (width[port(*k)], *k));
    out.truncate(QUIET_INPUTS);
    out
}

impl<'a> Search<'a> {
    /// `list` are the points that are not proved.
    fn new(this: &'a Run<'a>, list: &[Point]) -> Result<Search<'a>, Diagnostic> {
        let step = this.step;
        let is_compare = |p: &&Point| matches!(p.what, What::Compare(_));
        let mut points: Vec<Point> = list.iter().filter(is_compare).copied().collect();
        let compares = points.len();
        // Every register bit with an entry that the compared bits read: a wrong value goes on
        // through bits whose own claim is proved.
        let n = step.aig.num_vars() as usize + 1;
        let mut imp = vec![0; n];
        for (l, k) in step.imp.iter().zip(1..) {
            imp[l.var() as usize] = k;
        }
        let mut live = vec![false; n];
        let mut stack: Vec<u32> = points.iter().flat_map(Point::lits).map(Lit::var).collect();
        // One layer of registers after the other, so each gets its steps to a compared bit.
        let mut far = vec![0; points.len()];
        let mut steps = 1;
        let mut next: Vec<u32> = Vec::new();
        while !stack.is_empty() {
            while let Some(v) = stack.pop() {
                if std::mem::replace(&mut live[v as usize], true) {
                    continue;
                }
                if let Some(Node::And(a, b)) = step.aig.node(v) {
                    stack.extend([a.var(), b.var()]);
                } else if let Some(k) = this.map.bit(v) {
                    let g = &step.gold[k];
                    next.extend(next_of(&step.aig, v).map(Lit::var));
                    next.push(g.any_undefined.var());
                    if let Some(p) = Point::any(step, &this.map, k) {
                        next.extend(p.lits().map(Lit::var));
                        next.extend(this.map.entry(k).map(|e| e.to.var()));
                        points.push(p);
                        far.push(steps);
                    }
                } else if let Some(l) = next_of(&step.aig, v) {
                    next.push(l.var());
                }
            }
            std::mem::swap(&mut stack, &mut next);
            steps += 1;
        }
        let (input, mut inputs) = inputs_of(step);
        let at = |l: Lit| (input[l.var() as usize] as usize).checked_sub(1);
        let free = step.free.iter().filter_map(|l| at(*l)).collect();
        let resets = step.resets.iter();
        let resets: Vec<(usize, bool)> = resets.filter_map(|r| Some((at(r.2)?, r.1))).collect();
        let edges = Edges::new(step, &at, &mut inputs);
        // An edge is no value that gold compares with.
        let data = without_edges(step, &input);
        let mut sets = vec![0usize; inputs.len()];
        let mut in_word = vec![false; inputs.len()];
        let all = values::of_gold(step, &data, Way::Granted)?;
        for v in &all {
            for (k, _) in v {
                sets[*k] += 1;
                in_word[*k] |= v.len() >= WORD;
            }
        }
        let codes = values::codes(step, &data)?;
        for (bit, others, _) in codes.iter().flatten() {
            for k in others.iter().chain([bit]) {
                in_word[*k] = true;
            }
        }
        let others = resets
            .iter()
            .map(|r| r.0)
            .chain(edges.ticks.iter().copied())
            .chain(edges.levels.iter().chain(&edges.opens).map(|l| l.0));
        let quiet = quiet(&inputs, &in_word, &others.collect());
        let few = |v: &Values| v.iter().all(|(k, _)| sets[*k] <= KEPT);
        let (kept, moving) = all.into_iter().partition(few);
        let places = Places {
            imp: &imp,
            input: &input,
        };
        let program = Program::new(step, &this.map, (&live, &points), &places);
        Ok(Search {
            this,
            points,
            far,
            compares,
            program,
            imp,
            inputs,
            free,
            resets,
            edges,
            kept,
            moving,
            codes,
            quiet,
            parents: BTreeMap::new(),
            habits: BTreeMap::new(),
            again: EVALUATED / 16,
            seed: mix(this.cfg.seed ^ 0x4875_6e74),
        })
    }

    /// One step of the program from `state` with the inputs that `input` gives by position. Of the two edges
    /// of a port only the one that fits its level happens, and what reads a clock reads the level before the step.
    fn take<L: Logic>(
        &self,
        g: &mut L,
        vals: &mut Vec<L::V>,
        state: &State<L::V>,
        input: &mut dyn FnMut(&mut L, usize) -> L::V,
    ) -> Taken<L::V> {
        if self.edges.both.is_empty() {
            return self.program.take(g, vals, state, input);
        }
        let mut edges: Vec<(usize, L::V)> = Vec::new();
        let mut levels = Vec::new();
        let mut read = Vec::new();
        for ([rise, fall], level) in self.edges.both.iter().zip(&state.levels) {
            let (up, down) = (input(g, *rise), input(g, *fall));
            let low = g.not(level);
            let (up, down) = (g.and(&up, &low), g.and(&down, level));
            let one = g.constant(true);
            let zero = g.constant(false);
            let (still, rests) = (g.not(&up), g.not(&down));
            let rests = g.and(&still, &rests);
            let changes = g.not(&rests);
            read.push((g.raced(level, &changes), g.raced(&zero, &changes)));
            let now = g.mux(&down, &zero, level);
            levels.push(g.mux(&up, &one, &now));
            edges.extend([(*rise, up), (*fall, down)]);
        }
        let mut input = |g: &mut L, k: usize| {
            if let Some((_, on)) = edges.iter().find(|e| e.0 == k) {
                return on.clone();
            }
            let of = |l: &[(usize, usize)]| l.iter().find(|l| l.0 == k).map(|l| l.1);
            match (of(&self.edges.levels), of(&self.edges.opens)) {
                (Some(port), _) => read[port].0.clone(),
                (_, Some(port)) => read[port].1.clone(),
                _ => input(g, k),
            }
        };
        let mut taken = self.program.take(g, vals, state, &mut input);
        taken.next.levels = levels;
        taken
    }

    /// The steps that `words` words may take when they evaluate [`EVALUATED`] gates, `most` at most.
    fn steps(&self, words: u64, most: u32) -> u32 {
        let gates = self.program.len() as u64;
        let steps = EVALUATED / (gates * words).max(1);
        u32::try_from(steps).unwrap_or(most).min(most)
    }

    /// The number of points that are closer to a compared bit than point `p`.
    fn closer(&self, p: usize) -> usize {
        self.far.partition_point(|f| *f < self.far[p])
    }

    /// A random word for `key` under `seed`.
    fn draw(&self, seed: u64, key: u64) -> u64 {
        mix(mix(self.seed ^ seed) ^ key)
    }

    /// The start of word `w`: a gold bit that may start at any value starts where its entry does.
    fn start(&self, w: u64) -> State<u64> {
        let step = self.this.step;
        let value = |i: Init, key: u64| match i {
            Init::Zero => 0,
            Init::One => u64::MAX,
            Init::Free => self.draw(w << 8 | 1, key),
        };
        let init = |l: Lit| match step.aig.node(l.var()) {
            Some(Node::Latch(id)) => step.aig.latch(id).map_or(Init::Free, |l| l.init),
            _ => Init::Free,
        };
        let imp: Vec<u64> = step
            .imp
            .iter()
            .map(|l| value(init(*l), u64::from(l.var())))
            .collect();
        let gold = step.gold.iter().enumerate().map(|(k, g)| {
            let to = self.this.map.entry(k).map(|e| e.to);
            match to.filter(|_| !g.has_init && g.start == Init::Free) {
                Some(t) if t.is_const() => u64::from(t == Lit::TRUE).wrapping_neg(),
                Some(t) => {
                    let x = imp[self.imp[t.var() as usize] as usize - 1];
                    if t.is_negated() { !x } else { x }
                }
                None => value(g.start, u64::from(g.latch.var())),
            }
        });
        // The words that take one clock after the other start low: the rising edge comes first.
        let any = way(w) < 2;
        let levels = 0..self.edges.both.len() as u64;
        State {
            gold: gold.collect(),
            imp,
            levels: levels
                .map(|k| if any { self.draw(w << 8 | 3, k) } else { 0 })
                .collect(),
        }
    }

    /// The steps of the reset phase of a run. With several clocks they are enough for each edge to
    /// come as often as the phase needs, one after the other.
    fn reset_steps(&self) -> u32 {
        let edges = number(self.edges.ticks.len()).max(1);
        self.this.cfg.reset_steps.saturating_mul(edges)
    }

    /// Whether edge `e` is asked for in step `t` of word `w`. A port with both edges drops the one that does
    /// not fit its level.
    fn tick(&self, w: u64, t: u32, e: usize) -> u64 {
        let all = |on: bool| if on { u64::MAX } else { 0 };
        let edges = self.edges.ticks.len() as u64;
        let phase = self.reset_steps();
        if t < phase {
            let t = u64::from(t);
            let steps = u64::from(self.this.cfg.reset_steps).max(1);
            let [first, last] = self.edges.port[e];
            // The place of the edge when the ports come one after the other, forwards or backwards.
            let block = match w >> 4 & 1 {
                0 => first as u64,
                _ => edges - 1 - last as u64,
            };
            let own = (last - first + 1) as u64;
            return match way(w) {
                0 | 1 => u64::MAX,
                2 => all(t % edges == e as u64),
                _ => all((block * steps..(block + own) * steps).contains(&t)
                    && (t - block * steps) % own == (e - first) as u64),
            };
        }
        let draw = |j: u64| self.draw(w << 40 | u64::from(t) << 4 | j, self.edges.ticks[e] as u64);
        match way(w) {
            0 => u64::MAX,
            // One clock has its edge in most steps: a step without one matters for a reset only.
            1 | 3 if edges == 1 => draw(3) | draw(4) | draw(5),
            1 => draw(3),
            2 => all(self.draw(w << 40 | u64::from(t) << 4 | 3, u64::MAX) % edges == e as u64),
            _ => match self.draw(w << 8 | 4, self.edges.port[e][0] as u64) % 3 {
                0 => u64::MAX,
                1 => draw(3),
                _ => draw(3) & draw(4) & draw(5),
            },
        }
    }

    /// The value of input `k` in step `t` of word `w`. The resets are active in the reset phase and
    /// inactive after it, but for one word in eight, where they come again. The other inputs keep a
    /// value for 1 to 32 steps, by the word and the input, and are mostly 0 or mostly 1 in some.
    fn input(&self, w: u64, t: u32, k: usize) -> u64 {
        let reset_steps = self.reset_steps();
        let key = k as u64;
        if let Some(e) = self.edges.ticks.iter().position(|e| *e == k) {
            return self.tick(w, t, e);
        }
        if let Some((_, high)) = self.resets.iter().find(|r| r.0 == k) {
            let active = if t < reset_steps {
                u64::MAX
            } else if w % 8 == 7 {
                (0..6).fold(u64::MAX, |x, j| {
                    x & self.draw(w << 40 | u64::from(t), key << 4 | j)
                })
            } else {
                0
            };
            return if *high { active } else { !active };
        }
        let rule = self.draw(w << 8 | 2, key);
        let hold = match w % 4 {
            0 => 0,
            1 => rule % 3,
            2 => rule % 6,
            _ => 1,
        };
        let at = u64::from(t) >> hold;
        let x = |j: u64| self.draw(w << 40 | at << 4 | j, key);
        match (rule >> 32) % 8 {
            0 if w % 2 == 1 => x(4) & x(5) & x(6),
            1 if w % 2 == 1 => x(4) | x(5) | x(6),
            _ => x(3),
        }
    }

    /// What the runs of word `w` keep: for each input of [`Search::quiet`] whether it nearly always has one
    /// value, and which; for each set of [`Search::kept`] whether the inputs have it; and for each code whether its check bits are
    /// right.
    fn habits(&self, w: u64) -> Vec<u64> {
        let draw = |kind: u64, k: usize| self.draw(w << 8 | kind, k as u64);
        let either = |kind: u64, k: usize| draw(kind, k) | draw(kind + 1, k);
        let inputs = 0..self.quiet.len();
        let held = inputs.clone().map(|k| either(4, k));
        let one = inputs.map(|k| draw(6, k));
        let kept = (0..self.kept.len()).map(|k| draw(3, k));
        let right = (0..self.codes.len()).map(|k| either(7, k));
        held.chain(one).chain(kept).chain(right).collect()
    }

    /// The values of all inputs in step `t` of word `w`: random ones in one word of four, and in the
    /// others with the values that gold compares with.
    fn row(&self, w: u64, t: u32) -> Vec<u64> {
        self.row_with(w, t, &self.habits_of(w))
    }

    /// The habits of word `w`: those of its parents, or its own.
    fn habits_of(&self, w: u64) -> Cow<'_, [u64]> {
        let own = || Cow::Owned(self.habits(w));
        (self.habits.get(&w)).map_or_else(own, |h| Cow::Borrowed(h.as_slice()))
    }

    /// [`Search::row`] for a word with these habits.
    fn row_with(&self, w: u64, t: u32, habits: &[u64]) -> Vec<u64> {
        let mut row: Vec<u64> = (0..self.inputs.len())
            .map(|k| self.input(w, t, k))
            .collect();
        if w.is_multiple_of(4) {
            return row;
        }
        let of_step = w << 40 | u64::from(t);
        let (held, habits) = habits.split_at(self.quiet.len());
        let (ones, habits) = habits.split_at(self.quiet.len());
        let (kept, right) = habits.split_at(self.kept.len());
        for (k, (one, held)) in self.quiet.iter().copied().zip(ones.iter().zip(held)) {
            // In three runs of eight nearly always 0, in as many nearly always 1.
            let key = |j: u64| 1 << 41 | (k as u64) << 4 | j;
            let rare = (0..5).fold(u64::MAX, |x, j| x & self.draw(of_step, key(j)));
            row[k] = (row[k] & !held) | (held & (one ^ rare));
        }
        // An input keeps the first of these values that it gets.
        let mut fixed = vec![0u64; row.len()];
        let mut put = |v: &Values, mut runs: u64| {
            for (k, x) in v {
                let same = if *x { row[*k] } else { !row[*k] };
                runs &= !fixed[*k] | same;
            }
            for (k, x) in v {
                row[*k] = if *x { row[*k] | runs } else { row[*k] & !runs };
                fixed[*k] |= runs;
            }
        };
        for (v, runs) in self.kept.iter().zip(kept) {
            put(v, *runs);
        }
        if !self.moving.is_empty() {
            for j in 0..PUT {
                let draw = |i: u64| self.draw(of_step, 1 << 40 | j << 4 | i);
                let k = draw(0) % self.moving.len() as u64;
                let v = &self.moving[usize::try_from(k).unwrap_or(0)];
                put(v, draw(1) & draw(2));
            }
        }
        for (code, right) in self.codes.iter().zip(right) {
            for (bit, others, not) in code {
                let sum = others
                    .iter()
                    .fold(u64::from(*not).wrapping_neg(), |x, o| x ^ row[*o]);
                row[*bit] = (row[*bit] & !right) | (sum & right);
            }
        }
        row
    }

    /// Runs the words from `w` on for `steps` steps from `state`; `from` is the number of steps before.
    /// Gives the state after them.
    fn run(
        &self,
        w: u64,
        mut state: State<Wide>,
        (from, steps): (u32, u32),
        see: See<'_>,
    ) -> State<Wide> {
        let mut vals = Vec::new();
        let habits: [Cow<'_, [u64]>; WIDE] = std::array::from_fn(|k| self.habits_of(w + k as u64));
        for t in from..from.saturating_add(steps) {
            let row = |k: usize| self.row_with(w + k as u64, t, &habits[k]);
            let rows: [Vec<u64>; WIDE] = std::array::from_fn(row);
            let mut input = |_: &mut Words, k: usize| std::array::from_fn(|w| rows[w][k]);
            let taken = self.take(&mut Words, &mut vals, &state, &mut input);
            if !see(t, &taken.wrong, &state) {
                return state;
            }
            state = taken.next;
        }
        state
    }

    /// The first `steps` steps of lane `lane` of word `w` after `path`, which ends at the start of
    /// the word.
    fn follow(&self, mut path: Path, (w, lane): (u64, u32), (from, steps): (u32, u32)) -> Path {
        let habits = self.habits_of(w);
        for t in from..from + steps {
            let row = self.row_with(w, t, &habits).into_iter();
            let row = row.map(|x| x >> lane & 1 == 1);
            path.steps.push(row.collect());
        }
        path
    }

    fn lane(state: &State<Wide>, (word, lane): (usize, u32)) -> State<bool> {
        let of = |v: &[Wide]| v.iter().map(|x| x[word] >> lane & 1 == 1).collect();
        State {
            imp: of(&state.imp),
            gold: of(&state.gold),
            levels: of(&state.levels),
        }
    }

    fn bits(state: &State<u64>, lane: u32) -> State<bool> {
        let of = |v: &[u64]| v.iter().map(|x| x >> lane & 1 == 1).collect();
        State {
            imp: of(&state.imp),
            gold: of(&state.gold),
            levels: of(&state.levels),
        }
    }

    fn all_lanes<V>(state: &State<bool>, value: impl Fn(bool) -> V) -> State<V> {
        let of = |v: &[bool]| v.iter().map(|x| value(*x)).collect();
        State {
            imp: of(&state.imp),
            gold: of(&state.gold),
            levels: of(&state.levels),
        }
    }

    /// Looks up to `ahead` steps ahead of `state` for a violated point among the first `targets`.
    /// The inputs of the steps up to the violation, and the questions.
    fn ahead(
        &self,
        state: &State<bool>,
        (ahead, targets): (u32, usize),
        from: u32,
        job: &Job,
    ) -> (Option<Rows>, u64) {
        let mut graph = Graph::new();
        let mut vals = Vec::new();
        let of = |v: &[bool]| v.iter().map(|x| Edge::FALSE.flip(*x)).collect();
        let mut now = State {
            imp: of(&state.imp),
            gold: of(&state.gold),
            levels: of(&state.levels),
        };
        let mut rows: Vec<Vec<Edge>> = Vec::new();
        let mut asked = 0;
        for t in 0..ahead {
            let mut row = vec![Edge::FALSE; self.inputs.len()];
            for (k, high) in &self.resets {
                row[*k] = Edge::FALSE.flip((from + t < self.reset_steps()) == *high);
            }
            let fixed: Vec<usize> = self.resets.iter().map(|r| r.0).collect();
            let mut seen = vec![false; row.len()];
            let taken = self.take(&mut graph, &mut vals, &now, &mut |g, k| {
                if !fixed.contains(&k) && !std::mem::replace(&mut seen[k], true) {
                    row[k] = g.leaf();
                }
                row[k]
            });
            rows.push(row);
            let wrong = taken.wrong[..targets].iter();
            let any = wrong.fold(Edge::FALSE, |x, y| graph.or(x, *y));
            if any != Edge::FALSE {
                asked += 1;
                match Self::solve(&graph, any, job) {
                    Answer::Values(values) => {
                        let value =
                            |e: &Edge| values.get(&e.node()).is_some_and(|x| *x) != e.is_negated();
                        let steps = rows.iter().map(|r| r.iter().map(value).collect());
                        return (Some(steps.collect()), asked);
                    }
                    Answer::Never => {}
                    // One step more is harder still.
                    Answer::Open => break,
                }
            }
            if graph.len() > GATES {
                break;
            }
            now = taken.next;
        }
        (None, asked)
    }

    /// The values of the leaves that make `e` 1, by node.
    fn solve(graph: &Graph, e: Edge, job: &Job) -> Answer {
        if e == Edge::TRUE {
            return Answer::Values(BTreeMap::new());
        }
        let mut b = Aig::builder();
        let root = graph.to_aig(&mut b, &[e]);
        b.bad("differs", root[0]);
        let Ok(aig) = b.finish() else {
            return Answer::Open;
        };
        let most = READ / graph.len().max(1) as u64;
        let budget = SearchBudget {
            conflicts: Some(most.clamp(LEAST_CONFLICTS, CONFLICTS)),
            work: WORK,
            backstop: BACKSTOP,
        };
        let t = match bmc_with_job(&aig, 0, 0, &budget, job) {
            BmcResult::Trace(t) => t,
            BmcResult::NoneUpTo(_) => return Answer::Never,
            BmcResult::Stopped(_) => return Answer::Open,
        };
        // The leaves are the inputs in the order of the graph.
        let live = graph.reached([e].into_iter());
        let leaves = (0..live.len()).filter(|n| live[*n] && graph.is_leaf(*n));
        let values = t.steps.into_iter().flatten();
        Answer::Values(leaves.zip(values).collect())
    }

    /// Takes the steps `rows` from `state`: the state after them, and what the last one violates.
    fn walk(&self, state: &State<bool>, rows: &[Vec<bool>]) -> (State<bool>, Vec<bool>) {
        let mut now = Self::all_lanes(state, |x| if x { u64::MAX } else { 0 });
        let mut wrong = Vec::new();
        let mut vals = Vec::new();
        for row in rows {
            let one = |_: &mut Word, k: usize| if row[k] { u64::MAX } else { 0 };
            let taken = self.take(&mut Word, &mut vals, &now, &mut { one });
            now = taken.next;
            wrong = taken.wrong.iter().map(|w| w & 1 == 1).collect();
        }
        (Self::bits(&now, 0), wrong)
    }

    /// Runs the words from `first` on for `steps` steps, from the states `starts` after `from` steps.
    fn first_run(
        &self,
        first: u64,
        starts: &[State<u64>; WIDE],
        (from, steps): (u32, u32),
    ) -> [Seen; WIDE] {
        let reset_steps = self.reset_steps();
        // A state every few steps, at another place in each word.
        let per_word = number(STARTS.div_ceil(usize::try_from(RUNS).unwrap_or(1)));
        let every = steps / per_word;
        let own = |w: u64| u32::try_from(w % RUNS * u64::from(every) / RUNS).unwrap_or(0);
        let mut seen: [Seen; WIDE] = std::array::from_fn(|_| Seen {
            has: vec![0; self.compares],
            ..Seen::default()
        });
        let state = side_by_side(starts);
        let last = from + steps - 1;
        let end = self.run(first, state, (from, steps), &mut |t, wrong, state| {
            let Some(after) = t.checked_sub(reset_steps) else {
                return true;
            };
            for (k, seen) in seen.iter_mut().enumerate() {
                let w = first + k as u64;
                seen.differ |= (0..self.compares).fold(0, |x, p| x | wrong[p][k]);
                if seen.shown.len() < EVENTS {
                    self.see((w, t, after), &|p| wrong[p][k], seen);
                }
                if (t - from) % every.max(1) == own(w) {
                    let lane = u32::try_from(w % 64).unwrap_or(0);
                    (seen.starts).push(((w, lane, t), Search::lane(state, (k, lane))));
                }
                if t == last {
                    let registers = wrong[self.compares..].iter();
                    seen.wrong = registers.fold(0, |x, p| x | p[k]);
                }
            }
            true
        });
        for (k, seen) in seen.iter_mut().enumerate() {
            seen.end = end.gold.iter().map(|x| x[k]).collect();
            seen.end_imp = end.imp.iter().map(|x| x[k]).collect();
            seen.end_levels = end.levels.iter().map(|x| x[k]).collect();
        }
        seen
    }

    /// Looks at step `t` of word `w`, which is `after` steps after the reset phase. `wrong` gives the runs in
    /// which each point is violated.
    fn see(&self, (w, t, after): (u64, u32, u32), wrong: &dyn Fn(usize) -> u64, seen: &mut Seen) {
        let kinds = (0..LATE.len()).filter(|k| after >= LATE[*k]);
        let kinds = kinds.fold(0u8, |x, k| x | 1 << k);
        let is_new = |p: &usize| wrong(*p) != 0 && seen.has[*p] & kinds != kinds;
        if let Some(p) = (0..self.compares).find(is_new) {
            let shows = self.shows(wrong, wrong(p).trailing_zeros());
            for p in &shows {
                seen.has[*p] |= kinds;
            }
            (seen.shown).push(((w, wrong(p).trailing_zeros(), t + 1), shows));
        } else if seen.split.is_none() {
            let first = (0..self.points.len()).find(|p| wrong(*p) != 0);
            seen.split = first.map(|p| ((w, wrong(p).trailing_zeros(), t + 1), p));
        }
    }

    /// The compared bits that `lane` violates.
    fn shows(&self, wrong: &dyn Fn(usize) -> u64, lane: u32) -> Vec<usize> {
        let is = |p: &usize| wrong(*p) >> lane & 1 == 1;
        (0..self.compares).filter(is).collect()
    }

    /// Runs `words` for `steps` steps. What shows a compared bit that differs for certain goes into `out`,
    /// what a start or an undefined value may excuse into `later`. The words start at the reset, or after the
    /// runs `before`, which took `from` steps.
    fn generation(
        &mut self,
        words: std::ops::Range<u64>,
        before: &[Seen],
        (from, steps): (u32, u32),
        (out, later): (&mut Hunt, &mut Vec<Trail>),
    ) -> Result<Vec<Seen>, Diagnostic> {
        let words: Vec<u64> = words.step_by(WIDE).collect();
        let count = (WIDE * words.len()) as u64;
        self.this.job.charge(count * u64::from(steps))?;
        // The runs of `before` that each word goes on from.
        let mut from_runs: Vec<Vec<(usize, u32)>> = Vec::new();
        if !before.is_empty() {
            from_runs = self.choose(before, WIDE * words.len(), words[0]);
            let first = words[0] - before.len() as u64;
            let this = &*self;
            let new = try_map(&from_runs, |k, runs| {
                let place = |(w, lane): &(usize, u32)| (first + *w as u64, *lane, from);
                let parents: Vec<Place> = runs.iter().map(place).collect();
                Ok((this.inherit(words[0] + k as u64, &parents), parents))
            })?;
            for (w, (habits, parents)) in (words[0]..).zip(new) {
                self.habits.insert(w, habits);
                self.parents.insert(w, parents);
            }
        }
        let this = &*self;
        let seen = try_map(&words, |i, &w| {
            let starts = std::array::from_fn(|k| match from_runs.get(WIDE * i + k) {
                Some(runs) => gather(before, runs),
                None => this.start(w + k as u64),
            });
            Ok(this.first_run(w, &starts, (from, steps)))
        })?;
        let seen: Vec<Seen> = seen.into_iter().flatten().collect();
        out.runs += 64 * count;
        self.keep(&seen, words[0], (from, from + steps), (out, later))?;
        Ok(seen)
    }

    /// Puts the runs of `seen`, of the words from `first` on, that show a compared bit that differs into `out`
    /// and `later`, as [`Search::generation`] says. The words took the steps `from` to `end`.
    fn keep(
        &mut self,
        seen: &[Seen],
        first: u64,
        (from, end): (u32, u32),
        (out, later): (&mut Hunt, &mut Vec<Trail>),
    ) -> Result<(), Diagnostic> {
        // The shortest runs of each kind, a few for each bit.
        let mut shown: Vec<&(Place, Vec<usize>)> = seen.iter().flat_map(|w| &w.shown).collect();
        shown.sort_by_key(|(p, _)| (p.2, p.0));
        let mut taken = BTreeSet::new();
        for late in LATE {
            let mut has = vec![0; self.compares];
            let mut found = 0;
            for (k, (place, shows)) in shown.iter().enumerate() {
                let is_late = place.2 > self.reset_steps().saturating_add(late);
                let is_new = found < FOUND && shows.iter().any(|p| has[*p] < ALIKE);
                if is_late && (is_new || taken.contains(&k)) {
                    found += 1;
                    for p in shows {
                        has[*p] += 1;
                    }
                    taken.insert(k);
                }
            }
        }
        // Runs that no start and no undefined value excuses: among all runs of some words at first, later
        // among the runs that differ, because each has to be taken from the reset again.
        let words: Vec<(Vec<(u64, u32)>, u32)> = if from == 0 {
            let of = |w: &Seen| {
                let word = w.shown.first()?.0.0;
                let runs = (0..64).map(|lane| (word, lane)).collect();
                Some((runs, w.shown.last()?.0.2 + AFTER))
            };
            seen.iter().filter_map(of).take(SURE).collect()
        } else {
            let runs = shown.iter().flat_map(|(p, _)| {
                let lanes = seen[usize::try_from(p.0 - first).unwrap_or(0)].differ;
                (0..64)
                    .filter(move |k| lanes >> k & 1 == 1)
                    .take(FEW)
                    .map(|k| (p.0, k))
            });
            let runs: BTreeSet<(u64, u32)> = runs.take(4 * FEW * FEW).collect();
            let runs: Vec<(u64, u32)> = runs.into_iter().take(64).collect();
            let cost = u64::from(end) * self.program.len() as u64;
            if runs.is_empty() || cost > self.again {
                Vec::new()
            } else {
                self.again -= cost;
                vec![(runs, end)]
            }
        };
        let sure = try_map(&words, |_, (runs, steps)| {
            Ok(self.sure(runs, (*steps).min(end)))
        })?;
        let mut sure: Vec<(Place, Vec<usize>)> = sure.into_iter().flatten().collect();
        sure.sort_by_key(|(p, _)| (p.2, p.0));
        let mut has = vec![false; self.compares];
        sure.retain(|(_, shows)| {
            let is_new = shows.iter().any(|p| !has[*p]);
            for p in shows {
                has[*p] = true;
            }
            is_new
        });
        sure.truncate(2 * FOUND);
        let room = if from == 0 {
            taken.len()
        } else {
            FOUND.saturating_sub(later.len())
        };
        let other = taken.into_iter().take(room).map(|k| (false, shown[k]));
        let all: Vec<(bool, &(Place, Vec<usize>))> =
            sure.iter().map(|s| (true, s)).chain(other).collect();
        let trails = try_map(&all, |_, (sure, (place, shows))| {
            let trail = self.trail(&self.origin(*place).1, shows);
            Ok(Trail {
                sure: *sure,
                ..trail
            })
        })?;
        let (sure, other): (Vec<Trail>, Vec<Trail>) = trails.into_iter().partition(|t| t.sure);
        out.trails.extend(sure);
        later.extend(other);
        Ok(())
    }

    /// The runs of `before`, by word and lane, that each run of `n` words goes on from. `salt` is another number
    /// for each generation.
    ///
    /// Most go on from the best states: those with register bits that few of the other ones have, as fuzzers
    /// go on from the inputs that reach something new (\[@laeufer18\]). A core that has turned a unit on is such a
    /// state. When some states have a register bit that differs from the netlist, half of the runs go on from
    /// the best of these.
    fn choose(&self, before: &[Seen], n: usize, salt: u64) -> Vec<Vec<(usize, u32)>> {
        let all = 64 * before.len();
        let mut score = vec![0usize; all];
        // A register counts once, with its rarest bit: the bits of a memory would outweigh all others.
        let mut best = vec![0usize; all];
        let bits = self.this.step.gold.iter().map(|g| g.bit.reg).enumerate();
        let bits: Vec<(usize, u32)> = bits.collect();
        for of in bits.chunk_by(|a, b| a.1 == b.1) {
            let mut any = false;
            for (bit, _) in of {
                let ones = before.iter().map(|s| s.end[*bit].count_ones() as usize);
                let ones: usize = ones.sum();
                let (rare, flip) = if 2 * ones <= all {
                    (ones, 0)
                } else {
                    (all - ones, u64::MAX)
                };
                if rare == 0 || BEST * rare > all {
                    continue;
                }
                any = true;
                for (s, best) in before.iter().zip(best.chunks_mut(64)) {
                    let mut lanes = s.end[*bit] ^ flip;
                    while lanes != 0 {
                        let x = &mut best[lanes.trailing_zeros() as usize];
                        *x = (*x).max(all / rare);
                        lanes &= lanes - 1;
                    }
                }
            }
            if any {
                for (s, x) in score.iter_mut().zip(&mut best) {
                    *s += std::mem::take(x);
                }
            }
        }
        let place = |k: usize| (k / 64, number(k % 64));
        let mut best: Vec<usize> = (0..all).collect();
        best.sort_by_key(|k| (std::cmp::Reverse(score[*k]), *k));
        let differs = |k: &&usize| before[**k / 64].wrong >> (**k % 64) & 1 == 1;
        let differ: Vec<usize> = best
            .iter()
            .filter(differs)
            .take(all / BEST)
            .copied()
            .collect();
        best.truncate(all / BEST);
        let from = |k: u64| {
            let x = self.draw(salt << 8 | 5, k);
            let any = |of: &[usize]| of[usize::try_from(x % of.len() as u64).unwrap_or(0)];
            match k % 4 {
                0 | 2 if !differ.is_empty() => any(&differ),
                3 => usize::try_from(x % all as u64).unwrap_or(0),
                _ => any(&best),
            }
        };
        let word = |w: usize| (0..64).map(|k| place(from((64 * w) as u64 + k))).collect();
        (0..n).map(word).collect()
    }

    /// What the runs of word `w` keep when they go on from `parents`: one habit of eight is a new one.
    fn inherit(&self, w: u64, parents: &[Place]) -> Vec<u64> {
        let mut own = self.habits(w);
        let mut old = vec![0u64; own.len()];
        let mut words: BTreeMap<u64, Cow<'_, [u64]>> = BTreeMap::new();
        for (run, (before, lane, _)) in parents.iter().enumerate() {
            let of = words
                .entry(*before)
                .or_insert_with(|| self.habits_of(*before));
            for (x, y) in old.iter_mut().zip(of.iter()) {
                *x |= (y >> lane & 1) << run;
            }
        }
        for ((x, old), k) in own.iter_mut().zip(old).zip(0..) {
            let new = (0..3).fold(u64::MAX, |m, j| m & self.draw(w << 8 | 9, k << 2 | j));
            *x = (*x & new) | (old & !new);
        }
        own
    }

    /// The words and lanes that lane `lane` of word `w` was before, each with the first step there, the first
    /// one first.
    fn line(&self, w: u64, lane: u32) -> Vec<Place> {
        let mut out = vec![(w, lane, 0)];
        while let Some((w, lane, first)) = out.last_mut()
            && let Some(parents) = self.parents.get(w)
        {
            let (before, run, from) = parents[*lane as usize];
            *first = from;
            out.push((before, run, 0));
        }
        out.reverse();
        out
    }

    /// Those of `runs`, by word and lane and 64 at most, that show a compared bit that differs in `steps`
    /// steps with every value of an undefined bit and of a start that gold may choose unknown: the first one
    /// of each bit, with all bits that it shows.
    fn sure(&self, runs: &[(u64, u32)], steps: u32) -> Vec<(Place, Vec<usize>)> {
        let known = |x: u64| (x, !x);
        let lines: Vec<Vec<Place>> = runs.iter().map(|r| self.line(r.0, r.1)).collect();
        // Each run has the values of the word and lane that it was then.
        let gather = |of: &mut dyn FnMut(u64) -> Vec<u64>, at: &[(u64, u32)]| {
            let mut words: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
            let mut out: Vec<u64> = Vec::new();
            for (k, (w, lane)) in at.iter().enumerate() {
                let row = words.entry(*w).or_insert_with(|| of(*w));
                out.resize(row.len(), 0);
                for (x, y) in out.iter_mut().zip(row) {
                    *x |= (*y >> lane & 1) << k;
                }
            }
            out
        };
        let first: Vec<(u64, u32)> = lines.iter().map(|l| (l[0].0, l[0].1)).collect();
        let gold = gather(&mut |w| self.start(w).gold, &first);
        let gold = self.this.step.gold.iter().zip(gold);
        let gold = gold.map(|(g, x)| match g.start {
            Init::Free => (0, 0),
            Init::Zero | Init::One => known(x),
        });
        let mut state = State {
            gold: gold.collect(),
            imp: gather(&mut |w| self.start(w).imp, &first)
                .into_iter()
                .map(known)
                .collect(),
            levels: gather(&mut |w| self.start(w).levels, &first)
                .into_iter()
                .map(known)
                .collect(),
        };
        let mut vals = Vec::new();
        let mut has = vec![false; self.compares];
        let mut out = Vec::new();
        for t in 0..steps {
            let now = lines.iter().map(|l| {
                let at = l.partition_point(|p| p.2 <= t) - 1;
                (l[at].0, l[at].1)
            });
            let row = gather(&mut |w| self.row(w, t), &now.collect::<Vec<_>>());
            let mut input = |_: &mut Known, k: usize| known(row[k]);
            let taken = self.take(&mut Known, &mut vals, &state, &mut input);
            state = taken.next;
            if t < self.reset_steps() {
                continue;
            }
            // A lane without a run has no state that a run reaches.
            let all = u64::MAX >> (64 - runs.len().clamp(1, 64));
            let wrong = |p: usize| taken.wrong[p].0 & all;
            if let Some(p) = (0..self.compares).find(|p| wrong(*p) != 0 && !has[*p]) {
                let lane = wrong(p).trailing_zeros();
                let shows = self.shows(&wrong, lane);
                for p in &shows {
                    has[*p] = true;
                }
                let (w, own) = runs[lane as usize];
                out.push(((w, own, t + 1), shows));
                if out.len() == EVENTS {
                    break;
                }
            }
        }
        out
    }

    /// The start of the run at `place`, and the run.
    fn origin(&self, (w, lane, t): Place) -> (State<bool>, Path) {
        let stages = self.line(w, lane);
        let start = Search::bits(&self.start(stages[0].0), stages[0].1);
        let mut path = Path {
            imp: start.imp.clone(),
            gold: start.gold.clone(),
            levels: start.levels.clone(),
            steps: vec![],
        };
        for (k, (w, lane, from)) in stages.iter().enumerate() {
            // A run can show something before it goes on from another word.
            let end = stages.get(k + 1).map_or(t, |next| next.2.min(t));
            path = self.follow(path, (*w, *lane), (*from, end.saturating_sub(*from)));
        }
        (start, path)
    }

    /// The front of a state after `path` in which point `p` differs.
    fn front(&self, state: State<bool>, path: Path, p: usize) -> Front {
        Front {
            state,
            path,
            closer: self.closer(p),
        }
    }

    /// The run `path`, whose last step shows the points `shows` among the compared bits.
    ///
    /// The enable of a gated clock is read at one edge, and the miter compares it only there. No compared bit
    /// reads an edge, so the last step can have the edges of the bits that it shows. An edge that does not fit
    /// the level of its port is dropped by the miter, and the run then shows nothing. Where something reads the level of
    /// a clock, the miter compares the other bits in a step without an edge of that clock only.
    fn trail(&self, path: &Path, shows: &[usize]) -> Trail {
        let step = self.this.step;
        let position = |p: &usize| match self.points[*p].what {
            What::Compare(k) => Some(k),
            What::Register(_) | What::Flop(_) | What::Fact(_) => None,
        };
        let shows: Vec<usize> = shows.iter().filter_map(position).collect();
        let mut steps = path.steps.clone();
        if let Some(last) = steps.last_mut() {
            for (_, port) in &self.edges.levels {
                for at in self.edges.both[*port] {
                    last[at] = false;
                }
            }
            let is_plain = shows.iter().any(|k| step.compares[*k].edge.is_none());
            let edges = shows.iter().filter_map(|k| step.compares[*k].edge);
            for e in edges {
                let Some(at) = self.edges.own.get(e as usize) else {
                    continue;
                };
                let mut levels = self.edges.levels.iter();
                if is_plain && levels.any(|l| self.edges.both[l.1].contains(at)) {
                    continue;
                }
                last[*at] = true;
            }
        }
        Trail {
            sure: false,
            shows,
            imp: step
                .imp_bits
                .iter()
                .copied()
                .zip(path.imp.iter().copied())
                .collect(),
            gold: step
                .gold
                .iter()
                .map(|g| g.bit)
                .zip(path.gold.iter().copied())
                .collect(),
            levels: { self.edges.port.iter().zip(0..) }
                .filter(|(p, k)| p[0] == *k && p[1] > *k)
                .map(|(_, k)| self.edges.names[k].clone())
                .zip(path.levels.iter().copied())
                .collect(),
            inputs: self.inputs.clone(),
            free: self.free.clone(),
            steps,
        }
    }
}

/// The values that the register bits of gold had at the end of a generation.
#[derive(Default)]
struct Reached {
    one: Vec<bool>,
    zero: Vec<bool>,
    /// The generations since one of them was new.
    quiet: u32,
}

impl Reached {
    /// Adds the values of a generation. `true` when the last [`QUIET`] ones had no new one and no register
    /// bit that differs.
    fn are_all(&mut self, of: &[Seen]) -> bool {
        let bits = of.first().map_or(0, |s| s.end.len());
        self.one.resize(bits, false);
        self.zero.resize(bits, false);
        let mut any = of.iter().any(|s| s.wrong != 0);
        for (k, (one, zero)) in self.one.iter_mut().zip(&mut self.zero).enumerate() {
            any |= !*one && of.iter().any(|s| s.end[k] != 0);
            any |= !*zero && of.iter().any(|s| s.end[k] != u64::MAX);
            *one |= of.iter().any(|s| s.end[k] != 0);
            *zero |= of.iter().any(|s| s.end[k] != u64::MAX);
        }
        self.quiet = if any { 0 } else { self.quiet + 1 };
        self.quiet == QUIET
    }
}

/// The answer to a question.
enum Answer {
    /// The values of the leaves, by node, that make it 1.
    Values(BTreeMap<usize, bool>),
    /// It is never 1.
    Never,
    Open,
}

/// Where a run is: the word, the lane and the steps so far.
type Place = (u64, u32, u32);

/// States on the way of the runs of a word, with their place.
type Starts = Vec<(Place, State<bool>)>;

/// What the runs of one word showed.
#[derive(Default)]
struct Seen {
    /// The runs that show a compared bit that differs, with these bits: for each bit the first run from
    /// each step of [`LATE`] on.
    shown: Vec<(Place, Vec<usize>)>,
    /// The first in which a register bit differs, with the state after it and the point.
    split: Option<(Place, usize)>,
    /// States on the way, with their place.
    starts: Starts,
    /// For each compared bit the kinds of runs that have shown it.
    has: Vec<u8>,
    /// The registers after the last step, and the runs with a register bit that differs there.
    end: Vec<u64>,
    /// The runs that show a compared bit that differs in some step.
    differ: u64,
    end_imp: Vec<u64>,
    end_levels: Vec<u64>,
    wrong: u64,
}

/// The states of some words next to each other.
fn side_by_side(of: &[State<u64>; WIDE]) -> State<Wide> {
    let all = |get: &dyn Fn(&State<u64>) -> &Vec<u64>| {
        let at = |i: usize| std::array::from_fn(|k| get(&of[k])[i]);
        (0..get(&of[0]).len()).map(at).collect()
    };
    State {
        imp: all(&|s| &s.imp),
        gold: all(&|s| &s.gold),
        levels: all(&|s| &s.levels),
    }
}

/// The last states of the runs `from` of `seen`, by word and lane, as the runs of one word.
fn gather(seen: &[Seen], from: &[(usize, u32)]) -> State<u64> {
    let all = |get: &dyn Fn(&Seen) -> &Vec<u64>| {
        let mut out = vec![0; seen.first().map_or(0, |s| get(s).len())];
        for (k, (word, lane)) in from.iter().enumerate() {
            for (x, y) in out.iter_mut().zip(get(&seen[*word])) {
                *x |= (*y >> lane & 1) << k;
            }
        }
        out
    };
    State {
        imp: all(&|s| &s.end_imp),
        gold: all(&|s| &s.end),
        levels: all(&|s| &s.end_levels),
    }
}

/// Searches with the points of `list`, those that are not proved.
///
/// # Errors
/// A diagnostic of the job.
pub(super) fn search(this: &Run<'_>, list: &[Point]) -> Result<Hunt, Diagnostic> {
    let mut out = Hunt::default();
    if !list.iter().any(|p| matches!(p.what, What::Compare(_))) {
        return Ok(out);
    }
    let mut s = Search::new(this, list)?;
    let mut from = s.reset_steps().saturating_add(STEPS);
    let mut later = Vec::new();
    let mut newest = s.generation(0..RUNS, &[], (0, from), (&mut out, &mut later))?;
    // The first run of each word that has a register bit that differs, and the last states for the solver.
    let mut differs: Vec<(Place, usize)> = Vec::new();
    let mut starts: Vec<Starts> = Vec::new();
    let most = (s.steps(RUNS, GENERATIONS * LEAP) / LEAP).max(1);
    let mut values = Reached::default();
    let more = most + most.div_ceil(2);
    for k in 0..=more {
        differs.extend(newest.iter_mut().filter_map(|w| w.split.take()));
        let of = newest.iter_mut();
        starts = of.map(|w| std::mem::take(&mut w.starts)).collect();
        // Half as many generations more follow a difference in a register that no output shows yet.
        let is_last = k == more || (k >= most && newest.iter().all(|w| w.wrong == 0));
        if is_last || !out.trails.is_empty() || values.are_all(&newest) {
            break;
        }
        let words = u64::from(k + 1) * RUNS..u64::from(k + 2) * RUNS;
        newest = s.generation(words, &newest, (from, LEAP), (&mut out, &mut later))?;
        from += LEAP;
    }
    drop(newest);
    out.trails.append(&mut later);
    if !out.trails.is_empty() {
        return Ok(out);
    }
    // Runs with a register bit that differs: from the runs, else from the solver.
    differs.truncate(SPLITS);
    let mut splits = try_map(&differs, |_, (place, p)| {
        let (start, path) = s.origin(*place);
        let (state, _) = s.walk(&start, &path.steps);
        Ok((s.front(state, path, *p), *p))
    })?;
    if splits.is_empty() {
        splits = split(&s, &starts, &mut out)?;
    }
    out.split = splits.first().and_then(|(f, p)| match s.points[*p].what {
        What::Register(gold) => Some(Split {
            gold,
            steps: f.path.steps.len(),
        }),
        What::Compare(_) | What::Flop(_) | What::Fact(_) => None,
    });
    if out.trails.is_empty() {
        show(&s, splits.into_iter().map(|x| x.0).collect(), &mut out)?;
    }
    Ok(out)
}

/// Asks the solver for inputs that make a register bit differ, or a compared bit, from the states on
/// the way of the runs `seen`. Gives each such state with the point that differs.
fn split(
    s: &Search<'_>,
    seen: &[Starts],
    out: &mut Hunt,
) -> Result<Vec<(Front, usize)>, Diagnostic> {
    let mut splits = Vec::new();
    // The states of one place in the runs of all words are next to each other.
    let most = seen.iter().map(Vec::len).max().unwrap_or(0);
    let starts: Vec<&(Place, State<bool>)> = (0..most)
        .flat_map(|k| seen.iter().filter_map(move |w| w.get(k)))
        .collect();
    for wave in starts[..starts.len().min(STARTS)].chunks(WAVE) {
        s.this.job.charge(wave.len() as u64)?;
        let found = try_map(wave, |_, (p, state)| {
            Ok(s.ahead(state, (AHEAD, s.points.len()), p.2, s.this.job))
        })?;
        for ((p, state), (rows, asked)) in wave.iter().zip(found) {
            out.asked += asked;
            let Some(rows) = rows else { continue };
            let (after, wrong) = s.walk(state, &rows);
            let mut path = s.origin(*p).1;
            path.steps.extend(rows);
            match wrong.iter().position(|x| *x) {
                Some(p) if p < s.compares => out.trails.push(s.trail(&path, &differ(s, &wrong))),
                Some(p) => splits.push((s.front(after, path, p), p)),
                None => {}
            }
        }
        if !out.trails.is_empty() || !splits.is_empty() {
            break;
        }
    }
    out.trails.truncate(FOUND);
    splits.truncate(SPLITS);
    Ok(splits)
}

/// The compared bits among the points `wrong`.
fn differ(s: &Search<'_>, wrong: &[bool]) -> Vec<usize> {
    (0..s.compares).filter(|p| wrong[*p]).collect()
}

/// A state in which the two sides differ in a register bit, and the run to it.
struct Front {
    state: State<bool>,
    path: Path,
    /// The points that are closer to a compared bit than what differs.
    closer: usize,
}

impl Front {
    fn steps(&self) -> u32 {
        number(self.path.steps.len())
    }
}

/// Looks for a compared bit that shows one of `fronts`. What differs is brought closer to a compared
/// bit, one register after the other: a few steps to the next register are an easy question, where
/// the whole way at once is none.
fn show(s: &Search<'_>, mut fronts: Vec<Front>, out: &mut Hunt) -> Result<(), Diagnostic> {
    // The words of all turns together have a bound.
    let steps = s.steps(MORE_RUNS, u32::MAX);
    for turn in 0..TURNS.min(usize::try_from(steps / MORE_STEPS).unwrap_or(TURNS).max(1)) {
        fronts.sort_by_key(|f| (f.closer, f.path.steps.len()));
        fronts.truncate(SPLITS);
        fronts.retain(|f| f.closer > 0);
        if fronts.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for (k, rows) in closer(s, &fronts, turn, out)? {
            let f = &fronts[k];
            let (state, wrong) = s.walk(&f.state, &rows);
            let Some(p) = wrong.iter().position(|x| *x) else {
                continue;
            };
            let mut path = f.path.clone();
            path.steps.extend(rows);
            if p < s.compares {
                out.trails.push(s.trail(&path, &differ(s, &wrong)));
            } else {
                next.push(s.front(state, path, p));
            }
        }
        if !out.trails.is_empty() {
            out.trails.sort_by_key(|t| t.steps.len());
            out.trails.truncate(FOUND);
            break;
        }
        fronts = next;
    }
    Ok(())
}

/// The inputs of some steps after a front, by its position, that violate a point closer to a
/// compared bit: the best of random runs, and of the solver where they find none.
fn closer(
    s: &Search<'_>,
    fronts: &[Front],
    turn: usize,
    out: &mut Hunt,
) -> Result<Vec<(usize, Rows)>, Diagnostic> {
    let each = MORE_RUNS / fronts.len().max(1) as u64;
    let tasks: Vec<(usize, u64)> = (0..fronts.len())
        .flat_map(|k| (0..each).step_by(WIDE).map(move |w| (k, w)))
        .collect();
    let word = |k: usize, w: u64| {
        u64::from(2 * GENERATIONS + 2) * RUNS + w + MORE_RUNS * (k + SPLITS * turn) as u64
    };
    s.this
        .job
        .charge((WIDE * tasks.len()) as u64 * u64::from(MORE_STEPS))?;
    let seen = try_map(&tasks, |_, &(k, w)| {
        let f = &fronts[k];
        // The point, the steps to it and the run.
        let mut best: Option<(usize, u32, (u64, u32))> = None;
        let state = Search::all_lanes(&f.state, |x| [if x { u64::MAX } else { 0 }; WIDE]);
        s.run(
            word(k, w),
            state,
            (f.steps(), MORE_STEPS),
            &mut |t, wrong, _| {
                let end = best.map_or(f.closer, |b| s.closer(b.0));
                if let Some(p) = wrong[..end].iter().position(|x| *x != [0; WIDE])
                    && let Some(j) = wrong[p].iter().position(|x| *x != 0)
                {
                    let run = (word(k, w) + j as u64, wrong[p][j].trailing_zeros());
                    best = Some((p, t + 1 - f.steps(), run));
                }
                best.is_none_or(|b| b.0 >= s.compares)
            },
        );
        Ok(best)
    })?;
    out.runs += (64 * WIDE * tasks.len()) as u64;
    let mut found = Vec::new();
    for (&(k, _), best) in tasks.iter().zip(seen) {
        if let Some((_, n, run)) = best {
            let new = s.follow(Path::default(), run, (fronts[k].steps(), n));
            found.push((k, new.steps));
        }
    }
    let rest: Vec<usize> = (0..fronts.len())
        .filter(|k| found.iter().all(|f| f.0 != *k))
        .collect();
    s.this.job.charge(rest.len() as u64)?;
    let answers = try_map(&rest, |_, &k| {
        let f = &fronts[k];
        Ok(s.ahead(&f.state, (AHEAD, f.closer), f.steps(), s.this.job))
    })?;
    for (k, (rows, asked)) in rest.into_iter().zip(answers) {
        out.asked += asked;
        found.extend(rows.map(|r| (k, r)));
    }
    Ok(found)
}
