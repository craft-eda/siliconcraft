//! [`setup`], the body of the phase `setup` of `optimize`: setup repair on the committed
//! placement by the rounds of the optimisation engine (`sc_opt::engine`, page "Optimisation
//! engine").
//!
//! The body builds the pass `repair_setup` with the phase of the placed worst slack (resize, pin
//! swap, split), runs it on the netlist of the command and reports its rounds. A round reads the
//! endpoints of the critical range (below `opt.repair_timing.setup_margin`, the target and the
//! range), proposes a move at every stage of their worst paths in parallel, makes the moves that
//! do not conflict in one transaction, places the changed cells with `legalize_changed`, syncs the
//! timer once and judges the state by one cost against the best mark of the journal; the step
//! ends on its best state. The serial parts and the memory bound are on the engine page.
//!
//! Output is identical at any thread count: paths, stages and proposals are made into slots in
//! input order and everything after is serial and keyed.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_core::id::InstId;
use craft_kernel::Ctx;
use sc_opt::area::design_area;
use sc_opt::buffering::place_changed::{emit_moves, stats};
use sc_opt::engine::{Outcome, RepairSetup, Stop as EngineStop, Verdict, fig_of};
use sc_opt::hold::{Fp, LeftOut, Round, RoundOut, Rows, Stop};

use craft_pass::{NoCheck, run_pass};
pub(crate) use sc_opt::hold::RepairTimingOut;
use sc_opt::pass_placer::{Moved, PlacerNotes};
use sc_timing::SlackFigures;

/// The parameters of the phase `setup`: the placement of the changed cells.
#[derive(Debug, Default)]
pub(crate) struct RepairTimingParams {
    /// Place the buffers and the sized cells at the end of the rounds.
    pub legalize_changed: bool,
}

/// The stop code of the progress rows for the stop of the engine.
fn stop_code(stop: EngineStop) -> &'static str {
    match stop {
        EngineStop::Clean => "met",
        EngineStop::Patience => "patience",
        EngineStop::Budget => "budget",
        EngineStop::Done => "no_move",
    }
}

/// The figures of the engine as the figures of the command.
fn fp_of(f: SlackFigures) -> Fp {
    Fp {
        wns: f.wns,
        tns: f.tns,
        violating: f.violating,
        hold_wns: f.hold_wns,
        hold_tns: f.hold_tns,
    }
}

/// What the phase `setup` carries from its first search to the one it runs after the setup
/// sizing, so that the second search builds and says nothing a second time. The sizing only
/// resizes cells, so both hold for the second search as they did for the first.
#[derive(Default)]
pub(crate) struct SearchAgain {
    /// The notes of the placer that the command has raised (those of the model build, and
    /// `OPT0119` for a placement that is not legal at the start; each once per command): a
    /// search leaves out what it finds here and adds what its own placer raised.
    noted: PlacerNotes,
    /// The guard of the buffer removal of the first search (the clock network and the objects
    /// the constraints name, read from a timer built for it): the second search takes it and
    /// builds no timer for its own.
    guard: Option<sc_opt::remove::Guard>,
}

#[allow(
    clippy::too_many_lines,
    reason = "the options, the pass, the report and the output in order"
)]
/// The phase `setup` of `optimize`: the placed WNS phase of the engine (`sc_opt::engine`), on
/// the committed placement. The step is the pass `repair_setup` on the netlist of the command.
///
/// `again` is what a command that runs the search a second time carries from the first run to
/// the second ([`SearchAgain`]).
pub(crate) fn setup(
    ctx: &mut Ctx,
    p: &RepairTimingParams,
    label: &'static str,
    again: &mut SearchAgain,
) -> Result<RepairTimingOut, Diagnostic> {
    let mut pass =
        RepairSetup::with_guard(&mut ctx.cx(), p.legalize_changed, label, again.guard.take())?;
    pass.noted = again.noted;
    let site = pass.site_um2;
    let env = &mut ctx.env;
    sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
    let Outcome { report, changes } = std::mem::take(&mut pass.out);
    again.noted = report.placer;
    again.guard = Some(std::mem::take(&mut pass.remove_guard));
    let (start, end) = (fp_of(report.start_fig), fp_of(report.end_fig));
    let count = |v: Verdict| report.rows.iter().filter(|r| r.verdict == v).count() as u64;
    let kept = |name: &str| {
        report
            .moves
            .iter()
            .find(|f| f.name == name)
            .map_or(0, |f| f.kept)
    };
    let mut out = RepairTimingOut {
        start: start.out(),
        end: end.out(),
        after_placement: None,
        rounds: Vec::new(),
        kept_rounds: count(Verdict::Better),
        undone_rounds: report.restores,
        upsized: changes.upsized,
        downsized: changes.downsized,
        split_loads: kept("split_load"),
        swapped_pins: kept("swap_pins"),
        area_delta_um2: changes.area_delta_um2,
        stop: match report.stop {
            EngineStop::Clean => Stop::Clean,
            EngineStop::Patience => Stop::Patience,
            EngineStop::Budget => Stop::Budget,
            EngineStop::Done => Stop::NoGain,
        },
        left_out: LeftOut {
            clock: report.left.clock,
            fixed: report.left.fixed,
            shape: report.left.shape,
        },
        undone: false,
        legalized: None,
        placed_first: None,
        after_rounds: None,
        placement_loss_wns_ps: None,
        placement_loss_tns_ps: 0.0,
        placement_hold_endpoints: 0,
        placement_hold_worst_ps: None,
        placement_kept_rounds: None,
        placements_tried: 0,
        hold: None,
    };
    let mut rows = Rows::new(
        craft_api::progress::timing_repair_iter(),
        u32::try_from(report.rows.len()).unwrap_or(u32::MAX),
    );
    rows.area0 = design_area(&ctx.db.snapshot())? - changes.area_delta_um2;
    let s0 = out.start;
    rows.bins = report.start_bins;
    rows.row(
        &ctx.env.live,
        0,
        &Round {
            accepted: 0,
            rejected: 0,
            wns_ps: s0.setup_wns_ps,
            tns_ps: s0.setup_tns_ps,
            violators: s0.violating,
            area_added_um2: 0.0,
            moves: &[0, 0],
        },
    );
    for (i, r) in report.rows.iter().enumerate() {
        let (b, a) = (
            fp_of(fig_of(&r.before)).out(),
            fp_of(fig_of(&r.after)).out(),
        );
        let n = u32::try_from(i).unwrap_or(u32::MAX).saturating_add(1);
        out.rounds.push(RoundOut {
            phase: match r.phase {
                sc_opt::engine::Phase::Legacy => "legacy",
                sc_opt::engine::Phase::LastGasp => "last_gasp",
                sc_opt::engine::Phase::CritVtSwap => "crit_vt_swap",
            }
            .to_owned(),
            endpoints: u64::from(r.endpoint),
            stages: u64::from(r.pass),
            candidates: u64::from(r.mv.is_some()),
            moves: u64::from(r.mv.is_some()),
            mv: r.mv.map(str::to_owned),
            verdict: match r.verdict {
                Verdict::Better => "better",
                Verdict::Worse => "worse",
                Verdict::Restored => "restored",
                Verdict::NoMove => "no_move",
            }
            .to_owned(),
            kept: r.verdict == Verdict::Better,
            before: b,
            after: a,
            hold: None,
        });
        rows.row(
            &ctx.env.live,
            n,
            &Round {
                accepted: usize::from(r.verdict == Verdict::Better),
                rejected: usize::from(matches!(r.verdict, Verdict::Worse | Verdict::Restored)),
                wns_ps: a.setup_wns_ps,
                tns_ps: a.setup_tns_ps,
                violators: a.violating,
                area_added_um2: fp_um2(r.area_fp, site),
                moves: &[r.up_down.0 as usize, r.up_down.1 as usize],
            },
        );
    }
    if let Some(dbu) = changes.dbu_per_um {
        out.after_placement = Some(out.end);
        out.placement_kept_rounds = Some(out.kept_rounds);
        out.placements_tried = report.rows.iter().filter(|r| r.mv.is_some()).count() as u64;
        let moves: BTreeMap<InstId, &Moved> = changes.moved.iter().map(|m| (m.inst, m)).collect();
        let touched: BTreeSet<InstId> = changes.changed.iter().copied().collect();
        let neighbours = moves.keys().filter(|i| !touched.contains(i)).count() as u64;
        let snap = ctx.db.snapshot();
        let cells: Vec<Moved> = changes
            .changed
            .iter()
            .map(|&i| {
                moves.get(&i).map_or_else(
                    || {
                        let at = craft_core::geom::Point {
                            x: *snap.design.insts.x.get(i.raw()),
                            y: *snap.design.insts.y.get(i.raw()),
                        };
                        let o = *snap.design.insts.orient.get(i.raw());
                        Moved {
                            inst: i,
                            name: snap.design.inst_name(i).to_string(),
                            from: at,
                            from_orient: o,
                            to: at,
                            to_orient: o,
                        }
                    },
                    |m| (*m).clone(),
                )
            })
            .collect();
        let dists: Vec<i64> = cells.iter().map(Moved::dist).collect();
        emit_moves(&mut ctx.cx(), &cells, dbu);
        let wire = changes.wire.unwrap_or(0.0);
        ctx.env.events.metric(None, "place.hpwl.dbu", wire);
        out.legalized = Some(stats(&dists, neighbours, wire));
    }
    let g = out.end;
    rows.finish(
        &ctx.env.live,
        stop_code(report.stop),
        &Round {
            accepted: 0,
            rejected: 0,
            wns_ps: g.setup_wns_ps,
            tns_ps: g.setup_tns_ps,
            violators: g.violating,
            area_added_um2: out.area_delta_um2,
            moves: &[0, 0],
        },
    );
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    {
        let ev = &mut ctx.env.events;
        ev.metric(
            None,
            &format!("{label}.rounds_kept"),
            out.kept_rounds as f64,
        );
        ev.metric(
            None,
            &format!("{label}.rounds_undone"),
            out.undone_rounds as f64,
        );
        ev.metric(
            None,
            &format!("{label}.placements"),
            out.placements_tried as f64,
        );
        ev.metric(None, &format!("{label}.upsized"), out.upsized as f64);
        ev.metric(None, &format!("{label}.downsized"), out.downsized as f64);
        ev.metric(None, &format!("{label}.area_delta_um2"), out.area_delta_um2);
        if let Some(w) = out.start.setup_wns_ps {
            ev.metric(None, &format!("{label}.start.wns_ps"), w);
        }
        ev.metric(
            None,
            &format!("{label}.start.tns_ps"),
            out.start.setup_tns_ps,
        );
        if let Some(w) = out.end.setup_wns_ps {
            ev.metric(None, &format!("{label}.end.wns_ps"), w);
        }
        ev.metric(None, &format!("{label}.end.tns_ps"), out.end.setup_tns_ps);
    }
    Ok(out)
}

/// An area in fixed point (`AREA_UNIT` per site) in um^2, for a site of `site_um2`.
#[allow(clippy::cast_precision_loss, reason = "an area sum, far below 2^52")]
fn fp_um2(fp: i64, site_um2: f64) -> f64 {
    fp as f64 / sc_opt::setup::AREA_UNIT as f64 * site_um2
}

#[cfg(test)]
mod stop_tests {
    use super::*;

    /// Each stop of the engine has its own code, which the rows of the kind declare.
    #[test]
    fn each_stop_of_the_engine_has_its_own_code() {
        assert_eq!(stop_code(EngineStop::Patience), "patience");
        assert_eq!(stop_code(EngineStop::Budget), "budget");
        assert_eq!(stop_code(EngineStop::Clean), "met");
        assert_eq!(stop_code(EngineStop::Done), "no_move");
        assert_eq!(serde_json::to_value(Stop::Patience).unwrap(), "patience");
        assert_eq!(serde_json::to_value(Stop::Budget).unwrap(), "budget");
        let kind = craft_api::progress::kind("timing_repair.iter").expect("the kind");
        for s in [EngineStop::Patience, EngineStop::Budget] {
            assert!(kind.stops.iter().any(|k| k.code == stop_code(s)), "{s:?}");
        }
    }
}
