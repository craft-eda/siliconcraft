//! Looks for a run from reset that shows a difference, from the claims that are not proved.
//!
//! A claim that fails says where the two designs differ in one step, and nothing about how a run
//! gets there. The search goes forward from reset and uses the failed claims as the first target
//! (simulation and short formal searches from the states that it reached, as in \[@ho00\]):
//!
//! 1. **Run.** Random runs from reset. Each word is a task of 64 runs with inputs that hold their
//!    values for some steps, by a rule of the word. A compared bit that differs ends the search.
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
//! Every bound counts runs, steps and conflicts. The tasks depend on the seed and the step only, and
//! the first in order wins, so the answer is the same at any thread count.
//!
//! Memory: for each thread one value of 8 bytes for each variable of the step, and in the solver
//! steps the logic of one question.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Init, Lit};
use sc_equiv_model::miter::RegBitRef;
use sc_equiv_search::SearchBudget;
use sc_equiv_search::bmc::{BmcResult, bmc_with_job};
use sc_kernel::{Job, try_map};

use super::Run;
use super::graph::{Edge, Graph, mix};
use super::points::{Point, What};
use super::view::{Logic, Word, get, next_of, run};

/// The words of 64 runs from reset, and the steps of a run after the reset phase.
const RUNS: u64 = 32;
const STEPS: u32 = 192;

/// The states of the runs that the solver starts from, and the steps that it looks ahead.
const STARTS: usize = 64;
const AHEAD: u32 = 6;

/// The states that are asked together: a wave that finds something is the last one.
const WAVE: usize = 16;

/// The states with a register bit that differs that are followed, the words of 64 runs from each,
/// their steps, and the times that what differs is brought closer to a compared bit.
const SPLITS: usize = 16;
const MORE_RUNS: u64 = 4;
const MORE_STEPS: u32 = 64;
const TURNS: usize = 24;

/// The gates of the logic of one question at most: the next step is not added to a larger one.
const GATES: usize = 1 << 20;

/// The conflicts and the work of a call. The time is a guard against a call that hangs and no part
/// of a decision.
const CONFLICTS: u64 = 10_000;
const WORK: u64 = 20_000;
const BACKSTOP: Duration = Duration::from_hours(1);

/// The runs that show a difference that are given to the caller at most.
const FOUND: usize = 9;

/// The steps after the reset phase from which on a difference counts for a run: a difference that
/// comes early can rest on the start of a register that has no reset.
const LATE: [u32; 3] = [0, 24, 96];

/// A run of the two designs from reset: values by position in [`sc_equiv_model::step::Step::imp`], [`sc_equiv_model::step::Step::gold`] and the
/// inputs of the step.
#[derive(Clone, Debug, Default)]
struct Path {
    imp: Vec<bool>,
    gold: Vec<bool>,
    steps: Rows,
}

/// A run from reset by the names that every encoding of the designs has.
#[derive(Clone, Debug)]
pub(crate) struct Trail {
    /// The start of each register bit of the netlist and of gold.
    pub(crate) imp: Vec<(RegBitRef, bool)>,
    pub(crate) gold: Vec<(RegBitRef, bool)>,
    /// The inputs: the name, and how many inputs before it have the same one.
    pub(crate) inputs: Vec<(String, usize)>,
    /// The values of the inputs in each step.
    pub(crate) steps: Rows,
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

/// The registers of both sides, by position.
#[derive(Clone)]
struct State<V> {
    imp: Vec<V>,
    gold: Vec<V>,
}

/// Gets each step of a run: its number, what is violated in it and the state before it. `false` ends
/// the run.
type See<'a> = &'a mut dyn FnMut(u32, &[u64], &State<u64>) -> bool;

/// The inputs of some steps.
type Rows = Vec<Vec<bool>>;

/// What a step gives.
struct Taken<V> {
    /// For each point of the search whether it is violated.
    wrong: Vec<V>,
    next: State<V>,
}

struct Search<'a> {
    this: &'a Run<'a>,
    points: Vec<Point>,
    /// The steps from each point to a compared bit at least, 0 for a compared bit, ascending.
    far: Vec<u32>,
    /// The number of compared bits at the front of `points`.
    compares: usize,
    /// The logic of the points and of the registers under them.
    live: Vec<bool>,
    /// By variable: the position plus one in the inputs, or the register bits of the netlist.
    input: Vec<u32>,
    imp: Vec<u32>,
    inputs: Vec<(String, usize)>,
    /// The position and the active level of each reset.
    resets: Vec<(usize, bool)>,
    seed: u64,
}

fn number(k: usize) -> u32 {
    u32::try_from(k).unwrap_or(u32::MAX)
}

impl<'a> Search<'a> {
    /// `list` are the points that are not proved.
    fn new(this: &'a Run<'a>, list: &[Point]) -> Search<'a> {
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
                    next.extend([g.next.var(), g.undefined.var()]);
                    if let Some(p) = Point::register(step, &this.map, k) {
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
        let mut input = vec![0; n];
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
        let at = |l: Lit| (input[l.var() as usize] as usize).checked_sub(1);
        let resets = step.resets.iter();
        let resets = resets.filter_map(|r| Some((at(r.2)?, r.1))).collect();
        Search {
            this,
            points,
            far,
            compares,
            live,
            input,
            imp,
            inputs,
            resets,
            seed: mix(this.cfg.seed ^ 0x4875_6e74),
        }
    }

    /// One step from `state` with the inputs that `input` gives by position.
    fn take<L: Logic>(
        &self,
        g: &mut L,
        state: &State<L::V>,
        input: &mut dyn FnMut(&mut L, usize) -> L::V,
    ) -> Taken<L::V> {
        let (step, map) = (self.this.step, &self.this.map);
        let vals = run(step, &self.live, g, &mut |g, v| {
            if let Some(k) = map.bit(v) {
                state.gold[k].clone()
            } else if let Some(k) = (self.imp[v as usize] as usize).checked_sub(1) {
                state.imp[k].clone()
            } else if let Some(k) = (self.input[v as usize] as usize).checked_sub(1) {
                input(g, k)
            } else {
                g.constant(false)
            }
        });
        let wrong = self.points.iter().map(|p| {
            let [gold, undefined, imp] = p.lits().map(|l| get(g, &vals, l));
            // `gold ? !imp : imp`, where gold is defined.
            let not = g.not(&imp);
            let differ = g.mux(&gold, &not, &imp);
            let defined = g.not(&undefined);
            g.and(&defined, &differ)
        });
        let wrong = wrong.collect();
        let zero = g.constant(false);
        let mut next = State {
            imp: vec![zero.clone(); step.imp.len()],
            gold: vec![zero; step.gold.len()],
        };
        for (l, n) in step.imp.iter().zip(&mut next.imp) {
            if let Some(d) = next_of(&step.aig, l.var()).filter(|_| self.live[l.var() as usize]) {
                *n = get(g, &vals, d);
            }
        }
        for (k, n) in next.gold.iter_mut().enumerate() {
            let b = &step.gold[k];
            if !self.live[b.latch.var() as usize] {
                continue;
            }
            *n = get(g, &vals, b.next);
            if let Some(p) = Point::register(step, map, k) {
                let (u, i) = (get(g, &vals, b.undefined), get(g, &vals, p.imp));
                *n = g.mux(&u, &i, n);
            }
        }
        Taken { wrong, next }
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
        State {
            gold: gold.collect(),
            imp,
        }
    }

    /// The value of input `k` in step `t` of word `w`. The resets are active in the reset phase and
    /// inactive after it, but for one word in eight, where they come again. The other inputs keep a
    /// value for 1 to 32 steps, by the word and the input, and are mostly 0 or mostly 1 in some.
    fn input(&self, w: u64, t: u32, k: usize) -> u64 {
        let reset_steps = self.this.cfg.reset_steps;
        let key = k as u64;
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

    /// Runs word `w` for `steps` steps from `state`; `from` is the number of steps before.
    fn run(&self, w: u64, mut state: State<u64>, (from, steps): (u32, u32), see: See<'_>) {
        for t in from..from.saturating_add(steps) {
            let taken = self.take(&mut Word, &state, &mut |_, k| self.input(w, t, k));
            if !see(t, &taken.wrong, &state) {
                return;
            }
            state = taken.next;
        }
    }

    /// The first `steps` steps of lane `lane` of word `w` after `path`, which ends at the start of
    /// the word.
    fn follow(&self, mut path: Path, (w, lane): (u64, u32), (from, steps): (u32, u32)) -> Path {
        for t in from..from + steps {
            let row = (0..self.inputs.len()).map(|k| self.input(w, t, k) >> lane & 1 == 1);
            path.steps.push(row.collect());
        }
        path
    }

    fn lane(state: &State<u64>, lane: u32) -> State<bool> {
        let of = |v: &[u64]| v.iter().map(|x| x >> lane & 1 == 1).collect();
        State {
            imp: of(&state.imp),
            gold: of(&state.gold),
        }
    }

    fn all_lanes(state: &State<bool>) -> State<u64> {
        let of = |v: &[bool]| v.iter().map(|x| if *x { u64::MAX } else { 0 }).collect();
        State {
            imp: of(&state.imp),
            gold: of(&state.gold),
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
        let of = |v: &[bool]| v.iter().map(|x| Edge::FALSE.flip(*x)).collect();
        let mut now = State {
            imp: of(&state.imp),
            gold: of(&state.gold),
        };
        let mut rows: Vec<Vec<Edge>> = Vec::new();
        let mut asked = 0;
        for t in 0..ahead {
            let mut row = vec![Edge::FALSE; self.inputs.len()];
            for (k, high) in &self.resets {
                row[*k] = Edge::FALSE.flip((from + t < self.this.cfg.reset_steps) == *high);
            }
            let fixed: Vec<usize> = self.resets.iter().map(|r| r.0).collect();
            let mut seen = vec![false; row.len()];
            let taken = self.take(&mut graph, &now, &mut |g, k| {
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
        let budget = SearchBudget {
            conflicts: Some(CONFLICTS),
            work: WORK,
            rounds: 0,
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
        let mut now = Self::all_lanes(state);
        let mut wrong = Vec::new();
        for row in rows {
            let one = |_: &mut Word, k: usize| if row[k] { u64::MAX } else { 0 };
            let taken = self.take(&mut Word, &now, &mut { one });
            now = taken.next;
            wrong = taken.wrong.iter().map(|w| w & 1 == 1).collect();
        }
        (Self::lane(&now, 0), wrong)
    }

    /// Runs word `w` from reset.
    fn first_run(&self, w: u64) -> Seen {
        let reset_steps = self.this.cfg.reset_steps;
        let mut seen = Seen::default();
        // A state every few steps, at another place in each word.
        let per_word = number(STARTS) / number(usize::try_from(RUNS).unwrap_or(1));
        let every = STEPS / per_word.max(1);
        let own = u32::try_from(w * u64::from(every) / RUNS).unwrap_or(0);
        let steps = reset_steps + STEPS;
        self.run(w, self.start(w), (0, steps), &mut |t, wrong, state| {
            let Some(after) = t.checked_sub(reset_steps) else {
                return true;
            };
            let first = wrong.iter().position(|x| *x != 0);
            let place = |p: usize| (w, wrong[p].trailing_zeros(), t + 1);
            if let Some(p) = first.filter(|p| *p < self.compares)
                && after >= LATE[seen.shown.len()]
            {
                seen.shown.push(place(p));
                return seen.shown.len() < LATE.len();
            }
            if seen.split.is_none() {
                seen.split = first.map(|p| (place(p), p));
            }
            if after % every == own {
                let lane = u32::try_from(w % 64).unwrap_or(0);
                seen.starts.push(((w, lane, t), Search::lane(state, lane)));
            }
            true
        });
        seen
    }

    /// The start of the run at `place`, and the run.
    fn origin(&self, (w, lane, t): Place) -> (State<bool>, Path) {
        let start = Search::lane(&self.start(w), lane);
        let path = Path {
            imp: start.imp.clone(),
            gold: start.gold.clone(),
            steps: vec![],
        };
        (start, self.follow(path, (w, lane), (0, t)))
    }

    /// The front of a state after `path` in which point `p` differs.
    fn front(&self, state: State<bool>, path: Path, p: usize) -> Front {
        Front {
            state,
            path,
            closer: self.closer(p),
        }
    }

    fn trail(&self, path: &Path) -> Trail {
        let step = self.this.step;
        Trail {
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
            inputs: self.inputs.clone(),
            steps: path.steps.clone(),
        }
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

/// What the runs of one word showed.
#[derive(Default)]
struct Seen {
    /// The first run that shows a compared bit that differs, from each step of [`LATE`] on.
    shown: Vec<Place>,
    /// The first in which a register bit differs, with the state after it and the point.
    split: Option<(Place, usize)>,
    /// States on the way, with their place.
    starts: Vec<(Place, State<bool>)>,
}

/// Searches with the points of `list`, those that are not proved.
///
/// # Errors
/// A diagnostic of the job.
pub(super) fn search(this: &Run<'_>, list: &[Point]) -> Result<Hunt, Diagnostic> {
    let s = Search::new(this, list);
    let mut out = Hunt::default();
    if s.compares == 0 {
        return Ok(out);
    }
    let words: Vec<u64> = (0..RUNS).collect();
    this.job
        .charge(RUNS * u64::from(this.cfg.reset_steps + STEPS))?;
    let seen = try_map(&words, |_, &w| Ok(s.first_run(w)))?;
    out.runs = 64 * RUNS;
    // The shortest runs of each kind.
    for k in 0..LATE.len() {
        let mut shown: Vec<Place> = seen
            .iter()
            .filter_map(|w| w.shown.get(k))
            .copied()
            .collect();
        shown.sort_by_key(|p| (p.2, p.0));
        for p in shown.into_iter().take(FOUND / LATE.len()) {
            out.trails.push(s.trail(&s.origin(p).1));
        }
    }
    if !out.trails.is_empty() {
        return Ok(out);
    }
    // Runs with a register bit that differs: from the runs, else from the solver.
    let mut splits: Vec<(Front, usize)> = Vec::new();
    for (place, p) in seen.iter().filter_map(|k| k.split.as_ref()).take(SPLITS) {
        let (start, path) = s.origin(*place);
        let (state, _) = s.walk(&start, &path.steps);
        splits.push((s.front(state, path, *p), *p));
    }
    if splits.is_empty() {
        splits = split(&s, &seen, &mut out)?;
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
fn split(s: &Search<'_>, seen: &[Seen], out: &mut Hunt) -> Result<Vec<(Front, usize)>, Diagnostic> {
    let mut splits = Vec::new();
    // The states of one place in the runs of all words are next to each other.
    let most = seen.iter().map(|k| k.starts.len()).max().unwrap_or(0);
    let starts: Vec<&(Place, State<bool>)> = (0..most)
        .flat_map(|k| seen.iter().filter_map(move |w| w.starts.get(k)))
        .collect();
    for wave in starts.chunks(WAVE) {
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
                Some(p) if p < s.compares => out.trails.push(s.trail(&path)),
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
    for turn in 0..TURNS {
        fronts.sort_by_key(|f| (f.closer, f.path.steps.len()));
        fronts.truncate(SPLITS);
        fronts.retain(|f| f.closer > 0);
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
                out.trails.push(s.trail(&path));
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
    let tasks: Vec<(usize, u64)> = (0..fronts.len())
        .flat_map(|k| (0..MORE_RUNS).map(move |w| (k, w)))
        .collect();
    let word = |k: usize, w: u64| RUNS + w + MORE_RUNS * (k + SPLITS * turn) as u64;
    s.this
        .job
        .charge(tasks.len() as u64 * u64::from(MORE_STEPS))?;
    let seen = try_map(&tasks, |_, &(k, w)| {
        let f = &fronts[k];
        // The point, the steps to it and the lane.
        let mut best: Option<(usize, u32, u32)> = None;
        let state = Search::all_lanes(&f.state);
        s.run(
            word(k, w),
            state,
            (f.steps(), MORE_STEPS),
            &mut |t, wrong, _| {
                let end = best.map_or(f.closer, |b| s.closer(b.0));
                if let Some(p) = wrong[..end].iter().position(|x| *x != 0) {
                    best = Some((p, t + 1 - f.steps(), wrong[p].trailing_zeros()));
                }
                best.is_none_or(|b| b.0 >= s.compares)
            },
        );
        Ok(best)
    })?;
    out.runs += 64 * tasks.len() as u64;
    let mut found = Vec::new();
    for (&(k, w), best) in tasks.iter().zip(seen) {
        if let Some((_, n, lane)) = best {
            let run = (word(k, w), lane);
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
