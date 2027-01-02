//! The netlist passes of this crate that run on an IR text: [`run_netlist`] runs a pipeline of
//! them (`netlist(repair_design)`) on a database that holds a netlist, through the runner of
//! `craft-pass` on a [`sc_synth::NetlistSubject`], as `sc_synth::host::run_netlist` does for the
//! passes of `sc-synth`. `pass.run` calls it for a netlist text whose pipeline names one of them.
//!
//! The environment is the hosted one of `sc-synth` (`sc_synth::host::host_env`, self-checks on)
//! with the defaults of the knobs the passes read (`opt`, `opt.buffer`, `opt.repair_design`,
//! `timing`, `wire`, `timing.hfn`, and for the trial placement `synth.wire`, `place.global` and
//! `place.mlg`). The options of a pass are the knobs of its group.

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobDef, KnobValue, Knobs as _};
use craft_db::Db;
use craft_pass::{IrKind, Item, NoCheck, PassMeta, Pipeline, run_pass};
use sc_synth::codes::{SYN1501, SYN1502, SYN1503, SYN1504, SYN1505, SYN1507};
use sc_synth::netlist::with_subject;

use crate::RepairDesign;
use crate::buffering::{
    BufferTrees, BufferTrial, LogicalTrees, Rebuffer, RemoveBuffers, ScopeParam, Select,
};
use crate::engine::RepairSetup;
use crate::hold::{HoldParams, RepairHold};
use crate::joint::SizeJoint;
use crate::recover::RecoverArea;
use crate::recover_buffers::RecoverBuffers;
use crate::remap::RemapTiming;
use crate::restructure::{RestructureOut, RestructureTiming};
use crate::size::{SizeBand, SizeSetup};

/// The passes of this crate that run on a netlist text.
pub const NETLIST_PASSES: &[PassMeta] = &[
    RepairDesign::META,
    RemapTiming::META,
    RepairSetup::META,
    RestructureTiming::META,
    LogicalTrees::META,
    BufferTrial::META,
    BufferTrees::META,
    RemoveBuffers::META,
    Rebuffer::META,
    RepairHold::META,
    RecoverArea::META,
    RecoverBuffers::META,
    SizeSetup::META,
    SizeBand::META,
    SizeJoint::META,
];

/// The options of `repair_design` and the knobs they set: `legalize` (a boolean, the pass places
/// the cells it adds), `max_wire_length_um` (`opt.repair_design.max_wire_length_um`),
/// `max_fanout` (`opt.max_fanout`), `slew_margin` and `cap_margin` (`opt.buffer.*`).
const REPAIR_DESIGN_OPTIONS: &[(&str, &str)] = &[
    ("max_wire_length_um", "opt.repair_design.max_wire_length_um"),
    ("max_fanout", "opt.max_fanout"),
    ("slew_margin", "opt.buffer.slew_margin"),
    ("cap_margin", "opt.buffer.cap_margin"),
];

/// The options of `repair_setup` and the knobs they set: `legalize` (a boolean, the pass places the
/// cells it changes), `wire` and `delay_calc` (`timing.wire`, `timing.delay_calc`), `setup_margin` (`opt.repair_timing.setup_margin`, in ps), `patience`
/// and `max_passes` (`opt.repair_timing.*`, the stop of a phase), `wns_band_pct`
/// (`opt.repair_timing.wns_band_pct`, the band of the judgement), `stuck_passes`, `revisits` and `retries`
/// (`opt.repair_timing.*`, when an endpoint is left, how often the worst one is taken up
/// again and how often it is started again before it is left), `crit_window_pct` (`opt.repair_timing.crit_window_pct`, the window of the worst
/// slack the repair works in while the target is missed), `stall_rounds` and `stall_area_bound` (`opt.repair_timing.*`, the rebuffer where
/// the repair stalls), `max_fanout` (`opt.max_fanout`),
/// `slew_margin` and `cap_margin` (`opt.buffer.*`).
const REPAIR_SETUP_OPTIONS: &[(&str, &str)] = &[
    ("wire", "timing.wire"),
    ("delay_calc", "timing.delay_calc"),
    ("setup_margin", "opt.repair_timing.setup_margin"),
    ("patience", "opt.repair_timing.patience"),
    ("max_passes", "opt.repair_timing.max_passes"),
    ("wns_band_pct", "opt.repair_timing.wns_band_pct"),
    ("stuck_passes", "opt.repair_timing.stuck_passes"),
    ("revisits", "opt.repair_timing.revisits"),
    ("retries", "opt.repair_timing.retries"),
    ("crit_window_pct", "opt.repair_timing.crit_window_pct"),
    ("stall_rounds", "opt.repair_timing.stall_rounds"),
    ("stall_area_bound", "opt.repair_timing.stall_area_bound"),
    ("max_fanout", "opt.max_fanout"),
    ("slew_margin", "opt.buffer.slew_margin"),
    ("cap_margin", "opt.buffer.cap_margin"),
];

/// The options of `restructure_timing` and the knobs they set: `rounds`, `band_pct` and
/// `region_cost` (`opt.restructure.*`), `halo` and `multi_output` (`map.scope_halo`,
/// `map.multi_output`), `multi_output_critical` (`map.multi_output_critical`), `wns_band_pct` (`opt.repair_timing.wns_band_pct`, the band of the
/// judge), `wire` and `delay_calc` (`timing.wire`, `timing.delay_calc`), `dont_use` (a list of
/// name patterns, `synth.dont_use`), `sop` (`opt.restructure.sop`), `cell_gain`
/// (`map.cell_gain`, the gain a cover prices a cell at), `size_new`
/// (`opt.restructure.size_new`), `region_judge`
/// (`opt.restructure.region_judge`), `judge_total` (`opt.restructure.judge_total`), `repair_rounds`
/// and `repair_rebuffer` (`opt.restructure.*`), `area_bound`
/// (`opt.rebuffer.area_bound`, which the rebuffer of a repair round does not read) and the options of
/// the setup repair that end one call of it early (`max_passes`, `stuck_passes`, `patience`,
/// `stall_rounds`, `crit_window_pct`: `opt.repair_timing.*`), so that a later call of it still
/// gains, and `setup_margin` (`opt.repair_timing.setup_margin`, in ps: the slack the phase and
/// its repairs work to).
const RESTRUCTURE_OPTIONS: &[(&str, &str)] = &[
    ("rounds", "opt.restructure.rounds"),
    ("band_pct", "opt.restructure.band_pct"),
    ("region_cost", "opt.restructure.region_cost"),
    ("halo", "map.scope_halo"),
    ("multi_output", "map.multi_output"),
    ("multi_output_critical", "map.multi_output_critical"),
    ("wns_band_pct", "opt.repair_timing.wns_band_pct"),
    ("wire", "timing.wire"),
    ("delay_calc", "timing.delay_calc"),
    ("dont_use", "synth.dont_use"),
    ("sop", "opt.restructure.sop"),
    ("cell_gain", "map.cell_gain"),
    ("size_new", "opt.restructure.size_new"),
    ("region_judge", "opt.restructure.region_judge"),
    ("judge_total", "opt.restructure.judge_total"),
    ("repair_rounds", "opt.restructure.repair_rounds"),
    ("repair_rebuffer", "opt.restructure.repair_rebuffer"),
    ("area_bound", "opt.rebuffer.area_bound"),
    ("max_passes", "opt.repair_timing.max_passes"),
    ("stuck_passes", "opt.repair_timing.stuck_passes"),
    ("patience", "opt.repair_timing.patience"),
    ("stall_rounds", "opt.repair_timing.stall_rounds"),
    ("crit_window_pct", "opt.repair_timing.crit_window_pct"),
    ("setup_margin", "opt.repair_timing.setup_margin"),
];

/// The options of `remap_timing` and the knobs they set: `decompose`
/// (`opt.remap_timing.decompose`), `widen` (`opt.remap_timing.widen`) and `wns_band_pct` (`opt.repair_timing.wns_band_pct`, the tie
/// band of the two ways of a round), `critical` and `critical_percent` (`map.critical`,
/// `map.critical_percent`: the seeds of a round, for the cases of the units) and `cell_gain`
/// (`map.cell_gain`, the gain a cover prices a cell at), `multi_output_critical`
/// (`map.multi_output_critical`, no cell with two outputs and one drive inside the critical
/// range) and
/// `rounds` (`opt.remap_timing.rounds`). Its other knobs (`opt.remap_timing.*`, `map.*`) are
/// at their defaults.
const REMAP_OPTIONS: &[(&str, &str)] = &[
    ("decompose", "opt.remap_timing.decompose"),
    ("widen", "opt.remap_timing.widen"),
    ("wns_band_pct", "opt.repair_timing.wns_band_pct"),
    ("critical", "map.critical"),
    ("critical_percent", "map.critical_percent"),
    ("cell_gain", "map.cell_gain"),
    ("multi_output_critical", "map.multi_output_critical"),
    ("rounds", "opt.remap_timing.rounds"),
];

/// The options of `size_setup` and the knobs they set: `max_passes` (`opt.sizing.max_passes`),
/// `setup_margin` and `ripple_ps` (`opt.repair_timing.*`), `max_fanout` (`opt.max_fanout`),
/// `slew_margin` and `cap_margin` (`opt.buffer.*`), `wire` and `delay_calc` (`timing.wire`,
/// `timing.delay_calc`).
const SIZE_OPTIONS: &[(&str, &str)] = &[
    ("max_passes", "opt.sizing.max_passes"),
    ("band_pct", "opt.sizing.band_pct"),
    ("band_passes", "opt.sizing.band_passes"),
    ("band_rungs", "opt.sizing.band_rungs"),
    ("band_joint", "opt.sizing.band_joint"),
    ("band_slew", "opt.sizing.band_slew"),
    ("band_isolate", "opt.sizing.band_isolate"),
    ("band_min_gain_pct", "opt.sizing.band_min_gain_pct"),
    ("band_gain_passes", "opt.sizing.band_gain_passes"),
    ("setup_margin", "opt.repair_timing.setup_margin"),
    ("ripple_ps", "opt.repair_timing.ripple_ps"),
    ("max_fanout", "opt.max_fanout"),
    ("slew_margin", "opt.buffer.slew_margin"),
    ("cap_margin", "opt.buffer.cap_margin"),
    ("wire", "timing.wire"),
    ("delay_calc", "timing.delay_calc"),
];

/// The options of `size_joint` and the knobs they set: `joint_passes`, `joint_zone_pct`,
/// `joint_area_weight`, `joint_sharpness` and `joint_margin_share` (`opt.sizing.*`),
/// `setup_margin` and `ripple_ps` (`opt.repair_timing.*`), `max_fanout` (`opt.max_fanout`),
/// `slew_margin` and `cap_margin` (`opt.buffer.*`), `wire` and `delay_calc` (`timing.wire`,
/// `timing.delay_calc`).
const JOINT_OPTIONS: &[(&str, &str)] = &[
    ("joint_passes", "opt.sizing.joint_passes"),
    ("joint_zone_pct", "opt.sizing.joint_zone_pct"),
    ("joint_area_weight", "opt.sizing.joint_area_weight"),
    ("joint_sharpness", "opt.sizing.joint_sharpness"),
    ("joint_margin_share", "opt.sizing.joint_margin_share"),
    ("setup_margin", "opt.repair_timing.setup_margin"),
    ("ripple_ps", "opt.repair_timing.ripple_ps"),
    ("max_fanout", "opt.max_fanout"),
    ("slew_margin", "opt.buffer.slew_margin"),
    ("cap_margin", "opt.buffer.cap_margin"),
    ("wire", "timing.wire"),
    ("delay_calc", "timing.delay_calc"),
];

/// The options of `recover_area` and the knobs they set, besides `legalize` (a boolean: the step
/// keeps the placement legal, so a cell takes only a member that fits its footprint): `max_passes`
/// (`opt.recovery.max_passes`), `setup_margin` and `ripple_ps` (`opt.repair_timing.*`), `max_fanout`
/// (`opt.max_fanout`), `slew_margin` and `cap_margin` (`opt.buffer.*`), `wire` and `delay_calc`
/// (`timing.wire`, `timing.delay_calc`).
const RECOVER_OPTIONS: &[(&str, &str)] = &[
    ("max_passes", "opt.recovery.max_passes"),
    ("setup_margin", "opt.repair_timing.setup_margin"),
    ("ripple_ps", "opt.repair_timing.ripple_ps"),
    ("max_fanout", "opt.max_fanout"),
    ("slew_margin", "opt.buffer.slew_margin"),
    ("cap_margin", "opt.buffer.cap_margin"),
    ("wire", "timing.wire"),
    ("delay_calc", "timing.delay_calc"),
];

/// The options of `recover_buffers` and the knobs they set, besides `legalize` (a boolean that
/// changes nothing: the pass places no cell, and a removal keeps a legal placement legal):
/// `max_passes` (`opt.recovery.max_passes`), `setup_margin` and `ripple_ps`
/// (`opt.repair_timing.*`), `max_fanout` (`opt.max_fanout`), `slew_margin` and `cap_margin`
/// (`opt.buffer.*`), `wire` and `delay_calc` (`timing.wire`, `timing.delay_calc`): those of
/// `recover_area`.
const RECOVER_BUFFERS_OPTIONS: &[(&str, &str)] = RECOVER_OPTIONS;

/// The options of `repair_hold` and the knobs they set, besides `legalize` and `max_rounds` (the
/// most rounds, 0 is `OPT0067`; not given: `opt.repair_timing.hold_rounds`): `ripple_ps`
/// (`opt.repair_timing.ripple_ps`), `wire` and
/// `delay_calc` (`timing.wire`, `timing.delay_calc`) and `limit_share` (`opt.buffer.limit_share`).
const REPAIR_HOLD_OPTIONS: &[(&str, &str)] = &[
    ("ripple_ps", "opt.repair_timing.ripple_ps"),
    ("wire", "timing.wire"),
    ("delay_calc", "timing.delay_calc"),
    ("limit_share", "opt.buffer.limit_share"),
];

/// The options of `buffer_trees` and the knobs they set, besides `select` (`"threshold"` or
/// `"stage"`): `threshold` (`timing.hfn.threshold`, the terminals that make a net high-fanout),
/// `max_fanout` (`opt.max_fanout`), `mode` (`opt.buffer.mode`), `timing_trees`
/// (`opt.buffer.timing_trees`), `gain_trees` (`opt.buffer.gain_trees`) and `gain_fanout`
/// (`opt.buffer.gain_fanout`).
const BUFFER_TREES_OPTIONS: &[(&str, &str)] = &[
    ("threshold", "timing.hfn.threshold"),
    ("max_fanout", "opt.max_fanout"),
    ("mode", "opt.buffer.mode"),
    ("timing_trees", "opt.buffer.timing_trees"),
    ("gain_trees", "opt.buffer.gain_trees"),
    ("gain_fanout", "opt.buffer.gain_fanout"),
];

/// The options of `rebuffer` and the knobs they set: `isolate` (`opt.rebuffer.isolate`),
/// `failing_only` (`opt.rebuffer.failing_only`), `area_bound` (`opt.rebuffer.area_bound`),
/// `dp_sinks` (`opt.buffer.dp_sinks`), `wire` and `delay_calc` (`timing.wire`,
/// `timing.delay_calc`).
const REBUFFER_OPTIONS: &[(&str, &str)] = &[
    ("isolate", "opt.rebuffer.isolate"),
    ("failing_only", "opt.rebuffer.failing_only"),
    ("area_bound", "opt.rebuffer.area_bound"),
    ("dp_sinks", "opt.buffer.dp_sinks"),
    ("wire", "timing.wire"),
    ("delay_calc", "timing.delay_calc"),
];

fn knob_defs() -> Vec<KnobDef> {
    let mut k = Vec::new();
    k.extend(crate::OptKnobs::defs());
    k.extend(crate::OptBufferKnobs::defs());
    k.extend(crate::OptRepairDesignKnobs::defs());
    k.extend(crate::OptRebufferKnobs::defs());
    k.extend(crate::OptRemapTimingKnobs::defs());
    k.extend(crate::OptRepairTimingKnobs::defs());
    k.extend(crate::OptRestructureKnobs::defs());
    k.extend(crate::OptRecoveryKnobs::defs());
    k.extend(crate::OptSizingKnobs::defs());
    k.extend(sc_synth::MapKnobs::defs());
    k.extend(sc_synth::SynthKnobs::defs());
    k.extend(sc_timing::TimingKnobs::defs());
    k.extend(sc_timing::WireKnobs::defs());
    k.extend(sc_timing::HfnKnobs::defs());
    k.extend(sc_synth::WireTrialKnobs::defs());
    k.extend(sc_place::knobs::PlaceGlobalKnobs::defs());
    k.extend(sc_place::knobs::PlaceMlgKnobs::defs());
    k.push(craft_kernel::backend_knob("sta"));
    k.push(craft_kernel::backend_knob("place"));
    k
}

/// Runs the netlist pipeline `pipeline` (`netlist(repair_design)`) on `db`, which holds the
/// netlist; `wire_rc` is the resistance and capacitance per um of the wire of the text, when it
/// gives them. Each pass runs through the runner with its self-check; a failed pass takes its
/// commit back. The notes and warnings of the passes come back in order.
///
/// # Errors
/// `SYN1501` to `SYN1505` and `SYN1507` for the pipeline and its options, and whatever the
/// runner and the pass raise.
pub fn run_netlist(
    db: &mut Db,
    pipeline: &str,
    wire_rc: Option<(f64, f64)>,
) -> Result<Vec<Diagnostic>, Diagnostic> {
    run_netlist_all(db, pipeline, wire_rc).map(|(diags, _)| diags)
}

/// [`run_netlist`] and the output of each call of `restructure_timing`, in order (for the tests
/// that read its figures).
///
/// # Errors
/// As [`run_netlist`].
#[cfg(feature = "testing")]
pub fn run_netlist_out(
    db: &mut Db,
    pipeline: &str,
    wire_rc: Option<(f64, f64)>,
) -> Result<(Vec<Diagnostic>, Vec<RestructureOut>), Diagnostic> {
    run_netlist_all(db, pipeline, wire_rc)
}

/// [`run_netlist`] with the outputs of its calls of `restructure_timing`.
fn run_netlist_all(
    db: &mut Db,
    pipeline: &str,
    wire_rc: Option<(f64, f64)>,
) -> Result<(Vec<Diagnostic>, Vec<RestructureOut>), Diagnostic> {
    let parsed = parse_netlist_pipeline(pipeline)?;
    let defs = knob_defs();
    let mut env = sc_synth::host::host_env("pass.netlist");
    let reset = |env: &mut craft_kernel::Env| {
        for d in &defs {
            env.knobs.insert(d.name.clone(), d.default.clone());
        }
        if let Some((r, c)) = wire_rc {
            env.knobs
                .insert("wire.signal_r_kohm_per_um".to_owned(), KnobValue::Float(r));
            env.knobs
                .insert("wire.signal_c_ff_per_um".to_owned(), KnobValue::Float(c));
        }
    };
    let calls = calls_of(&parsed, pipeline, &defs)?;
    let mut outs = Vec::new();
    with_subject(db, |subject| {
        for call in &calls {
            reset(&mut env);
            run_call(call, subject, &mut env, &mut outs)?;
        }
        Ok::<(), Diagnostic>(())
    })?;
    let diags = env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect();
    Ok((diags, outs))
}

/// The pipeline text read and checked: one segment on the netlist with at least one pass.
fn parse_netlist_pipeline(pipeline: &str) -> Result<Pipeline, Diagnostic> {
    let parsed = Pipeline::parse(pipeline).map_err(|e| {
        Diagnostic::new(
            SYN1501,
            format!("pipeline `{pipeline}`, column {}: {}", e.column, e.message),
        )
    })?;
    if parsed.anchor != IrKind::Netlist {
        return Err(Diagnostic::new(
            SYN1502,
            format!(
                "pipeline `{pipeline}` is anchored on `{}`, but the command works on `netlist`",
                parsed.anchor.anchor()
            ),
        ));
    }
    if let Some(next) = parsed.next.first() {
        return Err(Diagnostic::new(
            SYN1507,
            format!(
                "pipeline `{pipeline}`, column {}: the segment on `{}` follows the one segment on `netlist` that the command runs",
                next.column,
                next.anchor.anchor()
            ),
        ));
    }
    if parsed.items.is_empty() {
        return Err(Diagnostic::new(
            SYN1503,
            format!(
                "pipeline `{pipeline}` names no pass; the passes are repair_design, repair_setup, restructure_timing, repair_hold, recover_area, recover_buffers, size_setup, size_band, size_joint, remap_timing, logical_trees, buffer_trial, buffer_trees, remove_buffers and rebuffer"
            ),
        ));
    }
    Ok(parsed)
}

/// Runs one call of a pass on the subject, with the knobs of its options.
fn run_call(
    call: &Call,
    subject: &mut sc_synth::NetlistSubject,
    env: &mut craft_kernel::Env,
    outs: &mut Vec<RestructureOut>,
) -> Result<(), Diagnostic> {
    match call {
        Call::RepairDesign(legalize, knobs) => {
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            let mut pass = RepairDesign::from_knobs(subject.db_mut(), &env.knobs, *legalize)?;
            run_pass(env, &mut pass, subject, &NoCheck)?;
        }
        Call::RepairSetup(legalize, knobs) => {
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            let mut pass = {
                let mut cx = craft_kernel::Cx {
                    db: subject.db_mut(),
                    env,
                };
                RepairSetup::from_knobs(&mut cx, *legalize, "optimize")?
            };
            run_pass(env, &mut pass, subject, &NoCheck)?;
        }
        Call::LogicalTrees(select, knobs) => {
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            let mut pass = LogicalTrees::default();
            if let Some(select) = select {
                pass.select = *select;
            }
            run_pass(env, &mut pass, subject, &NoCheck)?;
        }
        Call::BufferTrial(knobs) => {
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            run_pass(env, &mut BufferTrial::default(), subject, &NoCheck)?;
        }
        Call::BufferTrees(select, knobs) => {
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            let mut pass = BufferTrees {
                select: *select,
                scenario_noted: false,
                out: None,
            };
            run_pass(env, &mut pass, subject, &NoCheck)?;
        }
        Call::RepairHold(params, knobs) => {
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            let mut pass = RepairHold {
                params: *params,
                scenario_noted: false,
                out: crate::hold::RepairTimingOut::default(),
            };
            run_pass(env, &mut pass, subject, &NoCheck)?;
        }
        Call::RemoveBuffers(scope) => {
            let mut pass = RemoveBuffers {
                scope: *scope,
                out: None,
            };
            run_pass(env, &mut pass, subject, &NoCheck)?;
        }
        Call::Rebuffer(knobs) => {
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            let mut pass = Rebuffer::default();
            run_pass(env, &mut pass, subject, &NoCheck)?;
        }
        Call::RemapTiming(knobs) => {
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            run_pass(env, &mut RemapTiming::default(), subject, &NoCheck)?;
        }
        Call::RestructureTiming(knobs) => {
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            let mut pass = RestructureTiming::default();
            run_pass(env, &mut pass, subject, &NoCheck)?;
            outs.extend(pass.out);
        }
        Call::RecoverArea(legalize, knobs) => {
            for (k, v) in knobs {
                env.knobs.insert(k.clone(), v.clone());
            }
            run_pass(env, &mut RecoverArea::keeping(*legalize), subject, &NoCheck)?;
        }
        Call::RecoverBuffers(knobs) => recover_buffers_pass(env, subject, knobs)?,
        Call::SizeSetup(legalize, knobs) => size_pass(env, subject, (*legalize, false), knobs)?,
        Call::SizeBand(legalize, knobs) => size_pass(env, subject, (*legalize, true), knobs)?,
        Call::SizeJoint(legalize, knobs) => joint_pass(env, subject, *legalize, knobs)?,
    }
    Ok(())
}

/// The pass `size_joint` with the knobs of its options; `legalize` says that the step places
/// its cells, and the pass then does not run.
fn joint_pass(
    env: &mut craft_kernel::Env,
    subject: &mut sc_synth::NetlistSubject,
    legalize: bool,
    knobs: &[(String, KnobValue)],
) -> Result<(), Diagnostic> {
    for (k, v) in knobs {
        env.knobs.insert(k.clone(), v.clone());
    }
    run_pass(env, &mut SizeJoint::placing(legalize), subject, &NoCheck)?;
    Ok(())
}

/// The pass `size_setup`, or with `band` the pass `size_band`, with the knobs of its options.
fn size_pass(
    env: &mut craft_kernel::Env,
    subject: &mut sc_synth::NetlistSubject,
    (legalize, band): (bool, bool),
    knobs: &[(String, KnobValue)],
) -> Result<(), Diagnostic> {
    for (k, v) in knobs {
        env.knobs.insert(k.clone(), v.clone());
    }
    if band {
        run_pass(env, &mut SizeBand::placing(legalize), subject, &NoCheck)?;
    } else {
        run_pass(env, &mut SizeSetup::placing(legalize), subject, &NoCheck)?;
    }
    Ok(())
}

/// One call of a pass of this crate.
/// The pass `recover_buffers` with the knobs of its options set.
fn recover_buffers_pass(
    env: &mut craft_kernel::Env,
    subject: &mut sc_synth::NetlistSubject,
    knobs: &[(String, KnobValue)],
) -> Result<(), Diagnostic> {
    for (k, v) in knobs {
        env.knobs.insert(k.clone(), v.clone());
    }
    run_pass(env, &mut RecoverBuffers::default(), subject, &NoCheck)?;
    Ok(())
}

enum Call {
    /// `repair_design`: the `legalize` flag and the knobs of its options.
    RepairDesign(bool, Vec<(String, KnobValue)>),
    /// `optimize`: the `legalize` flag and the knobs of its options.
    RepairSetup(bool, Vec<(String, KnobValue)>),
    /// `remap_timing`: the knobs of its options.
    RemapTiming(Vec<(String, KnobValue)>),
    /// `restructure_timing`: the knobs of its options.
    RestructureTiming(Vec<(String, KnobValue)>),
    /// `recover_area`: the `legalize` flag (the step keeps the placement legal, so a cell takes
    /// only a member that fits its footprint) and the knobs of its options.
    RecoverArea(bool, Vec<(String, KnobValue)>),
    /// `recover_buffers`: the knobs of its options.
    RecoverBuffers(Vec<(String, KnobValue)>),
    /// `size_setup`: the knobs of its options.
    SizeSetup(bool, Vec<(String, KnobValue)>),
    /// `size_band`: whether it places its cells and the knobs of its options.
    SizeBand(bool, Vec<(String, KnobValue)>),
    /// `size_joint`: whether the step places its cells (the pass then does not run) and the
    /// knobs of its options.
    SizeJoint(bool, Vec<(String, KnobValue)>),
    /// `logical_trees`: the rule that chooses the nets (none given: the default of the pass) and the knobs of its options.
    LogicalTrees(Option<Select>, Vec<(String, KnobValue)>),
    /// `buffer_trial`: the knobs of its options.
    BufferTrial(Vec<(String, KnobValue)>),
    /// `buffer_trees`: the rule that chooses the nets and the knobs of its options.
    BufferTrees(Select, Vec<(String, KnobValue)>),
    /// `remove_buffers`: the buffers it takes out.
    RemoveBuffers(ScopeParam),
    /// `rebuffer`: the knobs of its options.
    Rebuffer(Vec<(String, KnobValue)>),
    /// `repair_hold`: what the run is asked for and the knobs of its options.
    RepairHold(HoldParams, Vec<(String, KnobValue)>),
}

/// The call of `repair_hold`: its `max_rounds` and the `legalize` flag, and the knobs of its other
/// options.
fn repair_hold_call(p: &craft_pass::PassSpec, defs: &[KnobDef]) -> Result<Call, Diagnostic> {
    let mut max_rounds = None;
    let mut rest = p.clone();
    let mut bad: Option<Diagnostic> = None;
    rest.options.retain(|(k, v)| {
        if k != "max_rounds" {
            return true;
        }
        match v {
            KnobValue::Int(n) if u32::try_from(*n).is_ok() => max_rounds = u32::try_from(*n).ok(),
            _ => {
                bad = Some(option_error(
                    p.column,
                    "repair_hold",
                    "max_rounds",
                    "a whole number",
                    v,
                ));
            }
        }
        false
    });
    if let Some(e) = bad.take() {
        return Err(e);
    }
    let (legalize, knobs) = read_options(&rest, "repair_hold", REPAIR_HOLD_OPTIONS, defs)?;
    Ok(Call::RepairHold(
        HoldParams {
            legalize,
            max_rounds,
        },
        knobs,
    ))
}

/// The call of `buffer_trees`: its `select` and the knobs of its other options.
fn buffer_trees_call(p: &craft_pass::PassSpec, defs: &[KnobDef]) -> Result<Call, Diagnostic> {
    let (select, knobs) = select_call(p, "buffer_trees", BUFFER_TREES_OPTIONS, defs)?;
    Ok(Call::BufferTrees(
        select.unwrap_or(Select::Threshold),
        knobs,
    ))
}

/// The call of `logical_trees`: its `select` and the knobs of its other options.
fn logical_trees_call(p: &craft_pass::PassSpec, defs: &[KnobDef]) -> Result<Call, Diagnostic> {
    let (select, knobs) = select_call(p, "logical_trees", LogicalTrees::META.options, defs)?;
    Ok(Call::LogicalTrees(select, knobs))
}

/// The `select` of a call (none when not given) and the knobs of its other options.
type SelectCall = (Option<Select>, Vec<(String, KnobValue)>);

/// The `select` of a call of the pass `pass` (`None` when not given) and the knobs of its other
/// options, which are `table`.
fn select_call(
    p: &craft_pass::PassSpec,
    pass: &str,
    table: &[(&str, &str)],
    defs: &[KnobDef],
) -> Result<SelectCall, Diagnostic> {
    let mut bad_select: Option<Diagnostic> = None;
    let mut select = None;
    let mut rest = p.clone();
    rest.options.retain(|(k, v)| {
        if k != "select" {
            return true;
        }
        select = match v {
            KnobValue::Str(s) if s == "threshold" => Some(Select::Threshold),
            KnobValue::Str(s) if s == "stage" => Some(Select::Stage),
            _ => {
                bad_select = Some(option_error(
                    p.column,
                    pass,
                    "select",
                    "\"threshold\" or \"stage\"",
                    v,
                ));
                select
            }
        };
        false
    });
    if let Some(e) = bad_select.take() {
        return Err(e);
    }
    let (_, knobs) = read_options(&rest, pass, table, defs)?;
    Ok((select, knobs))
}

/// The call of `remove_buffers`: its `scope`.
fn remove_buffers_call(p: &craft_pass::PassSpec) -> Result<Call, Diagnostic> {
    let mut scope = ScopeParam::Marked;
    for (k, v) in &p.options {
        if k != "scope" {
            return Err(Diagnostic::new(
                SYN1504,
                format!(
                    "column {}: `remove_buffers` has no option `{k}`; its one option is scope",
                    p.column
                ),
            ));
        }
        scope = match v {
            KnobValue::Str(s) if s == "marked" => ScopeParam::Marked,
            KnobValue::Str(s) if s == "all" => ScopeParam::All,
            _ => {
                return Err(option_error(
                    p.column,
                    "remove_buffers",
                    "scope",
                    "\"marked\" or \"all\"",
                    v,
                ));
            }
        };
    }
    Ok(Call::RemoveBuffers(scope))
}

/// The call of `size_setup` with its options read: `legalize` (the pass places the cells it
/// resized after its passes) and the knobs of its other options.
fn size_call(p: &craft_pass::PassSpec, defs: &[KnobDef]) -> Result<Call, Diagnostic> {
    let (legalize, knobs) = read_options(p, "size_setup", SIZE_OPTIONS, defs)?;
    Ok(Call::SizeSetup(legalize, knobs))
}

/// The call of `size_band`, with the options of `size_setup` (the two passes share them).
fn band_call(p: &craft_pass::PassSpec, defs: &[KnobDef]) -> Result<Call, Diagnostic> {
    let (legalize, knobs) = read_options(p, "size_band", SIZE_OPTIONS, defs)?;
    Ok(Call::SizeBand(legalize, knobs))
}

/// The calls of the passes of `parsed`, with their options read.
fn calls_of(parsed: &Pipeline, pipeline: &str, defs: &[KnobDef]) -> Result<Vec<Call>, Diagnostic> {
    let mut calls = Vec::new();
    for item in &parsed.items {
        match item {
            Item::Pass(p) if p.name == RepairDesign::META.name => {
                let (legalize, knobs) =
                    read_options(p, "repair_design", REPAIR_DESIGN_OPTIONS, defs)?;
                calls.push(Call::RepairDesign(legalize, knobs));
            }
            Item::Pass(p) if p.name == RepairSetup::META.name => {
                let (legalize, knobs) =
                    read_options(p, "repair_setup", REPAIR_SETUP_OPTIONS, defs)?;
                calls.push(Call::RepairSetup(legalize, knobs));
            }
            Item::Pass(p) if p.name == LogicalTrees::META.name => {
                calls.push(logical_trees_call(p, defs)?);
            }
            Item::Pass(p) if p.name == BufferTrial::META.name => {
                let (_, knobs) = read_options(p, "buffer_trial", BufferTrial::META.options, defs)?;
                calls.push(Call::BufferTrial(knobs));
            }
            Item::Pass(p) if p.name == BufferTrees::META.name => {
                calls.push(buffer_trees_call(p, defs)?);
            }
            Item::Pass(p) if p.name == Rebuffer::META.name => {
                let (_, knobs) = read_options(p, "rebuffer", REBUFFER_OPTIONS, defs)?;
                calls.push(Call::Rebuffer(knobs));
            }
            Item::Pass(p) if p.name == RepairHold::META.name => {
                calls.push(repair_hold_call(p, defs)?);
            }
            Item::Pass(p) if p.name == RemoveBuffers::META.name => {
                calls.push(remove_buffers_call(p)?);
            }
            Item::Pass(p) if p.name == RestructureTiming::META.name => {
                let (legalize, knobs) =
                    read_options(p, "restructure_timing", RESTRUCTURE_OPTIONS, defs)?;
                if legalize {
                    return Err(Diagnostic::new(
                        SYN1504,
                        format!(
                            "column {}: `restructure_timing` does not place its cells on sites; its new cells are placed at the centroid of their pins, for a later legalisation",
                            p.column
                        ),
                    ));
                }
                calls.push(Call::RestructureTiming(knobs));
            }
            Item::Pass(p) if p.name == RecoverArea::META.name => {
                let (legalize, knobs) = read_options(p, "recover_area", RECOVER_OPTIONS, defs)?;
                calls.push(Call::RecoverArea(legalize, knobs));
            }
            Item::Pass(p) if p.name == RecoverBuffers::META.name => {
                let (_, knobs) = read_options(p, "recover_buffers", RECOVER_BUFFERS_OPTIONS, defs)?;
                calls.push(Call::RecoverBuffers(knobs));
            }
            Item::Pass(p) if p.name == SizeSetup::META.name => calls.push(size_call(p, defs)?),
            Item::Pass(p) if p.name == SizeBand::META.name => calls.push(band_call(p, defs)?),
            Item::Pass(p) if p.name == SizeJoint::META.name => {
                let (legalize, knobs) = read_options(p, "size_joint", JOINT_OPTIONS, defs)?;
                calls.push(Call::SizeJoint(legalize, knobs));
            }
            Item::Pass(p) if p.name == RemapTiming::META.name => {
                let (legalize, knobs) = read_options(p, "remap_timing", REMAP_OPTIONS, defs)?;
                if legalize {
                    return Err(Diagnostic::new(
                        SYN1504,
                        format!(
                            "column {}: `remap_timing` runs on a netlist with no placement and places no cell",
                            p.column
                        ),
                    ));
                }
                calls.push(Call::RemapTiming(knobs));
            }
            Item::Pass(p) => {
                return Err(Diagnostic::new(
                    SYN1503,
                    format!(
                        "pipeline `{pipeline}`, column {}: `{}` is no pass that runs here; the passes are repair_design, repair_setup, restructure_timing, repair_hold, recover_area, recover_buffers, size_setup, size_band, size_joint, remap_timing, logical_trees, buffer_trial, buffer_trees, remove_buffers and rebuffer",
                        p.column, p.name
                    ),
                ));
            }
            Item::Nest(n) => {
                return Err(Diagnostic::new(
                    SYN1505,
                    format!(
                        "pipeline `{pipeline}`, column {}: the passes here take no `{}(..)` nest",
                        n.column, n.unit
                    ),
                ));
            }
        }
    }
    Ok(calls)
}

/// The `legalize` flag and the knobs set by the options of the call `p` of the pass `pass`, whose
/// options are `table` (option, knob) besides `legalize`.
fn read_options(
    p: &craft_pass::PassSpec,
    pass: &str,
    table: &[(&str, &str)],
    defs: &[KnobDef],
) -> Result<(bool, Vec<(String, KnobValue)>), Diagnostic> {
    let mut legalize = false;
    let mut knobs = Vec::new();
    for (k, v) in &p.options {
        if k == "legalize" {
            let KnobValue::Bool(b) = v else {
                return Err(option_error(p.column, pass, k, "a boolean", v));
            };
            legalize = *b;
            continue;
        }
        let Some((_, knob)) = table.iter().find(|(o, _)| o == k) else {
            return Err(Diagnostic::new(
                SYN1504,
                format!(
                    "column {}: `{pass}` has no option `{k}`; the options are legalize, {}",
                    p.column,
                    table.iter().map(|(o, _)| *o).collect::<Vec<_>>().join(", ")
                ),
            ));
        };
        let def = defs
            .iter()
            .find(|d| d.name == *knob)
            .ok_or_else(|| option_error(p.column, pass, k, "a known knob", v))?;
        let value = def.check(v).map_err(|d| {
            Diagnostic::new(
                SYN1504,
                format!(
                    "column {}: option `{k}` of `{pass}`: {}",
                    p.column, d.message
                ),
            )
        })?;
        knobs.push(((*knob).to_owned(), value));
    }
    Ok((legalize, knobs))
}

fn option_error(column: usize, pass: &str, name: &str, want: &str, got: &KnobValue) -> Diagnostic {
    Diagnostic::new(
        SYN1504,
        format!("column {column}: option `{name}` of `{pass}` is {want}, not {got:?}"),
    )
}
