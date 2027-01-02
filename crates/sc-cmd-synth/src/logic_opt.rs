//! The stage `logic_opt`: technology-independent optimisation of the Bit IR by the native passes.
//!
//! The stage runs the pipeline of [`crate::pipelines::LOGIC_OPT`] on the stored body: each entry is
//! one pass (`expand_xor`, one command of the script: `balance`, `rewrite`, `refactor`, `resub`, `fraig`, `dc2`, `fx`, or `relax_area`) on the whole body of
//! each module, with its own phase, its own metric keys and a compaction at its commit. It builds
//! the new Bit IR on a copy and opens its transaction only at the end, so a failure of any pass
//! leaves the design as it was. The roles of the arithmetic regions that a pass takes out are
//! noted by that pass; the regions that `relax_area` ended and those that lost a boundary
//! signal end in the transaction of the stage. Equivalence is decided by `synth.check` and the external checker; with `run.self_check`
//! each pass is also compared with its input by simulation.
//!
//! Cost: the passes run one after the other, each in parallel inside (see
//! `sc_synth::logic_opt::command`). The stage holds the Bit IR once, edited pass by pass, and the
//! copy the runner keeps for the restore of the pass in hand. The two counts of the gates (before
//! and after) export each module as one AIG, serially: one linear scan each, small next to the
//! passes between them.

use std::sync::Arc;

use craft_api::command::{Command, CommandKind, CommandMeta, Stability};
use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_bit::aiger::{export_job, module_job};
use craft_bit::{BIT, BitIr};
use craft_core::id::DpRegionId;
use craft_kernel::{Ctx, fail_in};
use craft_pass::run_pass_at;
use sc_opt::late_cofactor::LateCofactor;
use sc_opt::relax_area::{RelaxArea, Step};
use sc_synth::aig_estimate::{Census, Prices, census};
use sc_synth::codes::{SYN0206, SYN0207, SYN0940};
use sc_synth::rewrite::RewriteRefinement;
use sc_synth::{BitSubject, DontUse, ExpandXor, LogicCommand, LogicOptKnobs, MatchLib, StepReport};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::rtl::contract;

/// The parameters of the stage `logic_opt`: none. The knobs `logic_opt` and `synth.dont_use`
/// and the pipeline of the step steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct LogicOptParams {}

/// The output of the stage `logic_opt`. The gates are counted on the AIG of each module, where an
/// XOR is found again by its shape and counted as one XOR.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub(crate) struct LogicOptimisation {
    /// The passes of the pipeline that ran.
    pub passes: u32,
    /// The arithmetic regions with a constant operand that `relax_area` ended.
    pub adders_dissolved: u32,
    /// The ANDs of the AIGs of all modules before, an XOR counted as three ANDs.
    pub aig_ands_before: u32,
    /// The ANDs of the AIGs of all modules after.
    pub aig_ands_after: u32,
    /// The AND gates of all modules before, an XOR shape not counted.
    pub and_before: u32,
    /// The XOR gates of all modules before.
    pub xor_before: u32,
    /// The AND gates of all modules after.
    pub and_after: u32,
    /// The XOR gates of all modules after.
    pub xor_after: u32,
    /// The estimated area of all modules before, in square microns.
    pub area_before_um2: f64,
    /// The estimated area of all modules after, in square microns.
    pub area_after_um2: f64,
}

pub(crate) struct LogicOptCmd;

fn record(ctx: &mut Ctx, out: &LogicOptimisation) {
    for (name, v) in [
        ("passes", out.passes),
        ("adders_dissolved", out.adders_dissolved),
        ("aig_ands_before", out.aig_ands_before),
        ("aig_ands_after", out.aig_ands_after),
        ("and_before", out.and_before),
        ("xor_before", out.xor_before),
        ("and_after", out.and_after),
        ("xor_after", out.xor_after),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.logic_opt.{name}"), f64::from(v));
    }
    for (name, v) in [
        ("area_before_um2", out.area_before_um2),
        ("area_after_um2", out.area_after_um2),
    ] {
        ctx.env
            .events
            .metric(None, &format!("synth.logic_opt.{name}"), v);
    }
}

/// The counts of the commands of the pipeline as metrics `synth.logic_opt.<name>`: summed, except
/// the largest unit of `dc2` and the most cut sets the bank held, which are the largest of the
/// passes.
fn step_counts(steps: &[StepReport]) -> [(&'static str, u64); 48] {
    let sum = |f: fn(&StepReport) -> u64| steps.iter().map(f).sum::<u64>();
    let largest = |f: fn(&StepReport) -> u64| steps.iter().map(f).max().unwrap_or(0);
    [
        ("rows_dropped", sum(|s| s.rows_dropped)),
        ("rows_moved", sum(|s| s.rows_moved)),
        ("roles_dropped", sum(|s| s.roles_dropped)),
        ("windows", sum(|s| s.windows)),
        ("proposed", sum(|s| s.proposed)),
        ("spliced", sum(|s| s.spliced)),
        ("conflicts", sum(|s| s.conflicts)),
        ("cycles", sum(|s| s.cycles)),
        ("cuts_bad", sum(|s| s.cuts_bad)),
        ("cut_sets_made", sum(|s| s.cut_sets_made)),
        ("cut_sets_made_again", sum(|s| s.cut_sets_made_again)),
        (
            "cut_sets_made_after_free",
            sum(|s| s.cut_sets_made_after_free),
        ),
        (
            "cut_sets_made_after_drop",
            sum(|s| s.cut_sets_made_after_drop),
        ),
        ("cut_sets_made_stale", sum(|s| s.cut_sets_made_stale)),
        ("cut_sets_freed", sum(|s| s.cut_sets_freed)),
        ("cut_sets_held_peak", largest(|s| s.cut_sets_held_peak)),
        ("units", sum(|s| s.units)),
        ("largest_unit", largest(|s| s.largest_unit)),
        ("unit_gates", sum(|s| s.unit_gates)),
        ("units_retried", sum(|s| s.units_retried)),
        ("fx_rounds_kept", sum(|s| s.fx_rounds_kept)),
        ("fx_rounds_dropped", sum(|s| s.fx_rounds_dropped)),
        ("fx_cover_nodes", sum(|s| s.fx_cover_nodes)),
        ("fx_divisors", sum(|s| s.fx_divisors)),
        ("fx_ands_before", sum(|s| s.fx_ands_before)),
        ("fx_ands_after", sum(|s| s.fx_ands_after)),
        ("fx_dc_nodes", sum(|s| s.fx_dc_nodes)),
        ("fx_dc_changed", sum(|s| s.fx_dc_changed)),
        ("fx_dc_freed", sum(|s| s.fx_dc_freed)),
        ("fx_dc_calls", sum(|s| s.fx_dc_calls)),
        ("fx_dc_open", sum(|s| s.fx_dc_open)),
        ("fx_dc_proved_again", sum(|s| s.fx_dc_proved_again)),
        ("fx_dc_dropped", sum(|s| s.fx_dc_dropped)),
        ("sweep_rounds", sum(|s| s.sweep_rounds)),
        ("sweep_shards", sum(|s| s.sweep_shards)),
        ("sweep_candidates", sum(|s| s.sweep_candidates)),
        ("sweep_sat_calls", sum(|s| s.sweep_sat_calls)),
        ("sweep_proved", sum(|s| s.sweep_proved)),
        ("sweep_disproved", sum(|s| s.sweep_disproved)),
        ("sweep_open", sum(|s| s.sweep_open)),
        ("sweep_structural", sum(|s| s.sweep_structural)),
        ("sweep_flushes", sum(|s| s.sweep_flushes)),
        ("sweep_settles", sum(|s| s.sweep_settles)),
        ("sweep_local_checks", sum(|s| s.sweep_local_checks)),
        ("sweep_cone_nodes", sum(|s| s.sweep_cone_nodes)),
        ("sweep_cex_walk", sum(|s| s.sweep_cex_walk)),
        ("sweep_conflicts", sum(|s| s.sweep_conflicts)),
        ("sweep_propagations", sum(|s| s.sweep_propagations)),
    ]
}

fn record_steps(ctx: &mut Ctx, steps: &[StepReport]) {
    for (name, v) in step_counts(steps) {
        // exact below 2^53, far above any count of a run
        #[allow(clippy::cast_precision_loss, reason = "counts below 2^53")]
        let v = v as f64;
        ctx.env
            .events
            .metric(None, &format!("synth.logic_opt.{name}"), v);
    }
}

/// The counts of the pass `late_cofactor` as metrics `synth.late_cofactor.<name>` (the gain in
/// fs, the latest root in gate units).
fn late_metrics(ctx: &mut Ctx, report: &StepReport) {
    let l = &report.late;
    #[allow(
        clippy::cast_precision_loss,
        reason = "counts and a gain in fs, far below 2^53"
    )]
    let rows = [
        ("roots", f64::from(l.roots)),
        ("gainers", f64::from(l.gainers)),
        ("replaced", f64::from(l.replaced)),
        ("over_budget", f64::from(l.over_budget)),
        ("lost", f64::from(l.lost)),
        ("charged", f64::from(l.charged)),
        ("select_readers", f64::from(l.select_readers)),
        ("over_window", f64::from(l.over_window)),
        ("made", f64::from(l.made)),
        ("gain_fs", l.gain_fs as f64),
        ("worst_slack_fs", l.worst_slack_fs as f64),
        ("rounds", f64::from(l.rounds)),
        ("worst_before", f64::from(l.worst_before)),
        ("worst_after", f64::from(l.worst_after)),
    ];
    for (name, v) in rows {
        ctx.env
            .events
            .metric(None, &format!("synth.late_cofactor.{name}"), v);
    }
}

/// The entries of the plan that `relax_area` at entry `at` runs once more: the entries before it,
/// without `late_cofactor`. That pass acts on the roots with a negative slack and the gate of
/// `relax_area` passes only on a met design, and the second run would otherwise make a trial map
/// of its own.
fn script_entries(
    plan: &craft_api::pipeline::PipelinePlan,
    entries: &[usize],
    at: usize,
) -> Vec<usize> {
    entries
        .iter()
        .copied()
        .take_while(|&e| e != at)
        .filter(|&e| plan.passes[e].name != LateCofactor::META.name)
        .collect()
}

/// The commands of the entries `entries` of the plan, in order, as the script that `relax_area`
/// runs once more: each built as the first run builds it, with its occurrence in the plan.
fn script_of(
    plan: &craft_api::pipeline::PipelinePlan,
    entries: &[usize],
    env: &craft_kernel::Env,
    knobs: &LogicOptKnobs,
    lib: &Arc<MatchLib>,
) -> Result<Vec<Step>, Diagnostic> {
    let mut out = Vec::new();
    for &j in entries {
        let values = plan.values_at(j, &env.knobs);
        let keep_mux = knobs.keep_mux.then_some(lib);
        let name = plan.passes[j].name.as_str();
        if let Some(step) = Step::build(name, &values, plan.occurrence(j), keep_mux)? {
            out.push(step);
        }
    }
    Ok(out)
}

/// The gates of every module of `ir`, each module exported as one AIG.
fn census_of(ir: &BitIr) -> Result<Census, Diagnostic> {
    let mut total = Census::default();
    for m in ir.modules() {
        let job = module_job(ir, m)?;
        let (aig, _) = export_job(ir, &job)?;
        total = total.plus(census(&aig));
    }
    Ok(total)
}

impl Command<Ctx> for LogicOptCmd {
    type Params = LogicOptParams;
    type Output = LogicOptimisation;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "synth.logic_opt",
            "Optimise the Bit IR with the native passes",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "logic_opt",
                "synth",
                "map",
                "opt",
                "timing",
                "wire",
                "run.self_check",
            ],
            &[],
        )
        .with_description(
            "Optimises the logic between the cut points of the Bit IR as a pipeline of passes, one pass for each command of the script, each on the whole stored body of the module and ending in a compaction of its rows. The pipeline is the `pipeline` key of the step or the default one: `expand_xor` (every XOR row as three AND rows, the form the passes after it see), then `balance, rewrite, refactor, balance, rewrite, rewrite{zeros=true}, balance, refactor{zeros=true}, rewrite{zeros=true}, balance, resub{k=6,n=2}, fraig, dc2` (ABC: `balance; rewrite; refactor; balance; rewrite; rewrite -z; balance; refactor -z; rewrite -z; balance; resub -K 6 -N 2; &fraig -x -C <logic_opt.conflicts>; &dc2`). The sweep `fraig` merges the nodes that SAT proves equal, with at most `logic_opt.conflicts` conflicts at a node; `dc2` is heavy rewriting of the AIG. After that script come `fx`, the thirteen commands of the script once more and a last `balance`, because `dc2` does not hold the levels. Then come `late_cofactor` (`logic_opt.late_cofactor`, on by default) and, as the last entry, `relax_area` (`logic_opt.relax_area`, on by default): it maps the Bit IR once in a trial and, when the worst slack of the trial is at least `logic_opt.relax_area_margin` of the longest clock period, ends the adders and carry chains with an operand that is all constant and runs the commands of the entries before it once more with the don't-care step of `fx` on (`expand_xor` first); otherwise it changes nothing and gives a note (`SYN0934`, `SYN0937`, `SYN0938`; `SYN0939` and no trial map when nothing is left to apply). A pipeline that names it before the last entry is `SYN0940`. `fx` works on the gates without a region tag, by unit: it covers the unit by cuts of four inputs for area, extracts the common divisors of the nodes of the cover (single cubes of two literals and sums of two cubes), builds AND gates again and runs `dc2`; a round is kept only when the unit has fewer AND gates after it, and a unit gets at most `logic_opt.fx_rounds` rounds. A pass that leaves the pipeline is not run, so the pipeline text is the one way to choose the passes; `late_cofactor` and `relax_area` also need their knobs. Flops, latches, clock gates, cells and instances are never changed. Gates of an array region or of an arithmetic region, and with `logic_opt.keep_mux` the four-way multiplexer shapes that the library has a cell for, are left alone by every command.\n\n\
            Each pass runs in parallel on the whole body and gives the same result at any thread count. It has its own phase and its own metric keys (`synth.<pass>.<k>.*`), numbered by its place among the entries of its name. A role of an arithmetic region that a compaction would drop is taken out first and noted (`SYN0918`, `SYN0921`, `SYN0923`); the regions that `relax_area` ended and those that lost a boundary signal are dissolved at the end of the stage. With `run.self_check` each pass is compared with its input by simulation. The pass count, the count of the regions `relax_area` ended (`adders_dissolved`) and the gate counts before and after are in the output; the area is estimated by pricing each AND at the smallest usable 2-input AND cell in any phase and each XOR at the smallest usable XOR or XNOR cell, an XOR being found by its shape of three ANDs. A pass that fails is an error and the design is as it was. `synth.check` and the external checker decide equivalence.\n\n\
            The pass `late_cofactor` maps the Bit IR once in a trial (the area cover, then the timing remap of the flow) and times it with the step model and the constraints of the design. It acts only when the worst slack of that trial is below minus `logic_opt.late_cofactor_margin` of the longest clock period; with a smaller miss it changes nothing and gives the note `SYN0945` (with no clock period the gate does not apply, note `SYN0946`). Its roots are the nodes that a register, a port or a cell reads whose net misses its required time there by at least `logic_opt.late_cofactor_min_miss` gate units (one unit is the delay of the smallest usable 2-input AND cell at the reference load of the step model); with none (a design that meets its constraints or is within reach of them, or no clock) it changes nothing and gives the note `SYN0931`; when nodes miss and none of them is a gate the pass may rebuild that a register, a port or a cell reads (a gate of an arithmetic or array region stays as it is), it changes nothing and gives the note `SYN0942`. The arrivals are the unit levels of the Bit IR (every cut point at 0, a gate one unit above its latest fanin); with `logic_opt.late_cofactor_unit_levels` off, a node with a net in the trial takes the arrival of that net in gate units. Each root is cofactored on the late signal of its cone (at most `logic_opt.late_cofactor_depth` levels and `logic_opt.late_cofactor_window` gates between them, `logic_opt.late_cofactor_candidates` signals tried) whose select gives the earliest root: the root becomes `x ? f|x=1 : f|x=0`. The trials run in parallel; a trial gains its arrival gain, at most the negative slack of its root, and the trials of at least `logic_opt.late_cofactor_min_gain` levels are committed by gain per gate made until `logic_opt.late_cofactor_budget_pct` of the AND gates of the module is made, in at most `logic_opt.late_cofactor_rounds` rounds. A commit reads the late signal as later by the stages of a buffer tree (stage gain `timing.gain_target`) for all its readers, the selects of the roots committed before included, and leaves a root whose gain falls below the least gain with that charge. The note `SYN0930` gives the counts of each module with a root.",
        )
        .with_see_also(&["synthesize", "lib.load"])
        .with_diagnostics(&[
            "SYN0001", "SYN0002", "SYN0005", "SYN0006", "SYN0206", "SYN0207", "SYN0301", "SYN0303",
            "SYN0918", "SYN0921", "SYN0923", "SYN0924", "SYN0925", "SYN0926", "SYN0927", "SYN0930",
            "SYN0931", "SYN0932", "SYN0933", "SYN0934", "SYN0935", "SYN0937", "SYN0938", "SYN0939",
            "SYN0940", "SYN0941", "SYN0942", "SYN0945", "SYN0946", "SYN0947", "OPT0235", "OPT0236", "OPT0237", "TIM0001", "TIM0828", "APP1439",
            "TIM0824",
        ])
        .with_undoable(true)
        .with_cancellable(true)
        .with_phases(&[
            "expand_xor",
            "balance",
            "rewrite",
            "refactor",
            "resub",
            "fraig",
            "dc2",
            "fx",
        ])
        .with_optional_phases(&[
            "late_cofactor",
            "late_cofactor_trial",
            "relax_area",
            "dissolve_adders",
            "relax_area_trial",
            "trial_map",
            "trial_remap",
            "trial_time",
            "unit_remap",
            "unit_time",
            "region_gates",
            "bounds",
            "grow",
            "import",
            "cover",
            "splice",
            "flops",
            "flop_price",
            "demands",
            "cuts",
            "pairs",
            "candidates",
            "flow",
            "references",
            "emit",
            "write",
            "check",
            "size",
            "sync",
            "recover",
            "unit_boundary",
            "rewrite_check",
            "sweep_simulation",
            "sweep_first_pass",
            "sweep_pairs",
            "sweep_shards",
            "sweep_apply",
            "sweep_flush",
            "sweep_settle",
            "sweep_drain",
            "sweep_round_calls",
            "sweep_round_cone_nodes",
            "sweep_round_cex_walk",
            "sweep_round_conflicts",
            "sweep_round_shards",
        ])
        .with_summary(&["synth.logic_opt.aig_ands_after", "synth.logic_opt.area_after_um2"])
        .with_facts(
            contract("synth.logic_opt").requires,
            contract("synth.logic_opt").provides,
            contract("synth.logic_opt").invalidates,
        )
    }

    #[allow(
        clippy::too_many_lines,
        reason = "plan, subject, passes, report, commit"
    )]
    fn run(&self, ctx: &mut Ctx, _: LogicOptParams) -> Result<LogicOptimisation, Diagnostic> {
        ctx.env.job.check()?;
        let plan = ctx
            .env
            .pipeline_plan_or(crate::pipelines::LOGIC_OPT.default_plan());
        // The entries of the stage, in the order of the plan. The step's pipeline may leave them
        // out: nothing is optimised.
        let entries: Vec<usize> = (0..plan.passes.len())
            .filter(|&i| {
                let n = plan.passes[i].name.as_str();
                n == ExpandXor::META.name
                    || n == LateCofactor::META.name
                    || n == RelaxArea::META.name
                    || LogicCommand::METAS.iter().any(|m| m.name == n)
            })
            .collect();
        if entries.is_empty() {
            // No pass ran, so no trial map: the room of an earlier run is not this run's.
            let stale = ctx
                .db
                .snapshot()
                .design
                .ext::<sc_synth::RelaxRecord>(&sc_synth::RELAX_AREA)
                .is_some();
            if stale {
                let mut t = ctx.db.begin();
                t.remove_extension(&sc_synth::RELAX_AREA);
                let _ = t.commit("synth.logic_opt");
            }
            return Ok(LogicOptimisation::default());
        }
        // The second run of `relax_area` numbers its commands on after the first run, which is
        // unique only when no entry follows it.
        if let Some(at) = plan
            .passes
            .iter()
            .position(|p| p.name == RelaxArea::META.name)
            && at + 1 != plan.passes.len()
        {
            return Err(Diagnostic::new(
                SYN0940,
                format!(
                    "the pipeline of the stage `logic_opt` names `relax_area` at entry {} of {}: it must be the last entry",
                    at + 1,
                    plan.passes.len()
                ),
            ));
        }
        let snap = ctx.db.snapshot();
        let design = &snap.design;
        let Some(bit) = design.ext::<BitIr>(&BIT) else {
            return Err(Diagnostic::new(
                SYN0206,
                "the design holds no Bit IR: run the stage `lower` of `synthesize` first",
            ));
        };
        let Some(libs) = design.libs.clone() else {
            return Err(Diagnostic::new(
                SYN0207,
                "the design holds no library set: run `lib.load` first",
            ));
        };
        let knobs = LogicOptKnobs::from_values(&ctx.env.knobs)?;
        let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
            Ok(d) => d,
            Err(diags) => return Err(fail_in(&mut ctx.env, diags, "reading synth.dont_use")),
        };
        let lib = match MatchLib::new(&libs, &dont_use) {
            Ok(l) => Arc::new(l),
            Err(diags) => {
                return Err(fail_in(&mut ctx.env, diags, "reading the usable library"));
            }
        };
        let prices = Prices::of(&lib)?;
        let mut subject = BitSubject {
            ir: bit.clone(),
            regions: design.dp_regions.clone(),
            libs: design.libs.clone(),
            tops: Vec::new(),
            kept: Vec::new(),
        };
        let before = census_of(&subject.ir)?;
        let mut lost: Vec<DpRegionId> = Vec::new();
        let mut dissolved: Vec<DpRegionId> = Vec::new();
        let mut steps: Vec<StepReport> = Vec::new();
        let mut ran: u32 = 0;
        // What the trial map of `relax_area` found; `None` when the pass made no trial.
        let mut room: Option<sc_synth::Room> = None;
        for &i in &entries {
            ctx.env.job.check()?;
            let (values, occurrence) = ctx.env.pass_knobs_at(&plan, i);
            if plan.passes[i].name == RelaxArea::META.name {
                // Off, the pass is not run: the Bit IR is the one of the entries before it.
                if !knobs.relax_area {
                    continue;
                }
                // The script that runs again is the commands of the entries before this one.
                let before = script_entries(&plan, &entries, i);
                let script = script_of(&plan, &before, &ctx.env, &knobs, &lib)?;
                let mut pass = RelaxArea::new(&ctx.db, lib.clone(), script);
                run_pass_at(
                    &mut ctx.env,
                    occurrence,
                    &mut pass,
                    &mut subject,
                    &RewriteRefinement,
                )?;
                ran += 1;
                room = pass.report.room;
                dissolved.extend(pass.report.ended.iter().copied());
                lost.extend(pass.report.lost.iter().copied());
                steps.append(&mut pass.report.steps);
                continue;
            }
            if plan.passes[i].name == ExpandXor::META.name {
                let mut pass = ExpandXor::default();
                run_pass_at(
                    &mut ctx.env,
                    occurrence,
                    &mut pass,
                    &mut subject,
                    &RewriteRefinement,
                )?;
                ran += 1;
                lost.extend(pass.report.lost.iter().copied());
                continue;
            }
            if plan.passes[i].name == LateCofactor::META.name {
                // Off, the pass is not run: the Bit IR is the one of the entries before it.
                if !knobs.late_cofactor {
                    continue;
                }
                let mut report = {
                    let mut pass = LateCofactor::new(&ctx.db);
                    if knobs.keep_mux {
                        pass = pass.with_keep_mux(lib.clone());
                    }
                    let check = pass.check();
                    run_pass_at(&mut ctx.env, occurrence, &mut pass, &mut subject, &check)?;
                    std::mem::take(&mut pass.report)
                };
                ran += 1;
                late_metrics(ctx, &report);
                for d in std::mem::take(&mut report.notes) {
                    ctx.env.emit(d);
                }
                lost.extend(report.lost.iter().copied());
                steps.push(report);
                continue;
            }
            // Each option is read by the pass that has it, so an option the pass does not have
            // (`zeros` on `balance`) stays unread and is refused at the end of the step.
            let mut pass = LogicCommand::from_knobs(&plan.passes[i].name, &values)?;
            pass.occurrence = occurrence;
            if knobs.keep_mux {
                pass = pass.with_keep_mux(lib.clone());
            }
            let check = pass.check();
            run_pass_at(&mut ctx.env, occurrence, &mut pass, &mut subject, &check)?;
            ran += 1;
            for d in std::mem::take(&mut pass.report.notes) {
                ctx.env.emit(d);
            }
            lost.extend(pass.report.lost.iter().copied());
            steps.push(pass.report);
        }
        dissolved.sort_unstable();
        dissolved.dedup();
        let adders_dissolved = u32::try_from(dissolved.len()).unwrap_or(u32::MAX);
        lost.extend(dissolved);
        lost.sort_unstable();
        lost.dedup();
        let after = census_of(&subject.ir)?;
        let out = LogicOptimisation {
            passes: ran,
            adders_dissolved,
            aig_ands_before: before.aig_ands,
            aig_ands_after: after.aig_ands,
            and_before: before.ands,
            xor_before: before.xors,
            and_after: after.ands,
            xor_after: after.xors,
            area_before_um2: prices.area(before),
            area_after_um2: prices.area(after),
        };
        record(ctx, &out);
        record_steps(ctx, &steps);
        let work = Arc::new(subject.ir);
        let mut t = ctx.db.begin();
        if let Err(e) = t.set_extension(work.clone() as Arc<dyn craft_db::Extension>) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        // The room of this run replaces the one of an earlier run; a run with no trial map
        // leaves none, so the stage `map` never reads the room of another Bit IR.
        match room {
            Some(r) => {
                let rec = Arc::new(sc_synth::RelaxRecord::of(r));
                if let Err(e) = t.set_extension(rec as Arc<dyn craft_db::Extension>) {
                    drop(t);
                    return Err(Diagnostic::from(e));
                }
            }
            None => {
                t.remove_extension(&sc_synth::RELAX_AREA);
            }
        }
        // A region that `relax_area` ended or that lost a boundary signal ends here, with
        // its note.
        match super::marks::dissolve_regions(&mut t, &lost) {
            Ok(notes) => {
                for n in notes {
                    ctx.env.emit(n);
                }
            }
            Err(e) => {
                drop(t);
                return Err(e);
            }
        }
        let _ = t.commit("synth.logic_opt");
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The second run of `relax_area` is the script entries before it: `late_cofactor` is in the
    /// default plan before it and is not one of them, nor is `relax_area` itself.
    #[test]
    fn the_script_of_relax_area_leaves_out_late_cofactor() {
        let plan = crate::pipelines::LOGIC_OPT.default_plan();
        let names: Vec<&str> = plan.passes.iter().map(|p| p.name.as_str()).collect();
        let n = names.len();
        assert_eq!(&names[n - 2..], ["late_cofactor", "relax_area"]);
        let entries: Vec<usize> = (0..n).collect();
        let script = script_entries(&plan, &entries, n - 1);
        assert_eq!(script.len(), n - 2);
        assert_eq!(script, (0..n - 2).collect::<Vec<_>>());
        assert!(script.iter().all(|&e| names[e] != "late_cofactor"));
    }

    /// Each cut-set count of a step report has its own value, so a metric that reads another field
    /// or is missing differs; the sums add the steps and the two maxima take the larger.
    #[test]
    fn the_cut_set_metrics_are_wired_to_their_fields() {
        let step = |k: u64| StepReport {
            cut_sets_made: 10 * k + 1,
            cut_sets_made_again: 10 * k + 2,
            cut_sets_made_after_free: 10 * k + 3,
            cut_sets_made_after_drop: 10 * k + 4,
            cut_sets_made_stale: 10 * k + 5,
            cut_sets_freed: 10 * k + 6,
            cut_sets_held_peak: 10 * k + 7,
            largest_unit: 10 * k + 8,
            ..StepReport::default()
        };
        let counts = step_counts(&[step(1), step(3)]);
        let get = |name: &str| counts.iter().find(|(n, _)| *n == name).map(|&(_, v)| v);
        assert_eq!(get("cut_sets_made"), Some(11 + 31));
        assert_eq!(get("cut_sets_made_again"), Some(12 + 32));
        assert_eq!(get("cut_sets_made_after_free"), Some(13 + 33));
        assert_eq!(get("cut_sets_made_after_drop"), Some(14 + 34));
        assert_eq!(get("cut_sets_made_stale"), Some(15 + 35));
        assert_eq!(get("cut_sets_freed"), Some(16 + 36));
        assert_eq!(
            get("cut_sets_held_peak"),
            Some(37),
            "the largest of the steps"
        );
        assert_eq!(get("largest_unit"), Some(38), "the largest of the steps");
    }
}
