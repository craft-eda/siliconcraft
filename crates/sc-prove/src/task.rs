//! What a caller asks and what it gets back.

use std::fmt;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_sat::Budget;

use crate::cone::{Cone, Lit};
use crate::proof::Proof;

/// The members of a candidate class that the callers with an escalation ask a node against, at
/// most ([`ProveOpts::members`]). A proposed bound, not a measured one: it bounds the calls after
/// a refutation; see the design page `equivalence`.
pub const MEMBER_TRIES: u32 = 16;

/// The effort of a proof. Every limit counts conflicts or patterns, never time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProveOpts {
    /// Words of 64 patterns to simulate before SAT is asked. At least one word is run.
    pub sim_words: u32,
    /// The conflict budget of each SAT call of the sweep and of the first query of each goal.
    pub budget: Budget,
    /// The conflicts that the escalation of the open goals may use in total, 0 for no
    /// escalation. A goal that the first query leaves open is asked again in rounds, with the
    /// budget of a call doubled in each round, while the calls fit in what is left.
    pub escalation: u64,
    /// The members of a candidate class that a node of the second side is asked against at most,
    /// in order, until one is proved equal; 1 asks the representative only.
    pub members: u32,
    /// Whether the first side is reduced first (a gate proved equal to an earlier member of its
    /// class is replaced by it) and a node of the second side is then matched to a node of the
    /// first by its function over the merged points of its cone, before SAT.
    pub local: bool,
    /// The seed of the patterns.
    pub seed: u64,
}

/// One claim to decide, for every value of the leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Goal {
    /// The two literals are equal. The first is of the first side or a leaf.
    Equal(Lit, Lit),
    /// Both literals are 0.
    BothZero(Lit, Lit),
}

impl Goal {
    /// The two literals.
    #[must_use]
    pub fn lits(self) -> [Lit; 2] {
        let (Goal::Equal(a, b) | Goal::BothZero(a, b)) = self;
        [a, b]
    }

    /// The same claim about other literals.
    pub(crate) fn map(self, f: impl Fn(Lit) -> Lit) -> Goal {
        match self {
            Goal::Equal(a, b) => Goal::Equal(f(a), f(b)),
            Goal::BothZero(a, b) => Goal::BothZero(f(a), f(b)),
        }
    }
}

/// A pair that the caller expects to be equal: a gate of the second side (or its complement) and
/// a literal of the first. A hint is only a question to ask first: the two are merged only when
/// they are proved equal, so a wrong hint costs its query and never a wrong verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hint {
    /// The literal of the first side.
    pub a: Lit,
    /// The literal of the second side. A hint whose node is no gate of the second side is
    /// passed.
    pub b: Lit,
}

/// The goals over one cone.
#[derive(Clone, Copy, Debug)]
pub struct Task<'a> {
    /// The logic.
    pub cone: &'a Cone,
    /// The claims.
    pub goals: &'a [Goal],
    /// Pairs to ask first. The hints of one node are asked in the order of the list.
    pub hints: &'a [Hint],
    /// The effort.
    pub opts: &'a ProveOpts,
    /// Whether to stop at the first goal that stays open, for a caller that refuses the answer
    /// then. The goals after it are not asked (their simulation still runs), and there is no
    /// escalation and no second pass.
    pub stop_at_open: bool,
    /// Per goal the number of the word that it is a bit of, or [`Task::NO_WORD`]; empty when none is known. The
    /// word of a hard pair is asked as a question of its own ([`prove_shared`](crate::prove_shared) with
    /// [`ProveOpts::local`]). A guess is good enough.
    pub words: &'a [u32],
}

impl Task<'_> {
    /// The number for a goal that is no bit of a word.
    pub const NO_WORD: u32 = u32::MAX;
}

/// Why a goal is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The conflicts that the goal may use are spent.
    Budget,
    /// The goal was not asked ([`Task::stop_at_open`], [`simulate`](crate::simulate)).
    NotAsked,
}

/// The value of every leaf, one bit for each. A clone shares the bits: many goals fail under one pattern, and a
/// cone can have more leaves than a goal reads by some orders of magnitude.
#[derive(Clone, PartialEq, Eq)]
pub struct Assignment {
    words: Arc<[u64]>,
    len: usize,
}

impl Assignment {
    /// Where the bits are: one place for all clones.
    pub(crate) fn address(&self) -> *const u64 {
        self.words.as_ptr()
    }

    /// The number of leaves.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether there is no leaf.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The value of leaf `i`.
    ///
    /// # Panics
    /// Panics when `i` is no leaf.
    #[must_use]
    pub fn get(&self, i: usize) -> bool {
        assert!(i < self.len, "leaf {i} of {}", self.len);
        self.words[i / 64] >> (i % 64) & 1 == 1
    }

    /// The values in the order of the leaves.
    pub fn iter(&self) -> impl Iterator<Item = bool> + '_ {
        (0..self.len).map(|i| self.get(i))
    }
}

impl FromIterator<bool> for Assignment {
    fn from_iter<T: IntoIterator<Item = bool>>(values: T) -> Assignment {
        let mut words: Vec<u64> = Vec::new();
        let mut len = 0;
        for x in values {
            if len % 64 == 0 {
                words.push(0);
            }
            if let Some(w) = words.last_mut() {
                *w |= u64::from(x) << (len % 64);
            }
            len += 1;
        }
        let words = words.into();
        Assignment { words, len }
    }
}

impl fmt::Debug for Assignment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// The answer to one goal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The goal holds; it follows from the first `steps` steps of [`Outcome::proof`].
    Proved {
        /// The number of steps.
        steps: u32,
    },
    /// The goal fails under this assignment: the value of every leaf.
    Refuted(Assignment),
    /// No answer.
    Open(Cause),
}

impl Verdict {
    /// Whether the goal has no answer.
    #[must_use]
    pub fn is_open(&self) -> bool {
        matches!(self, Verdict::Open(_))
    }
}

/// What became of the hints of a task ([`Hint`]); the counts of several tasks add up.
///
/// Tasks with overlapping cones each count a hint of the overlap. A hint is asked only while its
/// node is not merged yet and only when hashing has not decided every goal, so
/// `proved_table + proved_sat + refuted + open` can be less than `given`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct HintCounts {
    /// The hints that name a gate of the second side.
    pub given: u64,
    /// The hints proved without a solver call: equal truth tables over the cell inputs, or
    /// literals that encode alike.
    pub proved_table: u64,
    /// The hints proved by an unsatisfiable solver call.
    pub proved_sat: u64,
    /// The hints refuted by simulation or by a solver counterexample.
    pub refuted: u64,
    /// The hints that the budget of a call left open at the first ask; the escalation asks them
    /// again, and one it proves stays counted here.
    pub open: u64,
}

impl HintCounts {
    /// The sum of two counts.
    #[must_use]
    pub fn plus(self, o: HintCounts) -> HintCounts {
        HintCounts {
            given: self.given.saturating_add(o.given),
            proved_table: self.proved_table.saturating_add(o.proved_table),
            proved_sat: self.proved_sat.saturating_add(o.proved_sat),
            refuted: self.refuted.saturating_add(o.refuted),
            open: self.open.saturating_add(o.open),
        }
    }
}

/// The steps of [`prove_shared`](crate::prove_shared) that call the solver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spent {
    /// The hints.
    Hints,
    /// The small goals before any pair.
    Small,
    /// The pairs of the first side.
    Reduce,
    /// The pairs of the second side against the first, with the budget of a call at most.
    Sweep,
    /// The open pairs that everything over them waits for, with more than that.
    Roots,
    /// The adders of words.
    Words,
    /// What waits over an open pair, once.
    Waiting,
    /// The goals, with the budget of a call.
    Goals,
    /// The open goals by their products.
    Products,
    /// The open goals and pairs, with more than that.
    Again,
}

impl Spent {
    /// All steps, in the order of a run.
    pub const ALL: [Spent; 10] = [
        Spent::Hints,
        Spent::Small,
        Spent::Reduce,
        Spent::Sweep,
        Spent::Roots,
        Spent::Words,
        Spent::Waiting,
        Spent::Goals,
        Spent::Products,
        Spent::Again,
    ];

    /// The name for a report.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Spent::Hints => "hints",
            Spent::Small => "small",
            Spent::Reduce => "reduce",
            Spent::Sweep => "sweep",
            Spent::Roots => "roots",
            Spent::Words => "words",
            Spent::Waiting => "waiting",
            Spent::Goals => "goals",
            Spent::Products => "products",
            Spent::Again => "again",
        }
    }

    /// Whether the conflicts are taken from the allowance ([`ProveOpts::escalation`]).
    #[must_use]
    pub fn is_charged(self) -> bool {
        matches!(self, Spent::Roots | Spent::Products | Spent::Again)
    }
}

/// The conflicts of each step of a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Conflicts([u64; Spent::ALL.len()]);

impl Conflicts {
    /// Those of step `of`.
    #[must_use]
    pub fn of(&self, of: Spent) -> u64 {
        self.0[of as usize]
    }

    pub(crate) fn add(&mut self, of: Spent, n: u64) {
        self.0[of as usize] += n;
    }

    /// The sum of two counts.
    #[must_use]
    pub fn plus(mut self, o: Conflicts) -> Conflicts {
        for (a, b) in self.0.iter_mut().zip(o.0) {
            *a += b;
        }
        self
    }

    /// Those that are taken from the allowance, or the others.
    #[must_use]
    pub fn sum(&self, charged: bool) -> u64 {
        let all = Spent::ALL.into_iter();
        all.filter(|s| s.is_charged() == charged)
            .map(|s| self.of(s))
            .sum()
    }
}

/// The work of a proof.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Whether any solver call used its budget without an answer. A call on a candidate pair
    /// that is exhausted only costs a merge; a call on a goal leaves it open.
    pub exhausted: bool,
    /// The pairs proved equal and merged by a solver call, a truth table or equal parities, on both
    /// sides.
    pub merged: u32,
    /// The gates merged by structural hashing.
    pub hashed: u32,
    /// The goals asked: all of them, or up to and including the one that stopped the proof.
    pub asked: u32,
    /// Whether the proof stopped before it asked every goal ([`Task::stop_at_open`]).
    pub stopped: bool,
    /// The rounds of the sweep of the second side: each asks the nodes that the round before
    /// refuted against every member it asked, after their counterexamples split the classes.
    pub rounds: u32,
    /// The second passes of [`ProveOpts::local`] that were not run (0 or 1) because the
    /// escalation allowance left could not pay one round of escalation (the rule is in the design
    /// page `equivalence`).
    pub second_skipped: u32,
    /// What became of the hints.
    pub hints: HintCounts,
    /// The conflicts by step, of [`prove_shared`](crate::prove_shared) only.
    pub conflicts: Conflicts,
    /// The open pairs without an open pair below them ([`prove_shared`](crate::prove_shared) only): after the
    /// first sweeps, and when what waits over them is asked.
    pub spots: [u32; 2],
    /// The words that were asked as questions of their own ([`Task::words`]).
    pub words_alone: u32,
    /// The goals that were answered as copies of other goals ([`prove_shared`](crate::prove_shared) only). The
    /// other counts are about the goals that were asked, and [`Outcome::proof`] has the steps of both.
    pub copies: u32,
}

/// The answer to a [`Task`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    /// The verdict on each goal, in the order of the goals.
    pub verdicts: Vec<Verdict>,
    /// The proved equalities in the order they were found, with what proves each.
    pub proof: Proof,
    /// The work.
    pub stats: Stats,
}

/// Why a task has no outcome.
#[derive(Clone, Debug)]
pub enum ProveError {
    /// The job was cancelled or its work budget is used (`KRN0002`, `KRN0003`).
    Job(Box<Diagnostic>),
    /// The values of the simulation do not fit in memory addressing.
    TooLarge,
}

impl From<Diagnostic> for ProveError {
    fn from(d: Diagnostic) -> ProveError {
        ProveError::Job(Box::new(d))
    }
}

impl fmt::Display for ProveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProveError::Job(d) => f.write_str(&d.message),
            ProveError::TooLarge => f.write_str("the simulation has more values than it can index"),
        }
    }
}

impl std::error::Error for ProveError {}
