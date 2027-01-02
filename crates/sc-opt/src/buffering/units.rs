//! The stage `buffer` on the units of a design with blocks that several instances use
//! (`design.block`): each block is buffered once on a trial placement of its own, and the top on
//! a trial placement with each block instance a footprint, so no instance needs a copy.
//!
//! The steps, in order (the phase of each is in brackets):
//!
//! 1. One lumped exchange of the port times (`Units::build`, `unit_boundary`: the gain regime,
//!    no wire) gives the top the times of the blocks at the cut pins, and the frame of each
//!    block ([`crate::trial::block_frame`], on its copy, `unit_frames`) gives each instance a
//!    footprint with pins on its edge. The top is then timed approximately at the boundary: the
//!    times of the blocks are the lumped ones, with no wire of their own. The copies of this
//!    step are dropped as soon as the frames are made.
//! 2. The top (`unit_top`): [`trial_placement_blocks`](crate::trial::trial_placement_blocks)
//!    with the footprints as movable macros, a placed Steiner timer seeded at the located cut
//!    pins, the body of the stage with the cut hierarchy index (no tree is punched into a
//!    block) and the repair of the design rules with the same timer and index. Its edits are
//!    committed. The analyses of the top (the timer of the trees, the timers of the repair) are
//!    dropped before the first block. A net that an output pin of a block drives is repaired in
//!    the top: the place and the slew of the pin are the seeded ones, the block is never
//!    resized.
//! 3. The constraints of each block (`unit_rules`): the limits of the design and the slew and
//!    the load of the top at its ports as the top is now
//!    ([`sc_timing::block_rule_constraints`], on one placed timer of the top that is dropped
//!    when the constraints are made). Then each block, one after the other in module order
//!    (`unit_blocks`), on a copy of its own: its trial placement at aspect ratio 1, the shape
//!    of its frame, and the body of the stage. All blocks are written back in one transaction
//!    (`unit_write_back`).
//! 4. The loads at the cut input pins may have risen with the buffering of the blocks
//!    (`unit_reread`): the times of the blocks are exchanged again on copies of the blocks as
//!    written back, with the plain constraints of a block (the rule commands of step 3 would
//!    count the load of the top twice, once as a `set_load` and once as the seeded load), and
//!    the design rules of the top are repaired once more with those. A note (`OPT0240`) counts
//!    the nets of the top whose load at a cut input pin rose.
//!
//! Memory, what is alive at once: in steps 1 and 4 the copies of every block (their edited rows
//! only) and the timers of the top and of every block of the exchange; in step 2 the analyses
//! of the top and the port times; in step 3 the placed timer of the top, then the copies of
//! every block with the edits so far and the analyses (timer, hierarchy index, trial
//! placement) of the one block that runs. The analyses of one step are evicted before the next
//! (`craft_kernel::take`). A seeded timer builds again on every sync (`sc_timing::seeded_rebuilds`
//! counts them), so a run holds at most one such timer and its build, never two.
//! Time: one trial placement per unit, one build of a placed timer for the constraints of the
//! blocks, two exchanges and one more repair of the top. The units run one after the other,
//! parallel inside.
//!
//! The output has the figures of the design as a flat one would give them: the buffers and
//! their area per instance, the violations as an upper bound, and a row per unit. The work of
//! the dynamic program (`vg_work`, `vg_candidates`) and the trial placement metrics are what
//! ran, once for each unit, not once for each instance.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_core::id::{InstId, ModuleId};
use craft_core::names::NameLookup as _;
use craft_db::{BlockFrames, Db, Design, block::BlockCopy};
use craft_kernel::{Cx, Env};
use sc_synth::WireTrialKnobs;
use sc_synth::stats::netlist_stats;
use sc_timing::{BlockConstraints, Scenario, Seeding, Timer, TimingKnobs, WireKnobs};

use super::buffer::{
    BufferOut, Extra, RepairOut, Select, Skipped, UnitBuffer, UnitRole, repair_pass, run_with,
    undo_since,
};
use super::buffer_rows::Stop;
use super::drc_view::DrcCounts;
use super::remove::RemovalOut;
use crate::codes::{BUFFER_UNITS_INPUT_LOAD, BUFFER_UNITS_REFUSED};
use crate::hooks::{TrialFault, armed};
use crate::knobs::OptBufferKnobs;
use crate::trial::block_frame;
use crate::units::{Units, definition_instance_counts, needs_copies_first, refusal_note};

type Counts = BTreeMap<ModuleId, u32>;

/// The advice that goes with every refusal.
const HINT: &str = "run `synthesize -from uniquify -to uniquify` first to give each instance of a block a copy of its own";

fn refused(why: &str) -> Diagnostic {
    Diagnostic::new(BUFFER_UNITS_REFUSED, format!("{why}; {HINT}"))
}

/// The definitions of the blocks when the stage runs as units: a module has several instances,
/// every such module is the definition of a block and no block lies in another block. `None`
/// for a design with no shared module and for a shared module that is no block (the stage then
/// reads the design as it always has: `DB0225`).
///
/// # Errors
/// `OPT0239` when the stage cannot run as units: a block in a block, or `def_out`,
/// `opt.buffer.topology = logical` or `opt.buffer.setup`, which the units do not take.
pub(super) fn unit_defs(ctx: &Cx<'_>, def_out: bool) -> Result<Option<Vec<ModuleId>>, Diagnostic> {
    let snap = ctx.db.snapshot();
    if !sc_synth::needs_copies(&snap.design) {
        return Ok(None);
    }
    let defs = match sc_synth::block_units(&snap.design) {
        Ok(defs) => defs,
        Err(sc_synth::UnitRefusal::SharedNotBlock { .. }) => return Ok(None),
        Err(r) => return Err(refused(&refusal_note(&r).message)),
    };
    let bk = OptBufferKnobs::from_values(&ctx.env.knobs)?;
    if bk.topology != "placed" {
        return Err(refused(&format!(
            "`opt.buffer.topology = {}` runs no trial placement, which the units need",
            bk.topology
        )));
    }
    if def_out {
        return Err(refused(
            "`def_out` writes one trial placement of the flat design, and the units have one for each block",
        ));
    }
    if bk.setup {
        return Err(refused(
            "`opt.buffer.setup` repairs the setup of the whole design on one trial placement",
        ));
    }
    Ok(Some(defs))
}

/// Takes the instances that lie in a block out of `marked`: a block repairs its own.
pub(super) fn keep_top(d: &Design, marked: &mut Vec<InstId>) {
    let Some(top) = d.top else {
        return;
    };
    let cut = craft_db::hier::block_flags(d);
    let mut kids: BTreeMap<ModuleId, Vec<ModuleId>> = BTreeMap::new();
    for i in 0..d.insts.len() {
        if let (true, craft_db::MasterRef::Module(c)) =
            (*d.insts.alive.get(i), *d.insts.master.get(i))
            && !cut.as_ref().is_some_and(|f| f[c.index()])
        {
            kids.entry(*d.insts.parent.get(i)).or_default().push(c);
        }
    }
    let mut reach: BTreeSet<ModuleId> = BTreeSet::from([top]);
    let mut todo = vec![top];
    while let Some(m) = todo.pop() {
        for &c in kids.get(&m).into_iter().flatten() {
            if reach.insert(c) {
                todo.push(c);
            }
        }
    }
    marked.retain(|&i| reach.contains(d.insts.parent.get(i.raw())));
}

/// The stage on the units `defs` (the definitions of the blocks, ascending).
///
/// # Errors
/// The errors of the units and of the body of the stage; the design is as it was.
pub(super) fn run_units(ctx: &mut Cx<'_>, defs: &[ModuleId]) -> Result<BufferOut, Diagnostic> {
    let start_len = ctx.db.history().len();
    match units_body(ctx, defs) {
        Ok(o) => Ok(o),
        Err(e) => Err(undo_since(ctx, start_len, e)),
    }
}

fn module_name(d: &Design, m: ModuleId) -> String {
    d.name(*d.modules.name.get(m.raw())).to_owned()
}

fn extra(
    unit: Option<UnitRole>,
    overlay_out: Option<&mut Option<craft_db::PlacementOverlay>>,
) -> Extra<'_> {
    Extra {
        repair: !armed(TrialFault::NoRepair),
        overlay_out,
        overlay_in: None,
        trees_only: false,
        select: Select::Threshold,
        logical: false,
        unit,
    }
}

/// The constraints of each block with the slew and the load of the top at its ports, as the top
/// is now (`seed`: the times of the blocks at the cut pins; `top_ov`: the placement of the top).
fn block_rules(
    ctx: &Cx<'_>,
    defs: &[ModuleId],
    seed: &Seeding,
    top_ov: &craft_db::PlacementOverlay,
) -> Result<Vec<BlockConstraints>, Diagnostic> {
    let snap = ctx.db.snapshot();
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?.for_drc(true);
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let (mut cut, _) =
        Timer::new_seeded(&snap, &tk, &wk, top_ov, (true, seed.clone()), &ctx.env.job)?;
    cut.update(&ctx.env.job)?;
    let (at_pins, _) = cut.cut_boundary_with_rules(Scenario(0), &ctx.env.job)?;
    let mut rules = Vec::with_capacity(defs.len());
    for &m in defs {
        let mut c = if armed(TrialFault::UnitNoRule) {
            sc_timing::block_constraints(&cut, &snap.design, m)?
        } else {
            sc_timing::block_rule_constraints(&cut, &snap.design, m, &at_pins)?
        };
        if armed(TrialFault::UnitLimitsDropped) {
            c.cmds.retain(|c| {
                !matches!(
                    c.cmd,
                    craft_db::constraints::Cmd::SetMaxTransition { .. }
                        | craft_db::constraints::Cmd::SetMaxCapacitance { .. }
                        | craft_db::constraints::Cmd::SetMaxFanout { .. }
                )
            });
        }
        rules.push(c);
    }
    Ok(rules)
}

/// What the blocks gave: their copies as edited, their outputs and whether any was edited.
struct Blocks {
    copies: Vec<BlockCopy>,
    outs: Vec<(ModuleId, BufferOut)>,
    edited: bool,
}

/// Each block on a copy of its own with its constraints, one after the other in module order.
/// The analyses of a block go with its run.
fn run_blocks(
    ctx: &mut Cx<'_>,
    defs: &[ModuleId],
    rules: Vec<BlockConstraints>,
) -> Result<Blocks, Diagnostic> {
    let mut b = Blocks {
        copies: Vec::with_capacity(defs.len()),
        outs: Vec::with_capacity(defs.len()),
        edited: false,
    };
    for (&m, c) in defs.iter().zip(rules) {
        let mut copy = BlockCopy::new_with_constraints(ctx.db, m, &c.file, &c.mode, c.cmds)
            .map_err(Diagnostic::from)?;
        let before = copy.db().history().len();
        let module = module_name(&ctx.db.snapshot().design, m);
        let out = run_with(
            &mut Cx {
                db: copy.db_mut(),
                env: &mut *ctx.env,
            },
            false,
            &mut extra(Some(UnitRole::Block { module }), None),
        )?;
        b.edited |= copy.db().history().len() > before;
        drop(craft_kernel::take(ctx.env));
        b.outs.push((m, out));
        b.copies.push(copy);
    }
    Ok(b)
}

/// All blocks written back in one transaction, each module of a block once whatever the number of
/// its instances.
fn write_back(ctx: &mut Cx<'_>, copies: &[BlockCopy]) -> Result<(), Diagnostic> {
    let mut t = ctx.db.begin();
    for c in copies {
        if let Err(e) = c.write_back(&mut t) {
            drop(t);
            let mut e = Diagnostic::from(e);
            e.message = format!("{}; {HINT}", e.message);
            return Err(e);
        }
    }
    let _ = t.commit("opt.buffer blocks");
    Ok(())
}

/// The design-rule repair of the top once more with the times of the blocks as they are after
/// their buffering, folded into the output of the top. The times come from copies of the blocks
/// as written back with their plain constraints: a copy that kept the rule commands of
/// [`block_rules`] would count the load of the top twice at its output ports.
fn reread_top(
    ctx: &mut Cx<'_>,
    defs: &[ModuleId],
    counts: &Counts,
    before: &Seeding,
    top_ov: craft_db::PlacementOverlay,
    top_out: &mut BufferOut,
) -> Result<(), Diagnostic> {
    let now = reread_seeds(&*ctx.env, ctx.db, defs)?;
    if let (Seeding::Blocks(a), Seeding::Blocks(b)) = (&now, before) {
        let raised: u64 = a
            .loads_raised(b)
            .iter()
            .map(|(name, bits)| {
                let inst = defs
                    .iter()
                    .find(|&&m| module_name(&ctx.db.snapshot().design, m) == *name)
                    .map_or(1, |m| counts.get(m).copied().unwrap_or(1));
                (*bits as u64) * u64::from(inst)
            })
            .sum();
        if raised > 0 {
            ctx.env.emit(Diagnostic::new(
                BUFFER_UNITS_INPUT_LOAD,
                format!(
                    "the buffering of the blocks raised the load at {raised} input pins of block instances that the top sees; the design rules of the top are repaired again with the new loads"
                ),
            ));
        }
    }
    let area0 = crate::area::design_area(&ctx.db.snapshot())?;
    let (o, _) = repair_pass(ctx, Some(top_ov), Some((true, now)))?;
    let area1 = crate::area::design_area(&ctx.db.snapshot())?;
    drop(craft_kernel::take(ctx.env));
    if let Some(r) = top_out.repair.as_mut() {
        let end = DrcCounts {
            transition: o.end.slew,
            capacitance: o.end.cap,
            fanout: o.end.fanout,
        };
        r.upsized += o.resizes;
        r.nets += o.nets;
        r.buffers += o.buffers;
        r.area_um2 += area1 - area0;
        r.left = end;
        r.stop = if end.transition + end.capacitance + end.fanout == 0 {
            Stop::Clean
        } else {
            Stop::NoMove
        };
        top_out.drc_after = Some(end);
    }
    Ok(())
}

/// The times of the blocks at the cut pins of the top as they are in `db`, from one exchange on
/// copies of the blocks with the plain constraints of a block (no `set_load` or
/// `set_input_transition` of the top, which the exchange seeds itself). The copies and the timers
/// of the exchange are dropped before it returns.
///
/// # Errors
/// The errors of the constraints of a block and of the exchange.
pub fn reread_seeds(env: &Env, db: &Db, defs: &[ModuleId]) -> Result<Seeding, Diagnostic> {
    let _p = env.live.phase("unit_reread");
    let Units { top_seed, .. } = Units::build(env, db, defs, false).map_err(needs_copies_first)?;
    Ok(top_seed)
}

fn units_body(ctx: &mut Cx<'_>, defs: &[ModuleId]) -> Result<BufferOut, Diagnostic> {
    let snap0 = ctx.db.snapshot();
    let counts = definition_instance_counts(&snap0.design);
    let instances = |m: ModuleId| counts.get(&m).copied().unwrap_or(0);
    let k = WireTrialKnobs::from_values(&ctx.env.knobs)?;
    let rebuilds0 = sc_timing::seeded_rebuilds();

    // The port times of the blocks, once, and the frame of each block. The copies go as soon as
    // the frames are made: only the seeds are kept.
    let units = Units::build(&*ctx.env, ctx.db, defs, false).map_err(needs_copies_first)?;
    let mut frames = BlockFrames::new();
    {
        let _p = ctx.env.live.phase("unit_frames");
        for (copy, &m) in units.copies.iter().zip(defs) {
            frames.insert(m, block_frame(&copy.db().snapshot(), &k)?);
        }
    }
    let Units { top_seed: seed, .. } = units;

    // The top, with each block instance a footprint.
    let mut top_ov: Option<craft_db::PlacementOverlay> = None;
    let mut top_out = {
        let _p = ctx.env.live.phase("unit_top");
        run_with(
            ctx,
            false,
            &mut extra(
                Some(UnitRole::Top {
                    seed: seed.clone(),
                    frames,
                }),
                Some(&mut top_ov),
            ),
        )?
    };
    // The analyses of the top go before the blocks run: the timer of the trees and of the
    // repair are the largest values of the command.
    drop(craft_kernel::take(ctx.env));
    let Some(top_ov) = top_ov else {
        return Err(Diagnostic::new(
            craft_kernel::codes::SILENT_FAILURE,
            "the top of the stage buffer on units ended without a trial placement",
        ));
    };

    let rules = {
        let _p = ctx.env.live.phase("unit_rules");
        block_rules(ctx, defs, &seed, &top_ov)?
    };
    let blocks = {
        let _p = ctx.env.live.phase("unit_blocks");
        run_blocks(ctx, defs, rules)?
    };
    if blocks.edited {
        {
            let _p = ctx.env.live.phase("unit_write_back");
            write_back(ctx, &blocks.copies)?;
        }
        drop(blocks.copies);
        // The loads at the input pins of the blocks may have risen with their buffering.
        if !armed(TrialFault::UnitNoReread) {
            reread_top(ctx, defs, &counts, &seed, top_ov, &mut top_out)?;
        }
    }
    let block_outs = blocks.outs;

    let end = ctx.db.snapshot();
    let top_name = end
        .design
        .top
        .map_or_else(String::new, |m| module_name(&end.design, m));
    let mut rows: Vec<UnitBuffer> = block_outs
        .into_iter()
        .map(|(m, out)| UnitBuffer {
            module: module_name(&snap0.design, m),
            instances: instances(m),
            out: Box::new(out),
        })
        .collect();
    rows.push(UnitBuffer {
        module: top_name,
        instances: 1,
        out: Box::new(top_out),
    });
    let mut out = combine(rows);
    out.netlist = netlist_stats(ctx.db);
    out.seeded_rebuilds = sc_timing::seeded_rebuilds() - rebuilds0;
    super::buffer::record_out(ctx, &out);
    Ok(out)
}

/// `a` plus `b` times `w`.
fn add_w(a: &mut u64, b: u64, w: u64) {
    *a = a.saturating_add(b.saturating_mul(w));
}

fn add_counts(a: &mut DrcCounts, b: DrcCounts, w: u64) {
    add_w(&mut a.transition, b.transition, w);
    add_w(&mut a.capacitance, b.capacitance, w);
    add_w(&mut a.fanout, b.fanout, w);
}

fn merge_counts(a: &mut Option<DrcCounts>, b: Option<DrcCounts>, w: u64) {
    if let Some(b) = b {
        add_counts(a.get_or_insert_with(DrcCounts::default), b, w);
    }
}

/// The output of the stage over its units, as the field `units` of [`BufferOut`] says.
fn combine(rows: Vec<UnitBuffer>) -> BufferOut {
    let mut out = BufferOut {
        nets_selected: 0,
        nets_buffered: 0,
        buffers: 0,
        by_cell: BTreeMap::new(),
        area_by_cell: BTreeMap::new(),
        buffer_area_um2: 0.0,
        max_levels: 0,
        vg_work: 0,
        vg_candidates: 0,
        max_root_load_ff: 0.0,
        skipped: Skipped::default(),
        drc_before: None,
        drc_trees: None,
        drc_after: None,
        repair: None,
        setup: None,
        removal: None,
        netlist: None,
        units: Vec::new(),
        upper_bound: true,
        seeded_rebuilds: 0,
    };
    for u in &rows {
        let (o, w) = (&*u.out, u64::from(u.instances));
        #[allow(clippy::cast_precision_loss, reason = "an instance count")]
        let wf = w as f64;
        add_w(&mut out.nets_selected, o.nets_selected, w);
        add_w(&mut out.nets_buffered, o.nets_buffered, w);
        add_w(&mut out.buffers, o.buffers, w);
        for (c, n) in &o.by_cell {
            add_w(out.by_cell.entry(c.clone()).or_insert(0), *n, w);
        }
        for (c, a) in &o.area_by_cell {
            *out.area_by_cell.entry(c.clone()).or_insert(0.0) += a * wf;
        }
        out.buffer_area_um2 += o.buffer_area_um2 * wf;
        out.max_levels = out.max_levels.max(o.max_levels);
        // What ran, once for each unit, whatever the number of its instances.
        out.vg_work = out.vg_work.saturating_add(o.vg_work);
        out.vg_candidates = out.vg_candidates.saturating_add(o.vg_candidates);
        out.max_root_load_ff = out.max_root_load_ff.max(o.max_root_load_ff);
        let s = &mut out.skipped;
        add_w(&mut s.clock, o.skipped.clock, w);
        add_w(&mut s.ideal, o.skipped.ideal, w);
        add_w(&mut s.fixed, o.skipped.fixed, w);
        add_w(&mut s.multi_driver, o.skipped.multi_driver, w);
        add_w(&mut s.three_state, o.skipped.three_state, w);
        add_w(&mut s.constant, o.skipped.constant, w);
        add_w(&mut s.guarded, o.skipped.guarded, w);
        add_w(&mut s.shape, o.skipped.shape, w);
        merge_counts(&mut out.drc_before, o.drc_before, w);
        merge_counts(&mut out.drc_trees, o.drc_trees, w);
        merge_counts(&mut out.drc_after, o.drc_after, w);
        if let Some(r) = &o.repair {
            let t = out.repair.get_or_insert_with(|| RepairOut {
                stop: Stop::Clean,
                start: DrcCounts::default(),
                left: DrcCounts::default(),
                upsized: 0,
                nets: 0,
                buffers: 0,
                area_um2: 0.0,
            });
            add_counts(&mut t.start, r.start, w);
            add_counts(&mut t.left, r.left, w);
            add_w(&mut t.upsized, r.upsized, w);
            add_w(&mut t.nets, r.nets, w);
            add_w(&mut t.buffers, r.buffers, w);
            t.area_um2 += r.area_um2 * wf;
        }
        if let Some(r) = &o.removal {
            let t = out.removal.get_or_insert_with(RemovalOut::default);
            add_w(&mut t.inserted, r.inserted, w);
            add_w(&mut t.trees, r.trees, w);
            add_w(&mut t.buffers, r.buffers, w);
            add_w(&mut t.moved, r.moved, w);
            for (c, n) in &r.kept {
                add_w(t.kept.entry(c.clone()).or_insert(0), *n, w);
            }
            for (c, n) in &r.buffers_by_origin {
                add_w(t.buffers_by_origin.entry(c.clone()).or_insert(0), *n, w);
            }
        }
    }
    if let Some(r) = out.repair.as_mut() {
        let l = r.left;
        r.stop = if l.transition + l.capacitance + l.fanout == 0 {
            Stop::Clean
        } else {
            Stop::NoMove
        };
    }
    out.units = rows;
    out
}
