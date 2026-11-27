//! The round driver of the netlist target: the loop that `opt.remap_timing` and `synth.map`
//! with a scope run over `rewrite_round`.
//!
//! One round is, in order:
//!
//! 1. a mark on the journal (the commits of the round go back together with the gates and the
//!    names of the [`EngineState`], or stay together);
//! 2. the plan and the splices of `rewrite_round`, whose parallel work is the `rewrite` of the
//!    [`RegionGenerator`] and whose `prepare` is its seeds, its regions and the times of each
//!    region (serial, under the timer of the hooks);
//! 3. the commit of the splices and the sync of the timer;
//! 4. [`RoundHooks::after_splice`] (the sizing of the remap: its own commit and sync);
//! 5. [`RoundHooks::judge`]: keep (the mark ends) or take back (the groups since the mark go
//!    back, the state follows through its rollback hook, the timer syncs).
//!
//! A round that finds no region asks [`RoundHooks::replan`], which may answer with a smaller
//! region cost: the round is planned again with no commit. The loop ends on the round limit, on
//! a stop of the hooks or when a round makes no edit.
//!
//! The driver is serial between the steps above and holds nothing that grows with the design;
//! the parallel work and its bound (one wave of regions) are those of `rewrite_round`.

use sc_api::diag::{Code, Diagnostic};
use sc_check::CheckOpts;
use sc_db::Snapshot;
use sc_kernel::{Analyses, Ctx, Env};

use super::generator::RegionGenerator;
use super::hooks::Hooks;
use super::report::{NoopWhy, Planned, ScopeReport};
use super::round::{RoundTiming, rewrite_round};
use super::state::EngineState;
use crate::{MapOpts, MatchLib};

/// How the regions of a round are laid out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    /// Regions grown from the seeds and cut apart by cost: no two regions share a gate, so
    /// every region reads only the state at the start of the round and the splices go in region
    /// order. Waves of `4 * threads` regions.
    Disjoint,
}

/// Where a round takes its seeds from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Seeding {
    /// From the slack of every gate, read again in each round.
    WholeEachRound,
}

/// What the hooks say about a round after they have judged it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The round stays.
    Keep,
    /// The round is taken back.
    TakeBack,
}

/// What the loop does after a round is kept or taken back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Another round, when the limit allows.
    Go,
    /// The loop ends with this stop code.
    Stop(&'static str),
}

/// What the hooks need to know of a round that spliced or sized.
pub struct RoundEdit<'a> {
    /// The round, counted from 1.
    pub round: u32,
    /// The design the round read.
    pub snap: &'a Snapshot,
    /// What the round did.
    pub rep: &'a ScopeReport,
    /// Whether the splices were committed (a round whose regions all have the cells their cover
    /// gives has none).
    pub spliced: bool,
    /// The area change of the splices, in um^2.
    pub splice_delta: f64,
    /// The notes of the commits of the round, emitted by the hooks when they keep it.
    pub notes: &'a mut Vec<Diagnostic>,
}

/// Whether a round that spliced nothing goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// The round is to be judged.
    Judge,
    /// The round made no edit: the mark ends and the loop ends.
    NoEdit,
}

/// The parts of a loop that a caller supplies.
pub trait RoundHooks {
    /// The timer, and the state of the gates, for the round.
    fn parts(&mut self) -> (&mut dyn RoundTiming, &mut EngineState);

    /// A round starts (the progress of the caller).
    fn begin(&mut self, _cx: &Ctx, _round: u32, _limit: u32) {}

    /// Whether a round whose regions all have the cells their cover gives still goes to
    /// [`RoundHooks::after_splice`] (the remap sizes the cells it left) or ends like any round
    /// that finds nothing to do.
    fn sizes_unchanged(&self) -> bool {
        false
    }

    /// The notes of a plan and what the round found: called on a round that made no change
    /// (not the unchanged one, when [`RoundHooks::sizes_unchanged`]) and on a round that spliced,
    /// before its commit.
    fn notes(&mut self, env: &mut Env, why: Option<&NoopWhy>, rep: &ScopeReport);

    /// Called before the commit of the splices, on the transaction `t`.
    ///
    /// # Errors
    /// A diagnostic that ends the loop.
    fn before_commit(
        &mut self,
        _t: &mut sc_db::Txn<'_>,
        _rep: &ScopeReport,
    ) -> Result<(), Diagnostic> {
        Ok(())
    }

    /// The splices are committed and the state follows them: the timer follows too (the default),
    /// or the caller lets it go.
    ///
    /// # Errors
    /// The errors of the timer.
    fn committed(&mut self, cx: &mut Ctx) -> Result<(), Diagnostic> {
        let _sync = cx.env.live.phase("sync");
        self.parts().0.sync(&cx.db, &cx.env.job)
    }

    /// A round that found no region: the region cost to plan it again with (no commit, the
    /// round is not counted), or `None` to end the loop.
    fn replan(&mut self, why: &NoopWhy, rep: &ScopeReport, region_cost: u64) -> Option<u64>;

    /// The loop ends because a round made no change and did not replan.
    fn no_edit(&mut self, cx: &mut Ctx, round: u32, why: Option<&NoopWhy>, rep: &ScopeReport);

    /// What the round did after its splices: the sizing, its commit and the syncs. The timer is
    /// at the commit of the splices when `edit.spliced`.
    ///
    /// # Errors
    /// A diagnostic that ends the loop.
    fn after_splice(
        &mut self,
        cx: &mut Ctx,
        an: &mut Analyses,
        edit: &mut RoundEdit<'_>,
    ) -> Result<Flow, Diagnostic>;

    /// Keeps the round or takes it back.
    ///
    /// # Errors
    /// A diagnostic that ends the loop.
    fn judge(&mut self, cx: &mut Ctx, an: &mut Analyses) -> Result<Verdict, Diagnostic>;

    /// The round was kept and its mark ended.
    ///
    /// # Errors
    /// A diagnostic that ends the loop.
    fn kept(
        &mut self,
        cx: &mut Ctx,
        an: &mut Analyses,
        edit: &mut RoundEdit<'_>,
    ) -> Result<Next, Diagnostic>;

    /// The round was taken back (the database, the state and the timer are as before it).
    ///
    /// # Errors
    /// A diagnostic that ends the loop.
    fn undone(&mut self, cx: &mut Ctx, edit: &mut RoundEdit<'_>) -> Result<Next, Diagnostic>;
}

/// What a loop is told besides its hooks.
pub struct Rounds<'a> {
    /// The most rounds.
    pub limit: u32,
    /// The generator of the rounds.
    pub generator: &'a dyn RegionGenerator,
    /// The match library.
    pub lib: &'a MatchLib,
    /// The mapping options.
    pub opts: &'a MapOpts,
    /// The region cost bound (`map.region_cost`); a replan makes it smaller for the rest.
    pub region_cost: u64,
    /// The checks of each region, when the self-check is on.
    pub checks: Option<&'a CheckOpts>,
    /// The phase of the live view that the rounds run in, when there is one.
    pub phase: Option<&'static str>,
    /// The label of the commit of the splices.
    pub label: &'static str,
    /// The error code and the name of a round for the message when a round cannot be taken
    /// back. `None` for a loop whose hooks never take a round back (a judge that always keeps).
    pub undo: Option<(Code, &'static str)>,
}

/// How a loop ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ended {
    /// The stop code: `limit`, `no_gate` or the code of the hooks.
    pub stop: &'static str,
    /// The rounds that count (a round that made no edit does not).
    pub rounds: u32,
}

/// Why a loop failed.
#[derive(Debug)]
pub enum RoundError {
    /// The plan, a splice or a region check of a round.
    Round(Vec<Diagnostic>),
    /// The hooks, the timer, the transaction or a take-back.
    Hook(Diagnostic),
}

impl From<Diagnostic> for RoundError {
    fn from(d: Diagnostic) -> Self {
        RoundError::Hook(d)
    }
}

/// The area change of a spliced round: the cells made less the cells replaced, in um^2.
#[must_use]
pub fn area_delta(before: &sc_db::Design, after: &sc_db::Design, rep: &ScopeReport) -> f64 {
    let area = |d: &sc_db::Design, i: sc_core::id::InstId| -> f64 {
        match (*d.insts.master.get(i.raw()), d.libs.as_deref()) {
            (sc_db::MasterRef::LibCell(c), Some(l)) => l.master(c).area_um2.unwrap_or(0.0),
            _ => 0.0,
        }
    };
    let made: f64 = rep.created_ids.iter().map(|x| area(after, x.1)).sum();
    let gone: f64 = rep.deleted_ids.iter().map(|x| area(before, x.1)).sum();
    made - gone
}

/// Takes the groups since `mark` back and syncs the timer.
///
/// # Errors
/// `code` when the database cannot take them back; the errors of the sync.
fn take_back(
    cx: &mut Ctx,
    an: &mut Analyses,
    mark: sc_kernel::Mark,
    h: &mut dyn RoundHooks,
    code: &Code,
    what: &str,
) -> Result<(), Diagnostic> {
    {
        let (_, st) = h.parts();
        an.back_to(&mut cx.db, mark, &mut [st]).map_err(|e| {
            Diagnostic::new(
                code.clone(),
                format!("{what} could not be taken back: {}", e.message),
            )
        })?;
    }
    h.parts().0.sync(&cx.db, &cx.env.job)
}

/// Runs the rounds of `r` with `h`.
///
/// # Errors
/// [`RoundError::Round`] for the plan, a splice or a region check; [`RoundError::Hook`] for the
/// rest. The database holds what the failed round committed under its open mark; the caller
/// fails the step.
#[allow(
    clippy::too_many_lines,
    reason = "the steps of the loop in order, see the module"
)]
pub fn run_rounds(
    cx: &mut Ctx,
    an: &mut Analyses,
    r: &mut Rounds<'_>,
    h: &mut dyn RoundHooks,
) -> Result<Ended, RoundError> {
    let hooks = Hooks::current();
    debug_assert_eq!(r.generator.layout(), Layout::Disjoint);
    debug_assert_eq!(r.generator.seeding(), Seeding::WholeEachRound);
    let mut round = 0u32;
    loop {
        if round >= r.limit {
            return Ok(Ended {
                stop: "limit",
                rounds: round,
            });
        }
        round += 1;
        let _phase = r.phase.map(|p| cx.env.live.phase(p));
        h.begin(cx, round, r.limit);
        let snap = cx.db.snapshot();
        let mark = {
            let (_, st) = h.parts();
            an.mark(&mut cx.db, &mut [st])
        };
        let mut t = cx.db.begin();
        let planned = {
            let (prov, st) = h.parts();
            rewrite_round(
                &cx.env,
                prov,
                st,
                &snap,
                &mut t,
                r.lib,
                r.generator,
                r.opts,
                r.region_cost,
                r.checks,
                &hooks,
            )
        };
        let planned = match planned {
            Ok(p) => p,
            Err(diags) => {
                drop(t);
                return Err(RoundError::Round(diags));
            }
        };
        let (rep, spliced) = match planned {
            Planned::Noop(NoopWhy::Unchanged, rep) if h.sizes_unchanged() => (rep, false),
            Planned::Noop(why, rep) => {
                drop(t);
                {
                    let (_, st) = h.parts();
                    an.release(&mut cx.db, mark, &mut [st])?;
                }
                h.notes(&mut cx.env, Some(&why), &rep);
                if matches!(why, NoopWhy::NoRegion)
                    && let Some(cost) = h.replan(&why, &rep, r.region_cost)
                {
                    r.region_cost = cost;
                    round -= 1;
                    continue;
                }
                h.no_edit(cx, round, Some(&why), &rep);
                return Ok(Ended {
                    stop: "no_gate",
                    rounds: round - 1,
                });
            }
            Planned::Spliced(rep) => (rep, true),
        };
        h.notes(&mut cx.env, None, &rep);
        let mut notes: Vec<Diagnostic> = Vec::new();
        let splice_delta = if spliced {
            h.before_commit(&mut t, &rep)?;
            let delta = area_delta(&snap.design, t.design(), &rep);
            let change = t.commit(r.label);
            notes.extend(change.notes);
            let epoch = cx.db.snapshot().epoch;
            h.parts().1.at(epoch);
            h.committed(cx)?;
            delta
        } else {
            drop(t);
            0.0
        };
        let mut edit = RoundEdit {
            round,
            snap: &snap,
            rep: &rep,
            spliced,
            splice_delta,
            notes: &mut notes,
        };
        if h.after_splice(cx, an, &mut edit)? == Flow::NoEdit {
            {
                let (_, st) = h.parts();
                an.release(&mut cx.db, mark, &mut [st])?;
            }
            h.no_edit(cx, round, None, &rep);
            return Ok(Ended {
                stop: "no_gate",
                rounds: round - 1,
            });
        }
        let next = match h.judge(cx, an)? {
            Verdict::Keep => {
                {
                    let (_, st) = h.parts();
                    an.release(&mut cx.db, mark, &mut [st])?;
                }
                h.kept(cx, an, &mut edit)?
            }
            Verdict::TakeBack => {
                let Some((code, what)) = &r.undo else {
                    // A loop with no undo whose judge takes a round back: a fault of the hooks.
                    return Err(RoundError::Round(Vec::new()));
                };
                take_back(cx, an, mark, h, code, what)?;
                h.undone(cx, &mut edit)?
            }
        };
        if let Next::Stop(stop) = next {
            return Ok(Ended {
                stop,
                rounds: round,
            });
        }
    }
}
