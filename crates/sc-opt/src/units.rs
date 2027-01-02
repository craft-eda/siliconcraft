//! The units of a design with blocks that several instances use: the top with its blocks cut
//! and each block as a design of its own (`craft_db::block::BlockCopy`), with the times at the
//! ports exchanged between them (`sc_timing::exchange`). The stage `datapath` times its trial
//! with them, and the stage `remap` runs on them.

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_core::id::ModuleId;
use craft_db::{Db, block::BlockCopy};
use craft_kernel::Env;
use sc_synth::UnitRefusal;
use sc_timing::{Regime, Scenario, Seeding, Timer};

use crate::codes::{UNIT_NESTED_BLOCK, UNIT_SHARED_NOT_BLOCK};

/// The note for a design that cannot be timed or edited as units.
#[must_use]
pub fn refusal_note(r: &UnitRefusal) -> Diagnostic {
    match r {
        UnitRefusal::SharedNotBlock { module } => Diagnostic::new(
            UNIT_SHARED_NOT_BLOCK,
            format!("the module `{module}` is used by several instances and is no block"),
        ),
        UnitRefusal::Nested { inner, outer } => Diagnostic::new(
            UNIT_NESTED_BLOCK,
            format!("the block `{inner}` lies in the block `{outer}`"),
        ),
    }
}

/// The codes with which a caller goes back to copies: what the constraints of a block and the
/// exchange of the port times cannot carry.
#[must_use]
pub fn falls_back(e: &Diagnostic) -> bool {
    let c = e.code().as_str();
    matches!(
        c,
        "TIM0829" | "TIM0830" | "TIM0832" | "TIM0833" | "TIM0835" | "DB0225" | "DB0232"
    ) || ("TIM0836"..="TIM0844").contains(&c)
}

/// A refusal of the units: the stage or command fails with the code of the reason, since no
/// copy of a block was made to time it alone.
#[must_use]
pub fn needs_copies_first(mut e: Diagnostic) -> Diagnostic {
    if falls_back(&e) {
        e.message = format!(
            "{}; run `synthesize -from uniquify -to uniquify` first to give each instance of a block a copy of its own",
            e.message
        );
    }
    e
}

/// The live instances that name each module as their master (per definition, not per
/// occurrence in the instance tree: see `craft_db::occurrence::occurrence_counts`), in one pass
/// over the instance column (not one per block).
#[must_use]
pub fn definition_instance_counts(
    d: &craft_db::Design,
) -> std::collections::BTreeMap<ModuleId, u32> {
    let mut counts = std::collections::BTreeMap::new();
    for i in 0..d.insts.len() {
        if let (true, craft_db::MasterRef::Module(c)) =
            (*d.insts.alive.get(i), *d.insts.master.get(i))
        {
            let n: &mut u32 = counts.entry(c).or_insert(0);
            *n = n.saturating_add(1);
        }
    }
    counts
}

/// An error of the build of the top with cut blocks, as the units read it: the top has no cell of
/// a block, so a name of the constraints that lies inside one resolves to nothing there
/// (`TIM0201`), which is `TIM0838` for the units.
fn names_inside(e: Diagnostic) -> Diagnostic {
    if e.code() == sc_timing::codes::QUERY_EMPTY {
        Diagnostic::new(
            sc_timing::codes::BLOCK_NAMES_INSIDE,
            format!(
                "a command names an object that the top with its blocks cut lacks: {}",
                e.message
            ),
        )
    } else {
        e
    }
}

/// The seeds of the two sides after an exchange.
pub struct Seeds {
    /// For the timers of the blocks (read side: a path across a block reads the flat slack).
    pub for_blocks: Seeding,
    /// For the timer of the top with its blocks cut.
    pub for_top: Seeding,
    /// The notes of the exchange (`TIM0828`).
    pub notes: Vec<Diagnostic>,
}

/// The blocks of a design as designs of their own, with the seeds of the first exchange.
///
/// Memory: one copy of each distinct block (its edited rows) and the seeds, which are the port
/// times only; the timers of the exchange are dropped when the seeds are taken.
pub struct Units {
    /// The copies, ascending by block module.
    pub copies: Vec<BlockCopy>,
    /// The port bits of the blocks that are constant in some instance and are timed as free
    /// inputs, since a block is made once (`sc_timing::BlockConstraints::free_constants`, the
    /// note `TIM0845`).
    pub free_constants: usize,
    /// The seeds a block is remapped and read with: the times of the top at its ports, with the
    /// required times of the top on the paths across a block.
    pub block_seed: Seeding,
    /// The seeds the top is remapped with: the times of the blocks at the cut points.
    pub top_seed: Seeding,
    gk: sc_timing::TimingKnobs,
    wk: sc_timing::WireKnobs,
}

impl Units {
    /// Makes a copy of each block of `defs` of `db` with the constraints of `block_constraints`
    /// and exchanges the port times once, in the gain regime. The copies keep every group of
    /// their edits (`set_undo_limit(usize::MAX)`): the rounds of the remap mark and take back.
    /// `drop_clock` is the test fault that leaves the clocks out of the constraints.
    ///
    /// # Errors
    /// The errors of the constraints of a block and of the exchange (`falls_back`).
    pub fn build(
        env: &Env,
        db: &Db,
        defs: &[ModuleId],
        drop_clock: bool,
    ) -> Result<Units, Diagnostic> {
        let tk = sc_timing::TimingKnobs::from_values(&env.knobs)?;
        // The regime of the units is the gain regime, as the leases read it.
        Ok(Units::build_inner(env, db, defs, drop_clock, Regime::Gain.knobs(&tk), false)?.0)
    }

    /// [`Units::build`] with the timer knobs `gk` the units are timed with, for a reader that
    /// has a regime of its own (the design-rule check reads the Liberty tables). The wire knobs
    /// are those of `env`.
    ///
    /// The exchange of the port times that the units were built with comes back as well (the
    /// timers of the top and of the blocks, as [`Units::exchanged`] gives them for the same
    /// snapshot), so a reader that needs them makes no exchange of its own.
    ///
    /// # Errors
    /// As [`Units::build`].
    pub fn build_with(
        env: &Env,
        db: &Db,
        defs: &[ModuleId],
        drop_clock: bool,
        gk: sc_timing::TimingKnobs,
    ) -> Result<(Units, sc_timing::Exchange), Diagnostic> {
        Units::build_inner(env, db, defs, drop_clock, gk, true)
    }

    /// [`Units::build_with`]; with `rules` each block also gets the slew that the top gives
    /// at its input ports for the design rules (`sc_timing::block_slew_constraints`), which
    /// the readers of the design rules need and the remap does not.
    fn build_inner(
        env: &Env,
        db: &Db,
        defs: &[ModuleId],
        drop_clock: bool,
        gk: sc_timing::TimingKnobs,
        rules: bool,
    ) -> Result<(Units, sc_timing::Exchange), Diagnostic> {
        let wk = sc_timing::WireKnobs::from_values(&env.knobs)?;
        let _phase = env.live.phase("unit_boundary");
        let snap = db.snapshot();
        // The copies of the blocks with the constraints made from `top`, and with the slews of
        // the design rules at the block inputs when `at_pins` is given.
        let make = |top: &Timer,
                    at_pins: Option<&sc_timing::Boundary>|
         -> Result<(Vec<BlockCopy>, usize), Diagnostic> {
            let mut copies: Vec<BlockCopy> = Vec::with_capacity(defs.len());
            let mut free_constants = 0;
            for &m in defs {
                let mut c = match at_pins {
                    Some(b) => sc_timing::block_slew_constraints(top, &snap.design, m, b)?,
                    None => sc_timing::block_constraints(top, &snap.design, m)?,
                };
                free_constants += c.free_constants;
                if drop_clock {
                    c.cmds.retain(|c| {
                        !matches!(c.cmd, craft_db::constraints::Cmd::CreateClock { .. })
                    });
                }
                let mut copy = BlockCopy::new_with_constraints(db, m, &c.file, &c.mode, c.cmds)
                    .map_err(Diagnostic::from)?;
                copy.db_mut().set_undo_limit(usize::MAX);
                copies.push(copy);
            }
            Ok((copies, free_constants))
        };
        let (mut copies, mut free_constants) = {
            let (mut top, _) =
                Timer::new_cut_blocks(&snap, &gk, &wk, &env.job).map_err(names_inside)?;
            top.update(&env.job).map_err(names_inside)?;
            make(&top, None)?
        };
        let mut first = exchange_of(env, &snap, &copies, (&gk, &wk))?;
        if rules {
            // The slew at a cut input pin that no launch reaches is the check slew of the top
            // timed with the loads of the blocks, so it is read after the first exchange; the
            // blocks are then made again with it and exchanged once more. It is no time: no
            // block timer is seeded with it.
            let (at_pins, _) = first
                .top
                .cut_boundary_with_rules(Scenario(0), &env.job)
                .map_err(names_inside)?;
            (copies, free_constants) = make(&first.top, Some(&at_pins))?;
            first = exchange_of(env, &snap, &copies, (&gk, &wk))?;
        }
        let units = Units {
            copies,
            free_constants,
            block_seed: first.top_seeding(),
            top_seed: first.block_seeding(),
            gk,
            wk,
        };
        Ok((units, first))
    }

    /// The exchange of the port times between the top `top` and the copies as they are now.
    ///
    /// # Errors
    /// The errors of the timers and of the readers of the ports.
    pub fn exchange(&self, env: &Env, top: &craft_db::Snapshot) -> Result<Seeds, Diagnostic> {
        let x = self.exchanged(env, top)?;
        Ok(Seeds {
            for_blocks: x.top_seeding(),
            for_top: x.block_seeding(),
            notes: x.notes.clone(),
        })
    }

    /// The exchange of the port times between the top `top` and the copies as they are now,
    /// with the timers of its last round: the top with its blocks cut and each block, seeded with
    /// the times of the other side and updated. Readers of one scenario (`Scenario(0)`) read
    /// them without a build of their own.
    ///
    /// Memory: the timers of the top and of every block at once.
    ///
    /// # Errors
    /// As [`Units::exchange`].
    pub fn exchanged(
        &self,
        env: &Env,
        top: &craft_db::Snapshot,
    ) -> Result<sc_timing::Exchange, Diagnostic> {
        exchange_of(env, top, &self.copies, (&self.gk, &self.wk))
    }
}

/// The exchange of the port times between `top` and `copies`, in the gain regime.
fn exchange_of(
    env: &Env,
    top: &craft_db::Snapshot,
    copies: &[BlockCopy],
    (gk, wk): (&sc_timing::TimingKnobs, &sc_timing::WireKnobs),
) -> Result<sc_timing::Exchange, Diagnostic> {
    let snaps: Vec<craft_db::Snapshot> = copies.iter().map(|c| c.db().snapshot()).collect();
    let refs: Vec<&craft_db::Snapshot> = snaps.iter().collect();
    sc_timing::exchange(top, &refs, (gk, wk), Scenario(0), &env.job)
}
