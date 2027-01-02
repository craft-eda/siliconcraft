//! Helpers of the commands that read the timer of the committed design without building a full
//! step timer: the clock network timer, the `set_dont_touch` marks and the note of a step that
//! times one scenario only. They take the command context (`craft_kernel::Ctx`), so every command
//! crate uses them.

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_kernel::{Backend, Ctx, Cx};

use crate::{Timer, TimingKnobs, WireKnobs};

/// The knob namespaces of a timing command that never builds the buffered-net model.
pub const KNOBS_NO_MODEL: &[&str] = &["timing", "wire", "route.estimate", "kernel.backend.sta"];

/// A timer of the clock network alone for the committed design, not updated, with the notes of
/// the build emitted: for a query that needs only the latency and slew of the clocks.
///
/// # Errors
/// The errors of `ClockNetworkTimer::new`.
pub fn clock_network_timer(ctx: &mut Ctx) -> Result<crate::skew::ClockNetworkTimer, Diagnostic> {
    clock_network_timer_of(ctx, None)
}

/// [`clock_network_timer`] for the constraints of one mode (in the first corner), or for the
/// scenarios of the design when `mode` is `None`.
///
/// # Errors
/// As [`clock_network_timer`].
pub fn clock_network_timer_of(
    ctx: &mut Ctx,
    mode: Option<&str>,
) -> Result<crate::skew::ClockNetworkTimer, Diagnostic> {
    clock_network_timer_in(&mut ctx.cx(), mode)
}

/// [`clock_network_timer_of`] for code that holds the database and the environment and not the
/// context (a pass).
///
/// # Errors
/// As [`clock_network_timer`].
pub fn clock_network_timer_in(
    cx: &mut Cx<'_>,
    mode: Option<&str>,
) -> Result<crate::skew::ClockNetworkTimer, Diagnostic> {
    cx.env.backend("sta", &[Backend::Cpu])?;
    let knobs = TimingKnobs::from_values(&cx.env.knobs)?;
    let wire = WireKnobs::from_values(&cx.env.knobs)?;
    let snap = cx.db.snapshot();
    let build = cx.env.live.phase("build");
    let (t, notes) = match mode {
        Some(m) => {
            crate::skew::ClockNetworkTimer::new_in_mode(&snap, m, &knobs, &wire, &cx.env.job)?
        }
        None => crate::skew::ClockNetworkTimer::new(&snap, &knobs, &wire, &cx.env.job)?,
    };
    drop(build);
    for n in notes {
        cx.env.emit(n);
    }
    Ok(t)
}

/// The instances that stay as they are, for a command that has no timer of its own: the
/// instances with the keep flag (`(* keep *)`, read from the design) and the cells and nets the
/// constraints mark `set_dont_touch`, in command order (a later `false` unmarks, a kept instance
/// included). The timer is built (graph and resolution, no update) only when a `set_dont_touch`
/// is in the constraints, and read with `Timer::dont_touch`, the one resolution.
///
/// # Errors
/// The errors of the timer build.
pub fn dont_touch_marks(ctx: &mut Ctx) -> Result<craft_db::dont_touch::DontTouch, Diagnostic> {
    dont_touch_marks_in(&mut ctx.cx())
}

/// [`dont_touch_marks`] for code that holds the database and the environment and not the
/// context (a pass).
///
/// # Errors
/// As [`dont_touch_marks`].
pub fn dont_touch_marks_in(cx: &mut Cx<'_>) -> Result<craft_db::dont_touch::DontTouch, Diagnostic> {
    let snap = cx.db.snapshot();
    let commands = snap
        .design
        .constraints
        .cmds
        .iter()
        .any(|k| matches!(k.cmd, craft_db::constraints::Cmd::SetDontTouch { .. }));
    if !commands {
        let mut out = craft_db::dont_touch::DontTouch::none();
        for i in crate::source::netlist::kept_insts(&snap.design) {
            out.set_inst(i, true);
        }
        return Ok(out);
    }
    let knobs = TimingKnobs::from_values(&cx.env.knobs)?;
    let wire = WireKnobs::from_values(&cx.env.knobs)?;
    let (t, _) = Timer::new_buffered(&snap, &knobs, &wire, None, &cx.env.job).map_err(|e| {
        let (others, first) = crate::timer::problems(e);
        for d in others {
            cx.env.emit(d);
        }
        first
    })?;
    Ok(t.dont_touch())
}

/// The note `APP1426` for a step that times the first scenario only, when the design has more
/// than one scenario. A command calls it once, at its start.
pub fn note_first_scenario(ctx: &mut Ctx, step: &str) {
    note_first_scenario_in(&mut ctx.cx(), step);
}

/// [`note_first_scenario`] for code that holds the database and the environment and not the
/// context (a pass).
pub fn note_first_scenario_in(cx: &mut Cx<'_>, step: &str) {
    let snap = cx.db.snapshot();
    let d = &snap.design;
    let list = craft_db::scenarios::effective(&d.scenarios, &d.corners, &d.constraints);
    if let [first, _, ..] = list.as_slice() {
        let msg = format!(
            "`{step}` uses the scenario `{}` only; the design has {} scenarios",
            first.name,
            list.len()
        );
        cx.env
            .emit(Diagnostic::new(crate::codes::STEP_ONE_SCENARIO, msg));
    }
}
