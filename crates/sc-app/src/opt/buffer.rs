//! `opt.buffer`: buffer trees for the high-fanout nets of a design, on a trial placement.
//!
//! The command runs the trial placement itself, times the design on it, reads the nets at
//! `timing.hfn.threshold` terminals, builds a tree for each in parallel (`sc_opt::build_net`)
//! and commits all trees in one transaction, in net ID order, after the independent
//! self-check. Nothing is committed on any error.
//!
//! Memory: the timer and the hierarchy index of the snapshot, the trial placement, the segments
//! of the selected nets, and per thread the arrays of the net it works on (see
//! `sc_opt::run`). The plans of all nets are held until the commit.

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_core::geom::Orient;
use sc_core::id::ModuleId;
use sc_db::Snapshot;
use sc_kernel::{Ctx, try_map};
use sc_opt::codes::{
    BUFFERED, LOGICAL, MODE_DRC, SKIP_CLOCK, SKIP_CONSTANT, SKIP_FIXED, SKIP_GUARDED, SKIP_IDEAL,
    SKIP_MULTI, SKIP_SHAPE, SKIP_TRISTATE,
};
use sc_opt::{
    BuildKnobs, Hier, Names, OptBufferKnobs, OptKnobs, apply, build_net, usable_buffers, verify,
};
use sc_synth::{DontUse, WireTrialKnobs};
use sc_timing::wire::steiner_knobs;
use sc_timing::{HfnKnobs, TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::drc_view::{DrcCounts, counts, knobs as timer_knobs, timer};
use super::source::{Cand, NetJob, Skip, Source, TimerModel, usable};
use crate::builtin::fail;
use crate::place::trial::trial_placement;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(BufferCmd));
}

/// The parameters of `opt.buffer`: none. The knobs `opt`, `opt.buffer`, `synth.wire` and
/// `timing.hfn` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BufferParams {}

/// The nets that were left out, by reason.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Skipped {
    /// Nets driven from the clock network (`OPT0010`).
    pub clock: u64,
    /// Nets of ideal networks (`OPT0011`).
    pub ideal: u64,
    /// Nets with a fixed driver (`OPT0012`).
    pub fixed: u64,
    /// Nets with several drivers (`OPT0013`).
    pub multi_driver: u64,
    /// Nets with a three-state driver (`OPT0021`).
    pub three_state: u64,
    /// Constant nets (`OPT0022`).
    pub constant: u64,
    /// Nets with a segment in a guarded module (`OPT0023`).
    pub guarded: u64,
    /// Nets with no driver, a bidirectional terminal or outside the hierarchy (`OPT0028`).
    pub shape: u64,
}

/// The output of `opt.buffer`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BufferOut {
    /// The nets at the threshold.
    pub nets_selected: u64,
    /// The nets that got a tree.
    pub nets_buffered: u64,
    /// The nets given up because fixed ports exceed one stage (`OPT0024`).
    pub nets_given_up: u64,
    /// The buffers inserted.
    pub buffers: u64,
    /// The buffers inserted, by library cell.
    pub by_cell: BTreeMap<String, u64>,
    /// The area of the buffers in um^2.
    pub buffer_area_um2: f64,
    /// The most levels of any tree.
    pub max_levels: u32,
    /// The work units of the dynamic programs (`opt.buffer.builder = vg` and repeaters).
    pub vg_work: u64,
    /// The candidate positions of the dynamic programs.
    pub vg_candidates: u64,
    /// The largest load left on the root of a tree, in fF.
    pub max_root_load_ff: f64,
    /// The nets left out.
    pub skipped: Skipped,
    /// The violations on the trial placement before the trees, `null` if no wire model is used.
    pub drc_before: Option<DrcCounts>,
    /// The violations on the trial placement after the trees.
    pub drc_after: Option<DrcCounts>,
}

struct BufferCmd;

impl Command<Ctx> for BufferCmd {
    type Params = BufferParams;
    type Output = BufferOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.buffer",
            "Buffer trees for high-fanout nets on a trial placement",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt",
                "opt.buffer",
                "synth",
                "map",
                "timing",
                "wire",
                "place.global",
                "place.mlg",
                "kernel.backend.place",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "Builds a buffer tree for each net with at least `timing.hfn.threshold` load terminals, so that the stage of every driver meets the capacitance, transition and fanout limits of the library and the constraints. It needs a uniquified design (`design.uniquify`, `OPT0003`).\n\n\
            With `opt.buffer.topology = placed` the command runs the trial placement of `place.trial` itself (the knobs `synth.wire`, `place.global` and `place.mlg`; nothing is committed for it) and times the design on it. With `logical` every sink is taken at its driver and loads are the sum of the pin capacitances (`OPT0015`). With `opt.buffer.mode = drc` no tree is built (`OPT0014`).\n\n\
            A net is read per module segment: the part of the net inside one module. Trees are built per segment; a port is never rebound, so a module keeps its ports. In each segment the sinks are cut into clusters along the depth-first order of their Steiner tree; a cluster ends where one more sink would break a limit, taken at `opt.buffer.limit_share` of the limit, for the load, the worst slew and the fanout of one stage of the largest allowed buffer. Each cluster gets the smallest buffer that meets the limits with a load of at most `opt.fanout_gain` times its input capacitance (0 takes `map.gain`). Levels repeat on the buffer inputs until they fit the driver, and each level must reduce their number; when terminals are too far apart for one stage, buffers are put along the Steiner edges between them (repeaters, by dynamic programming), and what still cannot be met is `OPT0018` with the reason. When the driver is in a child module and most sinks are outside it, the sinks of the outer module are clustered first, and a buffer between the driver and the net bound to the port of the child carries their load. If the output ports of a module on one net put more load on it than one stage drives, the module gets one new output port (`opt.buffer.punch`, `OPT0032`): the loads behind the ports that lead to nets of the parent module that can move are joined on one new net there, which has its own tree, and a buffer drives the new port from the net. The former ports keep their pins on nets left without a load. Where that is not possible (the top module, fewer than two such ports, the rest still above one stage), the net is left as it is (`OPT0024`). A sink that no buffer can drive goes alone behind the largest buffer (`OPT0016`).\n\n\
            With `opt.buffer.builder = vg`, a net that is one plain segment with at most `opt.buffer.dp_sinks` sinks is solved by dynamic programming over its Steiner tree with candidate buffer positions every `opt.buffer.dp_step_um`: the least buffer area that meets the limits, or with `opt.buffer.mode = full` the largest required time at the driver. Larger nets are `OPT0017` and go to the clustering; a net with no solution within the limits is `OPT0031`. In mode `full` the clustering keeps the sinks with a slack below `opt.critical_slack` out of the clusters.\n\n\
            Nets of the clock network, ideal nets, constant nets, nets with several drivers, a fixed driver or a three-state driver, and nets with a segment in a module of a multiply instantiated block are left out and counted (`OPT0010` to `OPT0013`, `OPT0021` to `OPT0023`, `OPT0028`). The buffers are the cells of `opt.buffers`, or every buffer of the library set that `synth.dont_use` and the Liberty `dont_use` flag do not exclude. New cells are named `g<k>` and new nets `sc_hfn<k>`; both are unplaced.\n\n\
            All trees are checked by an independent check of the edit (`OPT0004`) and committed in one transaction in net ID order. The result is the same at any thread count. The command then checks the design rules on the trial placement and reports the counts per class before and after.",
        )
        .with_examples(const { &[Example::flow(
            "Buffer the nets of two or more sinks of a small netlist",
            r#"[knobs]
"synth.wire.site" = ["unithd"]
"synth.wire.io_layer" = ["met2"]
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
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "uniquify"
command = "design.uniquify"

[[step]]
path = "buffer"
command = "opt.buffer"
params = {}
"#,
        )] })
        .with_see_also(&["place.trial", "timing.drc", "design.uniquify"])
        .with_diagnostics(&[
            "OPT0001", "OPT0002", "OPT0003", "OPT0004", "OPT0005", "OPT0010", "OPT0011",
            "OPT0012", "OPT0013", "OPT0014", "OPT0015", "OPT0016", "OPT0017", "OPT0018", "OPT0020",
            "OPT0021", "OPT0022", "OPT0023", "OPT0024", "OPT0028", "OPT0029", "OPT0030", "OPT0031", "OPT0032", "FLP0044", "KRN0002",
            "KRN0003",
        ])
        .with_phases(&["build", "verify", "commit", "check"])
        .with_optional_phases(&["trial", "density", "global", "mlg", "filler", "cgp"])
        .with_progress(&[
            ("global", "iterations"),
            ("filler", "iterations"),
            ("cgp", "iterations"),
        ])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: BufferParams) -> Result<BufferOut, Diagnostic> {
        run(ctx)
    }
}

/// The candidate step in database units, at least 1; 0 without a wire model.
fn step_dbu(um: f64, dbu_per_um: Option<f64>) -> i64 {
    dbu_per_um.map_or(0, |d| {
        #[allow(clippy::cast_possible_truncation, reason = "a rounded step in dbu")]
        let v = (um * d).round() as i64;
        v.max(1)
    })
}

fn metric(ctx: &mut Ctx, name: &str, v: f64) {
    ctx.env.events.metric(None, name, v);
}

#[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
fn count(ctx: &mut Ctx, name: &str, v: u64) {
    metric(ctx, name, v as f64);
}

/// The trial placement, when the topology asks for it.
fn overlay(
    ctx: &mut Ctx,
    snap: &Snapshot,
    placed: bool,
) -> Result<Option<Arc<sc_db::PlacementOverlay>>, Diagnostic> {
    if !placed {
        return Ok(None);
    }
    let k = WireTrialKnobs::from_values(&ctx.env.knobs)?;
    let t = trial_placement(snap, &k, &mut ctx.env)?;
    #[allow(clippy::cast_precision_loss, reason = "a count for a metric")]
    metric(ctx, "opt.buffer.trial.iters", t.iters as f64);
    metric(ctx, "opt.buffer.trial.hpwl.dbu", t.hpwl_dbu);
    Ok(Some(Arc::new(t.overlay)))
}

#[allow(clippy::too_many_lines, reason = "the steps of the command in order")]
fn run(ctx: &mut Ctx) -> Result<BufferOut, Diagnostic> {
    let ok = OptKnobs::from_values(&ctx.env.knobs)?;
    let bk = OptBufferKnobs::from_values(&ctx.env.knobs)?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let hk = HfnKnobs::from_values(&ctx.env.knobs)?;
    let map_gain = sc_synth::MapKnobs::from_values(&ctx.env.knobs)?.gain;
    let mut out = BufferOut {
        nets_selected: 0,
        nets_buffered: 0,
        nets_given_up: 0,
        buffers: 0,
        by_cell: BTreeMap::new(),
        buffer_area_um2: 0.0,
        max_levels: 0,
        vg_work: 0,
        vg_candidates: 0,
        max_root_load_ff: 0.0,
        skipped: Skipped::default(),
        drc_before: None,
        drc_after: None,
    };
    if bk.mode == "drc" {
        ctx.env.emit(Diagnostic::new(
            MODE_DRC,
            "`opt.buffer.mode = drc` builds no trees in this stage",
        ));
        return Ok(out);
    }
    let logical = bk.topology == "logical";
    if logical {
        ctx.env.emit(Diagnostic::new(
            LOGICAL,
            "`opt.buffer.topology = logical`: every sink is taken at its driver and loads are \
             the sum of the pin capacitances",
        ));
    }
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
    };
    let ids = match usable_buffers(libs, &ok.buffers, &dont_use) {
        Ok(ids) => ids,
        Err(diags) => return Err(fail(ctx, diags, "choosing the buffers")),
    };
    let hier = Hier::new(design, libs)?;
    // The trial placement.
    let ov = overlay(ctx, &snap, !logical)?;
    // The timer, the selection and the trees.
    let build = ctx.env.live.phase("build");
    let (tk2, hk2) = timer_knobs(&tk, &hk, !logical);
    let (tm, notes) = timer(&snap, ov.clone(), &tk2, &wk, &hk2, &ctx.env.job)?;
    for n in notes {
        ctx.env.emit(n);
    }
    let mut tm = tm;
    let before = sc_timing::drc::DrcNets::All;
    let rep = tm.design_rules(before)?;
    out.drc_before = Some(DrcCounts::of(&rep));
    // The required times of the sinks, in mode `full`.
    let slacks = if bk.mode == "full" && !logical {
        tm.pin_slack_all(sc_timing::Scenario(0), sc_timing::El::Late)?
    } else {
        Vec::new()
    };
    let tm = tm;
    let (bufs, buf_notes) = usable(
        ids.iter()
            .map(|&c| {
                let m = libs.master(c);
                Cand {
                    cell: c,
                    name: m.name.clone(),
                    area: m.area_um2,
                    timing: tm.buffer_timing(c),
                }
            })
            .collect(),
    );
    for n in buf_notes {
        ctx.env.emit(n);
    }
    if bufs.is_empty() {
        return Err(Diagnostic::new(
            sc_opt::codes::NO_BUFFER,
            "no usable buffer has the pins and the timing arc of a buffer for the timer",
        ));
    }
    let source = Source {
        timer: &tm,
        hier: &hier,
        design,
        libs,
        logical,
        slacks: &slacks,
    };
    let ix = tm.drc_index();
    let threshold = usize::try_from(hk.threshold).unwrap_or(usize::MAX);
    let mut jobs: Vec<NetJob> = Vec::new();
    for n in 0..tm.net_count() {
        if tm.net_sinks(n) < threshold {
            continue;
        }
        out.nets_selected += 1;
        match source.classify(&ix, n) {
            Ok(j) => jobs.push(j),
            Err(s) => {
                let c = match s {
                    Skip::Clock => &mut out.skipped.clock,
                    Skip::Ideal => &mut out.skipped.ideal,
                    Skip::Fixed => &mut out.skipped.fixed,
                    Skip::Multi => &mut out.skipped.multi_driver,
                    Skip::TriState => &mut out.skipped.three_state,
                    Skip::Constant => &mut out.skipped.constant,
                    Skip::Guarded => &mut out.skipped.guarded,
                    Skip::Shape => &mut out.skipped.shape,
                };
                *c += 1;
            }
        }
    }
    drop(ix);
    jobs.sort_by_key(|j| j.root);
    let model = TimerModel {
        timer: &tm,
        lumped: logical || !tm.has_wire_model(),
    };
    let bknobs = BuildKnobs {
        share: bk.limit_share,
        gain: if ok.fanout_gain > 0.0 {
            ok.fanout_gain
        } else {
            map_gain
        },
        max_fanout: if ok.max_fanout > 0 {
            #[allow(clippy::cast_precision_loss, reason = "a limit")]
            let v = ok.max_fanout as f64;
            v
        } else {
            f64::INFINITY
        },
        logical,
        steiner: steiner_knobs(&tk),
        full: bk.mode == "full",
        critical_slack: ok.critical_slack,
        vg: bk.builder == "vg",
        dp_sinks: usize::try_from(bk.dp_sinks).unwrap_or(usize::MAX),
        punch: bk.punch,
        step_dbu: step_dbu(bk.dp_step_um, tm.dbu_per_um()),
    };
    let builds = try_map(&jobs, |_, job| {
        let input = source.input(job, &bufs, &model, bknobs)?;
        build_net(&input)
    })?;
    drop(build);
    // Plans in net order, and the notes.
    let mut plans = Vec::new();
    let mut touched: Vec<ModuleId> = Vec::new();
    for (job, b) in jobs.iter().zip(builds) {
        let name = tm.net_name(job.flat);
        out.vg_work += b.vg_work;
        out.vg_candidates += b.vg_candidates;
        for n in b.notes {
            ctx.env.emit(n);
        }
        if b.given_up {
            out.nets_given_up += 1;
            continue;
        }
        if b.plan.buffers.is_empty() {
            continue;
        }
        let mut plan = b.plan;
        plan.net = Some(job.root);
        out.nets_buffered += 1;
        out.buffers += plan.buffers.len() as u64;
        out.max_levels = out.max_levels.max(b.levels);
        out.max_root_load_ff = out.max_root_load_ff.max(b.root_load_ff);
        for nb in &plan.buffers {
            // Every plan cell is one of `bufs`, which have a name and an area.
            if let Some(b) = bufs.iter().find(|b| b.cell == nb.cell) {
                *out.by_cell.entry(b.name.clone()).or_default() += 1;
                out.buffer_area_um2 += b.area;
            }
        }
        touched.extend(plan.nets.iter().copied());
        touched.extend(plan.buffers.iter().map(|x| x.module));
        ctx.env.emit(Diagnostic::new(
            BUFFERED,
            format!(
                "net `{name}`: {} buffers in {} levels, {} fF left on the driver",
                plan.buffers.len(),
                b.levels,
                b.root_load_ff
            ),
        ));
        plans.push(plan);
    }
    skip_notes(ctx, &out.skipped);
    // The edit, its check and the commit.
    let verify_phase = ctx.env.live.phase("verify");
    let mut names = Names::scan(design, &touched);
    let mut txn = ctx.db.begin();
    let applied = match apply(&mut txn, libs, &mut names, &plans, &[]) {
        Ok(a) => a,
        Err(e) => {
            drop(txn);
            return Err(e);
        }
    };
    if let Err(e) = verify(&hier, &txn) {
        drop(txn);
        return Err(e);
    }
    drop(verify_phase);
    let commit_phase = ctx.env.live.phase("commit");
    if !plans.is_empty() {
        let _ = txn.commit("opt.buffer");
    }
    drop(commit_phase);
    // The check on the result.
    let check = ctx.env.live.phase("check");
    let after = ctx.db.snapshot();
    let ov_after = ov.map(|o| {
        let mut o = (*o).clone();
        for &(inst, at) in &applied.buffers {
            o.place(inst, at, Orient::N);
        }
        Arc::new(o)
    });
    // The netlist is committed: a check that fails now only leaves the counts out.
    match counts(&after, ov_after, &tk2, &wk, &hk2, &ctx.env.job) {
        Ok(c) => out.drc_after = Some(c),
        Err(e) => ctx.env.emit(e),
    }
    drop(check);
    record(ctx, &out);
    Ok(out)
}

fn skip_notes(ctx: &mut Ctx, s: &Skipped) {
    let rows = [
        (SKIP_CLOCK, s.clock, "driven from the clock network"),
        (SKIP_IDEAL, s.ideal, "in an ideal network"),
        (SKIP_FIXED, s.fixed, "with a fixed driver"),
        (SKIP_MULTI, s.multi_driver, "with more than one driver"),
        (SKIP_TRISTATE, s.three_state, "with a three-state driver"),
        (SKIP_CONSTANT, s.constant, "constant"),
        (
            SKIP_GUARDED,
            s.guarded,
            "with a segment in a guarded module",
        ),
        (
            SKIP_SHAPE,
            s.shape,
            "with no driver, a bidirectional terminal or outside the hierarchy",
        ),
    ];
    for (code, n, what) in rows {
        if n > 0 {
            ctx.env.emit(Diagnostic::new(
                code,
                format!("{n} nets {what} get no tree"),
            ));
        }
    }
}

fn record(ctx: &mut Ctx, o: &BufferOut) {
    count(ctx, "opt.buffer.nets_selected", o.nets_selected);
    count(ctx, "opt.buffer.nets_buffered", o.nets_buffered);
    count(ctx, "opt.buffer.nets_given_up", o.nets_given_up);
    count(ctx, "opt.buffer.buffers", o.buffers);
    metric(ctx, "opt.buffer.area_um2", o.buffer_area_um2);
    metric(ctx, "opt.buffer.levels", f64::from(o.max_levels));
    count(ctx, "opt.buffer.vg_work", o.vg_work);
    count(ctx, "opt.buffer.vg_candidates", o.vg_candidates);
    metric(ctx, "opt.buffer.root_load_ff", o.max_root_load_ff);
    for (cell, n) in &o.by_cell {
        count(ctx, &format!("opt.buffer.cell.{cell}"), *n);
    }
    for (when, c) in [("drc_before", o.drc_before), ("drc_after", o.drc_after)] {
        if let Some(c) = c {
            count(ctx, &format!("opt.buffer.{when}.transition"), c.transition);
            count(
                ctx,
                &format!("opt.buffer.{when}.capacitance"),
                c.capacitance,
            );
            count(ctx, &format!("opt.buffer.{when}.fanout"), c.fanout);
        }
    }
}
