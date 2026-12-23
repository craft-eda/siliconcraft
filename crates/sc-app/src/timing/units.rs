//! The timers of a design with blocks that several instances use, for the commands that read the
//! design as it is (`timing.drc`, `timing.summary`).
//!
//! A module that several instances share has no timer of its own in the whole design (`DB0225`).
//! When every such module is a block (`design.block`) and none lies in another, the design is read
//! as units: the top with its blocks cut, and each block as a design of its own, with the times at
//! the ports exchanged between them (`sc_opt::units`, the one implementation the stages `datapath`
//! and `remap` use). A block is read once, in the worst context of its instances, and counts once
//! for each instance. The exchange times the first scenario only and reads no wire model and no
//! buffered-net model, so a design that needs more is refused with the code of the exchange and
//! the hint to run `uniquify` first.
//!
//! Memory: the timers of the top and of every block at once (`Units::exchanged`).

use sc_api::diag::Diagnostic;
use sc_core::names::NameLookup as _;
use sc_kernel::Ctx;
use sc_timing::drc::DrcSkip;
use sc_timing::{Exchange, Timer, TimingKnobs};

use crate::codes::UNIT_ONE_SCENARIO;

/// One unit: the top or a block.
pub(super) struct Unit {
    /// The name of the module: the top, or the definition of the block.
    pub module: String,
    /// The live instances of the module: 1 for the top.
    pub instances: u64,
    /// The timer of the unit, seeded and updated.
    pub timer: Timer,
    /// The nets another unit checks, which the design-rule check leaves out of this one.
    pub skip: DrcSkip,
}

/// The units of the committed design, the top first and then the blocks ascending, or `None` when
/// the design is read as it is: no module is shared, or a shared module is no block or a block
/// lies in a block (the build of the one timer then refuses the shared module, `DB0225`).
/// `knobs` are the timer knobs of the reader. With `plain` the units are timed without a
/// buffered-net model, which is the only way the exchange times; a reader that has one in its
/// knobs (`timing.buffered`) says so with `plain` false and gets `TIM0832`.
///
/// # Errors
/// The errors of the constraints of a block and of the exchange, with the hint to run `uniquify`
/// first; `APP1471` for a design with more than one scenario. A design read as it is takes the
/// backend of the timer build, not here.
pub(super) fn units(
    ctx: &mut Ctx,
    knobs: TimingKnobs,
    plain: bool,
) -> Result<Option<Vec<Unit>>, Diagnostic> {
    let snap = ctx.db.snapshot();
    if !sc_synth::needs_copies(&snap.design) {
        return Ok(None);
    }
    let Ok(defs) = sc_synth::block_units(&snap.design) else {
        return Ok(None);
    };
    ctx.env.backend("sta", &[sc_kernel::Backend::Cpu])?;
    if !plain && knobs.buffered != "off" {
        return Err(sc_opt::units::needs_copies_first(Diagnostic::new(
            sc_timing::codes::BOUNDARY_LUMPED,
            "block units are timed without a buffered-net model (`timing.buffered`)",
        )));
    }
    let _phase = ctx.env.live.phase("build");
    let units = sc_opt::units::Units::build_with(&ctx.env, &ctx.db, &defs, false, knobs)
        .map_err(sc_opt::units::needs_copies_first)?;
    let Exchange {
        top, blocks, notes, ..
    } = units
        .exchanged(&ctx.env, &snap)
        .map_err(sc_opt::units::needs_copies_first)?;
    for n in notes {
        ctx.env.emit(n);
    }
    if top.scenarios().len() > 1 {
        return Err(Diagnostic::new(
            UNIT_ONE_SCENARIO,
            format!(
                "the design has {} scenarios and its blocks are timed as units, which time the first scenario only; run `synthesize -from uniquify -to uniquify` first",
                top.scenarios().len()
            ),
        ));
    }
    let d = &snap.design;
    let counts = sc_opt::units::instance_counts(d);
    let name = |m: sc_core::id::ModuleId| d.name(*d.modules.name.get(m.raw())).to_owned();
    let mut out = Vec::with_capacity(blocks.len() + 1);
    out.push(Unit {
        module: d.top.map_or_else(String::new, name),
        instances: 1,
        timer: top,
        skip: DrcSkip::CutDriven,
    });
    for (timer, &def) in blocks.into_iter().zip(&defs) {
        out.push(Unit {
            module: name(def),
            instances: u64::from(counts.get(&def).copied().unwrap_or(0)),
            timer,
            skip: DrcSkip::PortDriven,
        });
    }
    Ok(Some(out))
}
