//! The runs of `bench corpus pnr --front` and `--min-search`: one run per front target (or per
//! step of the search), each to the measuring point (`front_def` and `front_grt`, see
//! `pnr::front_steps`), judged by `front::Judge`.
//!
//! The runs of a variant keep their folders `front<index>` (a search: `search<target>`) below
//! the variant's folder, never `t<threads>`, which are the thread folders of a flow run.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use super::super::front::{self, FrontPoint};
use super::super::grade;
use super::super::rtl_bench::{FrontTarget, Period, Variant, front_targets_complete};
use super::{Env, FrontMode, KEPT_FRONT_DEF, KEPT_SDC, Options, Row, Status, read, work_dir};
use crate::pulp::kit::Kit;
use crate::result_store;

/// What the judge of a front run needs.
pub(super) struct FrontCtx {
    pub judge: front::Judge,
    /// The cells of the libraries that have an output pin.
    pub outputs: BTreeSet<String>,
}

/// One run of a front: a variant at one of its targets.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct FrontRun {
    pub variant: String,
    /// The position of the target in the table of the variant; None for a run of `--front-at`.
    pub index: Option<u8>,
    pub period: Period,
    /// The folder of the run below the sweep folder: `<design>/front<index>`, or
    /// `<design>/front-at-<ps>`.
    pub dir: PathBuf,
}

impl FrontRun {
    /// The tag of the folder of the run.
    pub(super) fn tag(&self) -> String {
        self.index
            .map_or_else(|| front_at_tag(self.period.ps), front_tag)
    }
}

/// The tag of the folder of a run of `--front-at` at `ps`.
pub(super) fn front_at_tag(ps: u64) -> String {
    format!("front-at-{ps}")
}

/// The tag of the folder of run `index`.
pub(super) fn front_tag(index: u8) -> String {
    format!("front{index}")
}

/// Refuses the combinations that have no meaning for a front or a search.
///
/// # Errors
/// `--front` or `--min-search` with `--period-ps` (the periods are the targets), with
/// `--compare`, on another kit than sky130 or with another corpus.
pub(super) fn check_options(o: &Options) -> Result<()> {
    if o.front == FrontMode::FrontAt
        || !o.front_at.is_empty()
        || !o.arm.targets.is_empty()
        || o.margin == super::Margin::AllOut
    {
        check_front_at(o)?;
    }
    if !o.front.measures() {
        return Ok(());
    }
    // Stays code: the stored front periods (`pnr_relaxed_ps`, minima) are sky130 periods.
    if o.front == FrontMode::FrontAt {
        if o.kit != Kit::SKY130 || o.compare {
            bail!("--front-at runs on sky130, and does not combine with the thread-count check");
        }
        if o.stop_after.is_some() {
            bail!("--front-at stops at the measuring point itself");
        }
        return Ok(());
    }
    if o.period_ps.is_some() {
        bail!(
            "--front and --min-search take their periods from the table of the variant: --period-ps is refused"
        );
    }
    if o.compare {
        bail!("--front and --min-search do not combine with the thread-count check");
    }
    if o.kit != Kit::SKY130 {
        bail!(
            "--front and --min-search run on sky130: the periods of the table are sky130 periods"
        );
    }
    if o.stop_after.is_some() {
        bail!("--front and --min-search stop at the measuring point themselves");
    }
    Ok(())
}

/// The checks of `--front-at` that are about its own list and its conflicts.
fn check_front_at(o: &Options) -> Result<()> {
    if o.margin == super::Margin::AllOut {
        if o.front != FrontMode::FrontAt {
            bail!("--all-out is a margin for the points of --front-at");
        }
        if o.flow != super::Flow::Ours {
            bail!("--all-out is for our flow: the reference flow has no setup margin knob");
        }
        if o.extra_sets
            .iter()
            .any(|x| x.starts_with(super::SETUP_MARGIN_KNOB))
        {
            bail!(
                "--all-out sets {}: drop it from --set",
                super::SETUP_MARGIN_KNOB
            );
        }
    }
    if o.front != FrontMode::FrontAt {
        bail!("--front-at is refused with --front and --min-search");
    }
    if o.period_ps.is_some() {
        bail!("--front-at is refused with --period-ps: the periods are the list of --front-at");
    }
    if o.front_at.is_empty() && o.arm.targets.is_empty() {
        bail!("--front-at needs at least one period, or --target-set a set of them");
    }
    let mut seen = BTreeSet::new();
    for &ps in &o.front_at {
        if ps == 0 {
            bail!("--front-at: a target of 0 ps is no period");
        }
        if !seen.insert(ps) {
            bail!("--front-at: {ps} ps twice (the runs would share a folder)");
        }
    }
    Ok(())
}

/// The runs of the front of `variants` on `kit`: one per target, all of a variant after one
/// another by index.
///
/// # Errors
/// An option that does not combine with a front, or a variant without its periods (no minimum
/// period: run `--min-search` first).
pub(crate) fn front_runs(variants: &[Variant], kit: Kit, o: &Options) -> Result<Vec<FrontRun>> {
    check_options(o)?;
    let mut out = Vec::new();
    if o.front == FrontMode::FrontAt {
        for v in variants {
            let mut periods = o.front_at.clone();
            if !o.arm.targets.is_empty() {
                let base = v
                    .period_ps(Kit::SKY130, None)?
                    .map(|p| p.ps)
                    .with_context(|| format!("{} has no sky130 period for --target-set", v.id))?;
                periods.extend(o.arm.targets.iter().map(|t| t.target_ps(base)));
            }
            let mut seen = BTreeSet::new();
            for ps in periods {
                if !seen.insert(ps) {
                    bail!(
                        "{}: the target {ps} ps is listed twice (the runs would share a folder)",
                        v.id
                    );
                }
                out.push(FrontRun {
                    variant: v.id.clone(),
                    index: None,
                    period: Period {
                        ps,
                        source: format!("--front-at {ps}"),
                        in_sdc: true,
                    },
                    dir: PathBuf::from(&v.id).join(front_at_tag(ps)),
                });
            }
        }
        return Ok(out);
    }
    for v in variants {
        front_targets_complete(v, kit, o.flow)?;
        for FrontTarget { index, period } in crate::pulp::rtl_bench::front_targets(v, kit, o.flow)?
        {
            out.push(FrontRun {
                variant: v.id.clone(),
                index: Some(index),
                period,
                dir: PathBuf::from(&v.id).join(front_tag(index)),
            });
        }
    }
    Ok(out)
}

/// `v` with the sky130 period of `period` (the clock period every later function reads).
pub(super) fn at_period(v: &Variant, period: &Period) -> Variant {
    let mut v = v.clone();
    v.period_ps.insert(Kit::SKY130.id().to_string(), period.ps);
    v.period_source = Some(period.source.clone());
    v
}

/// The front point a judged row carries (`outputs.front`), if it has one.
pub(crate) fn point_of(row: &Row) -> Option<FrontPoint> {
    let f = row.outputs.get("front")?;
    Some(FrontPoint {
        period_ps: f.get("period_ps")?.as_u64()?,
        achieved_ps: f.get("achieved_ps").and_then(serde_json::Value::as_f64),
        area_um2: f.get("area_um2")?.as_f64()?,
        overflow: f.get("overflow").and_then(serde_json::Value::as_f64),
    })
}

/// Judges `def` under `sdc` at the target `period_ps` and gives the `front` output of a row:
/// the target, the achieved period (absent, with a note, when no endpoint is constrained), the
/// area without the clock-network cells and the hold buffers, their counts and the number of
/// paths read. Both flows are judged by this one function.
///
/// # Errors
/// The tool fails or its report or the DEF cannot be read.
pub(super) fn judge_value(
    ctx: &FrontCtx,
    areas: &crate::lib_cells::LibCells,
    work: &Path,
    (def, sdc): (&std::path::Path, &std::path::Path),
    period_ps: u64,
    overflow: Option<f64>,
    gate_unclocked: bool,
) -> Result<serde_json::Value> {
    let work = std::path::absolute(work)?;
    let (def, sdc) = (std::path::absolute(def)?, std::path::absolute(sdc)?);
    let judged = ctx.judge.run(&work, &def, &sdc, areas, gate_unclocked)?;
    let insts = front::def_instances(&read(&def)?, areas, &ctx.outputs)?;
    let excluded: BTreeSet<String> = judged
        .clock_cells
        .iter()
        .chain(&judged.hold_buffers)
        .cloned()
        .collect();
    #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
    let achieved = front::achieved_period_ps(period_ps as f64, &judged.paths);
    let mut o = serde_json::json!({
        "period_ps": period_ps,
        "area_um2": front::front_area_um2(&insts, &excluded),
        "clock_cells": judged.clock_cells.len(),
        "hold_buffers": judged.hold_buffers.len(),
        "paths": judged.paths.len(),
    });
    match achieved {
        Some(x) => o["achieved_ps"] = serde_json::json!(x),
        None => {
            o["note"] = serde_json::json!("no constrained endpoint: the achieved period is absent");
        }
    }
    #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
    let figures = front::setup_figures(period_ps as f64, &judged.paths);
    // A figure the judge could not give is named in `notes`, never left out without a word.
    let mut notes = judged.notes.clone();
    if let Some(f) = figures {
        o["wns_ps"] = serde_json::json!(f.wns_ps);
        o["tns_ps"] = serde_json::json!(f.tns_ps);
        o["violators"] = serde_json::json!(f.violators);
    } else {
        notes.push(
            "no constrained setup path: the worst slack, the total negative slack and the violators are absent"
                .to_owned(),
        );
    }
    if let Some([slew, cap, fanout]) = judged.drv {
        o["slew_violations"] = serde_json::json!(slew);
        o["cap_violations"] = serde_json::json!(cap);
        o["fanout_violations"] = serde_json::json!(fanout);
    } else if !notes.iter().any(|n| n.starts_with("the violation counts")) {
        notes.push("the judge printed no violation counts".to_owned());
    }
    if let Some(w) = judged.power_w {
        o["power_w"] = serde_json::json!(w);
        o["power_activity"] = serde_json::json!(front::POWER_ACTIVITY);
    } else if !notes.iter().any(|n| n.starts_with("report_power")) {
        notes.push("the power report has no Total line".to_owned());
    }
    if !gate_unclocked {
        o["unclocked_pins"] = serde_json::json!(judged.unclocked_pins);
        if judged.unclocked_pins > 0 {
            let n = format!(
                "{} unclocked register/latch pins under the constraint file as it is: both flows read the same netlist clocking, so the paths of those registers are untimed on both sides",
                judged.unclocked_pins
            );
            println!("note: {n}");
            notes.push(n);
        }
    }
    if !notes.is_empty() {
        o["notes"] = serde_json::json!(notes);
    }
    if let Some(x) = overflow {
        o["overflow"] = serde_json::json!(x);
    }
    Ok(o)
}

/// The output of a row of ORFS that holds the clock section of the judge: the tree of the stage
/// `4_1_cts`, before any repair.
pub(crate) const CLOCK_OUTPUT: &str = "clock_tree";
/// The output of a row of ORFS that started from a run of our flow: the clock section of the same
/// judge for our tree (`post-cts.def`), before any repair.
pub(crate) const OURS_CLOCK_OUTPUT: &str = "ours_clock_tree";

/// Judges the clock tree of `def` under `sdc` (the one judge, propagated clocks, the placement
/// parasitics) and gives the `clock_tree` output of a row: per clock the register clock pins,
/// the smallest, median and largest latency, the setup skew of `report_clock_skew` (left out
/// when the report has no line for the clock) and the worst slew at the pins, all in ps; then the
/// worst slew of every clock, the clock buffers and their area.
///
/// # Errors
/// The tool fails or its report or the DEF cannot be read. `name` names the script and the log in
/// `work`.
pub(super) fn judge_clock(
    ctx: &FrontCtx,
    areas: &crate::lib_cells::LibCells,
    work: &Path,
    def: &std::path::Path,
    sdc: &std::path::Path,
    name: &str,
) -> Result<serde_json::Value> {
    let work = std::path::absolute(work)?;
    let (def, sdc) = (std::path::absolute(def)?, std::path::absolute(sdc)?);
    let (_, log) = crate::pulp::openroad::openroad(
        &ctx.judge.openroad,
        &work,
        name,
        &ctx.judge.clock_script(&def, &sdc),
    )?;
    let judged = front::parse_clock_output(&log, areas)?;
    let insts = front::def_instances(&read(&def)?, areas, &ctx.outputs)?;
    Ok(clock_value(&judged, &insts))
}

/// The `clock_tree` output of a judged clock section: see [`judge_clock`].
pub(super) fn clock_value(
    judged: &front::ClockJudged,
    insts: &[front::InstArea],
) -> serde_json::Value {
    let clocks: Vec<serde_json::Value> = judged
        .clocks
        .iter()
        .map(|c| {
            let mut o = serde_json::json!({"clock": c.name, "sinks": c.sinks});
            for (key, v) in [
                ("latency_min_ps", c.min_ps),
                ("latency_median_ps", c.median_ps),
                ("latency_max_ps", c.max_ps),
                ("worst_slew_ps", c.worst_slew_ps),
                ("skew_ps", c.skew_ps),
            ] {
                if let Some(v) = v {
                    o[key] = serde_json::json!(v);
                }
            }
            o
        })
        .collect();
    let area: f64 = insts
        .iter()
        .filter(|i| judged.clock_cells.contains(&i.name))
        .map(|i| i.area_um2)
        .sum();
    let slew = judged
        .clocks
        .iter()
        .filter_map(|c| c.worst_slew_ps)
        .reduce(f64::max);
    let mut o = serde_json::json!({
        "clocks": clocks,
        "buffers": judged.clock_cells.len(),
        "buffer_area_um2": area,
    });
    if let Some(s) = slew {
        o["worst_slew_ps"] = serde_json::json!(s);
    }
    o
}

/// Judges the measuring-point DEF of a finished run of `v` at `period_ps` and puts the point in
/// `row.outputs["front"]`. A row that did not finish keeps its failure and gets no point; a DEF
/// that cannot be judged fails the row at the step `front_judge`, with the reason.
pub(super) fn judge_row(env: &Env, v: &Variant, row: &mut Row, period_ps: u64) {
    let (Some(ctx), true) = (env.front, row.status == Status::Ok) else {
        return;
    };
    let work = work_dir(env, &v.id);
    // A variant with memory macros: the views of the run are cells of the design for the judge.
    let own = match macro_judge(env, &v.id, &work) {
        Ok(j) => j,
        Err(e) => {
            row.status = Status::Error;
            row.failed_step = Some("front_judge".to_owned());
            row.first_error = Some(format!("{e:#}"));
            return;
        }
    };
    let (ctx, areas) = own.as_ref().map_or((ctx, env.areas), |(c, a)| (c, a));
    let res = judge_value(
        ctx,
        areas,
        &work,
        (&work.join(KEPT_FRONT_DEF), &work.join(KEPT_SDC)),
        period_ps,
        row.route.as_ref().map(|r| r.overflow_um),
        true,
    );
    match res {
        Ok(o) => {
            row.outputs.insert("front".to_owned(), o);
        }
        Err(e) => {
            row.status = Status::Error;
            row.failed_step = Some("front_judge".to_owned());
            row.first_error = Some(format!("{e:#}"));
        }
    }
}

/// The judge of variant `id` with the views that its run wrote into `work/views` (`prepare`);
/// none for a variant without views.
fn macro_judge(
    env: &Env,
    id: &str,
    work: &Path,
) -> Result<Option<(FrontCtx, crate::lib_cells::LibCells)>> {
    let views = crate::pulp::macros::MacroData::builtin()?.view_files(id, &work.join("views"));
    if views.is_empty() {
        return Ok(None);
    }
    variant_judge(env.o.kit, env.libertys, &views).map(Some)
}

/// One run of a search: its row and the point it judged.
pub(super) struct SearchRun {
    pub row: Row,
    /// None: the run gave no point (it failed before the measuring point, or no endpoint is
    /// constrained); the row says why.
    pub point: Option<FrontPoint>,
}

/// A finished search of the minimum period of one variant.
pub(crate) struct Search {
    pub rows: Vec<Row>,
    /// `(target ps, met)` in run order.
    pub history: Vec<(u64, bool)>,
    pub points: Vec<FrontPoint>,
    /// Why the search did not end on its own rule: a run without a point, or more than
    /// [`front::MAX_SEARCH_RUNS`] runs. A search with an error has no recorded minimum.
    pub error: Option<String>,
}

impl Search {
    /// The minimum period: the smallest target met.
    pub(crate) fn min(&self) -> Option<u64> {
        front::min_met(&self.history)
    }

    /// The best achieved period over all runs: the target of the run and the period it
    /// achieved. The first run wins a tie.
    pub(crate) fn best(&self) -> Option<(u64, f64)> {
        let mut best: Option<(u64, f64)> = None;
        for ((t, _), p) in self.history.iter().zip(&self.points) {
            if let Some(x) = p.achieved_ps
                && best.is_none_or(|b| x < b.1)
            {
                best = Some((*t, x));
            }
        }
        best
    }

    /// The best achieved period in whole ps, rounded up: a period the flow reached.
    pub(crate) fn best_ps(&self) -> Option<u64> {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a period in ps is far below 2^52"
        )]
        self.best().map(|b| b.1.ceil() as u64)
    }

    /// The text of the search: each run, the minimum and the non-monotone pairs.
    pub(crate) fn report(&self, variant: &str) -> String {
        use std::fmt::Write as _;
        let mut s = format!("{variant}: search of the minimum period\n");
        for (p, (t, met)) in self.points.iter().zip(&self.history) {
            let _ = writeln!(
                s,
                "  target {t} ps: {} (achieved {} ps, area {:.1} um2)",
                if *met { "met" } else { "missed" },
                p.achieved_ps.map_or("-".to_owned(), |x| format!("{x:.1}")),
                p.area_um2
            );
        }
        for (m, x) in front::non_monotone(&self.history) {
            let _ = writeln!(
                s,
                "  non-monotone: {m} ps was met and {x} ps was missed (both runs are kept)"
            );
        }
        let _ = match (self.min(), &self.error) {
            (_, Some(e)) => writeln!(s, "  stopped without a result: {e}"),
            (Some(m), None) => writeln!(s, "  minimum period: {m} ps"),
            (None, None) => writeln!(s, "  minimum period: none met"),
        };
        if let Some((t, x)) = self.best() {
            let _ = writeln!(s, "  best achieved period: {x:.1} ps (target {t} ps)");
        }
        s
    }
}

/// Searches the minimum period: runs `run(target)` from `start`, stepping and bisecting by
/// [`front::next_search_target`]. A run that gives no point, a repeated target or more than
/// [`front::MAX_SEARCH_RUNS`] runs end the search with its `error`, and the rows of the runs so
/// far are kept; a target is never guessed. When the minimum has converged, at most
/// [`front::BEST_EXTRA_RUNS`] more runs look for the best achieved period (see
/// [`search_min_capped`]).
pub(super) fn search_min(start: u64, run: impl FnMut(u64) -> SearchRun) -> Search {
    search_min_capped(start, front::MAX_SEARCH_RUNS, front::BEST_EXTRA_RUNS, run)
}

/// [`search_min`] with `cap` runs at most: the search that converges on its last run is done, one
/// that needs another run is an error.
///
/// Once the minimum has converged (the smallest met target is known), up to `extra` more runs
/// look for the best achieved period, which can lie below it: the flow is not monotone in the
/// target, and the first miss does not end what it can reach. Each extra run is at
/// [`front::best_probe_target`] of the best achieved period so far; the search ends when a run
/// gains less than [`front::BEST_GAIN`] of that best, when a run gives no point (the minimum
/// stays valid, the row says why), when the target was run already or after `extra` runs. The
/// extra runs are in the history, so a met target below the minimum becomes the minimum.
pub(super) fn search_min_capped(
    start: u64,
    cap: usize,
    extra: usize,
    mut run: impl FnMut(u64) -> SearchRun,
) -> Search {
    let mut s = Search {
        rows: Vec::new(),
        history: Vec::new(),
        points: Vec::new(),
        error: None,
    };
    let mut target = start;
    loop {
        let r = run(target);
        s.rows.push(r.row);
        let Some(point) = r.point else {
            s.error = Some(format!(
                "target {target} ps gave no point (the row of the run says why)"
            ));
            return s;
        };
        let Some(x) = point.achieved_ps else {
            s.error = Some(format!(
                "target {target} ps: no constrained endpoint, the minimum period is undefined"
            ));
            return s;
        };
        #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
        let met = x <= target as f64 + 1e-6;
        s.history.push((target, met));
        s.points.push(point);
        match front::next_search_target(&s.history) {
            None => {
                if s.min().is_some() {
                    best_search(&mut s, extra, &mut run);
                }
                return s;
            }
            Some(_) if s.history.len() >= cap => {
                s.error = Some(format!("no convergence within {cap} runs"));
                return s;
            }
            Some(t) if s.history.iter().any(|h| h.0 == t) => {
                s.error = Some(format!("target {t} ps was run already"));
                return s;
            }
            Some(t) => target = t,
        }
    }
}

/// The extra runs of [`search_min_capped`] for the best achieved period.
fn best_search(s: &mut Search, extra: usize, run: &mut impl FnMut(u64) -> SearchRun) {
    for _ in 0..extra {
        let Some((_, best)) = s.best() else { return };
        let target = front::best_probe_target(best);
        if target == 0 || s.history.iter().any(|h| h.0 == target) {
            return;
        }
        let r = run(target);
        s.rows.push(r.row);
        let Some(point) = r.point else { return };
        let Some(x) = point.achieved_ps else { return };
        #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
        let met = x <= target as f64 + 1e-6;
        s.history.push((target, met));
        s.points.push(point);
        if x >= best * (1.0 - front::BEST_GAIN) {
            return;
        }
    }
}

/// The source text of the best achieved period: when, what and how it was found.
pub(super) fn best_source(
    commit: &str,
    stamp: &str,
    start: u64,
    s: &Search,
    flow: &str,
) -> Option<String> {
    let (t, x) = s.best()?;
    Some(format!(
        "{stamp}, {commit}: smallest achieved period of the {flow} search from {start} ps ({x:.1} ps at target {t} ps; {} runs, the first miss does not end the search: up to {} runs below the minimum follow while each gains 1 percent), the judge reads our SDC at each target with ideal clocks",
        s.history.len(),
        front::BEST_EXTRA_RUNS
    ))
}

/// The source text of a minimum period: when, what and how it was found.
pub(super) fn search_source(
    commit: &str,
    stamp: &str,
    start: u64,
    s: &Search,
    flow: &str,
) -> String {
    let runs: Vec<String> = s
        .history
        .iter()
        .map(|(t, m)| format!("{t}{}", if *m { "+" } else { "-" }))
        .collect();
    format!(
        "{stamp}, {commit}: smallest met target of the {flow} search from {start} ps (runs {}; + met, - missed), the judge reads our SDC at each target with ideal clocks",
        runs.join(" ")
    )
}

/// Runs one search of the variant `v` of our flow: each target is one run to the measuring
/// point in the folder `search<target>`.
pub(super) fn search_ours(env: &Env, v: &Variant, start: &Period) -> Search {
    search_min(start.ps, |t| {
        let tag = format!("search{t}");
        let e = Env {
            tag: Some(&tag),
            ..*env
        };
        let period = Period {
            ps: t,
            source: format!("the search of the minimum period, target {t} ps"),
            in_sdc: true,
        };
        let v = at_period(v, &period);
        let mut row = super::run_variant(&e, &v);
        judge_row(&e, &v, &mut row, t);
        let point = point_of(&row);
        SearchRun { row, point }
    })
}

/// What one job of a sweep runs.
pub(super) enum Item {
    /// A variant at its manifest period, the whole flow.
    Plain(Variant),
    /// A variant at one front target.
    Front(Variant, FrontRun),
    /// The search of the minimum period of a variant, from its relaxed period.
    Search(Variant, Period),
}

/// What one job of a sweep gave.
pub(super) struct Done {
    pub rows: Vec<Row>,
    pub search: Option<SearchDone>,
}

/// A search of one variant, or the reason it stopped.
pub(crate) struct SearchDone {
    pub variant: String,
    pub start: u64,
    pub result: std::result::Result<Search, String>,
}

/// The jobs of a sweep of `variants`.
///
/// # Errors
/// A front without its periods, or a search of a variant without its relaxed period.
pub(super) fn items(variants: &[Variant], o: &Options) -> Result<Vec<Item>> {
    match o.front {
        FrontMode::Off => Ok(variants.iter().cloned().map(Item::Plain).collect()),
        FrontMode::Front | FrontMode::FrontAt => Ok(front_runs(variants, o.kit, o)?
            .into_iter()
            .filter_map(|r| {
                let v = variants.iter().find(|v| v.id == r.variant)?;
                Some(Item::Front(at_period(v, &r.period), r))
            })
            .collect()),
        FrontMode::MinSearch => variants
            .iter()
            .map(|v| {
                let start = v.pnr_relaxed(o.kit)?;
                Ok(Item::Search(v.clone(), start))
            })
            .collect(),
    }
}

/// Runs one job of a sweep.
pub(super) fn run_item(env: &Env, item: &Item) -> Done {
    match item {
        Item::Plain(v) => Done {
            rows: vec![super::run_variant(env, v)],
            search: None,
        },
        Item::Front(v, r) => {
            let tag = r.tag();
            let e = Env {
                tag: Some(&tag),
                ..*env
            };
            let mut row = super::run_variant(&e, v);
            row.front_index = r.index;
            row.setup_margin_ps = (e.o.margin == super::Margin::AllOut)
                .then(|| super::all_out_margin_ps(r.period.ps));
            judge_row(&e, v, &mut row, r.period.ps);
            Done {
                rows: vec![row],
                search: None,
            }
        }
        Item::Search(v, start) => {
            let mut s = search_ours(env, v, start);
            Done {
                rows: std::mem::take(&mut s.rows),
                search: Some(SearchDone {
                    variant: v.id.clone(),
                    start: start.ps,
                    result: Ok(s),
                }),
            }
        }
    }
}

/// The lines of the runs of `--front-at`, one per row: variant, target, met or missed, achieved
/// period and area, or why the run has no result.
pub(super) fn front_at_report(rows: &[Row]) -> String {
    use std::fmt::Write as _;
    let mut s = String::new();
    for r in rows {
        let name = &r.design_id;
        let Some(p) = point_of(r) else {
            let _ = writeln!(
                s,
                "{name}: no result ({} at `{}`: {})",
                r.status.as_str(),
                r.failed_step.as_deref().unwrap_or("-"),
                r.first_error.as_deref().unwrap_or("-")
            );
            continue;
        };
        #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
        let verdict = match p.achieved_ps {
            Some(x) if x <= p.period_ps as f64 + 1e-6 => "met",
            Some(_) => "missed",
            None => "not timed",
        };
        let margin = r
            .setup_margin_ps
            .map_or(String::new(), |m| format!(", margin {m} ps"));
        let _ = writeln!(
            s,
            "{name}: target {} ps {verdict}, achieved {} ps, area {:.1} um2{margin}",
            p.period_ps,
            p.achieved_ps.map_or("-".to_owned(), |x| format!("{x:.1}")),
            p.area_um2
        );
    }
    s
}

/// The rows of the jobs, in job order, and their searches.
pub(super) fn split(done: Vec<Done>) -> (Vec<Row>, Vec<SearchDone>) {
    let mut rows = Vec::new();
    let mut searches = Vec::new();
    for d in done {
        rows.extend(d.rows);
        searches.extend(d.search);
    }
    (rows, searches)
}

/// The judge of a front run: `OpenROAD` and the files of the kit.
///
/// # Errors
/// `SC_ORFS` or `SC_OPENROAD` is not set (run inside `nix develop .#ref`), or a Liberty file does
/// not read.
pub(super) fn context(kit: Kit, libertys: &[PathBuf]) -> Result<FrontCtx> {
    variant_context(kit, libertys, &[])
}

/// The judge of one variant: [`context`] with the views of its memory macros, `(LEF, Liberty)`
/// each. The LEF files follow those of the platform and the Liberty files those of the kit, so
/// a macro is a cell of the design for the judge, and its area and output pins count. The one
/// definition for both flows.
///
/// # Errors
/// As [`context`].
pub(super) fn variant_context(
    kit: Kit,
    libertys: &[PathBuf],
    views: &[(PathBuf, PathBuf)],
) -> Result<FrontCtx> {
    let openroad = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
    let orfs = std::env::var_os("SC_ORFS")
        .map(PathBuf::from)
        .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
    let (platform, lefs) = kit.platform_files()?;
    let pdir = orfs.join("flow/platforms").join(platform);
    let (files, outputs) = judge_files(&pdir, &lefs, libertys, views)?;
    Ok(FrontCtx {
        judge: front::Judge { openroad, files },
        outputs,
    })
}

/// The files of the judge: the LEF files of the platform in `pdir` and then those of the views,
/// the Liberty files of the kit and then those of the views, and the output pins of all the
/// Liberty files.
fn judge_files<S: AsRef<Path>>(
    pdir: &Path,
    platform_lefs: &[S],
    libertys: &[PathBuf],
    views: &[(PathBuf, PathBuf)],
) -> Result<(crate::pulp::openroad::OrFiles, BTreeSet<String>)> {
    let mut all_libs = libertys.to_vec();
    all_libs.extend(views.iter().map(|v| v.1.clone()));
    let outputs = front::liberty_files_outputs(&all_libs)?;
    Ok((
        crate::pulp::openroad::OrFiles {
            lefs: platform_lefs
                .iter()
                .map(|l| pdir.join(l))
                .chain(views.iter().map(|v| v.0.clone()))
                .collect(),
            libertys: all_libs,
            set_rc: pdir.join("setRC.tcl"),
        },
        outputs,
    ))
}

/// The judge and the cell areas of one variant: [`variant_context`] and the cell areas of the
/// Liberty files of the kit and of the views. The one definition for both flows (`--flow orfs`
/// and our own `--front`).
///
/// # Errors
/// As [`variant_context`], or a Liberty file does not read.
pub(super) fn variant_judge(
    kit: Kit,
    libertys: &[PathBuf],
    views: &[(PathBuf, PathBuf)],
) -> Result<(FrontCtx, crate::lib_cells::LibCells)> {
    let ctx = variant_context(kit, libertys, views)?;
    let mut all = libertys.to_vec();
    all.extend(views.iter().map(|v| v.1.clone()));
    Ok((ctx, crate::lib_cells::liberty_files_cells(&all)?))
}

/// The periods table, relative to the workspace root.
const PERIODS: &str = "bench/corpus/rtl-bench-periods.toml";

/// Prints the searches and, with `--record`, writes their minimum periods into the periods
/// table (`sky130_min_ps` for our flow, `orfs_min_ps` for ORFS), each with its source. The
/// manifest (`bench corpus manifest`) takes them from there.
///
/// # Errors
/// A search that stopped without a result.
#[allow(
    clippy::disallowed_methods,
    reason = "the stamp of a result file names when it ran; no result reads it"
)]
pub(super) fn finish_searches(
    root: &std::path::Path,
    o: &Options,
    searches: &[SearchDone],
    commit: &str,
) -> Result<()> {
    if searches.is_empty() {
        return Ok(());
    }
    let key = if o.flow == super::Flow::Orfs {
        "orfs_min_ps"
    } else {
        "sky130_min_ps"
    };
    let stamp = {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        super::utc_stamp(secs)
    };
    let mut table = std::fs::read_to_string(root.join(PERIODS))
        .with_context(|| format!("cannot read {PERIODS}"))?;
    let mut failed = Vec::new();
    let mut recorded = 0;
    for d in searches {
        match &d.result {
            Ok(s) => {
                print!("{}", s.report(&d.variant));
                if let Some(e) = &s.error {
                    failed.push(format!("{}: {e}", d.variant));
                } else if let Some(min) = s.min() {
                    let flow = if o.flow == super::Flow::Orfs {
                        "ORFS"
                    } else {
                        "our-flow"
                    };
                    let src = search_source(commit, &stamp, d.start, s, flow);
                    // A table the periods parser refuses is not written; that variant is
                    // named, and the others are still recorded.
                    let best_key = if o.flow == super::Flow::Orfs {
                        "orfs_best_ps"
                    } else {
                        "sky130_best_ps"
                    };
                    let best = s
                        .best_ps()
                        .zip(best_source(commit, &stamp, d.start, s, flow));
                    match front::set_min_period(&table, &d.variant, key, min, &src)
                        .and_then(|t| match &best {
                            Some((ps, bs)) => {
                                front::set_best_period(&t, &d.variant, best_key, *ps, bs)
                            }
                            None => Ok(t),
                        })
                        .and_then(|t| {
                            crate::pulp::rtl_bench::Periods::parse(&t)?;
                            Ok(t)
                        }) {
                        Ok(t) => {
                            table = t;
                            recorded += 1;
                        }
                        Err(e) => failed.push(format!("{}: not recorded: {e:#}", d.variant)),
                    }
                } else {
                    failed.push(format!("{}: no target was met", d.variant));
                }
            }
            Err(e) => failed.push(format!("{}: {e}", d.variant)),
        }
    }
    if o.record && recorded > 0 {
        std::fs::write(root.join(PERIODS), table)?;
        println!(
            "wrote the minimum periods to {PERIODS}; run `cargo xtask bench corpus manifest` and rebuild before `--front`"
        );
    } else if !o.record {
        println!("not recorded: the minimum periods are written to {PERIODS} with --record");
    }
    if !failed.is_empty() {
        bail!("the search failed: {}", failed.join("; "));
    }
    Ok(())
}

/// The newest result file of `target` below any of `dirs`: by the stamp the file name starts
/// with, whichever folder holds it.
fn newest_across(dirs: &[PathBuf], target: &str) -> Option<PathBuf> {
    dirs.iter()
        .flat_map(|d| result_store::runs_in(&d.join(target)))
        .max_by_key(result_store::Run::name)
        .map(|r| r.path)
}

/// The front points of the newest sweep of a target.
struct Points {
    file: PathBuf,
    commit: String,
    dirty: bool,
    by_design: std::collections::BTreeMap<String, Vec<(u8, FrontPoint)>>,
}

/// The front points of the newest sweep of `target`, by design, in index order. The newest file
/// of the recorded results and of the scratch folder counts, by its stamp.
fn newest_points(root: &std::path::Path, target: &str) -> Result<Points> {
    let dirs = [
        root.join(crate::pulp::set::RESULTS_DIR),
        root.join(crate::pulp::set::SCRATCH_DIR),
    ];
    let file = newest_across(&dirs, target).with_context(|| {
        format!("no result file of {target}: run `bench corpus pnr --front` first")
    })?;
    let sweep = super::Sweep::parse(&result_store::read_any(&file)?)
        .with_context(|| format!("reading {}", file.display()))?;
    let mut out: std::collections::BTreeMap<String, Vec<(u8, FrontPoint)>> =
        std::collections::BTreeMap::new();
    for r in &sweep.rows {
        let Some(i) = r.front_index else {
            continue;
        };
        let Some(p) = point_of(r) else {
            bail!(
                "{}: front point {i} has no result ({} at `{}`: {}); the front is refused, not computed without it",
                r.design_id,
                r.status.as_str(),
                r.failed_step.as_deref().unwrap_or("-"),
                r.first_error.as_deref().unwrap_or("-")
            );
        };
        out.entry(r.design_id.clone()).or_default().push((i, p));
    }
    for v in out.values_mut() {
        v.sort_by_key(|x| x.0);
    }
    if out.is_empty() {
        bail!(
            "{} has no front rows: it is not a sweep of `--front`",
            file.display()
        );
    }
    Ok(Points {
        file,
        commit: sweep.siliconcraft_commit,
        dirty: sweep.siliconcraft_dirty,
        by_design: out,
    })
}

/// The newest stored front of `design` in `dir`, if there is one that reads.
fn newest_stored(dir: &std::path::Path, design: &str) -> Option<front::StoredFront> {
    let suffix = format!("-{design}.json");
    let mut files: Vec<result_store::Run> = result_store::runs_in(dir)
        .into_iter()
        .filter(|r| r.name().ends_with(&suffix))
        .collect();
    files.sort_by_key(result_store::Run::name);
    serde_json::from_str(&result_store::read_any(&files.pop()?.path).ok()?).ok()
}

/// `--front-summary`: per design, the points of both flows from their newest sweeps, the
/// hypervolume ratio, the area at the ORFS period, the period at the ORFS area and the minimum
/// periods of both flows from the stored searches. With `--record` each front is stored as
/// `bench/results/corpus/front-<kit>/<stamp>-<design>.json`.
///
/// # Errors
/// A design with a missing point on either side, or no sweep of a flow.
#[allow(
    clippy::disallowed_methods,
    reason = "the stamp of a result file names when it ran; no result reads it"
)]
pub(crate) fn summary(root: &std::path::Path, o: &Options, args: &GradeArgs) -> Result<()> {
    if o.front == FrontMode::FrontAt || args.change.is_some() {
        return grade_summary(root, o, args);
    }
    if args.control.is_some() {
        bail!("--control compares a grade: it needs --front-at or --change");
    }
    let kit = o.kit.id();
    let front_mode = FrontMode::Front;
    let ours_pts = newest_points(
        root,
        super::target_for(super::Flow::Ours, o.kit, front_mode),
    )?;
    let orfs_pts = newest_points(
        root,
        super::target_for(super::Flow::Orfs, o.kit, front_mode),
    )?;
    for (name, p) in [("ours", &ours_pts), ("orfs", &orfs_pts)] {
        println!("{name}: {} (commit {})", p.file.display(), p.commit);
    }
    if o.record && (ours_pts.dirty || orfs_pts.dirty) {
        bail!("a front is stored only from sweeps of a clean tree");
    }
    let commit = if ours_pts.commit == orfs_pts.commit {
        ours_pts.commit.clone()
    } else {
        format!("ours {}, orfs {}", ours_pts.commit, orfs_pts.commit)
    };
    let (ours, orfs) = (ours_pts.by_design, orfs_pts.by_design);
    let periods = crate::pulp::rtl_bench::Periods::builtin()?;
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let stamp = super::utc_stamp(secs);
    if o.record {
        crate::benchmarks::require_recordable(root)?;
    }
    let mut failed = Vec::new();
    for (design, a) in &ours {
        let Some(b) = orfs.get(design) else {
            failed.push(format!("{design}: no ORFS front"));
            continue;
        };
        let entry = periods.period.iter().find(|e| &e.variant == design);
        let Some(relaxed) = entry.and_then(|e| e.pnr_relaxed_ps) else {
            failed.push(format!("{design}: no pnr_relaxed_ps in the periods table"));
            continue;
        };
        let pts = |v: &Vec<(u8, FrontPoint)>| v.iter().map(|x| x.1.clone()).collect::<Vec<_>>();
        match front::StoredFront::new(design, kit, &commit, relaxed, pts(a), pts(b)) {
            Ok(f) => {
                print!(
                    "{}",
                    f.summary(
                        entry.and_then(|e| e.sky130_min_ps),
                        entry.and_then(|e| e.orfs_min_ps)
                    )
                );
                let dir = root
                    .join(crate::pulp::set::RESULTS_DIR)
                    .join(format!("{}{kit}", front::STORE_PREFIX));
                // The newest stored front of the design is the control of the landing rule.
                if let Some(control) = newest_stored(&dir, design) {
                    let c = f.counting(&control);
                    println!(
                        "  against the stored front of {}: {} of {} points count (overflow no worse, not dominated)",
                        control.commit,
                        c.iter().filter(|x| **x).count(),
                        c.len()
                    );
                }
                if o.record {
                    std::fs::create_dir_all(&dir)?;
                    let path = dir.join(f.file_name(&stamp));
                    std::fs::write(&path, serde_json::to_string_pretty(&f)? + "\n")?;
                    println!(
                        "wrote {}",
                        path.strip_prefix(root).unwrap_or(&path).display()
                    );
                }
            }
            Err(e) => failed.push(format!("{e:#}")),
        }
    }
    for design in orfs.keys().filter(|d| !ours.contains_key(*d)) {
        failed.push(format!("{design}: no front of our flow"));
    }
    if !failed.is_empty() {
        bail!("{}", failed.join("\n"));
    }
    Ok(())
}

/// What `--front-summary` takes for the grade of a front besides the options: the control the
/// grade is compared with and a stored grade to use as the change.
#[derive(Debug, Clone, Default)]
pub(crate) struct GradeArgs {
    pub control: Option<String>,
    pub change: Option<String>,
    /// Name the first step that differs between the control and the change at each point.
    pub explain: bool,
}

/// The stored grades of `design` in `dirs`, newest first by file name.
fn stored_grades(dirs: &[PathBuf], design: &str) -> Vec<(PathBuf, grade::FrontGrade)> {
    let suffix = format!("-{design}.json");
    let mut files: Vec<result_store::Run> = dirs
        .iter()
        .flat_map(|d| result_store::runs_in(d))
        .filter(|r| r.name().ends_with(&suffix))
        .collect();
    files.sort_by_key(|r| std::cmp::Reverse(r.name()));
    files
        .into_iter()
        .filter_map(|r| {
            let g = serde_json::from_str(&result_store::read_any(&r.path).ok()?).ok()?;
            Some((r.path, g))
        })
        .collect()
}

/// The designs that have a stored grade in `dirs`.
fn stored_designs(dirs: &[PathBuf]) -> BTreeSet<String> {
    dirs.iter()
        .flat_map(|d| result_store::runs_in(d))
        .filter_map(|r| r.stem.get(17..).map(str::to_owned))
        .collect()
}

/// The grades a spec names: a file, or a commit prefix (the newest grade of each design, among
/// `designs` when that list is not empty, whose commit starts with it).
///
/// # Errors
/// A file that does not read as a grade, or a prefix that matches nothing.
/// The grades a spec names with the file each was read from (canonical), the identity of a grade.
fn grade_files_of(
    spec: &str,
    dirs: &[PathBuf],
    designs: &[String],
) -> Result<Vec<(PathBuf, grade::FrontGrade)>> {
    let path = std::path::Path::new(spec);
    if path.is_file() {
        let g = serde_json::from_str(&result_store::read_any(path)?)
            .with_context(|| format!("{spec} is not a stored grade"))?;
        return Ok(vec![(path.canonicalize()?, g)]);
    }
    let mut out = Vec::new();
    for d in stored_designs(dirs) {
        if !designs.is_empty() && !designs.contains(&d) {
            continue;
        }
        if let Some((p, g)) = stored_grades(dirs, &d)
            .into_iter()
            .find(|(_, g)| g.commit.starts_with(spec))
        {
            out.push((p.canonicalize().unwrap_or(p), g));
        }
    }
    if out.is_empty() {
        bail!("no stored grade of a commit starting with {spec} (and no file of that name)");
    }
    Ok(out)
}

/// The result files of `target` below any of `dirs`, newest first by the stamp the file name
/// starts with.
fn files_newest_first(dirs: &[PathBuf], target: &str) -> Vec<PathBuf> {
    let mut runs: Vec<result_store::Run> = dirs
        .iter()
        .flat_map(|d| result_store::runs_in(&d.join(target)))
        .collect();
    runs.sort_by_key(|r| std::cmp::Reverse(r.name()));
    runs.into_iter().map(|r| r.path).collect()
}

/// The points of `design` in the rows of `sweep` at the listed targets (all the points of the
/// design when `targets` is empty). A row that did not end `ok` is no point.
///
/// # Errors
/// A listed target without a point: the message names each such target with the first error of
/// the failed row of that target (or says that the sweep has no row for it).
fn design_points(
    sweep: &super::Sweep,
    design: &str,
    targets: &[u64],
) -> std::result::Result<Vec<FrontPoint>, String> {
    let rows: Vec<&Row> = sweep
        .rows
        .iter()
        .filter(|r| r.front_index.is_none() && r.design_id == design)
        .collect();
    let pts: Vec<FrontPoint> = rows
        .iter()
        .filter(|r| r.status == Status::Ok)
        .filter_map(|r| point_of(r))
        .filter(|p| targets.is_empty() || targets.contains(&p.period_ps))
        .collect();
    let failed: Vec<String> = targets
        .iter()
        .filter(|t| !pts.iter().any(|p| p.period_ps == **t))
        .map(|t| {
            let why = rows
                .iter()
                .find(|r| r.clock_period_ps == Some(*t) && r.status != Status::Ok)
                .map_or("no row".to_owned(), |r| {
                    format!(
                        "{} at `{}`: {}",
                        r.status.as_str(),
                        r.failed_step.as_deref().unwrap_or("-"),
                        r.first_error.as_deref().unwrap_or("-")
                    )
                });
            format!("{t} ps ({why})")
        })
        .collect();
    if !failed.is_empty() {
        return Err(format!("failed at {}", failed.join(", ")));
    }
    if pts.is_empty() {
        return Err("has no point".to_owned());
    }
    Ok(pts)
}

/// The grades of our flow from its `--front-at` sweeps of the commit under test `head`: per
/// design the points of the listed targets from the newest sweep of `head` that has the design.
/// Sweeps of other commits are never read as the change. A design whose target list has no fixed
/// reference point in `bench/corpus/grade.toml` is refused, with the entry to add. Gives the
/// grades and whether any sweep they come from ran on a dirty tree.
///
/// # Errors
/// No sweep of `head`, a requested design that its newest sweep does not have, or a design whose
/// newest sweep of `head` failed at a listed target (each named with the design, the commit and
/// the failed targets with their first error).
fn grades_from_sweep(
    root: &std::path::Path,
    o: &Options,
    stamp: &str,
    head: &str,
) -> Result<(Vec<grade::FrontGrade>, bool)> {
    let target = super::target_for(super::Flow::Ours, o.kit, FrontMode::FrontAt);
    let dirs = [
        root.join(crate::pulp::set::RESULTS_DIR),
        root.join(crate::pulp::set::SCRATCH_DIR),
    ];
    let files = files_newest_first(&dirs, target);
    if files.is_empty() {
        bail!("no result file of {target}: run `bench corpus pnr --front-at` first");
    }
    // Per design: the points and the dirty flag of the newest sweep of `head` that has it.
    let mut found: std::collections::BTreeMap<String, (Vec<FrontPoint>, bool)> =
        std::collections::BTreeMap::new();
    let mut errors: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for file in &files {
        let Ok(sweep) = result_store::read_any(file).and_then(|t| super::Sweep::parse(&t)) else {
            continue;
        };
        if sweep.siliconcraft_commit != head {
            continue;
        }
        let designs: BTreeSet<String> = sweep.rows.iter().map(|r| r.design_id.clone()).collect();
        for d in designs {
            if seen.contains(&d) || (!o.variants.is_empty() && !o.variants.contains(&d)) {
                continue;
            }
            seen.insert(d.clone());
            match design_points(&sweep, &d, &o.front_at) {
                Ok(pts) => {
                    println!("{d}: {} (commit {head})", file.display());
                    found.insert(d, (pts, sweep.siliconcraft_dirty));
                }
                Err(why) => errors.push(format!(
                    "{d}: the newest sweep of commit {head} ({}) {why}",
                    file.display()
                )),
            }
        }
    }
    for v in &o.variants {
        if !seen.contains(v) {
            errors.push(format!(
                "{v}: no sweep of {target} of commit {head} has the design"
            ));
        }
    }
    if !errors.is_empty() {
        bail!("{}", errors.join("\n"));
    }
    if found.is_empty() {
        bail!("no sweep of {target} of commit {head}: run `bench corpus pnr --front-at` first");
    }
    let table = read(&root.join(grade::REFERENCES))?;
    let references = grade::References::parse(&table)?;
    let mut out = Vec::new();
    let mut dirty = false;
    let commit = head.to_owned();
    let mut missing: Vec<String> = Vec::new();
    for (design, (pts, d)) in found {
        dirty |= d;
        let mut targets: Vec<u64> = pts.iter().map(|p| p.period_ps).collect();
        targets.sort_unstable();
        let Some(r) = references.get(&design, &targets) else {
            let (rp, ra) = grade::new_reference(&pts).context("no point")?;
            let list: Vec<String> = targets.iter().map(u64::to_string).collect();
            missing.push(format!(
                "{design}: {} has no reference point for the targets {}; add\n\n[[reference]]\nvariant = \"{design}\"\ntargets = {targets:?}\nperiod_ps = {rp}\narea_um2 = {ra}\nsource = \"{stamp}, {commit}: 1.1 times the largest target or achieved period and the largest area of the points at {} ps, rounded up\"",
                grade::REFERENCES,
                list.join(", "),
                list.join(" ")
            ));
            continue;
        };
        #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
        let reference = (r.period_ps as f64, r.area_um2);
        out.push(grade::FrontGrade::new(
            &design,
            o.kit.id(),
            &commit,
            reference,
            pts,
        )?);
    }
    if !missing.is_empty() {
        bail!("{}", missing.join("\n"));
    }
    Ok((out, dirty))
}

/// `--front-summary` over `--front-at` runs (or a stored grade with `--change`): the grade of
/// the front of our flow per design (hypervolume against the fixed reference point, best met and
/// best achieved period, non-monotone counts) and, against a control, the points that moved
/// outward and inward and the verdict. The grades are stored in the scratch folder, or with
/// `--record` in `bench/results/corpus/grade-<kit>/` (a clean tree and a clean sweep).
///
/// # Errors
/// See [`grades_from_sweep`]; a control that does not compare with the change.
#[allow(
    clippy::disallowed_methods,
    reason = "the stamp of a result file names when it ran; no result reads it"
)]
pub(crate) fn grade_summary(root: &std::path::Path, o: &Options, args: &GradeArgs) -> Result<()> {
    let head = super::super::host::git(root, &["rev-parse", "HEAD"]);
    if head.is_empty() {
        bail!(
            "cannot read HEAD of {}: the commit under test is unknown",
            root.display()
        );
    }
    print!("{}", grade_text(root, o, args, &head)?);
    Ok(())
}

/// Compares a change with a control. A grade is the same as itself when both are one stored file;
/// two grades of one commit from different sweeps compare.
///
/// # Errors
/// The two are one file, or the grades do not compare.
fn compare_stored(
    change_file: Option<&std::path::Path>,
    control_file: &std::path::Path,
    control: &grade::FrontGrade,
    change: &grade::FrontGrade,
) -> Result<grade::Comparison> {
    let control_file = control_file
        .canonicalize()
        .unwrap_or_else(|_| control_file.to_path_buf());
    if change_file == Some(control_file.as_path()) {
        bail!(
            "{}: the control and the change are both {}: a grade does not compare with itself",
            change.design,
            control_file.display()
        );
    }
    grade::compare(control, change)
}

/// The newest sweep of `--front-at` of `commit` that has `design`.
fn sweep_of_commit(
    root: &std::path::Path,
    o: &Options,
    commit: &str,
    design: &str,
) -> Option<super::Sweep> {
    let target = super::target_for(super::Flow::Ours, o.kit, FrontMode::FrontAt);
    let dirs = [
        root.join(crate::pulp::set::RESULTS_DIR),
        root.join(crate::pulp::set::SCRATCH_DIR),
    ];
    files_newest_first(&dirs, target)
        .iter()
        .filter_map(|f| {
            result_store::read_any(f)
                .and_then(|t| super::Sweep::parse(&t))
                .ok()
        })
        .find(|s| s.siliconcraft_commit == commit && s.rows.iter().any(|r| r.design_id == design))
}

/// The folder with the `run-<step>` folders of a point: the folder of the thread count of its
/// last run, below the log folder.
fn step_dir(root: &std::path::Path, r: &Row) -> PathBuf {
    let base = root.join(&r.log_dir);
    r.runs
        .last()
        .map_or_else(|| base.clone(), |x| base.join(format!("t{}", x.threads)))
}

/// `--explain`: per target point of `change`, the first step that differs between the run of
/// `control` and the run of `change` (the rows of the newest sweep of each commit).
///
/// # Errors
/// A sweep of a commit that cannot be found, or a run folder that cannot be read.
fn explain_text(
    root: &std::path::Path,
    o: &Options,
    control: &grade::FrontGrade,
    change: &grade::FrontGrade,
) -> Result<String> {
    use super::super::explain;
    use std::fmt::Write as _;
    let design = &change.design;
    let sweeps = [
        sweep_of_commit(root, o, &control.commit, design)
            .with_context(|| format!("no sweep of commit {} has {design}", control.commit))?,
        sweep_of_commit(root, o, &change.commit, design)
            .with_context(|| format!("no sweep of commit {} has {design}", change.commit))?,
    ];
    let row_at = |s: &super::Sweep, ps: u64| {
        s.rows
            .iter()
            .find(|r| {
                r.front_index.is_none()
                    && r.design_id == design.as_str()
                    && r.clock_period_ps == Some(ps)
                    && r.status == Status::Ok
            })
            .cloned()
    };
    let scratch = root.join("target/explain");
    std::fs::create_dir_all(&scratch)?;
    let mut text = String::new();
    for p in &change.points {
        let (Some(a), Some(b)) = (
            row_at(&sweeps[0], p.period_ps),
            row_at(&sweeps[1], p.period_ps),
        ) else {
            let _ = writeln!(
                text,
                "  explain {design} at {} ps: no row in both sweeps",
                p.period_ps
            );
            continue;
        };
        let steps: Vec<String> = b
            .runs
            .last()
            .map(|r| r.steps.iter().map(|s| s.step.clone()).collect())
            .unwrap_or_default();
        let va = explain::read_steps(root, &step_dir(root, &a), &steps, &scratch)?;
        let vb = explain::read_steps(root, &step_dir(root, &b), &steps, &scratch)?;
        let d = explain::first_difference(&steps, &va, &vb);
        let both = steps
            .iter()
            .filter(|s| va.iter().any(|v| &v.step == *s) && vb.iter().any(|v| &v.step == *s))
            .count();
        text.push_str(&explain::render(
            design,
            p.period_ps,
            &d,
            steps.len() - both,
        ));
    }
    Ok(text)
}

/// The text of [`grade_summary`] for the commit under test `head`; the grades are stored as a
/// side effect.
///
/// # Errors
/// See [`grade_summary`].
#[allow(
    clippy::disallowed_methods,
    clippy::too_many_lines,
    reason = "the stamp of a result file names when it ran; no result reads it; the grade, its control and the explanation of each design in one place"
)]
fn grade_text(root: &std::path::Path, o: &Options, args: &GradeArgs, head: &str) -> Result<String> {
    use std::fmt::Write as _;
    let mut text = String::new();
    let kit = o.kit.id();
    let store = |base: &str| {
        root.join(base)
            .join(format!("{}{kit}", grade::STORE_PREFIX))
    };
    let (results, scratch) = (
        store(crate::pulp::set::RESULTS_DIR),
        store(crate::pulp::set::SCRATCH_DIR),
    );
    let both = [results.clone(), scratch.clone()];
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let stamp = super::utc_stamp(secs);
    if o.record && args.change.is_some() {
        bail!("--record stores the grade of a sweep: it is refused with --change");
    }
    let (changes, dirty) = if let Some(spec) = &args.change {
        let files = grade_files_of(spec, &both, &o.variants)?;
        (
            files
                .into_iter()
                .map(|(p, g)| (Some(p), g))
                .collect::<Vec<_>>(),
            false,
        )
    } else {
        let (g, dirty) = grades_from_sweep(root, o, &stamp, head)?;
        (g.into_iter().map(|x| (None, x)).collect(), dirty)
    };
    if o.record {
        if dirty {
            bail!("a grade is stored only from a sweep of a clean tree");
        }
        crate::benchmarks::require_recordable(root)?;
    }
    let mut failed = Vec::new();
    let mut verdicts = Vec::new();
    for (change_file, g) in &changes {
        let _ = writeln!(text, "{}", g.score_line());
        let control = match &args.control {
            Some(spec) => {
                grade_files_of(spec, &both, std::slice::from_ref(&g.design)).map(|mut v| v.pop())
            }
            None => Ok(stored_grades(std::slice::from_ref(&results), &g.design)
                .into_iter()
                .find(|c| c.1.commit != g.commit)),
        };
        match control {
            Ok(Some((control_file, c))) => {
                match compare_stored(change_file.as_deref(), &control_file, &c, g) {
                    Ok(cmp) => {
                        text.push_str(&cmp.report());
                        verdicts.push(cmp.change());
                        if args.explain {
                            match explain_text(root, o, &c, g) {
                                Ok(t) => text.push_str(&t),
                                Err(e) => failed.push(format!("{}: explain: {e:#}", g.design)),
                            }
                        }
                    }
                    Err(e) => failed.push(format!("{e:#}")),
                }
            }
            Ok(None) => text.push_str("  no stored grade to compare with\n"),
            Err(e) => failed.push(format!("{}: {e:#}", g.design)),
        }
        if args.change.is_none() {
            let dir = if o.record { &results } else { &scratch };
            std::fs::create_dir_all(dir)?;
            let path = dir.join(g.file_name(&stamp));
            if path.exists() {
                bail!("{} exists: a grade is never rewritten", path.display());
            }
            std::fs::write(&path, serde_json::to_string_pretty(g)? + "\n")?;
            let _ = writeln!(
                text,
                "wrote {}",
                path.strip_prefix(root).unwrap_or(&path).display()
            );
        }
    }
    if !failed.is_empty() {
        print!("{text}");
        bail!("{}", failed.join("\n"));
    }
    if !verdicts.is_empty() {
        let n = |c: grade::Change| verdicts.iter().filter(|v| **v == c).count();
        let _ = writeln!(
            text,
            "verdict: {} (hypervolume grows on {}, same on {}, shrinks on {} of {} designs)",
            if grade::lands(&verdicts) {
                "lands"
            } else {
                "does not land"
            },
            n(grade::Change::Grows),
            n(grade::Change::Same),
            n(grade::Change::Shrinks),
            verdicts.len()
        );
    }
    Ok(text)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::pulp::pnr::{Flow, Options};
    use crate::pulp::rtl_bench::Variant;

    /// The judge of a variant with macros reads the LEF files of its views after those of the
    /// platform, and the Liberty files after those of the kit; the outputs are those of all of
    /// them. A mutation that leaves the views out fails every assert.
    #[test]
    fn the_judge_of_a_macro_variant_reads_the_views_after_the_platform() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("m.lib");
        std::fs::write(
            &lib,
            "library (m) {\n cell (big_macro) {\n pin (q) {\n direction : output ;\n }\n }\n}\n",
        )
        .unwrap();
        let base = dir.path().join("base.lib");
        std::fs::write(
            &base,
            "library (b) {\n cell (inv) {\n pin (y) {\n direction : output ;\n }\n }\n}\n",
        )
        .unwrap();
        let views = vec![(dir.path().join("m.lef"), lib.clone())];
        let (platform, plefs) = Kit::SKY130.platform_files().unwrap();
        let pdir = Path::new("/orfs/flow/platforms").join(platform);
        let (files, outputs) =
            judge_files(&pdir, &plefs, std::slice::from_ref(&base), &views).unwrap();
        let lefs = &files.lefs;
        assert!(
            lefs.len() > 1 && lefs.last() == Some(&views[0].0),
            "{lefs:?}"
        );
        assert!(lefs[0].starts_with(&pdir), "{lefs:?}");
        assert_eq!(files.libertys, [base.clone(), lib]);
        assert_eq!(files.set_rc, pdir.join("setRC.tcl"));
        assert!(
            outputs.contains("big_macro") && outputs.contains("inv"),
            "{outputs:?}"
        );
        let (plain, plain_outputs) =
            judge_files(&pdir, &plefs, std::slice::from_ref(&base), &[]).unwrap();
        assert!(!plain_outputs.contains("big_macro"));
        assert_eq!(plain.lefs.len(), lefs.len() - 1);
    }

    pub(in crate::pulp::pnr) fn options(front: FrontMode) -> Options {
        Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: None,
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            kit: Kit::SKY130,
            threads: 1,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: std::collections::BTreeMap::new(),
            after_row: None,
            after_design: None,
            snapshots: None,
            resume: false,
            front,
            front_at: Vec::new(),
            arm: crate::pulp::pnr::Arm::default(),
            margin: crate::pulp::pnr::Margin::Meet,
            flow: Flow::Ours,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: crate::pulp::pnr::BufferOrder::Synthesis,
            buffer_order_given: false,
            summary: None,
        }
    }

    pub(in crate::pulp::pnr) fn variant(id: &str, relaxed: u64, min: Option<u64>) -> Variant {
        Variant {
            id: id.into(),
            top: "t".into(),
            cells: 20_000,
            period_ps: [("asap7".to_string(), 1000), ("sky130".to_string(), relaxed)].into(),
            period_source: Some("v0: test".into()),
            sky130_min_ps: min,
            sky130_min_source: min.map(|_| "search".to_owned()),
            pnr_relaxed_ps: Some(relaxed),
            pnr_relaxed_source: Some("pnr relaxed: test".to_owned()),
            pnr: true,
            ..Variant::default()
        }
    }

    #[test]
    fn front_runs_one_run_per_target_with_its_index_and_folder() {
        let o = options(FrontMode::Front);
        let runs = front_runs(&[variant("a.x", 13000, Some(10000))], Kit::SKY130, &o).unwrap();
        let ps: Vec<u64> = runs.iter().map(|r| r.period.ps).collect();
        assert_eq!(ps, [13000, 12000, 11000, 10000, 9000]);
        let idx: Vec<u8> = runs.iter().map(|r| r.index.unwrap()).collect();
        assert_eq!(idx, [0, 1, 2, 3, 4]);
        let dirs: Vec<String> = runs.iter().map(|r| r.dir.display().to_string()).collect();
        assert_eq!(
            dirs,
            [
                "a.x/front0",
                "a.x/front1",
                "a.x/front2",
                "a.x/front3",
                "a.x/front4"
            ]
        );
        // Never a thread folder.
        assert!(dirs.iter().all(|d| !d.contains("/t")));
        // A variant without a minimum period has no front.
        let e = front_runs(&[variant("a.x", 13000, None)], Kit::SKY130, &o)
            .unwrap_err()
            .to_string();
        assert!(e.starts_with("a.x has no sky130_min_ps"), "{e}");
    }

    #[test]
    fn the_orfs_front_runs_at_the_orfs_minimum_and_needs_it() {
        let mut o = options(FrontMode::Front);
        o.flow = super::super::Flow::Orfs;
        let mut v = variant("a.x", 13000, Some(10000));
        // Our minimum is no stand-in for the ORFS one.
        let e = front_runs(&[v.clone()], Kit::SKY130, &o)
            .unwrap_err()
            .to_string();
        assert!(e.starts_with("a.x has no orfs_min_ps"), "{e}");
        v.orfs_min_ps = Some(11000);
        v.orfs_min_source = Some("orfs search".into());
        let runs = front_runs(&[v], Kit::SKY130, &o).unwrap();
        let ps: Vec<u64> = runs.iter().map(|r| r.period.ps).collect();
        assert_eq!(ps, [13000, 12334, 11667, 11000, 9900]);
    }

    #[test]
    fn front_with_period_ps_is_refused() {
        let mut o = options(FrontMode::Front);
        o.period_ps = Some(9000);
        let e = front_runs(&[variant("a.x", 13000, Some(10000))], Kit::SKY130, &o)
            .unwrap_err()
            .to_string();
        assert!(e.contains("--period-ps is refused"), "{e}");
        o.front = FrontMode::MinSearch;
        assert!(check_options(&o).is_err());
        o.front = FrontMode::Off;
        assert!(check_options(&o).is_ok());
    }

    #[test]
    fn front_is_allowed_with_record() {
        let mut o = options(FrontMode::Front);
        o.record = true;
        o.dry = false;
        assert_eq!(
            front_runs(&[variant("a.x", 13000, Some(10000))], Kit::SKY130, &o)
                .unwrap()
                .len(),
            5
        );
    }

    fn at_options(ps: &[u64]) -> Options {
        let mut o = options(FrontMode::FrontAt);
        o.front_at = ps.to_vec();
        o
    }

    #[test]
    fn front_at_runs_at_the_given_targets_in_their_folders() {
        let o = at_options(&[5927, 5134]);
        // No minimum period and no relaxed period needed.
        let runs = front_runs(&[variant("a.x", 0, None)], Kit::SKY130, &o).unwrap();
        let ps: Vec<u64> = runs.iter().map(|r| r.period.ps).collect();
        assert_eq!(ps, [5927, 5134]);
        let dirs: Vec<String> = runs.iter().map(|r| r.dir.display().to_string()).collect();
        assert_eq!(dirs, ["a.x/front-at-5927", "a.x/front-at-5134"]);
        assert!(runs.iter().all(|r| r.index.is_none()));
        let orfs = Options {
            flow: Flow::Orfs,
            ..at_options(&[5927])
        };
        assert_eq!(
            front_runs(&[variant("a.x", 0, None)], Kit::SKY130, &orfs)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn front_at_conflicts_are_refused() {
        let msg = |o: &Options| check_options(o).unwrap_err().to_string();
        // A recorded run of chosen targets is allowed: its rows are the input of the grade.
        let mut o = at_options(&[5000]);
        o.record = true;
        assert!(check_options(&o).is_ok());
        let mut o = at_options(&[5000]);
        o.period_ps = Some(9000);
        assert!(
            msg(&o).contains("--front-at is refused with --period-ps"),
            "{}",
            msg(&o)
        );
        for m in [FrontMode::Front, FrontMode::MinSearch] {
            let mut o = at_options(&[5000]);
            o.front = m;
            assert!(
                msg(&o).contains("--front-at is refused with --front and --min-search"),
                "{}",
                msg(&o)
            );
        }
        let mut o = at_options(&[5000]);
        o.kit = Kit::ASAP7;
        assert!(msg(&o).contains("sky130"), "{}", msg(&o));
        assert!(msg(&at_options(&[])).contains("at least one period"));
        assert!(msg(&at_options(&[5000, 0])).contains("0 ps"));
        assert!(msg(&at_options(&[5000, 5000])).contains("5000 ps twice"));
        assert!(check_options(&at_options(&[5000])).is_ok());
    }

    #[test]
    fn all_out_is_a_margin_of_our_front_at_points_only() {
        use crate::pulp::pnr::{all_out_margin_ps, run_set_args};
        let msg = |o: &Options| check_options(o).unwrap_err().to_string();
        let mut o = at_options(&[5000]);
        o.margin = crate::pulp::pnr::Margin::AllOut;
        assert!(check_options(&o).is_ok());
        // Only the setup margin knob changes: the period and the constraint text stay.
        let runs = front_runs(&[variant("a.x", 0, None)], Kit::SKY130, &o).unwrap();
        assert_eq!(runs[0].period.ps, 5000);
        // 4.5 percent of the period, rounded: the same share on every design.
        assert_eq!(all_out_margin_ps(5000), 225);
        assert_eq!(all_out_margin_ps(22300), 1004);
        assert_eq!(all_out_margin_ps(9062), 408);
        assert_eq!(
            run_set_args(&o, Some(22300)),
            ["--set", "opt.repair_timing.setup_margin=1004"]
        );
        assert_eq!(
            run_set_args(&at_options(&[5000]), Some(22300)),
            Vec::<String>::new()
        );
        let mut orfs = o.clone();
        orfs.flow = Flow::Orfs;
        assert!(
            msg(&orfs).contains("--all-out is for our flow"),
            "{}",
            msg(&orfs)
        );
        let mut front = options(FrontMode::Front);
        front.margin = crate::pulp::pnr::Margin::AllOut;
        assert!(msg(&front).contains("--all-out is a margin for the points of --front-at"));
        let mut dup = o.clone();
        dup.extra_sets = vec!["opt.repair_timing.setup_margin=100".into()];
        assert!(msg(&dup).contains("drop it from --set"), "{}", msg(&dup));
    }

    #[test]
    fn the_all_out_report_names_the_margin() {
        let mut r = crate::pulp::pnr::tests::empty_row();
        r.design_id = "a.x".into();
        r.setup_margin_ps = Some(300);
        r.outputs.insert(
            "front".into(),
            serde_json::json!({"period_ps": 9062, "area_um2": 10.0, "achieved_ps": 8900.0}),
        );
        assert_eq!(
            front_at_report(&[r]),
            "a.x: target 9062 ps met, achieved 8900.0 ps, area 10.0 um2, margin 300 ps\n"
        );
    }

    #[test]
    fn a_front_at_sweep_is_not_read_as_a_front() {
        // Its rows have no front index and its target is its own folder.
        let t = |f| super::super::target_for(Flow::Ours, Kit::SKY130, f);
        assert_ne!(t(FrontMode::FrontAt), t(FrontMode::Front));
        let o = Options {
            flow: Flow::Orfs,
            ..at_options(&[5000])
        };
        assert_ne!(
            super::super::target_for(o.flow, o.kit, FrontMode::FrontAt),
            super::super::target_for(Flow::Orfs, Kit::SKY130, FrontMode::Front)
        );
        let tmp = tempfile::tempdir().unwrap();
        let mut r = crate::pulp::pnr::tests::empty_row();
        r.outputs.insert(
            "front".into(),
            serde_json::json!({"period_ps": 5000, "area_um2": 5.0, "achieved_ps": 5100.0}),
        );
        write_sweep(tmp.path(), vec![r]);
        let e = newest_points(tmp.path(), "sc-front-sky130")
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(e.contains("has no front rows"), "{e}");
    }

    #[test]
    fn the_front_at_report_has_a_line_per_run() {
        let mut met = crate::pulp::pnr::tests::empty_row();
        met.design_id = "a.x".into();
        met.outputs.insert(
            "front".into(),
            serde_json::json!({"period_ps": 5927, "area_um2": 100.5, "achieved_ps": 5900.0}),
        );
        let mut missed = met.clone();
        missed.outputs.insert(
            "front".into(),
            serde_json::json!({"period_ps": 5134, "area_um2": 120.0, "achieved_ps": 5300.5}),
        );
        let mut failed = met.clone();
        failed.outputs.clear();
        failed.status = Status::Error;
        failed.failed_step = Some("legalize_new".into());
        let t = front_at_report(&[met, missed, failed]);
        let lines: Vec<&str> = t.lines().collect();
        assert_eq!(
            lines[0],
            "a.x: target 5927 ps met, achieved 5900.0 ps, area 100.5 um2"
        );
        assert_eq!(
            lines[1],
            "a.x: target 5134 ps missed, achieved 5300.5 ps, area 120.0 um2"
        );
        assert!(lines[2].contains("no result"), "{}", lines[2]);
    }

    fn fake(v: &Variant, t: u64, meets_from: u64) -> SearchRun {
        let _ = v;
        // A flow that meets every target from `meets_from` on and misses the ones below.
        #[allow(clippy::cast_precision_loss, reason = "test periods")]
        let achieved = if t >= meets_from {
            t as f64 - 50.0
        } else {
            t as f64 + 200.0
        };
        SearchRun {
            row: crate::pulp::pnr::tests::empty_row(),
            point: Some(FrontPoint {
                period_ps: t,
                achieved_ps: Some(achieved),
                area_um2: 1.0,
                overflow: Some(0.0),
            }),
        }
    }

    #[test]
    fn the_min_period_search_runs_until_the_step_function_says_done() {
        let v = variant("a.x", 13000, None);
        let mut seen = Vec::new();
        let s = search_min_capped(13000, front::MAX_SEARCH_RUNS, 0, |t| {
            seen.push(t);
            fake(&v, t, 10600)
        });
        assert_eq!(s.error, None);
        assert_eq!(seen, [13000, 11700, 10530, 11115, 10822, 10676, 10603]);
        assert_eq!(s.min(), Some(10603));
        assert_eq!(s.rows.len(), 7);
        let text = s.report("a.x");
        assert!(text.contains("target 10530 ps: missed"), "{text}");
        assert!(text.contains("minimum period: 10603 ps"), "{text}");
        // A missed start ends the search with no minimum and no upward run: the relaxed period
        // is at or above the minimum of the flow.
        let s = search_min(9000, |t| fake(&v, t, 10000));
        assert_eq!(s.history, [(9000, false)]);
        assert_eq!((s.min(), s.error.clone()), (None, None));
    }

    #[test]
    fn a_search_that_converges_on_its_last_run_is_done_and_one_that_needs_more_is_an_error() {
        let v = variant("a.x", 13000, None);
        // The sequence of the step function for a flow that meets from 10600 on has 7 runs.
        let s = search_min_capped(13000, 7, 0, |t| fake(&v, t, 10600));
        assert_eq!(
            (s.error.clone(), s.history.len(), s.min()),
            (None, 7, Some(10603))
        );
        let s = search_min_capped(13000, 6, 0, |t| fake(&v, t, 10600));
        assert_eq!(s.history.len(), 6);
        assert_eq!(s.error.as_deref(), Some("no convergence within 6 runs"));
    }

    /// A flow that is not monotone: it meets every target from 10600 on, misses the ones from
    /// 9500 to 10600 (achieving 200 above) and reaches 9300 at any target below 9500.
    fn deep(t: u64) -> SearchRun {
        #[allow(clippy::cast_precision_loss, reason = "test periods")]
        let achieved = if t >= 10600 {
            t as f64 - 50.0
        } else if t >= 9500 {
            t as f64 + 200.0
        } else {
            9300.0
        };
        SearchRun {
            row: crate::pulp::pnr::tests::empty_row(),
            point: Some(FrontPoint {
                period_ps: t,
                achieved_ps: Some(achieved),
                area_um2: 1.0,
                overflow: Some(0.0),
            }),
        }
    }

    #[test]
    fn the_search_goes_on_below_the_first_miss_for_the_best_achieved_period() {
        let mut seen = Vec::new();
        let s = search_min(13000, |t| {
            seen.push(t);
            deep(t)
        });
        assert_eq!(s.error, None);
        // The minimum converged after 7 runs; the best achieved so far is 10553, so the next
        // target is 0.9 of it (9498) and then 0.9 of the 9300 that it reached (8370), which
        // gains nothing.
        assert_eq!(
            seen,
            [13000, 11700, 10530, 11115, 10822, 10676, 10603, 9498, 8370]
        );
        assert_eq!(s.rows.len(), 9);
        assert_eq!(s.best(), Some((9498, 9300.0)));
        assert_eq!(s.best_ps(), Some(9300));
        // 9498 was met (achieved 9300): it is the smallest met target and the minimum.
        assert_eq!(s.min(), Some(9498));
        let text = s.report("a.x");
        assert!(
            text.contains("best achieved period: 9300.0 ps (target 9498 ps)"),
            "{text}"
        );
        assert!(text.contains("non-monotone"), "{text}");
        // The extra runs are bounded.
        let mut n = 0;
        let s = search_min_capped(13000, front::MAX_SEARCH_RUNS, 1, |t| {
            n += 1;
            deep(t)
        });
        assert_eq!((n, s.history.len(), s.best()), (8, 8, Some((9498, 9300.0))));
        // A flow that reaches nothing below its minimum (it achieves 10650 at any target under
        // 10600): one extra run, then done.
        let flat = |t: u64| {
            let mut r = deep(t);
            if t < 10600 {
                r.point.as_mut().unwrap().achieved_ps = Some(10650.0);
            }
            r
        };
        let mut seen = Vec::new();
        let s = search_min(13000, |t| {
            seen.push(t);
            flat(t)
        });
        assert_eq!(seen.last(), Some(&9498));
        assert_eq!(s.min(), Some(10603));
        assert_eq!(s.best(), Some((10603, 10553.0)));
        // A failed search has no best phase.
        let v = variant("a.x", 13000, None);
        let s = search_min(9000, |t| fake(&v, t, 10000));
        assert_eq!(s.history, [(9000, false)]);
    }

    #[test]
    fn the_best_achieved_period_is_recorded_beside_the_minimum() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("bench/corpus")).unwrap();
        std::fs::write(
            tmp.path().join(PERIODS),
            "[[period]]\nvariant = \"a.x\"\nperiod_ps = { sky130 = 13000 }\nsource = \"s\"\n\n",
        )
        .unwrap();
        let mut opts = options(FrontMode::MinSearch);
        opts.record = true;
        opts.dry = false;
        let found = search_min(13000, deep);
        let done_search = SearchDone {
            variant: "a.x".into(),
            start: 13000,
            result: Ok(found),
        };
        finish_searches(tmp.path(), &opts, &[done_search], "abc").unwrap();
        let after = std::fs::read_to_string(tmp.path().join(PERIODS)).unwrap();
        let table = crate::pulp::rtl_bench::Periods::parse(&after).unwrap();
        assert_eq!(table.period[0].sky130_min_ps, Some(9498));
        assert_eq!(table.period[0].sky130_best_ps, Some(9300));
        let src = table.period[0].best_source.clone().unwrap();
        assert!(src.contains("9300.0 ps at target 9498 ps"), "{src}");
        // The best is in the table of the periods parser only with its source.
        let bad = after.replace("best_source", "best_sourc_");
        assert!(crate::pulp::rtl_bench::Periods::parse(&bad).is_err());
        let zero = after.replace("sky130_best_ps = 9300", "sky130_best_ps = 0");
        let e = crate::pulp::rtl_bench::Periods::parse(&zero)
            .unwrap_err()
            .to_string();
        assert!(e.contains("sky130_best_ps is 0"), "{e}");
    }

    #[test]
    fn the_newest_file_counts_whichever_folder_holds_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (rec, scr) = (tmp.path().join("rec"), tmp.path().join("scr"));
        for (d, name) in [
            (&rec, "20261101T000000Z-sc-front-sky130.json"),
            (&scr, "20261102T000000Z-sc-front-sky130.json"),
            (&rec, "20261031T000000Z-sc-front-sky130.json"),
        ] {
            std::fs::create_dir_all(d.join("sc-front-sky130")).unwrap();
            std::fs::write(d.join("sc-front-sky130").join(name), "{}").unwrap();
        }
        let dirs = [rec.clone(), scr.clone()];
        let got = newest_across(&dirs, "sc-front-sky130").unwrap();
        assert_eq!(
            got,
            scr.join("sc-front-sky130/20261102T000000Z-sc-front-sky130.json")
        );
        // Without the newer unrecorded file the recorded one is newest.
        let got = newest_across(std::slice::from_ref(&rec), "sc-front-sky130").unwrap();
        assert!(got.ends_with("20261101T000000Z-sc-front-sky130.json"));
        assert_eq!(newest_across(&dirs, "orfs-front-sky130"), None);
    }

    fn write_sweep(root: &std::path::Path, rows: Vec<Row>) {
        let mut s = crate::pulp::pnr::tests::sweep();
        s.target_id = "sc-front-sky130".into();
        s.id = "20261117T000000Z-sc-front-sky130".into();
        s.rows = rows;
        let dir = root.join("target/bench/corpus/sc-front-sky130");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{}.json", s.id)), s.text().unwrap()).unwrap();
    }

    fn front_row(index: u8, achieved: Option<f64>) -> Row {
        let mut r = crate::pulp::pnr::tests::empty_row();
        r.front_index = Some(index);
        if let Some(x) = achieved {
            r.outputs.insert(
                "front".into(),
                serde_json::json!({"period_ps": 13000, "area_um2": 5.0, "achieved_ps": x}),
            );
        }
        r
    }

    #[test]
    fn a_front_with_a_failed_run_or_no_front_rows_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let t = "sc-front-sky130";
        write_sweep(
            tmp.path(),
            vec![front_row(0, Some(1.0)), front_row(1, None)],
        );
        let e = newest_points(tmp.path(), t)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(e.contains("front point 1 has no result"), "{e}");
        write_sweep(tmp.path(), vec![crate::pulp::pnr::tests::empty_row()]);
        let e = newest_points(tmp.path(), t)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(e.contains("has no front rows"), "{e}");
        write_sweep(
            tmp.path(),
            vec![front_row(1, Some(2.0)), front_row(0, Some(1.0))],
        );
        let p = newest_points(tmp.path(), t).unwrap();
        assert_eq!(
            p.by_design["ibex.minimal"]
                .iter()
                .map(|x| x.0)
                .collect::<Vec<_>>(),
            [0, 1]
        );
        assert_eq!(p.commit, "abc");
    }

    #[test]
    fn front_and_search_runs_have_targets_of_their_own() {
        use crate::pulp::pnr::{Flow, target_for};
        let k = Kit::SKY130;
        assert_eq!(target_for(Flow::Ours, k, FrontMode::Off), "sc-pnr-sky130");
        assert_eq!(
            target_for(Flow::Ours, k, FrontMode::Front),
            "sc-front-sky130"
        );
        assert_eq!(
            target_for(Flow::Ours, k, FrontMode::MinSearch),
            "sc-front-sky130"
        );
        assert_eq!(target_for(Flow::Orfs, k, FrontMode::Off), "orfs-pnr-sky130");
        assert_eq!(
            target_for(Flow::Orfs, k, FrontMode::Front),
            "orfs-front-sky130"
        );
        assert_eq!(
            target_for(Flow::Orfs, Kit::ASAP7, FrontMode::MinSearch),
            "orfs-front-asap7"
        );
    }

    fn done(variant: &str, min: Option<u64>, error: Option<&str>) -> SearchDone {
        SearchDone {
            variant: variant.into(),
            start: 13000,
            result: Ok(Search {
                rows: vec![],
                history: min.map(|m| vec![(m, true)]).unwrap_or_default(),
                points: vec![],
                error: error.map(str::to_owned),
            }),
        }
    }

    #[test]
    fn one_failed_search_does_not_stop_the_other_minima_and_a_minimum_above_the_relaxed_period_is_refused()
     {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("bench/corpus")).unwrap();
        let entry = |v: &str, ps: u64| {
            format!(
                "[[period]]\nvariant = \"{v}\"\nperiod_ps = {{ sky130 = {ps} }}\nsource = \"s\"\npnr_relaxed_ps = {ps}\npnr_relaxed_source = \"p\"\n\n"
            )
        };
        let table = format!(
            "{}{}{}",
            entry("a.x", 13000),
            entry("b.y", 9000),
            entry("c.z", 8000)
        );
        std::fs::write(tmp.path().join(PERIODS), &table).unwrap();
        let mut o = options(FrontMode::MinSearch);
        o.record = true;
        o.dry = false;
        let searches = [
            done("a.x", Some(10000), None),
            done("b.y", Some(12000), None),
            done("c.z", None, Some("target 8000 ps gave no point")),
        ];
        let e = finish_searches(tmp.path(), &o, &searches, "abc")
            .unwrap_err()
            .to_string();
        assert!(e.contains("c.z: target 8000 ps gave no point"), "{e}");
        assert!(!e.contains("a.x"), "{e}");
        // A minimum above the placed relaxed period is not recorded, and is named.
        assert!(
            e.contains("b.y: not recorded") && e.contains("below sky130_min_ps 12000"),
            "{e}"
        );
        let after = std::fs::read_to_string(tmp.path().join(PERIODS)).unwrap();
        let p = crate::pulp::rtl_bench::Periods::parse(&after).unwrap();
        assert_eq!(p.period[0].sky130_min_ps, Some(10000));
        assert_eq!(p.period[1].sky130_min_ps, None);
        assert_eq!(p.period[2].sky130_min_ps, None);
    }

    #[test]
    fn a_search_run_without_a_period_stops_the_search_and_keeps_its_rows() {
        let s = search_min(13000, |t| SearchRun {
            row: crate::pulp::pnr::tests::empty_row(),
            point: Some(FrontPoint {
                period_ps: t,
                achieved_ps: None,
                area_um2: 1.0,
                overflow: None,
            }),
        });
        let e = s.error.clone().unwrap_or_default();
        assert!(e.contains("no constrained endpoint"), "{e}");
        assert_eq!(s.rows.len(), 1);
        // A run that gave no point at all is a stop too, and its row is kept.
        let s = search_min(13000, |t| {
            if t == 13000 {
                fake(&variant("a.x", 13000, None), t, 0)
            } else {
                SearchRun {
                    row: crate::pulp::pnr::tests::empty_row(),
                    point: None,
                }
            }
        });
        assert_eq!(s.rows.len(), 2);
        assert!(
            s.error.as_deref().unwrap_or("").contains("gave no point"),
            "{:?}",
            s.error
        );
    }

    #[test]
    fn the_search_source_names_the_runs() {
        let s = Search {
            rows: vec![],
            history: vec![(13000, true), (11700, false)],
            points: vec![],
            error: None,
        };
        let t = search_source("abc", "2026-11-17", 13000, &s, "ours");
        assert!(t.contains("13000+ 11700-"), "{t}");
        assert!(!t.contains('"'));
    }

    fn stored(dir: &std::path::Path, stamp: &str, commit: &str, achieved: f64) {
        let g = grade::FrontGrade::new(
            "d.v",
            "sky130",
            commit,
            (1000.0, 500.0),
            vec![FrontPoint {
                period_ps: 600,
                achieved_ps: Some(achieved),
                area_um2: 400.0,
                overflow: None,
            }],
        )
        .unwrap();
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join(g.file_name(stamp)),
            serde_json::to_string(&g).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn a_grade_is_found_by_commit_prefix_and_the_newest_of_a_design_wins() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (tmp.path().join("a"), tmp.path().join("b"));
        stored(&a, "20261101T000000Z", "abc1234", 640.0);
        stored(&a, "20261102T000000Z", "abc1234", 630.0);
        stored(&b, "20261103T000000Z", "def5678", 620.0);
        let dirs = [a, b];
        // The newest grade of the prefix, whichever folder holds it.
        let g = grades_of("abc", &dirs, &[]).unwrap();
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].best_achieved_ps, Some(630.0));
        let g = grades_of("def", &dirs, &["d.v".to_owned()]).unwrap();
        assert_eq!(g[0].commit, "def5678");
        // A design that is not asked for is left out, and an unknown prefix is an error.
        assert!(grades_of("def", &dirs, &["other".to_owned()]).is_err());
        let e = grades_of("zzz", &dirs, &[]).unwrap_err().to_string();
        assert!(
            e.contains("no stored grade of a commit starting with zzz"),
            "{e}"
        );
        // The newest of all, as the default control reads it.
        let all = stored_grades(&dirs, "d.v");
        assert_eq!(all[0].1.commit, "def5678");
        assert_eq!(all.len(), 3);
    }

    #[test]
    fn a_control_without_a_front_option_is_refused() {
        let root = std::path::Path::new("/nonexistent");
        let o = options(FrontMode::Off);
        let e = summary(
            root,
            &o,
            &GradeArgs {
                control: Some("abc".into()),
                change: None,
                explain: false,
            },
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("--control compares a grade"), "{e}");
    }

    #[test]
    fn the_steps_of_a_point_are_read_from_the_folder_of_its_thread_count() {
        let mut r = crate::pulp::pnr::tests::empty_row();
        r.log_dir = "out/x/front-at-2854".into();
        r.runs.clear();
        let root = std::path::Path::new("/r");
        // No run: the log folder itself.
        assert_eq!(step_dir(root, &r), PathBuf::from("/r/out/x/front-at-2854"));
        r.runs.push(crate::pulp::pnr::ThreadRun {
            threads: 8,
            steps: Vec::new(),
            wall_s: 0.0,
            cpu_s: 0.0,
            max_rss_mib: 0,
            sampled_peak_mib: 0,
        });
        assert_eq!(
            step_dir(root, &r),
            PathBuf::from("/r/out/x/front-at-2854/t8")
        );
    }

    fn at_row(ps: u64, achieved: f64, area: f64) -> Row {
        let mut r = crate::pulp::pnr::tests::empty_row();
        r.outputs.insert(
            "front".into(),
            serde_json::json!({"period_ps": ps, "area_um2": area, "achieved_ps": achieved}),
        );
        r
    }

    fn write_at_sweep(root: &std::path::Path, stamp: &str, commit: &str, rows: Vec<Row>) {
        let mut s = crate::pulp::pnr::tests::sweep();
        s.target_id = "sc-frontat-sky130".into();
        s.id = format!("{stamp}-sc-frontat-sky130");
        s.siliconcraft_commit = commit.into();
        s.rows = rows;
        let dir = root.join("target/bench/corpus/sc-frontat-sky130");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("{}.json", s.id)), s.text().unwrap()).unwrap();
    }

    fn grade_root() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("bench/corpus")).unwrap();
        // The reference of the list 600, 800 of the design the tests grade.
        let entry = grade::Reference {
            variant: "ibex.minimal".into(),
            targets: vec![600, 800],
            period_ps: 881,
            area_um2: 441.0,
            source: "test".into(),
        };
        let table = grade::add_reference("# test\n", &entry).unwrap();
        std::fs::write(tmp.path().join(grade::REFERENCES), table).unwrap();
        tmp
    }

    #[test]
    fn the_grade_of_a_sweep_fixes_its_reference_and_a_second_sweep_compares_with_the_first() {
        let tmp = grade_root();
        let mut o = options(FrontMode::FrontAt);
        o.front_at = vec![600, 800];
        o.variants = vec!["ibex.minimal".into()];
        write_at_sweep(
            tmp.path(),
            "20261101T000000Z",
            "abc",
            vec![at_row(600, 640.0, 400.0), at_row(800, 790.0, 300.0)],
        );
        std::fs::write(tmp.path().join(grade::REFERENCES), "# test\n").unwrap();
        let args = GradeArgs::default();
        // A list without a reference point is refused, and the error holds the entry to add.
        let e = grade_text(tmp.path(), &o, &args, "abc")
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("no reference point for the targets 600, 800"),
            "{e}"
        );
        assert!(e.contains("targets = [600, 800]"), "{e}");
        let entry = grade::Reference {
            variant: "ibex.minimal".into(),
            targets: vec![600, 800],
            period_ps: 900,
            area_um2: 450.0,
            source: "test".into(),
        };
        let table = grade::add_reference("# test\n", &entry).unwrap();
        std::fs::write(tmp.path().join(grade::REFERENCES), &table).unwrap();
        let t = grade_text(tmp.path(), &o, &args, "abc").unwrap();
        assert!(t.contains("ibex.minimal: hypervolume"), "{t}");
        assert!(t.contains("no stored grade to compare with"), "{t}");
        // A faster tight end in a later sweep, compared with the first by its commit.
        write_at_sweep(
            tmp.path(),
            "20261102T000000Z",
            "def",
            vec![at_row(600, 620.0, 400.0), at_row(800, 790.0, 300.0)],
        );
        // The stamp of a grade is the second it was made in.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let args = GradeArgs {
            control: Some("abc".into()),
            change: None,
            explain: false,
        };
        let t = grade_text(tmp.path(), &o, &args, "def").unwrap();
        assert!(t.contains("control abc against change def"), "{t}");
        assert!(t.contains(": grows"), "{t}");
        assert!(t.contains("verdict: lands"), "{t}");
        // The reference did not move.
        let again = std::fs::read_to_string(tmp.path().join(grade::REFERENCES)).unwrap();
        assert_eq!(again, table);
        // Two stored grades compare without a sweep.
        let args = GradeArgs {
            control: Some("abc".into()),
            change: Some("def".into()),
            explain: false,
        };
        let t = grade_text(tmp.path(), &o, &args, "def").unwrap();
        assert!(t.contains("hypervolume"), "{t}");
        assert!(t.contains("verdict: lands"), "{t}");
        // The other way round the same front moved inward.
        let args = GradeArgs {
            control: Some("def".into()),
            change: Some("abc".into()),
            explain: false,
        };
        let t = grade_text(tmp.path(), &o, &args, "def").unwrap();
        assert!(t.contains(": shrinks"), "{t}");
        assert!(t.contains("verdict: does not land"), "{t}");
    }

    #[test]
    fn each_target_list_has_its_own_reference_and_grades_of_two_lists_do_not_compare() {
        let tmp = grade_root();
        let mk = |targets: Vec<u64>, period_ps: u64| grade::Reference {
            variant: "ibex.minimal".into(),
            targets,
            period_ps,
            area_um2: 450.0,
            source: "test".into(),
        };
        // The entry of list A stays; list B has none yet.
        std::fs::write(tmp.path().join(grade::REFERENCES), "# test\n").unwrap();
        let table = grade::add_reference("# test\n", &mk(vec![600, 800], 900)).unwrap();
        std::fs::write(tmp.path().join(grade::REFERENCES), &table).unwrap();
        write_at_sweep(
            tmp.path(),
            "20261101T000000Z",
            "abc",
            vec![
                at_row(600, 640.0, 400.0),
                at_row(700, 690.0, 350.0),
                at_row(800, 790.0, 300.0),
            ],
        );
        let mut opts = options(FrontMode::FrontAt);
        opts.variants = vec!["ibex.minimal".into()];
        // List B against the entry of list A: refused.
        opts.front_at = vec![600, 700, 800];
        let err = grade_text(tmp.path(), &opts, &GradeArgs::default(), "abc")
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("no reference point for the targets 600, 700, 800"),
            "{err}"
        );
        // The old entry still grades the old list from the same sweep.
        opts.front_at = vec![600, 800];
        let text = grade_text(tmp.path(), &opts, &GradeArgs::default(), "abc").unwrap();
        assert!(text.contains("reference 900 ps, 450 um2"), "{text}");
        // With an entry for list B the two grades exist, and they do not compare.
        let table = grade::add_reference(&table, &mk(vec![600, 700, 800], 950)).unwrap();
        std::fs::write(tmp.path().join(grade::REFERENCES), &table).unwrap();
        opts.front_at = vec![600, 700, 800];
        // The stamp of a grade is the second it was made in.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        grade_text(tmp.path(), &opts, &GradeArgs::default(), "abc").unwrap();
        // Grades of the two lists do not compare.
        let on_a = grade::FrontGrade::new(
            "ibex.minimal",
            "sky130",
            "x",
            (900.0, 450.0),
            vec![
                FrontPoint {
                    period_ps: 600,
                    achieved_ps: Some(640.0),
                    area_um2: 400.0,
                    overflow: None,
                },
                FrontPoint {
                    period_ps: 800,
                    achieved_ps: Some(790.0),
                    area_um2: 300.0,
                    overflow: None,
                },
            ],
        )
        .unwrap();
        let on_b = grade::FrontGrade::new(
            "ibex.minimal",
            "sky130",
            "y",
            (900.0, 450.0),
            vec![FrontPoint {
                period_ps: 600,
                achieved_ps: Some(640.0),
                area_um2: 400.0,
                overflow: None,
            }],
        )
        .unwrap();
        let err = grade::compare(&on_a, &on_b).unwrap_err().to_string();
        assert!(err.contains("different target lists"), "{err}");
    }

    fn failed_row(ps: u64, error: &str) -> Row {
        let mut r = crate::pulp::pnr::tests::empty_row();
        r.status = Status::Error;
        r.failed_step = Some("setup".into());
        r.first_error = Some(error.into());
        r.clock_period_ps = Some(ps);
        r
    }

    fn at_options_for(designs: &[&str], targets: &[u64]) -> Options {
        let mut o = options(FrontMode::FrontAt);
        o.variants = designs.iter().map(|d| (*d).to_owned()).collect();
        o.front_at = targets.to_vec();
        o
    }

    #[test]
    fn a_sweep_failed_at_a_listed_target_is_an_error_naming_the_target() {
        let tmp = grade_root();
        let o = at_options_for(&["ibex.minimal"], &[600, 800]);
        write_at_sweep(
            tmp.path(),
            "20261101T000000Z",
            "abc",
            vec![at_row(600, 640.0, 400.0), at_row(800, 790.0, 300.0)],
        );
        // The commit under test failed at 800: the row has a status of error, and even a front
        // output on it does not make it a point.
        let mut bad = failed_row(800, "unknown knob opt.nothing");
        bad.outputs = at_row(800, 1.0, 1.0).outputs;
        write_at_sweep(
            tmp.path(),
            "20261102T000000Z",
            "def",
            vec![at_row(600, 620.0, 400.0), bad],
        );
        let e = grade_text(tmp.path(), &o, &GradeArgs::default(), "def")
            .unwrap_err()
            .to_string();
        assert!(e.contains("ibex.minimal"), "{e}");
        assert!(e.contains("commit def"), "{e}");
        assert!(e.contains("800 ps"), "{e}");
        assert!(!e.contains("600 ps"), "{e}");
        assert!(e.contains("unknown knob opt.nothing"), "{e}");
        assert!(e.contains("setup"), "{e}");
        // Nothing was graded or stored.
        assert!(!tmp.path().join("target/bench/corpus/grade-sky130").exists());
    }

    #[test]
    fn a_target_without_a_row_is_named_as_missing() {
        let tmp = grade_root();
        let o = at_options_for(&["ibex.minimal"], &[600, 800]);
        write_at_sweep(
            tmp.path(),
            "20261102T000000Z",
            "def",
            vec![at_row(600, 620.0, 400.0)],
        );
        let e = grade_text(tmp.path(), &o, &GradeArgs::default(), "def")
            .unwrap_err()
            .to_string();
        assert!(e.contains("800 ps (no row)"), "{e}");
    }

    #[test]
    fn the_sweep_of_another_commit_is_never_graded_as_the_change() {
        let tmp = grade_root();
        let o = at_options_for(&["ibex.minimal"], &[600, 800]);
        for (stamp, commit) in [("20261101T000000Z", "abc"), ("20261102T000000Z", "def")] {
            write_at_sweep(
                tmp.path(),
                stamp,
                commit,
                vec![at_row(600, 640.0, 400.0), at_row(800, 790.0, 300.0)],
            );
        }
        // HEAD is `ghi`, which has no sweep: the complete sweeps of abc and def do not stand in.
        let e = grade_text(tmp.path(), &o, &GradeArgs::default(), "ghi")
            .unwrap_err()
            .to_string();
        assert!(e.contains("ibex.minimal"), "{e}");
        assert!(e.contains("commit ghi"), "{e}");
        assert!(!tmp.path().join("target/bench/corpus/grade-sky130").exists());
        // Without a design named it is the same.
        let o = at_options_for(&[], &[600, 800]);
        let e = grade_text(tmp.path(), &o, &GradeArgs::default(), "ghi")
            .unwrap_err()
            .to_string();
        assert!(e.contains("commit ghi"), "{e}");
        // A newer failed sweep of HEAD does not fall back to an older good sweep of HEAD.
        write_at_sweep(
            tmp.path(),
            "20261103T000000Z",
            "ghi",
            vec![at_row(600, 600.0, 400.0), failed_row(800, "rejected --set")],
        );
        write_at_sweep(
            tmp.path(),
            "20261100T000000Z",
            "ghi",
            vec![at_row(600, 600.0, 400.0), at_row(800, 700.0, 300.0)],
        );
        let o = at_options_for(&["ibex.minimal"], &[600, 800]);
        let e = grade_text(tmp.path(), &o, &GradeArgs::default(), "ghi")
            .unwrap_err()
            .to_string();
        assert!(e.contains("rejected --set"), "{e}");
    }

    fn grades_of(
        spec: &str,
        dirs: &[PathBuf],
        designs: &[String],
    ) -> Result<Vec<grade::FrontGrade>> {
        Ok(grade_files_of(spec, dirs, designs)?
            .into_iter()
            .map(|x| x.1)
            .collect())
    }

    #[test]
    fn a_grade_compared_with_itself_is_an_error() {
        let tmp = grade_root();
        let o = at_options_for(&["ibex.minimal"], &[600, 800]);
        write_at_sweep(
            tmp.path(),
            "20261101T000000Z",
            "abc",
            vec![at_row(600, 640.0, 400.0), at_row(800, 790.0, 300.0)],
        );
        grade_text(tmp.path(), &o, &GradeArgs::default(), "abc").unwrap();
        // The stamp of a grade is the second it was made in.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let dir = tmp.path().join("target/bench/corpus/grade-sky130");
        let file = std::fs::read_dir(&dir)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let f = file.to_str().unwrap().to_owned();
        for args in [
            GradeArgs {
                control: Some("abc".into()),
                change: Some("abc".into()),
                explain: false,
            },
            GradeArgs {
                control: Some(f.clone()),
                change: Some(f.clone()),
                explain: false,
            },
        ] {
            let e = format!(
                "{:#}",
                grade_text(tmp.path(), &o, &args, "abc").unwrap_err()
            );
            assert!(e.contains("does not compare with itself"), "{e}");
            assert!(e.contains("ibex.minimal"), "{e}");
        }
    }

    #[test]
    fn two_grade_files_of_one_commit_compare_and_give_a_verdict() {
        let tmp = grade_root();
        let o = at_options_for(&["ibex.minimal"], &[600, 800]);
        write_at_sweep(
            tmp.path(),
            "20261101T000000Z",
            "abc",
            vec![at_row(600, 640.0, 400.0), at_row(800, 790.0, 300.0)],
        );
        grade_text(tmp.path(), &o, &GradeArgs::default(), "abc").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        // The arm: the same commit, another sweep with a smaller area.
        write_at_sweep(
            tmp.path(),
            "20261102T000000Z",
            "abc",
            vec![at_row(600, 640.0, 380.0), at_row(800, 790.0, 290.0)],
        );
        grade_text(tmp.path(), &o, &GradeArgs::default(), "abc").unwrap();
        let dir = tmp.path().join("target/bench/corpus/grade-sky130");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        files.sort();
        assert_eq!(files.len(), 2, "{files:?}");
        let args = GradeArgs {
            control: Some(files[0].to_str().unwrap().into()),
            change: Some(files[1].to_str().unwrap().into()),
            explain: false,
        };
        let t = grade_text(tmp.path(), &o, &args, "abc").unwrap();
        assert!(t.contains("grows"), "{t}");
        assert!(t.contains("verdict: lands"), "{t}");
    }

    /// Grades the commit `abc` (the control) and then `def` with the given rows, compared with
    /// it; the verdict text of the second.
    fn verdict_of(change: Vec<Row>) -> String {
        let tmp = grade_root();
        let o = at_options_for(&["ibex.minimal"], &[600, 800]);
        write_at_sweep(
            tmp.path(),
            "20261101T000000Z",
            "abc",
            vec![at_row(600, 640.0, 400.0), at_row(800, 790.0, 300.0)],
        );
        grade_text(tmp.path(), &o, &GradeArgs::default(), "abc").unwrap();
        write_at_sweep(tmp.path(), "20261102T000000Z", "def", change);
        // The stamp of a grade is the second it was made in.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let args = GradeArgs {
            control: Some("abc".into()),
            change: None,
            explain: false,
        };
        grade_text(tmp.path(), &o, &args, "def").unwrap()
    }

    #[test]
    fn a_change_with_an_inward_point_and_one_percent_more_hypervolume_lands() {
        // Faster at the tight end (+0.7 % of the hypervolume), 3 um2 larger at the relaxed end:
        // the control point (790 ps, 300 um2) is lost.
        let t = verdict_of(vec![at_row(600, 630.0, 400.0), at_row(800, 790.0, 303.0)]);
        assert!(t.contains("  inward: target 800 ps"), "{t}");
        assert!(t.contains("outward: target 600 ps"), "{t}");
        assert!(t.contains(": grows"), "{t}");
        assert!(t.contains("verdict: lands"), "{t}");
    }

    #[test]
    fn a_hypervolume_two_tenths_of_a_percent_down_is_the_same() {
        let t = verdict_of(vec![at_row(600, 640.0, 400.0), at_row(800, 790.0, 300.4)]);
        assert!(t.contains("-0.19 %): same"), "{t}");
        assert!(t.contains("verdict: does not land"), "{t}");
    }

    #[test]
    fn a_hypervolume_half_a_percent_down_does_not_land() {
        let t = verdict_of(vec![at_row(600, 640.0, 400.0), at_row(800, 790.0, 301.1)]);
        assert!(t.contains("-0.5"), "{t}");
        assert!(t.contains(": shrinks"), "{t}");
        assert!(t.contains("verdict: does not land"), "{t}");
    }
}
