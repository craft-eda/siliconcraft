//! The timing commands: `timing.report`, `timing.slack`, `timing.paths`, `timing.clock_latency`,
//! `timing.clock_skew`, `timing.drc` and `timing.write_spef`.
//!
//! The queries build a timer on the committed design, run one full update and read it.
//! `timing.write_spef` builds the timer's wire model only and writes it. None changes the
//! design. A timer that lives across steps comes with the incremental update.

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_kernel::{Backend, Ctx};
use sc_timing::{HfnKnobs, Timer, TimingKnobs, WireKnobs};

use crate::registry::Registry;

pub(crate) mod clocks;
mod drc;
mod query;
mod report;
mod write_spef;

/// The knob namespaces every timing command reads.
const KNOBS: &[&str] = &["timing", "wire", "kernel.backend.sta"];

/// Adds the timing commands to `reg`.
pub(crate) fn add_all(reg: &mut Registry) {
    report::add(reg);
    drc::add(reg);
    query::add(reg);
    clocks::add(reg);
    write_spef::add(reg);
}

/// A timer for the committed design, updated, with the notes of the build and of the update
/// emitted.
///
/// # Errors
/// The errors of `Timer::new` (`TIM0404` for `timing.wire = steiner` on a design that is not
/// placed, among others) and of the update.
pub(crate) fn timer(ctx: &mut Ctx) -> Result<Timer, Diagnostic> {
    let hfn = HfnKnobs::from_values(&ctx.env.knobs)?;
    timer_with(ctx, &hfn)
}

/// [`timer`] with the cap of high-fanout nets off, whatever `timing.hfn.mode` is: for the
/// design-rule check, which uses real loads.
fn timer_hfn_off(ctx: &mut Ctx) -> Result<Timer, Diagnostic> {
    let mut hfn = HfnKnobs::from_values(&ctx.env.knobs)?;
    "off".clone_into(&mut hfn.mode);
    timer_with(ctx, &hfn)
}

fn timer_with(ctx: &mut Ctx, hfn: &HfnKnobs) -> Result<Timer, Diagnostic> {
    ctx.env.backend("sta", &[Backend::Cpu])?;
    let knobs = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wire = WireKnobs::from_values(&ctx.env.knobs)?;
    let snap = ctx.db.snapshot();
    let build = ctx.env.live.phase("build");
    let (mut t, notes) = Timer::new_hfn(&snap, &knobs, &wire, hfn, &ctx.env.job)?;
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
