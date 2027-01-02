//! SAT sweeping of one cone in parallel, with the proved equalities shared between the tasks.
//!
//! [`prove_shared`] decides the goals of one [`Task`] as [`prove`](crate::prove) does, but covers
//! the cone once with many small tasks, each on a solver of its own, in rounds:
//!
//! 1. The nodes that are still in question are read in a depth-first order from the goals, so
//!    the logic of one goal is together. A node goes to the task that holds the open part of its
//!    logic; a node with no open node below it goes to the task being filled; a node over open
//!    nodes of two tasks joins them while they are small, and waits for the next round otherwise
//!    (`Run::assign`). So a task sees every node below its own decided, by an earlier round or
//!    by itself, as the sweep on one solver does.
//! 2. Every task copies the logic of its nodes and of their candidates into a cone of its own,
//!    read through the merges of the rounds before, and runs the steps of the one solver sweep on
//!    it (`Pass`): hashing, local matching, the class search, its own counterexamples. A task
//!    stops after a number of conflicts and leaves the rest to the next round.
//! 3. The results are committed serially in the order of the tasks: the merges, then the
//!    structural hashing of the gates above them (`Run::settle`). Then the gates above are
//!    matched by their truth tables against the whole first side (`Run::match_first`, parallel
//!    over the gates), and the counterexamples are simulated on the whole cone and split the
//!    classes.
//!
//! A pair that the budget leaves open makes every pair over it as hard, because its logic is in
//! both sides of the question. One solver that is asked such pairs one after the other learns
//! its way through; solvers that share nothing pay the budget each time. So the nodes over an
//! open pair wait, and the open pairs, the roots of what is hard, are asked again first with a
//! doubled budget (`Run::roots`). Only then is what is still over an open pair asked, with a
//! tenth of the budget.
//!
//! The tasks depend on the cone, the options and the rounds before, never on the thread count,
//! and a task counts conflicts, never time, so the outcome is the same at any thread count.
//!
//! The first side is reduced in rounds of its own before the second side is swept. Then the
//! goals are asked in parallel, and the escalation follows the ladder of the one solver sweep
//! with one allowance for the whole cone: a wave of calls starts only when the full budget of
//! every call in it fits in what is left, and is charged with the conflicts it used.
//!
//! Classes: a node carries a 64-bit digest of its values on every pattern so far (up to
//! complement), in place of the values. Equal digests only make a candidate pair, and every pair
//! is proved, so a collision costs a query.
//!
//! Serial parts: the hashing of the whole cone at the start (one step a gate), the order from the
//! goals, the assignment of a round (one step for each node still in question) and the commit
//! (the merges and the readers of the nodes merged), and what the open goals read (`drop_unread`). They grow with the cone and take a small
//! constant for each node, against the solver calls of the tasks; the design page `equivalence`
//! has the measured share.
//!
//! Memory: about 120 bytes for each node of the cone, the values of `BATCH` words of patterns,
//! and for each thread one task: its cone, its solver and 4 bytes for each node of the whole cone
//! (a table from nodes to the nodes of the task, made once for each thread and cleared by what a
//! task touched). The counterexamples of a round take at most 64 words of 16 bytes for each leaf
//! (`Packed`); those of `WAITING` tasks for each thread wait to be put into them.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::{Mutex, PoisonError};

use craft_kernel::{Job, csr_from_pairs, map_range, sort_by_key, threads, try_map_costed};
use craft_sat::{BatSolver, Budget, Ladder, SatSolver};
use hashbrown::HashTable;

use crate::adders::{Adders, Bits, Chain, Logic, MAX_WORDS};
use crate::classes::Classes;
use crate::cone::{Cone, Lit};
use crate::copies::Copies;
use crate::hash::{Key, Shape, shape};
use crate::local::{Fanouts, Merges, local_match};
use crate::patterns::{Patterns, keyed};
use crate::proof::{Proof, Rule, Step};
use crate::rolling::WORDS;
use crate::sim::{LazySim, Sim, Values};
use crate::split::split;
use crate::sweep::{HintTable, OverOpen, Pass, first_rung, marks, second_pass_fits, take_second};
use crate::task::{
    Assignment, Cause, Goal, Hint, HintCounts, Outcome, ProveError, ProveOpts, Spent, Stats, Task,
    Verdict,
};
use crate::word::{Block, Reading};

mod alone;

use alone::Alone;
pub(crate) use alone::{keep_words, words_that_hold};

/// The carries inside a word that are asked. Each is a task of its own, and a wide word has hundreds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Carries {
    /// None.
    None,
    /// Those that an open goal still reads once the bits of their word are merged, of the words that are
    /// asked anyway. The top carry of a product that selects what is over it is one, and a word that nothing
    /// but its bits reads has none. So these cost little.
    Read,
    /// All, also those of words whose bits are merged already. A wide word can cost many times more: it is for
    /// claims that are worth much effort.
    All,
}

/// How [`prove_shared`] cuts its work. The numbers bound a task; none depends on the thread
/// count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SharedOpts {
    /// The nodes with a candidate that a task takes at most.
    pub pairs: u32,
    /// The conflicts after which a task leaves the rest of its nodes to the next round.
    pub conflicts: u64,
    /// The carries inside a word that no sweep merged and that are proved as the top bits of the
    /// words below them.
    pub carries: Carries,
    /// The conflicts that are left for hard pairs once a goal is refuted, and then what is over an open pair
    /// gets few calls. `u64::MAX` for no bound. For a caller whose goals are all needed: a refuted one says that
    /// the rest is not worth a long search.
    pub refuted: u64,
    /// Whether the first side holds a copy of logic of the second, for example as the values of undefined
    /// bits. Hashing merges the second side into the copy, and the pairs that are left are between nodes of the
    /// first. So a class of the first side is reduced also when the nodes of the second side in it are merged
    /// already. Without such a copy these calls mostly cost work that no goal needs.
    pub copied: bool,
    /// The gates of a small goal at most, on both sides together and without what is merged; 0 for none. When
    /// most gates of the first side are read by small goals only, these are asked by themselves before
    /// any pair. A design with a memory of many words has as many small goals, and on nearly
    /// every pattern no word is written: the gates of the words look alike then, and the reduction
    /// tells them apart pair by pair.
    pub small: u32,
    /// The longer calls that an open pair has before its word is asked ([`Task::words`]), each with twice the
    /// conflicts of the one before.
    pub alone: u8,
}

impl Default for SharedOpts {
    fn default() -> SharedOpts {
        SharedOpts {
            pairs: 64,
            conflicts: 20_000,
            carries: Carries::None,
            refuted: u64::MAX,
            copied: false,
            small: 0,
            alone: ROOT_RUNGS,
        }
    }
}

/// The words of patterns that are simulated at once on the whole cone.
const BATCH: u32 = 4;

/// The tasks for each thread that run before what they found is taken in. It bounds the
/// counterexamples that wait, and has no effect on the result.
const WAITING: usize = 16;

/// The members of a class that a task copies as candidates of one node: the next ones are asked
/// in a later round, when the counterexamples have split the class.
const MEMBERS: usize = 4;

/// The rounds in which a node is refuted against its candidates, at most, as the rounds of the
/// one solver sweep.
const TRIES: u8 = 8;

/// The goals that are asked together on one solver with the first budget.
const GOALS: usize = 8;

/// The pairs that a task takes at most where most calls use their whole budget.
const HARD: u32 = 8;

/// The open pairs that a task takes at most when they are asked again before what is over them.
const ROOTS: u32 = 2;

/// How often their budget is doubled then in any case: 32 times that of a call. Beyond it the
/// calls must cost less than what waits for them.
const ROOT_RUNGS: u8 = 5;

/// What `l` stands for at the end of `to`. The way to it is made shorter.
pub(crate) fn end(to: &mut [Lit], l: Lit) -> Lit {
    let mut n = l;
    loop {
        let up = to[n.node() as usize].flip(n.is_compl());
        if up == n {
            return n;
        }
        let next = to[up.node() as usize].flip(up.is_compl());
        to[n.node() as usize] = next.flip(n.is_compl());
        n = next;
    }
}

/// How often the budget of a call is doubled at most: 1024 times that of a first call. What stays open
/// then does not take the whole allowance of a cone with many goals.
const MAX_RUNG: u8 = 10;

/// The conflicts for the nodes over open pairs, and those for the open goals, once a goal is refuted and
/// [`SharedOpts::refuted`] bounds the search, in budgets of a call.
const REFUTED_REST: u64 = 256;

/// The gates that are not merged between a new merge and a gate that is matched again by its
/// truth table. A library cell is a few gates deep.
const ABOVE: usize = 4;

/// The leaves with a value in the words of counterexamples that are kept for the search for adders:
/// 16 MiB.
const SHOWN: usize = 1 << 20;

/// The part of the budget of a call that the first sweep has.
const LOW: u64 = 10;

/// The nodes over open pairs that are taken into the search for words. A bound on the cost of the
/// search where most of a design waits: a multiply-add of 53 bits has 60000 gates.
const NEAR: usize = 1 << 16;

/// The nodes for each open pair, when there are many pairs. A design with many equal units has as many pairs
/// in each, and the top bits of a word are some levels over its first open pair.
const NEAR_PAIR: usize = 64;

/// The open pairs for each word of a round, when there are many pairs: a multiply-add of 24 bits has 28 for
/// its three words.
const WORD_PAIRS: usize = 8;

/// The nodes of the first side with the values of one of them that are taken too: the top bit of a
/// product agrees with several nodes on nearly every pattern.
const ALIKE: usize = 8;

/// The part of the work of the question so far that open pairs may take before words are looked for. What the job
/// did for other questions does not count.
const CHEAP: u64 = 8;

/// The steps that one word gives at least for another round.
const WORTH: usize = 4;

/// The rounds of the search for words, at most.
const WORD_ROUNDS: usize = 8;

/// How often the words are searched again after the open pairs got more effort, at most.
const WORD_TURNS: usize = 4;

/// The tasks that a wave of goals makes at least, when it has as many goals.
const TASKS: usize = 32;

/// The small goals that are asked on one solver ([`SharedOpts::small`]), and those that are asked at once. A
/// refuted goal has a value for each leaf of the cone, and one wrong gate can be in all words of a memory. After
/// each wave the patterns that showed its failures refute the goals that fail with them, and these
/// share the values.
const SMALL_GOALS: usize = 64;
const SMALL_WAVE: usize = 1 << 13;

/// The part of the allowance that goals may take by their products ([`split`]).
const PRODUCTS_PART: u64 = 4;

/// The conflicts that one goal may take there, in budgets of a call.
const PRODUCTS_CALLS: u64 = 64;

/// The open goals that are looked at for it, at most, and the gates that one may still read. The search for the
/// smallest goals has no share in the allowance.
const PRODUCTS_GOALS: usize = 256;
const PRODUCTS_GATES: usize = 1 << 16;

/// The goals of a wave with the first budget.
const WAVE_GOALS: usize = 1024;

/// The calls of the escalation that run at once, at most.
const WAVE: u64 = 256;

/// The solver refutations against the constant after which its class is no longer probed, for the
/// whole run, and for one task.
const CONST0_MISS_LIMIT: u32 = 128;
const CONST0_MISS_TASK: u32 = 16;

/// The label of a node over open nodes of more than one task.
const WAITS: u32 = u32::MAX;

/// What a round asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The hints of the nodes of the second side.
    Hints,
    /// The nodes of the first side against earlier ones.
    Reduce,
    /// The nodes of the second side against the first.
    Sweep,
}

/// The step that a round of `kind` belongs to. With `more` its calls have more than the budget of a call.
fn spent(kind: Kind, over: OverOpen, more: bool) -> Spent {
    match (kind, over) {
        (Kind::Hints, _) => Spent::Hints,
        (Kind::Reduce, _) => Spent::Reduce,
        (Kind::Sweep, OverOpen::Tenth) => Spent::Waiting,
        (Kind::Sweep, OverOpen::Leave) if more => Spent::Roots,
        (Kind::Sweep, OverOpen::Ask) if more => Spent::Again,
        (Kind::Sweep, _) => Spent::Sweep,
    }
}

/// The effort of the rounds of a sweep.
#[derive(Clone, Copy, Debug)]
struct Effort {
    /// The conflicts of a call.
    budget: Budget,
    /// The rung of the escalation: how often the budget was doubled.
    rung: u8,
    /// What becomes of the nodes over a node whose pair is open.
    over: OverOpen,
}

/// The nodes of one task, ascending, and which of them have a candidate.
struct Part {
    nodes: Vec<(u32, bool)>,
    pairs: u32,
}

/// An open goal, for the order in which the goals are asked by their products.
struct Waits {
    goal: usize,
    /// The gates of the second side that it reads and that are not merged into the first.
    gates: usize,
    /// The first open pair under it, which is over no other one.
    over: u32,
}

/// What a task found. Every literal is of the whole cone.
#[derive(Default)]
struct Found {
    proof: Proof,
    /// The pairs that the budget left open.
    open: Vec<u32>,
    /// The nodes that every candidate was refuted for.
    refuted: Vec<u32>,
    /// The nodes that were not asked, for want of conflicts.
    left: Vec<u32>,
    /// Words of counterexamples, at most [`WORDS`].
    words: Vec<Word>,
    verdicts: Vec<Verdict>,
    hints: HintCounts,
    merged: u32,
    hashed: u32,
    const0: u32,
    exhausted: bool,
    conflicts: u64,
}

/// A word of counterexamples: leaves of the whole cone with their values.
pub(crate) type Word = Vec<(u32, u64)>;

/// The digests of some nodes, to leave out most of the others with one read: a bit for each, by its low bits.
/// A round with few nodes in question looks at no class of another one, and the order of the whole first side
/// and the search in it cost more than its calls.
struct Digests {
    bits: Vec<u64>,
}

impl Digests {
    /// Some `count` digests.
    fn new(digests: impl Iterator<Item = u64>, count: usize) -> Digests {
        // 8 to 16 bits for each: one in eight of the others at most is not left out.
        let mut bits = vec![0; (count / 8).next_power_of_two()];
        for d in digests {
            let (at, bit) = Digests::place(&bits, d);
            bits[at] |= bit;
        }
        Digests { bits }
    }

    /// Every digest.
    fn all() -> Digests {
        let bits = vec![u64::MAX];
        Digests { bits }
    }

    fn place(bits: &[u64], d: u64) -> (usize, u64) {
        let at = usize::try_from(d >> 6).unwrap_or(0) & (bits.len() - 1);
        (at, 1 << (d & 63))
    }

    /// Whether `d` can be one of them: always when it is.
    fn may_have(&self, d: u64) -> bool {
        let (at, bit) = Digests::place(&self.bits, d);
        self.bits[at] & bit != 0
    }
}

/// The nodes of the first side that one task looks through for the members of classes.
const BLOCK: usize = 1 << 16;

/// The words of counterexamples of a round. Words of tasks that read no leaf in common are put
/// into one. It holds [`WORDS`] words at most; what is dropped only leaves a pair that a task
/// refuted a candidate once more, and [`TRIES`] bounds that.
#[derive(Default)]
struct Packed {
    words: Vec<Word>,
    /// Per leaf, the words that give it a value, by bit.
    used: Vec<u64>,
}

impl Packed {
    fn add(&mut self, w: Word) {
        let end = w.iter().map(|&(i, _)| i as usize + 1).max().unwrap_or(0);
        if self.used.len() < end {
            self.used.resize(end, 0);
        }
        let taken = w.iter().fold(0, |m, &(i, _)| m | self.used[i as usize]);
        let at = taken.trailing_ones() as usize;
        if at >= WORDS {
            return;
        }
        for &(i, _) in &w {
            self.used[i as usize] |= 1 << at;
        }
        if at < self.words.len() {
            self.words[at].extend(w);
        } else {
            self.words.push(w);
        }
    }
}

/// The tables from nodes of the whole cone to the nodes of a task, clear, one for each thread
/// that asked at once.
type Tables = Mutex<Vec<Vec<u32>>>;

/// The logic of some literals, read through merges, as a cone of its own.
pub(crate) struct Copied {
    pub(crate) cone: Cone,
    /// Per node of the cone, the node of the whole cone.
    pub(crate) from: Vec<u32>,
    /// Per leaf of the cone, the leaf of the whole cone.
    leaves: Vec<u32>,
}

impl Copied {
    /// Copies the logic of `roots` from `cone`, each literal read through `canon`. `at` is a clear
    /// table of the nodes of `cone`; it holds the copy of each node afterwards ([`Copied::clear`]).
    pub(crate) fn new(
        cone: &Cone,
        canon: impl Fn(Lit) -> Lit,
        roots: impl Iterator<Item = u32>,
        at: &mut Vec<u32>,
    ) -> Copied {
        at.resize(cone.len(), 0);
        let mut from: Vec<u32> = vec![0];
        let mut stack: Vec<u32> = roots.map(|n| canon(Lit::new(n, false)).node()).collect();
        while let Some(n) = stack.pop() {
            if n == 0 || at[n as usize] != 0 {
                continue;
            }
            at[n as usize] = 1;
            from.push(n);
            if cone.is_gate(n) {
                stack.extend(cone.fanins(n).map(|f| canon(f).node()));
            }
        }
        // The nodes keep their order, so an earlier node stays an earlier node.
        from.sort_unstable();
        let leaves: Vec<u32> = from.iter().filter_map(|&n| cone.leaf_of(n)).collect();
        let mut out = Cone::new(u32::try_from(leaves.len()).unwrap_or(u32::MAX), from.len());
        let mut leaf = 0u32;
        for &n in &from[1..] {
            if n >= cone.split() {
                out.second_side();
            }
            let l = if cone.is_gate(n) {
                let [a, b] = cone.fanins(n).map(|f| {
                    let c = canon(f);
                    Lit::new(at[c.node() as usize], c.is_compl())
                });
                if cone.is_xor(n) {
                    out.xor(a, b)
                } else {
                    out.and(a, b)
                }
            } else {
                leaf += 1;
                out.leaf(leaf - 1)
            };
            // A copy has no more nodes than the cone, its leaves come first and its fanins too.
            at[n as usize] = l.map_or(0, Lit::node);
        }
        out.second_side();
        Copied {
            cone: out,
            from,
            leaves,
        }
    }

    /// Clears what the copy wrote in the table.
    pub(crate) fn clear(&self, at: &mut [u32]) {
        for &n in &self.from {
            at[n as usize] = 0;
        }
    }

    /// A proof over the copy as one over the whole cone. A gate of the copy reads the literals
    /// that the fanins of its gate of the whole cone stand for.
    fn proof(&self, proof: Proof) -> Proof {
        proof.map(|n| self.from[n as usize])
    }

    /// The assignment `v` of the leaves of the copy for a cone of `leaves` leaves. The others are
    /// 0: the logic does not read them.
    pub(crate) fn assignment(&self, v: &Assignment, leaves: u32) -> Assignment {
        let mut out = vec![false; leaves as usize];
        for (&i, x) in self.leaves.iter().zip(v.iter()) {
            out[i as usize] = x;
        }
        out.into_iter().collect()
    }
}

/// `SplitMix64`-mixed digest of one more word.
fn digest(h: u64, w: u64) -> u64 {
    craft_sim::mix(h ^ w).wrapping_add(craft_sim::GOLDEN)
}

/// A key in one word: a literal is below 2^31.
fn packed((xor, x, y): Key) -> u64 {
    u64::from(xor) << 63 | u64::from(x.raw()) << 32 | u64::from(y.raw())
}

/// The state of the whole cone between the rounds.
struct Run<'a> {
    cone: &'a Cone,
    goals: &'a [Goal],
    opts: &'a ProveOpts,
    shared: &'a SharedOpts,
    job: &'a Job,
    /// The work of the job before this question.
    before: u64,
    /// Whether this is one word of a larger question ([`Alone`]).
    is_word: bool,
    /// The logic of the goals.
    mark: Vec<bool>,
    /// The literal that each node stands for, itself when it is not replaced; never a replaced
    /// node.
    to: Vec<Lit>,
    /// The nodes replaced by each node, as lists: the last of the list, and the next of each.
    last: Vec<u32>,
    next: Vec<u32>,
    /// Per gate of the second side, whether it was merged by structural hashing.
    by_hash: Vec<bool>,
    /// The nodes replaced since the gates above them were matched.
    fresh: Vec<u32>,
    /// The fanouts of the first side that local matching follows, once that side is reduced.
    fanouts: Fanouts,
    /// The gates that read each node, as the cone was given.
    readers: craft_kernel::Csr<u32>,
    /// The gates by kind and fanins, read through the merges. It is only looked up, never walked.
    table: HashTable<(u64, Lit)>,
    /// The digest of the values of each node, complemented when `flip` is set.
    digest: Vec<u64>,
    flip: Vec<bool>,
    /// Per node, the rounds in which it was refuted; [`TRIES`] for one that is not asked again.
    tries: Vec<u8>,
    /// Per node, whether the budget left its pair open, and the rung of the escalation that did.
    open: Vec<bool>,
    rung: Vec<u8>,
    /// The task of the open logic of each node: 0 for none, [`WAITS`], or the number plus one.
    label: Vec<u32>,
    /// The nodes in question that no open goal reads for now.
    unread: Vec<u32>,
    sim: Sim<'a>,
    /// The words of patterns so far, which name the random ones.
    words: u64,
    /// Word 0 of the first patterns, from which every task starts its counterexamples.
    first: Vec<u64>,
    /// Words of counterexamples, for the search for adders ([`SHOWN`]).
    shown: Vec<Word>,
    verdicts: Vec<Verdict>,
    proof: Proof,
    /// The steps of the proof by the hashing before the sweep.
    by_structure: u32,
    stats: Stats,
    const0: u32,
    tables: Tables,
}

/// Which merges the search for words reads the nodes through.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ReadAs {
    /// All.
    Merged,
    /// All but those of nodes of one side that are equal by a proof only ([`Run::apart`]). The proof
    /// reads all.
    Apart,
    /// Those of the hashing before the sweep, in the proof too. An adder whose input is merged with a
    /// node of the other side has none of its own logic there, so nothing shows the adder then.
    Given,
}

/// Decides the goals of `task` with the proved equalities shared between parallel tasks (the
/// module describes how). The answer is the same at any thread count. It is as exact as that of
/// [`prove`](crate::prove), but the two merge other pairs, so near the budget they can leave
/// other goals open.
///
/// The allowance [`ProveOpts::escalation`] is one for the whole cone. A caller with
/// [`Task::stop_at_open`] gets the goals asked together, not one by one: nothing after the first
/// ask is run when one of them stays open.
///
/// # Errors
/// [`ProveError`]. The work of the tasks is charged to `job` in the order of the tasks.
///
/// # Panics
/// Panics when a goal or a hint names a node that is not in the cone.
pub fn prove_shared(
    task: &Task<'_>,
    shared: &SharedOpts,
    job: &Job,
) -> Result<Outcome, ProveError> {
    prove_shared_so_far(task, shared, job).map_err(|e| e.why)
}

/// Why [`prove_shared_so_far`] stopped, and what was decided before.
#[derive(Clone, Debug)]
pub struct Stopped {
    /// Why.
    pub why: ProveError,
    /// The verdict on each goal at the stop. It depends on when the job was cancelled, so it is for a
    /// report and no result; the proof of a proved goal is lost.
    pub verdicts: Vec<Verdict>,
}

/// [`prove_shared`] that says at a stop which goals were decided.
///
/// # Errors
/// [`Stopped`], with the errors of [`prove_shared`].
///
/// # Panics
/// As [`prove_shared`].
pub fn prove_shared_so_far(
    task: &Task<'_>,
    shared: &SharedOpts,
    job: &Job,
) -> Result<Outcome, Stopped> {
    let all = |t: &Task<'_>| prove_all(t, shared, job);
    match Copies::find(task) {
        Some(copies) => copies.ask(task, job, all),
        None => all(task),
    }
}

/// Decides the goals of `task`, each by a search.
fn prove_all(task: &Task<'_>, shared: &SharedOpts, job: &Job) -> Result<Outcome, Stopped> {
    let mut left = task.opts.escalation;
    let none = || vec![Verdict::Open(Cause::NotAsked); task.goals.len()];
    let stopped = |verdicts| move |why: ProveError| Stopped { why, verdicts };
    let mut out = Run::new(task, shared, job)
        .map_err(stopped(none()))?
        .all(task, &mut left)?;
    let still: Vec<usize> = (0..task.goals.len())
        .filter(|&k| out.verdicts[k].is_open())
        .collect();
    if out.stats.stopped || !task.opts.local || still.is_empty() {
        return Ok(out);
    }
    let is_refuted = |v: &Verdict| matches!(v, Verdict::Refuted(_));
    if shared.refuted < u64::MAX && out.verdicts.iter().any(is_refuted) {
        return Ok(out);
    }
    if !second_pass_fits(task.opts, left) {
        out.stats.second_skipped = 1;
        return Ok(out);
    }
    // The second pass, on the logic of the goals still open only.
    let plain = ProveOpts {
        local: false,
        members: 1,
        ..*task.opts
    };
    let mut at = Vec::new();
    let roots = still.iter().flat_map(|&k| task.goals[k].lits());
    let copy = Copied::new(task.cone, |l| l, roots.map(Lit::node), &mut at);
    let lit = |l: Lit| Lit::new(at[l.node() as usize], l.is_compl());
    let goals: Vec<Goal> = still.iter().map(|&k| task.goals[k].map(lit)).collect();
    drop(at);
    let again = Task {
        cone: &copy.cone,
        goals: &goals,
        hints: &[],
        opts: &plain,
        stop_at_open: false,
        words: &[],
    };
    let second = Run::new(&again, shared, job).map_err(stopped(out.verdicts.clone()))?;
    let second = second.all(&again, &mut left);
    let second = second.map_err(|e| stopped(out.verdicts.clone())(e.why))?;
    // The verdicts of the goals that were not asked again are passed: they are not open.
    let mut verdicts = vec![Verdict::Open(Cause::NotAsked); task.goals.len()];
    for (&k, v) in still.iter().zip(second.verdicts) {
        verdicts[k] = match v {
            Verdict::Refuted(v) => Verdict::Refuted(copy.assignment(&v, task.cone.leaves())),
            v => v,
        };
    }
    take_second(
        &mut out,
        Outcome {
            verdicts,
            proof: copy.proof(second.proof),
            stats: second.stats,
        },
    );
    Ok(out)
}

/// Whether each goal holds, a goal on a cone of its own, by one call with the budget of a call and nothing else. So
/// a checker can answer it with one call too.
pub(crate) fn prove_directly(
    goals: &[(&Copied, Goal)],
    (opts, job): (&ProveOpts, &Job),
) -> Result<Vec<bool>, ProveError> {
    let one = |_: usize, (copy, goal): &(&Copied, Goal)| {
        let mut solver = BatSolver::new();
        let child = job.child(job.remaining());
        let mark = vec![true; copy.cone.len()];
        let sim = LazySim::new(&copy.cone);
        let first = vec![0; copy.leaves.len()];
        let limits = (u64::MAX, CONST0_MISS_TASK);
        let with = (opts, &*mark, &sim);
        let mut p = Pass::part(&copy.cone, with, first, (&mut solver, &child), limits);
        let v = p.decide(*goal, opts.budget, true);
        Ok((v, child.progress().done))
    };
    let mut out = Vec::with_capacity(goals.len());
    for (v, work) in craft_kernel::try_map(goals, one)? {
        job.charge(work)?;
        out.push(matches!(v?, Verdict::Proved { .. }));
    }
    Ok(out)
}

impl Merges for Run<'_> {
    fn first(&self, l: Lit) -> Lit {
        self.canon(l)
    }

    fn in_first(&self, n: u32) -> Option<Lit> {
        let c = self.canon(Lit::new(n, false));
        (c.node() < self.cone.split()).then_some(c)
    }

    fn hashed(&self, n: u32) -> bool {
        self.by_hash[n as usize]
    }
}

impl<'a> Run<'a> {
    fn new(task: &Task<'a>, shared: &'a SharedOpts, job: &'a Job) -> Result<Run<'a>, ProveError> {
        let cone = task.cone;
        let n = cone.len();
        let mark = marks(cone, task.goals.iter().map(|g| g.lits()));
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        for g in (1..cone.end()).filter(|&g| mark[g as usize] && cone.is_gate(g)) {
            pairs.extend(cone.fanins(g).map(|f| (f.node(), g)));
        }
        Ok(Run {
            cone,
            goals: task.goals,
            opts: task.opts,
            shared,
            job,
            before: job.progress().done,
            is_word: false,
            mark,
            to: (0..cone.end()).map(|n| Lit::new(n, false)).collect(),
            last: (0..cone.end()).collect(),
            next: vec![0; n],
            by_hash: vec![false; n],
            fresh: Vec::new(),
            fanouts: Fanouts::empty(),
            readers: csr_from_pairs(n, &pairs)?,
            table: HashTable::new(),
            digest: vec![0; n],
            flip: vec![false; n],
            tries: vec![0; n],
            open: vec![false; n],
            rung: vec![0; n],
            label: vec![0; n],
            unread: Vec::new(),
            sim: Sim::new(cone)?,
            words: 0,
            first: Vec::new(),
            shown: Vec::new(),
            verdicts: vec![Verdict::Open(Cause::NotAsked); task.goals.len()],
            proof: Proof::default(),
            by_structure: 0,
            stats: Stats::default(),
            const0: 0,
            tables: Tables::default(),
        })
    }

    fn canon(&self, l: Lit) -> Lit {
        self.to[l.node() as usize].flip(l.is_compl())
    }

    fn is_replaced(&self, n: u32) -> bool {
        self.to[n as usize].node() != n
    }

    /// The whole run: hashing, the hints, the reduction, the sweep, the goals and the escalation.
    fn all(mut self, task: &Task<'_>, left: &mut u64) -> Result<Outcome, Stopped> {
        if let Err(why) = self.decide(task, left) {
            // A goal can be decided by the merges since the goals were looked at.
            self.settle_goals();
            let verdicts = self.verdicts;
            return Err(Stopped { why, verdicts });
        }
        let steps = self.proof.len();
        for v in &mut self.verdicts {
            if let Verdict::Proved { steps: s } = v {
                *s = steps;
            }
        }
        Ok(Outcome {
            verdicts: self.verdicts,
            proof: self.proof,
            stats: self.stats,
        })
    }

    fn decide(&mut self, task: &Task<'_>, left: &mut u64) -> Result<(), ProveError> {
        let mut above = BinaryHeap::new();
        for n in 1..self.cone.end() {
            if self.mark[n as usize] && self.cone.is_gate(n) {
                self.hash_gate(n, &mut above);
                // The gates above are still to come.
                above.clear();
            }
        }
        self.by_structure = self.proof.len();
        self.first_patterns()?;
        self.settle_goals();
        if self.any_open() {
            let mut live = self.order(false);
            if !task.hints.is_empty() {
                self.hints(task.hints, &mut live)?;
            }
        }
        self.small_goals()?;
        if self.any_open() {
            if self.opts.local {
                let mut first = self.order(true);
                let effort = Effort {
                    budget: self.opts.budget,
                    rung: 0,
                    over: OverOpen::Ask,
                };
                self.rounds(Kind::Reduce, &mut first, effort, None)?;
                self.fanouts = Fanouts::new(self.cone, &self.mark, &*self);
                self.fresh.clear();
                let all = self.cone.split()..self.cone.end();
                let gates = all.filter(|&n| {
                    self.mark[n as usize] && self.cone.is_gate(n) && !self.is_replaced(n)
                });
                self.match_first(gates.collect());
            }
            let mut live = self.order(false);
            // First everything whose logic is decided. The pairs that stay open are the roots of
            // what is hard; the nodes over them wait while the roots get more effort.
            let base = Effort {
                budget: self.opts.budget,
                rung: 0,
                over: OverOpen::Leave,
            };
            if self.opts.local {
                // Most pairs need a few conflicts. A small budget first merges them all before a
                // call is made that another merge would have made easy.
                let low = Effort {
                    budget: self.low(),
                    ..base
                };
                self.stats.rounds += self.rounds(Kind::Sweep, &mut live, low, None)?;
                self.ask_all_again(&live);
            }
            self.stats.rounds += self.rounds(Kind::Sweep, &mut live, base, None)?;
            self.stats.spots[0] = node(self.open_pairs(&live));
            if self.is_short() {
                *left = self.shared.refuted.min(*left);
            }
            let mut alone = Alone::new(task);
            if self.opts.local && !task.stop_at_open {
                // A few hard pairs are tried with more conflicts first, as long as that is cheap
                // for this cone. Many, or ones that stay open, can be bits of words.
                let cheap = (self.job.progress().done - self.before) / CHEAP;
                let keep = *left / 2;
                self.stats.rounds +=
                    self.roots(&mut live, base, (left, keep), cheap, &mut alone)?;
                self.stats.rounds += self.words(&mut live, base)?;
            }
            if !task.stop_at_open {
                if self.is_short() {
                    *left = self.shared.refuted.min(*left);
                }
                // Half of the allowance is for the goals, whatever the turns below use.
                let keep = *left / 2;
                self.stats.rounds +=
                    self.roots(&mut live, base, (left, keep), u64::MAX, &mut alone)?;
                // The roots merge more of what is near a word, and a pair that is still open can be a bit of one.
                let mut turns = if self.opts.local { WORD_TURNS } else { 0 };
                while turns > 0 && self.open_pairs(&live) > 0 {
                    turns -= 1;
                    let before = self.proof.len();
                    self.stats.rounds += self.words(&mut live, base)?;
                    if self.proof.len() == before {
                        break;
                    }
                    self.stats.rounds +=
                        self.roots(&mut live, base, (left, keep), u64::MAX, &mut alone)?;
                }
            }
            self.stats.spots[1] = node(self.open_pairs(&live));
            if self.is_word {
                // What waits, and the rest of the goals, are for the question that has the word.
                self.settle_goals();
                return Ok(());
            }
            let rest = Effort {
                over: OverOpen::Tenth,
                ..base
            };
            // A wrong pair makes most of what is over it wrong too, one call for each node.
            let mut few = Ladder::new(first_rung(self.opts), REFUTED_REST * first_rung(self.opts));
            let few = self.is_short().then_some(&mut few);
            self.stats.rounds += self.rounds(Kind::Sweep, &mut live, rest, few)?;
            self.settle_goals();
        }
        self.ask_goals(task.stop_at_open, left)
    }

    fn any_open(&self) -> bool {
        self.verdicts.iter().any(Verdict::is_open)
    }

    /// Whether a goal is refuted and the caller wants no long search then.
    fn is_short(&self) -> bool {
        let is_refuted = |v: &Verdict| matches!(v, Verdict::Refuted(_));
        self.shared.refuted < u64::MAX && self.verdicts.iter().any(is_refuted)
    }

    /// Proves the open goals that the merges decide.
    fn settle_goals(&mut self) {
        for k in 0..self.goals.len() {
            if self.verdicts[k].is_open() && self.holds(self.goals[k]) {
                self.verdicts[k] = Verdict::Proved { steps: 0 };
            }
        }
    }

    fn holds(&self, g: Goal) -> bool {
        match g {
            Goal::Equal(a, b) => self.canon(a) == self.canon(b),
            Goal::BothZero(a, b) => [a, b].iter().all(|&l| self.canon(l) == Lit::FALSE),
        }
    }

    // ------------------------------------------------------------------ merges and hashing

    /// Makes the literals `a` and `b`, which are proved equal, one: the later node is replaced by
    /// the earlier. The gates that read what was replaced go to `heap`.
    fn join(&mut self, a: Lit, b: Lit, heap: &mut BinaryHeap<Reverse<u32>>) {
        let (a, b) = (self.canon(a), self.canon(b));
        if a.node() == b.node() {
            debug_assert_eq!(a, b, "a node is proved equal to its complement");
            return;
        }
        let (hi, lo) = if a.node() > b.node() { (a, b) } else { (b, a) };
        let to = lo.flip(hi.is_compl());
        self.fresh.push(hi.node());
        // `hi` and every node that it stands for.
        let mut n = hi.node();
        loop {
            let c = self.to[n as usize].is_compl();
            self.to[n as usize] = to.flip(c);
            heap.extend(self.readers.row(n as usize).iter().map(|&g| Reverse(g)));
            if self.next[n as usize] == 0 {
                break;
            }
            n = self.next[n as usize];
        }
        let l = self.last[lo.node() as usize];
        self.next[l as usize] = hi.node();
        self.last[lo.node() as usize] = self.last[hi.node() as usize];
    }

    /// Hashes the gates of `heap`, the earliest first, and the gates above every merge that this
    /// makes.
    fn settle(&mut self, mut heap: BinaryHeap<Reverse<u32>>) {
        while let Some(Reverse(n)) = heap.pop() {
            while heap.peek() == Some(&Reverse(n)) {
                heap.pop();
            }
            if !self.is_replaced(n) {
                self.hash_gate(n, &mut heap);
            }
        }
    }

    /// Merges gate `n` with the literal of the same structure, or enters it in the table.
    fn hash_gate(&mut self, n: u32, heap: &mut BinaryHeap<Reverse<u32>>) {
        let me = Lit::new(n, false);
        let [f, g] = self.cone.fanins(n);
        let (entry, gate) = match shape(self.cone.is_xor(n), self.canon(f), self.canon(g)) {
            Shape::Same(l) => (l, 0),
            Shape::Key(key, c) => {
                let k = packed(key);
                let same = |e: &(u64, Lit)| e.0 == k;
                let hash = |e: &(u64, Lit)| craft_sim::mix(e.0);
                let e = self.table.entry(craft_sim::mix(k), same, hash);
                let l = e.or_insert((k, me.flip(c))).get().1;
                (l.flip(c), l.node())
            }
        };
        let same = self.canon(entry);
        if same == me {
            return;
        }
        // The later node is merged. When that is the gate of the entry (or what it stands for),
        // the step is about the gate of the entry: it has the structure, and `n` is before it.
        let (a, b, by) = if same.node() > n {
            (entry, me, n)
        } else {
            (me, same, gate)
        };
        self.proof.push(a, b, Rule::Hash(by));
        self.stats.hashed += 1;
        self.by_hash[a.node() as usize] = true;
        self.join(a, b, heap);
    }

    /// Merges the gates of `seeds`, gates of the second side, that [`local_match`] finds a literal
    /// of the first side for, then the gates above every merge, until it finds none. Each pass
    /// reads the merges of the passes before, in parallel over the gates, and is committed in
    /// their order.
    ///
    /// The match that a task tries on its own cone sees only the candidates that it copied. This
    /// one sees the whole first side: where many nodes have equal values on every pattern, the
    /// partner of a gate is found by its place in the logic and not by its class.
    fn match_first(&mut self, mut seeds: Vec<u32>) {
        while !seeds.is_empty() {
            let found = map_range(seeds.len(), |i| {
                local_match(self.cone, self, &self.fanouts, seeds[i])
            });
            let mut heap = BinaryHeap::new();
            for (&n, l) in seeds.iter().zip(found) {
                if let Some((l, cut)) = l {
                    let a = Lit::new(n, false);
                    self.proof.push_table(a, l, cut);
                    self.stats.merged += 1;
                    self.join(a, l, &mut heap);
                }
            }
            self.settle(heap);
            seeds = self.above();
        }
    }

    /// The gates of the second side that are not merged and read a node replaced since the last
    /// call, through at most [`ABOVE`] gates that are not merged, in order.
    fn above(&mut self) -> Vec<u32> {
        let split = self.cone.split();
        let mut out: Vec<u32> = Vec::new();
        let mut from = std::mem::take(&mut self.fresh);
        for _ in 0..ABOVE {
            let mut next: Vec<u32> = Vec::new();
            for &n in &from {
                let reads = self.readers.row(n as usize).iter().copied();
                next.extend(reads.filter(|&g| g >= split && !self.is_replaced(g)));
            }
            next.sort_unstable();
            next.dedup();
            out.extend(&next);
            from = next;
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    // ------------------------------------------------------------------ patterns

    /// Simulates `words` more words of patterns on the whole cone: `fixed[w]` gives some leaves of
    /// word `w` a value, and the others are random. Every digest takes the words in, and an open
    /// goal that they refute is refuted. `values` is the memory of the values between two calls.
    fn simulate(
        &mut self,
        words: u32,
        fixed: &[Vec<(u32, u64)>],
        values: &mut Option<Values>,
    ) -> Result<(), ProveError> {
        let leaves = self.cone.leaves();
        let base = self.words;
        self.words += u64::from(words);
        // One stream for each leaf; the block of a word is part of the seed.
        let mut pats: Patterns = keyed(
            craft_sim::mix(self.opts.seed ^ base),
            (0..leaves).map(u64::from),
            words,
        );
        for (w, leaves) in fixed.iter().enumerate() {
            for &(i, x) in leaves {
                pats.row_mut(i)[w] = x;
            }
        }
        if base == 0 {
            self.first = (0..leaves).map(|i| pats.row(i)[0]).collect();
        }
        let v = self.sim.run_in(&pats, values.take())?;
        let n = self.cone.len();
        if base == 0 {
            self.flip = map_range(n, |k| v.node(node(k))[0] & 1 == 1);
        }
        let (old, flip) = (&self.digest, &self.flip);
        self.digest = map_range(n, |k| {
            let m = if flip[k] { u64::MAX } else { 0 };
            v.node(node(k))
                .iter()
                .fold(old[k], |h, &w| digest(h, w ^ m))
        });
        // The goals that fail under one pattern share its values.
        let mut shown: BTreeMap<u32, Assignment> = BTreeMap::new();
        for (g, d) in self.goals.iter().zip(&mut self.verdicts) {
            if let Goal::Equal(a, b) = *g
                && d.is_open()
                && let Some(p) = v.first_difference(a, b)
            {
                let of = || (0..leaves).map(|i| pats.bit(i, p)).collect();
                *d = Verdict::Refuted(shown.entry(p).or_insert_with(of).clone());
            }
        }
        *values = Some(v);
        Ok(())
    }

    /// Simulates the random patterns that the run starts with.
    fn first_patterns(&mut self) -> Result<(), ProveError> {
        let all = self.opts.sim_words.max(1);
        let mut at = 0;
        let mut values = None;
        while at < all {
            let w = BATCH.min(all - at);
            self.simulate(w, &[], &mut values)?;
            at += w;
        }
        Ok(())
    }

    /// Splits the classes by the counterexamples of a round.
    fn refine(&mut self, words: &Packed) -> Result<(), ProveError> {
        for w in &words.words {
            if self.shown.iter().map(Vec::len).sum::<usize>() + w.len() <= SHOWN {
                self.shown.push(w.clone());
            }
        }
        let mut values = None;
        for c in words.words.chunks(BATCH as usize) {
            self.simulate(u32::try_from(c.len()).unwrap_or(BATCH), c, &mut values)?;
        }
        Ok(())
    }

    // ------------------------------------------------------------------ rounds

    /// The gates of one side in the logic of the goals that are still open, in a depth-first order
    /// from them, fanins first.
    fn order(&self, first: bool) -> Vec<u32> {
        let split = self.cone.split();
        let mut seen = vec![false; self.cone.len()];
        let mut out = Vec::new();
        let open = self.goals.iter().zip(&self.verdicts);
        for (g, _) in open.filter(|(_, v)| v.is_open()) {
            for l in g.lits() {
                let mut stack = vec![(l.node(), false)];
                while let Some((n, done)) = stack.pop() {
                    if done {
                        out.push(n);
                        continue;
                    }
                    if seen[n as usize] || !self.cone.is_gate(n) || (n < split) != first {
                        continue;
                    }
                    seen[n as usize] = true;
                    stack.push((n, true));
                    let [a, b] = self.cone.fanins(n);
                    stack.push((b.node(), false));
                    stack.push((a.node(), false));
                }
            }
        }
        out
    }

    /// The nodes of the first side that are not replaced, by digest and then in order, with the constant: the
    /// members of the classes of `asked`.
    fn members(&self, asked: &Digests) -> Vec<(u64, u32)> {
        let is = |n: u32| self.mark[n as usize] && !self.is_replaced(n);
        let parts = map_range((self.cone.split() as usize).div_ceil(BLOCK), |b| {
            let from = node(b * BLOCK);
            let to = self.cone.split().min(from.saturating_add(node(BLOCK)));
            let own = (from..to).map(|n| (self.digest[n as usize], n));
            own.filter(|&(d, n)| n == 0 || asked.may_have(d) && is(n))
                .collect::<Vec<(u64, u32)>>()
        });
        let mut v = parts.concat();
        sort_by_key(&mut v, |e| *e);
        v
    }

    /// Runs rounds until no node of `live` has a candidate. With `ladder` the calls of a round are
    /// limited by the allowance and charged to it, and the rounds stop when a call does not fit.
    /// Gives the number of rounds.
    fn rounds(
        &mut self,
        kind: Kind,
        live: &mut Vec<u32>,
        effort: Effort,
        mut ladder: Option<&mut Ladder>,
    ) -> Result<u32, ProveError> {
        let mut rounds = 0;
        let hints = HintTable::of_rows(Vec::new());
        let tries = match ladder {
            Some(_) => 1,
            None => MEMBERS.min(self.opts.members.max(1) as usize),
        };
        // Whether the calls are long, so that a few of them make a task: in the escalation, and
        // after a round that left more pairs open than it merged.
        let mut hard = ladder.is_some();
        let step = spent(kind, effort.over, ladder.is_some());
        loop {
            let digests = Digests::new(live.iter().map(|&n| self.digest[n as usize]), live.len());
            let members = self.members(&digests);
            // The class of each live node, as the place of its first member.
            let zero = self.digest[0];
            let probe0 = kind == Kind::Sweep && self.const0 < CONST0_MISS_LIMIT;
            let class: Vec<Option<u32>> = {
                let (s, live) = (&*self, &*live);
                map_range(live.len(), |i| {
                    let n = live[i];
                    let d = s.digest[n as usize];
                    if s.is_replaced(n) || s.tries[n as usize] >= TRIES || (d == zero && !probe0) {
                        return None;
                    }
                    let at = members.partition_point(|e| e.0 < d);
                    let first = members.get(at).filter(|e| e.0 == d)?.1;
                    (first < n).then(|| node(at))
                })
            };
            let met = (kind == Kind::Reduce).then(|| self.met(&members, &digests));
            let asks = |i: usize| class[i].filter(|&c| met.as_ref().is_none_or(|m| m[c as usize]));
            let limit = ladder.as_ref().map(|l| calls(l, effort.budget));
            if limit == Some(0) {
                break;
            }
            let cap = match (effort.over, hard) {
                (OverOpen::Leave, _) if ladder.is_some() => ROOTS,
                (_, true) => HARD,
                _ => self.shared.pairs,
            };
            let with = |i| asks(i).map(|c| members[c as usize].1);
            let wait = effort.over == OverOpen::Leave;
            let limits = (cap, limit, wait);
            let (parts, settled) = self.assign(live, limits, |i| asks(i).is_some(), with);
            if parts.is_empty() {
                if settled {
                    continue;
                }
                break;
            }
            rounds += 1;
            let span = tracing::info_span!(
                "shared_round",
                ?kind,
                live = live.len(),
                tasks = parts.len(),
                pairs = parts.iter().map(|p| p.pairs).sum::<u32>(),
                merged = tracing::field::Empty,
                open = tracing::field::Empty,
                conflicts = tracing::field::Empty
            )
            .entered();
            let candidates = |n: u32| {
                let d = self.digest[n as usize];
                let at = members.partition_point(|e| e.0 < d);
                members[at..]
                    .iter()
                    .take_while(move |e| e.0 == d && e.1 < n)
                    .take(tries)
                    .map(|e| e.1)
                    .collect::<Vec<u32>>()
            };
            let (found, words) = self.run(&parts, |s, p, solver, job, at| {
                let how = (kind, effort, node(tries));
                s.sweep_part(how, (p, &hints), &candidates, (solver, job), at)
            })?;
            let open: usize = found.iter().map(|f| f.open.len()).sum();
            let merged: usize = found.iter().map(|f| f.merged as usize).sum();
            hard = ladder.is_some() || open > merged;
            let conflicts: u64 = found.iter().map(|f| f.conflicts).sum();
            if let Some(l) = ladder.as_deref_mut() {
                l.charge(conflicts);
            }
            span.record("merged", merged);
            span.record("open", open);
            span.record("conflicts", conflicts);
            let idle = found
                .iter()
                .all(|f| f.proof.steps.is_empty() && f.open.is_empty() && f.refuted.is_empty());
            for &n in found.iter().flat_map(|f| &f.open) {
                self.rung[n as usize] = self.rung[n as usize].max(effort.rung);
            }
            self.commit(step, found, &words)?;
            if idle || (ladder.is_some() && effort.over == OverOpen::Leave) {
                // Every node of the round was left for later: the next round would do the same. Or
                // the roots had their call: what is over them is asked with the base effort.
                break;
            }
        }
        // What stays in question when the allowance ends holds no task any more.
        for &n in &*live {
            self.label[n as usize] = 0;
        }
        Ok(rounds)
    }

    /// Per place in `members`, whether a gate of the second side has the digest of the class: one that is
    /// not merged into the first, or any with [`SharedOpts::copied`].
    fn met(&self, members: &[(u64, u32)], asked: &Digests) -> Vec<bool> {
        let split = self.cone.split() as usize;
        let at: Vec<Option<usize>> = map_range(self.cone.len() - split, |k| {
            let n = split + k;
            if !asked.may_have(self.digest[n]) {
                return None;
            }
            let done = !self.shared.copied && self.is_replaced(node(n));
            if !self.mark[n] || !self.cone.is_gate(node(n)) || done {
                return None;
            }
            let d = self.digest[n];
            let at = members.partition_point(|e| e.0 < d);
            members.get(at).is_some_and(|e| e.0 == d).then_some(at)
        });
        let mut met = vec![false; members.len()];
        for i in at.into_iter().flatten() {
            met[i] = true;
        }
        met
    }

    /// Gives the nodes of `live` to tasks. `asks(i)` tells whether node `i` of the list has a
    /// candidate, `with(i)` the candidate whose logic it waits for too. A node that is merged, or
    /// that has no candidate and nothing open below it, leaves the list. At most `limit` nodes with
    /// a candidate are given out, and at most `cap` to a task. With `wait` the nodes over a node
    /// whose pair is open wait. Tells whether a node left the list.
    fn assign(
        &mut self,
        live: &mut Vec<u32>,
        (cap, limit, wait): (u32, Option<u64>, bool),
        asks: impl Fn(usize) -> bool,
        with: impl Fn(usize) -> Option<u32>,
    ) -> (Vec<Part>, bool) {
        // An open node that is not reached yet in this round makes its readers wait: after a merge
        // a gate can read a node that is later in the list.
        for &n in &*live {
            self.label[n as usize] = WAITS;
        }
        let cap = cap.max(1);
        let mut left = limit.unwrap_or(u64::MAX);
        // The tasks as sets that can be joined: the parent, and the pairs of a root.
        let mut up: Vec<u32> = vec![0];
        let mut size: Vec<u32> = vec![0];
        let mut filling = 0u32;
        let mut taken: Vec<(u32, u32, bool)> = Vec::new();
        let mut kept = Vec::with_capacity(live.len());
        for (i, &n) in live.iter().enumerate() {
            if self.is_replaced(n) {
                self.label[n as usize] = 0;
                continue;
            }
            if wait && self.open[n as usize] {
                kept.push(n);
                continue;
            }
            let mut below = 0u32;
            let reads = self.cone.fanins(n).map(|f| self.canon(f).node());
            for f in reads.into_iter().chain(with(i)) {
                below = join_labels(below, self.label[f as usize], (&mut up, &mut size), cap);
            }
            let pair = asks(i);
            let l = match below {
                0 if !pair => {
                    self.label[n as usize] = 0;
                    continue;
                }
                WAITS => WAITS,
                _ if pair && left == 0 => WAITS,
                0 => {
                    if filling == 0 || size[root(&mut up, filling) as usize] >= cap {
                        filling = node(up.len());
                        up.push(filling);
                        size.push(0);
                    }
                    filling
                }
                t if pair && size[t as usize] >= cap => WAITS,
                t => t,
            };
            self.label[n as usize] = l;
            if l != WAITS {
                if pair {
                    size[root(&mut up, l) as usize] += 1;
                    left -= 1;
                }
                taken.push((l, n, pair));
            }
            kept.push(n);
        }
        let settled = kept.len() < live.len();
        *live = kept;
        let mut part_of = vec![u32::MAX; up.len()];
        let mut parts: Vec<Part> = Vec::new();
        for (l, n, pair) in taken {
            let r = root(&mut up, l) as usize;
            if part_of[r] == u32::MAX {
                part_of[r] = node(parts.len());
                parts.push(Part {
                    nodes: Vec::new(),
                    pairs: 0,
                });
            }
            let p = &mut parts[part_of[r] as usize];
            p.nodes.push((n, pair));
            p.pairs += u32::from(pair);
        }
        for p in &mut parts {
            p.nodes.sort_unstable();
        }
        (parts, settled)
    }

    /// Runs `f` on every item in parallel, each on a solver and a child job of its own, and takes
    /// the work and the counterexamples in, in the order of the items.
    ///
    /// Each child may do the work that is left when the round starts: that is known without the
    /// other tasks, so a task stops at the same place at any thread count. A run whose budget ends
    /// can overrun it by the tasks that run at once, [`WAITING`] for each thread.
    ///
    /// Memory: the counterexamples of [`WAITING`] tasks for each thread and those of the round
    /// ([`Packed`]), next to one task for each thread.
    fn run<P: Weight + Sync>(
        &self,
        items: &[P],
        f: impl Fn(&Self, &P, &mut dyn SatSolver, &Job, &mut Vec<u32>) -> Result<Found, ProveError>
        + Sync,
    ) -> Result<(Vec<Found>, Packed), ProveError> {
        let budget = self.job.remaining();
        let one = |_, p: &P| {
            let child = self.job.child(budget);
            let mut solver = BatSolver::new();
            let mut tables = self.tables.lock().unwrap_or_else(PoisonError::into_inner);
            let mut at = tables.pop().unwrap_or_default();
            drop(tables);
            let mut r = f(self, p, &mut solver, &child, &mut at);
            if let Ok(r) = &mut r {
                r.conflicts = solver.stats().conflicts;
                // A task that failed did not clear its table.
                let mut tables = self.tables.lock().unwrap_or_else(PoisonError::into_inner);
                tables.push(at);
            }
            Ok((r, child.progress().done))
        };
        let mut out = Vec::with_capacity(items.len());
        let mut words = Packed::default();
        for batch in items.chunks(WAITING * threads()) {
            for (r, work) in try_map_costed(batch, Weight::weight, one)? {
                self.job.charge(work)?;
                let mut r = r?;
                for w in r.words.drain(..) {
                    words.add(w);
                }
                out.push(r);
            }
        }
        Ok((out, words))
    }

    /// Takes in what the tasks of a round found, in the order of the tasks, and the
    /// counterexamples of them all.
    fn commit(&mut self, step: Spent, found: Vec<Found>, words: &Packed) -> Result<(), ProveError> {
        let mut heap = BinaryHeap::new();
        for f in found {
            self.stats.conflicts.add(step, f.conflicts);
            for s in &f.proof.steps {
                self.join(s.a, s.b, &mut heap);
            }
            self.proof.append(f.proof);
            for n in f.open {
                self.open[n as usize] = true;
                self.tries[n as usize] = TRIES;
            }
            for n in f.refuted {
                self.tries[n as usize] += 1;
            }
            self.stats.merged += f.merged;
            self.stats.hashed += f.hashed;
            self.stats.hints = self.stats.hints.plus(f.hints);
            self.stats.exhausted |= f.exhausted;
            self.const0 += f.const0;
        }
        self.settle(heap);
        if !self.fanouts.is_empty() {
            let seeds = self.above();
            self.match_first(seeds);
        }
        self.refine(words)
    }

    // ------------------------------------------------------------------ tasks

    /// One task of a round on its own cone.
    fn sweep_part(
        &self,
        (kind, effort, tries): (Kind, Effort, u32),
        (part, hints): (&Part, &HintTable),
        candidates: &dyn Fn(u32) -> Vec<u32>,
        (solver, job): (&mut dyn SatSolver, &Job),
        at: &mut Vec<u32>,
    ) -> Result<Found, ProveError> {
        let roots: Vec<u32> = part
            .nodes
            .iter()
            .flat_map(|&(n, pair)| {
                let with = match (pair, kind) {
                    (false, _) => Vec::new(),
                    (true, Kind::Hints) => hints.of(n).iter().map(|h| h.1.node()).collect(),
                    (true, _) => candidates(n),
                };
                with.into_iter().chain([n])
            })
            .collect();
        let copy = Copied::new(self.cone, |l| self.canon(l), roots.into_iter(), at);
        let cone = &copy.cone;
        let opts = ProveOpts {
            budget: effort.budget,
            members: self.opts.members.min(tries),
            ..*self.opts
        };
        // Every node of the copy is in the logic of the task.
        let mark = vec![true; cone.len()];
        let mut own = vec![false; cone.len()];
        let mut asked = vec![false; cone.len()];
        for &(n, pair) in &part.nodes {
            own[at[n as usize] as usize] = true;
            asked[at[n as usize] as usize] = pair;
        }
        let first: Vec<u64> = copy
            .leaves
            .iter()
            .map(|&i| self.first[i as usize])
            .collect();
        let sim = LazySim::new(cone);
        let limits = (self.shared.conflicts, CONST0_MISS_TASK);
        let mut p = Pass::part(cone, (&opts, &mark, &sim), first, (solver, job), limits);
        let mut out = Found::default();
        p.rehash(1..cone.split());
        p.rehash(cone.split()..cone.end());
        if kind == Kind::Hints {
            // The hint of a gate that is not asked only says that the gate is the output of a cell,
            // so its literal does not matter.
            let mut rows = Vec::new();
            for (k, &n) in (0..).zip(&copy.from) {
                for &(_, l) in hints.of(n) {
                    let c = self.canon(l);
                    rows.push((k, Lit::new(at[c.node() as usize], c.is_compl())));
                }
            }
            p.hint_nodes(&HintTable::of_rows(rows), (&own, &asked), &mut out.hints)?;
        } else {
            let digest = |n: u32| {
                let g = copy.from[n as usize] as usize;
                (self.digest[g], self.flip[g])
            };
            let mut classes = Classes::of_digests(cone, digest, &asked);
            if kind == Kind::Reduce {
                p.reduce_first(&mut classes, None, (&own, &asked))?;
            } else {
                p.set_fanouts();
                // A node of the first side has no pair that a node over it could wait for.
                let split = self.cone.split();
                let open = copy
                    .from
                    .iter()
                    .map(|&n| n >= split && self.open[n as usize]);
                p.set_open(open.collect(), effort.over);
                p.sweep_second(&mut classes, &own)?;
            }
        }
        for &n in p.left() {
            asked[n as usize] = false;
            out.left.push(copy.from[n as usize]);
        }
        if kind != Kind::Hints {
            for n in p.open_nodes() {
                asked[n as usize] = false;
                out.open.push(copy.from[n as usize]);
            }
            // What was asked and is not merged, open or left is refuted.
            for (n, &g) in (0..).zip(&copy.from) {
                if asked[n as usize] && !p.miter.enc.is_replaced(n) {
                    out.refuted.push(g);
                }
            }
        }
        for w in p.words() {
            let leaves = copy.leaves.iter().copied();
            out.words.push(leaves.zip(w.iter().copied()).collect());
        }
        out.merged = p.merged;
        out.hashed = p.hashed;
        out.const0 = p.const0_misses;
        out.exhausted = p.exhausted;
        out.proof = copy.proof(std::mem::take(&mut p.miter.proof));
        copy.clear(at);
        Ok(out)
    }

    /// Asks the goals `goals` (by number) on one solver.
    fn goal_part(
        &self,
        goals: &[usize],
        budget: Budget,
        (solver, job): (&mut dyn SatSolver, &Job),
        at: &mut Vec<u32>,
    ) -> Result<Found, ProveError> {
        let roots = goals.iter().flat_map(|&k| self.goals[k].lits());
        let copy = Copied::new(self.cone, |l| self.canon(l), roots.map(Lit::node), at);
        let mark = vec![true; copy.cone.len()];
        let first: Vec<u64> = copy
            .leaves
            .iter()
            .map(|&i| self.first[i as usize])
            .collect();
        let sim = LazySim::new(&copy.cone);
        let with = (self.opts, &*mark, &sim);
        let limits = (u64::MAX, CONST0_MISS_TASK);
        let mut p = Pass::part(&copy.cone, with, first, (solver, job), limits);
        let mut out = Found::default();
        for &k in goals {
            let lit = |l: Lit| {
                let c = self.canon(l);
                Lit::new(at[c.node() as usize], c.is_compl())
            };
            let g = match self.goals[k] {
                Goal::Equal(a, b) => Goal::Equal(lit(a), lit(b)),
                Goal::BothZero(a, b) => Goal::BothZero(lit(a), lit(b)),
            };
            p.miter.restart_if_due();
            out.verdicts.push(match p.decide(g, budget, true)? {
                Verdict::Refuted(v) => Verdict::Refuted(copy.assignment(&v, self.cone.leaves())),
                v => v,
            });
        }
        out.proof = copy.proof(std::mem::take(&mut p.miter.proof));
        copy.clear(at);
        Ok(out)
    }

    // ------------------------------------------------------------------ hints

    /// Asks the hints first, in rounds, then takes the gates inside proved cells out of the logic
    /// that is swept.
    fn hints(&mut self, hints: &[Hint], live: &mut Vec<u32>) -> Result<(), ProveError> {
        let table = HintTable::new(self.cone, hints);
        self.stats.hints.given = table.len() as u64;
        // A hint that the patterns refute is not asked.
        let same = |n: u32, l: Lit| {
            let (a, b) = (l.node() as usize, n as usize);
            self.digest[a] == self.digest[b] && self.flip[a] ^ l.is_compl() == self.flip[b]
        };
        let mut asked: Vec<bool> = vec![false; self.cone.len()];
        let mut refuted = 0;
        for &n in &*live {
            if !self.is_replaced(n) {
                let of = table.of(n);
                let ok = of.iter().filter(|h| same(n, h.1)).count();
                refuted += (of.len() - ok) as u64;
                asked[n as usize] = ok > 0;
            }
        }
        self.stats.hints.refuted += refuted;
        let table = table.keep(same);
        loop {
            let list = live.clone();
            let (parts, settled) = self.assign(
                live,
                (self.shared.pairs, None, false),
                |i| asked[list[i] as usize],
                |_| None,
            );
            if parts.is_empty() {
                if settled {
                    continue;
                }
                break;
            }
            let given: usize = parts.iter().map(|p| p.pairs as usize).sum();
            for &(n, _) in parts.iter().flat_map(|p| &p.nodes) {
                asked[n as usize] = false;
            }
            let (found, words) = self.run(&parts, |s, p, solver, job, at| {
                let effort = Effort {
                    budget: s.opts.budget,
                    rung: 0,
                    over: OverOpen::Ask,
                };
                s.sweep_part(
                    (Kind::Hints, effort, 1),
                    (p, &table),
                    &|_| Vec::new(),
                    (solver, job),
                    at,
                )
            })?;
            for &n in found.iter().flat_map(|f| &f.left) {
                asked[n as usize] = true;
            }
            let left: usize = found.iter().map(|f| f.left.len()).sum();
            self.commit(Spent::Hints, found, &words)?;
            if left == given {
                // No task asked anything: the next round would do the same.
                break;
            }
        }
        // The gates of the second side on a path from an open goal that avoids every gate merged
        // into the first side: the others are inside proved cells.
        self.settle_goals();
        let split = self.cone.split();
        let mut reach = vec![false; self.cone.len()];
        for (g, _) in self
            .goals
            .iter()
            .zip(&self.verdicts)
            .filter(|(_, v)| v.is_open())
        {
            reach[self.canon(g.lits()[1]).node() as usize] = true;
        }
        for n in (split..self.cone.end()).rev() {
            if reach[n as usize] && self.cone.is_gate(n) {
                for f in self.cone.fanins(n) {
                    reach[self.canon(f).node() as usize] = true;
                }
            }
        }
        for (n, &reach) in reach.iter().enumerate().skip(split as usize) {
            self.mark[n] &= reach;
            if !reach {
                self.tries[n] = TRIES;
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------ goals

    /// Asks the open goals, then those that stay open by their products, and then escalates the rest.
    fn ask_goals(&mut self, stop: bool, left: &mut u64) -> Result<(), ProveError> {
        self.stats.asked = node(self.goals.len());
        let mut budget = self.opts.budget;
        for wave in self.open_goals().chunks(WAVE_GOALS) {
            let groups: Vec<Vec<usize>> = wave.chunks(GOALS).map(<[usize]>::to_vec).collect();
            self.goal_wave(Spent::Goals, &groups, budget)?;
            let open = wave.iter().filter(|&&k| self.verdicts[k].is_open()).count();
            if open * 8 > wave.len() * 7 {
                if self.is_short() {
                    break;
                }
                // Hardly a goal is decided by a call: the rest gets a tenth of it.
                budget = Budget::conflicts((first_rung(self.opts) / 10).max(1));
            }
        }
        self.stats.exhausted |= self.any_open();
        if stop && self.any_open() {
            self.stats.stopped = true;
            return Ok(());
        }
        if self.opts.local {
            *left -= self.by_products(*left / PRODUCTS_PART)?;
        }
        let most = if self.is_short() {
            REFUTED_REST * first_rung(self.opts)
        } else {
            u64::MAX
        };
        let allowance = most.min(*left);
        let mut ladder = Ladder::new(first_rung(self.opts), allowance);
        let r = self.escalate(&mut ladder);
        *left -= allowance - ladder.left();
        r
    }

    /// Asks the open goals of at most [`SharedOpts::small`] gates, each with a part of the budget of a call,
    /// when most gates of the first side are read by them only. Their logic is not swept then, unless a larger
    /// goal reads it.
    ///
    /// Otherwise nothing is done, and the run is the one without the option. What is asked decides the
    /// counterexamples, and these the patterns that the classes and the search for words see. A product at
    /// the end of its budget is proved with some patterns and not with others, so a run is not changed for
    /// less than half of the reduction.
    fn small_goals(&mut self) -> Result<(), ProveError> {
        if self.shared.small == 0 {
            return Ok(());
        }
        let open = self.open_goals();
        let is_small = map_range(open.len(), |i| self.is_small(self.goals[open[i]]));
        let small = { open.iter().zip(is_small) }.filter(|(_, is)| *is);
        let small: Vec<usize> = small.map(|(k, _)| *k).collect();
        let large = { open.iter().copied() }.filter(|k| small.binary_search(k).is_err());
        if small.is_empty() || 2 * self.first_gates(large) >= self.first_gates(open.iter().copied())
        {
            return Ok(());
        }
        for wave in small.chunks(SMALL_WAVE) {
            let open = wave.iter().copied().filter(|&k| self.verdicts[k].is_open());
            let open: Vec<usize> = open.collect();
            let groups: Vec<Vec<usize>> = open.chunks(SMALL_GOALS).map(<[usize]>::to_vec).collect();
            self.goal_wave(Spent::Small, &groups, self.low())?;
        }
        Ok(())
    }

    /// The gates of the first side that are not merged and that a goal of `goals` reads through the merges: what
    /// the reduction of that side looks at.
    fn first_gates(&self, goals: impl Iterator<Item = usize>) -> usize {
        let mut seen = vec![false; self.cone.len()];
        let mut stack: Vec<u32> = goals
            .flat_map(|k| self.goals[k].lits())
            .map(|l| self.canon(l).node())
            .collect();
        let mut count = 0;
        while let Some(n) = stack.pop() {
            if self.cone.is_gate(n) && !std::mem::replace(&mut seen[n as usize], true) {
                count += usize::from(n < self.cone.split());
                stack.extend(self.cone.fanins(n).map(|f| self.canon(f).node()));
            }
        }
        count
    }

    /// Whether the logic of `g`, read through the merges, has at most [`SharedOpts::small`] gates.
    fn is_small(&self, g: Goal) -> bool {
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        let mut stack: Vec<u32> = g.lits().map(|l| self.canon(l).node()).to_vec();
        while let Some(n) = stack.pop() {
            if self.cone.is_gate(n) && seen.insert(n) {
                if seen.len() > self.shared.small as usize {
                    return false;
                }
                stack.extend(self.cone.fanins(n).map(|f| self.canon(f).node()));
            }
        }
        true
    }

    /// A part of the budget of a call, for the questions of which most are easy.
    fn low(&self) -> Budget {
        Budget::conflicts((first_rung(self.opts) / LOW).max(1))
    }

    fn open_goals(&self) -> Vec<usize> {
        (0..self.goals.len())
            .filter(|&k| self.verdicts[k].is_open())
            .collect()
    }

    /// Asks groups of goals in parallel and takes the answers in. Gives the conflicts used.
    fn goal_wave(
        &mut self,
        step: Spent,
        groups: &[Vec<usize>],
        budget: Budget,
    ) -> Result<u64, ProveError> {
        let (mut found, words) = self.run(groups, |s, g, solver, job, at| {
            s.goal_part(g, budget, (solver, job), at)
        })?;
        for (g, f) in groups.iter().zip(&mut found) {
            for (&k, v) in g.iter().zip(f.verdicts.drain(..)) {
                self.verdicts[k] = v;
            }
        }
        let used = found.iter().map(|f| f.conflicts).sum();
        self.commit(step, found, &words)?;
        self.settle_goals();
        Ok(used)
    }

    /// Asks open goals by their products ([`split`]), those with the smallest logic first, with at most `most`
    /// conflicts together. Gives the conflicts used.
    ///
    /// Many goals can wait over one open pair, and to prove the pair is the shorter way then. So the first goal over a
    /// pair is asked alone, and the others only when it is proved and only as many as fit in what one goal may use, by
    /// what those before them cost. A wave that proves nothing is the last one. The waves depend on the conflicts of
    /// the goals and not on the thread count.
    fn by_products(&mut self, most: u64) -> Result<u64, ProveError> {
        self.settle_goals();
        let each = first_rung(self.opts).saturating_mul(PRODUCTS_CALLS);
        let mut open = self.open_goals();
        open.retain(|&k| matches!(self.goals[k], Goal::Equal(..)));
        open.truncate(PRODUCTS_GOALS);
        if open.is_empty() || most < each {
            return Ok(0);
        }
        let queue = map_range(open.len(), |i| self.waits(open[i]));
        let mut queue: Vec<Waits> = queue.into_iter().flatten().collect();
        queue.sort_unstable_by_key(|w| (w.gates, w.goal));
        // Per open pair the goals over it that can still be asked, and those that were with their conflicts.
        let mut over: BTreeMap<u32, (u64, u64, u64)> = BTreeMap::new();
        let mut used = 0;
        loop {
            let fit = usize::try_from((most - used) / each).unwrap_or(usize::MAX);
            let mut wave: Vec<Vec<usize>> = Vec::new();
            let mut pairs = Vec::new();
            queue.retain(|w| {
                if !self.verdicts[w.goal].is_open() {
                    return false;
                }
                let (left, ..) = over.entry(w.over).or_insert((1, 0, 0));
                if wave.len() == fit || *left == 0 {
                    return true;
                }
                *left -= 1;
                wave.push(vec![w.goal]);
                pairs.push(w.over);
                false
            });
            if wave.is_empty() {
                return Ok(used);
            }
            let (found, _) = self.run(&wave, |s, g, solver, job, at| {
                s.products_part(g[0], each, (solver, job), at)
            })?;
            let mut proved = false;
            let mut heap = BinaryHeap::new();
            for ((g, f), pair) in wave.iter().zip(found).zip(pairs) {
                // A call can run over its budget by a few conflicts.
                used = most.min(used + f.conflicts);
                self.stats.conflicts.add(Spent::Products, f.conflicts);
                let is_proved = !f.proof.steps.is_empty();
                proved |= is_proved;
                if let Some((left, goals, spent)) = over.get_mut(&pair) {
                    (*goals, *spent) = (*goals + 1, *spent + f.conflicts);
                    let cost = (*spent / *goals).max(1);
                    *left = u64::from(is_proved) * (each.saturating_sub(*spent) / cost);
                }
                if !is_proved {
                    continue;
                }
                // The new gates of a task are numbered from the end of the cone.
                let (end, before) = (self.cone.end(), node(self.proof.gates.len()));
                let moved = f.proof.map(|n| if n < end { n } else { n + before });
                self.proof.append(moved);
                let [a, b] = self.goals[g[0]].lits();
                self.join(a, b, &mut heap);
            }
            if !proved {
                return Ok(used);
            }
            self.settle(heap);
            let seeds = self.above();
            self.match_first(seeds);
            self.settle_goals();
        }
    }

    /// Goal `k` by its products, with at most `limit` conflicts. The new gates have the numbers after the cone.
    fn products_part(
        &self,
        k: usize,
        limit: u64,
        (solver, job): (&mut dyn SatSolver, &Job),
        at: &mut Vec<u32>,
    ) -> Result<Found, ProveError> {
        let goal = self.goals[k].lits().map(|l| self.canon(l));
        let roots = goal.into_iter().map(Lit::node);
        let mut copy = Copied::new(self.cone, |l| self.canon(l), roots, at);
        let goal = goal.map(|l| Lit::new(at[l.node() as usize], l.is_compl()));
        copy.clear(at);
        let own = copy.cone.end();
        let mut out = Found::default();
        if let Some(mut proof) = split(&mut copy.cone, goal, self.opts, (solver, job), limit)? {
            proof.gates = (own..copy.cone.end())
                .map(|n| copy.cone.fanins(n))
                .collect();
            out.proof = proof.map(|n| match copy.from.get(n as usize) {
                Some(&n) => n,
                None => self.cone.end() + (n - own),
            });
        }
        Ok(out)
    }

    /// What goal `k` still reads of the second side, `None` for more than [`PRODUCTS_GATES`] gates.
    fn waits(&self, k: usize) -> Option<Waits> {
        let mut seen: BTreeSet<u32> = BTreeSet::new();
        let mut stack = self.goals[k].lits().map(|l| self.canon(l).node()).to_vec();
        while let Some(n) = stack.pop() {
            if n >= self.cone.split() && self.cone.is_gate(n) && seen.insert(n) {
                stack.extend(self.cone.fanins(n).map(|l| self.canon(l).node()));
            }
            if seen.len() > PRODUCTS_GATES {
                return None;
            }
        }
        let over = seen.iter().copied().find(|&n| self.open[n as usize]);
        Some(Waits {
            goal: k,
            gates: seen.len(),
            // A goal over no open pair is one by itself.
            over: over.unwrap_or(self.canon(self.goals[k].lits()[1]).node()),
        })
    }

    /// Proves words that the two sides compute as sums (`crate::word`), and sweeps what is over
    /// them, until no word is left that can be proved. Gives the rounds.
    ///
    /// Each word is a task of its own, on a solver of its own. The adders are looked for in the
    /// logic of the open goals, once for all tasks. Then the carries inside the words that hold
    /// ([`SharedOpts::carries`]).
    fn words(&mut self, live: &mut Vec<u32>, base: Effort) -> Result<u32, ProveError> {
        let mut rounds = 0;
        let mut read_as = ReadAs::Merged;
        for _ in 0..WORD_ROUNDS {
            self.drop_unread(live);
            if !self.any_open() || self.open_pairs(live) == 0 {
                break;
            }
            let roots = self.near_open(live).into_iter();
            let mut logic = Logic::new(self.cone, &self.mark, |l| self.canon(l), roots);
            let mut whole = None;
            let mut after = self.proof.len();
            if read_as != ReadAs::Merged {
                let to = if read_as == ReadAs::Apart {
                    self.apart()
                } else {
                    after = self.by_structure;
                    self.structure()
                };
                let canon = |l: Lit| to[l.node() as usize].flip(l.is_compl());
                logic = Logic::new(self.cone, &self.mark, canon, logic.from.iter().copied());
                if read_as == ReadAs::Apart {
                    let all = logic.from.iter().copied();
                    whole = Some(Logic::new(self.cone, &self.mark, |l| self.canon(l), all));
                }
            }
            let read = whole
                .as_ref()
                .map_or_else(|| Reading::same(&logic), |w| Reading::of(w, &logic));
            let from = &whole.as_ref().unwrap_or(&logic).from;
            let same = |n: u32| self.digest[logic.from[n as usize] as usize];
            let strict = read_as == ReadAs::Given;
            let patterns = (self.opts.seed, &self.shown[..]);
            let mut adders = Adders::with(&logic, patterns, &same, strict)?;
            adders.places = word_places(self.open_pairs(live));
            // The words of the given logic have many bits that are merged by now.
            let is_known = |bit: &[Lit; 2]| {
                let of = |l: Lit| Lit::new(logic.from[l.node() as usize], l.is_compl());
                let [a, b] = bit.map(|l| self.canon(of(l)));
                a == b
            };
            let is_all = self.shared.carries == Carries::All;
            let is_open = |c: &Chain| {
                let carries = c.inner.iter().filter(|_| is_all).filter_map(|w| w.last());
                !c.bits.iter().chain(carries).all(is_known)
            };
            let (words, inner): (Vec<Bits>, Vec<Vec<Bits>>) = { adders.words(self.shared.carries) }
                .into_iter()
                .filter(is_open)
                .map(|c| (c.bits, c.inner))
                .unzip();
            let (mut found, cex) =
                self.prove_words(&words, (&adders, &read, from), after, false)?;
            // The carries inside the words that hold.
            let mut inner: Vec<Bits> = (0..words.len())
                .flat_map(|i| {
                    let old = words[i].iter().all(|&[x, y]| read.lit(x) == read.lit(y));
                    let n = found[i].proof.words.first().map_or(0, |w| w.bits.len());
                    let n = if old { usize::MAX } else { n };
                    inner[i].iter().filter(move |w| w.len() <= n)
                })
                .cloned()
                .collect();
            // A word that ends below its open bits says nothing new.
            for f in &mut found {
                let is_new = |s: &Step| self.canon(s.a) != self.canon(s.b);
                if !f.proof.steps.iter().any(is_new) {
                    (f.proof, f.merged) = (Proof::default(), 0);
                }
            }
            // What is left for the nodes apart is a few hard bits, each with much over it.
            let least = if read_as == ReadAs::Merged { WORTH } else { 1 };
            let worth_it = |f: &Found| f.proof.steps.len() >= least;
            let mut proved = found.iter().any(worth_it);
            self.commit(Spent::Words, found, &cex)?;
            let mut more = proved;
            loop {
                if more {
                    // What is over the words is other logic now: its open pairs are asked again.
                    self.ask_all_again(live);
                    rounds += self.rounds(Kind::Sweep, live, base, None)?;
                }
                // The carries that the sweep did not merge either. They rest on the merges from
                // before the word: after them the two sides are one node a bit, and the logic that
                // shows why the carries are equal is gone.
                let ask = self.open_carries(std::mem::take(&mut inner), &logic.from);
                if ask.is_empty() {
                    break;
                }
                let (found, cex) = self.prove_words(&ask, (&adders, &read, from), after, true)?;
                more = found.iter().any(|f| !f.proof.steps.is_empty());
                proved |= more;
                self.commit(Spent::Words, found, &cex)?;
            }
            // Once more with other nodes apart, when these show no word.
            if !proved {
                read_as = match read_as {
                    ReadAs::Merged => ReadAs::Apart,
                    ReadAs::Apart => ReadAs::Given,
                    ReadAs::Given => break,
                };
            }
        }
        Ok(rounds)
    }

    /// Those of `words`, which end at a carry, whose carries are two nodes still, and with [`Carries::Read`] only
    /// where an open goal reads one of them. `from` is the node of the cone for each node of the words.
    fn open_carries(&mut self, mut words: Vec<Bits>, from: &[u32]) -> Vec<Bits> {
        let ask = self.shared.carries == Carries::Read && !words.is_empty();
        let read = ask.then(|| self.read_by_open());
        words.retain(|w| {
            let of = |l: Lit| self.canon(Lit::new(from[l.node() as usize], false));
            let [a, b] = w[w.len() - 1].map(|l| of(l).node());
            let is_read = |r: &Vec<bool>| r[a as usize] || r[b as usize];
            a != b && read.as_ref().is_none_or(is_read)
        });
        words
    }

    /// Proves `words`, each in a task. Of a word that ends at a `carry` only the last bit is new, and
    /// it counts only when the whole word is proved.
    fn prove_words(
        &self,
        words: &[Bits],
        (adders, read, from): (&Adders<'_>, &Reading<'_>, &[u32]),
        after: u32,
        carry: bool,
    ) -> Result<(Vec<Found>, Packed), ProveError> {
        let _span = tracing::info_span!("shared_words", words = words.len(), carry).entered();
        self.run(words, |_, bits, solver, job, _| {
            let mut out = Found::default();
            let mut block = Block::new(adders, read, solver, job);
            let proof = block.prove(bits)?;
            // The leaves by their numbers in the whole cone.
            let leaf = |(n, x): (u32, u64)| Some((self.cone.leaf_of(from[n as usize])?, x));
            out.words = (block.patterns().into_iter())
                .map(|w| w.into_iter().filter_map(leaf).collect())
                .collect();
            if let Some(mut w) = proof.filter(|w| !carry || w.bits.len() == bits.len()) {
                w.after = after;
                let new = if carry { bits.len() - 1 } else { 0 };
                out.proof.push_word(w, new);
            }
            out.merged = out.proof.len();
            out.proof = out.proof.map(|n| from[n as usize]);
            Ok(out)
        })
    }

    /// What each node stands for when nodes of one side stay apart that are merged by anything but
    /// their structure. A node of the second side stands for one of the first where a proof made them
    /// equal, but for one only: the first pair in the order of the proof.
    ///
    /// Serial and one pass over the proof, because each step reads what those before it did. It runs
    /// only when no word is found otherwise.
    fn apart(&self) -> Vec<Lit> {
        let mut to: Vec<Lit> = (0..self.cone.end()).map(|n| Lit::new(n, false)).collect();
        // Per node that stands for itself, whether nodes of the first and of the second side are in it.
        let split = self.cone.split();
        let mut sides: Vec<u8> = (0..self.cone.end())
            .map(|n| 1 << u8::from(n >= split))
            .collect();
        // A node that is proved constant stays apart too.
        sides[0] = 3;
        // A step about a gate that a proof added says nothing about these nodes.
        let own = |s: &&Step| s.a.node().max(s.b.node()) < self.cone.end();
        for s in self.proof.steps.iter().filter(own) {
            let (a, b) = (end(&mut to, s.a), end(&mut to, s.b));
            if a.node() == b.node() {
                continue;
            }
            let own = sides[a.node() as usize] & sides[b.node() as usize] == 0;
            if !own && !matches!(s.by, Rule::Hash(g) if self.is_shown(&mut to, s.a.node(), g)) {
                continue;
            }
            let (low, high) = if a.node() < b.node() { (a, b) } else { (b, a) };
            to[high.node() as usize] = low.flip(high.is_compl());
            sides[low.node() as usize] |= sides[high.node() as usize];
        }
        for n in 0..self.cone.end() {
            to[n as usize] = end(&mut to, Lit::new(n, false));
        }
        to
    }

    /// What each node stands for by the hashing before the sweep.
    fn structure(&self) -> Vec<Lit> {
        let mut to: Vec<Lit> = (0..self.cone.end()).map(|n| Lit::new(n, false)).collect();
        for s in &self.proof.steps[..self.by_structure as usize] {
            let (a, b) = (end(&mut to, s.a), end(&mut to, s.b));
            let (low, high) = if a.node() < b.node() { (a, b) } else { (b, a) };
            if low.node() != high.node() {
                to[high.node() as usize] = low.flip(high.is_compl());
            }
        }
        for n in 0..self.cone.end() {
            to[n as usize] = end(&mut to, Lit::new(n, false));
        }
        to
    }

    /// Whether gates `n` and `g` have one structure when their fanins are read through `to`.
    fn is_shown(&self, to: &mut [Lit], n: u32, g: u32) -> bool {
        if g == 0 || !self.cone.is_gate(n) || self.cone.is_xor(n) != self.cone.is_xor(g) {
            return false;
        }
        let xor = self.cone.is_xor(n);
        let mut key = |n: u32| {
            let mut k = self
                .cone
                .fanins(n)
                .map(|l| end(to, l).flip(xor && end(to, l).is_compl()));
            k.sort_unstable();
            k
        };
        key(n) == key(g)
    }

    /// Asks the open pairs of `live` again, each with twice the budget that it had last, while the
    /// nodes over them wait: a pair that is proved this way decides most of what is over it
    /// without a long call. The pairs with the least budget so far come first, so a pair that opens late starts
    /// with short calls, and a hard one is not asked again with less than it had. When all of them had
    /// [`SharedOpts::alone`] longer calls, their words are asked first ([`Alone`]). It ends when no pair is
    /// open, or before the calls of a rung could take
    /// the allowance `left` below its half, which is for the goals; and after [`ROOT_RUNGS`] when
    /// the calls could cost more than asking what waits; and before a rung that could take more than
    /// `most` conflicts. Gives the rounds.
    fn roots(
        &mut self,
        live: &mut Vec<u32>,
        base: Effort,
        (left, keep): (&mut u64, u64),
        most: u64,
        alone: &mut Alone,
    ) -> Result<u32, ProveError> {
        let first = first_rung(self.opts);
        let mut ladder = Ladder::new(first, *left);
        let mut rounds = 0;
        loop {
            self.drop_unread(live);
            let least = self.open_of(live).map(|n| self.rung[n as usize]).min();
            let Some(least) = least.filter(|r| *r < MAX_RUNG) else {
                break;
            };
            if least >= self.shared.alone {
                let mut now = ladder.left();
                let more = self.words_alone(alone, live, base, &mut now)?;
                ladder.charge(ladder.left() - now);
                if let Some(more) = more {
                    rounds += more;
                    continue;
                }
            }
            let rung = least + 1;
            let ask = { self.open_of(live) }.filter(|&n| self.rung[n as usize] == least);
            let ask: Vec<u32> = ask.collect();
            let budget = first.saturating_mul(1 << rung);
            let cost = (ask.len() as u64).saturating_mul(budget);
            // What waits is asked with a tenth of the budget of a call when the roots stay open.
            let waits = (live.len() as u64).saturating_mul(first / 10);
            if cost > most
                || cost > ladder.left().saturating_sub(keep)
                || (rung > ROOT_RUNGS && cost > waits)
            {
                break;
            }
            for n in ask {
                self.ask_again(n);
            }
            let effort = Effort {
                budget: Budget::conflicts(budget),
                rung,
                over: OverOpen::Leave,
            };
            // The roots alone, each task a few of them; then what they decided, at the base effort.
            rounds += self.rounds(Kind::Sweep, live, effort, Some(&mut ladder))?;
            rounds += self.rounds(Kind::Sweep, live, base, None)?;
        }
        *left = ladder.left();
        Ok(rounds)
    }

    /// The open pairs of `live`, and the nodes that wait over one, the closest [`NEAR`], each with
    /// the first [`ALIKE`] nodes of the first side that have its values: where a word can be.
    fn near_open(&self, live: &[u32]) -> Vec<u32> {
        let members = self.members(&Digests::all());
        let mut seen = vec![false; self.cone.len()];
        let open = |&n: &u32| self.open[n as usize] && !self.is_replaced(n);
        let mut now: Vec<u32> = live.iter().copied().filter(open).collect();
        let mut out = Vec::new();
        let most = NEAR.max(now.len() * NEAR_PAIR);
        while !now.is_empty() && out.len() < most {
            let mut next = Vec::new();
            for n in now {
                if std::mem::replace(&mut seen[n as usize], true) || self.is_replaced(n) {
                    continue;
                }
                let d = self.digest[n as usize];
                let at = members.partition_point(|e| e.0 < d);
                let same = members[at..]
                    .iter()
                    .take_while(|e| e.0 == d && d != self.digest[0]);
                out.extend(same.take(ALIKE).map(|e| e.1).chain([n]));
                next.extend(self.readers.row(n as usize));
            }
            now = next;
        }
        out
    }

    /// Per node whether it is a gate of the second side that an open goal reads through the merges.
    fn read_by_open(&mut self) -> Vec<bool> {
        self.settle_goals();
        let mut used = vec![false; self.cone.len()];
        let open = self.goals.iter().zip(&self.verdicts);
        let goals = open
            .filter(|(_, v)| v.is_open())
            .flat_map(|(g, _)| g.lits());
        let mut stack: Vec<u32> = goals.map(|l| self.canon(l).node()).collect();
        while let Some(n) = stack.pop() {
            let second = n >= self.cone.split() && self.cone.is_gate(n);
            if second && !std::mem::replace(&mut used[n as usize], true) {
                stack.extend(self.cone.fanins(n).map(|l| self.canon(l).node()));
            }
        }
        used
    }

    /// Leaves in `live` only what an open goal still reads. Once a node is merged with one of the first side
    /// nothing under it matters, and its pairs can be hard: the first stages of a fast carry agree with
    /// the last one by the range of a word only. A node that was taken out and is read again, because
    /// another one was merged with it, comes back and is asked again.
    ///
    /// One serial step for each gate that is read. It runs before a round of calls.
    fn drop_unread(&mut self, live: &mut Vec<u32>) {
        let used = self.read_by_open();
        let was = std::mem::take(&mut self.unread);
        let (back, mut unread): (Vec<u32>, Vec<u32>) =
            was.into_iter().partition(|&n| used[n as usize]);
        unread.extend(live.iter().filter(|&&n| !used[n as usize]));
        unread.retain(|&n| !self.is_replaced(n));
        self.unread = unread;
        live.retain(|&n| used[n as usize]);
        if !back.is_empty() {
            for &n in &back {
                self.ask_again(n);
            }
            live.extend(back);
            // The fanins of a gate are before it.
            live.sort_unstable();
        }
    }

    /// The number of nodes of `live` whose pair is open.
    fn open_pairs(&self, live: &[u32]) -> usize {
        self.open_of(live).count()
    }

    /// The nodes of `live` whose pair is open.
    fn open_of(&self, live: &[u32]) -> impl Iterator<Item = u32> {
        let open = |n: &u32| self.open[*n as usize] && !self.is_replaced(*n);
        live.iter().copied().filter(open)
    }

    /// Gives every node of `live` whose pair is open one more try.
    fn ask_all_again(&mut self, live: &[u32]) {
        for &n in live {
            if self.open[n as usize] && !self.is_replaced(n) {
                self.ask_again(n);
            }
        }
    }

    /// Gives node `n`, whose pair is open, one more try.
    fn ask_again(&mut self, n: u32) {
        self.open[n as usize] = false;
        self.tries[n as usize] = TRIES - 1;
    }

    /// The rounds of the escalation: in each the budget of a call doubles; the open goals are
    /// asked, then the open pairs in their logic are swept again. The rounds stop when every goal
    /// is decided or a call does not fit in the allowance.
    fn escalate(&mut self, ladder: &mut Ladder) -> Result<(), ProveError> {
        for rung in 1..=MAX_RUNG {
            if !self.any_open() {
                break;
            }
            let budget = Budget::conflicts(ladder.double());
            let mut queue = self.open_goals();
            while !queue.is_empty() {
                let k = usize::try_from(calls(ladder, budget).min(WAVE)).unwrap_or(1);
                if k == 0 {
                    return Ok(());
                }
                let rest = queue.split_off(k.min(queue.len()));
                // Goals next to each other share logic, and so what a solver learns: with many
                // open they are asked a few at a time.
                let few = (queue.len() / TASKS).clamp(1, GOALS);
                let groups: Vec<Vec<usize>> = queue.chunks(few).map(<[usize]>::to_vec).collect();
                let used = self.goal_wave(Spent::Again, &groups, budget)?;
                ladder.charge(used);
                queue = rest;
                queue.retain(|&g| self.verdicts[g].is_open());
            }
            if !self.any_open() {
                break;
            }
            let mut live = self.order(false);
            let mut again = false;
            for &n in &live {
                // What an earlier rung with this budget or more left open is not asked again.
                if self.open[n as usize] && self.rung[n as usize] < rung {
                    self.ask_again(n);
                    again = true;
                }
            }
            if again {
                let effort = Effort {
                    budget,
                    rung,
                    over: OverOpen::Ask,
                };
                self.rounds(Kind::Sweep, &mut live, effort, Some(ladder))?;
                self.settle_goals();
            }
            if !ladder.fits(1) {
                break;
            }
        }
        Ok(())
    }
}

/// The words of a round when `pairs` pairs are open. The words that stay open can be the longest, and come first
/// in every round, so a design with many equal units needs a place for each word.
fn word_places(pairs: usize) -> usize {
    MAX_WORDS.max(pairs / WORD_PAIRS)
}

/// The calls of `budget` conflicts that fit in the allowance of `ladder`.
fn calls(ladder: &Ladder, budget: Budget) -> u64 {
    ladder.left() / budget.conflicts.unwrap_or(1).max(1)
}

/// A position as a node number: a cone has fewer than 2^30 nodes.
fn node(k: usize) -> u32 {
    u32::try_from(k).unwrap_or(u32::MAX)
}

/// The estimated cost of a task, to start the costliest first.
trait Weight {
    fn weight(&self) -> u64;
}

impl Weight for Part {
    fn weight(&self) -> u64 {
        self.nodes.len() as u64 + 32 * u64::from(self.pairs)
    }
}

impl Weight for Bits {
    fn weight(&self) -> u64 {
        self.len() as u64
    }
}

impl Weight for Vec<usize> {
    fn weight(&self) -> u64 {
        self.len() as u64
    }
}

/// The root of task `t`.
fn root(up: &mut [u32], mut t: u32) -> u32 {
    while up[t as usize] != t {
        let p = up[up[t as usize] as usize];
        up[t as usize] = p;
        t = p;
    }
    t
}

/// The label of a node that reads nodes with the labels `a` and `b`: two tasks become one while
/// they hold at most `cap` pairs together, and the node waits otherwise.
fn join_labels(a: u32, b: u32, (up, size): (&mut [u32], &mut [u32]), cap: u32) -> u32 {
    if a == WAITS || b == WAITS {
        return WAITS;
    }
    if a == 0 || b == 0 {
        return root(up, a.max(b));
    }
    let (a, b) = (root(up, a), root(up, b));
    if a == b {
        return a;
    }
    let both = size[a as usize] + size[b as usize];
    if both > cap {
        return WAITS;
    }
    let (lo, hi) = (a.min(b), a.max(b));
    up[hi as usize] = lo;
    size[lo as usize] = both;
    lo
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;

    #[test]
    fn the_words_of_a_round_grow_with_the_open_pairs() {
        assert_eq!([0, 28].map(word_places), [MAX_WORDS; 2]);
        // 128 units with three words.
        assert!(word_places(128 * 28) >= 128 * 3);
    }

    /// The nodes that are searched for words grow with the open pairs: in a design with many units each pair
    /// has the logic over it.
    #[test]
    fn many_open_pairs_have_more_nodes_near_them() {
        const LEVELS: usize = 2 * NEAR_PAIR;
        let taken = |pairs: usize| {
            let leaves = node(pairs + 1);
            let mut c = Cone::new(leaves, pairs * LEVELS);
            let x: Vec<Lit> = (0..leaves).map(|i| c.leaf(i).unwrap()).collect();
            c.second_side();
            let (mut open, mut goals) = (Vec::new(), Vec::new());
            for k in 0..pairs {
                let mut l = c.and(x[k], x[k + 1]).unwrap();
                open.push(l.node());
                for i in 1..LEVELS {
                    l = c.and(!l, x[k + i % 2]).unwrap();
                }
                goals.push(Goal::Equal(x[k], l));
            }
            let opts = ProveOpts {
                sim_words: 1,
                budget: Budget::conflicts(1),
                escalation: 0,
                members: 1,
                local: true,
                seed: 1,
            };
            let task = Task {
                cone: &c,
                goals: &goals,
                hints: &[],
                opts: &opts,
                stop_at_open: false,
                words: &[],
            };
            let (shared, job) = (SharedOpts::default(), Job::default());
            let mut run = Run::new(&task, &shared, &job).unwrap();
            for &n in &open {
                run.open[n as usize] = true;
            }
            run.near_open(&open).len()
        };
        let many = 4 * NEAR / NEAR_PAIR;
        assert_eq!(taken(1), LEVELS);
        assert_eq!(taken(many), many * NEAR_PAIR);
    }

    #[test]
    fn words_share_a_word_of_the_round_when_they_fix_no_leaf_in_common() {
        let mut p = Packed::default();
        p.add(vec![(0, 1), (3, 2)]);
        p.add(vec![(1, 3)]);
        p.add(vec![(3, 4)]);
        p.add(vec![(0, 5), (1, 6)]);
        assert_eq!(
            p.words,
            [vec![(0, 1), (3, 2), (1, 3)], vec![(3, 4), (0, 5), (1, 6)],]
        );
        // The round keeps a fixed number of words, however many tasks it has.
        for k in 0..100 {
            p.add(vec![(3, k)]);
        }
        assert_eq!(p.words.len(), WORDS);
        assert_eq!(p.words[WORDS - 1], [(3, WORDS as u64 - 3)]);
    }
}
