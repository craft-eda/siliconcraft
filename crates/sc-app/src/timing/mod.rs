//! The timing commands: `timing.report`, `timing.slack`, `timing.paths`, `timing.clock_latency`,
//! `timing.clock_skew`, `timing.set_io_latency`, `timing.scenarios` and `timing.drc`.
//!
//! The queries build a timer on the committed design, run one full update and read it.
//! None changes the design. A timer that lives across steps comes with the incremental update.

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_kernel::{Backend, Ctx};
use sc_timing::{Buffered, El, Scenario, Timer, TimingKnobs, WireKnobs};

pub(crate) mod clocks;
mod drc;
mod io_latency;
mod query;
mod report;
mod scenarios;
mod summary;
mod units;

pub(crate) use summary::{SummaryOut, summarise};

/// The knob namespaces every timing command reads. `opt`, `map` and `synth` are the values the
/// buffered-net model is characterised under, so the step hash covers them.
const KNOBS: &[&str] = &[
    "timing",
    "wire",
    "route.estimate",
    "opt",
    "map",
    "synth",
    "kernel.backend.sta",
];

/// Adds the timing commands to `reg`.
pub(crate) fn add_all(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    report::add(reg);
    summary::add(reg);
    drc::add(reg);
    query::add(reg);
    clocks::add(reg);
    io_latency::add(reg);
    scenarios::add(reg);
}

/// A timer for the committed design, updated, with the notes of the build and of the update
/// emitted.
///
/// # Errors
/// The errors of `Timer::new` (`TIM0404` for `timing.wire = steiner` on a design that is not
/// placed, among others) and of the update.
pub(crate) fn timer(ctx: &mut Ctx) -> Result<TimerRef, Diagnostic> {
    if let Some(model) = served_model(ctx) {
        return Ok(TimerRef::Served(
            crate::served_timing::TimerModel::lease(model).map_err(busy)?,
        ));
    }
    let snap = ctx.db.snapshot();
    let knobs = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wire = WireKnobs::from_values(&ctx.env.knobs)?;
    let model = match snap.design.libs.as_deref() {
        Some(libs) => sc_opt::buffered::of_knobs(&ctx.env, libs, &knobs, &wire)?,
        None => None,
    };
    if let Some((_, notes)) = &model {
        for n in notes {
            ctx.env.emit(n.clone());
        }
    }
    timer_with(ctx, model.as_ref().map(|m| &m.0), false).map(TimerRef::Own)
}

/// The timer a command works on: one it built for the committed design, or the timer of the
/// served view, which the viewer server puts in `Env::provided` (by type). A served timer is already
/// updated and is shared by the requests of its view, so a command holds it for its run only.
pub(crate) enum TimerRef {
    /// Built for this command.
    Own(Timer),
    /// Leased from the served view.
    Served(crate::served_timing::TimerLease<Arc<crate::served_timing::TimerModel>>),
}

impl std::ops::Deref for TimerRef {
    type Target = Timer;
    fn deref(&self) -> &Timer {
        match self {
            TimerRef::Own(t) => t,
            TimerRef::Served(l) => l,
        }
    }
}

impl std::ops::DerefMut for TimerRef {
    fn deref_mut(&mut self) -> &mut Timer {
        match self {
            TimerRef::Own(t) => t,
            TimerRef::Served(l) => l,
        }
    }
}

/// The timer model of a served view in the environment, if the viewer server put one there.
pub(crate) fn served_model(ctx: &Ctx) -> Option<Arc<crate::served_timing::TimerModel>> {
    ctx.env.provided.get::<crate::served_timing::TimerModel>()
}

fn busy(_: crate::served_timing::Busy) -> Diagnostic {
    Diagnostic::new(
        craft_cmd_base::codes::SERVED_TIMER_BUSY,
        "the timer of the served view is in use by another request; ask again",
    )
}

/// [`timer`] without the buffered-net model, whatever `timing.buffered` is: for the design-rule
/// check, which exists to check real nets.
pub(crate) fn timer_without_model(ctx: &mut Ctx) -> Result<Timer, Diagnostic> {
    timer_with(ctx, None, false)
}

/// [`timer_without_model`] that reads the Liberty tables whatever `timing.delay_calc` says: for
/// the design-rule check, because the gain mode puts an ideal tree on an overloaded driver and
/// cannot see its transition violation.
pub(crate) fn timer_for_design_rules(ctx: &mut Ctx) -> Result<Timer, Diagnostic> {
    timer_with(ctx, None, true)
}

fn timer_with(ctx: &mut Ctx, model: Option<&Buffered>, tables: bool) -> Result<Timer, Diagnostic> {
    ctx.env.backend("sta", &[Backend::Cpu])?;
    let mut knobs = TimingKnobs::from_values(&ctx.env.knobs)?;
    if tables {
        "correlate".clone_into(&mut knobs.delay_calc);
    }
    let wire = WireKnobs::from_values(&ctx.env.knobs)?;
    let snap = ctx.db.snapshot();
    let build = ctx.env.live.phase("build");
    let (mut t, notes) =
        Timer::new_buffered(&snap, &knobs, &wire, model, &ctx.env.job).map_err(|e| {
            // A failed resolution of the constraints gives all its diagnostics, not the first
            // alone; the error that stands for it comes last.
            let (others, first) = sc_timing::timer::problems(e);
            for d in others {
                ctx.env.emit(d);
            }
            first
        })?;
    drop(build);
    let _update = ctx.env.live.phase("update");
    for n in notes {
        ctx.env.emit(n);
    }
    t.update_full(&ctx.env.job)?;
    for n in t.notes()? {
        ctx.env.emit(n.clone());
    }
    Ok(t)
}

/// [`sc_timing::ctx::note_first_scenario`] for a step that times the first corner, when the design has more
/// than one corner.
pub(crate) fn note_first_corner(ctx: &mut Ctx, step: &str) {
    let snap = ctx.db.snapshot();
    let corners = &snap.design.corners;
    if let [first, _, ..] = corners.as_slice() {
        let msg = format!(
            "`{step}` uses the corner `{}` only; the design has {} corners",
            first.name,
            corners.len()
        );
        ctx.env
            .emit(Diagnostic::new(crate::codes::STEP_ONE_CORNER, msg));
    }
}

/// The scenario a `scenario` param names, for a figure that can be the worst over the scenarios:
/// without a name [`Scenario::WORST`].
///
/// # Errors
/// `APP1425` for a name the timer does not have, listing the ones it has.
pub(crate) fn scenario_of(t: &Timer, name: Option<&str>) -> Result<Scenario, Diagnostic> {
    let Some(name) = name else {
        return Ok(Scenario::WORST);
    };
    if let Some(i) = t.scenarios().iter().position(|s| s.name == name) {
        return Ok(Scenario(u16::try_from(i).unwrap_or(u16::MAX)));
    }
    let have: Vec<&str> = t.scenarios().iter().map(|s| s.name.as_str()).collect();
    Err(Diagnostic::new(
        crate::codes::UNKNOWN_SCENARIO,
        format!(
            "the scenario `{name}` does not exist; the design has: {}",
            have.join(", ")
        ),
    ))
}

/// The scenario for a query of one scenario (a path, a latency): the named one, or without a
/// name the scenario with the worst slack for the side `el` among those that cover it (the
/// first on a tie), or the first scenario when none covers it.
///
/// # Errors
/// As [`scenario_of`]; the errors of the slack figures.
pub(crate) fn one_scenario_of(
    t: &mut Timer,
    name: Option<&str>,
    el: El,
) -> Result<Scenario, Diagnostic> {
    let named = scenario_of(t, name)?;
    if named != Scenario::WORST || t.scenarios().len() == 1 {
        return Ok(if named == Scenario::WORST {
            Scenario(0)
        } else {
            named
        });
    }
    let mut best: Option<(f64, u16)> = None;
    for i in 0..t.scenarios().len() {
        let s = &t.scenarios()[i];
        if !(if el == El::Late { s.setup } else { s.hold }) {
            continue;
        }
        let i = u16::try_from(i).unwrap_or(u16::MAX);
        let w = t.wns_tns(Scenario(i), el)?.0.unwrap_or(f64::INFINITY);
        if best.is_none_or(|(b, _)| w < b) {
            best = Some((w, i));
        }
    }
    Ok(Scenario(best.map_or(0, |b| b.1)))
}

#[cfg(test)]
pub(crate) mod tests;
