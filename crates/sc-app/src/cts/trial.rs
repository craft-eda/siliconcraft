//! The trees of a build up to the commit: what `cts.build` and `cts.annotate` share.
//!
//! The sinks of each adopted tree, the slews at the clock sources, the model of the figures, the
//! free sites, the builds level by level (`commit::build_all`) and the balance across gates
//! (`close::balance`). Nothing here edits the design: the trees are in memory, with the latency
//! of every sink at its planned place, and the caller commits them or only reads them.

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_core::id::PinId;
use craft_db::Snapshot;
use craft_kernel::Ctx;
use sc_ctree::Adopted;
use sc_cts::{BuildLimits, CtsKnobs};
use sc_timing::Timer;

use super::build::Cells;
use super::close::Residual;
use super::commit::{Made, build_all, jobs};
use super::model::{Roots, Timed};
use super::sites::Sites;

/// The built trees with what the commit and the figures read.
pub(super) struct Trial<'a> {
    pub made: Vec<Made>,
    /// What the balance across gates left of each tree.
    pub left: Vec<Residual>,
    /// Per tree, the tree above it and the gate input there (`close::parents`).
    pub parent: Vec<Option<(usize, usize)>>,
    /// The latency of every sink from the root pin of its tree at the planned places
    /// (`close::local`).
    pub planned: Vec<Vec<f64>>,
    pub timer: &'a Timer,
    pub model: &'a Timed<'a>,
    pub marks: &'a craft_db::dont_touch::DontTouch,
}

/// Builds the trees of `a` in memory and calls `then` with them.
///
/// The buffer a gate drives alone is planned on a free site (`sites::Sites`: the sites of the
/// rows with only fixed objects, blockages and the clock gates as obstacles), so the placement
/// need not be legal.
///
/// # Errors
/// The errors of the timer and the model, `KRN0002` and `KRN0003` from the job, those of `then`.
pub(super) fn trial<T>(
    ctx: &mut Ctx,
    snap: &Snapshot,
    a: &Adopted,
    cells: &Cells,
    mut timer: Timer,
    lim: &BuildLimits,
    then: impl for<'t> FnOnce(&mut Ctx, Trial<'t>) -> Result<T, Diagnostic>,
) -> Result<T, Diagnostic> {
    let k = CtsKnobs::from_values(&ctx.env.knobs)?;
    let marks = sc_timing::ctx::dont_touch_marks(ctx)?;
    let roots = Roots::of_trees(&snap.design, a);
    let build_phase = ctx.env.live.phase("build");
    let (mut todo, depth) = jobs(snap, ctx.db.id(), a, &timer);
    super::cmd::root_slews(&mut timer, a, &mut todo, &ctx.env.job)?;
    for j in &mut todo {
        let t = &a.record.trees()[j.tree];
        j.root_drive = t.meta().parent_gate.and_then(|g| {
            let c = super::commit::own_cell(&snap.design, t.root())?;
            roots.get(PinId::new(g), c)
        });
    }
    // The model of the figures: each built stage as the timer of the knobs times it, on the
    // clock wire and in the delay mode of the knobs (the timer of the checks has no wires and
    // reads the tables).
    let libs = snap.design.libs.clone().ok_or_else(|| {
        Diagnostic::new(sc_ctree::codes::NO_LIBRARY, "the design has no library set")
    })?;
    let tk = sc_timing::TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = sc_timing::WireKnobs::from_values(&ctx.env.knobs)?;
    let wctx = sc_timing::para::wire_ctx(&libs, &tk, &wk)?;
    let delay_mode = sc_timing::delay::DelayMode::from_knob(&tk.delay_calc).ok_or_else(|| {
        Diagnostic::new(
            sc_cts::codes::INTERNAL,
            format!("unknown delay mode `{}`", tk.delay_calc),
        )
    })?;
    let timer = timer;
    let model = Timed {
        base: &cells.model,
        calc: timer.stage_calc_on(
            sc_timing::Scenario(0),
            sc_timing::stage::StageWire::Clock,
            &wctx,
            delay_mode,
        )?,
        cells,
        roots: &roots,
    };
    // The free sites of the buffers that gates drive alone. The notes of the placement model
    // are those of the model of the commit, which emits them.
    let mut sites = Sites::new(snap, a, cells, &ctx.env.job)?.0;
    let made = build_all(
        snap,
        a,
        todo,
        &depth,
        cells,
        &model,
        &roots,
        lim,
        &marks,
        &ctx.env.job,
        k.builder == "level_cluster",
        &ctx.env.live,
        Some(&sites as &dyn sc_cts::tune::Sites),
    )?;
    drop(build_phase);
    // Across gates on the model: a gate input its tree leaves early is made up below it.
    let (mut made, left) = if k.builder == "level_cluster" {
        super::close::balance(
            a,
            &made,
            &model,
            lim,
            Some(&sites as &dyn sc_cts::tune::Sites),
            &ctx.env.job,
        )?
    } else {
        let n = made.len();
        (made, vec![Residual::default(); n])
    };
    super::close::take_sites(&mut made, &mut sites, &model, lim);
    let parent = super::close::parents(a, &made);
    let planned = super::close::local(&made, &model);
    then(
        ctx,
        Trial {
            made,
            left,
            parent,
            planned,
            timer: &timer,
            model: &model,
            marks: &marks,
        },
    )
}
