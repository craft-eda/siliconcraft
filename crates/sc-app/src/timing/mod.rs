//! The timing commands: `timing.report`, `timing.slack`, `timing.paths`, `timing.clock_latency`,
//! `timing.clock_skew`, `timing.set_io_latency`, `timing.scenarios`, `timing.drc` and `timing.write_spef`.
//!
//! The queries build a timer on the committed design, run one full update and read it.
//! `timing.write_spef` builds the timer's wire model only and writes it. None changes the
//! design. A timer that lives across steps comes with the incremental update.

use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_kernel::{Backend, Ctx};
use sc_timing::{Buffered, Timer, TimingKnobs, WireKnobs};

use crate::registry::Registry;

pub(crate) mod buffered;
pub(crate) mod clocks;
mod drc;
mod io_latency;
mod query;
mod report;
mod scenarios;
mod summary;

pub(crate) use summary::{SummaryOut, summarise};
mod write_spef;

/// The knob namespaces every timing command reads. `opt`, `map` and `synth` are the values the
/// buffered-net model is characterised under, so the step hash covers them.
const KNOBS: &[&str] = &[
    "timing",
    "wire",
    "opt",
    "map",
    "synth",
    "kernel.backend.sta",
];

/// The knob namespaces of a timing command that never builds the buffered-net model.
const KNOBS_NO_MODEL: &[&str] = &["timing", "wire", "kernel.backend.sta"];

/// Adds the timing commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    report::add(reg);
    summary::add(reg);
    drc::add(reg);
    query::add(reg);
    clocks::add(reg);
    io_latency::add(reg);
    scenarios::add(reg);
    write_spef::add(reg);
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
        Some(libs) => buffered::of_knobs(&ctx.env, libs, &knobs, &wire)?,
        None => None,
    };
    if let Some((_, notes)) = &model {
        for n in notes {
            ctx.env.emit(n.clone());
        }
    }
    timer_with(ctx, model.as_ref().map(|m| &m.0)).map(TimerRef::Own)
}

/// The timer a command works on: one it built for the committed design, or the timer of the
/// served view, which the viewer server puts in `Env::timer`. A served timer is already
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
    ctx.env.timer.as_ref().and_then(|t| {
        Arc::clone(t)
            .downcast::<crate::served_timing::TimerModel>()
            .ok()
    })
}

fn busy(_: crate::served_timing::Busy) -> Diagnostic {
    Diagnostic::new(
        crate::codes::SERVED_TIMER_BUSY,
        "the timer of the served view is in use by another request; ask again",
    )
}

/// A timer of the clock network alone for the committed design, not updated, with the notes of
/// the build emitted: for a query that needs only the latency and slew of the clocks.
///
/// # Errors
/// The errors of `ClockNetworkTimer::new`, as of [`timer`].
pub(crate) fn clock_network_timer(
    ctx: &mut Ctx,
) -> Result<sc_timing::skew::ClockNetworkTimer, Diagnostic> {
    ctx.env.backend("sta", &[Backend::Cpu])?;
    let knobs = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wire = WireKnobs::from_values(&ctx.env.knobs)?;
    let snap = ctx.db.snapshot();
    let build = ctx.env.live.phase("build");
    let (t, notes) = sc_timing::skew::ClockNetworkTimer::new(&snap, &knobs, &wire, &ctx.env.job)?;
    drop(build);
    for n in notes {
        ctx.env.emit(n);
    }
    Ok(t)
}

/// [`timer`] without the buffered-net model, whatever `timing.buffered` is: for the design-rule
/// check, which exists to check real nets.
pub(crate) fn timer_without_model(ctx: &mut Ctx) -> Result<Timer, Diagnostic> {
    timer_with(ctx, None)
}

fn timer_with(ctx: &mut Ctx, model: Option<&Buffered>) -> Result<Timer, Diagnostic> {
    ctx.env.backend("sta", &[Backend::Cpu])?;
    let knobs = TimingKnobs::from_values(&ctx.env.knobs)?;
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

#[cfg(test)]
mod tests;
