//! `opt.repair_timing`: hold repair by delay buffers, and [`setup`], the body of the phase
//! `setup` of `optimize`: setup repair on the committed placement by the rounds of the
//! optimisation engine (`sc_opt::engine`, page "Optimisation engine").
//!
//! The setup body builds the pass `repair_setup` with the phase of the placed worst slack (resize, pin
//! swap, split), runs it on the netlist of the command and reports its rounds. A round reads the
//! endpoints of the critical range (below `opt.repair_timing.setup_margin`, the target and the
//! range), proposes a move at every stage of their worst paths in parallel, makes the moves that
//! do not conflict in one transaction, places the changed cells with `legalize_changed`, syncs the
//! timer once and judges the state by one cost against the best mark of the journal; the step
//! ends on its best state. The serial parts and the memory bound are on the engine page.
//!
//! The command is the rounds of `hold.rs`: one delay buffer per violating endpoint, kept when
//! the hold figures improve and no endpoint ends below zero and below its slack at the start.
//!
//! Output is identical at any thread count: paths, stages and proposals are made into slots in
//! input order and everything after is serial and keyed.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_core::id::InstId;
use sc_kernel::Ctx;
use sc_opt::area::design_area;
use sc_opt::buffering::place_changed::{emit_moves, stats};
use sc_opt::engine::{Outcome, RepairSetup, Stop as EngineStop, Verdict, fig_of};
use sc_opt::hold::{Fp, HoldParams, LeftOut, RepairHold, Round, RoundOut, Rows, Stop};

pub(crate) use sc_opt::hold::RepairTimingOut;
use sc_opt::pass_placer::Moved;
use sc_pass::{NoCheck, run_pass};
use sc_timing::SlackFigures;
use schemars::JsonSchema;
use serde::Deserialize;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(RepairTimingCmd));
}

/// The parameters of `opt.repair_timing`. The knobs `opt`, the stage `buffer`, `opt.repair_timing`
/// and `timing` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RepairTimingParams {
    /// Place the buffers and the sized cells at the end of the rounds (`OPT0053`, `OPT0057`,
    /// `OPT0065`, `OPT0066`). Not given or false: they stay where they are, for a later
    /// `place.legalize`.
    #[serde(default)]
    pub legalize_changed: bool,
    /// `hold` (the only mode, and the default) repairs hold violations by delay buffers on the
    /// sink pins of the violating endpoints, then register sizing, and takes out surplus
    /// buffers it inserted (`InstOrigin::Hold`). The setup repair is the phase `setup` of
    /// `optimize`. The hold mode keeps a round only when the hold figures improve and no hold or setup endpoint ends below
    /// zero and below its slack at the start of the command. Target hold slack 0, no margin.
    #[serde(default)]
    #[allow(
        dead_code,
        reason = "the one mode: the parameter keeps the flows that name it valid"
    )]
    pub mode: Mode,
    /// The most rounds; not given: `opt.repair_timing.hold_rounds`. 0 is `OPT0067`.
    #[serde(default)]
    pub max_rounds: Option<u32>,
}

/// What `opt.repair_timing` repairs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    /// Hold violations, by delay buffers.
    #[default]
    Hold,
}

/// The stop code of the progress rows for the stop of the engine.
fn stop_code(stop: EngineStop) -> &'static str {
    match stop {
        EngineStop::Clean => "met",
        EngineStop::FixRate => "fix_rate",
        EngineStop::Done => "no_move",
    }
}

struct RepairTimingCmd;

impl Command<Ctx> for RepairTimingCmd {
    type Params = RepairTimingParams;
    type Output = RepairTimingOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.repair_timing",
            "Repair hold violations on the placement by delay buffers",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt",
                "opt.buffer",
                "opt.repair_timing",
                "synth",
                "run.self_check",
                "map",
                "timing",
                "wire",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "Hold repair on the committed placement by minimum padding. It needs a placed, uniquified design and constraints. The timer reads the knobs `timing.*` and `wire.*` as they are set, so its slacks are the ones `timing.report` gives; `timing.wire = steiner` gives the stages their wire. The setup repair is the phase `setup` of `optimize`.\n\n\
            Each round takes every endpoint with a hold slack below zero, worst first (target slack 0, no margin), walks its worst early path in parallel and gives it one move: a delay buffer in front of its sink pin, put at the midpoint of the driver and the sink, of the smallest delay that covers the deficit by the stage estimate (the buffer and delay cells of the library, `synth.dont_use` and the Liberty flag respected); when the pin is already driven by a buffer this command inserted, that buffer is sized to a slower cell; when no buffer meets the slew and capacitance limits (the output of the buffer and its sink within `opt.buffer.limit_share` of them, and the driver above it) the launch register is sized down. New buffers carry the mark `Hold`, which `opt.repair_design` and `opt.remove_buffers` leave alone. A round is kept only when the hold figures are strictly better, no hold endpoint is below zero and below its slack at the start of the command, and no setup endpoint is below zero and below its slack at the start (`OPT0061`; otherwise the round is undone and the rounds end, `OPT0062` for no gain, `OPT0068` for hold endpoints); `legalize_changed` places the new buffers and the sized cells at the end of the rounds with the window scope, and when that harms a hold or setup endpoint takes the newest half of the kept rounds back and places again, halving what is left, until the largest prefix of the kept rounds whose placement does no harm stays (`OPT0066`), or takes all back when none does (`OPT0065`); with `opt.repair_timing.max_move_um` above 0 a cell that moves farther gets its original cell back at its original place (`OPT0053`, `OPT0057`). At the end the buffers marked `Hold` whose hold slack is above their delay are taken out in one transaction under the same rule. The output has `hold` with the counts, the area added and the list of inserted buffers (name, cell, driver pin, sink pin), and the rows of the rounds carry the hold and setup endpoints that undid them. `max_rounds` (default `opt.repair_timing.hold_rounds`) bounds the rounds (`OPT0064`, `OPT0067`).",
        )
        .with_examples(const { &[Example::flow(
            "Repair the hold slack of a small placed design",
            r#"[knobs]
"timing.wire" = "steiner"
"timing.hfn.threshold" = 2

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat_hold.sdc"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "repair"
command = "opt.repair_timing"
params = { mode = "hold" }
"#,
        )] })
        .with_see_also(&["optimize", "opt.repair_design", "place.legalize", "timing.report"])
        .with_analyses(&["timing"])
        .with_diagnostics(&[
            "OPT0090", "OPT0091",
            "APP1426",
            "OPT0002", "OPT0003", "OPT0004", "OPT0044",
            "OPT0052", "OPT0053", "OPT0057", "OPT0061", "OPT0062",
            "OPT0063", "OPT0064", "OPT0065", "OPT0066", "OPT0067", "OPT0068", "OPT0070", "PLC0601", "PLC0602", "PLC0603", "PLC0604", "TIM0108", "KRN0002",
            "KRN0003",
        ])
        .with_phases(&["repair"])
        .with_optional_phases(&[
            "build", "timing", "update", "paths", "stages", "rewrite", "resolve", "edit", "sync", "undo", "legalize",
        ])
        .with_progress(&[("repair", "rounds")])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: RepairTimingParams) -> Result<RepairTimingOut, Diagnostic> {
        sc_timing::ctx::note_first_scenario(ctx, "opt.repair_timing");
        let mut pass = RepairHold {
            params: HoldParams {
                legalize: p.legalize_changed,
                max_rounds: p.max_rounds,
            },
            scenario_noted: true,
            out: RepairTimingOut::default(),
        };
        let env = &mut ctx.env;
        sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
        Ok(pass.out)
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

#[allow(
    clippy::too_many_lines,
    reason = "the options, the pass, the report and the output in order"
)]
/// The phase `setup` of `optimize`: the placed WNS phase of the engine (`sc_opt::engine`), on
/// the committed placement. The step is the pass `repair_setup` on the netlist of the command.
pub(crate) fn setup(
    ctx: &mut Ctx,
    p: &RepairTimingParams,
    label: &'static str,
) -> Result<RepairTimingOut, Diagnostic> {
    let mut pass = RepairSetup::from_knobs(&mut ctx.cx(), p.legalize_changed, label)?;
    let site = pass.site_um2;
    let env = &mut ctx.env;
    sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
    let Outcome { report, changes } = std::mem::take(&mut pass.out);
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
            EngineStop::FixRate => Stop::FixRate,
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
        sc_api::progress::timing_repair_iter(),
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
                        let at = sc_core::geom::Point {
                            x: *snap.design.insts.x.get(i.raw()),
                            y: *snap.design.insts.y.get(i.raw()),
                        };
                        let o = *snap.design.insts.orient.get(i.raw());
                        Moved {
                            inst: i,
                            name: snap
                                .design
                                .names
                                .get(snap.design.insts.name.get(i.raw()).raw())
                                .to_string(),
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

    /// The fix-rate stop of the engine has its own code, which the rows of the kind declare.
    #[test]
    fn the_fix_rate_stop_has_its_own_code() {
        assert_eq!(stop_code(EngineStop::FixRate), "fix_rate");
        assert_eq!(stop_code(EngineStop::Clean), "met");
        assert_eq!(stop_code(EngineStop::Done), "no_move");
        assert_eq!(serde_json::to_value(Stop::FixRate).unwrap(), "fix_rate");
    }
}
