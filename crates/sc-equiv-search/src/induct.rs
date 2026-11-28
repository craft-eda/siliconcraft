//! Induction with candidate lemmas, to a fixed point (untrusted).
//!
//! The candidates (the guarded form `first | gx | (g == other)`) are the lemmas the loop starts
//! from, after the houdini loop of Flanagan and Leino \[@houdini01\]: assume every surviving
//! lemma in a state, check each in the next state, drop every lemma that fails, repeat until
//! none fails. The lemmas are register and internal-signal correspondences found by a fixed
//! point as in \[@vaneijk00\]. A wrong lemma is never assumed for good: it is dropped,
//! and what is left is inductive. The answer is still only a candidate invariant; the
//! witness ([`crate::witness`]) goes to the certificate check, which decides.
//!
//! Items of the loop, all in the same guarded form `excuse | relation`:
//! - the candidate lemmas (excused by `first`, an x rail, or the `!g` of an excused
//!   equality `!g | a == b`);
//! - the bad properties of the AIG as `!bad` (never excused), so a bad that survives is
//!   proved. Only `Aig::bads` count; the outputs are not properties here;
//! - for each latch with a constant reset value, `first -> latch == reset value`. They say
//!   that a state with `first` set is the reset state, which makes the step from the reset
//!   state a real step. If one of them fails (`first` is not a reset marker), nothing is
//!   proved.
//!
//! Each step round also simulates 64 states around frame 0 of the solver model (the model's
//! own and 63 with random inputs, half of them with a few latches flipped); a state in which
//! every live item holds is a counterexample to induction too, so every live item that one of
//! its successors violates is dropped (`lanes_drop`). The fixed point is the same; the
//! rounds are fewer.
//!
//! Base case: every item holds in the reset state (frame 0 from the reset values; a free
//! latch is free). Step case: all surviving items at frame 0 (from free latches) imply each
//! item at frame 1. The reset step is excused by `first`, so a lemma that is false only
//! there survives (it is checked from the reset state in the step case instead).
//!
//! Cost. `n` items, `V` the number of variables of the AIG, `B` the bads. Encoding: linear in
//! the cones of the items, once for the base solver and once for the step solver, a constant
//! number of clauses per item and guard. Base: `n` solver calls. Step: at most `n + 1` rounds,
//! because a round that finds a model drops every item the model violates, at least one. A
//! round costs one solver call, `O(n)` to pass one assumption per item, `O(V)` to copy the
//! model out of the solver and `O(n)` to evaluate the items on it, plus the scan of the
//! assumptions for the unsatisfiable core, plus two passes over the AIG and the items for the
//! lanes. The worst case (one drop per round) is
//! `O(n * (n + V))` besides the solver; there is no all-pairs comparison and no
//! re-encoding. With [`StepCheck::Each`] and a reset marker `first` a round builds the reduced
//! model of `induct/step.rs` (speculative reduction, sweeping, one small solver per call; its cost is
//! there), and so does an AIG without latches, where the swept step calls replace the base
//! case; otherwise without a marker it encodes the step case again (linear in the cones of
//! the live items) and makes one call with one assumption per live item. Proofs are read off the
//! surviving items: `O(n)`.
//!
//! What bounds a run: [`SearchBudget::rounds`] the step rounds, [`SearchBudget::conflicts`]
//! every solver call, and [`SearchBudget::work`] the whole run, in work units: the internal
//! job is charged one unit and the conflicts of each solver call, and the solver stops inside
//! a call when the units are used (the result is `Work`). The stop point depends on the
//! input only, never on the host. [`SearchBudget::backstop`] is the wall-clock hang guard of the whole run
//! and no part of a decision: a watchdog thread cancels the job at the deadline (if the
//! thread cannot start there is no watchdog, and the check before each solve bounds the run
//! between calls only), and the result is `Time`. The certificate decides, so a stop can only
//! empty the result.
//!
//! When a budget is used up the result holds no lemma and no proof: a half-done loop is not
//! inductive.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::simulate::{SimCache, SimModel};
use sc_equiv_aig::{Aig, Init, Lit, RailMap};
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, Lit as SLit, Model, SatResult, SatSolver};
use sc_sim::Values;

use crate::candidate::Candidate;
use crate::cover::{self, CoverParams, CoverReport, Cube, Cut};
use crate::sat::Cnf;
use crate::{SearchBudget, SearchStop};

mod prov;
mod rootx;
mod step;
mod sweepexport;
mod sweeplog;
mod sweepsupport;
#[doc(hidden)]
pub use sweepexport::{ExportedPair, LEAVES_HEADER, PairLeaves, export_pairs, pair_leaves};
#[doc(hidden)]
pub use sweeplog::{
    CONE_CAP, Dump, DumpError, ExhaustedPair, NO_SCOPE, PROBE_HEADER, ProbeRow, ScopeTable,
    SweepCall, SweepEnd, SweepEvent, TSV_HEADER, parse_dump, probe, probe_lits, sides_label,
    write_dump,
};
#[doc(hidden)]
pub use sweepsupport::{SIM, Support, SupportRow, cone_latches, support_rows};

pub use prov::Witness;
use prov::{Fold, Parents, Prov};
pub use rootx::RootX;

/// The result of [`induct`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Induction {
    /// The candidates that survive: together they are inductive. Empty when `stopped` is set
    /// or the reset markers fail.
    pub lemmas: Vec<Candidate>,
    /// The indices (in `Aig::bads`) of the bad properties the lemmas imply never to be set,
    /// in increasing order.
    pub proves: Vec<u32>,
    /// The number of step-case solver calls.
    pub rounds: u32,
    /// The items dropped by the solver models and by the lanes around them.
    pub drops: Drops,
    /// Why the loop stopped without a fixed point, if it did.
    pub stopped: Option<SearchStop>,
    /// One entry per step round, in order, the last one also when the budget cut it short.
    pub log: Vec<RoundLog>,
    /// The work units the loop used (one per solver call plus its conflicts), of this loop
    /// only: [`Staged::paired`] has the units of the first loop.
    pub work: u64,
    /// Every item the loop dropped, in the order of the drops: the round, the cause and the
    /// item. One entry per item at most, so its size is bounded by the items of the loop.
    pub dropped: Vec<Dropped>,
    /// The roots of the drops (see `induct/prov.rs`), by item id, with the number of dropped
    /// items that descend from each. Filled with `dropped`.
    pub roots: Vec<RootRow>,
    /// The x evidence of the roots that have a stored witness state ([`RootX`]); only for the
    /// loops that report their drops.
    pub root_x: Vec<RootX>,
    /// The provenance of the drops while the loop runs.
    prov: Prov,
    /// The drops as item indices while the loop runs; [`finish_drops`] turns them into
    /// `dropped`.
    raw_drops: Vec<(u32, DropCause, usize)>,
    /// The items whose step call ran out of conflicts since the last [`note_drops`].
    exhausted_now: Vec<usize>,
}

/// Why an item was dropped ([`Induction::dropped`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DropCause {
    /// The base case: the item is violated in the reset state, or its call ran out.
    Base,
    /// The item is violated one step after the reset state (round 1 of the reduced model).
    Reset,
    /// The call of the item in a step round (the second one, for a step call) ran out of
    /// conflicts; no counterexample was found.
    Exhausted,
    /// A counterexample to induction: a solver model or a lane around one violates it.
    Cti,
    /// A counterexample to induction that an earlier loop stored, replayed at the start of a
    /// round.
    Replay,
}

impl DropCause {
    /// The name in `drops.tsv`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            DropCause::Base => "base",
            DropCause::Reset => "reset",
            DropCause::Exhausted => "exhausted",
            DropCause::Cti => "cti",
            DropCause::Replay => "replay",
        }
    }
}

/// A dropped item: a reset marker, a bad property or a candidate.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DropItem {
    /// The marker `first -> latch == reset value`.
    Marker,
    /// The bad of `Aig::bads` with this index.
    Bad(u32),
    /// A candidate lemma.
    Cand(Candidate),
}

/// One entry of [`Induction::dropped`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Dropped {
    /// The round of the step case; 0 for the base case.
    pub round: u32,
    /// Why it was dropped.
    pub cause: DropCause,
    /// What was dropped.
    pub item: DropItem,
    /// The index of the item in the item set of its loop.
    pub id: u32,
    /// What the witness of the drop is.
    pub witness: Witness,
    /// The latest dropped parent: the item of the loop, dropped before, that the witness
    /// violates (see `induct/prov.rs`).
    pub parent: Option<u32>,
    /// The number of parents. 0 with a valid witness is a root.
    pub parents: u32,
    /// The index of the witness state in the store of counterexample states, if it is there.
    pub store: Option<u32>,
    /// The lowest item id among the roots this drop descends from.
    pub root: Option<u32>,
    /// The number of roots this drop descends from.
    pub roots: u32,
}

impl Dropped {
    /// The drop without its provenance: round, cause and item.
    #[must_use]
    pub fn key(&self) -> (u32, DropCause, DropItem) {
        (self.round, self.cause, self.item)
    }
}

/// A root of [`Induction::dropped`] and the number of drops that descend from it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RootRow {
    /// The drop of the root.
    pub dropped: Dropped,
    /// The dropped items with this root, not counting the root.
    pub descendants: u32,
}

/// The items a search dropped, by what refuted them.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Drops {
    /// Violated by a solver model.
    pub by_model: u64,
    /// Violated by a successor of a lane around a model (`lanes_drop`).
    pub by_lanes: u64,
    /// Violated by a successor of a counterexample state that an earlier loop stored
    /// (`replay`).
    pub replayed: u64,
}

/// Records the items live in `before` and dropped in `alive` as dropped in `round` for `cause`,
/// or for [`DropCause::Exhausted`] when their call ran out (`out.exhausted_now`). `O(items)`,
/// once per round and per phase of a round.
fn note_drops(out: &mut Induction, before: &[bool], alive: &[bool], round: u32, cause: DropCause) {
    let exhausted = std::mem::take(&mut out.exhausted_now);
    for (i, (&b, &a)) in before.iter().zip(alive).enumerate() {
        if b && !a {
            let c = if exhausted.binary_search(&i).is_ok() {
                DropCause::Exhausted
            } else {
                cause
            };
            out.raw_drops.push((round, c, i));
        }
    }
}

/// Turns the recorded drops of a loop over `cands` into [`Induction::dropped`]. The items are
/// the reset markers (one per latch with a constant reset value), the bads, then the
/// candidates, as [`items`] builds them.
fn finish_drops(out: &mut Induction, aig: &Aig, cands: &[Candidate]) {
    let map = DropMap::new(aig, cands);
    for (round, cause, i) in std::mem::take(&mut out.raw_drops) {
        let d = map.dropped(&out.prov, round, cause, i);
        out.dropped.push(d);
    }
    let by_id: std::collections::HashMap<u32, Dropped> =
        out.dropped.iter().map(|d| (d.id, *d)).collect();
    out.roots = out
        .prov
        .descendants()
        .into_iter()
        .filter_map(|(id, descendants)| {
            by_id.get(&id).map(|&dropped| RootRow {
                dropped,
                descendants,
            })
        })
        .collect();
}

/// The item list of a loop as [`DropItem`]s: the reset markers, the bads, then the candidates.
struct DropMap {
    markers: usize,
    bads: usize,
    cands: Vec<Candidate>,
    /// The drops already given to the sink.
    seen: usize,
}

impl DropMap {
    fn new(aig: &Aig, cands: &[Candidate]) -> DropMap {
        DropMap {
            markers: aig
                .latches()
                .iter()
                .filter(|l| !matches!(l.init, Init::Free))
                .count(),
            bads: aig.bads().len(),
            cands: cands.to_vec(),
            seen: 0,
        }
    }

    /// The entry of the drop of item `i`; an item without provenance (every drop site records
    /// one) reads as [`Witness::Missing`] and fails a debug build.
    fn dropped(&self, prov: &Prov, round: u32, cause: DropCause, i: usize) -> Dropped {
        let r = prov.read(i);
        debug_assert!(r.is_some(), "item {i} was dropped without provenance");
        Dropped {
            round,
            cause,
            item: self.item(i),
            id: u32::try_from(i).unwrap_or(u32::MAX),
            witness: r.as_ref().map_or(Witness::Missing, |r| r.witness),
            parent: r.as_ref().and_then(|r| r.parent),
            parents: r.as_ref().map_or(0, |r| r.parents),
            store: r.as_ref().and_then(|r| r.store),
            root: r.as_ref().and_then(|r| r.root),
            roots: r.as_ref().map_or(0, |r| r.roots),
        }
    }

    fn item(&self, i: usize) -> DropItem {
        if i < self.markers {
            DropItem::Marker
        } else if i < self.markers + self.bads {
            DropItem::Bad(u32::try_from(i - self.markers).unwrap_or(u32::MAX))
        } else {
            DropItem::Cand(self.cands[i - self.markers - self.bads])
        }
    }
}

/// What one step round did.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct RoundLog {
    /// The live items at the start of the round.
    pub live: u64,
    /// The solver calls of the round.
    pub calls: u64,
    /// The calls that gave a counterexample.
    pub sat: u64,
    /// The calls that ran out of their conflict budget; each drops its item.
    pub exhausted: u64,
    /// The items the round dropped.
    pub dropped: u64,
    /// The conflicts of the round's calls.
    pub conflicts: u64,
    /// The assumption literals of the round's calls, summed over the calls.
    pub assumed: u64,
    /// The wall time of the round in milliseconds (a measurement, not part of the result).
    pub ms: u64,
    /// The items whose violation is the constant 0 in the reduced model: no call
    /// ([`StepCheck::Each`] with a reset marker).
    pub settled: u64,
    /// The calls of the sweep of the reduced model.
    pub sweep_calls: u64,
    /// The conflicts of the sweep calls (part of `conflicts`).
    pub sweep_conflicts: u64,
    /// The sweep calls that proved the pair equal.
    pub sweep_unsat: u64,
    /// The sweep calls that gave a difference.
    pub sweep_sat: u64,
    /// The sweep calls that ran out of conflicts.
    pub sweep_exhausted: u64,
    /// The sweep pairs that an earlier round of the loop had proved equal: taken without a
    /// call (`SweepCache`).
    pub kept_unsat: u64,
    /// The sweep pairs that an earlier round had shown different: taken without a call.
    pub kept_sat: u64,
    /// Of the merges, those under a guard (an x rail): `e ? k : p` for `e | k == p`.
    pub guarded: u64,
    /// The solvers of the item calls (a group of items whose cones meet).
    pub groups: u64,
    /// The nodes the sweep merged.
    pub merges: u64,
    /// The wall time of building and sweeping the reduced models in milliseconds (part of
    /// `ms`; a measurement, not part of the result).
    pub sweep_ms: u64,
    /// The step calls that ran out and were made again at the end of their group.
    pub retries: u64,
    /// The calls made again that were unsatisfiable: their items stay.
    pub retried: u64,
    /// The passes of the refinement of the step calls: a model that violates a hypothesis
    /// outside the start set of its call adds it and the call is made again
    /// (`induct/step.rs`).
    pub refines: u64,
    /// The items that stored counterexample states of earlier loops dropped at the start of
    /// the round (`replay`); not part of `dropped` (those are the drops of the calls and the
    /// lanes of the round).
    pub replayed: u64,
    /// The work units that the replay at the start of the round was charged (part of the work
    /// of the loop).
    pub replay_work: u64,
}

/// How the step case looks for a counterexample to induction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StepCheck {
    /// One call per round for a violation of any live item, under the conflict budget of the
    /// search; a call that runs out stops the search.
    Any,
    /// One check per live item per round, under the items live at the start of the round at
    /// frame 0, as the signal correspondence of `scorr` \[@mishchenko08\]. When `first` is a
    /// reset marker the round runs on the reduced model of `induct/step.rs`: an item whose violation
    /// the model makes the constant 0 needs no call, every other one gets a call of its own
    /// on its cone with this conflict budget. Otherwise the calls share a solver of the round
    /// that holds the hypotheses as clauses. A drop takes effect in the next round; a call
    /// that runs out for good (`step::retry_group`) drops its item. Dropping only weakens the set, and the round that drops
    /// nothing has checked every survivor against the final set.
    Each {
        /// The conflicts of one call.
        conflicts: u64,
        /// Whether each counterexample also drops what its lanes refute (`lanes_drop`).
        lanes: bool,
    },
}

#[derive(Clone, Copy)]
enum Rel {
    Equal(Lit, Lit),
    Inverse(Lit, Lit),
    Holds(Lit),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Reset,
    Prop(u32),
    Cand(usize),
}

struct Item {
    /// The item holds if any of these is 1.
    excuse: Vec<Lit>,
    rel: Rel,
    kind: Kind,
}

fn items(aig: &Aig, rails: &RailMap, first: Lit, cands: &[Candidate]) -> Vec<Item> {
    let mut out = Vec::new();
    for l in aig.latches() {
        let lit = Lit::new(l.var, false);
        let rel = match l.init {
            Init::Zero => Rel::Holds(!lit),
            Init::One => Rel::Holds(lit),
            Init::Free => continue,
        };
        out.push(Item {
            excuse: vec![!first],
            rel,
            kind: Kind::Reset,
        });
    }
    for (k, (_, bad)) in aig.bads().iter().enumerate() {
        out.push(Item {
            excuse: Vec::new(),
            rel: Rel::Holds(!*bad),
            kind: Kind::Prop(u32::try_from(k).unwrap_or(u32::MAX)),
        });
    }
    for (i, c) in cands.iter().enumerate() {
        let lemma = c.lemma(rails, first);
        let mut excuse = vec![lemma.first];
        excuse.extend(lemma.guards);
        let rel = match lemma.relation {
            Candidate::Equal(a, b) => Rel::Equal(a, b),
            Candidate::EqualWhen(..) | Candidate::Or2(..) | Candidate::Or3(..) => {
                unreachable!(
                    "`lemma` gives these as an `Equal` or a `Const` with excuses as guards"
                )
            }
            Candidate::Inverse(a, b) => Rel::Inverse(a, b),
            Candidate::Const(a, v) => Rel::Holds(if v { a } else { !a }),
        };
        out.push(Item {
            excuse,
            rel,
            kind: Kind::Cand(i),
        });
    }
    out
}

/// An item with its literals in one frame of a solver.
struct Enc {
    excuse: Vec<SLit>,
    rel: SRel,
}

#[derive(Clone, Copy)]
enum SRel {
    Eq(SLit, SLit),
    Ne(SLit, SLit),
    One(SLit),
}

fn encode(cnf: &mut Cnf<'_, BatSolver>, frame: usize, item: &Item) -> Enc {
    let excuse = item.excuse.iter().map(|&e| cnf.lit(frame, e)).collect();
    let rel = match item.rel {
        Rel::Equal(a, b) => SRel::Eq(cnf.lit(frame, a), cnf.lit(frame, b)),
        Rel::Inverse(a, b) => SRel::Ne(cnf.lit(frame, a), cnf.lit(frame, b)),
        Rel::Holds(a) => SRel::One(cnf.lit(frame, a)),
    };
    Enc { excuse, rel }
}

impl Enc {
    fn violated(&self, m: &Model) -> bool {
        if self.excuse.iter().any(|&e| m.lit_value(e)) {
            return false;
        }
        !match self.rel {
            SRel::Eq(a, b) => m.lit_value(a) == m.lit_value(b),
            SRel::Ne(a, b) => m.lit_value(a) != m.lit_value(b),
            SRel::One(a) => m.lit_value(a),
        }
    }

    /// A fresh literal that implies "the item is violated".
    fn violation(&self, s: &mut BatSolver) -> SLit {
        let v = SLit::pos(s.new_var());
        for &e in &self.excuse {
            s.add_clause(&[!v, !e]);
        }
        match self.rel {
            SRel::Eq(a, b) => {
                s.add_clause(&[!v, a, b]);
                s.add_clause(&[!v, !a, !b]);
            }
            SRel::Ne(a, b) => {
                s.add_clause(&[!v, !a, b]);
                s.add_clause(&[!v, a, !b]);
            }
            SRel::One(a) => s.add_clause(&[!v, !a]),
        }
        v
    }

    /// A fresh literal `act` with the clause `act -> the item holds`.
    fn hypothesis(&self, s: &mut BatSolver) -> SLit {
        let act = SLit::pos(s.new_var());
        let rel = match self.rel {
            SRel::Eq(a, b) => {
                let e = SLit::pos(s.new_var());
                s.add_clause(&[!e, !a, b]);
                s.add_clause(&[!e, a, !b]);
                e
            }
            SRel::Ne(a, b) => {
                let e = SLit::pos(s.new_var());
                s.add_clause(&[!e, a, b]);
                s.add_clause(&[!e, !a, !b]);
                e
            }
            SRel::One(a) => a,
        };
        let mut clause = vec![!act];
        clause.extend(&self.excuse);
        clause.push(rel);
        s.add_clause(&clause);
        act
    }
}

/// What one step round did, handed to the [`Progress`] sink when the round ends, so a run
/// that is cut off still leaves its rounds. Everything but the two times is a count of the
/// search, the same at every thread count.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RoundProgress {
    /// The loop, from 1 in the order the loops start (the first loop, then its covering
    /// batches, then the second loop of a staged run).
    pub loop_no: u32,
    /// The round of the loop, from 1.
    pub round: u32,
    /// The live candidates at the start of the round.
    pub candidates: u64,
    /// The step calls of the items.
    pub sat_calls: u64,
    /// The calls of the sweep of the reduced model.
    pub sweep_calls: u64,
    /// The conflicts of the sweep calls.
    pub sweep_conflicts: u64,
    /// The sweep calls that proved the pair equal.
    pub sweep_unsat: u64,
    /// The sweep calls that gave a difference.
    pub sweep_sat: u64,
    /// The sweep calls that ran out of conflicts.
    pub sweep_exhausted: u64,
    /// The sweep pairs taken from an earlier round, proved equal there.
    pub kept_unsat: u64,
    /// The sweep pairs taken from an earlier round, shown different there.
    pub kept_sat: u64,
    /// The step calls that gave a counterexample.
    pub sat: u64,
    /// The candidates the round dropped.
    pub drops: u64,
    /// The candidates still live at the end of the round.
    pub kept: u64,
    /// The candidates the stored counterexample states of earlier loops dropped before the
    /// round (not included in `drops`, subtracted in `kept`).
    pub replayed: u64,
    /// The work units of that replay.
    pub replay_work: u64,
    /// Whether the budget cut the round short.
    pub cut: bool,
    /// The wall time of the round in milliseconds (a measurement).
    pub ms: u64,
    /// The wall time of the slowest solver call of the round in microseconds (a
    /// measurement).
    pub slowest_call_us: u64,
}

/// The step calls between two rows of a phase ([`PhaseProgress`]): a phase gives at most one
/// row per this many calls, plus one at its end, so the rows are bounded by the items.
pub const PHASE_ROW_CALLS: u64 = 100;

/// The sweep calls between two `sweep_calls` rows. A sweep makes hundreds of thousands of
/// calls on a large design, so a stop inside it still leaves a record.
pub const SWEEP_ROW_CALLS: u64 = 10_000;

/// What one phase of a loop did, handed to the [`Progress`] sink when the phase ends (or, for
/// the calls of the base case and of a group, every [`PHASE_ROW_CALLS`] calls). Everything but
/// the two times is a count of the search, the same at every thread count.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct PhaseProgress {
    /// The loop, as in [`RoundProgress::loop_no`].
    pub loop_no: u32,
    /// The round of the loop from 1; 0 for the base case.
    pub round: u32,
    /// Whether the row is of the reset step of round 1 (else of the step case).
    pub reset: bool,
    /// `base_calls` (the base case, every [`PHASE_ROW_CALLS`] calls), `base` (its end),
    /// `model` (merge, reparam and the model of the round), `sweep_calls` (every
    /// [`SWEEP_ROW_CALLS`] sweep calls), `sweep` (its end), `hyps` (the hypotheses of
    /// the round), `calls` (the item calls of a group, every [`PHASE_ROW_CALLS`]), `group`
    /// (the end of a group of at least [`PHASE_ROW_CALLS`] calls, retries done), `groups` (the
    /// smaller groups of the round in one row) or `cut` (the part a stop ended: the base case,
    /// the sweep or a group).
    pub kind: &'static str,
    /// The group of the round, from 1 (rows `calls`, `group`, `cut` of a group; 0 in the
    /// others, also in the `cut` of the base case and of the sweep).
    pub group: u64,
    /// The groups the row sums up (row `groups`).
    pub groups: u64,
    /// The hypothesis literals of the round (row `hyps`).
    pub hyps: u64,
    /// The solver variables of the group at this row.
    pub group_vars: u64,
    /// The calls of the phase so far (of the group for `calls`, `group`, `cut`; of the sweep).
    pub calls: u64,
    /// Of those, the calls that gave a counterexample.
    pub sat: u64,
    /// Of those, the calls that ran out of conflicts (each drops its item or is made again).
    pub exhausted: u64,
    /// Of those, the calls that proved the pair equal (rows `sweep_calls`, `sweep`, `cut` of
    /// a sweep: `calls` is `unsat + sat + exhausted`).
    pub unsat: u64,
    /// The most variables the sweep solver held at the start of a call (rows of a sweep).
    pub solver_vars_max: u64,
    /// The conflicts of the sweep calls that proved the pair equal (rows of a sweep).
    pub conflicts_unsat: u64,
    /// The conflicts of the sweep calls that gave a counterexample.
    pub conflicts_sat: u64,
    /// The conflicts of the sweep calls that ran out of conflicts.
    pub conflicts_exhausted: u64,
    /// The sweep pairs that the cache of the loop had answered `Unsat` (taken without a call
    /// in mode `On`).
    pub kept_unsat: u64,
    /// The sweep pairs that it had answered with a difference.
    pub kept_sat: u64,
    /// The items dropped in the phase so far.
    pub drops: u64,
    /// The calls of the group that ran out and were made again.
    pub retries: u64,
    /// The refinement passes of the calls of the group (a hypothesis added after a model).
    pub refines: u64,
    /// The nodes the sweep merged.
    pub merges: u64,
    /// The AND nodes of the round's model (rows `model`, `sweep`, `hyps`).
    pub ands: u64,
    /// The AND nodes the sweep covers: the cones of the violations (rows `model`, `sweep`).
    pub swept: u64,
    /// The wall time of the phase so far in milliseconds (a measurement).
    pub ms: u64,
    /// The slowest solver call of the phase so far in microseconds (a measurement).
    pub slowest_call_us: u64,
}

/// One row handed to the sink of [`Progress`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Row {
    /// A round ended.
    Round(RoundProgress),
    /// A phase of a round (or of the base case) ended.
    Phase(PhaseProgress),
    /// An item was dropped: sent before the row of the round that dropped it (the base case
    /// and the first round together), in the order of [`Induction::dropped`].
    Drop(DropProgress),
}

/// One dropped item, handed to the [`Progress`] sink before the row of its round.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DropProgress {
    /// The loop, as in [`RoundProgress::loop_no`].
    pub loop_no: u32,
    /// What was dropped, with its round and cause ([`Induction::dropped`]).
    pub dropped: Dropped,
}

/// Where the loops report their rounds and phases ([`Row`]). The sink is called on the thread
/// of the loop, once per round and per phase and every [`PHASE_ROW_CALLS`] calls, so a sink
/// that appends a line to a file is bounded by the rounds and the items. The sink may borrow
/// from the caller (`'a`): it runs on the thread of the loop.
#[derive(Clone)]
pub struct Progress<'a> {
    sink: Arc<dyn Fn(&Row) + Send + Sync + 'a>,
    loops: Arc<AtomicU32>,
    /// Whether the loops send [`Row::Drop`] rows (the second loop of a staged run, over all
    /// simulation candidates, does not: its drops are not bounded by the paired candidates).
    drops: bool,
    /// The sink of the log of the sweep calls and the latch sides it labels them with.
    sweep: Option<SweepSink<'a>>,
}

/// The sink of the sweep log of a [`Progress`].
#[derive(Clone)]
struct SweepSink<'a> {
    f: Arc<dyn for<'e> Fn(&SweepEvent<'e>) + Send + Sync + 'a>,
    /// Per latch of the AIG of the loop, its side: 1 gold, 2 impl, 0 none.
    sides: Arc<[u8]>,
    /// The instance paths of the register names of the latches.
    scopes: Arc<ScopeTable>,
}

impl<'a> Progress<'a> {
    /// A sink that calls `f` for every row.
    pub fn new(f: impl Fn(&Row) + Send + Sync + 'a) -> Progress<'a> {
        Progress {
            sink: Arc::new(f),
            loops: Arc::new(AtomicU32::new(0)),
            drops: true,
            sweep: None,
        }
    }

    /// The same sink with a second one for the log of the sweep calls ([`SweepEvent`]): a row
    /// per call and the swept graph at the end of a sweep. `sides` gives per latch of the AIG
    /// of the loop its side (1 gold, 2 impl, anything else none). Without it the sweep makes
    /// none of the log. `names` gives per latch its register name (empty for none), for the
    /// `region` column.
    #[doc(hidden)]
    #[must_use]
    pub fn with_sweep_log(
        mut self,
        sides: Vec<u8>,
        names: &[String],
        f: impl for<'e> Fn(&SweepEvent<'e>) + Send + Sync + 'a,
    ) -> Progress<'a> {
        self.sweep = Some(SweepSink {
            f: Arc::new(f),
            sides: sides.into(),
            scopes: Arc::new(ScopeTable::new(names)),
        });
        self
    }

    /// The same sink and loop numbers, without the [`Row::Drop`] rows.
    #[must_use]
    fn without_drops(&self) -> Progress<'a> {
        Progress {
            drops: false,
            ..self.clone()
        }
    }
}

impl std::fmt::Debug for Progress<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Progress")
    }
}

struct Run<'p> {
    /// The sink and the number of this loop.
    progress: Option<(Progress<'p>, u32)>,
    /// How to turn an item index into a [`DropItem`] and how many drops the sink has seen;
    /// set with the sink (one entry per candidate, the items of the loop at most).
    drop_map: RefCell<Option<DropMap>>,
    /// The longest solver call since the last round started, in microseconds.
    slowest: Cell<u64>,
    /// The longest solver call since `begin_group`, in microseconds.
    group_slowest: Cell<u64>,
    start: Instant,
    budget: SearchBudget,
    /// The simulation model of the AIG of this loop, shared with the other users of the AIG.
    sim: SimCache,
    job: Job,
    timed_out: Arc<AtomicBool>,
    /// Dropping the sender stops the watchdog thread.
    stop: Option<Sender<()>>,
    watchdog: Option<JoinHandle<()>>,
}

impl<'p> Run<'p> {
    #[allow(
        clippy::disallowed_methods,
        reason = "wall time can only empty the result; the certificate decides. The watchdog thread only cancels the job and is joined on drop"
    )]
    fn new(budget: SearchBudget) -> Run<'p> {
        let job = Job::new(Some(budget.work));
        let timed_out = Arc::new(AtomicBool::new(false));
        let (stop, rx) = channel::<()>();
        let (j, flag, limit) = (job.clone(), Arc::clone(&timed_out), budget.backstop);
        // If the thread cannot start there is no watchdog: the check before each solve
        // still bounds the run between calls, but not a call in progress.
        let watchdog = std::thread::Builder::new()
            .name("equiv-induct-watchdog".to_owned())
            .spawn(move || {
                if rx
                    .recv_timeout(limit)
                    .is_err_and(|e| e == std::sync::mpsc::RecvTimeoutError::Timeout)
                {
                    flag.store(true, Ordering::SeqCst);
                    j.cancel();
                }
            })
            .ok();
        Run {
            progress: None,
            drop_map: RefCell::new(None),
            slowest: Cell::new(0),
            group_slowest: Cell::new(0),
            start: Instant::now(),
            budget,
            sim: SimCache::default(),
            job,
            timed_out,
            stop: Some(stop),
            watchdog,
        }
    }

    /// Why a call failed: the work budget when a charge went over it, else the hang guard,
    /// the caller's cancellation or, otherwise, the work budget of the job (the only other
    /// error of a call).
    fn stop_of(&self) -> SearchStop {
        // A charge that went over the budget is a work stop, whatever the clock did after it.
        if self.work() > self.budget.work {
            SearchStop::Work
        } else if self.timed_out.load(Ordering::SeqCst) {
            SearchStop::Time
        } else if self.job.is_cancelled() {
            SearchStop::Cancelled
        } else {
            SearchStop::Work
        }
    }

    fn solve(&self, s: &mut BatSolver, assume: &[SLit]) -> Result<SatResult, SearchStop> {
        let t = self.start.elapsed();
        self.before_call()?;
        let b = self
            .budget
            .conflicts
            .map_or(Budget::UNLIMITED, Budget::conflicts);
        let res = s.solve(assume, b, &self.job);
        self.note_call(t);
        match res {
            Ok(SatResult::Exhausted) => Err(SearchStop::Conflicts),
            Ok(r) => Ok(r),
            Err(_) => Err(self.stop_of()),
        }
    }

    /// Makes this run report its rounds to `progress`, as the next loop of it.
    fn report_to(mut self, progress: Option<&Progress<'p>>) -> Run<'p> {
        self.progress = progress.map(|p| (p.clone(), p.loops.fetch_add(1, Ordering::SeqCst) + 1));
        self
    }

    /// Notes the time of a call that started at `since` (time of the run).
    fn note_call(&self, since: Duration) {
        let us = u64::try_from(self.start.elapsed().saturating_sub(since).as_micros())
            .unwrap_or(u64::MAX);
        self.slowest.set(self.slowest.get().max(us));
        self.group_slowest.set(self.group_slowest.get().max(us));
    }

    /// Starts the accounting of a group of calls (or of the base case).
    fn begin_group(&self) {
        self.group_slowest.set(0);
    }

    /// The milliseconds since `since` (time of the run).
    fn ms_since(&self, since: Duration) -> u64 {
        u64::try_from(self.start.elapsed().saturating_sub(since).as_millis()).unwrap_or(u64::MAX)
    }

    /// Reports a phase to the sink, if there is one. `row.loop_no` is filled in.
    fn emit_phase(&self, mut row: PhaseProgress) {
        let Some((p, loop_no)) = &self.progress else {
            return;
        };
        row.loop_no = *loop_no;
        (p.sink)(&Row::Phase(row));
    }

    /// Whether this run logs its sweep calls.
    fn sweep_logging(&self) -> bool {
        self.progress
            .as_ref()
            .is_some_and(|(p, _)| p.sweep.is_some())
    }

    /// The side of each latch of the AIG of the loop when this run logs its sweep calls.
    fn sweep_sides(&self) -> Option<Arc<[u8]>> {
        let (p, _) = self.progress.as_ref()?;
        p.sweep.as_ref().map(|s| Arc::clone(&s.sides))
    }

    /// The scopes of the names of the latches when this run logs its sweep calls.
    fn sweep_scopes(&self) -> Option<Arc<ScopeTable>> {
        let (p, _) = self.progress.as_ref()?;
        p.sweep.as_ref().map(|s| Arc::clone(&s.scopes))
    }

    /// Reports a sweep call to the sweep log. `row.loop_no` is filled in.
    fn emit_call(&self, mut row: SweepCall) {
        let Some((p, loop_no)) = &self.progress else {
            return;
        };
        if let Some(s) = &p.sweep {
            row.loop_no = *loop_no;
            (s.f)(&SweepEvent::Call(&row));
        }
    }

    /// Reports the end of a sweep to the sweep log. `end.loop_no` is filled in.
    fn emit_end(&self, mut end: SweepEnd<'_>) {
        let Some((p, loop_no)) = &self.progress else {
            return;
        };
        if let Some(s) = &p.sweep {
            end.loop_no = *loop_no;
            (s.f)(&SweepEvent::End(&end));
        }
    }

    /// Starts the accounting of a round.
    fn begin_round(&self) {
        self.slowest.set(0);
    }

    /// Reports the drops not yet reported (`raw` is the list of the loop so far) and then the
    /// round that ended with `log` to the sink, if there is one. The memory is that of the
    /// loop's own drop list; nothing is buffered here.
    fn end_round(
        &self,
        round: u32,
        log: &RoundLog,
        cut: bool,
        raw: &[(u32, DropCause, usize)],
        prov: &Prov,
    ) {
        let Some((p, loop_no)) = &self.progress else {
            return;
        };
        if let Some(map) = self.drop_map.borrow_mut().as_mut() {
            for &(r, cause, i) in &raw[map.seen.min(raw.len())..] {
                (p.sink)(&Row::Drop(DropProgress {
                    loop_no: *loop_no,
                    dropped: map.dropped(prov, r, cause, i),
                }));
            }
            map.seen = raw.len();
        }
        (p.sink)(&Row::Round(RoundProgress {
            loop_no: *loop_no,
            round,
            candidates: log.live,
            sat_calls: log.calls,
            sweep_calls: log.sweep_calls,
            sweep_conflicts: log.sweep_conflicts,
            sweep_unsat: log.sweep_unsat,
            sweep_sat: log.sweep_sat,
            sweep_exhausted: log.sweep_exhausted,
            kept_unsat: log.kept_unsat,
            kept_sat: log.kept_sat,
            sat: log.sat,
            drops: log.dropped,
            kept: log
                .live
                .saturating_sub(log.dropped.saturating_add(log.replayed)),
            replayed: log.replayed,
            replay_work: log.replay_work,
            cut,
            ms: log.ms,
            slowest_call_us: self.slowest.get(),
        }));
    }

    /// The hang guard check before a call (and the test seam that slows a call down).
    fn before_call(&self) -> Result<(), SearchStop> {
        #[cfg(test)]
        crate::slowdown::apply();
        if self.timed_out.load(Ordering::SeqCst) || self.start.elapsed() >= self.budget.backstop {
            return Err(SearchStop::Time);
        }
        Ok(())
    }

    /// The work units charged so far.
    fn work(&self) -> u64 {
        self.job.progress().done
    }

    /// Charges `units` of work outside a solver call and checks the hang guard, so a loop of
    /// the search that makes no call stops on the same budgets as a call does.
    fn charge(&self, units: u64) -> Result<(), SearchStop> {
        self.before_call()?;
        self.job.charge_checked(units).map_err(|_| self.stop_of())
    }
}

impl Run<'_> {
    /// A call with the conflict budget of `check`: the search's for [`StepCheck::Any`], where
    /// running out stops the search; the call's own for [`StepCheck::Each`], where running out
    /// is the answer [`SatResult::Exhausted`].
    fn solve_within(
        &self,
        s: &mut BatSolver,
        assume: &[SLit],
        check: StepCheck,
    ) -> Result<SatResult, SearchStop> {
        let StepCheck::Each { conflicts, .. } = check else {
            return self.solve(s, assume);
        };
        let t = self.start.elapsed();
        self.before_call()?;
        let res = s.solve(assume, Budget::conflicts(conflicts), &self.job);
        self.note_call(t);
        match res {
            Ok(r) => Ok(r),
            Err(_) => Err(self.stop_of()),
        }
    }
}

impl Drop for Run<'_> {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(h) = self.watchdog.take() {
            let _ = h.join();
        }
    }
}

/// Finds the largest inductive subset of `candidates` (and of the bad properties of `aig`),
/// and which bad properties it proves. `first` is 1 in the reset step. See the module
/// description for the cost. The same arguments give the same result.
#[must_use]
#[allow(
    clippy::needless_pass_by_value,
    reason = "the public interface takes the candidate list by value"
)]
pub fn induct(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    candidates: Vec<Candidate>,
    budget: &SearchBudget,
) -> Induction {
    induct_with(aig, rails, first, candidates, budget, StepCheck::Any)
}

/// The two loops of [`induct_staged`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Staged {
    /// The loop over the paired candidates alone, when there were two loops.
    pub paired: Option<Induction>,
    /// The loop whose lemmas and proofs count.
    pub last: Induction,
    /// Why the last loop that ran stopped, if it did. It stays set when the lemmas and proofs
    /// of the first loop are kept, because the stop still limits the proved set.
    pub stop: Option<SearchStop>,
    /// The later batches of [`induct_covered`], in order, also one that stopped. Empty
    /// otherwise.
    pub batches: Vec<Induction>,
    /// What the covering clauses did ([`induct_covered`]).
    pub cover: CoverReport,
}

/// [`induct_with`] in two loops: the pairs of names and registers alone to their fixed point
/// first, then their lemmas with the simulation candidates (repeats of a lemma dropped). A
/// simulation candidate equal to a pair that the first loop dropped joins the second loop
/// again, because a pair may be inductive only together with simulation candidates; if the
/// first loop stops on its budget, every pair joins the second. The second loop takes the time
/// left of `budget`. One loop when either list is empty. A first loop that ends at its fixed
/// point is inductive by itself: when it proves every bad the second loop does not run, and
/// when the second loop stops on its budget the lemmas and proofs of the first count (`last`
/// then keeps the log, rounds and drops of the second loop).
#[must_use]
pub fn induct_staged(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    paired: Vec<Candidate>,
    simulated: Vec<Candidate>,
    budget: &SearchBudget,
    check: StepCheck,
) -> Staged {
    staged_loops(
        aig,
        rails,
        first,
        paired,
        simulated,
        budget,
        check,
        None,
        None,
        &SimCache::new(),
    )
}

fn merge_candidates(mut seeds: Vec<Candidate>, more: Vec<Candidate>) -> Vec<Candidate> {
    let mut seen: HashSet<Candidate> = seeds.iter().copied().collect();
    seeds.extend(more.into_iter().filter(|c| seen.insert(*c)));
    seeds
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the inputs of `induct_staged`, the recorder of the covering clauses and the shared \
              model; the two loops of one staging"
)]
fn staged_loops(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    paired: Vec<Candidate>,
    simulated: Vec<Candidate>,
    budget: &SearchBudget,
    check: StepCheck,
    cover: Option<&CoverParams>,
    progress: Option<&Progress>,
    sim: &SimCache,
) -> Staged {
    let mut report = CoverReport::default();
    if paired.is_empty() || simulated.is_empty() {
        let all = merge_candidates(paired, simulated);
        let (last, batches, _) = covered_loop(
            aig,
            rails,
            first,
            &all,
            budget,
            check,
            cover,
            &mut report,
            progress,
            sim,
        );
        let stop = batches.iter().find_map(|b| b.stopped).or(last.stopped);
        return Staged {
            paired: None,
            last,
            stop,
            batches,
            cover: report,
        };
    }
    #[allow(
        clippy::disallowed_methods,
        reason = "wall time only splits the hang guard; the certificate decides"
    )]
    let started = Instant::now();
    let (one, batches, store) = covered_loop(
        aig,
        rails,
        first,
        &paired,
        budget,
        check,
        cover,
        &mut report,
        progress,
        sim,
    );
    // The first fixed point is inductive by itself: when it proves every bad there is nothing
    // for the second loop to add, and when the second loop stops its proofs still stand.
    let first_result = |log: Vec<RoundLog>, rounds: u32, drops: Drops, work: u64| Induction {
        lemmas: one.lemmas.clone(),
        proves: one.proves.clone(),
        rounds,
        drops,
        stopped: None,
        log,
        work,
        dropped: Vec::new(),
        roots: Vec::new(),
        root_x: Vec::new(),
        prov: Prov::default(),
        raw_drops: Vec::new(),
        exhausted_now: Vec::new(),
    };
    if one.stopped.is_none() && one.proves.len() == aig.bads().len() {
        let last = first_result(Vec::new(), 0, Drops::default(), 0);
        return Staged {
            paired: Some(one),
            last,
            stop: None,
            batches,
            cover: report,
        };
    }
    let seeds = if one.stopped.is_some() {
        paired
    } else {
        one.lemmas.clone()
    };
    let used = one.work + batches.iter().map(|b| b.work).sum::<u64>();
    let rest = SearchBudget {
        work: budget.work.saturating_sub(used),
        backstop: budget.backstop.saturating_sub(started.elapsed()),
        ..*budget
    };
    // The second loop has other items, but the states that dropped items in the first replay
    // against them all the same. No cube is recorded (`max_ctis` 0): nothing reads them.
    let rec = cover.zip(store).map(|(p, store)| {
        let mut r = Recorder::new(rails, first, &CoverParams { max_ctis: 0, ..*p });
        r.store = store;
        r.begin(false);
        RefCell::new(r)
    });
    let mut last = induct_run_on(
        aig,
        rails,
        first,
        &merge_candidates(seeds, simulated),
        &rest,
        check,
        rec.as_ref(),
        None,
        progress.map(Progress::without_drops).as_ref(),
        sim,
    );
    // Each finished fixed point is inductive by itself: keep the one that proves more (the
    // second on a tie), and the first when the second stops.
    let stop = last.stopped;
    let first_better = last.stopped.is_some() || one.proves.len() > last.proves.len();
    if first_better && one.stopped.is_none() {
        last = first_result(
            std::mem::take(&mut last.log),
            last.rounds,
            last.drops,
            last.work,
        );
    }
    Staged {
        paired: Some(one),
        last,
        stop,
        batches,
        cover: report,
    }
}

/// `induct_rec` on `cands`; with `cover`, loops of covering clauses (see [`induct_covered`]).
/// Returns the finished loop with the most proved bads (the earlier on a tie; the last loop,
/// with no lemma, when none finished) and every other loop in order, probes included.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the inputs of the loop, the bounds of the covering clauses and their report; one \
              loop over the batches"
)]
fn covered_loop(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    cands: &[Candidate],
    budget: &SearchBudget,
    check: StepCheck,
    cover: Option<&CoverParams>,
    report: &mut CoverReport,
    progress: Option<&Progress>,
    sim: &SimCache,
) -> (Induction, Vec<Induction>, Option<CtiStore>) {
    let Some(cover) = cover else {
        return (
            induct_run_on(
                aig, rails, first, cands, budget, check, None, None, progress, sim,
            ),
            Vec::new(),
            None,
        );
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "wall time only splits the hang guard; the certificate decides"
    )]
    let started = Instant::now();
    let rec = RefCell::new(Recorder::new(rails, first, cover));
    let mut all: Vec<Candidate> = cands.to_vec();
    let mut used = 0u64;
    let mut handled = 0;
    // The batch slots used: a probe that goes on as the final loop uses two (it and the loop it
    // replaces), so `max_batches` and the report keep their meaning.
    let mut batch = 0usize;
    // Every loop in order, and the finished one with the most proved bads (the earlier on a tie).
    let mut loops: Vec<Induction> = Vec::new();
    let mut best: Option<usize> = None;
    let mut final_next = false;
    loop {
        let rest = SearchBudget {
            work: budget.work.saturating_sub(used),
            backstop: budget.backstop.saturating_sub(started.elapsed()),
            ..*budget
        };
        if !loops.is_empty() && rest.work == 0 {
            // No work left for another loop.
            if best.is_none()
                && let Some(l) = loops.last_mut()
            {
                l.stopped = Some(SearchStop::Work);
            }
            break;
        }
        // Every loop but the last one allowed stops at the end of its first round that
        // recorded a CTI: its lemmas are not used, only the CTIs.
        let probe = !final_next && batch + 1 < cover.max_batches;
        rec.borrow_mut().begin(probe);
        // At the end of the round that gives a probe its first CTIs, `settle` makes their
        // covering clauses. When none is new, the probe goes on as the final loop instead of a
        // new loop repeating its rounds; the work this saves stays for later loops. The clauses
        // are kept for the code below, so they are made once.
        let stash: RefCell<Option<Settled>> = RefCell::new(None);
        let known: HashSet<Candidate> = all.iter().copied().collect();
        let from = handled;
        let settle = |cubes: &[Cube]| -> bool {
            let s = settle_cover(sim, aig, rails, cover, &known, &cubes[from..], cubes.len());
            let none = s.new.is_empty();
            *stash.borrow_mut() = Some(s);
            none
        };
        let mut ind = induct_run_on(
            aig,
            rails,
            first,
            &all,
            &rest,
            check,
            Some(&rec),
            probe.then_some(&settle as SettleFn<'_>),
            progress,
            sim,
        );
        let (early, fresh, went_on) = {
            let r = rec.borrow();
            (r.probe_done(), r.fresh, r.went_on)
        };
        // The clauses of the probe's CTIs, made when it decided to go on or stopped.
        let mut settled = stash.take();
        if went_on && let Some(s) = settled.take() {
            // The probe's cubes are handled and counted as the loop before the final one would
            // have: the clauses after this loop are computed over the cubes recorded since.
            // `too_long` is counted once (the repeated loop would have counted its cubes again).
            handled = s.cubes;
            s.add_to(report);
        }
        batch += if went_on { 2 } else { 1 };
        used += ind.work;
        if early {
            ind.lemmas.clear();
            ind.proves.clear();
        }
        let stopped = ind.stopped.is_some();
        // A model without bads has nothing proved: a probe of it is not finished.
        let all_proved = !aig.bads().is_empty() && ind.proves.len() == aig.bads().len();
        if !stopped && !early && best.is_none_or(|k| ind.proves.len() > loops[k].proves.len()) {
            best = Some(loops.len());
        }
        loops.push(ind);
        if stopped || fresh == 0 || all_proved || batch >= cover.max_batches {
            break;
        }
        // The clauses of the CTIs this loop recorded.
        let total = rec.borrow().cubes.len();
        let settled = match settled {
            Some(s) if s.cubes == total => s,
            _ => {
                let r = rec.borrow();
                settle_cover(sim, aig, rails, cover, &known, &r.cubes[handled..], total)
            }
        };
        handled = total;
        settled.add_to(report);
        let new = settled.new;
        if new.is_empty() && !early {
            break;
        }
        // A probe with nothing new to add runs the same candidates to their fixed point.
        final_next = new.is_empty();
        all.extend(new);
    }
    rec.borrow().report_to(report, batch);
    let result = loops.remove(best.unwrap_or(loops.len().saturating_sub(1)));
    let store = std::mem::take(&mut rec.borrow_mut().store);
    (result, loops, Some(store))
}

/// Decides at the end of a probe's round, from all the CTIs recorded so far, whether the probe
/// goes on as the final loop.
type SettleFn<'a> = &'a dyn Fn(&[Cube]) -> bool;

/// The covering clauses of the CTIs recorded since a loop began, as [`settle_cover`] counts
/// them.
struct Settled {
    /// The number of CTIs recorded in all when the clauses were made.
    cubes: usize,
    pairs: u64,
    triples: u64,
    /// The clauses that no earlier loop had.
    new: Vec<Candidate>,
}

impl Settled {
    /// Counts the pairs and triples in the report.
    fn add_to(&self, report: &mut CoverReport) {
        report.pairs += self.pairs;
        report.triples += self.triples;
    }
}

/// The clauses of `cubes` that are not in `known`; `total` is the number of CTIs recorded so
/// far.
fn settle_cover(
    sim: &SimCache,
    aig: &Aig,
    rails: &RailMap,
    cover: &CoverParams,
    known: &HashSet<Candidate>,
    cubes: &[Cube],
    total: usize,
) -> Settled {
    let clauses = if cubes.is_empty() {
        cover::Clauses::default()
    } else {
        cover::cover_clauses_on(sim.get(aig), rails, cubes, &cover.sim)
    };
    let (pairs, triples) = (clauses.pairs.len() as u64, clauses.triples.len() as u64);
    let new = clauses
        .pairs
        .into_iter()
        .chain(clauses.triples)
        .filter(|c| !known.contains(c))
        .collect();
    Settled {
        cubes: total,
        pairs,
        triples,
        new,
    }
}

/// The CTIs of the x claims of a run: the cubes the covering clauses are made from.
#[derive(Debug)]
struct Recorder {
    rails: RailMap,
    first: Lit,
    max_cube: usize,
    max_ctis: usize,
    /// The CTIs the running loop may still record.
    room: usize,
    /// The variables of the x latches of the rails.
    xvars: HashSet<u32>,
    /// Per item of the loop that is running, the literal of an x claim `l == 0` (it is
    /// violated when `l` is 1 at frame 1).
    claim: Vec<Option<Lit>>,
    /// Per item, whether the loop has recorded a CTI of it (one for each claim and loop).
    done: Vec<bool>,
    cubes: Vec<Cube>,
    too_long: u32,
    /// Whether the running loop stops at the end of its first round that records a CTI.
    probe: bool,
    /// The CTIs the running loop has recorded.
    fresh: usize,
    /// Whether the running loop began as a probe and went on as the final loop.
    went_on: bool,
    /// The cubes the running loop has cut, kept or not: they are bounded too.
    cuts: usize,
    /// The states that dropped an item in the step rounds of all loops so far.
    store: CtiStore,
}

/// The frame-0 states (latches, then inputs) and the inputs of frame 1 of the counterexamples to
/// induction of the step rounds that dropped an item, kept for the loops that follow
/// ([`replay`]).
///
/// Memory: a state is `(latches + 2 * inputs)` bits, and one is stored per dropped item at most
/// (a solver model, or a lane that dropped an item). The store holds at most `cap_bytes`, set
/// from the AIG of the run by [`replay_cap_bytes`]: the bytes that one wave of [`replay`] holds
/// in flight anyway. So the store is bounded by the design (linear in its variables) and not
/// by its number of items, and it never exceeds the working set of the replay that reads it;
/// later loops add nothing once it is full.
#[derive(Debug, Default)]
struct CtiStore {
    /// Bits per state; 0 until the first state.
    width: usize,
    /// The most bytes the states may take; `None` (no bound) only in the unit tests of
    /// [`replay`].
    cap_bytes: Option<usize>,
    /// Per state, `width.div_ceil(64)` words.
    bits: Vec<u64>,
    count: usize,
}

/// The bytes the store of counterexample states may take: [`REPLAY_WAVE`] batches in flight
/// hold 16 bytes per variable each (a word per node of kernel values, the words of the state
/// and the inputs), and the store may hold as many bytes as that.
fn replay_cap_bytes(aig: &Aig) -> usize {
    (aig.num_vars() as usize + 1)
        .saturating_mul(16)
        .saturating_mul(REPLAY_WAVE)
}

impl CtiStore {
    fn words(&self) -> usize {
        self.width.div_ceil(64)
    }

    /// Keeps the state (`state`, then the inputs of frame 0 and of frame 1) unless the store
    /// is full. Returns its index, `None` when it was not kept.
    fn push(&mut self, state: &[bool], inputs: &[bool], next_inputs: &[bool]) -> Option<u32> {
        let width = state.len() + inputs.len() + next_inputs.len();
        if self.count == 0 {
            self.width = width;
        }
        if width != self.width {
            return None;
        }
        let bytes = (self.count + 1)
            .saturating_mul(self.words())
            .saturating_mul(8);
        if self.cap_bytes.is_some_and(|c| bytes > c) {
            return None;
        }
        let at = self.bits.len();
        self.bits.resize(at + self.words(), 0);
        for (k, &b) in state.iter().chain(inputs).chain(next_inputs).enumerate() {
            if b {
                self.bits[at + k / 64] |= 1 << (k % 64);
            }
        }
        self.count += 1;
        u32::try_from(self.count - 1).ok()
    }

    fn bit(&self, state: usize, k: usize) -> bool {
        self.bits[state * self.words() + k / 64] >> (k % 64) & 1 == 1
    }
}

impl Recorder {
    fn new(rails: &RailMap, first: Lit, p: &CoverParams) -> Recorder {
        Recorder {
            rails: rails.clone(),
            first,
            max_cube: p.max_cube,
            max_ctis: p.max_ctis,
            room: p.max_ctis,
            xvars: rails.iter().map(|(_, x)| x.var()).collect(),
            claim: Vec::new(),
            done: Vec::new(),
            cubes: Vec::new(),
            too_long: 0,
            probe: false,
            fresh: 0,
            went_on: false,
            cuts: 0,
            store: CtiStore::default(),
        }
    }

    /// The start of a loop: its own room for CTIs.
    fn begin(&mut self, probe: bool) {
        self.probe = probe;
        self.went_on = false;
        self.fresh = 0;
        self.cuts = 0;
        self.room = self.max_ctis;
        self.done.fill(false);
    }

    /// The batches, CTIs and over-long cubes of the whole run.
    fn report_to(&self, report: &mut CoverReport, batch: usize) {
        report.batches = u32::try_from(batch).unwrap_or(u32::MAX);
        report.ctis = u32::try_from(self.cubes.len()).unwrap_or(u32::MAX);
        report.too_long = self.too_long;
    }

    /// A probe goes on as the final loop: the state a fresh final loop starts with (see
    /// [`Recorder::begin`]), the recorded cubes kept, so later CTIs are recorded as a repeated
    /// loop would record them.
    fn go_on(&mut self) {
        self.begin(false);
        self.went_on = true;
    }

    /// Whether the running loop is a probe that has its CTIs.
    fn probe_done(&self) -> bool {
        self.probe && self.fresh > 0
    }

    /// The x claims among the items of the next loop: a candidate `x == 0` of an x latch.
    fn prepare(&mut self, aig: &Aig, items: &[Item], cands: &[Candidate]) {
        self.claim = items
            .iter()
            .map(|it| match it.kind {
                Kind::Cand(i) => match cands[i] {
                    Candidate::Const(l, false) if self.xvars.contains(&l.var()) => Some(l),
                    _ => None,
                },
                Kind::Reset | Kind::Prop(_) => None,
            })
            .collect();
        self.done = vec![false; items.len()];
        self.store.cap_bytes.get_or_insert(replay_cap_bytes(aig));
    }

    /// Whether the CTI of item `k` is wanted.
    fn wants(&self, k: usize) -> bool {
        self.room > 0
            && self.cuts < 4 * self.max_ctis
            && self.claim.get(k).is_some_and(Option::is_some)
            && !self.done[k]
    }

    /// Records the CTI (`state` per latch, `inputs` per input) of the x claim `k`.
    fn record(&mut self, aig: &Aig, k: usize, state: &[bool], inputs: &[bool]) {
        let Some(claim) = self.claim[k] else {
            return;
        };
        self.done[k] = true;
        self.cuts += 1;
        match cover::cube_of(
            aig,
            &self.rails,
            self.first,
            claim,
            state,
            inputs,
            self.max_cube,
        ) {
            Cut::Cube(c) => {
                // The same cube gives the same clauses.
                if !self.cubes.contains(&c) {
                    self.room -= 1;
                    self.fresh += 1;
                    self.cubes.push(c);
                }
            }
            Cut::TooLong => {
                self.room -= 1;
                self.too_long += 1;
            }
            Cut::NotViolated => {}
        }
    }
}

/// [`induct_staged`] with covering clauses for its first loop (the only loop when one of the
/// two lists is empty). The x claims that the step case refutes give counterexamples to
/// induction (CTIs, recorded for each loop, at most `cover.max_ctis` each). The clauses of two and
/// three literals that exclude a CTI and that no sampled valid state falsifies
/// ([`cover::cover_clauses`]) join the candidates, and the loop runs again from all candidates
/// (the houdini loop \[@houdini01\]). Every loop but the last one allowed stops at the end of the
/// first round that records a CTI (a probe: only its CTIs are used), so the loops that cannot keep
/// the claims cost a few rounds. The loops end when one finishes with no new CTI, proves every bad
/// or stops on its budget, or `cover.max_batches` loops have run. The result is the finished
/// loop with the most proved bads, the earlier on a tie; a loop that stops on its budget gives
/// nothing. A clause is a candidate only: what a finished loop proves is inductive and the
/// certificate decides. The same arguments give the same result.
#[must_use]
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of `induct_staged` and the bounds of the covering clauses"
)]
pub fn induct_covered(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    paired: Vec<Candidate>,
    simulated: Vec<Candidate>,
    budget: &SearchBudget,
    check: StepCheck,
    cover: &CoverParams,
    progress: Option<&Progress>,
) -> Staged {
    induct_covered_on(
        &SimCache::new(),
        aig,
        rails,
        first,
        paired,
        simulated,
        budget,
        check,
        cover,
        progress,
    )
}

/// [`induct_covered`] with the simulation model of `aig` in `sim`, which the caller shares with
/// the other simulations of the same AIG (`regpair::seeds_with_record_on`).
#[must_use]
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of `induct_covered` and the shared model"
)]
pub fn induct_covered_on(
    sim: &SimCache,
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    paired: Vec<Candidate>,
    simulated: Vec<Candidate>,
    budget: &SearchBudget,
    check: StepCheck,
    cover: &CoverParams,
    progress: Option<&Progress>,
) -> Staged {
    staged_loops(
        aig,
        rails,
        first,
        paired,
        simulated,
        budget,
        check,
        Some(cover),
        progress,
        sim,
    )
}

/// [`induct`] with the step case of `check`. With [`StepCheck::Each`] the result is an
/// inductive subset, not always the largest: an item whose call runs out for good is dropped.
#[must_use]
#[allow(
    clippy::needless_pass_by_value,
    reason = "the public interface takes the candidate list by value"
)]
pub fn induct_with(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    candidates: Vec<Candidate>,
    budget: &SearchBudget,
    check: StepCheck,
) -> Induction {
    induct_with_on(
        &SimCache::new(),
        aig,
        rails,
        first,
        candidates,
        budget,
        check,
    )
}

/// [`induct_with`] with the simulation model of `aig` in `sim`.
#[must_use]
#[allow(
    clippy::needless_pass_by_value,
    reason = "the public interface takes the candidate list by value"
)]
pub fn induct_with_on(
    sim: &SimCache,
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    candidates: Vec<Candidate>,
    budget: &SearchBudget,
    check: StepCheck,
) -> Induction {
    induct_run_on(
        aig,
        rails,
        first,
        &candidates,
        budget,
        check,
        None,
        None,
        None,
        sim,
    )
}

/// [`induct_with`] that records the CTIs of the x claims in `rec`.
#[cfg(test)]
fn induct_rec(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    candidates: &[Candidate],
    budget: &SearchBudget,
    check: StepCheck,
    rec: Option<&RefCell<Recorder>>,
) -> Induction {
    induct_run(
        aig, rails, first, candidates, budget, check, rec, None, None,
    )
}

/// `induct_rec` that reports each round to `progress`.
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of `induct_rec` and the sink"
)]
#[cfg(test)]
fn induct_run(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    candidates: &[Candidate],
    budget: &SearchBudget,
    check: StepCheck,
    rec: Option<&RefCell<Recorder>>,
    settle: Option<SettleFn<'_>>,
    progress: Option<&Progress>,
) -> Induction {
    induct_run_on(
        aig,
        rails,
        first,
        candidates,
        budget,
        check,
        rec,
        settle,
        progress,
        &SimCache::new(),
    )
}

/// `induct_run` with the simulation model of `aig` in `sim`.
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of `induct_run` and the shared model"
)]
fn induct_run_on(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    candidates: &[Candidate],
    budget: &SearchBudget,
    check: StepCheck,
    rec: Option<&RefCell<Recorder>>,
    settle: Option<SettleFn<'_>>,
    progress: Option<&Progress>,
    sim: &SimCache,
) -> Induction {
    let mut run = Run::new(*budget).report_to(progress);
    run.sim = sim.clone();
    if progress.is_some_and(|p| p.drops) {
        *run.drop_map.borrow_mut() = Some(DropMap::new(aig, candidates));
    }
    let mut out = Induction {
        lemmas: Vec::new(),
        proves: Vec::new(),
        rounds: 0,
        drops: Drops::default(),
        stopped: None,
        log: Vec::new(),
        work: 0,
        dropped: Vec::new(),
        roots: Vec::new(),
        root_x: Vec::new(),
        prov: Prov::default(),
        raw_drops: Vec::new(),
        exhausted_now: Vec::new(),
    };
    match fixed_point(
        aig, rails, first, candidates, &run, check, true, rec, settle, &mut out,
    ) {
        Ok((lemmas, proves)) => {
            out.lemmas = lemmas.into_iter().map(|i| candidates[i]).collect();
            out.proves = proves;
        }
        Err(stop) => out.stopped = Some(stop),
    }
    finish_drops(&mut out, aig, candidates);
    if progress.is_some_and(|p| p.drops)
        && let Some(r) = rec
    {
        let its = items(aig, rails, first, candidates);
        out.root_x = rootx::root_x(
            sim.get(aig),
            aig,
            rails,
            &its,
            &out.roots,
            &r.borrow().store,
        );
    }
    out.work = run.work();
    out
}

#[allow(
    clippy::too_many_lines,
    reason = "the base case, the step encoding and the loop share their tables"
)]
#[allow(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "the loop's inputs; `reduce` only switches the step encoding for the tests"
)]
fn fixed_point(
    aig: &Aig,
    rails: &RailMap,
    first: Lit,
    cands: &[Candidate],
    run: &Run,
    check: StepCheck,
    reduce: bool,
    rec: Option<&RefCell<Recorder>>,
    settle: Option<SettleFn<'_>>,
    out: &mut Induction,
) -> Result<(Vec<usize>, Vec<u32>), SearchStop> {
    let items = items(aig, rails, first, cands);
    if let Some(r) = rec {
        r.borrow_mut().prepare(aig, &items, cands);
    }
    let n = items.len();
    let mut alive = vec![true; n];
    out.prov = Prov::new(n);
    // The kernel model of the lanes and of the replay: made once for the whole fixed point.
    let sim = LaneSim::new(run.sim.clone());

    // A latch-free AIG on the reduced model: a step call is the base query of its item on a
    // copy of the inputs (`step::Ctx::new`), so the swept step rounds decide the base case
    // too and the plain base calls, which do not sweep, are skipped.
    let latch_free_reduced = matches!(check, StepCheck::Each { .. })
        && reduce
        && aig.latches().is_empty()
        && first == Lit::FALSE;
    // Base case: every item holds in the reset state.
    let mut base = Cnf::new(aig, true, BatSolver::new());
    run.begin_group();
    let base_start = run.start.elapsed();
    let (mut base_calls, mut base_sat, mut base_out) = (0u64, 0u64, 0u64);
    let base_row = |kind: &'static str, calls: u64, sat: u64, exhausted: u64| {
        run.emit_phase(PhaseProgress {
            kind,
            calls,
            sat,
            exhausted,
            drops: sat + exhausted,
            ms: run.ms_since(base_start),
            slowest_call_us: run.group_slowest.get(),
            ..PhaseProgress::default()
        });
    };
    for (i, item) in items.iter().enumerate() {
        if latch_free_reduced {
            break;
        }
        let enc = encode(&mut base, 0, item);
        let v = enc.violation(base.solver_mut());
        let res = run.solve_within(base.solver_mut(), &[v], check);
        base_calls += 1;
        match res {
            Err(e) => {
                base_row("cut", base_calls, base_sat, base_out);
                return Err(e);
            }
            Ok(SatResult::Unsat(_)) => {}
            Ok(r @ (SatResult::Sat(_) | SatResult::Exhausted)) => {
                alive[i] = false;
                let w = if matches!(r, SatResult::Sat(_)) {
                    base_sat += 1;
                    Witness::Base
                } else {
                    base_out += 1;
                    Witness::BaseExhausted
                };
                out.prov.set(i, w, Parents::none(), None);
                out.raw_drops.push((0, DropCause::Base, i));
            }
        }
        if base_calls.is_multiple_of(PHASE_ROW_CALLS) {
            base_row("base_calls", base_calls, base_sat, base_out);
        }
    }
    if !latch_free_reduced {
        base_row("base", base_calls, base_sat, base_out);
    }

    // Step case: hypotheses at frame 0, a violation of a live item at frame 1.
    let lanes_on = !matches!(check, StepCheck::Each { lanes: false, .. });
    if let StepCheck::Each { conflicts, .. } = check
        && reduce
        && let Some(cx) = step::Ctx::new(aig, &items, first, rails)
    {
        reduced_rounds(
            &cx, run, &sim, conflicts, lanes_on, rec, settle, &mut alive, out,
        )?;
        return Ok(read_off(&items, &alive));
    }
    // `StepCheck::Any`: one solver, the hypotheses switched by assumptions.
    let mut held = match check {
        StepCheck::Any => Some(StepEnc::new(aig, &items, &alive, false)),
        StepCheck::Each { .. } => None,
    };
    while alive.iter().any(|&a| a) {
        if out.rounds >= run.budget.rounds {
            return Err(SearchStop::Rounds);
        }
        out.rounds += 1;
        let round = u64::from(out.rounds);
        run.begin_round();
        let started = run.start.elapsed();
        let before = alive.clone();
        let mut log = RoundLog {
            live: alive.iter().filter(|&&a| a).count() as u64,
            ..RoundLog::default()
        };
        // `StepCheck::Each`: a solver of its own per round, with the items live at the start
        // of the round asserted at frame 0 (as `scorr` does per refinement round): no
        // assumption per hypothesis in each call.
        let mut fresh = match check {
            StepCheck::Any => None,
            StepCheck::Each { .. } => Some(StepEnc::new(aig, &items, &alive, true)),
        };
        let Some(enc) = held.as_mut().or(fresh.as_mut()) else {
            break;
        };
        let StepEnc {
            cnf,
            acts,
            next,
            ws,
            latch0,
            input0,
            any,
        } = enc;
        let conflicts0 = cnf.solver_mut().stats().conflicts;
        let lanes = Lanes {
            on: lanes_on,
            sim: &sim,
            aig,
            items: &items,
            latch0,
            input0,
            rec: None,
        };
        let result = match check {
            StepCheck::Any => {
                let mut assume: Vec<SLit> = acts
                    .iter()
                    .zip(&alive)
                    .map(|(&a, &live)| if live { a } else { !a })
                    .collect();
                assume.push(*any);
                let res = run.solve(cnf.solver_mut(), &assume);
                log.calls = 1;
                log.assumed = assume.len() as u64;
                match res {
                    Ok(SatResult::Sat(model)) => {
                        log.sat = 1;
                        let d = lanes.refute(&model, next, &mut alive, &before, round, out);
                        assert!(
                            d > 0,
                            "the model satisfies some w, which implies a violated live item"
                        );
                        log.dropped = d;
                        Ok(())
                    }
                    Ok(_) => Ok(()),
                    Err(e) => Err(e),
                }
            }
            StepCheck::Each { .. } => {
                let mut result = Ok(());
                for i in 0..n {
                    if !alive[i] {
                        continue;
                    }
                    let Some(w) = ws[i] else {
                        continue;
                    };
                    let res = run.solve_within(cnf.solver_mut(), &[w], check);
                    log.calls += 1;
                    log.assumed += 1;
                    match res {
                        Ok(SatResult::Unsat(_)) => {}
                        Ok(SatResult::Sat(model)) => {
                            log.sat += 1;
                            log.dropped +=
                                lanes.refute(&model, next, &mut alive, &before, round, out);
                        }
                        Ok(SatResult::Exhausted) => {
                            log.exhausted += 1;
                            log.dropped += 1;
                            alive[i] = false;
                            out.exhausted_now.push(i);
                            out.prov.set(i, Witness::Exhausted, Parents::none(), None);
                        }
                        Err(e) => {
                            result = Err(e);
                            break;
                        }
                    }
                }
                result
            }
        };
        log.conflicts = cnf.solver_mut().stats().conflicts - conflicts0;
        log.ms = u64::try_from(run.start.elapsed().saturating_sub(started).as_millis())
            .unwrap_or(u64::MAX);
        // A round cut short by the budget is logged too, so the stats show where it stopped.
        out.log.push(log);
        note_drops(out, &before, &alive, out.rounds, DropCause::Cti);
        run.end_round(out.rounds, &log, result.is_err(), &out.raw_drops, &out.prov);
        result?;
        if log.dropped == 0 {
            break;
        }
    }

    Ok(read_off(&items, &alive))
}

/// The step rounds of [`StepCheck::Each`] on the reduced model of [`step`]: the first round
/// checks the step from the reset state, then every round the step with `first` at 0.
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of `fixed_point` that the rounds use"
)]
fn reduced_rounds(
    cx: &step::Ctx<'_>,
    run: &Run,
    sim: &LaneSim,
    conflicts: u64,
    lanes_on: bool,
    rec: Option<&RefCell<Recorder>>,
    settle: Option<SettleFn<'_>>,
    alive: &mut [bool],
    out: &mut Induction,
) -> Result<(), SearchStop> {
    let (latch0, input0) = (Vec::new(), Vec::new());
    let lanes = Lanes {
        on: lanes_on,
        sim,
        aig: cx.aig,
        items: cx.items,
        latch0: &latch0,
        input0: &input0,
        rec,
    };
    while alive.iter().any(|&a| a) {
        if out.rounds >= run.budget.rounds {
            return Err(SearchStop::Rounds);
        }
        out.rounds += 1;
        let round = u64::from(out.rounds);
        run.begin_round();
        let started = run.start.elapsed();
        let mut log = RoundLog {
            live: alive.iter().filter(|&&a| a).count() as u64,
            ..RoundLog::default()
        };
        let mut result = Ok(());
        let mut before = alive.to_vec();
        // The states that dropped items in earlier loops and in earlier rounds of this one,
        // before the calls of the round: a drop of the loop may have made one valid.
        if let Some(r) = rec {
            let work0 = run.work();
            let (d, stop) = replay(
                run,
                lanes.sim,
                cx.aig,
                cx.items,
                alive,
                &r.borrow().store,
                &mut out.prov,
            );
            log.replayed = d;
            log.replay_work = run.work().saturating_sub(work0);
            out.drops.replayed += d;
            result = stop;
            note_drops(out, &before, alive, out.rounds, DropCause::Replay);
            before.copy_from_slice(alive);
        }
        // Without a latch there is no reset state: the step is the whole check.
        if result.is_ok() && round == 1 && cx.first.is_some() {
            result = step::run_round(
                cx,
                run,
                conflicts,
                &lanes,
                step::Mode::Reset,
                alive,
                round,
                &mut log,
                out,
            );
            note_drops(out, &before, alive, out.rounds, DropCause::Reset);
            before.copy_from_slice(alive);
        }
        if result.is_ok() {
            result = step::run_round(
                cx,
                run,
                conflicts,
                &lanes,
                step::Mode::Step,
                alive,
                round,
                &mut log,
                out,
            );
        }
        note_drops(out, &before, alive, out.rounds, DropCause::Cti);
        log.ms = u64::try_from(run.start.elapsed().saturating_sub(started).as_millis())
            .unwrap_or(u64::MAX);
        out.log.push(log);
        run.end_round(out.rounds, &log, result.is_err(), &out.raw_drops, &out.prov);
        result?;
        // A probe ends at the first round that gave it a CTI, unless the clauses of its CTIs
        // add nothing: then it goes on as the loop that would repeat it.
        if let Some(r) = rec
            && r.borrow().probe_done()
        {
            let go_on = settle.is_some_and(|f| f(&r.borrow().cubes));
            if !go_on {
                break;
            }
            r.borrow_mut().go_on();
        }
        // Without a latch no call takes a hypothesis, so a drop changes no other answer: one
        // round is the fixed point.
        if log.dropped == 0 || cx.first.is_none() {
            break;
        }
    }
    Ok(())
}

/// The lemmas and proved bads of the surviving items; none when a reset marker failed.
fn read_off(items: &[Item], alive: &[bool]) -> (Vec<usize>, Vec<u32>) {
    let pinned_fail = items
        .iter()
        .zip(alive)
        .any(|(it, &a)| it.kind == Kind::Reset && !a);
    if pinned_fail {
        return (Vec::new(), Vec::new());
    }
    let lemmas = items
        .iter()
        .zip(alive)
        .filter_map(|(it, &a)| match it.kind {
            Kind::Cand(i) if a => Some(i),
            _ => None,
        })
        .collect();

    // A bad is proved when its property item survived: the items are in bad order.
    let proves = items
        .iter()
        .zip(alive)
        .filter_map(|(it, &a)| match it.kind {
            Kind::Prop(k) if a => Some(k),
            _ => None,
        })
        .collect();
    (lemmas, proves)
}

/// The step case of the items in one solver: each item at frame 0 as a hypothesis and at
/// frame 1 as a violation.
struct StepEnc<'a> {
    cnf: Cnf<'a, BatSolver>,
    /// Per item, the literal that switches its hypothesis on (empty when `fixed`).
    acts: Vec<SLit>,
    /// Per item, its literals at frame 1 (`None`: an item outside `alive` when `fixed`).
    next: Vec<Option<Enc>>,
    /// Per item, a literal that implies its violation at frame 1 (and its hypothesis).
    ws: Vec<Option<SLit>>,
    /// The state and inputs of frame 0, read from each model for the lane simulation.
    latch0: Vec<SLit>,
    input0: Vec<SLit>,
    /// A literal that implies the violation of some item.
    any: SLit,
}

impl<'a> StepEnc<'a> {
    /// The step case of `items`. With `fixed`, the hypotheses of the `alive` items are
    /// clauses of the solver (no item outside `alive` gets one, and no item can be switched
    /// off); without, every item's hypothesis is switched by its `acts` literal. Linear in the
    /// cones of the items.
    fn new(aig: &'a Aig, items: &[Item], alive: &[bool], fixed: bool) -> StepEnc<'a> {
        let n = items.len();
        let mut cnf = Cnf::new(aig, false, BatSolver::new());
        let mut acts = Vec::with_capacity(n);
        let mut next = Vec::with_capacity(n);
        let mut ws = Vec::with_capacity(n);
        for (item, &live) in items.iter().zip(alive) {
            if fixed && !live {
                next.push(None);
                ws.push(None);
                continue;
            }
            let e0 = encode(&mut cnf, 0, item);
            let act = e0.hypothesis(cnf.solver_mut());
            let e1 = encode(&mut cnf, 1, item);
            let v = e1.violation(cnf.solver_mut());
            let s = cnf.solver_mut();
            let w = SLit::pos(s.new_var());
            s.add_clause(&[!w, v]);
            if fixed {
                s.add_clause(&[act]);
            } else {
                s.add_clause(&[!w, act]);
                acts.push(act);
            }
            next.push(Some(e1));
            ws.push(Some(w));
        }
        let latch0 = aig
            .latches()
            .iter()
            .map(|l| cnf.lit(0, Lit::new(l.var, false)))
            .collect();
        let input0 = aig
            .inputs()
            .map(|(_, v)| cnf.lit(0, Lit::new(v, false)))
            .collect();
        let any = SLit::pos(cnf.solver_mut().new_var());
        let mut clause = vec![!any];
        clause.extend(ws.iter().flatten());
        cnf.solver_mut().add_clause(&clause);
        StepEnc {
            cnf,
            acts,
            next,
            ws,
            latch0,
            input0,
            any,
        }
    }
}

/// What a counterexample to induction needs to drop the items it refutes.
struct Lanes<'a> {
    /// Whether the lanes run at all; off, only the model refutes.
    on: bool,
    /// The kernel model and the values of the lanes, kept for the fixed point.
    sim: &'a LaneSim,
    aig: &'a Aig,
    items: &'a [Item],
    latch0: &'a [SLit],
    input0: &'a [SLit],
    /// Where the CTIs of the x claims go, if they are recorded.
    rec: Option<&'a RefCell<Recorder>>,
}

impl Lanes<'_> {
    /// Drops every live item that `model` violates at frame 1, and every live item that the
    /// lanes around it refute (`lanes_drop`). `h_r` are the items live at the start of the
    /// round, the hypotheses of the calls. Returns the number dropped.
    fn refute(
        &self,
        model: &Model,
        next: &[Option<Enc>],
        alive: &mut [bool],
        h_r: &[bool],
        round: u64,
        out: &mut Induction,
    ) -> u64 {
        let mut by_model = Vec::new();
        for (k, (live, enc)) in alive.iter_mut().zip(next).enumerate() {
            if *live && enc.as_ref().is_some_and(|e| e.violated(model)) {
                *live = false;
                by_model.push(k);
            }
        }
        out.drops.by_model += by_model.len() as u64;
        let state: Vec<bool> = self.latch0.iter().map(|&l| model.lit_value(l)).collect();
        let frame0_in: Vec<bool> = self.input0.iter().map(|&l| model.lit_value(l)).collect();
        let by_lanes = lanes_drop(
            self.sim,
            self.aig,
            self.items,
            alive,
            &state,
            &frame0_in,
            round,
            None,
            &mut out.prov,
            &Event {
                model: &by_model,
                h_r,
                store: None,
                lanes: self.on,
            },
        );
        out.drops.by_lanes += by_lanes;
        by_model.len() as u64 + by_lanes
    }
}

/// One drop event for [`lanes_drop`]: the items a solver model dropped (already dead in
/// `alive`), the items live at the start of the round that the model must satisfy, where the
/// model state is stored, and whether the lanes drop items.
pub(super) struct Event<'a> {
    pub model: &'a [usize],
    pub h_r: &'a [bool],
    pub store: Option<u32>,
    pub lanes: bool,
}

/// The simulation of the lanes and of the replay on the kernel: the model of the AIG, made when
/// first asked and kept for the whole fixed point, and the values of the lanes, reused by
/// every counterexample. One word per variable, 64 lanes.
///
/// Memory: the kernel graph of the AIG (24 bytes per node) and one word per node of values for
/// the lanes; a batch of the replay in flight has one more word per node.
#[derive(Default)]
struct LaneSim {
    cache: SimCache,
    values: std::sync::Mutex<Option<Values>>,
}

impl LaneSim {
    fn new(cache: SimCache) -> LaneSim {
        LaneSim {
            cache,
            values: std::sync::Mutex::new(None),
        }
    }

    fn model(&self, aig: &Aig) -> &SimModel {
        self.cache.get(aig)
    }
}

/// The two frames of one batch of 64 lanes: `inputs0` and `state` per input and latch give the
/// values of frame 0, which `at_frame0` reads and answers `None` to stop or a value for the
/// next closure; the state is then moved by one step and `inputs1` give frame 1, whose values
/// `at_frame1` reads. The result is that of `at_frame1`, or `None` when `at_frame0` stopped.
/// `O(size)` per frame.
fn two_frames<S, R>(
    model: &SimModel,
    values: &mut Values,
    inputs0: &[u64],
    state: &[u64],
    inputs1: &[u64],
    at_frame0: impl FnOnce(&dyn Fn(Lit) -> u64) -> Option<S>,
    at_frame1: impl FnOnce(S, &dyn Fn(Lit) -> u64) -> R,
) -> Option<R> {
    let mut st = state.to_vec();
    model.seq().step(values, &mut st, |i, row| {
        row[0] = inputs0.get(i).copied().unwrap_or(0);
    });
    let mid = at_frame0(&|l| model.word(values, l, 0))?;
    model.seq().step(values, &mut st, |i, row| {
        row[0] = inputs1.get(i).copied().unwrap_or(0);
    });
    Some(at_frame1(mid, &|l| model.word(values, l, 0)))
}

/// [`two_frames`] where `at_frame0` answers its value and whether frame 1 is needed: when it is
/// not, the state is not stepped again. Returns the value of `at_frame0` and the result of
/// `at_frame1`, if it ran. `O(size)` for frame 0, and again for frame 1 when it ran.
fn two_frames_if<S, R>(
    model: &SimModel,
    values: &mut Values,
    inputs0: &[u64],
    state: &[u64],
    inputs1: &[u64],
    at_frame0: impl FnOnce(&dyn Fn(Lit) -> u64) -> (S, bool),
    at_frame1: impl FnOnce(&S, &dyn Fn(Lit) -> u64) -> R,
) -> (S, Option<R>) {
    let mut st = state.to_vec();
    model.seq().step(values, &mut st, |i, row| {
        row[0] = inputs0.get(i).copied().unwrap_or(0);
    });
    let (mid, go) = at_frame0(&|l| model.word(values, l, 0));
    if !go {
        return (mid, None);
    }
    model.seq().step(values, &mut st, |i, row| {
        row[0] = inputs1.get(i).copied().unwrap_or(0);
    });
    let r = at_frame1(&mid, &|l| model.word(values, l, 0));
    (mid, Some(r))
}

/// The lanes in which `item` holds, with `w` the word of a literal.
fn holds(item: &Item, w: &dyn Fn(Lit) -> u64) -> u64 {
    let excused = item.excuse.iter().fold(0, |acc, &e| acc | w(e));
    let rel = match item.rel {
        Rel::Equal(a, b) => !(w(a) ^ w(b)),
        Rel::Inverse(a, b) => w(a) ^ w(b),
        Rel::Holds(a) => w(a),
    };
    excused | rel
}

/// The random lanes of one counterexample: the inputs of frame 0 (lane 0 is `inputs`), the state
/// (lane 0 is `state`, the upper lanes flipped at random) and the inputs of frame 1.
fn lane_words(state: &[bool], inputs: &[bool], round: u64) -> (Vec<u64>, Vec<u64>, Vec<u64>) {
    let ni = u32::try_from(inputs.len()).unwrap_or(u32::MAX);
    let nl = u32::try_from(state.len()).unwrap_or(u32::MAX);
    let seed =
        sc_kernel::Rng::new(round, "equiv-search.induct", sc_kernel::TaskKey(round)).next_u64();
    let r = sc_check::patterns::patterns(seed, ni.saturating_mul(2).saturating_add(nl), 6);
    let in0: Vec<u64> = (0..ni)
        .map(|i| (r.row(i)[0] & !1) | u64::from(inputs[i as usize]))
        .collect();
    let st0: Vec<u64> = (0..nl)
        .map(|k| {
            let w = r.row(2 * ni + k);
            let flip = w.iter().fold(!0u64, |a, &x| a & x) & 0xFFFF_FFFF_0000_0000;
            (if state[k as usize] { !0 } else { 0 }) ^ flip
        })
        .collect();
    let in1: Vec<u64> = (0..ni).map(|i| r.row(ni + i)[0]).collect();
    (in0, st0, in1)
}

/// The model items: its state is lane 0 at frame 0.
fn set_model_items(prov: &mut Prov, ev: &Event<'_>, fold: &Fold) {
    if !ev.model.is_empty() {
        let (w, p) = if fold.hr_ok & 1 == 1 {
            (Witness::Model, fold.parents(prov, 0))
        } else {
            (Witness::ModelInvalid, Parents::none())
        };
        for &k in ev.model {
            prov.set(k, w, p.clone(), ev.store);
        }
    }
}

/// Simulates 64 states around the frame 0 of a solver model (`state`, `inputs`): lane 0 is the
/// model's state and inputs, the other lanes take random inputs and, in half of them, a few
/// latches flipped. A lane counts only if every live item holds in it at frame 0, which makes
/// its successor a counterexample to induction like the model's; every live item that a
/// successor (frame 1, random inputs) violates is dropped (when `ev.lanes`). This is the rule of
/// the solver round applied to more states, so the fixed point does not change; it only takes
/// fewer rounds. Returns the number dropped. Two passes over the AIG and two over the items.
///
/// Provenance (`induct/prov.rs`): the items of `ev.model` get the model state as witness, checked
/// against `ev.h_r`; the lane drops get the lane chosen by `Fold::choose`. The dead set of both
/// is `!alive` as the call finds it, so the items the model dropped count and the lane drops of
/// the call do not.
#[allow(
    clippy::too_many_arguments,
    reason = "the kernel model, the AIG, the items and the frame-0 state of one counterexample, \
              the model's provenance and the lane drops"
)]
fn lanes_drop(
    sim: &LaneSim,
    aig: &Aig,
    items: &[Item],
    alive: &mut [bool],
    state: &[bool],
    inputs: &[bool],
    round: u64,
    rec: Option<&RefCell<Recorder>>,
    prov: &mut Prov,
    ev: &Event<'_>,
) -> u64 {
    let (in0, st0, in1) = lane_words(state, inputs, round);
    let model = sim.model(aig);
    let mut guard = sim
        .values
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let values = match &mut *guard {
        Some(v) => v,
        slot => slot.insert(
            Values::new(model.seq().graph(), 1).unwrap_or_else(|| panic!("values of the lanes")),
        ),
    };
    let alive_now: &[bool] = alive;
    // The valid lanes are read at frame 0, before the state is stepped. Frame 1 is simulated
    // only when the lanes drop items and some lane is valid: the provenance needs frame 0 only.
    let (fold, fails_by_item) = two_frames_if(
        model,
        values,
        &in0,
        &st0,
        &in1,
        |w0| {
            let h_r = (!ev.model.is_empty()).then_some(ev.h_r);
            let fold = Fold::new(items, alive_now, h_r, !0u64, w0);
            let go = ev.lanes && fold.valid != 0;
            (fold, go)
        },
        |fold, w1| -> Vec<u64> {
            items
                .iter()
                .zip(alive_now)
                .map(|(item, &live)| {
                    if live {
                        !holds(item, w1) & fold.valid
                    } else {
                        0
                    }
                })
                .collect()
        },
    );
    drop(guard);
    set_model_items(prov, ev, &fold);
    let Some(fails_by_item) = fails_by_item else {
        return 0;
    };
    let mut dropped = 0;
    // The lanes that dropped an item: the lowest failing lane of each item, as the search has
    // always chosen it; the provenance picks its own witness lane (`Fold::choose`) and never
    // changes what is recorded, stored or dropped. Lane 0 has the model's state and frame-0
    // inputs but random frame-1 inputs; the caller stores the model's own state with its own
    // frame-1 inputs, and lane 0 is stored here like the others, with the random ones.
    let mut dropping = 0u64;
    // The item, its search lane (stored) and its witness lane.
    let mut hits: Vec<(usize, u32, u32)> = Vec::new();
    for (k, live) in alive.iter_mut().enumerate() {
        if !*live {
            continue;
        }
        let fails = fails_by_item[k];
        if fails != 0 {
            *live = false;
            dropped += 1;
            let lane = fails.trailing_zeros();
            dropping |= 1 << lane;
            hits.push((k, lane, fold.choose(fails)));
            // The lane is a CTI of the item like the model's state.
            if let Some(r) = rec
                && r.borrow().wants(k)
            {
                let bit = |w: u64| w >> lane & 1 == 1;
                let lane_state: Vec<bool> = st0.iter().map(|&w| bit(w)).collect();
                let lane_in: Vec<bool> = in0.iter().map(|&w| bit(w)).collect();
                r.borrow_mut().record(aig, k, &lane_state, &lane_in);
            }
        }
    }
    let mut stored = [None; 64];
    if let Some(r) = rec {
        for lane in (0..64).filter(|l| dropping >> l & 1 == 1) {
            let bit = |w: u64| w >> lane & 1 == 1;
            let lane_state: Vec<bool> = st0.iter().map(|&w| bit(w)).collect();
            let lane_in: Vec<bool> = in0.iter().map(|&w| bit(w)).collect();
            let lane_next: Vec<bool> = in1.iter().map(|&w| bit(w)).collect();
            stored[lane] = r.borrow_mut().store.push(&lane_state, &lane_in, &lane_next);
        }
    }
    // The parents of a lane are computed once per lane: at most 64 per call.
    let mut by_lane: [Option<Parents>; 64] = std::array::from_fn(|_| None);
    for (k, lane, wlane) in hits {
        let p = by_lane[wlane as usize]
            .get_or_insert_with(|| fold.parents(prov, wlane))
            .clone();
        // The stored state is the search lane; the witness has a state of its own only when
        // it is that lane.
        let store = if wlane == lane {
            stored[lane as usize]
        } else {
            None
        };
        prov.set(k, Witness::Lane, p, store);
    }
    dropped
}

/// Replays the states of `store` (counterexamples to induction of earlier loops and rounds) against the
/// live items of a loop at the start of each of its rounds, and drops what they refute.
///
/// A stored state refutes an item as in `lanes_drop`: it counts only if every live item holds
/// in it (the hypotheses, new clauses included) and its successor under the stored inputs of
/// frame 1 violates the item. Such a state is a counterexample to induction for the item
/// under any subset of the live items, so the greatest fixed point of the loop does not change;
/// the loop starts nearer to it. A drop shrinks the hypotheses, so a state that was not valid
/// before may count after it: the waves run again until a whole pass drops nothing. An item
/// whose call ran out was never stored, and is called again.
///
/// This is Houdini \[@houdini01\] with the counterexample simulation of signal correspondence
/// \[@vaneijk00; @mishchenko08\]; keeping the states across loops is our bookkeeping.
///
/// Work: one unit per batch of 64 states and per pass (the unit of a solver call: a batch is two
/// passes over the AIG and one over the items, as much as the cone work of a call), charged to the
/// run before each wave, so the work budget stops it at a point that depends on the
/// store only; the hang guard is checked there too. Parallel over batches of 64 states (one
/// word per variable), in waves of [`REPLAY_WAVE`] batches; the drops of a wave are applied together in item order after it, so the result is
/// the same at any thread count. Memory: per batch in flight two words per variable
/// (`16 * vars` bytes), plus a wave's lists of failing items, at most `REPLAY_WAVE * items`
/// hits of `16` bytes, and the dead-item lists of the folds (`16` bytes per dead item with a
/// failing lane and batch); the parents are made once per winning item (a root set of
/// `roots / 8` bytes each). Time: per pass
/// `states / 64` batches of two passes over the AIG and one over the items.
///
/// Provenance: the dead set of a hit is the set dead at the start of its wave; the witness is
/// the stored state of the lowest batch that hits the item, with the lane chosen as in
/// `lanes_drop`. Returns the number of items dropped and, when a budget stopped it, the stop.
fn replay(
    run: &Run,
    sim: &LaneSim,
    aig: &Aig,
    items: &[Item],
    alive: &mut [bool],
    store: &CtiStore,
    prov: &mut Prov,
) -> (u64, Result<(), SearchStop>) {
    let batches: Vec<usize> = (0..store.count.div_ceil(64)).collect();
    let (ni, nl) = (aig.inputs().count(), aig.latches().len());
    if batches.is_empty() || store.width != nl + 2 * ni {
        return (0, Ok(()));
    }
    let model = sim.model(aig);
    let mut dropped = 0;
    loop {
        let mut changed = false;
        for wave in batches.chunks(REPLAY_WAVE) {
            // One unit per batch, before the wave runs: the charge depends on the store only,
            // never on the host, and the backstop is checked between waves.
            if let Err(stop) = run.charge(wave.len() as u64) {
                return (dropped, Err(stop));
            }
            let live: &[bool] = alive;
            let seen: &Prov = prov;
            let results = sc_kernel::try_map(wave, |_, &b| {
                Ok(replay_batch(model, aig, items, live, store, b))
            })
            .unwrap_or_default();
            // The winner of an item is the lowest batch of the wave that hits it; the parents
            // of the witness are computed once per winner, in parallel, from the dead set at
            // the start of the wave (`seen`, read only).
            let mut winner: Vec<Option<(usize, u32)>> = vec![None; items.len()];
            for (pos, r) in results.iter().enumerate() {
                for &(k, lane) in r.iter().flat_map(|r| &r.hits) {
                    winner[k].get_or_insert((pos, lane));
                }
            }
            let won: Vec<(usize, usize, u32)> = winner
                .iter()
                .enumerate()
                .filter_map(|(k, w)| w.filter(|_| alive[k]).map(|(pos, lane)| (k, pos, lane)))
                .collect();
            let parents = sc_kernel::try_map(&won, |_, &(_, pos, lane)| {
                Ok(results[pos]
                    .as_ref()
                    .map_or_else(Parents::none, |r| r.fold.parents(seen, lane)))
            })
            .unwrap_or_default();
            for (&(k, pos, lane), p) in won.iter().zip(parents) {
                alive[k] = false;
                dropped += 1;
                changed = true;
                let store_ix = u32::try_from(wave[pos] * 64).unwrap_or(u32::MAX) + lane;
                prov.set(k, Witness::Replay, p, Some(store_ix));
            }
        }
        if !changed {
            return (dropped, Ok(()));
        }
    }
}

/// The batches of 64 stored states one wave of [`replay`] works on at once.
const REPLAY_WAVE: usize = 64;

/// What one batch of [`replay`] keeps for the merge of its wave: the frame-0 fold (the dead
/// items that fail in each lane, `16` bytes per dead item with a failing lane) and the items it
/// refutes with the witness lane of each (`16` bytes per hit).
struct BatchHits {
    fold: Fold,
    hits: Vec<(usize, u32)>,
}

/// The live items that the successors of the valid states of batch `b` of `store` violate, with
/// the witness lane of each; `None` when no state of the batch is valid.
fn replay_batch(
    model: &SimModel,
    aig: &Aig,
    items: &[Item],
    alive: &[bool],
    store: &CtiStore,
    b: usize,
) -> Option<BatchHits> {
    let (ni, nl) = (aig.inputs().count(), aig.latches().len());
    let first = b * 64;
    let n = (store.count - first).min(64);
    let present = if n == 64 { !0u64 } else { (1u64 << n) - 1 };
    let col =
        |k: usize| -> u64 { (0..n).fold(0u64, |w, j| w | u64::from(store.bit(first + j, k)) << j) };
    let st0: Vec<u64> = (0..nl).map(&col).collect();
    let in0: Vec<u64> = (0..ni).map(|i| col(nl + i)).collect();
    let in1: Vec<u64> = (0..ni).map(|i| col(nl + ni + i)).collect();
    let mut values = Values::new(model.seq().graph(), 1)
        .unwrap_or_else(|| panic!("the values of a replay batch do not fit"));
    let (fold, hits) = two_frames_if(
        model,
        &mut values,
        &in0,
        &st0,
        &in1,
        |w0| {
            let fold = Fold::new(items, alive, None, present, w0);
            let go = fold.valid != 0;
            (fold, go)
        },
        |fold, w1| -> Vec<(usize, u32)> {
            items
                .iter()
                .zip(alive)
                .enumerate()
                .filter_map(|(k, (item, &live))| {
                    let fails = if live {
                        !holds(item, w1) & fold.valid
                    } else {
                        0
                    };
                    (fails != 0).then(|| (k, fold.choose(fails)))
                })
                .collect()
        },
    );
    hits.map(|hits| BatchHits { fold, hits })
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "small test designs"
)]
mod tests {
    use std::time::Duration;

    use sc_equiv_aig::{AigBuilder, LatchId, NameTable, Side, eval};

    use super::*;
    use crate::names::name_pairs;
    use crate::signature::candidates;
    use crate::simulate::{SimModel, lane_trace_raw};
    use crate::witness::{WitnessError, build, witness};

    fn budget() -> SearchBudget {
        SearchBudget {
            conflicts: None,
            work: u64::MAX,
            backstop: Duration::from_secs(60),
            rounds: 1000,
        }
    }

    /// Latches `a` (next `b`), `b` (holds) and `c` (next an input), all starting at 0, and the
    /// candidates that each is 0.
    fn lanes_design() -> (Aig, Vec<Candidate>) {
        let mut b = Aig::builder();
        let i = b.input("i");
        let a = b.latch("a", Init::Zero);
        let bb = b.latch("b", Init::Zero);
        let c = b.latch("c", Init::Zero);
        let (la, lb, lc) = (b.latch_lit(a), b.latch_lit(bb), b.latch_lit(c));
        b.set_next(a, lb);
        b.set_next(bb, lb);
        b.set_next(c, i);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let cands = vec![
            Candidate::Const(la, false),
            Candidate::Const(lb, false),
            Candidate::Const(lc, false),
        ];
        (aig, cands)
    }

    /// The scalar evaluation of one frame as it was before the lanes ran on the kernel: the
    /// reference of `two_frames`.
    fn eval_words_ref(aig: &Aig, inputs: &[u64], state: &[u64]) -> Vec<u64> {
        let n = aig.num_vars() as usize + 1;
        let word =
            |vals: &[u64], l: Lit| vals[l.var() as usize] ^ if l.is_negated() { !0 } else { 0 };
        let mut vals = vec![0u64; n];
        for v in 1..n {
            vals[v] = match aig.node(u32::try_from(v).unwrap_or(u32::MAX)) {
                Some(sc_equiv_aig::aig::Node::Input(i)) => inputs[i],
                Some(sc_equiv_aig::aig::Node::Latch(id)) => state[id.index()],
                Some(sc_equiv_aig::aig::Node::And(a, b)) => word(&vals, a) & word(&vals, b),
                None => 0,
            };
        }
        vals
    }

    #[test]
    fn two_frames_equal_the_scalar_evaluation_of_both_frames() {
        for case in 0..10u64 {
            let aig = crate::simulate::tests::random_aig(case, 4 + (case % 4) as usize);
            let model = SimModel::new(&aig);
            let (ni, nl) = (aig.num_inputs(), aig.latches().len());
            let rnd = |k: u64| sc_sim::mix(case ^ sc_sim::mix(k));
            let in0: Vec<u64> = (0..ni).map(|i| rnd(i as u64)).collect();
            let in1: Vec<u64> = (0..ni).map(|i| rnd(100 + i as u64)).collect();
            let st0: Vec<u64> = (0..nl).map(|k| rnd(200 + k as u64)).collect();
            let all = |w: &dyn Fn(Lit) -> u64| -> Vec<u64> {
                (0..=aig.num_vars())
                    .map(|v| w(Lit::new(v, false)))
                    .collect()
            };
            let mut values = Values::new(model.seq().graph(), 1).unwrap();
            let (got0, got1) = two_frames(
                &model,
                &mut values,
                &in0,
                &st0,
                &in1,
                |w0| Some(all(w0)),
                |v0, w1| (v0, all(w1)),
            )
            .unwrap();
            let v0 = eval_words_ref(&aig, &in0, &st0);
            let st1: Vec<u64> = aig
                .latches()
                .iter()
                .map(|l| v0[l.next.var() as usize] ^ if l.next.is_negated() { !0 } else { 0 })
                .collect();
            let v1 = eval_words_ref(&aig, &in1, &st1);
            assert_eq!(got0, v0, "case {case} frame 0");
            assert_eq!(got1, v1, "case {case} frame 1");
            // The values are reused for the next batch.
            let again = two_frames(
                &model,
                &mut values,
                &in1,
                &st1,
                &in0,
                |w0| Some(all(w0)),
                |v0, _| v0,
            )
            .unwrap();
            assert_eq!(again, eval_words_ref(&aig, &in1, &st1));
        }
    }

    #[test]
    fn the_lanes_drop_only_what_a_successor_of_a_valid_state_violates() {
        let (aig, cands) = lanes_design();
        let its = items(&aig, &RailMap::new(), Lit::FALSE, &cands);
        let cand = |k: usize| its.iter().position(|it| it.kind == Kind::Cand(k)).unwrap();
        // From a = b = c = 0 a successor sets c (random input) and nothing else.
        let mut alive = vec![true; its.len()];
        let n = lanes_drop(
            &LaneSim::default(),
            &aig,
            &its,
            &mut alive,
            &[false, false, false],
            &[false],
            1,
            None,
            &mut Prov::new(its.len()),
            &Event {
                model: &[],
                h_r: &[],
                store: None,
                lanes: true,
            },
        );
        assert_eq!(n, 1);
        assert_eq!(
            (alive[cand(0)], alive[cand(1)], alive[cand(2)]),
            (true, true, false)
        );
        // From b = 1 the successor sets a, but the state violates `b == 0`, a live item, so
        // it is no counterexample to induction and nothing is dropped.
        let mut alive = vec![true; its.len()];
        let n = lanes_drop(
            &LaneSim::default(),
            &aig,
            &its,
            &mut alive,
            &[false, true, false],
            &[false],
            1,
            None,
            &mut Prov::new(its.len()),
            &Event {
                model: &[],
                h_r: &[],
                store: None,
                lanes: true,
            },
        );
        assert_eq!(n, 0);
        assert!(alive.iter().all(|&a| a));
    }

    #[test]
    fn the_lanes_keep_the_fixed_point() {
        let (aig, cands) = lanes_design();
        let r = induct(&aig, &RailMap::new(), Lit::FALSE, cands.clone(), &budget());
        assert_eq!(r.stopped, None);
        assert_eq!(r.lemmas, cands[..2].to_vec());
        assert_eq!(r.drops.by_model + r.drops.by_lanes, 1);
    }

    fn wit(aig: &Aig, r: &Induction, rails: &RailMap, first: Lit) -> Aig {
        witness(aig, &r.lemmas, rails, first, &r.proves).unwrap_or_else(|e| panic!("{e:?}"))
    }

    fn xor1(b: &mut AigBuilder, x: Lit, y: Lit) -> Lit {
        let p = b.and(x, !y);
        let q = b.and(!x, y);
        !b.and(!p, !q)
    }

    fn xor2(b: &mut AigBuilder, x: Lit, y: Lit) -> Lit {
        let both = b.and(x, y);
        let or = !b.and(!x, !y);
        b.and(or, !both)
    }

    struct Design {
        aig: Aig,
        first: Lit,
        ids: Vec<LatchId>,
        lits: Vec<Lit>,
    }

    /// Two 2-bit counters with enable (gold `a`, impl `b`, different gates), `first` as the
    /// reset marker, and the bad `a1 != b1` (and `a0 & a1` when `extra`, reachable).
    fn two_counters(break_b: bool, extra: bool) -> Design {
        let mut b = Aig::builder();
        let en = b.input("en");
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let a: Vec<LatchId> = (0..2)
            .map(|i| b.latch(format!("a{i}"), Init::Zero))
            .collect();
        let c: Vec<LatchId> = (0..2)
            .map(|i| b.latch(format!("b{i}"), Init::Zero))
            .collect();
        let (a0, a1) = (b.latch_lit(a[0]), b.latch_lit(a[1]));
        let (b0, b1) = (b.latch_lit(c[0]), b.latch_lit(c[1]));
        let n = xor1(&mut b, a0, en);
        b.set_next(a[0], n);
        let carry = b.and(a0, en);
        let n = xor1(&mut b, a1, carry);
        b.set_next(a[1], n);
        let n = xor2(&mut b, b0, en);
        b.set_next(c[0], n);
        let carry = b.and(b0, if break_b { Lit::TRUE } else { en });
        let n = xor2(&mut b, b1, carry);
        b.set_next(c[1], n);
        let diff = xor1(&mut b, a1, b1);
        b.bad("diff", diff);
        if extra {
            let both = b.and(a0, a1);
            b.bad("both", both);
        }
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        Design {
            aig,
            first,
            ids: [a, c].concat(),
            lits: vec![a0, a1, b0, b1],
        }
    }

    fn good(d: &Design) -> Vec<Candidate> {
        vec![
            Candidate::Equal(d.lits[0], d.lits[2]),
            Candidate::Equal(d.lits[1], d.lits[3]),
        ]
    }

    /// Every bad of `w` except those in `skip` stays 0 on random traces from the reset state.
    fn never_bad(w: &Aig, skip: &[usize]) {
        for seed in 0..4 {
            let model = SimModel::new(w);
            for lane in 0..64 {
                let ev = eval(w, &lane_trace_raw(&model, seed, 24, lane));
                for k in 0..w.bads().len() {
                    if skip.contains(&k) {
                        continue;
                    }
                    for t in 0..24 {
                        assert!(!ev.bad_at(k, t), "bad {k} at step {t}");
                    }
                }
            }
        }
    }

    /// The conditions the certificate checks, as one base and one step query on the AIG.
    fn is_inductive(w: &Aig) -> bool {
        let run = Run::new(budget());
        let mut base = Cnf::new(w, true, BatSolver::new());
        let assume: Vec<SLit> = w.bads().iter().map(|(_, bad)| base.lit(0, *bad)).collect();
        let any = SLit::pos(base.solver_mut().new_var());
        let mut cl = vec![!any];
        cl.extend(&assume);
        base.solver_mut().add_clause(&cl);
        let base_ok = matches!(
            run.solve(base.solver_mut(), &[any]),
            Ok(SatResult::Unsat(_))
        );
        let mut step = Cnf::new(w, false, BatSolver::new());
        let mut hyp = Vec::new();
        let mut now = Vec::new();
        for (_, bad) in w.bads() {
            hyp.push(!step.lit(0, *bad));
            now.push(step.lit(1, *bad));
        }
        let any = SLit::pos(step.solver_mut().new_var());
        let mut cl = vec![!any];
        cl.extend(&now);
        step.solver_mut().add_clause(&cl);
        hyp.push(any);
        let step_ok = matches!(run.solve(step.solver_mut(), &hyp), Ok(SatResult::Unsat(_)));
        base_ok && step_ok
    }

    #[test]
    fn two_counters_induct_to_equal() {
        let d = two_counters(false, false);
        let r = induct(&d.aig, &RailMap::new(), d.first, good(&d), &budget());
        assert_eq!(r.lemmas, good(&d));
        assert_eq!(r.proves, vec![0]);
        assert_eq!(r.stopped, None);
        let w = wit(&d.aig, &r, &RailMap::new(), d.first);
        never_bad(&w, &[]);
        assert!(is_inductive(&w));
    }

    #[test]
    fn simulation_candidates_reach_the_fixed_point() {
        let d = two_counters(false, false);
        let c = candidates(&d.aig, &RailMap::new(), 4, 16, 7);
        assert_ne!(c, Vec::new());
        let r = induct(&d.aig, &RailMap::new(), d.first, c, &budget());
        assert_eq!(r.proves, vec![0]);
        let w = wit(&d.aig, &r, &RailMap::new(), d.first);
        assert!(is_inductive(&w));
    }

    #[test]
    fn false_candidate_is_dropped() {
        let d = two_counters(false, false);
        let mut c = good(&d);
        c.push(Candidate::Equal(d.lits[0], d.lits[3]));
        c.push(Candidate::Const(d.lits[0], false));
        c.push(Candidate::Inverse(d.lits[1], d.lits[3]));
        let r = induct(&d.aig, &RailMap::new(), d.first, c, &budget());
        assert_eq!(r.lemmas, good(&d));
        assert_eq!(r.proves, vec![0]);
    }

    #[test]
    fn false_name_pair_never_reaches_witness() {
        let d = two_counters(false, false);
        let mut t = NameTable::new();
        // a1 pairs with b1 (true); a0 pairs with b1 under a second name (false).
        t.insert(d.ids[1], Side::Gold, "top.hi");
        t.insert(d.ids[3], Side::Impl, "top.hi");
        t.insert(d.ids[0], Side::Gold, "top.lo");
        t.insert(d.ids[2], Side::Impl, "top.lo");
        let mut pairs = name_pairs(&d.aig, &t);
        let wrong = Candidate::Equal(d.lits[0], d.lits[3]);
        pairs.push(wrong);
        let r = induct(&d.aig, &RailMap::new(), d.first, pairs, &budget());
        assert_eq!(r.lemmas, good(&d));
        let w = wit(&d.aig, &r, &RailMap::new(), d.first);
        // model bad + surviving lemmas + reset markers (5 latches with a reset value).
        assert_eq!(w.bads().len(), 1 + r.lemmas.len() + 5);
        assert!(is_inductive(&w));
    }

    /// Gold `g` takes 0 when its x rail is 1, impl `i` never does: `g != i` exactly when `gx`.
    fn x_miter() -> (Aig, Lit, RailMap, Vec<Candidate>) {
        let mut b = Aig::builder();
        let en = b.input("en");
        let xin = b.input("x=3");
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let g = b.latch("g=8", Init::Zero);
        let gx = b.latch("gx", Init::Zero);
        let i = b.latch("i", Init::Zero);
        let (gl, gxl, il) = (b.latch_lit(g), b.latch_lit(gx), b.latch_lit(i));
        let ng = b.and(en, !xin);
        b.set_next(g, ng);
        b.set_next(gx, xin);
        b.set_next(i, en);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(gl, gxl);
        (aig, first, rails, vec![Candidate::Equal(gl, il)])
    }

    #[test]
    fn gold_x_lemma_holds_where_gold_is_x() {
        let (aig, first, rails, c) = x_miter();
        let r = induct(&aig, &rails, first, c.clone(), &budget());
        assert_eq!(r.lemmas, c);
        let w = wit(&aig, &r, &rails, first);
        assert!(is_inductive(&w));
        // Without the rail the same lemma is false and is dropped.
        let r = induct(&aig, &RailMap::new(), first, c, &budget());
        assert_eq!(r.lemmas, Vec::new());
    }

    #[test]
    fn step0_does_not_drop_lemmas() {
        // p is 0 in the reset step and 1 after; q is 1: p == q is false only at step 0.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let p = b.latch("p", Init::Zero);
        let q = b.latch("q", Init::One);
        let (pl, ql) = (b.latch_lit(p), b.latch_lit(q));
        b.set_next(p, Lit::TRUE);
        b.set_next(q, Lit::TRUE);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = vec![Candidate::Equal(pl, ql)];
        let r = induct(&aig, &RailMap::new(), first, c.clone(), &budget());
        assert_eq!(r.lemmas, c);
        let w = wit(&aig, &r, &RailMap::new(), first);
        never_bad(&w, &[]);
        assert!(is_inductive(&w));
    }

    #[test]
    fn bad_at_reset_is_not_proved() {
        // `!p` is inductive (p falls to 0) but p is 1 in the reset step: the base case fails.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let p = b.latch("p", Init::One);
        let pl = b.latch_lit(p);
        b.set_next(p, Lit::FALSE);
        b.bad("p", pl);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let r = induct(&aig, &RailMap::new(), first, vec![], &budget());
        assert_eq!(r.proves, Vec::<u32>::new());
        assert_eq!(r.stopped, None);
    }

    #[test]
    fn broken_reset_marker_proves_nothing() {
        // `first` stays 1: it is not a reset marker, so the reset markers fail.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        let first = b.latch_lit(f);
        b.set_next(f, first);
        let p = b.latch("p", Init::Zero);
        let pl = b.latch_lit(p);
        b.set_next(p, Lit::TRUE);
        b.bad("p", pl);
        // Always safe: it would be proved if the reset markers did not decide.
        b.bad("safe", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let r = induct(&aig, &RailMap::new(), first, vec![], &budget());
        assert_eq!((r.lemmas, r.proves), (Vec::new(), Vec::new()));
    }

    #[test]
    fn fixed_point_is_deterministic() {
        let d = two_counters(false, true);
        let c = candidates(&d.aig, &RailMap::new(), 4, 16, 3);
        let a = induct(&d.aig, &RailMap::new(), d.first, c.clone(), &budget());
        let b = induct(&d.aig, &RailMap::new(), d.first, c, &budget());
        // The wall times of the round logs are measurements, not part of the result.
        let untimed = |mut i: Induction| {
            for l in &mut i.log {
                l.ms = 0;
                l.sweep_ms = 0;
            }
            i
        };
        assert_eq!(untimed(a), untimed(b));
    }

    #[test]
    fn different_pair_does_not_prove() {
        let d = two_counters(true, false);
        let mut c = candidates(&d.aig, &RailMap::new(), 4, 16, 1);
        c.extend(good(&d));
        let r = induct(&d.aig, &RailMap::new(), d.first, c, &budget());
        assert_eq!(r.proves, Vec::<u32>::new());
        assert_eq!(r.stopped, None);
    }

    #[test]
    fn unreachable_cover_target_is_proved() {
        // bad 0 (a1 != b1) is unreachable, bad 1 (a0 & a1) is reachable.
        let d = two_counters(false, true);
        let r = induct(&d.aig, &RailMap::new(), d.first, good(&d), &budget());
        assert_eq!(r.proves, vec![0]);
    }

    #[test]
    fn witness_has_model_latch_order() {
        let d = two_counters(false, false);
        let w = build(&d.aig, &good(&d), &RailMap::new(), d.first);
        let inits = |a: &Aig| a.latches().iter().map(|l| l.init).collect::<Vec<_>>();
        assert_eq!(inits(&w), inits(&d.aig));
        assert_eq!(w.num_inputs(), d.aig.num_inputs());
        let ls: Vec<&str> = w.latches().iter().map(|l| l.name.as_str()).collect();
        assert_eq!(ls, ["l0", "l1", "l2", "l3", "l4"]);
        let tr = lane_trace_raw(&SimModel::new(&d.aig), 5, 12, 3);
        let (em, ew) = (eval(&d.aig, &tr), eval(&w, &tr));
        for t in 0..12 {
            for (lm, lw) in d.aig.latches().iter().zip(w.latches()) {
                assert_eq!(
                    em.value(t, Lit::new(lm.var, false)),
                    ew.value(t, Lit::new(lw.var, false))
                );
            }
        }
    }

    #[test]
    fn witness_bads_are_lemmas_and_model_bads() {
        let d = two_counters(false, true);
        let mut lemmas = good(&d);
        // A false lemma written into the witness fires: its bad is the negated lemma.
        lemmas.push(Candidate::Const(d.lits[0], false));
        let w = build(&d.aig, &lemmas, &RailMap::new(), d.first);
        let mb = d.aig.bads().len();
        assert_eq!(w.bads().len(), mb + lemmas.len() + 5);
        let names = |a: &Aig| {
            a.bads()
                .iter()
                .take(mb)
                .map(|b| b.0.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&w), names(&d.aig));
        let (mut fired, mut model_fired) = (false, false);
        for lane in 0..64 {
            let model = SimModel::new(&w);
            let ev = eval(&w, &lane_trace_raw(&model, 11, 16, lane));
            for t in 0..16 {
                assert!(!ev.bad_at(0, t));
                assert!(!ev.bad_at(mb, t) && !ev.bad_at(mb + 1, t));
                model_fired |= ev.bad_at(1, t);
                fired |= ev.bad_at(mb + 2, t);
            }
        }
        assert!(fired && model_fired);
    }

    /// The files of `tests/fixtures/cert/` are the model and witness this code writes. They
    /// are the input of the pinned certifaiger (see the design page). With
    /// `SC_UPDATE_FIXTURES=1` the test rewrites them: `cargo xtask equiv witness-fixtures`.
    #[test]
    fn cert_fixtures_are_current() {
        let dir = std::path::Path::new(crate::manifest_dir()).join("tests/fixtures/cert");
        let update = std::env::var_os("SC_UPDATE_FIXTURES").is_some();
        let check = |name: &str, aig: &Aig| {
            let mut bytes = Vec::new();
            sc_equiv_aig::write(aig, &mut bytes, sc_equiv_aig::Form::Ascii)
                .unwrap_or_else(|e| panic!("{e}"));
            let path = dir.join(name);
            if update {
                std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
                std::fs::write(&path, &bytes).unwrap_or_else(|e| panic!("{e}"));
            }
            let held = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(held == bytes, "{name} differs from what the code writes");
        };
        let d = two_counters(false, false);
        let r = induct(&d.aig, &RailMap::new(), d.first, good(&d), &budget());
        check("two_counters.model.aag", &d.aig);
        check(
            "two_counters.witness.aag",
            &wit(&d.aig, &r, &RailMap::new(), d.first),
        );
        let (aig, first, rails, c) = x_miter();
        let r = induct(&aig, &rails, first, c, &budget());
        assert_eq!(r.lemmas.len(), 1);
        check("x_miter.model.aag", &aig);
        check("x_miter.witness.aag", &wit(&aig, &r, &rails, first));
        // The certificate of an x claim that only a covering clause keeps.
        for (name, triple) in [("x_cover_pair", false), ("x_cover_triple", true)] {
            let d = covered(triple);
            let r = run_covered(&d, &params());
            assert_eq!(r.last.proves, vec![0], "{name}");
            check(&format!("{name}.model.aag"), &d.aig);
            check(
                &format!("{name}.witness.aag"),
                &wit(&d.aig, &r.last, &d.rails, d.first),
            );
        }
    }

    #[test]
    fn witness_names_never_map_to_the_model() {
        // The model has `g=8` and `x=3`: certifaiger would read them as mappings.
        let (aig, first, rails, c) = x_miter();
        let r = induct(&aig, &rails, first, c, &budget());
        let w = wit(&aig, &r, &rails, first);
        let mut text = Vec::new();
        sc_equiv_aig::write(&w, &mut text, sc_equiv_aig::Form::Ascii)
            .unwrap_or_else(|e| panic!("{e}"));
        let text = String::from_utf8(text).unwrap_or_else(|e| panic!("{e}"));
        let symbols: Vec<&str> = text
            .lines()
            .filter(|l| l.starts_with('i') || l.starts_with('l'))
            .collect();
        assert_ne!(symbols.len(), 0);
        assert!(symbols.iter().all(|l| !l.contains('=')), "{symbols:?}");
    }

    #[test]
    fn witness_needs_every_model_bad_proved() {
        // bad 0 is proved, bad 1 (a0 & a1) is reachable.
        let d = two_counters(false, true);
        let r = induct(&d.aig, &RailMap::new(), d.first, good(&d), &budget());
        assert_eq!(r.proves, vec![0]);
        let e = witness(&d.aig, &r.lemmas, &RailMap::new(), d.first, &r.proves);
        assert_eq!(e.err(), Some(WitnessError::Unproved(1)));
        // The naive witness is not inductive: it would be rejected.
        let w = build(&d.aig, &r.lemmas, &RailMap::new(), d.first);
        assert!(!is_inductive(&w));
        // A model whose only property is an output has nothing to prove.
        let mut b = Aig::builder();
        let l = b.latch("q", Init::Zero);
        let q = b.latch_lit(l);
        b.set_next(l, q);
        b.output("o", q);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let e = witness(&aig, &[], &RailMap::new(), Lit::TRUE, &[]);
        assert_eq!(e.err(), Some(WitnessError::NoBads));
    }

    /// The design of `dropped_lemma_is_not_a_hypothesis_for_the_next_one` and its candidates
    /// (`w == 1` and `u == 0`, both dropped, in two rounds).
    fn two_round_design() -> (Aig, Lit, Vec<Candidate>) {
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let u = b.latch("u", Init::Zero);
        let w = b.latch("w", Init::Zero);
        let (ul, wl) = (b.latch_lit(u), b.latch_lit(w));
        b.set_next(u, wl);
        b.set_next(w, wl);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        (
            aig,
            first,
            vec![Candidate::Const(wl, true), Candidate::Const(ul, false)],
        )
    }

    fn progress_of(
        budget: &SearchBudget,
        cands: Vec<Candidate>,
        aig: &Aig,
        first: Lit,
    ) -> (Staged, Vec<RoundProgress>) {
        let (r, rows) = progress_rows(budget, cands, aig, first);
        let rounds = rows
            .into_iter()
            .filter_map(|r| match r {
                Row::Round(r) => Some(r),
                Row::Phase(_) | Row::Drop(_) => None,
            })
            .collect();
        (r, rounds)
    }

    fn progress_rows(
        budget: &SearchBudget,
        cands: Vec<Candidate>,
        aig: &Aig,
        first: Lit,
    ) -> (Staged, Vec<Row>) {
        progress_rows_with(budget, cands, aig, first, EACH)
    }

    /// The rows of a run without the drop rows ([`progress_all_rows_with`] keeps them).
    fn progress_rows_with(
        budget: &SearchBudget,
        cands: Vec<Candidate>,
        aig: &Aig,
        first: Lit,
        check: StepCheck,
    ) -> (Staged, Vec<Row>) {
        let (r, rows) = progress_all_rows_with(budget, cands, aig, first, check);
        let rows = rows
            .into_iter()
            .filter(|r| !matches!(r, Row::Drop(_)))
            .collect();
        (r, rows)
    }

    fn progress_all_rows_with(
        budget: &SearchBudget,
        cands: Vec<Candidate>,
        aig: &Aig,
        first: Lit,
        check: StepCheck,
    ) -> (Staged, Vec<Row>) {
        let rows = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&rows);
        let progress = Progress::new(move |r| sink.lock().unwrap().push(*r));
        let cover = CoverParams::new(cover::Simulation {
            rounds: 8,
            steps: 16,
            seed: 1,
        });
        let r = induct_covered(
            aig,
            &RailMap::new(),
            first,
            cands,
            Vec::new(),
            budget,
            check,
            &cover,
            Some(&progress),
        );
        let rows = rows.lock().unwrap().clone();
        (r, rows)
    }

    #[test]
    fn the_drops_of_a_round_reach_the_sink_before_its_row() {
        let (aig, first, cands) = two_round_design();
        let (r, rows) = progress_all_rows_with(&budget(), cands.clone(), &aig, first, EACH);
        let all: Vec<&Induction> = std::iter::once(&r.last).chain(&r.batches).collect();
        let total: usize = all.iter().map(|l| l.dropped.len()).sum();
        let sent: Vec<DropProgress> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Drop(d) => Some(*d),
                _ => None,
            })
            .collect();
        assert_eq!(sent.len(), total, "{rows:?}");
        // At the row of round `k` of a loop, the sink has the drops of the rounds up to `k`
        // (the base case with round 1) and no others, in the order of the drops.
        let mut seen: std::collections::BTreeMap<u32, Vec<Dropped>> =
            std::collections::BTreeMap::new();
        let mut checked = 0;
        for row in &rows {
            match row {
                Row::Drop(d) => seen.entry(d.loop_no).or_default().push(d.dropped),
                Row::Round(round) => {
                    let got = seen.get(&round.loop_no).cloned().unwrap_or_default();
                    assert!(
                        got.iter().all(|d| d.round <= round.round),
                        "{got:?} {round:?}"
                    );
                    let drops_of_round = got.iter().filter(|d| d.round == round.round).count();
                    assert_eq!(drops_of_round as u64, round.drops, "{got:?} {round:?}");
                    checked += 1;
                }
                Row::Phase(_) => {}
            }
        }
        assert!(checked >= 2, "{rows:?}");
        // Round 1 of loop 1 drops the two candidates by the reset step or a
        // counterexample; the items are the candidates themselves.
        let first_round: Vec<&Dropped> = sent
            .iter()
            .filter(|d| d.loop_no == 1 && d.dropped.round == 1)
            .map(|d| &d.dropped)
            .collect();
        assert_eq!(first_round.len(), 2, "{sent:?}");
        for d in first_round {
            assert!(
                matches!(d.cause, DropCause::Reset | DropCause::Cti),
                "{d:?}"
            );
            assert!(
                matches!(d.item, DropItem::Cand(c) if cands.contains(&c)),
                "{d:?}"
            );
        }
    }

    #[test]
    fn every_round_reports_its_counters_as_the_loop_goes() {
        let (aig, first, cands) = two_round_design();
        crate::slowdown::set(Duration::from_millis(3));
        let (r, rows) = progress_of(&budget(), cands, &aig, first);
        crate::slowdown::set(Duration::ZERO);
        // One row per round of every loop, in order; the counts are those of the log.
        let logged: Vec<&RoundLog> = std::iter::once(&r.last)
            .chain(&r.batches)
            .flat_map(|l| l.log.iter())
            .collect();
        assert_eq!(rows.len(), logged.len(), "{rows:?} {:?}", r.batches);
        assert!(rows.len() >= 2, "{rows:?}");
        let first_row = rows[0];
        assert_eq!((first_row.loop_no, first_row.round), (1, 1));
        // The live set is the two candidates, the bad and the reset marker, and what the
        // frame-0 guard holds. Round 1 calls two items; both fail, so the live set shrinks by
        // two. Round 2 has nothing to drop and ends the loop.
        assert_eq!(first_row.candidates, 6);
        assert_eq!(first_row.sat_calls, 2, "{first_row:?}");
        assert_eq!(first_row.sat, 2);
        assert_eq!((first_row.drops, first_row.kept), (2, 4));
        assert!(!first_row.cut);
        let second = rows[1];
        assert_eq!((second.loop_no, second.round), (1, 2));
        assert_eq!((second.candidates, second.drops, second.kept), (4, 0, 4));
        assert_eq!(second.sat_calls, 0);
        for (row, log) in rows.iter().zip(logged.iter()) {
            assert_eq!(
                (row.sat_calls, row.sweep_calls, row.sat, row.drops),
                (log.calls, log.sweep_calls, log.sat, log.dropped)
            );
            assert_eq!(row.candidates, log.live);
        }
        // Each call waited 3 ms: the slowest call of round 1 is at least that.
        assert!(first_row.slowest_call_us >= 3000, "{first_row:?}");
    }

    #[test]
    fn the_sweep_covers_the_cones_of_the_violations_not_the_hypotheses() {
        // `p == q & i` with `p' = i` and `q' = q`: the hypothesis (frame 0) shares nothing
        // with the violation (frame 1) but its leaves.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let i = b.input("i");
        let p = b.latch("p", Init::Zero);
        let q = b.latch("q", Init::Zero);
        let (pl, ql) = (b.latch_lit(p), b.latch_lit(q));
        let g = b.and(ql, i);
        b.set_next(p, i);
        b.set_next(q, ql);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let (_, rows) = progress_rows(&budget(), vec![Candidate::Equal(pl, g)], &aig, first);
        let model: Vec<PhaseProgress> = rows
            .iter()
            .filter_map(|r| match r {
                Row::Phase(p) if p.kind == "model" && !p.reset => Some(*p),
                _ => None,
            })
            .collect();
        assert!(model.len() >= 2, "{model:?}");
        let m = model[0];
        assert!(m.swept >= 1 && m.swept < m.ands, "{m:?}");
        let sweep = rows.iter().find_map(|r| match r {
            Row::Phase(p) if p.kind == "sweep" && !p.reset => Some(*p),
            _ => None,
        });
        assert_eq!(sweep.map(|s| s.swept), Some(m.swept));
    }

    #[test]
    fn the_phases_of_each_round_are_reported_in_order() {
        type Seen<'a> = Option<(u32, bool, &'a str, u64, u64, u64, u64, u64)>;
        let (aig, first, cands) = two_round_design();
        let (_, rows) = progress_rows(&budget(), cands, &aig, first);
        // (round, reset, kind, group, calls, sat, drops, ands) of each phase row, `None` for a
        // round row: the base case, then per round the model, the sweep, the hypotheses and
        // the group of calls (the reset step first in round 1).
        let seen: Vec<Seen<'_>> = rows
            .iter()
            .filter(|r| !matches!(r, Row::Drop(_)))
            .map(|r| match r {
                Row::Phase(p) => Some((
                    p.round, p.reset, p.kind, p.group, p.calls, p.sat, p.drops, p.ands,
                )),
                Row::Round(_) | Row::Drop(_) => None,
            })
            .collect();
        let want = vec![
            Some((0, false, "base", 0, 6, 0, 0, 0)),
            Some((1, true, "model", 0, 0, 0, 0, 1)),
            Some((1, true, "sweep", 0, 0, 0, 0, 1)),
            Some((1, true, "hyps", 0, 0, 0, 0, 1)),
            Some((1, true, "groups", 0, 1, 1, 1, 1)),
            Some((1, false, "model", 0, 0, 0, 0, 2)),
            Some((1, false, "sweep", 0, 0, 0, 0, 2)),
            Some((1, false, "hyps", 0, 0, 0, 0, 2)),
            Some((1, false, "groups", 0, 1, 1, 1, 2)),
            None,
            Some((2, false, "model", 0, 0, 0, 0, 3)),
            Some((2, false, "sweep", 0, 0, 0, 0, 1)),
            Some((2, false, "hyps", 0, 0, 0, 0, 3)),
            None,
        ];
        assert_eq!(seen, want, "{rows:?}");
        // The two groups of one call each are summed in the `groups` row of their step.
        let sums: Vec<(u64, u64)> = phases(&rows)
            .iter()
            .filter(|p| p.kind == "groups")
            .map(|p| (p.groups, p.retries))
            .collect();
        assert_eq!(sums, vec![(1, 0), (1, 0)]);
    }

    /// `n` latches `a_i` that start at 0 and become `x & p & y_i` for inputs `x`, `y_i` and a
    /// latch `p` that is 0 at reset and 1 after, and the candidates `a_i == 0`: each holds in
    /// the reset step and fails in the step case, with a call of its own. With `shared` every
    /// cone holds `x & p`, so the calls of one round share a solver; otherwise `p` is one latch
    /// per item and no two cones meet.
    fn many_items(n: usize, shared: bool) -> (Aig, Lit, Vec<Candidate>) {
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let x = b.input("x");
        let mut p_shared = None;
        if shared {
            let p = b.latch("p", Init::Zero);
            b.set_next(p, Lit::TRUE);
            p_shared = Some(b.latch_lit(p));
        }
        let mut cands = Vec::new();
        for i in 0..n {
            let y = b.input(format!("y{i}"));
            let a = b.latch(format!("a{i}"), Init::Zero);
            let al = b.latch_lit(a);
            let cone = if let Some(p) = p_shared {
                let xp = b.and(x, p);
                b.and(xp, y)
            } else {
                let p = b.latch(format!("p{i}"), Init::Zero);
                b.set_next(p, Lit::TRUE);
                let pl = b.latch_lit(p);
                b.and(y, pl)
            };
            b.set_next(a, cone);
            cands.push(Candidate::Const(al, false));
        }
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        (aig, first, cands)
    }

    const EACH_ONE_BY_ONE: StepCheck = StepCheck::Each {
        conflicts: 10_000,
        lanes: false,
    };

    fn phases(rows: &[Row]) -> Vec<PhaseProgress> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Phase(p) => Some(*p),
                Row::Round(_) | Row::Drop(_) => None,
            })
            .collect()
    }

    fn kinds(rows: &[Row], kind: &str, reset: bool) -> Vec<PhaseProgress> {
        phases(rows)
            .into_iter()
            .filter(|p| p.kind == kind && p.reset == reset)
            .collect()
    }

    fn base_rows(rows: &[Row]) -> Vec<(&'static str, u64)> {
        phases(rows)
            .iter()
            .filter(|p| p.round == 0)
            .map(|p| (p.kind, p.calls))
            .collect()
    }

    #[test]
    fn a_group_of_shared_cone_items_gets_a_calls_row_every_hundred_calls() {
        let (aig, first, cands) = many_items(150, true);
        let (_, rows) = progress_rows_with(&budget(), cands, &aig, first, EACH_ONE_BY_ONE);
        // 150 calls in one group: one `calls` row at 100 (the call's result included), the
        // `group` row at its end, and no `groups` row.
        let calls = kinds(&rows, "calls", false);
        assert_eq!(calls.len(), 1, "{calls:?}");
        let c = calls[0];
        assert_eq!(
            (c.round, c.group, c.calls, c.sat, c.drops),
            (1, 1, 100, 100, 100)
        );
        let group = kinds(&rows, "group", false);
        assert_eq!(group.len(), 1, "{group:?}");
        let g = group[0];
        assert_eq!(
            (g.round, g.group, g.calls, g.sat, g.exhausted),
            (1, 1, 150, 150, 0)
        );
        assert_eq!((g.drops, g.retries), (150, 0));
        assert!(g.group_vars > 0);
        assert_eq!(kinds(&rows, "groups", false), Vec::new());
        // The base case: 303 calls (the items), a row at each hundred and one at its end.
        assert_eq!(
            base_rows(&rows),
            vec![
                ("base_calls", 100),
                ("base_calls", 200),
                ("base_calls", 300),
                ("base", 303)
            ]
        );
    }

    #[test]
    fn fewer_than_a_hundred_base_calls_give_no_intermediate_row() {
        let (aig, first, cands) = two_round_design();
        let (_, rows) = progress_rows(&budget(), cands, &aig, first);
        assert_eq!(base_rows(&rows), vec![("base", 6)]);
    }

    #[test]
    fn many_groups_of_one_call_give_one_groups_row() {
        let (aig, first, cands) = many_items(150, false);
        let (_, rows) = progress_rows_with(&budget(), cands, &aig, first, EACH_ONE_BY_ONE);
        let groups = kinds(&rows, "groups", false);
        assert_eq!(groups.len(), 1, "{groups:?}");
        let g = groups[0];
        assert_eq!(
            (g.round, g.groups, g.calls, g.sat, g.exhausted),
            (1, 150, 150, 150, 0)
        );
        assert_eq!((g.drops, g.retries, g.group), (150, 0, 0));
        // No row per group or per hundred calls: the cones are disjoint.
        assert_eq!(kinds(&rows, "group", false), Vec::new());
        assert_eq!(kinds(&rows, "calls", false), Vec::new());
    }

    /// The last two rows of a run that stopped on `work`: the `cut` phase row and the cut round
    /// row.
    fn stopped(
        work: u64,
        aig: &Aig,
        first: Lit,
        c: &[Candidate],
    ) -> (PhaseProgress, RoundProgress) {
        let b = SearchBudget { work, ..budget() };
        let (r, rows) = progress_rows_with(&b, c.to_vec(), aig, first, EACH_ONE_BY_ONE);
        assert_eq!(r.stop, Some(SearchStop::Work));
        let n = rows.len();
        let (Row::Phase(p), Row::Round(r)) = (rows[n - 2], rows[n - 1]) else {
            panic!("a cut phase row, then the cut round row: {rows:?}");
        };
        (p, r)
    }

    #[test]
    fn a_stop_writes_a_cut_row_for_the_part_it_ended() {
        let (aig, first, cands) = two_round_design();
        // The base case: the sixth call of six has no work left; no round has started.
        let b = SearchBudget {
            work: 5,
            ..budget()
        };
        let (r, rows) = progress_rows_with(&b, cands.clone(), &aig, first, EACH_ONE_BY_ONE);
        assert_eq!(r.stop, Some(SearchStop::Work));
        let Some(Row::Phase(p)) = rows.last().copied() else {
            panic!("{rows:?}");
        };
        assert_eq!((p.kind, p.round, p.group, p.calls), ("cut", 0, 0, 6));
        assert!(!rows.iter().any(|r| matches!(r, Row::Round(_))));
        // A call of the reset step, the first of group 1.
        let (p, r) = stopped(6, &aig, first, &cands);
        assert_eq!(
            (p.kind, p.round, p.reset, p.group, p.calls),
            ("cut", 1, true, 1, 1)
        );
        assert!(r.cut);
        // A call of the step case: group 2 of the round.
        let (p, r) = stopped(7, &aig, first, &cands);
        assert_eq!(
            (p.kind, p.round, p.reset, p.group, p.calls),
            ("cut", 1, false, 2, 1)
        );
        assert!(r.cut);
    }

    /// Takes the sweep cache away for the test of a thread, for a test that counts the calls
    /// of the sweep itself; the guard puts it back.
    struct NoSweepCache;

    impl NoSweepCache {
        fn new() -> NoSweepCache {
            step::set_test_mode(step::CacheMode::Off);
            NoSweepCache
        }
    }

    impl Drop for NoSweepCache {
        fn drop(&mut self) {
            step::set_test_mode(step::CacheMode::On);
        }
    }

    #[test]
    fn a_stop_inside_the_sweep_writes_a_cut_row() {
        let _off = NoSweepCache::new();
        let d = two_counters(false, false);
        let mut c = good(&d);
        c.push(Candidate::Equal(d.lits[0], d.lits[3]));
        // Group 0 and the calls of the sweep so far: the sweep of the step case of round 1
        // ran out of work inside its first call, which is no call (it has no answer).
        let (p, r) = stopped(10, &d.aig, d.first, &c);
        assert_eq!(
            (p.kind, p.round, p.reset, p.group, p.calls),
            ("cut", 1, false, 0, 0)
        );
        assert!(r.cut);
        // The second call is the one cut.
        let (p, _) = stopped(15, &d.aig, d.first, &c);
        assert_eq!(
            (p.kind, p.round, p.reset, p.group, p.calls),
            ("cut", 1, false, 0, 1)
        );
        // Round 2 too.
        let (p, _) = stopped(20, &d.aig, d.first, &c);
        assert_eq!(
            (p.kind, p.round, p.reset, p.group, p.calls),
            ("cut", 2, false, 0, 0)
        );
    }

    #[test]
    fn a_cut_sweep_row_counts_only_the_calls_that_have_a_log_row() {
        let _off = NoSweepCache::new();
        let d = two_counters(false, false);
        let mut c = good(&d);
        c.push(Candidate::Equal(d.lits[0], d.lits[3]));
        let mut cuts = 0;
        for work in 6..40 {
            let rows = Arc::new(std::sync::Mutex::new(Vec::new()));
            let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
            let (r1, c1) = (Arc::clone(&rows), Arc::clone(&calls));
            let progress = Progress::new(move |r| r1.lock().unwrap().push(*r)).with_sweep_log(
                Vec::new(),
                &[],
                move |e: &SweepEvent<'_>| {
                    if let SweepEvent::Call(c) = e {
                        c1.lock().unwrap().push((**c).clone());
                    }
                },
            );
            let b = SearchBudget { work, ..budget() };
            let cover = CoverParams::new(cover::Simulation {
                rounds: 8,
                steps: 16,
                seed: 1,
            });
            let _ = induct_covered(
                &d.aig,
                &RailMap::new(),
                d.first,
                c.clone(),
                Vec::new(),
                &b,
                EACH_ONE_BY_ONE,
                &cover,
                Some(&progress),
            );
            let rows = rows.lock().unwrap().clone();
            let calls = calls.lock().unwrap().clone();
            for row in rows {
                let Row::Phase(p) = row else { continue };
                if p.kind != "cut" || p.round == 0 || p.group != 0 {
                    continue;
                }
                // The sweep that a stop cut: its calls are those with a row in the log, and
                // they are the ones that answered.
                let n = calls
                    .iter()
                    .filter(|c| (c.loop_no, c.round, c.reset) == (p.loop_no, p.round, p.reset))
                    .count() as u64;
                assert_eq!(p.calls, n, "work {work}: {p:?}");
                assert_eq!(p.calls, p.unsat + p.sat + p.exhausted, "work {work}: {p:?}");
                cuts += 1;
            }
        }
        assert!(cuts > 0, "some budget cuts a sweep");
    }

    #[test]
    fn the_rounds_before_a_stop_are_reported_and_the_cut_round_is_marked() {
        let (aig, first, cands) = two_round_design();
        let one_round = SearchBudget {
            rounds: 1,
            ..budget()
        };
        let (r, rows) = progress_of(&one_round, cands, &aig, first);
        assert_eq!(r.stop, Some(SearchStop::Rounds));
        // Round 1 ran whole and the limit stopped the loop before round 2: one row, not cut.
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!((rows[0].loop_no, rows[0].round, rows[0].drops), (1, 1, 2));
        // A work budget that runs out inside round 1 (after the base calls, before the round's
        // calls are done) marks that round cut and reports no later one.
        let cut: Vec<Vec<RoundProgress>> = (1..40)
            .map(|work| {
                let b = SearchBudget { work, ..budget() };
                progress_of(&b, two_round_design().2, &aig, first).1
            })
            .filter(|rows| rows.last().is_some_and(|r| r.cut))
            .collect();
        assert!(!cut.is_empty(), "some budget cuts a round");
        for rows in &cut {
            assert_eq!(rows.iter().filter(|r| r.cut).count(), 1, "{rows:?}");
            assert_eq!((rows[0].loop_no, rows[0].round), (1, 1));
        }
    }

    #[test]
    fn the_numbers_but_the_times_do_not_change_between_runs() {
        let strip = |rows: Vec<Row>| -> Vec<Row> {
            rows.into_iter()
                .map(|r| match r {
                    Row::Round(r) => Row::Round(RoundProgress {
                        ms: 0,
                        slowest_call_us: 0,
                        ..r
                    }),
                    Row::Phase(p) => Row::Phase(PhaseProgress {
                        ms: 0,
                        slowest_call_us: 0,
                        ..p
                    }),
                    drop @ Row::Drop(_) => drop,
                })
                .collect()
        };
        let (aig, first, cands) = two_round_design();
        let a = strip(progress_rows(&budget(), cands.clone(), &aig, first).1);
        let b = strip(progress_rows(&budget(), cands, &aig, first).1);
        assert_eq!(a, b);
        assert!(a.iter().any(|r| matches!(r, Row::Phase(_))));
        // Also a group of calls and the rows of the base case.
        let (aig, first, cands) = many_items(150, true);
        let run = || {
            let rows = progress_rows_with(&budget(), cands.clone(), &aig, first, EACH_ONE_BY_ONE).1;
            strip(rows)
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn dropped_lemma_is_not_a_hypothesis_for_the_next_one() {
        // u' = w, w' = w, all 0. L1 (w == 1) is false. L2 (u == 0) holds only if w == 0: it is
        // inductive given the true w == 0, but with L1 as the only hypothesis it fails first.
        // Both must go, in two rounds, and the witness has neither.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let u = b.latch("u", Init::Zero);
        let w = b.latch("w", Init::Zero);
        let (ul, wl) = (b.latch_lit(u), b.latch_lit(w));
        b.set_next(u, wl);
        b.set_next(w, wl);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = vec![Candidate::Const(wl, true), Candidate::Const(ul, false)];
        let r = induct(&aig, &RailMap::new(), first, c, &budget());
        assert_eq!(r.lemmas, Vec::new());
        assert_eq!(r.stopped, None);
        assert!(r.rounds >= 2, "{}", r.rounds);
        let wt = wit(&aig, &r, &RailMap::new(), first);
        assert!(is_inductive(&wt));
    }

    fn full_adder(b: &mut AigBuilder, x: Lit, y: Lit, c: Lit) -> (Lit, Lit) {
        let p = xor1(b, x, y);
        let s = xor1(b, p, c);
        let g = b.and(x, y);
        let t = b.and(c, p);
        let co = !b.and(!g, !t);
        (s, co)
    }

    /// The `2n` product bits of the array multiplier `x * y`.
    fn multiply(b: &mut AigBuilder, x: &[Lit], y: &[Lit]) -> Vec<Lit> {
        let n = x.len();
        let mut acc = vec![Lit::FALSE; 2 * n];
        for (i, &yi) in y.iter().enumerate() {
            let mut carry = Lit::FALSE;
            for (j, &xj) in x.iter().enumerate() {
                let pp = b.and(xj, yi);
                let (s, c) = full_adder(b, acc[i + j], pp, carry);
                acc[i + j] = s;
                carry = c;
            }
            acc[i + n] = carry;
        }
        acc
    }

    #[test]
    fn time_limit_cancels_a_solve_in_progress() {
        // a * b == b * a for 14-bit registers that hold their value: the step case is a
        // multiplier miter, which the solver cannot finish in the time limit.
        const N: usize = 14;
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let mut reg = |name: &str| -> Vec<Lit> {
            (0..N)
                .map(|i| {
                    let id = b.latch(format!("{name}{i}"), Init::Zero);
                    let l = b.latch_lit(id);
                    b.set_next(id, l);
                    l
                })
                .collect()
        };
        let (x, y) = (reg("a"), reg("b"));
        let p = multiply(&mut b, &x, &y);
        let q = multiply(&mut b, &y, &x);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c: Vec<Candidate> = (N..2 * N).map(|k| Candidate::Equal(p[k], q[k])).collect();
        let time = SearchBudget {
            backstop: Duration::from_millis(200),
            ..budget()
        };
        #[allow(clippy::disallowed_methods, reason = "test of a wall-clock limit")]
        let start = Instant::now();
        let r = induct(&aig, &RailMap::new(), first, c, &time);
        let took = start.elapsed();
        assert_eq!(r.stopped, Some(SearchStop::Time));
        assert_eq!((r.lemmas, r.proves), (Vec::new(), Vec::new()));
        assert!(took < Duration::from_secs(20), "{took:?}");
        // The round the deadline cut short is in the log, with its call.
        assert_eq!(r.log.len(), 1, "{:?}", r.log);
        assert_eq!(r.log[0].calls, 1);
    }

    #[test]
    fn zero_time_limit_stops_before_the_first_solve() {
        let d = two_counters(false, false);
        let time = SearchBudget {
            backstop: Duration::ZERO,
            ..budget()
        };
        let r = induct(&d.aig, &RailMap::new(), d.first, good(&d), &time);
        assert_eq!(r.stopped, Some(SearchStop::Time));
        assert_eq!((r.lemmas, r.proves), (Vec::new(), Vec::new()));
    }

    #[test]
    fn budget_stop_reported() {
        let d = two_counters(false, false);
        let mut c = good(&d);
        c.push(Candidate::Equal(d.lits[0], d.lits[3]));
        let rounds = SearchBudget {
            rounds: 1,
            ..budget()
        };
        let r = induct(&d.aig, &RailMap::new(), d.first, c.clone(), &rounds);
        assert_eq!(r.stopped, Some(SearchStop::Rounds));
        assert_eq!((r.lemmas, r.proves), (Vec::new(), Vec::new()));
        let time = SearchBudget {
            backstop: Duration::ZERO,
            ..budget()
        };
        let r = induct(&d.aig, &RailMap::new(), d.first, c.clone(), &time);
        assert_eq!(r.stopped, Some(SearchStop::Time));
        let conf = SearchBudget {
            conflicts: Some(0),
            ..budget()
        };
        let r = induct(&d.aig, &RailMap::new(), d.first, c, &conf);
        assert_eq!(r.stopped, Some(SearchStop::Conflicts));
    }

    /// What a result holds that does not depend on the clock.
    fn essence(
        r: &Induction,
    ) -> (
        Vec<Candidate>,
        Vec<u32>,
        u32,
        Drops,
        Option<SearchStop>,
        u64,
    ) {
        (
            r.lemmas.clone(),
            r.proves.clone(),
            r.rounds,
            r.drops,
            r.stopped,
            r.work,
        )
    }

    #[test]
    fn the_work_budget_decides_where_a_run_stops_and_wall_time_does_not() {
        let d = two_counters(false, false);
        let mut c = good(&d);
        c.push(Candidate::Equal(d.lits[0], d.lits[3]));
        c.push(Candidate::Inverse(d.lits[1], d.lits[3]));
        let run = |work: u64| {
            let b = SearchBudget { work, ..budget() };
            induct(&d.aig, &RailMap::new(), d.first, c.clone(), &b)
        };
        let full = run(u64::MAX);
        assert_eq!(full.stopped, None);
        assert!(full.work > 2, "{}", full.work);
        // The units the run used are enough, and one unit less is not.
        let exact = run(full.work);
        assert_eq!(essence(&exact), essence(&full));
        let short = run(full.work - 1);
        assert_eq!(short.stopped, Some(SearchStop::Work));
        assert_eq!((&short.lemmas, &short.proves), (&Vec::new(), &Vec::new()));
        assert_eq!(run(0).stopped, Some(SearchStop::Work));
        // A slow solver changes nothing: the same stop point and the same result.
        crate::slowdown::set(Duration::from_millis(3));
        let slow_exact = run(full.work);
        let slow_short = run(full.work - 1);
        crate::slowdown::set(Duration::ZERO);
        assert_eq!(essence(&slow_exact), essence(&full));
        assert_eq!(essence(&slow_short), essence(&short));
    }

    #[test]
    fn a_charge_over_the_budget_is_a_work_stop_even_when_the_guard_fired_too() {
        let run = Run::new(SearchBudget {
            work: 3,
            ..budget()
        });
        run.timed_out.store(true, Ordering::SeqCst);
        // Nothing over the budget: the guard is the reason.
        assert_eq!(run.stop_of(), SearchStop::Time);
        assert!(run.job.charge(5).is_err());
        // The same state after a charge over the budget: a work stop, not a time stop.
        assert_eq!(run.stop_of(), SearchStop::Work);
    }

    #[test]
    fn the_second_loop_of_a_staged_run_gets_the_work_the_first_left() {
        let (aig, first, ac, pr) = staged_design_with(true);
        let Candidate::Equal(p, _) = pr else {
            unreachable!()
        };
        let run = |work: u64| {
            let b = SearchBudget { work, ..budget() };
            induct_staged(
                &aig,
                &RailMap::new(),
                first,
                vec![ac, pr],
                vec![Candidate::Const(p, false)],
                &b,
                EACH,
            )
        };
        let full = run(u64::MAX);
        let one = full.paired.as_ref().expect("two loops");
        assert!(
            one.work > 0 && full.last.work > 1,
            "{} {}",
            one.work,
            full.last.work
        );
        // The units of the first loop and one more: the second loop runs out at once, and the
        // lemmas and proofs of the first loop count.
        let enough = run(one.work + full.last.work);
        assert_eq!(essence(&enough.last), essence(&full.last));
        let short = run(one.work + 1);
        assert_eq!(short.stop, Some(SearchStop::Work));
        assert_eq!(enough.stop, None);
        assert_eq!(short.paired.as_ref().map(|o| o.work), Some(one.work));
        assert_eq!(short.last.stopped, None);
        assert_eq!(short.last.lemmas, one.lemmas);
        assert_eq!(short.last.proves, vec![0]);
        // The same budget with a slow solver gives the same result.
        crate::slowdown::set(Duration::from_millis(2));
        let slow = run(one.work + 1);
        crate::slowdown::set(Duration::ZERO);
        assert_eq!(essence(&slow.last), essence(&short.last));
    }

    const EACH: StepCheck = StepCheck::Each {
        conflicts: 10_000,
        lanes: true,
    };

    #[test]
    fn every_dropped_candidate_is_logged_once_with_its_round_and_cause() {
        let d = two_counters(false, false);
        let mut c = good(&d);
        c.push(Candidate::Equal(d.lits[0], d.lits[3]));
        c.push(Candidate::Const(d.lits[0], false));
        c.push(Candidate::Inverse(d.lits[1], d.lits[3]));
        for check in [StepCheck::Any, EACH] {
            let r = induct_with(
                &d.aig,
                &RailMap::new(),
                d.first,
                c.clone(),
                &budget(),
                check,
            );
            let mut logged: Vec<Candidate> = r
                .dropped
                .iter()
                .filter_map(|x| match x.item {
                    DropItem::Cand(k) => Some(k),
                    _ => None,
                })
                .collect();
            logged.sort_unstable();
            let mut gone: Vec<Candidate> = c
                .iter()
                .filter(|k| !r.lemmas.contains(k))
                .copied()
                .collect();
            gone.sort_unstable();
            assert_ne!(gone, Vec::<Candidate>::new());
            assert_eq!(logged, gone, "{check:?}");
            for x in &r.dropped {
                assert!(x.round <= r.rounds, "{x:?}");
                assert_eq!(x.round == 0, x.cause == DropCause::Base, "{x:?}");
            }
        }
    }

    #[test]
    fn the_drop_log_names_the_base_case_and_the_counterexample_round() {
        // `a == 1` fails in the reset state; `c == 0` holds there but its successor reads an
        // input, so the first step round refutes it; `a == 0` and `b == 0` stay.
        let (aig, mut cands) = lanes_design();
        let Candidate::Const(la, _) = cands[0] else {
            unreachable!("`lanes_design` gives constants")
        };
        cands.push(Candidate::Const(la, true));
        let r = induct_with(
            &aig,
            &RailMap::new(),
            Lit::FALSE,
            cands.clone(),
            &budget(),
            StepCheck::Any,
        );
        assert_eq!(
            r.dropped.iter().map(Dropped::key).collect::<Vec<_>>(),
            vec![
                (0, DropCause::Base, DropItem::Cand(cands[3])),
                (1, DropCause::Cti, DropItem::Cand(cands[2])),
            ]
        );
    }

    #[test]
    fn each_check_reaches_the_same_fixed_point() {
        let d = two_counters(false, false);
        let mut c = good(&d);
        c.push(Candidate::Equal(d.lits[0], d.lits[3]));
        c.push(Candidate::Const(d.lits[0], false));
        c.push(Candidate::Inverse(d.lits[1], d.lits[3]));
        let any = induct(&d.aig, &RailMap::new(), d.first, c.clone(), &budget());
        let each = induct_with(&d.aig, &RailMap::new(), d.first, c, &budget(), EACH);
        assert_eq!((&each.lemmas, &each.proves), (&any.lemmas, &any.proves));
        assert_eq!(each.lemmas, good(&d));
        assert!(is_inductive(&wit(&d.aig, &each, &RailMap::new(), d.first)));
        // At most one call per live item in every round; the last round drops nothing.
        for r in &each.log {
            assert!(r.calls <= r.live, "{r:?}");
        }
        assert_eq!(each.log.last().map(|r| r.dropped), Some(0));
    }

    #[test]
    fn each_check_assumes_one_literal_per_call() {
        // The hypotheses of a round are clauses of its solver, not assumptions: a call costs
        // the same whatever the number of live items.
        let d = two_counters(false, false);
        let mut c = good(&d);
        c.push(Candidate::Equal(d.lits[0], d.lits[3]));
        c.push(Candidate::Const(d.lits[0], false));
        let each = induct_with(&d.aig, &RailMap::new(), d.first, c, &budget(), EACH);
        assert!(each.log.len() >= 2, "{:?}", each.log);
        for r in &each.log {
            assert_eq!(r.assumed, r.calls, "{r:?}");
        }
        assert!(is_inductive(&wit(&d.aig, &each, &RailMap::new(), d.first)));
    }

    #[test]
    fn each_check_drops_what_a_later_drop_breaks() {
        // u' = w, w' = i & s, s' = 1, all 0 at reset: one step after reset u and w are 0.
        // `u == 0` comes first and passes while `w == 0` is still assumed; `w == 0` then goes
        // in the same round. With the lanes off, only the next round, without `w == 0`, can
        // drop `u == 0`; a loop that ended after the round with drops would keep it.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let i = b.input("i");
        let u = b.latch("u", Init::Zero);
        let w = b.latch("w", Init::Zero);
        let sl = b.latch("s", Init::Zero);
        let (ul, wl, ss) = (b.latch_lit(u), b.latch_lit(w), b.latch_lit(sl));
        b.set_next(sl, Lit::TRUE);
        b.set_next(u, wl);
        let nw = b.and(i, ss);
        b.set_next(w, nw);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = vec![Candidate::Const(ul, false), Candidate::Const(wl, false)];
        let no_lanes = StepCheck::Each {
            conflicts: 10_000,
            lanes: false,
        };
        let r = induct_with(&aig, &RailMap::new(), first, c, &budget(), no_lanes);
        assert_eq!(r.lemmas, Vec::new());
        assert_eq!(r.stopped, None);
        assert!(r.log.len() >= 3, "{:?} {:?}", r.log, r.drops);
        assert_eq!(r.drops.by_lanes, 0);
        assert!(is_inductive(&wit(&aig, &r, &RailMap::new(), first)));
    }

    #[test]
    fn each_check_drops_an_item_whose_call_runs_out() {
        // a * b == b * a with `a` loaded from inputs and `b` held: true and inductive, but no
        // call settles a multiplier miter in one conflict, so the items go and the rest is
        // still inductive.
        const N: usize = 8;
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let mut reg = |name: &str, load: bool| -> Vec<Lit> {
            (0..N)
                .map(|i| {
                    let id = b.latch(format!("{name}{i}"), Init::Zero);
                    let l = b.latch_lit(id);
                    let next = if load { b.input(format!("d{i}")) } else { l };
                    b.set_next(id, next);
                    l
                })
                .collect()
        };
        let (x, y) = (reg("a", true), reg("b", false));
        let p = multiply(&mut b, &x, &y);
        let q = multiply(&mut b, &y, &x);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c: Vec<Candidate> = (N..2 * N).map(|k| Candidate::Equal(p[k], q[k])).collect();
        let tight = induct_with(
            &aig,
            &RailMap::new(),
            first,
            c.clone(),
            &budget(),
            StepCheck::Each {
                conflicts: 1,
                lanes: true,
            },
        );
        assert_eq!(tight.stopped, None);
        assert!(
            tight.log.iter().map(|r| r.exhausted).sum::<u64>() > 0,
            "{:?}",
            tight.log
        );
        assert!(tight.lemmas.len() < c.len());
        assert!(is_inductive(&wit(&aig, &tight, &RailMap::new(), first)));
    }

    /// `a * b` and `b * a` of `n` bits, `a` loaded from inputs (held when `init` is free) and `b`
    /// held, both starting at `init`: the design, `first` and the equalities of the high bits.
    fn commuted(n: usize, init: Init) -> (Aig, Lit, Vec<Candidate>) {
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let mut reg = |name: &str, load: bool| -> Vec<Lit> {
            (0..n)
                .map(|i| {
                    let id = b.latch(format!("{name}{i}"), init);
                    let l = b.latch_lit(id);
                    let next = if load { b.input(format!("d{i}")) } else { l };
                    b.set_next(id, next);
                    l
                })
                .collect()
        };
        let (x, y) = (reg("a", init != Init::Free), reg("b", false));
        let p = multiply(&mut b, &x, &y);
        let q = multiply(&mut b, &y, &x);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = (n..2 * n).map(|k| Candidate::Equal(p[k], q[k])).collect();
        (aig, first, c)
    }

    fn each(conflicts: u64) -> StepCheck {
        StepCheck::Each {
            conflicts,
            lanes: true,
        }
    }

    #[test]
    fn a_call_that_runs_out_settles_after_the_later_calls_of_its_group() {
        let (aig, first, c) = commuted(4, Init::Zero);
        let r = induct_with(
            &aig,
            &RailMap::new(),
            first,
            c.clone(),
            &budget(),
            each(100),
        );
        assert_eq!(r.lemmas, c, "{:?}", r.log);
        let sum = |f: fn(&RoundLog) -> u64| r.log.iter().map(f).sum::<u64>();
        assert_eq!(sum(|l| l.retries), 3, "{:?}", r.log);
        assert_eq!(sum(|l| l.retried), 3, "{:?}", r.log);
        assert_eq!(sum(|l| l.exhausted), 0, "{:?}", r.log);
        assert_eq!(r.dropped, Vec::new());
        assert!(is_inductive(&wit(&aig, &r, &RailMap::new(), first)));
    }

    #[test]
    fn calls_that_run_out_are_made_again_in_the_solver_of_their_own_group() {
        // Two copies of one size with no variable in common: two groups, two solvers.
        // A second call of the first group after the solver is replaced would read a literal
        // that is another query of the second solver, or none.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let mut c = Vec::new();
        for (copy, n) in [5usize, 5].into_iter().enumerate() {
            let mut reg = |name: &str, load: bool| -> Vec<Lit> {
                (0..n)
                    .map(|i| {
                        let id = b.latch(format!("{name}{copy}_{i}"), Init::Zero);
                        let l = b.latch_lit(id);
                        let next = if load {
                            b.input(format!("d{copy}_{i}"))
                        } else {
                            l
                        };
                        b.set_next(id, next);
                        l
                    })
                    .collect()
            };
            let (x, y) = (reg("a", true), reg("b", false));
            let p = multiply(&mut b, &x, &y);
            let q = multiply(&mut b, &y, &x);
            c.extend((n..2 * n).map(|k| Candidate::Equal(p[k], q[k])));
        }
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let r = induct_with(
            &aig,
            &RailMap::new(),
            first,
            c.clone(),
            &budget(),
            each(500),
        );
        assert_eq!(r.lemmas, c, "{:?}", r.log);
        let groups: u64 = r.log.iter().map(|l| l.groups).max().unwrap_or(0);
        assert!(groups >= 2, "{:?}", r.log);
        let sum = |f: fn(&RoundLog) -> u64| r.log.iter().map(f).sum::<u64>();
        let tries = sum(|l| l.retries);
        assert!(tries >= 2, "{:?}", r.log);
        assert_eq!(sum(|l| l.retried), tries, "{:?}", r.log);
        assert!(is_inductive(&wit(&aig, &r, &RailMap::new(), first)));
    }

    #[test]
    fn a_call_with_no_later_call_in_its_group_is_dropped_without_a_retry() {
        let (aig, first, c) = commuted(4, Init::Zero);
        let one = vec![c[1]];
        let r = induct_with(
            &aig,
            &RailMap::new(),
            first,
            one.clone(),
            &budget(),
            each(5),
        );
        assert_eq!(r.lemmas, Vec::new());
        let retries: u64 = r.log.iter().map(|l| l.retries).sum();
        let exhausted: u64 = r.log.iter().map(|l| l.exhausted).sum();
        assert_eq!((retries, exhausted), (0, 1), "{:?}", r.log);
        assert_eq!(
            r.dropped.iter().map(Dropped::key).collect::<Vec<_>>(),
            vec![(1, DropCause::Exhausted, DropItem::Cand(one[0]))]
        );
        assert_eq!(r.dropped[0].witness, Witness::Exhausted);
    }

    #[test]
    fn a_call_of_the_reset_round_that_runs_out_is_never_made_again() {
        // Free starts: `first` excuses the base case, and the step from reset compares the
        // two products over free values, which no call settles in one conflict.
        let (aig, first, c) = commuted(6, Init::Free);
        let r = induct_with(&aig, &RailMap::new(), first, c, &budget(), each(1));
        assert_eq!(r.lemmas, Vec::new());
        let retries: u64 = r.log.iter().map(|l| l.retries).sum();
        assert_eq!(retries, 0, "{:?}", r.log);
        let in_reset = r
            .dropped
            .iter()
            .filter(|d| d.round == 1 && d.cause == DropCause::Exhausted)
            .count();
        assert!(in_reset >= 2, "{:?}", r.dropped);
    }

    /// Gold `a` and impl `c` (`a' = a ^ p`, `c' = c ^ r`) with the bad `j & (a != c)`, and `p`,
    /// `r` that both load the input `i`. `a == c` is inductive only together with `p == r`.
    fn staged_design() -> (Aig, Lit, Candidate, Candidate) {
        staged_design_with(false)
    }

    /// [`staged_design`], with `k` a second bad that an input sets when `input_bad` is set.
    fn staged_design_with(input_bad: bool) -> (Aig, Lit, Candidate, Candidate) {
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let i = b.input("i");
        let ids: Vec<_> = ["a", "c", "p", "r"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        let na = xor1(&mut b, l[0], l[2]);
        let nc = xor1(&mut b, l[1], l[3]);
        b.set_next(ids[0], na);
        b.set_next(ids[1], nc);
        b.set_next(ids[2], i);
        b.set_next(ids[3], i);
        // The bad reads `a != c` only under an input, so it does not imply `a == c` itself.
        let j = b.input("j");
        let ne = xor1(&mut b, l[0], l[1]);
        let bad = b.and(ne, j);
        b.bad("a != c", bad);
        if input_bad {
            let k = b.input("k");
            b.bad("k", k);
        }
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        (
            aig,
            first,
            Candidate::Equal(l[0], l[1]),
            Candidate::Equal(l[2], l[3]),
        )
    }

    #[test]
    fn a_pair_dropped_alone_joins_the_second_loop_from_the_simulation() {
        let (aig, first, ac, pr) = staged_design();
        let r = induct_staged(
            &aig,
            &RailMap::new(),
            first,
            vec![ac],
            vec![pr, ac],
            &budget(),
            EACH,
        );
        let one = r.paired.expect("two loops");
        assert_eq!(one.lemmas, Vec::new(), "a == c alone is not inductive");
        assert_eq!(r.last.stopped, None);
        assert_eq!(r.last.proves, vec![0]);
        assert!(r.last.lemmas.contains(&ac) && r.last.lemmas.contains(&pr));
    }

    #[test]
    fn the_pairs_join_the_second_loop_when_the_first_stops() {
        // One round: the first loop drops `a == c` and stops before it can end; the second
        // loop needs one round that drops nothing.
        let (aig, first, ac, pr) = staged_design();
        let one_round = SearchBudget {
            rounds: 1,
            ..budget()
        };
        let r = induct_staged(
            &aig,
            &RailMap::new(),
            first,
            vec![ac],
            vec![pr],
            &one_round,
            EACH,
        );
        assert_eq!(r.paired.map(|o| o.stopped), Some(Some(SearchStop::Rounds)));
        assert_eq!(r.last.stopped, None);
        assert_eq!(r.last.proves, vec![0]);
    }

    #[test]
    fn the_second_loop_is_skipped_when_the_pairs_prove_every_bad() {
        let (aig, first, ac, pr) = staged_design();
        let Candidate::Equal(p, _) = pr else {
            unreachable!()
        };
        let r = induct_staged(
            &aig,
            &RailMap::new(),
            first,
            vec![ac, pr],
            vec![Candidate::Const(p, false)],
            &budget(),
            EACH,
        );
        let one = r.paired.expect("the first loop");
        assert_eq!(one.proves, vec![0]);
        assert_eq!(r.last.proves, vec![0]);
        assert_eq!(r.last.lemmas, one.lemmas);
        assert_eq!(r.last.log, Vec::new(), "no second loop");
    }

    #[test]
    fn the_first_loop_counts_when_the_second_stops() {
        // A second bad that an input sets: the pairs prove only the first. The second loop
        // drops the false `p == 0` in its first round and stops on the round budget.
        let (aig, first, ac, pr) = staged_design_with(true);
        let Candidate::Equal(p, _) = pr else {
            unreachable!()
        };
        let one_round = SearchBudget {
            rounds: 1,
            ..budget()
        };
        let r = induct_staged(
            &aig,
            &RailMap::new(),
            first,
            vec![ac, pr],
            vec![Candidate::Const(p, false)],
            &one_round,
            EACH,
        );
        let one = r.paired.expect("two loops");
        assert_eq!((one.stopped, one.proves.clone()), (None, vec![0]));
        assert_eq!(r.last.stopped, None);
        assert_eq!(r.last.proves, vec![0]);
        assert_eq!(r.last.lemmas, one.lemmas);
    }

    /// [`induct_with`] with the plain encoding of the step case (the hypotheses as clauses of
    /// one solver over the whole step model), the reference of the reduced model.
    fn induct_plain(
        aig: &Aig,
        rails: &RailMap,
        first: Lit,
        candidates: &[Candidate],
        check: StepCheck,
    ) -> Induction {
        let run = Run::new(budget());
        let mut out = Induction {
            lemmas: Vec::new(),
            proves: Vec::new(),
            rounds: 0,
            drops: Drops::default(),
            stopped: None,
            log: Vec::new(),
            work: 0,
            dropped: Vec::new(),
            roots: Vec::new(),
            root_x: Vec::new(),
            prov: Prov::default(),
            raw_drops: Vec::new(),
            exhausted_now: Vec::new(),
        };
        match fixed_point(
            aig, rails, first, candidates, &run, check, false, None, None, &mut out,
        ) {
            Ok((lemmas, proves)) => {
                out.lemmas = lemmas.into_iter().map(|i| candidates[i]).collect();
                out.proves = proves;
            }
            Err(stop) => out.stopped = Some(stop),
        }
        out
    }

    const UNLIMITED: StepCheck = StepCheck::Each {
        conflicts: u64::MAX,
        lanes: true,
    };

    #[test]
    fn a_merge_that_fails_at_frame_1_is_dropped() {
        // c' = 1, a' = c, b' = 0, all 0 at reset: a == b holds at reset and one step later,
        // then a becomes 1. The reduced model merges a and b at frame 0; the check at frame 1
        // (a' = c, free, against b' = 0) must still drop the pair.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let ids: Vec<_> = ["a", "b", "c"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        b.set_next(ids[0], l[2]);
        b.set_next(ids[1], Lit::FALSE);
        b.set_next(ids[2], Lit::TRUE);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = vec![Candidate::Equal(l[0], l[1])];
        let r = induct_with(&aig, &RailMap::new(), first, c, &budget(), UNLIMITED);
        assert_eq!(r.stopped, None);
        assert_eq!(r.lemmas, Vec::new());
        // The reset step keeps the pair; the step with the merge drops it.
        assert_eq!(r.log[0].sat, 1, "{:?}", r.log);
        assert!(is_inductive(&wit(&aig, &r, &RailMap::new(), first)));
    }

    #[test]
    fn a_guard_set_to_0_lets_its_pair_merge() {
        // gx' = 0, g' = !g & en, i' = !i & en, all 0 at reset, g guarded by gx. With
        // `gx == 0` merged, `gx | g == i` merges g and i, so their next states are one node and
        // no call is needed.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let en = b.input("en");
        let ids: Vec<_> = ["g", "gx", "i"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        let ng = b.and(!l[0], en);
        let ni = b.and(!l[2], en);
        b.set_next(ids[0], ng);
        b.set_next(ids[1], Lit::FALSE);
        b.set_next(ids[2], ni);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(l[0], l[1]);
        let c = vec![Candidate::Const(l[1], false), Candidate::Equal(l[0], l[2])];
        let r = induct_with(&aig, &rails, first, c.clone(), &budget(), UNLIMITED);
        assert_eq!(r.stopped, None);
        assert_eq!(r.lemmas, c);
        assert_eq!(r.log.iter().map(|g| g.calls).sum::<u64>(), 0, "{:?}", r.log);
        assert!(is_inductive(&wit(&aig, &r, &rails, first)));
    }

    /// A random design with a reset marker (or, one in eight, a `first` that is none), x rails on some latches, bads, and candidates
    /// over latches and internal nodes (random ones and those of the simulation).
    #[allow(
        clippy::cast_possible_truncation,
        clippy::range_plus_one,
        reason = "small random counts"
    )]
    fn random_design(seed: u64) -> (Aig, Lit, RailMap, Vec<Candidate>) {
        let mut rng =
            sc_kernel::Rng::new(seed, "equiv-search.induct.random", sc_kernel::TaskKey(seed));
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        let first = b.latch_lit(f);
        let n_in = 1 + rng.below(3) as usize;
        let n_l = 3 + rng.below(5) as usize;
        let mut pool: Vec<Lit> = (0..n_in).map(|i| b.input(format!("i{i}"))).collect();
        let ids: Vec<_> = (0..n_l)
            .map(|k| {
                let init = match rng.below(8) {
                    0 => Init::Free,
                    1 | 2 => Init::One,
                    _ => Init::Zero,
                };
                b.latch(format!("l{k}"), init)
            })
            .collect();
        let ls: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        pool.extend(&ls);
        let pick = |rng: &mut sc_kernel::Rng, pool: &[Lit]| {
            let l = pool[rng.below(pool.len() as u64) as usize];
            if rng.below(2) == 0 { l } else { !l }
        };
        for _ in 0..4 + rng.below(10) {
            let (x, y) = (pick(&mut rng, &pool), pick(&mut rng, &pool));
            let g = b.and(x, y);
            pool.push(g);
        }
        for &id in &ids {
            let next = match rng.below(6) {
                0 => Lit::FALSE,
                1 => b.latch_lit(id),
                _ => pick(&mut rng, &pool),
            };
            b.set_next(id, next);
        }
        // One design in eight has a `first` that is no reset marker.
        let next_first = if rng.below(8) == 0 {
            pick(&mut rng, &pool)
        } else {
            Lit::FALSE
        };
        b.set_next(f, next_first);
        for k in 0..1 + rng.below(2) {
            let bad = pick(&mut rng, &pool[n_in..]);
            b.bad(format!("b{k}"), bad);
        }
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        if n_l >= 4 && rng.below(2) == 0 {
            rails.insert(ls[0], ls[n_l - 1]);
        }
        let mut c = candidates(&aig, &rails, 2, 8, seed);
        for _ in 0..6 {
            let (x, y) = (pick(&mut rng, &ls), pick(&mut rng, &pool[n_in..]));
            if x.var() == y.var() {
                continue;
            }
            c.push(match rng.below(3) {
                0 => Candidate::Equal(x, y),
                1 => Candidate::Inverse(x, y),
                _ => Candidate::Const(x, rng.below(2) == 0),
            });
        }
        let mut unique = std::collections::HashSet::new();
        c.retain(|k| unique.insert(*k));
        (aig, first, rails, c)
    }

    #[test]
    fn the_reduced_model_reaches_the_plain_fixed_point() {
        let (mut differ, mut kept, mut refines) = (Vec::new(), 0usize, 0u64);
        for seed in 0..400 {
            let (aig, first, rails, c) = random_design(seed);
            let plain = induct_plain(&aig, &rails, first, &c, UNLIMITED);
            let red = induct_with(&aig, &rails, first, c.clone(), &budget(), UNLIMITED);
            assert_eq!((plain.stopped, red.stopped), (None, None), "seed {seed}");
            if (&plain.lemmas, &plain.proves) != (&red.lemmas, &red.proves) {
                differ.push(seed);
            }
            kept += red.lemmas.len();
            refines += red.log.iter().map(|l| l.refines).sum::<u64>();
            if red.proves.len() == aig.bads().len() {
                assert!(is_inductive(&wit(&aig, &red, &rails, first)), "seed {seed}");
            }
        }
        assert_eq!(differ, Vec::<u64>::new());
        // The designs keep lemmas, so the comparison is not between empty sets.
        assert!(kept > 400, "{kept}");
        // The refinement runs in these designs: the comparison does not pass without it.
        assert!(refines > 0, "{refines}");
    }

    /// The result of a loop that a cache of the sweep can change: nothing but the lemmas, the
    /// proved bads and how it stopped.
    fn verdict(r: &Induction) -> (Vec<Candidate>, Vec<u32>, Option<SearchStop>) {
        (r.lemmas.clone(), r.proves.clone(), r.stopped)
    }

    #[test]
    fn the_sweep_cache_reaches_the_fixed_point_of_the_full_sweep() {
        let (mut differ, mut taken, mut proved_again, mut rounds, mut checked) =
            (Vec::new(), 0u64, 0u64, 0u64, 0u64);
        for seed in 0..400 {
            let (aig, first, rails, c) = random_design(seed);
            let run = |mode| {
                step::set_test_mode(mode);
                induct_with(&aig, &rails, first, c.clone(), &budget(), UNLIMITED)
            };
            let off = run(step::CacheMode::Off);
            // Every pair that the cache knows is solved again and must give the kept answer.
            let before = step::verified();
            let verified = run(step::CacheMode::Verify);
            checked += step::verified() - before;
            let on = run(step::CacheMode::On);
            assert_eq!(verdict(&off), verdict(&verified), "verify, seed {seed}");
            if verdict(&off) != verdict(&on) {
                differ.push(seed);
            }
            taken += on
                .log
                .iter()
                .map(|l| l.kept_unsat + l.kept_sat)
                .sum::<u64>();
            proved_again += verified
                .log
                .iter()
                .map(|l| l.kept_unsat + l.kept_sat)
                .sum::<u64>();
            rounds += u64::from(off.rounds);
        }
        step::set_test_mode(step::CacheMode::On);
        assert_eq!(differ, Vec::<u64>::new());
        // The comparison is not between runs that never repeat a pair.
        assert!(rounds > 400, "{rounds}");
        assert!(taken > 0, "{taken}");
        // Every kept answer that Verify found was solved again and confirmed (no call here
        // runs out of conflicts).
        assert!(
            checked > 0 && checked == proved_again,
            "{checked} {proved_again}"
        );
    }

    fn store_of(states: &[(&[bool], &[bool], &[bool])]) -> CtiStore {
        let mut st = CtiStore::default();
        for (s, i, n) in states {
            st.push(s, i, n);
        }
        st
    }

    #[test]
    fn a_stored_state_that_violates_a_live_item_drops_nothing() {
        // From b = 1 the successor sets a, but the state violates `b == 0`, a live item: it
        // is no counterexample to induction (the rule of `lanes_drop`).
        let (aig, cands) = lanes_design();
        let its = items(&aig, &RailMap::new(), Lit::FALSE, &cands);
        let mut alive = vec![true; its.len()];
        let store = store_of(&[(&[false, true, false], &[false], &[true])]);
        assert_eq!(
            replay(
                &Run::new(budget()),
                &LaneSim::default(),
                &aig,
                &its,
                &mut alive,
                &store,
                &mut Prov::new(its.len()),
            )
            .0,
            0
        );
        assert!(alive.iter().all(|&a| a));
    }

    #[test]
    fn a_stored_state_that_satisfies_every_live_item_drops_what_it_refutes() {
        let (aig, cands) = lanes_design();
        let its = items(&aig, &RailMap::new(), Lit::FALSE, &cands);
        let cand = |k: usize| its.iter().position(|it| it.kind == Kind::Cand(k)).unwrap();
        let mut alive = vec![true; its.len()];
        let store = store_of(&[(&[false, false, false], &[true], &[false])]);
        assert_eq!(
            replay(
                &Run::new(budget()),
                &LaneSim::default(),
                &aig,
                &its,
                &mut alive,
                &store,
                &mut Prov::new(its.len()),
            )
            .0,
            1
        );
        assert_eq!(
            (alive[cand(0)], alive[cand(1)], alive[cand(2)]),
            (true, true, false)
        );
    }

    #[test]
    fn a_drop_makes_a_state_rejected_before_count_in_the_next_pass() {
        // The first state has c = 1 and b = 1: it violates the live `c == 0`, so it counts only
        // after the second state (all 0) has dropped `c == 0`; then its successor has a = 1.
        let (aig, cands) = lanes_design();
        let cands = vec![cands[0], cands[2]];
        let its = items(&aig, &RailMap::new(), Lit::FALSE, &cands);
        let mut alive = vec![true; its.len()];
        let store = store_of(&[
            (&[false, true, true], &[false], &[false]),
            (&[false, false, false], &[true], &[false]),
        ]);
        assert_eq!(
            replay(
                &Run::new(budget()),
                &LaneSim::default(),
                &aig,
                &its,
                &mut alive,
                &store,
                &mut Prov::new(its.len()),
            )
            .0,
            2
        );
        assert!(
            its.iter()
                .zip(&alive)
                .all(|(it, &a)| a == (it.kind != Kind::Cand(0) && it.kind != Kind::Cand(1)))
        );
    }

    #[test]
    fn the_replay_is_charged_one_unit_per_batch_and_stops_on_the_work_budget() {
        let (aig, cands) = lanes_design();
        let its = items(&aig, &RailMap::new(), Lit::FALSE, &cands);
        // 130 states are 3 batches; every one violates the live `c == 0`, so nothing counts.
        let mut store = CtiStore::default();
        for _ in 0..130 {
            store.push(&[false, false, true], &[false], &[false]);
        }
        let run = Run::new(budget());
        let mut alive = vec![true; its.len()];
        let (d, stop) = replay(
            &run,
            &LaneSim::default(),
            &aig,
            &its,
            &mut alive,
            &store,
            &mut Prov::new(its.len()),
        );
        assert_eq!((d, stop), (0, Ok(())));
        assert_eq!(run.work(), 3);
        // Two units: the third batch is not run.
        let run = Run::new(SearchBudget {
            work: 2,
            ..budget()
        });
        let mut alive = vec![true; its.len()];
        let (_, stop) = replay(
            &run,
            &LaneSim::default(),
            &aig,
            &its,
            &mut alive,
            &store,
            &mut Prov::new(its.len()),
        );
        assert_eq!(stop, Err(SearchStop::Work));
        // A hang guard that has run out stops it before the first wave.
        let run = Run::new(SearchBudget {
            backstop: Duration::ZERO,
            ..budget()
        });
        let mut alive = vec![true; its.len()];
        let (_, stop) = replay(
            &run,
            &LaneSim::default(),
            &aig,
            &its,
            &mut alive,
            &store,
            &mut Prov::new(its.len()),
        );
        assert_eq!(stop, Err(SearchStop::Time));
    }

    #[test]
    fn the_store_stops_at_its_byte_bound() {
        let (aig, _) = lanes_design();
        let mut st = CtiStore {
            cap_bytes: Some(3 * 8),
            ..CtiStore::default()
        };
        // 3 latches, 1 input twice: 5 bits, one word of 8 bytes per state.
        for _ in 0..10 {
            st.push(&[true, false, true], &[true], &[false]);
        }
        assert_eq!(st.count, 3);
        assert!(st.bits.len() * 8 <= 3 * 8);
        // The bound of a run is the bytes of the waves of the replay, per variable.
        assert_eq!(
            replay_cap_bytes(&aig),
            (aig.num_vars() as usize + 1) * 16 * REPLAY_WAVE
        );
    }

    #[test]
    fn the_lane_that_dropped_an_item_is_stored_lane_zero_too() {
        // An input `i` and a latch `l` that holds 0; the candidate `i == 0` is violated at
        // frame 1 by the lanes whose frame-1 input is 1, from the lanes where it holds at
        // frame 0 (lane 0 has the model's input 0).
        let mut b = Aig::builder();
        let i = b.input("i");
        let l = b.latch("l", Init::Zero);
        let ll = b.latch_lit(l);
        b.set_next(l, ll);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let cands = vec![Candidate::Const(i, false)];
        let its = items(&aig, &RailMap::new(), Lit::FALSE, &cands);
        let mut with_zero = 0;
        for round in 1..64u64 {
            let rec = RefCell::new(Recorder::new(&RailMap::new(), Lit::FALSE, &params()));
            let mut alive = vec![true; its.len()];
            let n = lanes_drop(
                &LaneSim::default(),
                &aig,
                &its,
                &mut alive,
                &[false],
                &[false],
                round,
                Some(&rec),
                &mut Prov::new(its.len()),
                &Event {
                    model: &[],
                    h_r: &[],
                    store: None,
                    lanes: true,
                },
            );
            let seed = sc_kernel::Rng::new(round, "equiv-search.induct", sc_kernel::TaskKey(round))
                .next_u64();
            let r = sc_check::patterns::patterns(seed, 3, 6);
            let in0 = r.row(0)[0] & !1;
            let flip = r.row(2).iter().fold(!0u64, |a, &x| a & x) & 0xFFFF_FFFF_0000_0000;
            let lanes = r.row(1)[0] & !in0 & !flip;
            // The lowest such lane is stored, as one state for the one item it dropped.
            assert_eq!(n, u64::from(lanes != 0), "round {round}");
            assert_eq!(
                rec.borrow().store.count,
                usize::from(lanes != 0),
                "round {round}"
            );
            with_zero += lanes & 1;
        }
        assert!(with_zero > 0, "lane 0 never dropped in these rounds");
    }

    #[test]
    fn replaying_stored_states_keeps_the_fixed_point() {
        let (mut replayed, mut kept) = (0u64, 0usize);
        for seed in 0..400 {
            let (aig, first, rails, c) = random_design(seed);
            let plain = induct_with(&aig, &rails, first, c.clone(), &budget(), UNLIMITED);
            let rec = RefCell::new(Recorder::new(&rails, first, &params()));
            // The first loop on a part of the candidates fills the store, the second takes all.
            let half = &c[..c.len() / 2];
            let _ = induct_rec(&aig, &rails, first, half, &budget(), UNLIMITED, Some(&rec));
            let with = induct_rec(&aig, &rails, first, &c, &budget(), UNLIMITED, Some(&rec));
            assert_eq!((plain.stopped, with.stopped), (None, None), "seed {seed}");
            assert_eq!(
                (&plain.lemmas, &plain.proves),
                (&with.lemmas, &with.proves),
                "seed {seed}"
            );
            assert_eq!(
                with.drops.replayed,
                with.log.iter().map(|l| l.replayed).sum::<u64>(),
                "seed {seed}"
            );
            replayed += with.drops.replayed;
            kept += with.lemmas.len();
        }
        assert!(replayed > 0, "no stored state dropped anything");
        assert!(kept > 400, "{kept}");
    }

    /// A loop that has the stored states of earlier loops replays at every round, not only the
    /// first: a state that a drop of the loop has made valid drops its items at the next round.
    #[test]
    fn stored_states_are_replayed_at_every_round() {
        let mut later = 0u64;
        for seed in 0..400 {
            let (aig, first, rails, c) = random_design(seed);
            let rec = RefCell::new(Recorder::new(&rails, first, &params()));
            let half = &c[..c.len() / 2];
            let _ = induct_rec(&aig, &rails, first, half, &budget(), UNLIMITED, Some(&rec));
            let with = induct_rec(&aig, &rails, first, &c, &budget(), UNLIMITED, Some(&rec));
            let plain = induct_with(&aig, &rails, first, c.clone(), &budget(), UNLIMITED);
            assert_eq!(
                (&plain.lemmas, &plain.proves),
                (&with.lemmas, &with.proves),
                "seed {seed}"
            );
            later += with.log.iter().skip(1).map(|l| l.replayed).sum::<u64>();
        }
        assert!(later > 0, "no round after the first replayed");
    }

    /// The second loop of a staged run replays the states that the covered first loop stored.
    #[test]
    fn the_second_loop_of_a_staged_run_replays_the_states_of_the_first() {
        let mut replayed = 0u64;
        for seed in 0..400 {
            let (aig, first, rails, c) = random_design(seed);
            let (paired, simulated) = c.split_at(c.len() / 2);
            let staged = staged_loops(
                &aig,
                &rails,
                first,
                paired.to_vec(),
                simulated.to_vec(),
                &budget(),
                UNLIMITED,
                Some(&params()),
                None,
                &SimCache::new(),
            );
            assert_eq!(staged.stop, None, "seed {seed}");
            // Only the runs that have a second loop count.
            if staged.paired.is_some() && !staged.last.log.is_empty() {
                replayed += staged.last.drops.replayed;
            }
        }
        assert!(replayed > 0, "the second loop replayed nothing");
    }

    /// The replay at every round, the store of the second loop and the drops of calls that run
    /// out of conflicts are the same at any thread count, drops and their causes included.
    #[test]
    fn the_reuse_across_loops_is_the_same_at_one_and_four_threads() {
        let limited = StepCheck::Each {
            conflicts: 2,
            lanes: true,
        };
        let go = || {
            let mut out = Vec::new();
            for seed in 0..60 {
                let (aig, first, rails, c) = random_design(seed);
                for check in [UNLIMITED, limited] {
                    let staged = staged_loops(
                        &aig,
                        &rails,
                        first,
                        c[..c.len() / 2].to_vec(),
                        c[c.len() / 2..].to_vec(),
                        &budget(),
                        check,
                        Some(&params()),
                        None,
                        &SimCache::new(),
                    );
                    let loops: Vec<&Induction> = std::iter::once(&staged.last)
                        .chain(staged.paired.iter())
                        .chain(staged.batches.iter())
                        .collect();
                    for l in loops {
                        let rows: Vec<(u64, u64, u64, u64, u64)> = l
                            .log
                            .iter()
                            .map(|r| (r.live, r.calls, r.dropped, r.replayed, r.replay_work))
                            .collect();
                        out.push((
                            l.lemmas.clone(),
                            l.proves.clone(),
                            l.work,
                            l.drops,
                            l.dropped.clone(),
                            rows,
                        ));
                    }
                }
            }
            out
        };
        let one = sc_kernel::run_at(1, go).unwrap_or_else(|e| panic!("{}", e.message));
        let four = sc_kernel::run_at(4, go).unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(one, four);
        assert!(one.iter().any(|x| x.3.replayed > 0));
        // The provenance of the replayed drops is part of what is compared above.
        assert!(
            one.iter().any(|x| x
                .4
                .iter()
                .any(|d| d.witness == Witness::Replay && d.store.is_some())),
            "no replay drop with a stored witness"
        );
        assert!(
            one.iter()
                .any(|x| x.4.iter().any(|d| d.cause == DropCause::Exhausted)),
            "no call ran out of conflicts"
        );
        assert!(one.iter().any(|x| x.5.iter().any(|r| r.4 > 0)));
    }

    #[test]
    fn a_first_that_stays_set_takes_the_plain_encoding() {
        // `first` stays 1, so no step after reset has it 0: the reduced model's argument
        // fails. a' = a from 1, b' = i & !first from 0; `a == 1` and `a == 0` contradict each other
        // where `first` is 0, so the plain step case keeps every candidate, also `b == 0`.
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        let first = b.latch_lit(f);
        b.set_next(f, first);
        let i = b.input("i");
        let a = b.latch("a", Init::One);
        let bb = b.latch("b", Init::Zero);
        let (al, bl) = (b.latch_lit(a), b.latch_lit(bb));
        b.set_next(a, al);
        let nb = b.and(i, !first);
        b.set_next(bb, nb);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = vec![
            Candidate::Const(al, true),
            Candidate::Const(al, false),
            Candidate::Const(bl, false),
        ];
        let plain = induct_plain(&aig, &RailMap::new(), first, &c, UNLIMITED);
        let r = induct_with(
            &aig,
            &RailMap::new(),
            first,
            c.clone(),
            &budget(),
            UNLIMITED,
        );
        assert_eq!(plain.lemmas, c);
        assert_eq!((r.lemmas, r.proves), (plain.lemmas, plain.proves));
    }

    #[test]
    fn a_guarded_pair_does_not_merge_while_its_guard_is_open() {
        // The x miter (g is 0 where gx is set, i is not) with p' = g and q' = i: `gx | g == i`
        // is inductive, `p == q` is not (g != i where gx is set). Merging g and i without
        // their guard would keep `p == q`.
        let mut b = Aig::builder();
        let en = b.input("en");
        let xin = b.input("x");
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let ids: Vec<_> = ["g", "gx", "i", "p", "q"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        let ng = b.and(en, !xin);
        b.set_next(ids[0], ng);
        b.set_next(ids[1], xin);
        b.set_next(ids[2], en);
        b.set_next(ids[3], l[0]);
        b.set_next(ids[4], l[2]);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(l[0], l[1]);
        let gi = Candidate::Equal(l[0], l[2]);
        let c = vec![gi, Candidate::Equal(l[3], l[4])];
        let r = induct_with(&aig, &rails, first, c, &budget(), UNLIMITED);
        assert_eq!(r.stopped, None);
        assert_eq!(r.lemmas, vec![gi]);
    }

    /// The default conflict limit of a step call (`sc-equiv`).
    const DEFAULT: StepCheck = StepCheck::Each {
        conflicts: 1000,
        lanes: true,
    };

    /// Registers of a datapath miter: gold value bits with one x latch per register (the
    /// gold value is 0 where the loaded data is x, as the dual-rail encoding does), impl bits
    /// that load the data alone. Each register loads the inputs `d` when its own input `ld`
    /// is set.
    struct Regs {
        gold: Vec<Vec<Lit>>,
        x: Vec<Lit>,
        imp: Vec<Vec<Lit>>,
    }

    fn regs(b: &mut AigBuilder, rails: &mut RailMap, n: usize, w: usize) -> Regs {
        let d: Vec<Lit> = (0..w).map(|k| b.input(format!("d{k}"))).collect();
        let xd = b.input("xd");
        let mut r = Regs {
            gold: Vec::new(),
            x: Vec::new(),
            imp: Vec::new(),
        };
        for j in 0..n {
            let ld = b.input(format!("ld{j}"));
            let xid = b.latch(format!("x{j}"), Init::Zero);
            let x = b.latch_lit(xid);
            let nx = mux(b, ld, xd, x);
            b.set_next(xid, nx);
            let (mut gold, mut imp) = (Vec::new(), Vec::new());
            for (k, &dk) in d.iter().enumerate() {
                let gid = b.latch(format!("g{j}_{k}"), Init::Zero);
                let iid = b.latch(format!("i{j}_{k}"), Init::Zero);
                let (g, i) = (b.latch_lit(gid), b.latch_lit(iid));
                let dg = b.and(dk, !xd);
                let ng = mux(b, ld, dg, g);
                let ni = mux(b, ld, dk, i);
                b.set_next(gid, ng);
                b.set_next(iid, ni);
                rails.insert(g, x);
                gold.push(g);
                imp.push(i);
            }
            r.gold.push(gold);
            r.x.push(x);
            r.imp.push(imp);
        }
        r
    }

    fn mux(b: &mut AigBuilder, s: Lit, t: Lit, e: Lit) -> Lit {
        let p = b.and(s, t);
        let q = b.and(!s, e);
        !b.and(!p, !q)
    }

    fn or(b: &mut AigBuilder, x: Lit, y: Lit) -> Lit {
        !b.and(!x, !y)
    }

    /// The sum of a ripple-carry adder.
    fn ripple(b: &mut AigBuilder, x: &[Lit], y: &[Lit]) -> Vec<Lit> {
        let mut c = Lit::FALSE;
        let mut s = Vec::new();
        for (&xk, &yk) in x.iter().zip(y) {
            let (sk, ck) = full_adder(b, xk, yk, c);
            s.push(sk);
            c = ck;
        }
        s
    }

    /// The sum of a Kogge-Stone parallel prefix adder.
    fn prefix(b: &mut AigBuilder, x: &[Lit], y: &[Lit]) -> Vec<Lit> {
        let p: Vec<Lit> = x.iter().zip(y).map(|(&a, &c)| xor2(b, a, c)).collect();
        let mut gg: Vec<Lit> = x.iter().zip(y).map(|(&a, &c)| b.and(a, c)).collect();
        let mut pp = p.clone();
        let mut d = 1;
        while d < x.len() {
            let (g0, p0) = (gg.clone(), pp.clone());
            for i in d..x.len() {
                let t = b.and(p0[i], g0[i - d]);
                gg[i] = or(b, g0[i], t);
                pp[i] = b.and(p0[i], p0[i - d]);
            }
            d *= 2;
        }
        (0..x.len())
            .map(|i| {
                if i == 0 {
                    p[0]
                } else {
                    xor2(b, p[i], gg[i - 1])
                }
            })
            .collect()
    }

    /// `regs[addr]` as a tree of 2:1 muxes, by the address bits from the lowest (`low`) or
    /// the highest.
    fn tree(b: &mut AigBuilder, addr: &[Lit], regs: &[Lit], low: bool) -> Lit {
        if regs.len() == 1 {
            return regs[0];
        }
        let half = regs.len() / 2;
        if low {
            let even: Vec<Lit> = regs.iter().copied().step_by(2).collect();
            let odd: Vec<Lit> = regs.iter().copied().skip(1).step_by(2).collect();
            let (e, o) = (
                tree(b, &addr[1..], &even, true),
                tree(b, &addr[1..], &odd, true),
            );
            mux(b, addr[0], o, e)
        } else {
            let top = addr.len() - 1;
            let lo = tree(b, &addr[..top], &regs[..half], false);
            let hi = tree(b, &addr[..top], &regs[half..], false);
            mux(b, addr[top], hi, lo)
        }
    }

    /// The pair candidates of the registers.
    fn reg_pairs(r: &Regs) -> Vec<Candidate> {
        r.gold
            .iter()
            .flatten()
            .zip(r.imp.iter().flatten())
            .map(|(&g, &i)| Candidate::Equal(g, i))
            .collect()
    }

    /// A ripple-carry adder in gold and a Kogge-Stone adder in the netlist on two registers
    /// of `w` bits, the bads `!x & (sum_g != sum_i)` per bit (`x` the x rail of the sum: the
    /// or of the operand rails).
    fn adder_miter(w: usize) -> (Aig, Lit, RailMap, Vec<Candidate>) {
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let mut rails = RailMap::new();
        let r = regs(&mut b, &mut rails, 2, w);
        let sg = ripple(&mut b, &r.gold[0], &r.gold[1]);
        let si = prefix(&mut b, &r.imp[0], &r.imp[1]);
        let x = or(&mut b, r.x[0], r.x[1]);
        for (k, (&g, &i)) in sg.iter().zip(&si).enumerate() {
            rails.insert(g, x);
            let d = xor1(&mut b, g, i);
            let bad = b.and(!x, d);
            b.bad(format!("s{k}"), bad);
        }
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let c = reg_pairs(&r);
        (aig, first, rails, c)
    }

    /// A register file of `n` registers of `w` bits read at a registered address: gold reads
    /// through a mux tree by the lowest address bit first, the netlist by the highest first.
    /// The bads `!x & (read_g != read_i)` per bit, `x` the x rail of the read (the address x
    /// or the x of the register read).
    fn mux_miter(n: usize, w: usize) -> (Aig, Lit, RailMap, Vec<Candidate>) {
        let bits = n.trailing_zeros() as usize;
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let mut rails = RailMap::new();
        let r = regs(&mut b, &mut rails, n, w);
        // The address register: gold bits with an x latch, impl bits.
        let xa = b.input("xa");
        let axid = b.latch("ax", Init::Zero);
        let ax = b.latch_lit(axid);
        b.set_next(axid, xa);
        let (mut ag, mut ai) = (Vec::new(), Vec::new());
        let mut c = reg_pairs(&r);
        for k in 0..bits {
            let a = b.input(format!("a{k}"));
            let (gid, iid) = (
                b.latch(format!("ag{k}"), Init::Zero),
                b.latch(format!("ai{k}"), Init::Zero),
            );
            let (g, i) = (b.latch_lit(gid), b.latch_lit(iid));
            let na = b.and(a, !xa);
            b.set_next(gid, na);
            b.set_next(iid, a);
            rails.insert(g, ax);
            c.push(Candidate::Equal(g, i));
            ag.push(g);
            ai.push(i);
        }
        let rx = tree(&mut b, &ag, &r.x, true);
        let x = or(&mut b, ax, rx);
        for k in 0..w {
            let col_g: Vec<Lit> = r.gold.iter().map(|reg| reg[k]).collect();
            let col_i: Vec<Lit> = r.imp.iter().map(|reg| reg[k]).collect();
            let g = tree(&mut b, &ag, &col_g, true);
            let i = tree(&mut b, &ai, &col_i, false);
            rails.insert(g, x);
            let d = xor1(&mut b, g, i);
            let bad = b.and(!x, d);
            b.bad(format!("r{k}"), bad);
        }
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        (aig, first, rails, c)
    }

    fn proves_all(aig: &Aig, first: Lit, rails: &RailMap, c: Vec<Candidate>, check: StepCheck) {
        let r = induct_with(aig, rails, first, c, &budget(), check);
        assert_eq!(r.stopped, None);
        let exhausted: u64 = r.log.iter().map(|l| l.exhausted).sum();
        assert_eq!(
            (r.proves.len(), exhausted),
            (aig.bads().len(), 0),
            "{:?}",
            r.log
        );
        // A plain query on the whole witness is the hard miter again; the certificate
        // decides. Here the witness is simulated, and the small sizes of
        // `the_datapath_miters_keep_the_plain_fixed_point` check it is inductive.
        never_bad(&wit(aig, &r, rails, first), &[]);
    }

    /// The register file of [`mux_miter`] read at two registered addresses into the adders of
    /// [`adder_miter`], as the ALU adder of a processor reads its register file: the bads
    /// `!x & (sum_g != sum_i)` per bit.
    fn read_add_miter(n: usize, w: usize) -> (Aig, Lit, RailMap, Vec<Candidate>) {
        read_add_miter_with(n, w, false)
    }

    /// [`read_add_miter`], with the top bit of the first read of the netlist (and so the top
    /// sum bit) wrong when the low six bits (or all, if fewer) of both reads are 1
    /// (`broken`). The wrong read agrees with gold in almost every lane.
    fn read_add_miter_with(
        n: usize,
        w: usize,
        broken: bool,
    ) -> (Aig, Lit, RailMap, Vec<Candidate>) {
        let bits = n.trailing_zeros() as usize;
        let mut b = Aig::builder();
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let mut rails = RailMap::new();
        let r = regs(&mut b, &mut rails, n, w);
        let mut c = reg_pairs(&r);
        let xa = b.input("xa");
        let mut ports = Vec::new();
        for p in 0..2 {
            let axid = b.latch(format!("ax{p}"), Init::Zero);
            let ax = b.latch_lit(axid);
            b.set_next(axid, xa);
            let (mut ag, mut ai) = (Vec::new(), Vec::new());
            for k in 0..bits {
                let a = b.input(format!("a{p}_{k}"));
                let (gid, iid) = (
                    b.latch(format!("ag{p}_{k}"), Init::Zero),
                    b.latch(format!("ai{p}_{k}"), Init::Zero),
                );
                let (g, i) = (b.latch_lit(gid), b.latch_lit(iid));
                let na = b.and(a, !xa);
                b.set_next(gid, na);
                b.set_next(iid, a);
                rails.insert(g, ax);
                c.push(Candidate::Equal(g, i));
                ag.push(g);
                ai.push(i);
            }
            let rx = tree(&mut b, &ag, &r.x, true);
            let x = or(&mut b, ax, rx);
            let (mut vg, mut vi) = (Vec::new(), Vec::new());
            for k in 0..w {
                let col_g: Vec<Lit> = r.gold.iter().map(|reg| reg[k]).collect();
                let col_i: Vec<Lit> = r.imp.iter().map(|reg| reg[k]).collect();
                let g = tree(&mut b, &ag, &col_g, true);
                rails.insert(g, x);
                vg.push(g);
                vi.push(tree(&mut b, &ai, &col_i, false));
            }
            ports.push((vg, vi, x));
        }
        let sg = ripple(&mut b, &ports[0].0, &ports[1].0);
        if broken {
            let mut rare = Lit::TRUE;
            for k in 0..w.min(6) {
                rare = b.and(rare, ports[0].1[k]);
                rare = b.and(rare, ports[1].1[k]);
            }
            let top = ports[0].1[w - 1];
            ports[0].1[w - 1] = xor1(&mut b, top, rare);
        }
        let si = prefix(&mut b, &ports[0].1, &ports[1].1);
        let x = or(&mut b, ports[0].2, ports[1].2);
        for (k, (&g, &i)) in sg.iter().zip(&si).enumerate() {
            rails.insert(g, x);
            let d = xor1(&mut b, g, i);
            let bad = b.and(!x, d);
            b.bad(format!("s{k}"), bad);
        }
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        (aig, first, rails, c)
    }

    #[test]
    fn a_register_file_read_into_two_adders_proves_at_the_default_limit() {
        let (aig, first, rails, c) = read_add_miter(32, 32);
        proves_all(&aig, first, &rails, c, DEFAULT);
    }

    #[test]
    fn a_wrong_sum_bit_behind_the_register_file_is_not_proved() {
        let (aig, first, rails, c) = read_add_miter_with(32, 32, true);
        let r = induct_with(&aig, &rails, first, c, &budget(), DEFAULT);
        assert_eq!(r.stopped, None);
        assert!(!r.proves.contains(&31), "{:?}", r.proves);
        assert!(r.proves.len() >= 31, "{:?}", r.log);
    }

    #[test]
    fn an_inverse_register_pair_keeps_the_plain_fixed_point() {
        // Gold `g` (x rail `gx`), impl `n` holds the inverse of the data; `p' = g`,
        // `q' = !n`, and the bad `!px & (p != q)`. The reduced model substitutes the
        // inverse pair; it must reach the fixed point of the plain encoding.
        let mut b = Aig::builder();
        let d = b.input("d");
        let xd = b.input("xd");
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        // `n` starts at 1, the inverse of `g`.
        let ids: Vec<_> = ["g", "gx", "n", "p", "px", "q"]
            .iter()
            .map(|n| b.latch(*n, if *n == "n" { Init::One } else { Init::Zero }))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        let dg = b.and(d, !xd);
        b.set_next(ids[0], dg);
        b.set_next(ids[1], xd);
        b.set_next(ids[2], !d);
        b.set_next(ids[3], l[0]);
        b.set_next(ids[4], l[1]);
        b.set_next(ids[5], !l[2]);
        let diff = xor1(&mut b, l[3], l[5]);
        let bad = b.and(!l[4], diff);
        b.bad("pq", bad);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(l[0], l[1]);
        rails.insert(l[3], l[4]);
        let c = vec![
            Candidate::Inverse(l[0], l[2]),
            Candidate::Inverse(l[2], l[0]),
            Candidate::Equal(l[3], l[5]),
        ];
        let plain = induct_plain(&aig, &rails, first, &c, UNLIMITED);
        let red = induct_with(&aig, &rails, first, c.clone(), &budget(), UNLIMITED);
        assert_eq!((&plain.lemmas, &plain.proves), (&red.lemmas, &red.proves));
        assert_eq!(red.proves, vec![0]);
    }

    #[test]
    fn the_datapath_miters_keep_the_plain_fixed_point() {
        for (aig, first, rails, c) in [
            adder_miter(4),
            mux_miter(4, 2),
            read_add_miter(4, 3),
            read_add_miter_with(4, 3, true),
        ] {
            let plain = induct_plain(&aig, &rails, first, &c, UNLIMITED);
            let red = induct_with(&aig, &rails, first, c.clone(), &budget(), UNLIMITED);
            assert_eq!((&plain.lemmas, &plain.proves), (&red.lemmas, &red.proves));
            if red.proves.len() < aig.bads().len() {
                assert_eq!(red.proves, vec![0, 1], "only the broken bit is open");
                continue;
            }
            assert!(is_inductive(&wit(&aig, &red, &rails, first)));
        }
    }

    /// A latch-free miter: the array multiplier of [`multiply`] in gold against the same
    /// array with other gates in each full adder (sum by [`xor2`], carry as the majority
    /// `x & y | c & (x | y)`) on `n`-bit inputs, the bads `gold != impl` per product bit.
    /// Every sum and carry of a full adder has a partner of the same function; the circuits
    /// share no gate. With
    /// `broken`, the netlist's top product bit is wrong when every input bit is 1.
    fn comb_mul_miter(n: usize, broken: bool) -> Aig {
        let mut b = Aig::builder();
        let x: Vec<Lit> = (0..n).map(|k| b.input(format!("x{k}"))).collect();
        let y: Vec<Lit> = (0..n).map(|k| b.input(format!("y{k}"))).collect();
        let g = multiply(&mut b, &x, &y);
        let mut acc = vec![Lit::FALSE; 2 * n];
        for (i, &yi) in y.iter().enumerate() {
            let mut carry = Lit::FALSE;
            for (j, &xj) in x.iter().enumerate() {
                let pp = b.and(yi, xj);
                let a = acc[i + j];
                let t = xor2(&mut b, a, pp);
                acc[i + j] = xor2(&mut b, t, carry);
                let both = b.and(a, pp);
                let either = or(&mut b, a, pp);
                let rest = b.and(carry, either);
                carry = or(&mut b, both, rest);
            }
            acc[i + n] = carry;
        }
        if broken {
            let all = x.iter().chain(&y).fold(Lit::TRUE, |r, &l| b.and(r, l));
            let top = acc[2 * n - 1];
            acc[2 * n - 1] = xor1(&mut b, top, all);
        }
        for (k, (&gk, &ik)) in g.iter().zip(&acc).enumerate() {
            let d = xor1(&mut b, gk, ik);
            b.bad(format!("p{k}"), d);
        }
        b.finish().unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn a_latch_free_miter_is_swept() {
        // The plain query of a product bit runs out of the default conflicts, so the base
        // case of the plain encoding drops it; the sweep proves every bit through the
        // counters.
        let aig = comb_mul_miter(10, false);
        let none = RailMap::new();
        let plain = induct_plain(&aig, &none, Lit::FALSE, &[], DEFAULT);
        assert_eq!(plain.stopped, None);
        assert!(
            plain.proves.len() < aig.bads().len(),
            "the plain encoding proves {:?}",
            plain.proves
        );
        let r = induct_with(&aig, &none, Lit::FALSE, Vec::new(), &budget(), DEFAULT);
        assert_eq!(r.stopped, None);
        assert_eq!(r.proves, (0..20).collect::<Vec<u32>>(), "{:?}", r.log);
        assert!(
            r.log.iter().map(|l| l.merges).sum::<u64>() > 0,
            "{:?}",
            r.log
        );
        never_bad(&wit(&aig, &r, &none, Lit::FALSE), &[]);
    }

    #[test]
    fn a_latch_free_miter_keeps_its_wrong_bit_open() {
        let aig = comb_mul_miter(6, true);
        let none = RailMap::new();
        let r = induct_with(&aig, &none, Lit::FALSE, Vec::new(), &budget(), UNLIMITED);
        assert_eq!(r.stopped, None);
        assert_eq!(r.proves, (0..11).collect::<Vec<u32>>(), "{:?}", r.log);
        // The swept model, in one round: the wrong bit's drop is the only one and changes no
        // other answer.
        assert_eq!(r.log.len(), 1, "{:?}", r.log);
        assert_eq!(r.log[0].dropped, 1, "{:?}", r.log);
        assert!(r.log[0].merges > 0, "{:?}", r.log);
        let plain = induct_plain(&aig, &none, Lit::FALSE, &[], UNLIMITED);
        assert_eq!(plain.proves, r.proves);
    }

    /// An x claim that holds in every reachable state and fails the step case in an unreachable
    /// one. `first` is the reset marker; the gold bit `g` has the x latch `xg`, which loads the
    /// conjunction of the latches the claim needs (`u & w`, or `u & v & w` with `triple`), and
    /// the bad is `xg`. The latches never are 1 together (`u' = i1 & !i2`, `w' = i2 & !i1`;
    /// with `triple`: `u' = i1`, `v' = i2`, `w' = i3 & !(i1 & i2)`, so each pair is reachable).
    struct Covered {
        aig: Aig,
        first: Lit,
        rails: RailMap,
        claim: Candidate,
        u: Lit,
        v: Lit,
        w: Lit,
    }

    fn covered(triple: bool) -> Covered {
        covered_bads(triple, true)
    }

    fn covered_bads(triple: bool, with_bad: bool) -> Covered {
        let mut b = Aig::builder();
        let (i1, i2, i3) = (b.input("i1"), b.input("i2"), b.input("i3"));
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let ids: Vec<_> = ["u", "v", "w", "xg", "g"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        let (nu, nv, nw) = if triple {
            let both = b.and(i1, i2);
            (i1, i2, b.and(i3, !both))
        } else {
            (b.and(i1, !i2), Lit::FALSE, b.and(i2, !i1))
        };
        b.set_next(ids[0], nu);
        b.set_next(ids[1], nv);
        b.set_next(ids[2], nw);
        let uw = b.and(l[0], l[2]);
        let all = if triple { b.and(uw, l[1]) } else { uw };
        b.set_next(ids[3], all);
        b.set_next(ids[4], i3);
        if with_bad {
            b.bad("xg", l[3]);
        }
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(l[4], l[3]);
        Covered {
            aig,
            first,
            rails,
            claim: Candidate::Const(l[3], false),
            u: l[0],
            v: l[1],
            w: l[2],
        }
    }

    fn params() -> CoverParams {
        CoverParams::new(cover::Simulation {
            rounds: 8,
            steps: 16,
            seed: 1,
        })
    }

    fn run_covered(d: &Covered, p: &CoverParams) -> Staged {
        induct_covered(
            &d.aig,
            &d.rails,
            d.first,
            vec![d.claim],
            Vec::new(),
            &budget(),
            EACH,
            p,
            None,
        )
    }

    /// The claim `xb == 0` fails the step case in a state with `v` = 1 (`xb' = i2 & v`, `v` is
    /// stuck at 0): its CTI is the one-literal cube `{v}`, which gives no clause of two or three
    /// literals. The claim `xc == 0` (`xc' = xb & u & w`) holds while `xb` does, so it fails in
    /// the round after the one that drops `xb`; `u` and `w` are never 1 together, so its CTI
    /// gives clauses.
    struct Chain {
        aig: Aig,
        first: Lit,
        rails: RailMap,
        xb: Candidate,
        xc: Candidate,
    }

    fn chain() -> Chain {
        let mut b = Aig::builder();
        let (i1, i2, i3) = (b.input("i1"), b.input("i2"), b.input("i3"));
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let ids: Vec<_> = ["u", "w", "v", "xb", "gb", "xc", "gc"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        let nu = b.and(i1, !i2);
        let nw = b.and(i2, !i1);
        b.set_next(ids[0], nu);
        b.set_next(ids[1], nw);
        b.set_next(ids[2], Lit::FALSE);
        let nb = b.and(i2, l[2]);
        b.set_next(ids[3], nb);
        b.set_next(ids[4], i2);
        let both = b.and(l[3], l[0]);
        let nc = b.and(both, l[1]);
        b.set_next(ids[5], nc);
        b.set_next(ids[6], i3);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(l[4], l[3]);
        rails.insert(l[6], l[5]);
        Chain {
            aig,
            first,
            rails,
            xb: Candidate::Const(l[3], false),
            xc: Candidate::Const(l[5], false),
        }
    }

    fn run_chain(d: &Chain, cands: Vec<Candidate>, max_batches: usize, max_ctis: usize) -> Staged {
        let p = CoverParams {
            max_ctis,
            max_batches,
            ..params()
        };
        untimed(induct_covered(
            &d.aig,
            &d.rails,
            d.first,
            cands,
            Vec::new(),
            &budget(),
            EACH,
            &p,
            None,
        ))
    }

    fn report(batches: u32, ctis: u32, pairs: u64, triples: u64) -> CoverReport {
        CoverReport {
            batches,
            ctis,
            too_long: 0,
            pairs,
            triples,
        }
    }

    /// A probe whose CTIs add no clause goes on as the final loop (through `covered_loop` and
    /// its real settle step). It uses two batch slots (the probe and the final loop it
    /// replaces), so a probe at index `max_batches - 2` is followed by no loop, the recorder of
    /// the final loop starts fresh, the cubes of the probe are not simulated again, and the work
    /// is the one of the single run.
    #[test]
    fn a_probe_with_nothing_new_goes_on_as_the_final_loop() {
        let d = chain();
        // The plain loop on the claim: two rounds, the claim dropped once, work 10.
        let plain = induct_staged(
            &d.aig,
            &d.rails,
            d.first,
            vec![d.xb],
            Vec::new(),
            &budget(),
            EACH,
        )
        .last;
        assert_eq!((plain.rounds, plain.work), (2, 10));
        // The probe at index 0 of `max_batches` 2 goes on: two slots, one run, no later loop.
        let a = run_chain(&d, vec![d.xb], 2, 16);
        assert_eq!(a.cover, report(2, 1, 0, 0));
        assert_eq!(a.batches.len(), 0);
        assert!(a.paired.is_none());
        assert_eq!((a.stop, a.last.stopped), (None, None));
        // The same rounds; the states of round 1 are replayed at round 2, one unit.
        assert_eq!((a.last.rounds, a.last.work), (plain.rounds, plain.work + 1));
        assert_eq!(a.last.drops, plain.drops);
        assert_eq!((a.last.lemmas, a.last.proves), (Vec::new(), Vec::new()));
        // With room for a third slot the final loop records nothing new: same run, same report.
        let b = run_chain(&d, vec![d.xb], 3, 16);
        assert_eq!(b.cover, report(2, 1, 0, 0));
        assert_eq!(b.batches.len(), 0);
        assert_eq!((b.last.rounds, b.last.work), (plain.rounds, plain.work + 1));
        // The continuation records the CTI of the claim that fails after the first drop; the
        // slots are used up, so no clause is made of it.
        let c = run_chain(&d, vec![d.xb, d.xc], 2, 16);
        assert_eq!(c.cover, report(2, 2, 0, 0));
        assert_eq!(c.batches.len(), 0);
        // Three rounds: 12 units of calls and one of replay at each of rounds 2 and 3.
        assert_eq!((c.last.rounds, c.last.work), (3, 14));
        // With room: the clauses are made over the cube recorded after the probe's (3 pairs, none
        // from the probe's cube), a later loop keeps the claim, and the probe's loop and the
        // later one are two entries (the go-on is one).
        let d4 = run_chain(&d, vec![d.xb, d.xc], 4, 16);
        assert_eq!(d4.cover, report(3, 2, 3, 0));
        assert_eq!(d4.batches.len(), 1);
        assert!(d4.batches[0].lemmas.contains(&d.xc));
        assert_eq!((d4.last.rounds, d4.last.work), (3, 14));
        // The recorder of the final loop has its own room: with room for one CTI per loop the
        // continuation still records the CTI of the second claim.
        let e = run_chain(&d, vec![d.xb, d.xc], 4, 1);
        assert_eq!(e.cover, d4.cover);
        assert_eq!(e.batches, d4.batches);
    }

    #[test]
    fn a_pair_clause_keeps_the_x_claim_that_the_step_case_refutes() {
        let d = covered(false);
        let plain = induct_staged(
            &d.aig,
            &d.rails,
            d.first,
            vec![d.claim],
            Vec::new(),
            &budget(),
            EACH,
        );
        assert_eq!(
            plain.last.proves,
            Vec::<u32>::new(),
            "the batch alone drops it"
        );
        assert_eq!(plain.last.lemmas, Vec::new());
        let r = run_covered(&d, &params());
        let clause = Candidate::or2(!d.u, !d.w);
        assert_eq!(r.cover.batches, 2);
        assert_eq!((r.cover.ctis, r.cover.pairs, r.cover.triples), (1, 1, 0));
        assert_eq!(r.last.proves, vec![0]);
        assert!(r.last.lemmas.contains(&d.claim), "{:?}", r.last.lemmas);
        assert!(r.last.lemmas.contains(&clause), "{:?}", r.last.lemmas);
        assert_eq!(r.batches.len(), 1);
        // The result is inductive and the bad never occurs.
        let w = wit(&d.aig, &r.last, &d.rails, d.first);
        never_bad(&w, &[]);
        assert!(is_inductive(&w));
    }

    /// The rows of a loop that replays add up: the replayed drops of the rows are those of the
    /// loop, and the items that a round keeps are those the next one
    /// starts with (`kept = live - dropped - replayed`).
    #[test]
    fn the_rows_of_a_loop_that_replays_add_up() {
        let mut replayed = 0u64;
        for seed in 0..400 {
            let (aig, first, rails, c) = random_design(seed);
            let rec = RefCell::new(Recorder::new(&rails, first, &params()));
            let half = &c[..c.len() / 2];
            let _ = induct_rec(&aig, &rails, first, half, &budget(), UNLIMITED, Some(&rec));
            let rows = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let sink = std::sync::Arc::clone(&rows);
            let progress = Progress::new(move |row| {
                if let Row::Round(r) = row {
                    sink.lock().unwrap().push(*r);
                }
            });
            let with = induct_run(
                &aig,
                &rails,
                first,
                &c,
                &budget(),
                UNLIMITED,
                Some(&rec),
                None,
                Some(&progress),
            );
            assert_eq!(
                with.drops.replayed,
                with.log.iter().map(|x| x.replayed).sum::<u64>(),
                "seed {seed}"
            );
            // The row of a round adds up, and the next round starts with what it keeps.
            let rows = rows.lock().unwrap();
            assert_eq!(rows.len(), with.log.len(), "seed {seed}");
            for r in rows.iter() {
                assert_eq!(
                    r.kept + r.drops + r.replayed,
                    r.candidates,
                    "seed {seed}: {r:?}"
                );
            }
            for w in rows.windows(2) {
                assert_eq!(w[1].candidates, w[0].kept, "seed {seed}: {:?}", w[0]);
            }
            replayed += with.drops.replayed;
        }
        assert!(replayed > 0, "no stored state dropped anything");
    }

    #[test]
    fn a_probe_of_a_model_without_bads_does_not_count_as_all_proved() {
        let d = covered_bads(false, false);
        assert_eq!(d.aig.bads().len(), 0);
        let r = run_covered(&d, &params());
        // The probe recorded a CTI: the second loop runs with the clause and keeps the claim.
        assert_eq!(r.cover.batches, 2);
        assert!(r.last.lemmas.contains(&d.claim), "{:?}", r.last.lemmas);
        assert!(r.last.lemmas.contains(&Candidate::or2(!d.u, !d.w)));
    }

    #[test]
    fn a_triple_clause_keeps_the_claim_when_every_pair_is_reachable() {
        let d = covered(true);
        let r = run_covered(&d, &params());
        let clause = Candidate::or3(!d.u, !d.v, !d.w);
        assert_eq!((r.cover.ctis, r.cover.pairs, r.cover.triples), (1, 0, 1));
        assert_eq!(r.last.proves, vec![0]);
        assert!(r.last.lemmas.contains(&clause), "{:?}", r.last.lemmas);
        assert!(r.last.lemmas.contains(&d.claim));
        let w = wit(&d.aig, &r.last, &d.rails, d.first);
        never_bad(&w, &[]);
        assert!(is_inductive(&w));
    }

    #[test]
    fn a_clause_that_the_induction_does_not_prove_is_not_a_lemma() {
        // `u' = i1 & !i2`, `w' = i2 & !i1` as in the pair design, but the clause is `!u | !i`
        // style false: `u` and `v` (which loads `i2`) are 1 together in reachable states.
        let d = covered(true);
        let false_clause = Candidate::or2(!d.u, !d.v);
        let r = induct_rec(
            &d.aig,
            &d.rails,
            d.first,
            &[d.claim, false_clause],
            &budget(),
            EACH,
            None,
        );
        assert!(!r.lemmas.contains(&false_clause), "{:?}", r.lemmas);
        assert!(!r.lemmas.contains(&d.claim));
        assert_eq!(r.proves, Vec::<u32>::new());
        // The same clause among the covering candidates of a run is dropped too.
        let r = run_covered(&d, &params());
        assert!(!r.last.lemmas.contains(&false_clause));
    }

    #[test]
    fn the_bounds_of_the_covering_clauses_hold() {
        let d = covered(false);
        // No CTI may be recorded: one batch, the claim is dropped.
        let none = CoverParams {
            max_ctis: 0,
            ..params()
        };
        let r = run_covered(&d, &none);
        assert_eq!((r.cover.batches, r.cover.ctis), (1, 0));
        assert_eq!(r.last.proves, Vec::<u32>::new());
        // A cube over the bound gives no clause and is counted.
        let short = CoverParams {
            max_cube: 1,
            ..params()
        };
        let r = run_covered(&d, &short);
        assert_eq!((r.cover.batches, r.cover.ctis, r.cover.too_long), (1, 0, 1));
        assert_eq!(r.last.proves, Vec::<u32>::new());
        // One batch only.
        let one = CoverParams {
            max_batches: 1,
            ..params()
        };
        let r = run_covered(&d, &one);
        assert_eq!(r.cover.batches, 1);
        assert_eq!(r.last.proves, Vec::<u32>::new());
    }

    #[test]
    fn the_covering_clauses_are_deterministic() {
        for triple in [false, true] {
            let d = covered(triple);
            assert_eq!(
                untimed(run_covered(&d, &params())),
                untimed(run_covered(&d, &params()))
            );
        }
    }

    /// `staged` with the wall-time measurements of its round logs zeroed: `ms` and `sweep_ms`
    /// are measurements, not part of the result, and differ between runs on a loaded box.
    fn untimed(mut staged: Staged) -> Staged {
        let zero = |i: &mut Induction| {
            for l in &mut i.log {
                l.ms = 0;
                l.sweep_ms = 0;
            }
        };
        staged.paired.iter_mut().for_each(zero);
        zero(&mut staged.last);
        staged.batches.iter_mut().for_each(zero);
        staged
    }

    #[test]
    fn untimed_drops_only_the_wall_times() {
        let d = covered(false);
        let a = run_covered(&d, &params());
        let mut b = a.clone();
        b.last.log[0].ms += 7;
        b.last.log[0].sweep_ms += 3;
        b.batches[0].log[0].ms += 5;
        assert_ne!(a, b);
        assert_eq!(untimed(a.clone()), untimed(b.clone()));
        b.last.log[0].calls += 1;
        assert_ne!(untimed(a), untimed(b));
    }

    #[test]
    fn a_run_without_work_left_for_the_next_loop_stops_on_work() {
        let d = covered(false);
        let probe = run_covered(&d, &params()).batches[0].work;
        let run = |work: u64| {
            induct_covered(
                &d.aig,
                &d.rails,
                d.first,
                vec![d.claim],
                Vec::new(),
                &SearchBudget { work, ..budget() },
                EACH,
                &params(),
                None,
            )
        };
        // The probe uses all the work: no second loop, and no lemma comes of the probe.
        let r = run(probe);
        assert_eq!(r.cover.batches, 1);
        assert_eq!(
            (r.stop, r.last.stopped),
            (Some(SearchStop::Work), Some(SearchStop::Work))
        );
        assert_eq!((r.last.lemmas, r.last.proves), (Vec::new(), Vec::new()));
        // A little left: the second loop starts, stops on the budget and gives nothing.
        let r = run(probe + 1);
        assert_eq!(r.cover.batches, 2);
        assert_eq!(r.stop, Some(SearchStop::Work));
        assert_eq!((r.last.lemmas, r.last.proves), (Vec::new(), Vec::new()));
        // Enough: the claim is kept.
        let r = run(u64::MAX);
        assert_eq!((r.cover.batches, r.stop, r.last.proves), (2, None, vec![0]));
    }

    /// Two x claims `xa' = i1 & u & v` and `xb' = i2 & v` (rails on `ga`, `gb`); both fail the
    /// step case where `v` is 1 (`xa` also needs `u`). Returns the AIG, `first`, the rails, the
    /// claims and `u`, `v`.
    fn two_claims() -> (Aig, Lit, RailMap, Vec<Candidate>, Lit, Lit) {
        let mut b = Aig::builder();
        let (i1, i2) = (b.input("i1"), b.input("i2"));
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let ids: Vec<_> = ["u", "v", "xa", "ga", "xb", "gb"]
            .iter()
            .map(|n| b.latch(*n, Init::Zero))
            .collect();
        let l: Vec<Lit> = ids.iter().map(|&id| b.latch_lit(id)).collect();
        b.set_next(ids[0], Lit::FALSE);
        b.set_next(ids[1], Lit::FALSE);
        let uv = b.and(i1, l[0]);
        let na = b.and(uv, l[1]);
        let nb = b.and(i2, l[1]);
        b.set_next(ids[2], na);
        b.set_next(ids[3], i1);
        b.set_next(ids[4], nb);
        b.set_next(ids[5], i2);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(l[3], l[2]);
        rails.insert(l[5], l[4]);
        let claims = vec![Candidate::Const(l[2], false), Candidate::Const(l[4], false)];
        (aig, first, rails, claims, l[0], l[1])
    }

    fn record(max_ctis: usize) -> (Induction, Vec<Cube>) {
        let (aig, first, rails, claims, _, _) = two_claims();
        let p = CoverParams {
            max_ctis,
            ..params()
        };
        let rec = RefCell::new(Recorder::new(&rails, first, &p));
        let r = induct_rec(&aig, &rails, first, &claims, &budget(), EACH, Some(&rec));
        let cubes = rec.borrow().cubes.clone();
        (r, cubes)
    }

    #[test]
    fn a_claim_dropped_by_the_lanes_gets_a_cube_of_its_lane() {
        let (_, _, _, _, u, v) = two_claims();
        let (r, cubes) = record(16);
        // One solver model (the claim `xa`); `xb` is dropped by a lane around it and never gets
        // a call of its own, yet both have a cube.
        assert_eq!(r.log[0].sat, 1, "{:?}", r.log);
        assert!(r.drops.by_lanes >= 1, "{:?}", r.drops);
        assert_eq!(
            cubes,
            vec![Cube { lits: vec![u, v] }, Cube { lits: vec![v] }]
        );
    }

    #[test]
    fn the_first_ctis_in_item_order_are_the_ones_kept() {
        let (_, _, _, _, u, v) = two_claims();
        let (_, cubes) = record(1);
        assert_eq!(cubes, vec![Cube { lits: vec![u, v] }]);
        let (_, none) = record(0);
        assert_eq!(none, Vec::new());
    }

    // Drop provenance (`induct/prov.rs`).

    /// Latches `c` (next an input), `g` (next `c`), `k` (stuck at 0), `m` (next `g`) and `n`
    /// (next `k`), all 0 at reset, behind a reset marker `first`. The candidates: `c == 0` (false,
    /// the root), `g == k` (holds only while `c == 0`) and `m == n` (holds while `g == k`).
    fn lemma_chain() -> (Aig, Lit, Vec<Candidate>) {
        let mut b = Aig::builder();
        let i = b.input("i");
        let f = b.latch("first", Init::One);
        b.set_next(f, Lit::FALSE);
        let first = b.latch_lit(f);
        let [c, g, k, m, n] = ["c", "g", "k", "m", "n"].map(|x| b.latch(x, Init::Zero));
        let [lc, lg, lk, lm, ln] = [c, g, k, m, n].map(|x| b.latch_lit(x));
        b.set_next(c, i);
        b.set_next(g, lc);
        b.set_next(k, Lit::FALSE);
        b.set_next(m, lg);
        b.set_next(n, lk);
        b.bad("never", Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let cands = vec![
            Candidate::Const(lc, false),
            Candidate::Equal(lg, lk),
            Candidate::Equal(lm, ln),
        ];
        (aig, first, cands)
    }

    fn drop_of(r: &Induction, c: Candidate) -> &Dropped {
        r.dropped
            .iter()
            .find(|d| d.item == DropItem::Cand(c))
            .unwrap_or_else(|| panic!("{c:?} not dropped: {:?}", r.dropped))
    }

    #[test]
    fn a_dropped_item_names_the_earlier_drop_that_made_it_possible() {
        let (aig, first, cands) = lemma_chain();
        for check in [
            StepCheck::Any,
            each(5),
            StepCheck::Each {
                conflicts: 5,
                lanes: false,
            },
        ] {
            let r = induct_with(
                &aig,
                &RailMap::new(),
                first,
                cands.clone(),
                &budget(),
                check,
            );
            let (c, pair, cascade) = (
                drop_of(&r, cands[0]),
                drop_of(&r, cands[1]),
                drop_of(&r, cands[2]),
            );
            // `c == 0` is not inductive by itself: a root, found by a model or a lane.
            assert!(
                matches!(c.witness, Witness::Model | Witness::Lane | Witness::Reset),
                "{check:?} {c:?}"
            );
            assert_eq!(
                (c.parents, c.parent, c.root, c.roots),
                (0, None, Some(c.id), 1)
            );
            // `g == k` holds given `c == 0`: it falls in a state that violates `c == 0`.
            assert!(pair.parents >= 1, "{check:?} {pair:?}");
            assert_eq!(
                (pair.parent, pair.root, pair.roots),
                (Some(c.id), Some(c.id), 1)
            );
            // `m == n` falls with `g == k`; both the pair and (maybe) `c` are violated.
            assert!(cascade.parents >= 1, "{check:?} {cascade:?}");
            assert_eq!(cascade.parent, Some(pair.id), "{check:?} {cascade:?}");
            assert_eq!((cascade.root, cascade.roots), (Some(c.id), 1));
            assert!(
                c.round <= pair.round && pair.round <= cascade.round,
                "{check:?}"
            );
            let roots: Vec<(u32, u32)> = r
                .roots
                .iter()
                .map(|x| (x.dropped.id, x.descendants))
                .collect();
            assert_eq!(roots, vec![(c.id, 2)], "{check:?}");
        }
    }

    #[test]
    fn a_base_case_drop_and_an_exhausted_call_are_roots_without_a_state() {
        let (aig, cands) = lanes_design();
        let mut cands = cands;
        let la = Lit::new(aig.latches()[0].var, false);
        cands.push(Candidate::Const(la, true));
        let r = induct_with(
            &aig,
            &RailMap::new(),
            Lit::FALSE,
            cands.clone(),
            &budget(),
            StepCheck::Any,
        );
        let base = drop_of(&r, cands[3]);
        assert_eq!(
            (base.witness, base.parents, base.root, base.store),
            (Witness::Base, 0, Some(base.id), None)
        );
        let (aig, first, c) = commuted(4, Init::Zero);
        let r = induct_with(&aig, &RailMap::new(), first, c.clone(), &budget(), each(1));
        let ex = r
            .dropped
            .iter()
            .find(|d| d.cause == DropCause::Exhausted)
            .unwrap_or_else(|| panic!("{:?}", r.dropped));
        assert_eq!(
            (ex.witness, ex.parents, ex.root, ex.store),
            (Witness::Exhausted, 0, Some(ex.id), None)
        );
    }

    /// Items `c == 0` and `g == k` of [`chain`] without the reset marker, over the latches
    /// `c`, `g`, `k`: the item ids are 0 and 1 (no marker, no bad).
    fn small_chain() -> (Aig, Vec<Item>) {
        let mut b = Aig::builder();
        let i = b.input("i");
        let [c, g, k] = ["c", "g", "k"].map(|x| b.latch(x, Init::Free));
        let [lc, lg, lk] = [c, g, k].map(|x| b.latch_lit(x));
        b.set_next(c, i);
        b.set_next(g, lc);
        b.set_next(k, Lit::FALSE);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let cands = vec![Candidate::Const(lc, false), Candidate::Equal(lg, lk)];
        let its = items(&aig, &RailMap::new(), Lit::FALSE, &cands);
        (aig, its)
    }

    #[test]
    fn a_replayed_state_that_is_valid_only_after_a_drop_names_that_drop() {
        let (aig, its) = small_chain();
        let mut alive = vec![true; its.len()];
        // State 0 (c = 0, input 1) drops `c == 0` in pass 1; state 1 (c = 1) violates
        // `c == 0`, so it is valid only after that drop, and its successor (g = 1, k = 0)
        // drops `g == k` in pass 2.
        // 64 filler states (c = g = 1, k = 0) violate `g == k` and are never valid, so the two
        // states are in the second batch of the store.
        let filler: (&[bool], &[bool], &[bool]) = (&[true, true, false], &[false], &[false]);
        let mut states = vec![filler; 64];
        states.push((&[false, false, false], &[true], &[false]));
        states.push((&[true, false, false], &[false], &[false]));
        let store = store_of(&states);
        let mut prov = Prov::new(its.len());
        let (n, stop) = replay(
            &Run::new(budget()),
            &LaneSim::default(),
            &aig,
            &its,
            &mut alive,
            &store,
            &mut prov,
        );
        assert_eq!((n, stop), (2, Ok(())));
        let (a, b) = (prov.read(0).unwrap(), prov.read(1).unwrap());
        assert_eq!(
            (a.witness, a.parents, a.root, a.store),
            (Witness::Replay, 0, Some(0), Some(64))
        );
        assert_eq!(
            (b.witness, b.parents, b.parent, b.root, b.store),
            (Witness::Replay, 1, Some(0), Some(0), Some(65))
        );
    }

    /// A fold over hand-made words: the dead item `d` fails in lane 0 only.
    #[test]
    fn the_witness_lane_avoids_a_dead_item_when_one_does() {
        let item = |v| Item {
            excuse: Vec::new(),
            rel: Rel::Holds(Lit::new(v, false)),
            kind: Kind::Prop(0),
        };
        let items = [item(1), item(2)];
        // Item 0 is live, item 1 is dead and fails in lane 0.
        let w0 = |l: Lit| if l.var() == 2 { !1u64 } else { !0u64 };
        let fold = Fold::new(&items, &[true, false], None, !0, &w0);
        assert_eq!(fold.valid, !0);
        let mut prov = Prov::new(2);
        prov.set(1, Witness::Base, Parents::none(), None);
        // Lanes 0 and 1 fail the live item: lane 1 has no parent, so it is the witness.
        assert_eq!(fold.choose(0b11), 1);
        assert_eq!(fold.parents(&prov, 1).count, 0);
        assert_eq!(fold.parents(&prov, 0).count, 1);
        // With only lane 0 failing, it is the witness and has the parent.
        assert_eq!(fold.choose(0b01), 0);
    }

    #[test]
    fn a_model_item_counts_as_dead_for_the_lanes_of_its_call() {
        // The model (c = 0, g = k = 0) drops `c == 0` (item 0); a lane with c = 1 drops
        // `g == k` and must name `c == 0` as parent.
        let (aig, its) = small_chain();
        let mut named = 0;
        for round in 1..200u64 {
            let mut alive = vec![false, true];
            let mut prov = Prov::new(its.len());
            let n = lanes_drop(
                &LaneSim::default(),
                &aig,
                &its,
                &mut alive,
                &[false, false, false],
                &[false],
                round,
                None,
                &mut prov,
                &Event {
                    model: &[0],
                    h_r: &[true, true],
                    store: None,
                    lanes: true,
                },
            );
            let m = prov.read(0).unwrap();
            assert_eq!((m.witness, m.parents, m.root), (Witness::Model, 0, Some(0)));
            if n == 1 {
                let l = prov.read(1).unwrap();
                assert_eq!(
                    (l.witness, l.parent, l.root),
                    (Witness::Lane, Some(0), Some(0))
                );
                named += 1;
            }
        }
        assert!(named > 0, "no round had a lane with c = 1");
    }

    #[test]
    fn a_model_that_breaks_a_hypothesis_of_its_round_is_invalid_and_no_root() {
        let (aig, its) = small_chain();
        // The model state has c = 1, which breaks `c == 0` of `h_r`.
        let mut alive = vec![true, false];
        let mut prov = Prov::new(its.len());
        lanes_drop(
            &LaneSim::default(),
            &aig,
            &its,
            &mut alive,
            &[true, false, false],
            &[false],
            1,
            None,
            &mut prov,
            &Event {
                model: &[1],
                h_r: &[true, true],
                store: None,
                lanes: false,
            },
        );
        let m = prov.read(1).unwrap();
        assert_eq!(
            (m.witness, m.parents, m.root, m.roots),
            (Witness::ModelInvalid, 0, None, 0)
        );
        assert_eq!(prov.descendants(), Vec::<(u32, u32)>::new());
    }

    /// Scalar value words of a frame of `aig` (all lanes the same: bit 0 only is read).
    fn frame_words(aig: &Aig, inputs: &[bool], state: &[bool]) -> Vec<u64> {
        let w = |b: &bool| if *b { !0u64 } else { 0 };
        let ins: Vec<u64> = inputs.iter().map(w).collect();
        let st: Vec<u64> = state.iter().map(w).collect();
        eval_words_ref(aig, &ins, &st)
    }

    /// The property of the definition on random AIGs with fixed seeds: the witness of a root
    /// satisfies every item of the set at frame 0, and a drop with parents has exactly the dead
    /// items that its witness violates as parents, the latest dropped one as `parent`.
    #[test]
    fn the_witness_of_a_root_satisfies_the_set_and_every_parent_fails_in_it() {
        let (mut roots_seen, mut parents_seen) = (0, 0);
        for case in 0..40u64 {
            let aig = crate::simulate::tests::random_aig(case, 4 + (case % 4) as usize);
            let latch_lits: Vec<Lit> = aig
                .latches()
                .iter()
                .map(|l| Lit::new(l.var, false))
                .collect();
            let mut cands = Vec::new();
            for (k, &l) in latch_lits.iter().enumerate() {
                cands.push(Candidate::Const(l, k % 2 == 0));
                if let Some(&o) = latch_lits.get(k + 1) {
                    cands.push(Candidate::Equal(l, o));
                }
            }
            let mut set = items(&aig, &RailMap::new(), Lit::FALSE, &cands);
            let mut rng = sc_kernel::Rng::new(case, "prov-test", sc_kernel::TaskKey(case));
            let state: Vec<bool> = (0..aig.latches().len())
                .map(|_| rng.below(2) == 1)
                .collect();
            let inputs: Vec<bool> = (0..aig.num_inputs()).map(|_| rng.below(2) == 1).collect();
            let v0 = frame_words(&aig, &inputs, &state);
            let w00 = |l: Lit| v0[l.var() as usize] ^ if l.is_negated() { !0 } else { 0 };
            // Even cases keep only the items that hold in the state, so a lane can violate no
            // dead item and the drops are roots; odd cases keep all, so the items the state
            // violates are dead parents.
            if case % 2 == 0 {
                set.retain(|it| holds(it, &w00) & 1 == 1);
            }
            let its = set;
            let n = its.len();
            // The dead set: a seeded part of the items, set in index order (so the sequence
            // number of a dead item is its index among them).
            let mut alive: Vec<bool> = (0..n)
                .map(|j| holds(&its[j], &w00) & 1 == 1 && rng.below(4) != 0)
                .collect();
            let mut prov = Prov::new(n);
            let mut order: Vec<usize> = (0..n).filter(|&j| !alive[j]).collect();
            for &j in &order {
                prov.set(j, Witness::Base, Parents::none(), None);
            }
            let rec = RefCell::new(Recorder::new(&RailMap::new(), Lit::FALSE, &params()));
            for round in 1..6u64 {
                let before = alive.clone();
                lanes_drop(
                    &LaneSim::default(),
                    &aig,
                    &its,
                    &mut alive,
                    &state,
                    &inputs,
                    round,
                    Some(&rec),
                    &mut prov,
                    &Event {
                        model: &[],
                        h_r: &[],
                        store: None,
                        lanes: true,
                    },
                );
                let store = &rec.borrow().store;
                let fresh: Vec<usize> = (0..n).filter(|&k| before[k] && !alive[k]).collect();
                for &k in &fresh {
                    let r = prov.read(k).unwrap();
                    assert_eq!(r.witness, Witness::Lane, "case {case} item {k}");
                    // A witness lane that is not the stored lane has no stored state.
                    let Some(s) = r.store.map(|s| s as usize) else {
                        continue;
                    };
                    let (nl, ni) = (aig.latches().len(), aig.num_inputs());
                    let bits = |from: usize, len: usize| -> Vec<bool> {
                        (0..len).map(|b| store.bit(s, from + b)).collect()
                    };
                    let vals = frame_words(&aig, &bits(nl, ni), &bits(0, nl));
                    let w0 = |l: Lit| vals[l.var() as usize] ^ if l.is_negated() { !0 } else { 0 };
                    let holding = |j: usize| holds(&its[j], &w0) & 1 == 1;
                    // The dead set of the event is `!before`; the live items hold in the
                    // witness (it is valid).
                    assert!(
                        (0..n).filter(|&j| before[j]).all(holding),
                        "case {case} item {k}"
                    );
                    let failing: Vec<usize> =
                        (0..n).filter(|&j| !before[j] && !holding(j)).collect();
                    assert_eq!(r.parents as usize, failing.len(), "case {case} item {k}");
                    if failing.is_empty() {
                        roots_seen += 1;
                        assert_eq!(r.parent, None);
                    } else {
                        parents_seen += 1;
                        let latest = failing
                            .iter()
                            .copied()
                            .max_by_key(|j| order.iter().position(|x| x == j))
                            .unwrap();
                        assert_eq!(r.parent, u32::try_from(latest).ok(), "case {case} item {k}");
                    }
                }
                order.extend(fresh);
            }
        }
        assert!(
            roots_seen > 0 && parents_seen > 0,
            "{roots_seen} {parents_seen}"
        );
    }

    /// Latches `c` (holds), `g` (next `c`), `k` (stuck at 0), `m` (holds), all free, and the items
    /// `m == 0` and `g == k`.
    fn lane_choice_design() -> (Aig, Vec<Item>) {
        let mut b = Aig::builder();
        let _i = b.input("i");
        let [c, g, k, m] = ["c", "g", "k", "m"].map(|x| b.latch(x, Init::Free));
        let [lc, lg, lk, lm] = [c, g, k, m].map(|x| b.latch_lit(x));
        b.set_next(c, lc);
        b.set_next(g, lc);
        b.set_next(k, Lit::FALSE);
        b.set_next(m, lm);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let cands = vec![Candidate::Const(lm, false), Candidate::Equal(lg, lk)];
        let its = items(&aig, &RailMap::new(), Lit::FALSE, &cands);
        (aig, its)
    }

    #[test]
    fn the_provenance_lane_never_changes_what_the_search_stores_or_drops() {
        // Lane 0 (c = 1, m = 1) fails `g == k` at frame 1 and violates the dead item `m == 0`.
        // A lane with m flipped to 0 and c still 1 is a better witness (no parent), but the
        // search stores and records the lowest failing lane, lane 0, as it always did.
        let (aig, its) = lane_choice_design();
        let state = [true, false, false, true];
        let (mut roots, mut kept) = (0, 0);
        for round in 1..400u64 {
            let mut alive = vec![false, true];
            let mut prov = Prov::new(its.len());
            prov.set(0, Witness::Base, Parents::none(), None);
            let rec = RefCell::new(Recorder::new(&RailMap::new(), Lit::FALSE, &params()));
            let n = lanes_drop(
                &LaneSim::default(),
                &aig,
                &its,
                &mut alive,
                &state,
                &[false],
                round,
                Some(&rec),
                &mut prov,
                &Event {
                    model: &[],
                    h_r: &[],
                    store: None,
                    lanes: true,
                },
            );
            assert_eq!((n, alive[1]), (1, false), "round {round}");
            let store = &rec.borrow().store;
            assert_eq!(store.count, 1, "round {round}");
            for (k, &b) in state.iter().enumerate() {
                assert_eq!(store.bit(0, k), b, "round {round}: stored state bit {k}");
            }
            let r = prov.read(1).unwrap();
            if r.parents == 0 {
                // A witness lane of its own: root, and its state is not the stored one.
                roots += 1;
                assert_eq!((r.witness, r.store), (Witness::Lane, None), "round {round}");
            } else {
                kept += 1;
                assert_eq!((r.parent, r.store), (Some(0), Some(0)), "round {round}");
            }
        }
        assert!(roots > 0 && kept > 0, "{roots} {kept}");
    }

    #[test]
    fn the_x_evidence_of_a_root_names_the_registers_whose_rail_is_made() {
        // `v` has the x rail `xv` (next: the input), `w` is a plain register; the item is
        // `v == w`, which reads no rail itself.
        let mut b = Aig::builder();
        let i = b.input("i");
        let [v, xv, w, u] = ["v", "xv", "w", "u"].map(|x| b.latch(x, Init::Zero));
        let [lv, lxv, lw, lu] = [v, xv, w, u].map(|x| b.latch_lit(x));
        b.set_next(u, lv);
        b.set_next(v, lv);
        b.set_next(xv, i);
        b.set_next(w, lw);
        let aig = b.finish().unwrap_or_else(|e| panic!("{e}"));
        let mut rails = RailMap::new();
        rails.insert(lv, lxv);
        // Items 0 to 2 read `v` and `w`; item 3 reads only `u`, whose next state reads `v`.
        let its: Vec<Item> = (0..4)
            .map(|k| Item {
                excuse: Vec::new(),
                rel: if k == 3 {
                    Rel::Holds(lu)
                } else {
                    Rel::Equal(lv, lw)
                },
                kind: Kind::Cand(k),
            })
            .collect();
        // Latches v, xv, w, u, then the input of frame 0 and of frame 1.
        let store = store_of(&[
            // The rail is 0 and the input makes it 1: made.
            (&[false, false, false, false], &[true], &[false]),
            // The rail is 1 at both frames: an x that was already there.
            (&[false, true, false, false], &[true], &[false]),
            // No x at either frame.
            (&[false, false, false, false], &[false], &[false]),
            // The same as the first, for the item that reaches `v` through `u`.
            (&[false, false, false, false], &[true], &[false]),
        ]);
        let row = |id: u32, s: u32| RootRow {
            dropped: Dropped {
                round: 1,
                cause: DropCause::Cti,
                item: DropItem::Marker,
                id,
                witness: Witness::Model,
                parent: None,
                parents: 0,
                store: Some(s),
                root: Some(id),
                roots: 1,
            },
            descendants: 0,
        };
        let roots = [row(0, 0), row(1, 1), row(2, 2), row(3, 3)];
        let got = rootx::root_x(&SimModel::new(&aig), &aig, &rails, &its, &roots, &store);
        let shape: Vec<(u32, usize, usize)> = got
            .iter()
            .map(|x| (x.id, x.x1.len(), x.made.len()))
            .collect();
        assert_eq!(shape, vec![(0, 1, 1), (1, 1, 0), (2, 0, 0), (3, 1, 1)]);
        assert_eq!(
            (got[0].x1.clone(), got[0].made.clone()),
            (vec![lv], vec![lv])
        );
    }
}
