//! The settle of latches after an edit, without the rounds of the full iteration.
//!
//! The time borrowing iteration (`checks::latch`) starts from the first departures of every
//! latch and runs forward passes until a round gives the departures it started from. A latch
//! that no output of a latch reaches (`incr::latch_reach`: not fed) has a trajectory of its
//! own: its departures read the arrivals at its data pin, which no borrow changes, so round 1
//! gives `monotone(initial, raw)` with `raw` the seed from those arrivals, and round 2 the same
//! again. So its first departures and its last ones, and the last round it moved in, follow
//! from its own data pin. An edit that reaches no data pin of a fed latch, through a vertex that
//! is marked for the forward pass or was before the settle, leaves every fed latch with its
//! trajectory, since a fed latch reads its data pin and the outputs of latches that move only
//! with theirs.
//!
//! [`Timer::settle_fast`] runs under those conditions:
//!
//! 1. the last settle ended with no clip and no stop, and nothing ran between it and now that
//!    could have changed the seeds ([`LatchTrace`] is there);
//! 2. no vertex of the start set of the edits or of the frontier reaches the data pin of a fed
//!    latch (`LatchReach::reaches_fed`);
//! 3. the forward frontier runs to the end with the seeds of the last settle; the data pins of
//!    latches it computes, and those of the edit, are the candidates, none of them fed;
//! 4. each candidate gets its first and last departures from its own data pin. A candidate
//!    whose first or last departures differ from the stored ones must not reach a data pin of a
//!    latch by its outputs (`LatchReach::reaches_any`), else the iteration runs in full;
//! 5. the new departures are taken, the outputs of the candidates that moved are marked, and
//!    the frontier runs to the end again. The rounds are 1 plus the last round in which a
//!    latch moved.
//!
//! The values are those of the full settle bit for bit: the final values of a full settle are
//! those of a forward pass with the last departures, and the fast path runs that pass over
//! the frontier it has. Any other case runs [`Timer::settle_latches`] and counts in
//! `IncrStats::latch_fallback`.
//!
//! Work: the start set and the frontier for the test of the reach, the candidates for their
//! seeds (in parallel, in latch order) and the frontier the forward pass computes; no work in
//! the number of latches or vertices of the design.

use craft_api::diag::Diagnostic;
use craft_kernel::Job;

use crate::checks::latch::{Latch, Seed, Seeds, initial, monotone, same_seed, seeds};
use crate::graph::NONE;
use crate::timer::Timer;

/// How the last settle of the time borrowing went, to replay it for the latches an edit
/// touches.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct LatchTrace {
    /// The departures of the first round, by data pin.
    pub(crate) init: Seeds,
    /// The last round whose step moved the departures of each latch (0 for none), by latch.
    pub(crate) last: Vec<u32>,
}

impl LatchTrace {
    /// The trace with the data pins renamed by `new_of`.
    pub(crate) fn rekeyed(self, new_of: &[u32]) -> Self {
        LatchTrace {
            init: self
                .init
                .into_iter()
                .map(|(k, v)| (crate::graph::renumber::renamed(new_of, k), v))
                .collect(),
            last: self.last,
        }
    }

    /// The rounds the iteration ran: one pass past the last step that moved a departure.
    pub(crate) fn rounds(&self) -> u32 {
        1 + self.last.iter().copied().max().unwrap_or(0)
    }
}

/// The index in `latches` of each endpoint of `eps`, `NONE` for one that is no latch.
pub(crate) fn index(eps: usize, latches: &[Latch]) -> Vec<u32> {
    let mut out = vec![NONE; eps];
    for (i, l) in latches.iter().enumerate() {
        if let Some(x) = out.get_mut(l.ep) {
            *x = u32::try_from(i).unwrap_or(NONE);
        }
    }
    out
}

/// What the fast path did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fast {
    /// The scenario is settled.
    Kept,
    /// The conditions do not hold: the iteration must run in full.
    Fallback,
    /// A full update of the values ran inside and settled the scenario itself.
    Ran,
}

/// A fault the tests inject, to see that each rule of the fast path is needed.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mutation {
    /// The last departures of a candidate are made monotone with the stored ones, as a warm
    /// start would.
    WarmStart,
    /// The reach of the outputs of a latch that moved to a data pin is not tested.
    NoQReach,
}

#[cfg(test)]
thread_local! {
    /// The mutation in force on this thread.
    pub(crate) static MUTATE: std::cell::Cell<Option<Mutation>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
fn mutated(m: Mutation) -> bool {
    MUTATE.with(std::cell::Cell::get) == Some(m)
}

/// The departures a candidate latch gets from its own data pin.
struct Departures {
    /// The first ones, `initial`.
    init: Option<Seed>,
    /// The last ones, `monotone(initial, raw)`.
    last: Option<Seed>,
}

impl Timer {
    /// Whether the conditions on the state hold (1 of the module comment, and the shape of the
    /// timer).
    fn fast_ready(&self) -> bool {
        let st = &self.sv[self.cur];
        !self.partial
            && !st.stale
            && self.latch_cap >= 2
            && st.unsettled.is_empty()
            && st.clipped.is_empty()
            && st
                .latch_trace
                .as_ref()
                .is_some_and(|t| t.last.len() == self.latches.len())
    }

    /// Whether an edit reaches a fed latch: a vertex of its start set or of the frontier
    /// reaches the data pin of a latch that an output of a latch reaches. This is a rule of
    /// the fast path, not an early exit: the pass with the last borrows can stop at a vertex
    /// where the pass of an earlier round did not (the borrows of that round dominate there),
    /// so a fed data pin the edit matters to may not be computed, and a fed latch has to go
    /// through the rounds. So the start set must hold every vertex an edit marks.
    fn reaches_fed_latch(&self) -> bool {
        let st = &self.sv[self.cur];
        st.latch_start.iter().any(|&v| self.reach.reaches_fed(v))
            || st
                .pending
                .fwd
                .iter()
                .any(|&(_, v)| self.reach.reaches_fed(v))
    }

    /// The latches (by index, ascending) whose data pins the edits touched or the forward
    /// pass computed since the last settle.
    fn latch_candidates(&self) -> Vec<usize> {
        let st = &self.sv[self.cur];
        let mut out: Vec<usize> = st
            .latch_start
            .iter()
            .chain(&st.latch_seen)
            .filter_map(|&v| {
                let e = *self.ep_of.get(v as usize)?;
                let i = *self.latch_ix.get(e as usize)?;
                (e != NONE && i != NONE).then_some(i as usize)
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The departures of the candidates `cands` from the values now, in parallel.
    fn candidate_departures(&self, cands: &[usize]) -> Vec<Departures> {
        let st = &self.sv[self.cur];
        craft_kernel::map_range(cands.len(), |k| {
            let l = &self.latches[cands[k]];
            let one = std::slice::from_ref(l);
            let ce = self.check_env_of(&st.tags, &st.vals);
            let init = initial(&ce, one, &self.endpoints).remove(&l.d.0);
            let raw = seeds(&ce, one, &self.endpoints);
            let mut prev = Seeds::new();
            #[cfg(test)]
            let warm = mutated(Mutation::WarmStart);
            #[cfg(not(test))]
            let warm = false;
            let from = if warm {
                st.seeds.get(&l.d.0)
            } else {
                init.as_ref()
            };
            if let Some(f) = from {
                prev.insert(l.d.0, f.clone());
            }
            let last = monotone(&prev, &raw).remove(&l.d.0);
            Departures { init, last }
        })
    }

    /// Settles the scenario in place by the fast path, or says why it could not.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job; the error of a forward pass.
    pub(crate) fn settle_fast(&mut self, job: &Job) -> Result<Fast, Diagnostic> {
        let s = self.cur;
        if !self.fast_ready() {
            return Ok(Fast::Fallback);
        }
        job.charge((self.sv[s].latch_start.len() + self.sv[s].pending.fwd.len()) as u64)?;
        if self.reaches_fed_latch() {
            return Ok(Fast::Fallback);
        }
        // Not settled until the end: an error in a pass leaves no trace.
        let Some(mut trace) = self.sv[s].latch_trace.take() else {
            return Ok(Fast::Fallback);
        };
        let fulls = self.full_runs;
        self.forward_until(u32::MAX, job)?;
        if self.full_runs != fulls {
            return Ok(Fast::Ran);
        }
        let cands = self.latch_candidates();
        job.charge(cands.len() as u64)?;
        if cands
            .iter()
            .any(|&i| self.reach.reached_by_latch(self.latches[i].d.0))
        {
            return Ok(Fast::Fallback);
        }
        let deps = self.candidate_departures(&cands);
        let mut moved: Vec<(usize, Departures)> = Vec::new();
        for (&i, d) in cands.iter().zip(deps) {
            let pin = self.latches[i].d.0;
            let last_same = same_seed(self.sv[s].seeds.get(&pin), d.last.as_ref());
            let init_same = same_seed(trace.init.get(&pin), d.init.as_ref());
            if !(last_same && init_same) {
                moved.push((i, d));
            }
        }
        #[cfg(test)]
        let blind = mutated(Mutation::NoQReach);
        #[cfg(not(test))]
        let blind = false;
        if !blind
            && moved.iter().any(|&(i, _)| {
                self.latches[i]
                    .outs
                    .iter()
                    .any(|q| self.reach.reaches_any(q.0))
            })
        {
            return Ok(Fast::Fallback);
        }
        for (i, d) in moved {
            let pin = self.latches[i].d.0;
            let old = self.sv[s].seeds.get(&pin).cloned();
            self.mark_latch_outs(i, old.as_ref(), d.last.as_ref());
            trace.last[i] = u32::from(!same_seed(d.init.as_ref(), d.last.as_ref()));
            for (map, v) in [(&mut trace.init, d.init), (&mut self.sv[s].seeds, d.last)] {
                match v {
                    Some(x) => map.insert(pin, x),
                    None => map.remove(&pin),
                };
            }
        }
        self.forward_until(u32::MAX, job)?;
        if self.full_runs != fulls {
            return Ok(Fast::Ran);
        }
        let st = &mut self.sv[s];
        st.latch_rounds = trace.rounds();
        st.latch_trace = Some(trace);
        st.latch_start.clear();
        st.latch_seen.clear();
        st.notes_stale = true;
        st.pending.latches = false;
        Ok(Fast::Kept)
    }

    /// Notes the data pins `moved` (ascending) as having moved in `round` of the iteration.
    pub(crate) fn note_moves(&self, last: &mut [u32], moved: &[u32], round: u32) {
        for &d in moved {
            let Some(&e) = self.ep_of.get(d as usize) else {
                continue;
            };
            if let Some(x) = self
                .latch_ix
                .get(e as usize)
                .filter(|_| e != NONE)
                .and_then(|&i| last.get_mut(i as usize))
            {
                *x = round;
            }
        }
    }
}
