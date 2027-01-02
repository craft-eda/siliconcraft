//! The round driver of the netlist target: the loop that the stage `remap` of `synthesize` and the stage `map`
//! with a scope run over `rewrite_round`.
//!
//! One round is, in order:
//!
//! 1. a mark on the journal (the commits of the round go back together with the gates and the
//!    names of the [`EngineState`], or stay together);
//! 2. the plan and the splices of `rewrite_round`, whose parallel work is the `rewrite` of the
//!    [`RemapGenerator`] and whose `prepare` is its seeds, its regions and the times of each
//!    region (serial, under the timer of the hooks);
//! 3. the commit of the splices and the sync of the timer;
//! 4. [`RoundHooks::after_splice`] (the sizing of the remap: its own commit and sync);
//! 5. [`RoundHooks::judge`]: keep (the mark ends) or take back (the groups since the mark go
//!    back, the state follows through its rollback hook, the timer syncs).
//!
//! Steps 1 to 4 are one way of a round. With [`Rounds::plain`] a round whose first way splices a
//! region in an arrival-driven form has a second way, the same round with no such form: the
//! first way is scored ([`RoundHooks::score`]) and taken back, the second runs from the same
//! state (the database, the gates and the timer go back through the mark; the hooks keep
//! nothing of a way but what their next `after_splice` overwrites), and the better one goes to
//! step 5. When that is the first way, the second is taken back and the first is made again:
//! such a round costs three times the plan, splices and sizing of a round, a round the second
//! way wins twice, a round that takes no form once. The ways run one after the other, because
//! each one writes the one database and the one timer of the loop (the journal is ordered); the
//! parallel work inside each is that of a round, and so is the memory: one way is live at a
//! time.
//!
//! A round that finds no region asks [`RoundHooks::replan`], which may answer with a smaller
//! region cost: the round is planned again with no commit. The loop ends on the round limit, on
//! a stop of the hooks or when a round makes no edit.
//!
//! A loop with [`Rounds::widen`] above zero does not end on a round whose regions all keep
//! their cells with nothing to size ([`Flow::NoEdit`]) or that its hooks take back with a stop
//! (the stop code of the hooks is not read then); a round that finds no gate or no region
//! still ends it: the next round reads the critical band of the generator at
//! twice its width ([`Rounds::widened`] counts the doublings, at most `widen` in a row), from
//! the same state, since such a round changes nothing. A round with no edit says that the cover
//! of the band is the cells the band has, and a round with no gain that the cover of the band
//! and its sizing are no better; neither says that a round on more gates gains nothing. The
//! wider round is a round like any other: it counts against the limit, so the loop costs at
//! most its limit of rounds, and it is judged by the hooks. A kept round puts the band back to
//! its width. [`RoundHooks::widened`] is told of each doubling.
//!
//! The count of rounds, the limit and the replan are `craft_pass::rewrite::drive`. The driver is
//! serial between the steps above and holds nothing that grows with the design; the parallel work
//! and its bound (one wave of regions) are those of `run_round` on the netlist target.

use craft_api::diag::{Code, Diagnostic};
use craft_db::Snapshot;
use craft_kernel::{Analyses, Cx, Env};
pub use craft_pass::rewrite::Ended;
use craft_pass::rewrite::{Seeding, Step, drive};
use sc_check::CheckOpts;

use super::generator::RemapGenerator;
use super::hooks::Hooks;
use super::report::{NoopWhy, Planned, ScopeReport};
use super::round::rewrite_round;
use super::state::EngineState;
use crate::{MapOpts, MatchLib};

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
    /// The round made no edit: the mark ends, and the loop ends or goes on with a round on a
    /// wider band ([`Rounds::widen`]).
    NoEdit,
}

/// The parts of a loop that a caller supplies.
pub trait RoundHooks {
    /// The timer, and the state of the gates, for the round.
    fn parts(&mut self) -> (&mut dyn sc_timing::RegionTimer, &mut EngineState);

    /// A round starts (the progress of the caller).
    fn begin(&mut self, _cx: &Cx<'_>, _round: u32, _limit: u32) {}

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
        _t: &mut craft_db::Txn<'_>,
        _rep: &ScopeReport,
    ) -> Result<(), Diagnostic> {
        Ok(())
    }

    /// The splices are committed and the state follows them: the timer follows too (the default),
    /// or the caller lets it go.
    ///
    /// # Errors
    /// The errors of the timer.
    fn committed(&mut self, cx: &mut Cx<'_>) -> Result<(), Diagnostic> {
        let _sync = cx.env.live.phase("sync");
        self.parts().0.sync(cx.db, &cx.env.job)
    }

    /// A round that found no region: the region cost to plan it again with (no commit, the
    /// round is not counted), or `None` to end the loop.
    fn replan(&mut self, why: &NoopWhy, rep: &ScopeReport, region_cost: u64) -> Option<u64>;

    /// The loop ends because a round made no change, did not replan and is not followed by a
    /// round on a wider band ([`Rounds::widen`]).
    fn no_edit(&mut self, cx: &mut Cx<'_>, round: u32, why: Option<&NoopWhy>, rep: &ScopeReport);

    /// What the round did after its splices: the sizing, its commit and the syncs. The timer is
    /// at the commit of the splices when `edit.spliced`.
    ///
    /// # Errors
    /// A diagnostic that ends the loop.
    fn after_splice(
        &mut self,
        cx: &mut Cx<'_>,
        an: &mut Analyses,
        edit: &mut RoundEdit<'_>,
    ) -> Result<Flow, Diagnostic>;

    /// Keeps the round or takes it back.
    ///
    /// # Errors
    /// A diagnostic that ends the loop.
    fn judge(&mut self, cx: &mut Cx<'_>, an: &mut Analyses) -> Result<Verdict, Diagnostic>;

    /// The round was kept and its mark ended.
    ///
    /// # Errors
    /// A diagnostic that ends the loop.
    fn kept(
        &mut self,
        cx: &mut Cx<'_>,
        an: &mut Analyses,
        edit: &mut RoundEdit<'_>,
    ) -> Result<Next, Diagnostic>;

    /// The round was taken back (the database, the state and the timer are as before it).
    ///
    /// # Errors
    /// A diagnostic that ends the loop.
    fn undone(&mut self, cx: &mut Cx<'_>, edit: &mut RoundEdit<'_>) -> Result<Next, Diagnostic>;

    /// What the judge will read of the round [`RoundHooks::after_splice`] just finished, for
    /// the comparison of the two ways of a round ([`Rounds::plain`]). `None` (the default) for
    /// hooks whose rounds are never compared and for a round with no worst slack.
    fn score(&self) -> Option<RoundScore> {
        None
    }

    /// The distance inside which two worst slacks of [`RoundHooks::score`] are the same, in the
    /// fixed point of the timer; 0 by default.
    fn tie_band(&self) -> i64 {
        0
    }

    /// A round was run both ways ([`Rounds::plain`]) and `c.forms_kept` says which one stays.
    fn contested(&mut self, _env: &mut Env, _round: u32, _c: &Contest) {}

    /// Round `round` left every region as it is and sized nothing (`no_edit` has its report
    /// then, and [`RoundHooks::no_edit`] is not called) or was taken back with a stop (after
    /// [`RoundHooks::undone`]; `no_edit` is `None`), and the loop does not end: the next round
    /// reads the critical band doubled `doublings` times ([`Rounds::widen`]).
    fn widened(
        &mut self,
        _cx: &mut Cx<'_>,
        _round: u32,
        _doublings: u32,
        _no_edit: Option<&ScopeReport>,
    ) {
    }
}

/// The figures of one way of a round after its sizing, on the timer of the hooks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoundScore {
    /// The worst setup slack in the fixed point of the timer.
    pub wns_fs: i64,
    /// The cell area in a fixed point of the hooks.
    pub area_fp: i64,
}

impl RoundScore {
    /// Whether this way of a round is kept before `other`: the worst slack that is higher by
    /// more than `band` (the distance inside which the hooks read two worst slacks as the
    /// same, in the fixed point of the timer), else the smaller area. Equal figures are no win.
    #[must_use]
    pub fn beats(&self, other: &RoundScore, band: i64) -> bool {
        let d = self.wns_fs.saturating_sub(other.wns_fs);
        if d > band {
            true
        } else if d < -band {
            false
        } else {
            self.area_fp < other.area_fp
        }
    }
}

/// A round that was run both ways: with the arrival-driven forms and without them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contest {
    /// The regions the round with the forms spliced in a form.
    pub decomposed: u32,
    /// The round with the forms.
    pub forms: RoundScore,
    /// The round without them; `None` when it makes no edit.
    pub plain: Option<RoundScore>,
    /// Whether the round with the forms stays.
    pub forms_kept: bool,
}

/// What a loop is told besides its hooks.
pub struct Rounds<'a> {
    /// The most rounds.
    pub limit: u32,
    /// The generator of the rounds.
    pub generator: &'a RemapGenerator<'a>,
    /// The same generator with no arrival-driven form, when the rounds compare the two ways: a
    /// round of `generator` that splices a region in a form is taken back and run with this
    /// one from the same state, and the way [`RoundScore::beats`] names stays: the higher worst
    /// slack beyond [`RoundHooks::tie_band`], else the smaller area, the round without the
    /// forms on equal areas. Needs `undo` and hooks with a
    /// [`RoundHooks::score`].
    pub plain: Option<&'a RemapGenerator<'a>>,
    /// The match library.
    pub lib: &'a MatchLib,
    /// The mapping options.
    pub opts: &'a MapOpts,
    /// The region cost bound (`map.region_cost`); a replan makes it smaller for the rest.
    pub region_cost: u64,
    /// The most doublings of the critical band in a row: a round whose regions all keep their
    /// cells with nothing to size, or that the hooks take back with a stop, is followed by a round on twice the band while fewer
    /// than this many rounds in a row were so followed and the limit allows a round. 0 ends
    /// the loop on such a round.
    pub widen: u32,
    /// The doublings of the critical band of the generator for the next round: 0 at the start
    /// and after a kept round.
    pub widened: u32,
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

impl Rounds<'_> {
    /// Whether round `round`, which changed nothing, is followed by a round on twice the
    /// critical band, and counts the doubling when it is: fewer than [`Rounds::widen`] doublings
    /// in a row so far, and the limit allows one more round.
    fn widens(&mut self, round: u32, hooks: &Hooks) -> bool {
        if self.widened < self.widen && round < self.limit && !hooks.no_widen() {
            self.widened += 1;
            true
        } else {
            false
        }
    }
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
pub fn area_delta(before: &craft_db::Design, after: &craft_db::Design, rep: &ScopeReport) -> f64 {
    let area = |d: &craft_db::Design, i: craft_core::id::InstId| -> f64 {
        match (*d.insts.master.get(i.raw()), d.libs.as_deref()) {
            (craft_db::MasterRef::LibCell(c), Some(l)) => l.master(c).area_um2.unwrap_or(0.0),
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
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    mark: craft_kernel::Mark,
    h: &mut dyn RoundHooks,
    code: &Code,
    what: &str,
) -> Result<(), Diagnostic> {
    {
        let (_, st) = h.parts();
        an.back_to(cx.db, mark, &mut [st]).map_err(|e| {
            Diagnostic::new(
                code.clone(),
                format!("{what} could not be taken back: {}", e.message),
            )
        })?;
    }
    h.parts().0.sync(cx.db, &cx.env.job)
}

/// Runs the rounds of `r` with `h`.
///
/// The loop is `craft_pass::rewrite::drive`; one round is the mark, the plan and splices of
/// `rewrite_round` (the generic wave engine on the netlist target), the commit, the hooks and
/// the judge.
///
/// # Errors
/// [`RoundError::Round`] for the plan, a splice or a region check; [`RoundError::Hook`] for the
/// rest. The database holds what the failed round committed under its open mark; the caller
/// fails the step.
pub fn run_rounds(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    r: &mut Rounds<'_>,
    h: &mut dyn RoundHooks,
) -> Result<Ended, RoundError> {
    let limit = r.limit;
    drive(limit, Seeding::WholeEachRound, |round, _| {
        one_round(cx, an, r, h, round)
    })
}

/// The splices of one way of a round, committed.
struct Way {
    rep: ScopeReport,
    /// Whether the splices were committed.
    spliced: bool,
    splice_delta: f64,
    notes: Vec<Diagnostic>,
}

/// What the plan of one way of a round came to.
enum Tried {
    /// No change and nothing committed; the mark is open.
    Noop(NoopWhy, ScopeReport),
    /// The splices are committed, or the regions are unchanged and the hooks size them.
    Done(Way),
}

/// The plan, the splices and their commit for one way of a round, with `generator`. The notes
/// of the plan are emitted when `say` allows it for what the round found.
fn splices(
    cx: &mut Cx<'_>,
    r: &Rounds<'_>,
    h: &mut dyn RoundHooks,
    generator: &RemapGenerator<'_>,
    hooks: &Hooks,
    snap: &Snapshot,
    say: impl Fn(&ScopeReport) -> bool,
) -> Result<Tried, RoundError> {
    let mut t = cx.db.begin();
    let planned = {
        let (prov, st) = h.parts();
        rewrite_round(
            cx.env,
            prov,
            st,
            snap,
            &mut t,
            r.lib,
            generator,
            r.opts,
            (r.region_cost, r.widened),
            r.checks,
            hooks,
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
            return Ok(Tried::Noop(why, rep));
        }
        Planned::Spliced(rep) => (rep, true),
    };
    if say(&rep) {
        h.notes(cx.env, None, &rep);
    }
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
    Ok(Tried::Done(Way {
        rep,
        spliced,
        splice_delta,
        notes,
    }))
}

/// The edit of the way `w` of round `round`, for the hooks.
fn edit_of<'a>(round: u32, snap: &'a Snapshot, w: &'a mut Way) -> RoundEdit<'a> {
    RoundEdit {
        round,
        snap,
        rep: &w.rep,
        spliced: w.spliced,
        splice_delta: w.splice_delta,
        notes: &mut w.notes,
    }
}

/// A mark on the journal with the state of the gates.
fn mark_of(cx: &mut Cx<'_>, an: &mut Analyses, h: &mut dyn RoundHooks) -> craft_kernel::Mark {
    let (_, st) = h.parts();
    an.mark(cx.db, &mut [st])
}

/// The parts of a round that its second way reads, as `one_round` holds them.
#[derive(Clone, Copy)]
struct RoundParts<'a> {
    r: &'a Rounds<'a>,
    hooks: &'a Hooks,
    round: u32,
    snap: &'a Snapshot,
    /// The generator with no arrival-driven form.
    plain: &'a RemapGenerator<'a>,
    /// The code and the subject of a failed take-back.
    undo: (&'a Code, &'a str),
}

/// The second way of round `round`, when the first way `first` spliced a region in an
/// arrival-driven form and `plain` is the generator without them: `first` (scored `forms`) is
/// taken back to `mark` and the round runs with `plain`. Returns the way that stays, its flow
/// and its open mark; the way with the forms is made again when it wins.
fn both_ways(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    h: &mut dyn RoundHooks,
    of: &RoundParts<'_>,
    first: &Way,
    forms: RoundScore,
    mark: craft_kernel::Mark,
) -> Result<(Way, Flow, craft_kernel::Mark), RoundError> {
    let RoundParts {
        r,
        hooks,
        round,
        snap,
        plain,
        undo: (code, what),
    } = *of;
    take_back(cx, an, mark, h, code, what)?;
    let mut mark = mark_of(cx, an, h);
    // The second way says nothing until it is known to stay.
    let second = splices(cx, r, h, plain, hooks, snap, |_| false)?;
    let mut contest = Contest {
        decomposed: first.rep.decomposed,
        forms,
        plain: None,
        forms_kept: true,
    };
    // Whether the second way committed anything under its mark.
    let mut committed = false;
    if let Tried::Done(mut w) = second {
        let flow = h.after_splice(cx, an, &mut edit_of(round, snap, &mut w))?;
        committed = w.spliced || flow == Flow::Judge;
        contest.plain = if flow == Flow::Judge { h.score() } else { None };
        let band = if hooks.no_tie_band() { 0 } else { h.tie_band() };
        if contest.plain.is_some_and(|p| !forms.beats(&p, band)) {
            contest.forms_kept = false;
            h.notes(cx.env, None, &w.rep);
            h.contested(cx.env, round, &contest);
            return Ok((w, flow, mark));
        }
    }
    // The way with the forms stays: it is made again from the state both ways started from.
    if committed {
        take_back(cx, an, mark, h, code, what)?;
        mark = mark_of(cx, an, h);
    }
    let Tried::Done(mut w) = splices(cx, r, h, r.generator, hooks, snap, |_| true)? else {
        // The same plan from the same state found nothing the second time: a fault of the
        // take-back, never a result.
        return Err(RoundError::Round(Vec::new()));
    };
    let flow = h.after_splice(cx, an, &mut edit_of(round, snap, &mut w))?;
    // The same plan from the same state: the figures of the note are those of the way made
    // again.
    debug_assert_eq!(h.score(), Some(forms), "the way made again differs");
    h.contested(cx.env, round, &contest);
    Ok((w, flow, mark))
}

/// One round of [`run_rounds`].
fn one_round(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    r: &mut Rounds<'_>,
    h: &mut dyn RoundHooks,
    round: u32,
) -> Result<Step<()>, RoundError> {
    let hooks = Hooks::current();
    // Once per round, whatever the number of ways it is run: a test fault that acts from a
    // round on counts rounds.
    hooks.begin_round();
    let _phase = r.phase.map(|p| cx.env.live.phase(p));
    h.begin(cx, round, r.limit);
    let snap = cx.db.snapshot();
    // The second way of a round, when the loop compares them.
    let contest = match (r.plain, &r.undo) {
        (Some(plain), Some((code, what))) if !hooks.no_contest() => Some((plain, (code, *what))),
        _ => None,
    };
    let mut mark = mark_of(cx, an, h);
    // A round that may get a second way says what it found once it is known which way stays.
    let first = splices(cx, r, h, r.generator, &hooks, &snap, |rep| {
        contest.is_none() || rep.decomposed == 0
    })?;
    let mut way = match first {
        Tried::Noop(why, rep) => {
            {
                let (_, st) = h.parts();
                an.release(cx.db, mark, &mut [st])?;
            }
            h.notes(cx.env, Some(&why), &rep);
            if matches!(why, NoopWhy::NoRegion)
                && let Some(cost) = h.replan(&why, &rep, r.region_cost)
            {
                r.region_cost = cost;
                return Ok(Step::Replan);
            }
            h.no_edit(cx, round, Some(&why), &rep);
            return Ok(Step::End {
                stop: "no_gate",
                counted: false,
            });
        }
        Tried::Done(w) => w,
    };
    let mut flow = h.after_splice(cx, an, &mut edit_of(round, &snap, &mut way))?;
    if let Some((plain, undo)) = contest
        && way.rep.decomposed > 0
    {
        if let (Flow::Judge, Some(forms)) = (flow, h.score()) {
            let parts = RoundParts {
                r,
                hooks: &hooks,
                round,
                snap: &snap,
                plain,
                undo,
            };
            (way, flow, mark) = both_ways(cx, an, h, &parts, &way, forms, mark)?;
        } else {
            // A round with no worst slack is not compared; its notes are due.
            h.notes(cx.env, None, &way.rep);
        }
    }
    let mut edit = edit_of(round, &snap, &mut way);
    if flow == Flow::NoEdit {
        {
            let (_, st) = h.parts();
            an.release(cx.db, mark, &mut [st])?;
        }
        if r.widens(round, &hooks) {
            h.widened(cx, round, r.widened, Some(edit.rep));
            return Ok(Step::Go(Vec::new()));
        }
        h.no_edit(cx, round, None, edit.rep);
        return Ok(Step::End {
            stop: "no_gate",
            counted: false,
        });
    }
    judged(cx, an, r, h, &hooks, mark, &mut edit)
}

/// The judge of a round whose way is made, and what the loop does next: the round is kept (the
/// mark ends, the band is back at its width) or taken back, and a round taken back with a stop
/// is followed by a round on a wider band when [`Rounds::widen`] allows it.
fn judged(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    r: &mut Rounds<'_>,
    h: &mut dyn RoundHooks,
    hooks: &Hooks,
    mark: craft_kernel::Mark,
    edit: &mut RoundEdit<'_>,
) -> Result<Step<()>, RoundError> {
    let round = edit.round;
    let verdict = h.judge(cx, an)?;
    let next = match verdict {
        Verdict::Keep => {
            {
                let (_, st) = h.parts();
                an.release(cx.db, mark, &mut [st])?;
            }
            // The loop goes on from the state of a kept round, on the band at its width.
            r.widened = 0;
            h.kept(cx, an, edit)?
        }
        Verdict::TakeBack => {
            let Some((code, what)) = &r.undo else {
                // A loop with no undo whose judge takes a round back: a fault of the hooks.
                return Err(RoundError::Round(Vec::new()));
            };
            take_back(cx, an, mark, h, code, what)?;
            h.undone(cx, edit)?
        }
    };
    Ok(match next {
        Next::Stop(_) if verdict == Verdict::TakeBack && r.widens(round, hooks) => {
            h.widened(cx, round, r.widened, None);
            Step::Go(Vec::new())
        }
        Next::Stop(stop) => Step::End {
            stop,
            counted: true,
        },
        Next::Go => Step::Go(Vec::new()),
    })
}

#[cfg(test)]
mod tests {
    use super::RoundScore;

    fn score(wns_fs: i64, area_fp: i64) -> RoundScore {
        RoundScore { wns_fs, area_fp }
    }

    #[test]
    fn a_way_of_a_round_wins_by_its_worst_slack_and_then_by_its_area() {
        // The higher worst slack wins whatever the area.
        assert!(score(-10, 900).beats(&score(-11, 100), 0));
        assert!(!score(-11, 100).beats(&score(-10, 900), 0));
        // On the same worst slack the smaller area wins.
        assert!(score(-10, 100).beats(&score(-10, 101), 0));
        assert!(!score(-10, 101).beats(&score(-10, 100), 0));
        // Equal figures are no win: the round without the forms stays.
        assert!(!score(-10, 100).beats(&score(-10, 100), 0));
        // Inside the band two worst slacks are the same and the area decides.
        assert!(!score(-10, 900).beats(&score(-12, 100), 2));
        assert!(score(-12, 100).beats(&score(-10, 900), 2));
        assert!(score(-10, 900).beats(&score(-13, 100), 2));
    }
}
