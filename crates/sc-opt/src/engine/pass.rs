//! The step of the engine as a pass on a netlist.

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::id::LibCellId;
use craft_kernel::{Cx, Env, fail_in};
use sc_buffer::Sizes;
use sc_synth::DontUse;

use crate::codes::{STALL_REBUFFER, STALL_RULES_AGAIN, STALL_TAKEN_BACK, STALL_UNDO_FAILED};
use crate::engine::read::site_area;
use crate::hooks::{EngineFault, armed};
use crate::pass_placer::PlacerNotes;
use crate::setup::AREA_UNIT;
use crate::{OptBufferKnobs, OptKnobs, OptRepairTimingKnobs, usable_buffers};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_synth::NetlistSubject;
use sc_timing::path::TNS_SCALE;
use sc_timing::{PlacedRegions, Rules, Timing};

use super::legacy::{
    Changes, DECREASING_MAX, Search, SearchCfg, Stall, StopRule, band_of, exact_max, improves,
    shortest_period,
};
use super::report::StepReport;

/// What a run of the pass did: its report and the changes it made. Before a run, and for a run
/// that failed, it is the empty outcome of a step that did nothing.
#[derive(Clone, Debug, Default)]
pub struct Outcome {
    /// The rounds, the families and the figures.
    pub report: StepReport,
    /// What the step changed in the design.
    pub changes: Changes,
}

/// The pass that optimises the timing of a placed netlist: the legacy setup repair, then its
/// last gasp.
pub struct RepairSetup {
    /// The sizes of the cells.
    pub sizes: Sizes,
    /// The area of one core site in um^2.
    pub site_um2: f64,
    /// What steers the design-rule reads of the timer.
    pub rules: Rules,
    /// The buffers a split may insert.
    pub buffers: Vec<LibCellId>,
    /// Whether the changed cells are placed in each round.
    pub legalize: bool,
    /// The margin: the slack an endpoint is repaired to, in fs.
    pub margin_fs: i64,
    /// When a phase stops: its patience and its most passes.
    pub stop: StopRule,
    /// The band of the judgement in percent of the shortest clock period.
    pub wns_band_pct: f64,
    /// The passes in a row that do not improve an endpoint before it is left.
    pub stuck_passes: u32,
    /// How often the main phase goes back to a worst endpoint it left stuck.
    pub revisits: u32,
    /// How often in a row the main phase starts again at a worst endpoint it would leave stuck.
    pub retries: u32,
    /// The window of the worst slack in which the step works while the target is missed, in
    /// percent of the shortest clock period.
    pub crit_window_pct: f64,
    /// How often the step rebuffers where it stalled and starts again.
    pub stall_rounds: u32,
    /// The area bound per gain of that rebuffer.
    pub stall_area_bound: f64,
    /// The label of the commits and the prefix of the metrics.
    pub label: &'static str,
    /// The notes of the placer that an earlier step of the same command raised (once per
    /// command): set by a command that runs the pass a second time, from `StepReport::placer`
    /// of the first run.
    pub noted: PlacerNotes,
    /// The trial placement the pass reads in place of the committed one, and puts its new cells
    /// on (`legalize` off). The pass gives it back with those cells.
    pub overlay: Option<craft_db::PlacementOverlay>,
    /// The clock nets and the objects the constraints name, which no buffer removal touches.
    pub remove_guard: crate::remove::Guard,
    /// What the last run did.
    pub out: Outcome,
}

impl RepairSetup {
    /// The pass for the committed design of `cx` from the knobs `opt`, `opt.buffer`,
    /// `opt.repair_timing` and `synth.dont_use`: the sizes, the buffers a split may insert, the
    /// margin, the rules of the design-rule reads and the guard of the buffer removal (the clock
    /// network and the objects the constraints name stay, as for `remove_buffers` with every
    /// buffer). The timer is built once for the guard.
    ///
    /// # Errors
    /// The errors of the knobs, of `synth.dont_use`, of the buffer list, of the library and of
    /// the guard.
    pub fn from_knobs(
        cx: &mut Cx<'_>,
        legalize: bool,
        label: &'static str,
    ) -> Result<Self, Diagnostic> {
        Self::with_guard(cx, legalize, label, None)
    }

    /// [`RepairSetup::from_knobs`] for a command that runs the pass a second time: `guard` is
    /// the guard of the first run (`remove_guard`), so no second timer is built for it and its
    /// notes are raised once. Only for a command that added or removed no cell and changed no
    /// constraint between the two runs (the setup sizing resizes cells): the clock network and
    /// the objects the constraints name are then the same. The guard knows the buffers that
    /// were there before the first run: a buffer the first run inserted (its search, the rebuffer
    /// of a stall round or the design-rule repair of one) has no entry and is
    /// read as that run read it, also where a pattern of the constraints would name it.
    /// `None` builds the guard.
    ///
    /// # Errors
    /// Those of [`RepairSetup::from_knobs`].
    pub fn with_guard(
        cx: &mut Cx<'_>,
        legalize: bool,
        label: &'static str,
        guard: Option<crate::remove::Guard>,
    ) -> Result<Self, Diagnostic> {
        let ok = OptKnobs::from_values(&cx.env.knobs)?;
        let bk = OptBufferKnobs::from_values(&cx.env.knobs)?;
        let rk = OptRepairTimingKnobs::from_values(&cx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&cx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail_in(cx.env, diags, "reading synth.dont_use")),
        };
        let snap = cx.db.snapshot();
        let Some(libs) = snap.design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let site = site_area(libs, ": the area of a move is counted in sites")?;
        let buffers = match usable_buffers(libs, &ok.buffers, &dont_use) {
            Ok(ids) => ids,
            Err(diags) => return Err(fail_in(cx.env, diags, "choosing the buffers")),
        };
        let fallback = (ok.max_fanout > 0).then(|| {
            #[allow(clippy::cast_precision_loss, reason = "a limit")]
            let v = ok.max_fanout as f64;
            v
        });
        #[allow(clippy::cast_possible_truncation, reason = "a margin in fs")]
        let margin_fs = (rk.setup_margin * 1000.0).round() as i64;
        let remove_guard = if let Some(g) = guard {
            g
        } else {
            let all = crate::remove::candidates_of(
                &snap,
                crate::remove::Scope::All(&crate::remove::Guard::default()),
            )?;
            crate::remove_guard::guard(cx, &snap, libs, &all)?
        };
        Ok(RepairSetup {
            remove_guard,
            sizes: Sizes::new(libs, |n| dont_use.matches(n)),
            site_um2: site,
            rules: Rules {
                fanout_fallback: fallback,
                margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
            },
            buffers,
            legalize,
            margin_fs,
            // The range of both knobs starts at 1, so the magnitude is the value.
            stop: StopRule {
                patience: rk.patience.unsigned_abs(),
                max_passes: rk.max_passes.unsigned_abs(),
            },
            wns_band_pct: rk.wns_band_pct,
            // The ranges of both knobs start at 0 or 1 and end far below `u32::MAX`.
            stuck_passes: u32::try_from(rk.stuck_passes).unwrap_or(DECREASING_MAX),
            revisits: u32::try_from(rk.revisits).unwrap_or(0),
            retries: u32::try_from(rk.retries).unwrap_or(0),
            crit_window_pct: rk.crit_window_pct,
            stall_rounds: u32::try_from(rk.stall_rounds).unwrap_or(0),
            stall_area_bound: rk.stall_area_bound,
            label,
            noted: PlacerNotes::default(),
            overlay: None,
            out: Outcome::default(),
        })
    }

    /// The description of the pass. Its check is exempt: every edit keeps the function of what
    /// it changes (a cell of the same footprint, two pins of a symmetric function, a buffer, a
    /// removed buffer, a copy of a gate), and `run.self_check` runs the independent check of
    /// the edits that add or move pins.
    pub const META: PassMeta = PassMeta::new(
        "repair_setup",
        "Repair the setup slack of a placed netlist by the moves of the published search (unbuffer, Vt swap, size up, pin swap, buffer, clone, split), endpoint by endpoint",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&[
        "opt",
        "timing",
        "wire",
        "run.self_check",
        "synth",
        "map",
        "kernel.backend.sta",
    ])
    .with_codes(&[
        "OPT0004", "OPT0117", "OPT0119", "OPT0123", "OPT0125", "OPT0126", "OPT0144", "OPT0142",
        "OPT0143", "OPT0147", "OPT0242", "OPT0243", "OPT0255", "OPT0025", "OPT0026", "OPT0027", "OPT0044", "OPT0128", "OPT0129", "OPT0130", "OPT0135", "OPT0137", "OPT0138", "OPT0139", "OPT0170", "OPT0171", "OPT0172", "OPT0173", "OPT0148", "OPT0231", "OPT0149", "OPT0152", "OPT0153", "OPT0001", "OPT0002", "DB0225", "OPT0010",
        "OPT0011", "OPT0012", "OPT0013", "OPT0021", "OPT0022", "OPT0023", "OPT0028", "OPT0029",
        "OPT0030", "OPT0116", "OPT0094", "OPT0096", "OPT0097", "OPT0098", "OPT0090", "OPT0099",
        "OPT0100", "OPT0104", "OPT0105", "OPT0106", "OPT0107", "OPT0140", "OPT0145", "OPT0146",
        "TIM0108", "TIM0401", "APP1426", "KRN0002", "KRN0003",
    ])
    .with_phases(&[
        "repair", "read", "plan", "strip", "build", "sync", "rules", "edit", "update", "clamp", "verify",
    ])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "every edit keeps the function of what it changes and run.self_check checks each edit independently",
    });
}

impl Pass<NetlistSubject> for RepairSetup {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = Outcome::default();
        let check = sc_synth::self_check_on(&env.knobs)?;
        let live = env.live.clone();
        // The area at the start, read only when a stall step can run (a sum over the design).
        // A trial placement is never legalised: its cells are where the solver left them. The
        // rebuffer of the stall step reads the committed placement only, so a step on a trial
        // placement parks its stuck endpoint.
        let mut overlay = self.overlay.take();
        let trial = overlay.is_some();
        let legalize = self.legalize && !trial;
        let area0 = if self.stall_rounds > 0 && !legalize && !trial {
            crate::area::design_area(&subject.db_mut().snapshot())?
        } else {
            0.0
        };
        let mut left = self.stall_rounds;
        let mut acc: Option<Outcome> = None;
        let mut offset_fp = 0_i64;
        // The stall round that is open: its rebuffer ran and the search after it is next.
        let mut open: Option<StallRound> = None;
        loop {
            let stall = match left {
                0 => Stall::Park,
                _ if trial => Stall::Trial,
                _ if legalize && !armed(EngineFault::StallWhenPlaced) => Stall::Placed,
                _ => Stall::Exit,
            };
            let r = self.search(subject, env, (stall, legalize, check), &mut overlay, &live);
            // The figures of the state now, when the judge of a kept round read them: the
            // next round starts from them.
            let mut seen = None;
            let (report, changes) = match (r, open.take()) {
                (Ok(v), None) => v,
                (Ok(mut v), Some(round)) => match round.judge(self, subject, env, &mut v)? {
                    RoundEnd::Kept(next) => {
                        seen = Some(next);
                        v
                    }
                    // The round is gone: the step goes on from the state before it as it
                    // does with no rounds left, so the endpoints after the stuck one and the
                    // last gasp, which a search that ends for a stall round leaves out, still
                    // get their turn.
                    RoundEnd::TakenBack(kept) => {
                        // The rows of the next search count their area on top of the kept
                        // searches, the one before the round included.
                        offset_fp = kept.report.area_fp;
                        acc = Some(*kept);
                        left = 0;
                        continue;
                    }
                },
                (Err(e), round) => {
                    // What the round emitted shows where it failed.
                    if let Some(round) = round {
                        round.failed(subject, env);
                    }
                    return Err(e);
                }
            };
            let stalled = report.stalled;
            let end_fp = report.area_fp;
            let mut joined = match acc.take() {
                None => Outcome { report, changes },
                Some(a) => {
                    let area = crate::area::design_area(&subject.db_mut().snapshot())? - area0;
                    Outcome {
                        report: a.report.then(report, offset_fp),
                        changes: a.changes.then(changes, subject.db_mut(), area),
                    }
                }
            };
            let Some((pass, violating)) = stalled else {
                acc = Some(joined);
                break;
            };
            left -= 1;
            env.emit(Diagnostic::new(
                STALL_REBUFFER,
                format!(
                    "the main phase left the worst endpoint stuck at pass {pass} with {violating} \
                     endpoints below slack 0: the trees of the roots below slack 0 are \
                     rebuffered under the area bound {} and the repair starts again ({} of {} \
                     rounds left)",
                    self.stall_area_bound, left, self.stall_rounds
                ),
            ));
            // The rows of the next step count their area from its start: on top of this step
            // and of the rebuffer.
            let (round, added_fp) = self.open_round(subject, env, &mut joined, seen)?;
            offset_fp += end_fp + added_fp;
            acc = Some(joined);
            open = Some(round);
        }
        self.overlay = overlay;
        self.out = acc.unwrap_or_default();
        Ok(())
    }
}

/// The figures a stall round is judged by: those of the placed timer of the search at slack 0
/// and the design-rule violations of the design.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StallFigures {
    /// The worst slack at `TNS_SCALE`, none without a timed endpoint.
    wns: Option<i64>,
    /// The total negative slack at `TNS_SCALE`.
    tns: i64,
    /// The design-rule violations of the design.
    rules: u64,
}

impl StallFigures {
    /// Whether a stall round that leaves the state `now` is kept against this state before it:
    /// the timing is the same or better by the rule of the best state of a phase of the search
    /// ([`improves`]: a higher worst slack, or a higher total negative slack at an equal worst
    /// slack or one at most `band` below `top`, the highest worst slack the step had at the
    /// start or the end of a round), and the design has no more design-rule violations. No
    /// worst slack is above every slack.
    fn keeps(&self, now: &StallFigures, top: Option<i64>, band: i64) -> bool {
        self.timing_keeps(now, top, band) && now.rules <= self.rules
    }

    /// The timing part of [`StallFigures::keeps`].
    fn timing_keeps(&self, now: &StallFigures, top: Option<i64>, band: i64) -> bool {
        let band = if armed(EngineFault::StallNoBand) {
            0
        } else {
            band
        };
        // The total below the margin, the last figure of the best state of a phase, is not
        // read here: both states carry 0.
        let state = |j: &StallFigures| (j.wns, j.tns, 0);
        state(now) == state(self) || improves(state(now), state(self), top, band)
    }

    /// The figures for a message.
    fn text(&self) -> String {
        let ps = |v: i64| format!("{:.3}", TNS_SCALE.to_f64(v) + 0.0);
        format!(
            "worst slack {} ps, total negative slack {} ps, {} design-rule violations",
            self.wns.map_or_else(|| "none".to_owned(), ps),
            ps(self.tns),
            self.rules
        )
    }
}

/// What the judge made of a stall round.
enum RoundEnd {
    /// The round is kept, with the state after it for the judge of the next round.
    Kept(Judge),
    /// The round is taken back: the outcome of the step before it.
    TakenBack(Box<Outcome>),
}

/// What the judge of a stall round compares the state after the round with.
#[derive(Clone, Copy, Debug)]
struct Judge {
    /// The figures before the round.
    before: StallFigures,
    /// The highest worst slack the step had at the start or the end of a round, which the band
    /// hangs from: rounds in a row cannot each lose a band.
    top: Option<i64>,
    /// The band of the worst slack in fixed point (`opt.repair_timing.wns_band_pct` of the
    /// shortest clock period, [`band_of`]).
    band: i64,
}

impl Judge {
    /// The judge of the next round after a round that is kept with the figures `now`: the
    /// state before it is `now`, and the band hangs from the higher of `top` and the worst
    /// slack of `now`.
    fn after(self, now: StallFigures) -> Judge {
        Judge {
            before: now,
            top: Some(exact_max(self.top).max(exact_max(now.wns))),
            band: self.band,
        }
    }
}

/// A stall round that is not judged yet.
struct StallRound {
    /// The mark of the journal before the rebuffer of the round.
    mark: craft_kernel::Mark,
    /// The state before the round with the band of its judge.
    judge: Judge,
    /// The outcome of the step before the round.
    acc: Outcome,
    /// The events of the step before the round; those of the round are in `env` until it is
    /// judged.
    outer: craft_api::event::EventBuf,
}

impl StallRound {
    /// Puts the events of the round behind those before it, for a round that is kept or failed.
    fn show(self, env: &mut Env) -> craft_kernel::Mark {
        let inner = std::mem::replace(&mut env.events, self.outer);
        env.events.append(inner);
        self.mark
    }

    /// Ends a round whose step failed: its events show where, and its mark is released. The
    /// error of the step is the one reported, so that of the release is dropped.
    fn failed(self, subject: &mut NetlistSubject, env: &mut Env) {
        drop(self.keep(subject, env));
    }

    /// Judges the round at the end of its search with the outcome `v`, by the design rules and
    /// the band of the step `step`. The search of a round makes cells larger and moves sinks,
    /// which can put a net over a limit, so a round whose timing is kept and whose only fault
    /// is more design-rule violations gets the design-rule repair once (`OPT0255`,
    /// [`repair_rules`]) and is judged again; a round that repair does not mend is taken back
    /// with the figures of the first judgement. A round that is kept keeps its events and its
    /// mark is released. A round that is not kept is taken back to its mark with what it
    /// emitted, since its notes and rows describe a design that is no longer there
    /// (`OPT0242`). When the journal cannot take it back, the design still holds the round, so
    /// its events stay.
    fn judge(
        self,
        step: &RepairSetup,
        subject: &mut NetlistSubject,
        env: &mut Env,
        v: &mut (StepReport, Changes),
    ) -> Result<RoundEnd, Diagnostic> {
        let Judge { before, top, band } = self.judge;
        let first = stall_figures(step, subject, env, &v.0).and_then(|(now, _)| {
            let for_rules = before.timing_keeps(&now, top, band) && now.rules > before.rules;
            if !for_rules || armed(EngineFault::StallNoRulesRepair) {
                return Ok((now, None));
            }
            let second = repair_rules(step, subject, env, v, (&before, &now))?;
            // A repair that does not mend the round, or that costs it the timing the judge
            // keeps, leaves the first judgement: the message has the figures of the round
            // and those the repair left.
            let stays = before.keeps(&second, top, band);
            if stays || armed(EngineFault::StallSecondJudgementReplaces) {
                Ok((second, None))
            } else {
                Ok((now, Some(second)))
            }
        });
        let (now, repaired) = match first {
            Ok(r) => r,
            Err(e) => {
                self.failed(subject, env);
                return Err(e);
            }
        };
        if before.keeps(&now, top, band) || armed(EngineFault::KeepWorseStall) {
            let next = self.judge.after(now);
            self.keep(subject, env)?;
            return Ok(RoundEnd::Kept(next));
        }
        let StallRound {
            mark, acc, outer, ..
        } = self;
        let back = take_back(subject, env, mark);
        let inner = std::mem::replace(&mut env.events, outer);
        if let Err(e) = back {
            env.events.append(inner);
            return Err(e);
        }
        env.emit(Diagnostic::new(
            STALL_TAKEN_BACK,
            format!(
                "the rebuffer where the main phase stalled and the repair after it are taken \
                 back: {} before and {} after{}, with a band of the worst slack of {:.3} ps; \
                 the repair goes on from the state before them with no more such rounds",
                before.text(),
                now.text(),
                repaired.map_or_else(String::new, |r| format!(
                    " ({} after the design-rule repair of the whole design)",
                    r.text()
                )),
                TNS_SCALE.to_f64(band) + 0.0
            ),
        ));
        Ok(RoundEnd::TakenBack(Box::new(acc)))
    }

    /// Keeps the round: its events stay and its mark is released.
    fn keep(self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        let mark = self.show(env);
        let mut an = craft_kernel::take(env);
        let r = an.release(subject.db_mut(), mark, &mut []);
        craft_kernel::put_back(env, an, r)
    }
}

/// Takes the design back to `mark`, the state before a stall round.
fn take_back(
    subject: &mut NetlistSubject,
    env: &mut Env,
    mark: craft_kernel::Mark,
) -> Result<(), Diagnostic> {
    let mut an = craft_kernel::take(env);
    let r = an
        .back_to(subject.db_mut(), mark, &mut [])
        .map(|_| ())
        .map_err(|u| {
            Diagnostic::new(
                STALL_UNDO_FAILED,
                format!(
                    "the rebuffer where the setup repair stalled could not be taken back: {}",
                    u.message
                ),
            )
        });
    craft_kernel::put_back(env, an, r)
}

/// The design-rule repair of a stall round whose timing is kept and that has more design-rule
/// violations than the state before it (`before`, `now`): the pass `repair_design` with its own
/// knobs, never a second repair. Returns the figures after it, read by the timer of the search,
/// and joins the repair to the outcome `v` of the search of the round (its end figures, the
/// area of its rows, the cells it resized and the buffers it inserted), which only a round
/// that stays reports.
fn repair_rules(
    step: &RepairSetup,
    subject: &mut NetlistSubject,
    env: &mut Env,
    v: &mut (StepReport, Changes),
    (before, now): (&StallFigures, &StallFigures),
) -> Result<StallFigures, Diagnostic> {
    env.emit(Diagnostic::new(
        STALL_RULES_AGAIN,
        format!(
            "the rebuffer where the main phase stalled and the repair after it left the design \
             with {} design-rule violations, {} before: the design-rule repair runs",
            now.rules, before.rules
        ),
    ));
    let snap = subject.db_mut().snapshot();
    let area0 = crate::area::design_area(&snap)?;
    let e0 = snap.epoch;
    drop(snap);
    crate::restructure::repair_rules(subject, env, step.label)?;
    let mut an = craft_kernel::take(env);
    let r = (|| {
        let (key, _) = crate::restructure::timer_key(env)?;
        let db = subject.db_mut();
        let mut timing = an.lease::<Timing>(db, env, (), key)?;
        let r =
            PlacedRegions::new(&mut timing, db, step.rules, &env.job).and_then(|(mut view, _)| {
                let rules = view.all_rule_violations()?;
                let guard = view.timer()?.timing_ready(sc_timing::Scenario(0))?;
                Ok((guard.ready().slack_figures(0.0)?.0, rules))
            });
        an.give_back(db, timing);
        r
    })();
    let (fig, rules) = craft_kernel::put_back(env, an, r)?;
    let db = subject.db_mut();
    v.1.note_groups(db.history().iter().filter(|g| g.epoch > e0));
    let area = crate::area::design_area(&db.snapshot())?;
    v.0.area_fp += fixed_sites(area - area0, step.site_um2);
    v.0.end_fig = fig;
    Ok(StallFigures {
        wns: fig.wns,
        tns: fig.tns,
        rules,
    })
}

/// The figures a stall round is judged by, at the end of the search with the report `report`,
/// and the band of the worst slack of the step `step`: the end figures of the search and the
/// design-rule violations of the design under the rules of the step, read by the timer of the
/// search (one pass over the nets of the design per read; a round reads once at its end and,
/// when no round before it was kept, once at its start, and [`repair_rules`] once more after
/// its repair; small beside the search of the round).
fn stall_figures(
    step: &RepairSetup,
    subject: &mut NetlistSubject,
    env: &mut Env,
    report: &StepReport,
) -> Result<(StallFigures, i64), Diagnostic> {
    let mut an = craft_kernel::take(env);
    let r = (|| {
        let (key, _) = crate::restructure::timer_key(env)?;
        let db = subject.db_mut();
        let mut timing = an.lease::<Timing>(db, env, (), key)?;
        let r =
            PlacedRegions::new(&mut timing, db, step.rules, &env.job).and_then(|(mut view, _)| {
                let period = shortest_period(view.timer()?);
                Ok((view.all_rule_violations()?, period))
            });
        an.give_back(db, timing);
        r
    })();
    let (rules, period) = craft_kernel::put_back(env, an, r)?;
    let fig = StallFigures {
        wns: report.end_fig.wns,
        tns: report.end_fig.tns,
        rules,
    };
    Ok((fig, band_of(period, step.wns_band_pct)))
}

impl RepairSetup {
    /// One search of the step with what its main phase does at a stuck worst endpoint
    /// (`how`: the stall rule, whether the changed cells are placed, the self-check). The
    /// trial placement `overlay` goes in and comes back.
    fn search(
        &self,
        subject: &mut NetlistSubject,
        env: &mut Env,
        (stall, legalize, check): (Stall, bool, bool),
        overlay: &mut Option<craft_db::PlacementOverlay>,
        live: &craft_api::live::Live,
    ) -> Result<(StepReport, Changes), Diagnostic> {
        let mut an = craft_kernel::take(env);
        let cfg = SearchCfg {
            margin_fs: self.margin_fs,
            sizes: &self.sizes,
            site_um2: self.site_um2,
            rules: self.rules,
            buffers: &self.buffers,
            legalize,
            check,
            label: self.label,
            noted: self.noted,
            stop: self.stop,
            wns_band_pct: self.wns_band_pct,
            stuck_passes: self.stuck_passes,
            revisits: self.revisits,
            retries: self.retries,
            crit_window_pct: self.crit_window_pct,
            stall,
            remove_guard: &self.remove_guard,
        };
        let r = Search::new(subject.db_mut(), &mut an, env, cfg, overlay.take())
            .and_then(|search| search.run(live));
        if r.is_err() {
            an.fail();
        }
        env.analyses = an;
        let (report, changes, back) = r?;
        *overlay = back;
        Ok((report, changes))
    }

    /// Opens a stall round on the step with the outcome `acc` so far and runs its rebuffer:
    /// the state before it (`seen` when the judge of the round before just read it), the
    /// mark it is taken back to, and the trees of the roots below slack 0 under the area
    /// bound. The events of the round are held until it is judged; bound: the diagnostics of
    /// one rebuffer and one search. The cells the rebuffer resized and the buffers it inserted
    /// join the changes of `acc`; the next search reads the counts again (`Changes::then`).
    /// Returns the round and the area the rebuffer added in fixed point sites.
    fn open_round(
        &self,
        subject: &mut NetlistSubject,
        env: &mut Env,
        acc: &mut Outcome,
        seen: Option<Judge>,
    ) -> Result<(StallRound, i64), Diagnostic> {
        let judge = if let Some(j) = seen {
            j
        } else {
            let (before, band) = stall_figures(self, subject, env, &acc.report)?;
            Judge {
                before,
                top: before.wns,
                band,
            }
        };
        let mut an = craft_kernel::take(env);
        let mark = an.mark(subject.db_mut(), &mut []);
        env.analyses = an;
        let round = StallRound {
            mark,
            judge,
            acc: acc.clone(),
            outer: std::mem::take(&mut env.events),
        };
        match self.rebuffer(subject, env, acc) {
            Ok(added_fp) => Ok((round, added_fp)),
            Err(e) => {
                round.failed(subject, env);
                Err(e)
            }
        }
    }

    /// The rebuffer of a stall round. Returns the area it added in fixed point sites.
    fn rebuffer(
        &self,
        subject: &mut NetlistSubject,
        env: &mut Env,
        acc: &mut Outcome,
    ) -> Result<i64, Diagnostic> {
        let snap = subject.db_mut().snapshot();
        let before = crate::area::design_area(&snap)?;
        let e0 = snap.epoch;
        drop(snap);
        let mut cx = Cx {
            db: subject.db_mut(),
            env: &mut *env,
        };
        crate::buffering::rebuffer::run(&mut cx, self.label, true, Some(self.stall_area_bound))?;
        let db = subject.db_mut();
        acc.changes
            .note_groups(db.history().iter().filter(|g| g.epoch > e0));
        let after = crate::area::design_area(&db.snapshot())?;
        Ok(fixed_sites(after - before, self.site_um2))
    }
}

/// An area in um^2 in fixed point sites, as the rows count it.
pub(super) fn fixed_sites(um2: f64, site_um2: f64) -> i64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        reason = "an area of a design in fixed point sites"
    )]
    let v = (um2 / site_um2 * AREA_UNIT as f64).round() as i64;
    v
}

#[cfg(test)]
mod tests {
    use super::{Judge, StallFigures};

    fn fig(wns: Option<i64>, tns: i64, rules: u64) -> StallFigures {
        StallFigures { wns, tns, rules }
    }

    #[test]
    fn a_stall_round_is_kept_by_the_worst_slack_then_the_total_and_never_with_more_violations() {
        let before = fig(Some(-40), -900, 3);
        let keeps = |now: StallFigures| before.keeps(&now, before.wns, 0);
        // The same state, a higher worst slack whatever the total, a higher total at the same
        // worst slack, fewer violations, and a design with no endpoint below any slack.
        assert!(keeps(before));
        assert!(keeps(fig(Some(-39), -5000, 3)));
        assert!(keeps(fig(Some(-40), -899, 3)));
        assert!(keeps(fig(Some(-40), -900, 2)));
        assert!(keeps(fig(None, 0, 3)));
        // With no band: a lower worst slack whatever the total, a lower total at the same
        // worst slack, and one more violation with better timing.
        assert!(!keeps(fig(Some(-41), 0, 0)));
        assert!(!keeps(fig(Some(-40), -901, 3)));
        assert!(!keeps(fig(Some(-10), -100, 4)));
        assert!(!fig(None, 0, 0).keeps(&fig(Some(5), 0, 0), None, 0));
    }

    #[test]
    fn a_stall_round_that_loses_worst_slack_inside_the_band_is_kept_for_a_higher_total() {
        let before = fig(Some(-40), -900, 3);
        let keeps = |now: StallFigures, top: i64| before.keeps(&now, Some(top), 5);
        // At most the band below the worst slack before, with a higher total.
        assert!(keeps(fig(Some(-45), -899, 3), -40));
        assert!(keeps(fig(Some(-41), -100, 3), -40));
        // Inside the band the total decides: an equal or a lower one keeps no round.
        assert!(!keeps(fig(Some(-45), -900, 3), -40));
        assert!(!keeps(fig(Some(-41), -901, 3), -40));
        // Beyond the band no total keeps the round.
        assert!(!keeps(fig(Some(-46), 0, 3), -40));
        // The band hangs from the highest worst slack of the rounds, not from the state before
        // this round: a round before that lost 3 leaves this one 2.
        assert!(keeps(fig(Some(-42), -899, 3), -37));
        assert!(!keeps(fig(Some(-43), -899, 3), -37));
        // More design-rule violations keep no round, whatever the timing.
        assert!(!keeps(fig(Some(-41), -100, 4), -40));
    }

    #[test]
    fn the_band_of_the_next_round_hangs_from_the_highest_worst_slack_of_the_rounds() {
        let start = fig(Some(-40), -900, 0);
        let judge = Judge {
            before: start,
            top: start.wns,
            band: 5,
        };
        // A kept round that lost 3 inside the band: the state before the next round is its
        // end, and the band still hangs from -40, so the next round may lose 2 and not 3.
        let next = judge.after(fig(Some(-43), -800, 0));
        assert_eq!(
            (next.before.wns, next.top, next.band),
            (Some(-43), Some(-40), 5)
        );
        assert!(
            next.before
                .keeps(&fig(Some(-45), -700, 0), next.top, next.band)
        );
        assert!(
            !next
                .before
                .keeps(&fig(Some(-46), -700, 0), next.top, next.band)
        );
        // A kept round that raised the worst slack raises the top with it.
        let up = judge.after(fig(Some(-30), -800, 0));
        assert_eq!(up.top, Some(-30));
        // No worst slack is above every slack.
        assert_eq!(judge.after(fig(None, 0, 0)).top, Some(i64::MAX));
    }
}
