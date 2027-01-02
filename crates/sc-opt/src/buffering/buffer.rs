//! The stage `buffer`: buffer trees for the high-fanout nets of a design, on a trial placement.
//!
//! The pass `buffer_trial` runs the trial placement itself, times the design on it, reads the nets at
//! `timing.hfn.threshold` terminals, builds a tree for each in parallel (`crate::build_net`)
//! and commits all trees in one transaction, in net ID order, after the independent
//! self-check. The design rules that are left are then repaired by the pass `repair_design` on the
//! trial placement (`crate::RepairDesign` with `overlay`: the same pass as the phase `design_rules`
//! of `optimize`, which reads the overlay in place of the committed placement and puts its new
//! buffers on it). Nothing is committed on any error.
//!
//! Memory: the timer and the estimator of the command (`drc_view::Timers`, built once and synced
//! by the trees), the hierarchy index of the command (built once, patched by each
//! commit), the trial placement, the segments of the selected nets, and per thread the arrays of the net it works on (see
//! `crate::run`). The plans of all nets are held until the commit.

use crate::hooks::{LogicalFault, TreesFault, TrialFault, armed};
use std::collections::{BTreeMap, BTreeSet};

use crate::codes::{
    BUFFERED, LOGICAL, MODE_DRC, SKIP_CLOCK, SKIP_CONSTANT, SKIP_FIXED, SKIP_GUARDED, SKIP_IDEAL,
    SKIP_MULTI, SKIP_SHAPE, SKIP_TRISTATE, TRIAL_DEF_LOGICAL,
};
use crate::{
    Hier, HierDelta, HierState, Names, OptBufferKnobs, OptKnobs, build_net, usable_buffers,
};
use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_core::geom::Orient;
use craft_core::id::{LibCellId, ModuleId};
use craft_db::{LibSet, Snapshot};
use craft_kernel::{Cx, try_map, try_map_costed};
use sc_buffer::BuildKnobs;
use sc_synth::{DontUse, WireTrialKnobs};
use sc_timing::wire::steiner_knobs;
use sc_timing::{HfnKnobs, TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::buffer_rows::{Rows, Stop};
use super::drc_view::{DrcCounts, Ready};
use super::remove::{Commit, RemovalOut, inserted, remove_trees};
use super::source::{NetJob, Skip, Source};
use super::trial_def;
use crate::engine::drv::{Counts, DrvOutcome, RepairDesign};
use craft_db::PlacementOverlay;

/// The writer of the trial placement file of `def_out`: the database, the overlay and the path;
/// the notes of the writer come back. It is a function the command passes, because the DEF
/// writer is in a command crate.
pub type TrialDefWriter<'a> =
    &'a dyn Fn(&craft_db::Db, &PlacementOverlay, &str) -> Result<Vec<Diagnostic>, Diagnostic>;

/// The trial placement file: its path and the writer.
pub type DefOut<'a> = Option<(&'a str, TrialDefWriter<'a>)>;
use crate::buffers::buffer_list;
use crate::trial::{trial_placement, trial_placement_blocks};
use craft_kernel::fail_in;
use sc_synth::stats::{NetlistStats, netlist_stats};
use sc_timing::drc::DrcNets;
use sc_timing::stage::StageWire;
use sc_timing::{Rules, Timing, TimingKey};

/// The state of the command over its steps.
struct TreeState {
    /// The trial placement with the buffers placed, `None` for logical.
    overlay: Option<PlacementOverlay>,
    /// The estimator and the timer of the trees.
    timers: craft_kernel::Lease<Timing>,
    /// Whether new buffers are committed `Placed` at their places in the transaction that
    /// makes them, instead of placed on the trial overlay after it.
    place: bool,
    /// The hierarchy index of the command.
    hier: craft_kernel::Lease<HierState>,
    /// The rows of the loop (`buffer.iter`).
    rows: Rows,
}

/// `crate::apply` with every new buffer marked as inserted by a repair step and, with `place`,
/// committed `Placed` at its place in the same transaction (a `Place` operation, which
/// `crate::verify` allows). With `centre` the place of a tree is where the middle of the cell
/// goes, so the lower-left corner is put half the cell size below and left of it. The caller
/// drops the transaction on `Err`.
#[allow(clippy::too_many_arguments, reason = "the edit and its marks")]
pub fn apply_placed(
    txn: &mut craft_db::Txn<'_>,
    libs: &LibSet,
    names: &mut Names,
    plans: &[crate::BufferPlan],
    resizes: &[crate::ResizePlan],
    place: bool,
    centre: bool,
    marks: &craft_db::dont_touch::DontTouch,
) -> Result<crate::Applied, Diagnostic> {
    let applied = crate::apply(
        txn,
        libs,
        names,
        plans,
        resizes,
        if armed(LogicalFault::BuffersUnmarked) {
            craft_db::InstOrigin::Netlist
        } else {
            craft_db::InstOrigin::Repair
        },
        marks,
    )?;
    if place {
        for &(inst, at) in &applied.buffers {
            let mut at = at;
            if centre
                && !armed(TreesFault::CornerPlaced)
                && let craft_db::MasterRef::LibCell(c) = *txn.design().insts.master.get(inst.raw())
            {
                let size = libs.master(c).size;
                at.x -= size.x / 2;
                at.y -= size.y / 2;
            }
            txn.place(inst, at, Orient::N, craft_db::PlaceStatus::Placed)?;
        }
    }
    Ok(applied)
}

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

/// What the repair of the design rules did.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairOut {
    /// Why the repair stopped.
    pub stop: Stop,
    /// The violations before the repair.
    pub start: DrcCounts,
    /// The violations after the repair.
    pub left: DrcCounts,
    /// The drivers that went to another cell.
    pub upsized: u64,
    /// The nets that got an edit.
    pub nets: u64,
    /// The buffers inserted.
    pub buffers: u64,
    /// The cell area the repair added, in um^2 (negative when the cells got smaller).
    pub area_um2: f64,
}

/// What the setup repair on the trial placement did (`opt.buffer.setup`). The slacks are those of
/// the trial placement with its Steiner wires, in ps.
#[derive(Debug, Serialize, JsonSchema)]
pub struct SetupOut {
    /// The worst setup slack before the repair, `null` without a timed endpoint.
    pub wns_before_ps: Option<f64>,
    /// The total negative setup slack before the repair.
    pub tns_before_ps: f64,
    /// The endpoints below 0 before the repair.
    pub violating_before: u64,
    /// The worst setup slack after the repair.
    pub wns_after_ps: Option<f64>,
    /// The total negative setup slack after the repair.
    pub tns_after_ps: f64,
    /// The endpoints below 0 after the repair.
    pub violating_after: u64,
    /// The passes of the search.
    pub passes: u64,
    /// The cells resized to a larger cell.
    pub upsized: u64,
    /// The cells resized to a smaller cell.
    pub downsized: u64,
    /// The cell area the repair added, in um^2.
    pub area_um2: f64,
}

/// The output of the setup repair from its outcome.
fn setup_out(o: &crate::engine::Outcome) -> SetupOut {
    let ps = |v: i64| sc_timing::path::TNS_SCALE.to_f64(v);
    let (a, b) = (&o.report.start_fig, &o.report.end_fig);
    SetupOut {
        wns_before_ps: a.wns.map(ps),
        tns_before_ps: ps(a.tns),
        violating_before: a.violating,
        wns_after_ps: b.wns.map(ps),
        tns_after_ps: ps(b.tns),
        violating_after: b.violating,
        passes: u64::try_from(o.report.rows.len()).unwrap_or(u64::MAX),
        upsized: o.changes.upsized,
        downsized: o.changes.downsized,
        area_um2: o.changes.area_delta_um2,
    }
}

fn counts_of(c: Counts) -> DrcCounts {
    DrcCounts {
        transition: c.slew,
        capacitance: c.cap,
        fanout: c.fanout,
    }
}

/// The output of the stage `buffer`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BufferOut {
    /// The nets at the threshold.
    pub nets_selected: u64,
    /// The nets that got a tree.
    pub nets_buffered: u64,
    /// The buffers inserted.
    pub buffers: u64,
    /// The buffers inserted, by library cell.
    pub by_cell: BTreeMap<String, u64>,
    /// The area of the buffers inserted, by library cell, in um^2.
    pub area_by_cell: BTreeMap<String, f64>,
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
    /// The violations on the trial placement after the trees, before the repair.
    pub drc_trees: Option<DrcCounts>,
    /// The violations on the end placement, after the repair.
    pub drc_after: Option<DrcCounts>,
    /// The repair of the violations by the pass `repair_design`.
    pub repair: Option<RepairOut>,
    /// The setup repair on the trial placement (`opt.buffer.setup`), `null` when it did not run.
    pub setup: Option<SetupOut>,
    /// The inserted buffer trees taken out first because a net of theirs violates a design
    /// rule, `null` when the design has no inserted buffer.
    pub removal: Option<RemovalOut>,
    /// The statistics of the netlist after the command: `netlist.*` counts every module instance, a module instantiated `n` times counts `n` times; `netlist.ports` are the ports of the top module and `netlist.instance_pins` leave out power and ground pins. Absent for `opt.repair_design`. Absent when no library is loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netlist: Option<NetlistStats>,
    /// The units of a design with blocks that several instances use, blocks ascending then the
    /// top; empty for any other design. The figures above are then over the units: the counts
    /// of the top plus those of each block times its instances (`netlist.*` counts the same
    /// way), `max_levels` and `max_root_load_ff` the largest of the units, `vg_work` and `vg_candidates` the sum over the units (the work ran once for each unit, not for each instance), and the violations
    /// are an upper bound (`upper_bound`), because a block is repaired once, in the worst
    /// context of its instances. The setup repair (`opt.buffer.setup`) is refused with blocks.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<UnitBuffer>,
    /// The violation counts are the sums over the units with each block counted once for each
    /// instance.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub upper_bound: bool,
    /// The builds of timers with seeds in the stage on units: the first build of each and the
    /// build again of each sync (a seeded timer builds again on every sync). Zero for any other
    /// run.
    #[serde(skip_serializing_if = "is_zero")]
    pub seeded_rebuilds: u64,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature `skip_serializing_if` calls"
)]
fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// The buffering of one unit of a design with blocks that several instances use: a block, run
/// alone on a copy of its own, or the top with its blocks cut.
#[derive(Debug, Serialize, JsonSchema)]
pub struct UnitBuffer {
    /// The module of the unit: the definition of the block or the top.
    pub module: String,
    /// The instances of the module in the design (1 for the top).
    pub instances: u32,
    /// What the stage did in the unit, with the figures of the unit alone.
    pub out: Box<BufferOut>,
}

/// The rule that chooses the nets that get a tree.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Select {
    /// Nets with at least `timing.hfn.threshold` load terminals.
    #[default]
    Threshold,
    /// Nets with at least two load terminals that one stage of the largest allowed buffer
    /// cannot carry.
    Stage,
}

pub fn require_committed(snap: &Snapshot, db_id: u64) -> Result<(), Diagnostic> {
    use craft_core::names::NameLookup as _;
    use craft_db::PlacementView as _;
    let d = &snap.design;
    let block = crate::remove::BLOCK;
    let blocks: Vec<u32> = (0..d.insts.len().div_ceil(block)).collect();
    let firsts = try_map(&blocks, |_, &b| {
        let end = ((b + 1) * block).min(d.insts.len());
        Ok((b * block..end).find(|&i| {
            *d.insts.alive.get(i)
                && matches!(d.insts.master.get(i), craft_db::MasterRef::LibCell(_))
                && *d.insts.status.get(i) == craft_db::PlaceStatus::Unplaced
        }))
    })?;
    let bad = firsts
        .into_iter()
        .flatten()
        .next()
        .filter(|_| !armed(crate::hooks::TreesFault::NoCellPlaceCheck));
    if let Some(i) = bad {
        return Err(Diagnostic::new(
            crate::codes::NO_COMMITTED_PLACEMENT,
            format!(
                "`buffer_trees` builds trees on the committed placement, but the cell `{}` has no place",
                d.inst_name(i)
            ),
        ));
    }
    let at = craft_db::DesignPlacement::of(db_id, snap);
    let port = (0..d.ports.len()).find(|&p| {
        *d.ports.alive.get(p)
            && Some(*d.ports.module.get(p)) == d.top
            && d.ports.net_of(craft_core::id::PortId::new(p)).is_some()
            && at.io_pin(craft_core::id::PortId::new(p)).is_none()
    });
    let port = port.filter(|_| !armed(crate::hooks::TreesFault::NoPortPlaceCheck));
    match port {
        None => Ok(()),
        Some(p) => Err(Diagnostic::new(
            crate::codes::NO_IO_PLACE,
            format!(
                "`buffer_trees` builds trees on the committed placement, but the port `{}` has no placed I/O pin",
                d.name(*d.ports.name.get(p))
            ),
        )),
    }
}

/// The candidate step in database units, at least 1; 0 without a wire model.
#[must_use]
pub fn step_dbu(um: f64, dbu_per_um: Option<f64>) -> i64 {
    dbu_per_um.map_or(0, |d| {
        #[allow(clippy::cast_possible_truncation, reason = "a rounded step in dbu")]
        let v = (um * d).round() as i64;
        v.max(1)
    })
}

fn metric(ctx: &mut Cx<'_>, name: &str, v: f64) {
    ctx.env.events.metric(None, name, v);
}

#[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
fn count(ctx: &mut Cx<'_>, name: &str, v: u64) {
    metric(ctx, name, v as f64);
}

/// The trial placement, when the topology asks for it.
fn overlay(
    ctx: &mut Cx<'_>,
    snap: &Snapshot,
    placed: bool,
    frames: Option<&craft_db::BlockFrames>,
    role: Option<&UnitRole>,
) -> Result<Option<craft_db::PlacementOverlay>, Diagnostic> {
    if !placed {
        return Ok(None);
    }
    let mut k = WireTrialKnobs::from_values(&ctx.env.knobs)?;
    // A block is placed at aspect ratio 1, the footprint its frame gave the top
    // ([`crate::trial::block_frame`]), so its pins are where the top put them.
    if matches!(role, Some(UnitRole::Block { .. })) {
        k.aspect_ratio = 1.0;
    }
    let t = match frames {
        Some(f) => trial_placement_blocks(snap, &k, ctx.env, f)?,
        None => trial_placement(snap, &k, ctx.env)?,
    };
    // One set of names for the run, one for each unit of the stage on units: a unit does not
    // overwrite the figures of another.
    let prefix = match role {
        None => "opt.buffer.trial".to_owned(),
        Some(UnitRole::Top { .. }) => "opt.buffer.trial.top".to_owned(),
        Some(UnitRole::Block { module }) => format!("opt.buffer.trial.block.{module}"),
    };
    #[allow(clippy::cast_precision_loss, reason = "a count for a metric")]
    metric(ctx, &format!("{prefix}.iters"), t.iters as f64);
    metric(ctx, &format!("{prefix}.hpwl.dbu"), t.hpwl_dbu);
    Ok(Some(t.overlay))
}

/// The pass `buffer_trial` with a new estimator and a new timer for the trees and for every repair
/// round in place of the one synced timer of the run: the reference of the tests that the synced
/// timer gives the same result.
///
/// # Errors
/// As the pass.
#[doc(hidden)]
pub fn run_timer_per_round(ctx: &mut Cx<'_>) -> Result<BufferOut, Diagnostic> {
    run(ctx, true, false, None)
}

/// What the reference entry point (`reference.rs`) asks of the command besides its result.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each entry point that shares the command body"
)]
pub struct Extra<'a> {
    /// Whether the repair rounds run. Without them only the trees are built and committed.
    pub repair: bool,
    /// Where the placement the command ends on goes, with the new buffers placed on it: the
    /// trial overlay, `None` on the committed placement.
    pub overlay_out: Option<&'a mut Option<craft_db::PlacementOverlay>>,
    /// A trial placement made before, used instead of a new one (the command makes the same
    /// one: it is deterministic).
    pub overlay_in: Option<craft_db::PlacementOverlay>,
    /// The entry is `buffer_trees`: only the name in the notes of the command changes.
    pub trees_only: bool,
    /// How the nets that get a tree are chosen (`buffer_trees`, the pass `logical_trees`).
    pub select: Select,
    /// The entry is the pass `logical_trees`: every sink at its driver, no placement, whatever
    /// `opt.buffer.topology` says. Only with `trees_only` and not `committed`.
    pub logical: bool,
    /// The run is a unit of the stage on a design with blocks that several instances use
    /// (`units.rs`); `None` for every other run.
    pub unit: Option<UnitRole>,
}

/// The part of a run of the body in the stage `buffer` on the units of a design with blocks
/// that several instances use (`units.rs`).
pub enum UnitRole {
    /// The top: each block instance is a footprint in the trial placement and a leaf of the
    /// hierarchy index, and the timer is seeded with the times of the blocks at their pins.
    Top {
        /// What starts and ends at the cut pins.
        seed: sc_timing::Seeding,
        /// The footprints and pin places of the blocks.
        frames: craft_db::BlockFrames,
    },
    /// A block, run on a copy of its own as a design, with the module it is the definition of.
    /// The metrics of the stage are recorded once by the caller.
    Block {
        /// The name of the module.
        module: String,
    },
}

/// The command with the options of [`Extra`].
///
/// # Errors
/// The errors of the command.
pub fn run_with(
    ctx: &mut Cx<'_>,
    committed: bool,
    ex: &mut Extra<'_>,
) -> Result<BufferOut, Diagnostic> {
    run_inner(ctx, false, committed, None, ex)
}

/// Takes back the last `commits` commits of the command after `e` and returns `e`, with the
/// commits that could not be taken back named in its message.
pub fn undo_commits(ctx: &mut Cx<'_>, commits: u32, mut e: Diagnostic) -> Diagnostic {
    for left in (1..=commits).rev() {
        if let Err(u) = ctx.db.undo() {
            e.message = format!(
                "{} (and {left} commits of the earlier rounds could not be taken back: {u})",
                e.message
            );
            break;
        }
    }
    ctx.db.discard_redo();
    e
}

/// Takes back the commits of the command since the journal had `start_len` entries.
pub(super) fn undo_since(ctx: &mut Cx<'_>, start_len: usize, e: Diagnostic) -> Diagnostic {
    let n = ctx.db.history().len().saturating_sub(start_len);
    undo_commits(ctx, u32::try_from(n).unwrap_or(u32::MAX), e)
}

/// The command; `per_round` is the reference path of [`run_timer_per_round`], `def_out` the
/// trial placement file. `committed` runs on the committed placement instead of a trial, new
/// cells placed where the trees put them.
pub fn run(
    ctx: &mut Cx<'_>,
    per_round: bool,
    committed: bool,
    def_out: DefOut<'_>,
) -> Result<BufferOut, Diagnostic> {
    if !per_round
        && !committed
        && let Some(defs) = super::units::unit_defs(ctx, def_out.is_some())?
    {
        return super::units::run_units(ctx, &defs);
    }
    run_inner(
        ctx,
        per_round,
        committed,
        def_out,
        &mut Extra {
            repair: !armed(TrialFault::NoRepair),
            overlay_out: None,
            overlay_in: None,
            trees_only: false,
            select: Select::Threshold,
            logical: false,
            unit: None,
        },
    )
}

/// The pass `repair_design` on the trial placement `overlay` (`None`: the committed one), with its
/// own timer from the analyses of `ctx.env`: no strip bound, since every net of the design gets its
/// Steiner tree there, so the timer of the trees is not reused.
pub(super) fn repair_pass(
    ctx: &mut Cx<'_>,
    overlay: Option<craft_db::PlacementOverlay>,
    unit: Option<(bool, sc_timing::Seeding)>,
) -> Result<(DrvOutcome, Option<craft_db::PlacementOverlay>), Diagnostic> {
    use craft_pass::Pass as _;
    let mut pass = RepairDesign::from_knobs(ctx.db, &ctx.env.knobs, false)?;
    pass.label = "opt.buffer";
    pass.overlay = overlay;
    // A top with cut blocks: the hierarchy index keeps each block instance a leaf and the
    // timer has the times of the blocks at their pins.
    pass.cut = unit.is_some() && !armed(TrialFault::UnitTopWalks);
    pass.unit = unit;
    let env = &mut *ctx.env;
    sc_synth::with_subject(ctx.db, |s| pass.run(s, env))?;
    Ok((std::mem::take(&mut pass.out), pass.overlay.take()))
}

/// The pass `repair_setup` on the trial placement `overlay`, which it gives back with the cells
/// it inserted on it: the setup repair of `opt.buffer.setup`.
fn setup_pass(
    ctx: &mut Cx<'_>,
    overlay: Option<craft_db::PlacementOverlay>,
) -> Result<(crate::engine::Outcome, Option<craft_db::PlacementOverlay>), Diagnostic> {
    use craft_pass::Pass as _;
    let mut pass = crate::engine::RepairSetup::from_knobs(ctx, false, "opt.buffer.setup")?;
    pass.overlay = overlay;
    let env = &mut *ctx.env;
    sc_synth::with_subject(ctx.db, |s| pass.run(s, env))?;
    Ok((std::mem::take(&mut pass.out), pass.overlay.take()))
}

/// The command on the analyses of the session: the timer and the hierarchy index of the command
/// are leased from them, and what a failed command leaves out is dropped.
fn run_inner(
    ctx: &mut Cx<'_>,
    per_round: bool,
    committed: bool,
    def_out: DefOut<'_>,
    ex: &mut Extra<'_>,
) -> Result<BufferOut, Diagnostic> {
    let mut an = craft_kernel::take(ctx.env);
    let r = run_body(ctx, &mut an, per_round, committed, def_out, ex);
    craft_kernel::put_back(ctx.env, an, r)
}

#[allow(clippy::too_many_lines, reason = "the steps of the command in order")]
fn run_body(
    ctx: &mut Cx<'_>,
    an: &mut craft_kernel::Analyses,
    per_round: bool,
    committed: bool,
    def_out: DefOut<'_>,
    ex: &mut Extra<'_>,
) -> Result<BufferOut, Diagnostic> {
    let start_len = ctx.db.history().len();
    // The role in the stage on the units of a design with blocks: only the top is cut.
    let role = ex.unit.take();
    let quiet = role.is_some();
    let (unit_key, frames) = match &role {
        Some(UnitRole::Top { seed, frames }) => (Some((true, seed.clone())), Some(frames)),
        _ => (None, None),
    };
    let ok = OptKnobs::from_values(&ctx.env.knobs)?;
    let bk = OptBufferKnobs::from_values(&ctx.env.knobs)?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let hk = HfnKnobs::from_values(&ctx.env.knobs)?;
    let map_knobs = sc_synth::MapKnobs::from_values(&ctx.env.knobs)?;
    let map_gain = map_knobs.gain;
    let critical_range = (map_knobs.critical_range, map_knobs.critical_narrow);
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
        upper_bound: false,
        seeded_rebuilds: 0,
    };
    // The pass `logical_trees` reads neither the mode nor the topology.
    let drc_mode = bk.mode == "drc" && !ex.logical && !armed(TrialFault::ModeDrcBuilds);
    if drc_mode && ex.trees_only && !armed(TreesFault::ModeDrcRuns) {
        return Err(Diagnostic::new(
            crate::codes::TREES_MODE_DRC,
            "`buffer_trees` builds trees only, and `opt.buffer.mode = drc` builds none",
        ));
    }
    if drc_mode {
        ctx.env.emit(Diagnostic::new(
            MODE_DRC,
            "`opt.buffer.mode = drc` builds no trees for the nets at the threshold; only the \
             violations are repaired",
        ));
    }
    if committed && bk.topology != "placed" {
        ctx.env.emit(Diagnostic::new(
            crate::codes::TOPOLOGY_UNUSED,
            format!(
                "`{}` works on the committed placement and does not read \
                 `opt.buffer.topology = {}`",
                if ex.trees_only {
                    "buffer_trees"
                } else {
                    "the committed placement"
                },
                bk.topology
            ),
        ));
    }
    let logical = !committed
        && ((ex.logical && !armed(LogicalFault::SinksPlaced))
            || (bk.topology == "logical" && !armed(TrialFault::LogicalPlaced)));
    if ex.logical {
        let mut set: Vec<String> = Vec::new();
        if bk.topology != "placed" {
            set.push(format!("`opt.buffer.topology = {}`", bk.topology));
        }
        if bk.mode != "threshold" {
            set.push(format!("`opt.buffer.mode = {}`", bk.mode));
        }
        if !set.is_empty() {
            ctx.env.emit(Diagnostic::new(
                crate::codes::LOGICAL_IGNORES,
                format!("`logical_trees` does not read {}", set.join(" and ")),
            ));
        }
        ctx.env.emit(Diagnostic::new(
            LOGICAL,
            "`logical_trees`: every sink is taken at its driver and loads are the sum of the \
             pin capacitances",
        ));
    } else if logical {
        ctx.env.emit(Diagnostic::new(
            LOGICAL,
            "`opt.buffer.topology = logical`: every sink is taken at its driver and loads are \
             the sum of the pin capacitances",
        ));
    }
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    if def_out.is_some() {
        if logical {
            return Err(Diagnostic::new(
                TRIAL_DEF_LOGICAL,
                "`def_out` writes the trial placement, but `opt.buffer.topology = logical` runs \
                 none",
            ));
        }
        trial_def::check_unplaced(design)?;
    }
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail_in(ctx.env, diags, "reading synth.dont_use")),
    };
    let ids = match usable_buffers(libs, &ok.buffers, &dont_use) {
        Ok(ids) => ids,
        Err(diags) => return Err(fail_in(ctx.env, diags, "choosing the buffers")),
    };
    // The hierarchy index first: a shared module is `DB0225` before any placement.
    // The fault `trial.unit_top_walks`: the top walks into the blocks like a design with copies.
    let cut = frames.is_some() && !armed(TrialFault::UnitTopWalks);
    let hier0 = if cut {
        Hier::new_cut(design, libs)?
    } else {
        Hier::new(design, libs)?
    };
    // The trial placement.
    let ov = match ex.overlay_in.take() {
        Some(o) => Some(o),
        None => overlay(
            ctx,
            &snap,
            !logical && !committed && !armed(LogicalFault::SinksPlaced),
            frames,
            role.as_ref(),
        )?,
    };
    let tk2 = tk.for_drc(!logical);
    let fallback = (ok.max_fanout > 0).then(|| {
        #[allow(clippy::cast_precision_loss, reason = "a limit")]
        let v = ok.max_fanout as f64;
        v
    });
    // The cell area before the first edit, for the rows.
    let repair = ex.repair && !logical;
    if ex.repair && logical {
        ctx.env.emit(Diagnostic::new(
            crate::codes::LOGICAL_NO_REPAIR,
            "the topology is logical: the design has no placement, so the design rules are not repaired",
        ));
    }
    if ex.repair && logical && bk.setup {
        ctx.env.emit(Diagnostic::new(
            crate::codes::LOGICAL_NO_SETUP,
            "`opt.buffer.setup` is on and the topology is logical: the design has no placement, so the setup is not repaired",
        ));
    }
    let rows = if repair {
        super::buffer_rows::Rows::new(crate::area::design_area(&snap)?, !drc_mode)
    } else {
        super::buffer_rows::Rows::default()
    };
    let cfg = Rules {
        fanout_fallback: fallback,
        margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
    };
    let timers = an.lease::<Timing>(
        ctx.db,
        ctx.env,
        (),
        TimingKey {
            tk: tk2.clone(),
            wk: wk.clone(),
            bound: u32::try_from(hk.threshold).unwrap_or(u32::MAX),
            per_call: per_round,
            self_check: craft_kernel::self_check_requested(&ctx.env.knobs)?,
            unit: unit_key.clone(),
        },
    )?;
    let mut hier_state = an.lease::<HierState>(ctx.db, ctx.env, (), per_round)?;
    hier_state.cut = cut;
    let mut st = TreeState {
        overlay: ov,
        timers,
        place: committed,
        hier: hier_state,
        rows,
    };
    let tin = TreeIn {
        ok: &ok,
        bk: &bk,
        tk: &tk,
        hk: &hk,
        fallback,
        margin: cfg.margin,
        map_gain,
        critical_range,
        logical,
        libs,
        ids: &ids,
        trees_only: ex.trees_only,
        select: ex.select,
        unit: unit_key.clone(),
        label: match (ex.trees_only, ex.logical) {
            (true, true) => "opt.logical_trees",
            (true, false) => "buffer_trees",
            _ => "opt.buffer",
        },
    };
    // The inserted trees that violate a design rule go before any tree is built again.
    let mut marked = inserted(&snap)?;
    if frames.is_some() {
        // The trees inside a block belong to the block: its own unit takes them out.
        super::units::keep_top(design, &mut marked);
    }
    if !marked.is_empty() {
        let (rm, did, first) = stale(ctx, &snap, &hier0, &marked, &cfg, &tin, &mut st)?;
        st.rows
            .before(first.transition + first.capacitance + first.fanout);
        if st.rows.is_on() && did.is_some() {
            // The cells of the trees taken out change the area: one more sum.
            match crate::area::design_area(&ctx.db.snapshot()) {
                Ok(a) => st.rows.removal(rm.trees, a),
                Err(e) => return Err(undo_since(ctx, start_len, e)),
            }
        }
        out.removal = Some(rm);
        st.hier.commit = did;
    }
    // The one index of the command from here on: patched by the commit of the removal, then by
    // each commit of the trees and the rounds.
    st.hier.keep(hier0, snap.epoch);
    let snap1 = ctx.db.snapshot();
    let hier = match st.hier.get(snap1.epoch, &snap1.design, libs) {
        Ok(h) => h,
        Err(e) => return Err(undo_since(ctx, start_len, e)),
    };
    if !drc_mode {
        match trees(ctx, &snap1, &hier, &tin, &mut st, &mut out) {
            Ok(_) => {}
            Err(e) => {
                st.rows.fail(&ctx.env.live);
                return Err(undo_since(ctx, start_len, e));
            }
        }
        st.rows.trees_done(out.buffers, out.buffer_area_um2);
    }
    st.hier.keep(hier, snap1.epoch);
    if !repair {
        if let Some(o) = ex.overlay_out.take() {
            *o = st.overlay.take();
        }
        let end = ctx.db.snapshot();
        st.hier.emit_blocked(ctx.env, tin.label, &end.design);
        if !quiet {
            record(ctx, &out);
        }
        an.give_back(ctx.db, st.timers);
        an.give_back(ctx.db, st.hier);
        return Ok(out);
    }
    // The repair of the violations that are left: the pass `repair_design` on the trial
    // placement. It leases its own timer, so the leases of the trees go back first and the
    // analyses go into the environment while it runs.
    let area_before = crate::area::design_area(&ctx.db.snapshot());
    let mut rows = std::mem::take(&mut st.rows);
    st.hier
        .emit_blocked(ctx.env, tin.label, &ctx.db.snapshot().design);
    let overlay = st.overlay.take();
    an.give_back(ctx.db, st.timers);
    an.give_back(ctx.db, st.hier);
    ctx.env.analyses = std::mem::take(an);
    let ran = area_before.and_then(|a| repair_pass(ctx, overlay, unit_key).map(|r| (a, r)));
    *an = std::mem::take(&mut ctx.env.analyses);
    // A failed run leaves the design as it was: the commits of this command are taken back.
    let (area0, (o, ov)) = match ran {
        Ok(r) => r,
        Err(e) => {
            rows.fail(&ctx.env.live);
            return Err(undo_since(ctx, start_len, e));
        }
    };
    let area1 = match crate::area::design_area(&ctx.db.snapshot()) {
        Ok(a) => a,
        Err(e) => {
            rows.fail(&ctx.env.live);
            return Err(undo_since(ctx, start_len, e));
        }
    };
    let (start_drc, end_drc) = (counts_of(o.start), counts_of(o.end));
    let total = |c: DrcCounts| c.transition + c.capacitance + c.fanout;
    let rep = RepairOut {
        stop: if total(end_drc) == 0 {
            Stop::Clean
        } else {
            Stop::NoMove
        },
        start: start_drc,
        left: end_drc,
        upsized: o.resizes,
        nets: o.nets,
        buffers: o.buffers,
        area_um2: area1 - area0,
    };
    if !rows.started() {
        // `drc` mode: no tree phase, so the first check is the start.
        rows.start(&ctx.env.live, total(start_drc));
    }
    if rows.waits() {
        // The step of the trees gets the violations the repair started from.
        rows.settle(&ctx.env.live, total(start_drc), &BTreeSet::new());
    }
    if o.buffers + o.resizes > 0 {
        rows.kept([o.resizes, o.buffers, 0], o.buffers, area1 - area0);
        rows.settle(&ctx.env.live, total(end_drc), &BTreeSet::new());
    }
    // The setup repair on the trial placement, with the wires of the trial.
    let mut ov = ov;
    if bk.setup && ov.is_some() && !armed(TrialFault::NoSetup) {
        ctx.env.analyses = std::mem::take(an);
        let ran = if armed(TrialFault::SetupNoWire) {
            setup_pass(ctx, None).map(|(o, _)| (o, ov.take()))
        } else {
            setup_pass(ctx, ov.take())
        };
        *an = std::mem::take(&mut ctx.env.analyses);
        match ran {
            Ok((o, back)) => {
                ov = back;
                out.setup = Some(setup_out(&o));
            }
            Err(e) => {
                rows.fail(&ctx.env.live);
                return Err(undo_since(ctx, start_len, e));
            }
        }
    }
    if let Some((path, write)) = def_out
        && let Some(ov) = &ov
    {
        match write(ctx.db, ov, path) {
            Ok(notes) => {
                for n in notes {
                    ctx.env.emit(n);
                }
            }
            Err(e) => {
                rows.fail(&ctx.env.live);
                return Err(undo_since(ctx, start_len, e));
            }
        }
    }
    if def_out.is_none()
        && let Some(o) = ex.overlay_out.take()
    {
        *o = ov;
    }
    rows.finish(
        &ctx.env.live,
        rep.stop,
        end_drc.transition + end_drc.capacitance + end_drc.fanout,
    );
    if drc_mode {
        out.drc_before = Some(rep.start);
    }
    out.drc_trees = Some(rep.start);
    out.drc_after = Some(end_drc);
    out.repair = Some(rep);
    if !committed {
        out.netlist = netlist_stats(ctx.db);
    }
    if !quiet {
        record(ctx, &out);
    }
    Ok(out)
}

/// Takes out the inserted trees (`marked`, of the latest snapshot `snap`) with a design-rule
/// violation on their root net or a net they drive, by the timer of the command on its
/// placement. Returns what it did and whether it committed.
#[allow(clippy::too_many_lines, reason = "the steps of the removal in order")]
fn stale(
    ctx: &mut Cx<'_>,
    snap: &Snapshot,
    hier: &Hier<'_>,
    marked: &[craft_core::id::InstId],
    cfg: &Rules,
    rule: &TreeIn<'_>,
    st: &mut TreeState,
) -> Result<(RemovalOut, Option<Commit>, DrcCounts), Diagnostic> {
    let committed = craft_db::DesignPlacement::of(ctx.db.id(), snap);
    let at: &dyn craft_db::PlacementView = match &st.overlay {
        Some(o) => o,
        None => &committed,
    };
    let (view, notes) = st.timers.placed(ctx.db, at, *cfg, &ctx.env.job)?;
    for n in notes {
        ctx.env.emit(n);
    }
    let first = DrcCounts::of(&view.design_rules(DrcNets::All)?);
    // The margin steers the repair of a broken net; it never decides that a tree comes out. A
    // tree goes only where a net of it breaks a limit as it is.
    let exact = Rules {
        fanout_fallback: cfg.fanout_fallback,
        margin: sc_timing::drc::LimitMargin::NONE,
    };
    let (view, _) = st.timers.placed(ctx.db, at, exact, &ctx.env.job)?;
    let rep = view.design_rules(DrcNets::All)?;
    let tm = view.timer();
    let viol: BTreeSet<craft_core::id::NetId> = rep
        .records
        .iter()
        .flat_map(|r| tm.design_nets(r.net))
        .collect();
    // `buffer_trees` builds no tree for a net that its rule does not select, so it takes out
    // only the trees whose nets, joined again, the rule selects: the net they restore is rebuilt
    // by the tree step that follows. A tree on a net it does not select stays, as no repair
    // round follows to put it back. `threshold`: the net has at least `timing.hfn.threshold`
    // load terminals. `stage`: one stage of the largest allowed buffer cannot carry it, the rule
    // of the selection itself.
    let marks = st.hier.marks(|| tm.dont_touch());
    let flats_of = |tm: &sc_timing::Timer, t: &crate::remove::Tree| -> Vec<u32> {
        let mut flats: Vec<u32> = std::iter::once(t.root)
            .chain(t.nets.iter().copied())
            .filter_map(|n| tm.flat_net(n))
            .collect();
        flats.sort_unstable();
        flats.dedup();
        flats
    };
    let tin = rule;
    // The test fault is read here, on the caller: the closures below run on pool threads.
    let stale_all = armed(TreesFault::StaleAll);
    let (out, did) = match () {
        () if tin.trees_only && tin.select == Select::Threshold => {
            let th = usize::try_from(tin.hk.threshold).unwrap_or(usize::MAX);
            let restored = |t: &crate::remove::Tree| {
                let sinks: usize = flats_of(tm, t).iter().map(|&f| tm.net_sinks(f)).sum();
                // Each buffer input is a load of the net above it, and goes with the tree.
                stale_all || sinks.saturating_sub(t.insts.len()) >= th
            };
            remove_trees(
                ctx,
                snap,
                hier,
                marked,
                Some(&viol),
                &restored,
                &marks,
                &mut st.hier.blocked,
            )?
        }
        () if !tin.trees_only => remove_trees(
            ctx,
            snap,
            hier,
            marked,
            Some(&viol),
            &|_| true,
            &marks,
            &mut st.hier.blocked,
        )?,
        () => {
            let guard = Ready::guard(tm, &ctx.env.job)?;
            let rd = Ready::of(&guard);
            let design = &snap.design;
            let (bufs, _) = buffer_list(&rd, tin.libs, tin.ids);
            let source = Source {
                timer: rd,
                at,
                hier,
                design,
                libs: tin.libs,
                logical: tin.logical,
                slacks: &[],
                untimed: super::source::Untimed::default(),
                crit_slacks: &[],
                root_stage: true,
                keep_through: true,
                movable_ports: false,
                dont_touch: &marks,
            };
            let inputs = rd.driver_inputs();
            let model = rd
                .timer()
                .stage_calc(
                    sc_timing::Scenario(0),
                    StageWire::of(tin.logical || !rd.has_wire_model()),
                )?
                .with_inputs(&inputs);
            let knobs = tin.knobs(rd.dbu_per_um(), false);
            let ix = rd.drc_index();
            let restored = |t: &crate::remove::Tree| {
                let flats = flats_of(rd.timer(), t);
                // The pins of the buffers of the tree go with it.
                let own =
                    |p: u32| p < design.pins.len() && t.insts.contains(design.pins.inst.get(p));
                stale_all
                    || source
                        .stage_check_joined(&ix, &flats, &own, &bufs, &model, &knobs)
                        .unwrap_or(true)
            };
            remove_trees(
                ctx,
                snap,
                hier,
                marked,
                Some(&viol),
                &restored,
                &marks,
                &mut st.hier.blocked,
            )?
        }
    };
    Ok((out, did, first))
}

/// The inputs of the trees that stay as they are over the command.
struct TreeIn<'a> {
    ok: &'a OptKnobs,
    bk: &'a OptBufferKnobs,
    tk: &'a TimingKnobs,
    hk: &'a HfnKnobs,
    fallback: Option<f64>,
    margin: sc_timing::drc::LimitMargin,
    map_gain: f64,
    /// `map.critical_range` and `map.critical_narrow`: the epsilon of the critical set of the
    /// remap (`sc_synth::critical_band_ps`).
    critical_range: (f64, f64),
    logical: bool,
    libs: &'a LibSet,
    ids: &'a [LibCellId],
    /// The entry is `buffer_trees` or the pass `logical_trees`.
    trees_only: bool,
    /// Which nets get a tree.
    select: Select,
    /// The label of the commit.
    label: &'static str,
    /// The seeding of a top with cut blocks (`TimingKey::unit`); `None` for a whole design.
    unit: Option<(bool, sc_timing::Seeding)>,
}

impl TreeIn<'_> {
    /// The knobs of the builder. `full` is for the trees of the nets at the threshold; the
    /// repair does not use the required times.
    fn knobs(&self, dbu_per_um: Option<f64>, full: bool) -> BuildKnobs {
        BuildKnobs {
            share: self.bk.limit_share,
            gain: if self.ok.fanout_gain > 0.0 {
                self.ok.fanout_gain
            } else {
                self.map_gain
            },
            max_fanout: if self.ok.max_fanout > 0 {
                #[allow(clippy::cast_precision_loss, reason = "a limit")]
                let v = self.ok.max_fanout as f64;
                v
            } else {
                f64::INFINITY
            },
            logical: self.logical,
            steiner: steiner_knobs(self.tk),
            full: full && self.bk.mode == "full",
            critical_slack: self.ok.critical_slack,
            vg: self.bk.builder == "vg",
            dp_sinks: usize::try_from(self.bk.dp_sinks).unwrap_or(usize::MAX),
            punch: self.bk.punch,
            curve_terms: usize::try_from(self.bk.curve_terms).unwrap_or(usize::MAX),
            step_dbu: step_dbu(self.bk.dp_step_um, dbu_per_um),
            segments: self.bk.dp_segments,
        }
    }
}

/// The flat nets that get a tree, in net order: those with at least `timing.hfn.threshold` load
/// terminals. The one place that decides which nets are asked for a tree; the classification
/// that follows (`Source::classify`) only leaves out nets that cannot take one. Serial and linear
/// in the nets of the design, a scan of one count per net.
fn select_nets(tm: Ready<'_>, hk: &HfnKnobs) -> Vec<u32> {
    (0..tm.net_count())
        .filter(|&n| at_threshold(tm.net_sinks(n), hk))
        .collect()
}

/// What the band of the critical sinks is read from (`sc_synth::critical_band_ps`).
struct CritBand {
    /// `map.critical_range` and `map.critical_narrow`.
    range: (f64, f64),
    /// The delay of the worst path in ps; `None` when it was not read.
    path_ps: Option<f64>,
    /// The fault `trees.crit_band_of_slack`: a share of the worst slack.
    of_slack: bool,
}

/// The nets the step model of the remap prices as a tree, with the load in fF at which its tree
/// regime starts on their driver (`sc_timing::delay::gain::TreeRegime`), in net order: a net
/// with two load terminals or more, driven by a cell, whose pin load (the load of gain mode, no
/// wire) is above that load, and with a sink whose late slack (`late`, of every vertex) is below
/// `critical` (`opt.critical_slack`): a net whose sinks all meet that bound needs no tree for
/// its timing, and the design-rule repair keeps it within the limits. The load is the bound of
/// the root of the net only when its worst sink is in the epsilon-critical set of the remap (a
/// late slack at most the worst slack plus the band of `range` (`map.critical_range` and
/// `map.critical_narrow`) and `path_ps`, the delay of the worst path: the window of
/// `map.critical = wns_range`, `sc_synth::critical_band_ps`, \[@singh88\]; no measured error
/// of the trial timer is used): elsewhere it is infinite, and the tree keeps only its critical
/// sinks near the root and the floor of its buffers, which costs little area. A port driver has no tree in the model. One unit per candidate
/// net, costed by its terminals (`try_map_costed`), results in net order.
fn crit_nets(
    tm: &sc_timing::Timer,
    regime: &sc_timing::delay::gain::TreeRegime,
    late: &[f64],
    critical: f64,
    band: &CritBand,
    misses: bool,
    gain: Option<GainRule<'_>>,
) -> Result<Vec<(u32, f64)>, Diagnostic> {
    // The worst late slack of the design: a minimum, so any order gives the same bits; a fixed
    // tree in parallel.
    let wns = craft_kernel::tree_reduce(
        late,
        craft_kernel::reduce::GRAIN,
        |c| {
            c.iter()
                .copied()
                .filter(|s| s.is_finite())
                .fold(f64::INFINITY, f64::min)
        },
        f64::min,
    )
    .unwrap_or(f64::INFINITY);
    // The band is a share of the delay of the worst path, which does not move with the
    // period. A slack below zero is the slack of an endpoint, so the timer has a worst path.
    let (range, path_ps) = (band.range, band.path_ps);
    let near = if gain.is_some() {
        // The gain rule holds the root of every net it takes and reads no band.
        f64::INFINITY
    } else if wns < 0.0 && band.of_slack {
        // The fault: a share of the worst slack, never halved.
        wns + sc_synth::critical_band_ps(range.0, 0.0, wns.abs(), wns).0
    } else if wns < 0.0 {
        let Some(path) = path_ps else {
            return Err(Diagnostic::new(
                sc_timing::codes::INVARIANT,
                "a sink has a slack below zero and the timer has no worst path",
            ));
        };
        wns + sc_synth::critical_band_ps(range.0, range.1, path, wns).0
    } else {
        f64::NEG_INFINITY
    };
    let cands: Vec<u32> = (0..tm.net_count())
        .filter(|&n| tm.net_sinks(n) >= 2)
        .collect();
    let g = tm.graph();
    let hits = try_map_costed(
        &cands,
        |&n| tm.net_sinks(n) as u64,
        |_, &n| -> Result<Option<(u32, f64)>, Diagnostic> {
            let Some(driver) = tm.net_driver(n) else {
                return Ok(None);
            };
            let thr = tm
                .vertex_cell_pin(driver)
                .and_then(|(cell, _)| regime.threshold_ff(cell));
            let sinks = g.nets.sinks.row(n as usize);
            let worst = sinks
                .iter()
                .filter_map(|&v| late.get(v as usize).copied())
                .fold(f64::INFINITY, f64::min);
            if let Some(rule) = gain {
                // `opt.buffer.gain_trees`: every net that misses its required time in the step
                // model whose driver cannot hold the target gain at any size, or with more
                // sinks than the fanout bound. A net that meets its required time there, or
                // has none, needs no tree for its timing. A driver with no tree regime (an
                // input port of the top, a cell the model prices by a fixed delay) has no size
                // to hold a gain with: the fanout bound alone takes its net, and its root has no
                // load bound of the model.
                let step = tm
                    .design_nets(n)
                    .iter()
                    .filter_map(|d| rule.step.get(d.raw() as usize).copied())
                    .fold(f64::INFINITY, f64::min);
                if !(step < critical || rule.met) {
                    return Ok(None);
                }
                let many = !rule.no_fanout && sinks.len() > rule.fanout;
                let Some(thr) = thr else {
                    return Ok(many.then_some((n, f64::INFINITY)));
                };
                let load = tm.sinks_load_ff(sc_timing::Scenario(0), sinks)?;
                return Ok((load > thr || many).then_some((n, thr)));
            }
            let Some(thr) = thr else {
                return Ok(None);
            };
            if !takes_tree(misses, worst, critical) {
                return Ok(None);
            }
            let load = tm.sinks_load_ff(sc_timing::Scenario(0), sinks)?;
            let root = if worst <= near { thr } else { f64::INFINITY };
            Ok((load > thr).then_some((n, root)))
        },
    )?;
    Ok(hits.into_iter().flatten().collect())
}

/// The rule of `opt.buffer.gain_trees` (`crit_nets`): a net takes a tree when its pin load is
/// above the load at which the tree regime of the step model starts on its driver (the target
/// gain times the gain unit of the largest cell of the sizing family of the driver, so no size
/// of the driver holds the gain \[@sutherland99\]) or when it has more than `fanout` sinks
/// (`opt.buffer.gain_fanout`), and the slack of its driver pin in the step model is below
/// `opt.critical_slack`: it misses its required time there. A driver with no
/// tree regime (an input port of the top) is taken by the count of its sinks alone. The rule
/// of the buffering of every net before placement of the open flows (the command `buffer` of
/// \[@abc-repo\], with its target gain and its fanout bound).
#[derive(Clone, Copy)]
struct GainRule<'a> {
    /// The most sinks of a net with no tree.
    fanout: usize,
    /// The slack in ps of the driver pin of each design net in the step model, by net ID
    /// (`step_model`).
    step: &'a [f64],
    /// The fault `trees.gain_no_fanout`: the count of sinks selects no net.
    no_fanout: bool,
    /// The fault `trees.gain_met_taken`: a net that meets its required time in the step model,
    /// or has none, is taken too.
    met: bool,
}

/// Whether a net whose worst sink has the trial slack `worst` takes a tree for its timing:
/// only when the step model misses the setup target (`misses`) and the slack is below
/// `critical` (`opt.critical_slack`). The slacks of the trial placement are negative on a design
/// whose target is met, so they cannot decide alone.
fn takes_tree(misses: bool, worst: f64, critical: f64) -> bool {
    misses && worst < critical
}

/// Whether the step model of the remap (gain mode, the timer knobs of the step) misses the
/// setup target of the design: its worst slack is below zero, the rule the remap starts on
/// (`OPT0081`). No worst slack, no timed endpoint, is no miss. With `nets` (the count of the
/// design nets, for `opt.buffer.gain_trees`) and a miss, also the slack in ps of the driver pin
/// of every design net in that model, by net ID (`GainView::net_slack`: unbounded for a net with
/// no driver, NaN for one the timer does not know); else an empty list. The read is parallel
/// over the nets; the list is 8 bytes for each design net.
fn step_model(
    ctx: &mut Cx<'_>,
    unit: Option<(bool, sc_timing::Seeding)>,
    nets: Option<u32>,
) -> Result<(bool, Vec<f64>), Diagnostic> {
    use craft_kernel::Analysis as _;
    // A top with cut blocks reads the model with the times of the blocks at their pins.
    let mut key = TimingKey::of(ctx.env)?;
    key.unit = unit;
    let mut model = Timing::build(ctx.db, ctx.env, &(), &key)?;
    let view = model.gain(ctx.db, ctx.env)?;
    let misses = view.figures()?.wns_fixed.is_some_and(|w| w < 0);
    let slacks = match nets {
        Some(n) if misses => {
            let ids: Vec<craft_core::id::NetId> = (0..n).map(craft_core::id::NetId::new).collect();
            view.net_slack(&ids, &ctx.env.job)?
        }
        _ => Vec::new(),
    };
    Ok((misses, slacks))
}

/// Whether a net of `sinks` load terminals is at `timing.hfn.threshold`: the rule of
/// `select_nets`.
fn at_threshold(sinks: usize, hk: &HfnKnobs) -> bool {
    let threshold = usize::try_from(hk.threshold).unwrap_or(usize::MAX);
    if armed(TreesFault::ThresholdExclusive) {
        sinks > threshold
    } else {
        sinks >= threshold
    }
}

/// A net that one stage of the largest allowed buffer cannot carry.
pub struct StageHit {
    pub net: u32,
    pub sinks: usize,
    /// The pin load of the terminals in fF.
    pub load_ff: f64,
    pub over: crate::Over,
    /// The largest allowed buffer under the limits of the net.
    pub buffer: String,
}

/// The nets of `select = stage`, in net order: the nets with at least two load terminals that
/// one stage of the largest allowed buffer cannot carry (`crate::stage_over`, the test of the
/// builder). Reads limits, pin places and capacitances, never a slack. One unit per candidate
/// net, costed by its load terminals (`try_map_costed`), so the many small nets fill the
/// threads behind the large ones; the results come back in net order, so the output is the same
/// at any thread count. Per thread the memory is the terminals of the largest net.
fn stage_nets(
    source: &Source<'_>,
    ix: &sc_timing::drc::DrcIndex<'_>,
    bufs: &[crate::buffers::Buf],
    model: &dyn sc_buffer::StageModel,
    knobs: &BuildKnobs,
) -> Result<Vec<StageHit>, Diagnostic> {
    let tm = source.timer;
    let cands: Vec<u32> = (0..tm.net_count())
        .filter(|&n| tm.net_sinks(n) >= 2)
        .collect();
    let hits = try_map_costed(
        &cands,
        |&n| tm.net_sinks(n) as u64,
        |_, &n| source.stage_check(ix, n, bufs, model, knobs),
    )?;
    Ok(hits.into_iter().flatten().collect())
}

/// The note of `select = stage`: the count and the ten nets of the largest value.
fn stage_note(ctx: &mut Cx<'_>, hits: &[StageHit], tm: Ready<'_>) {
    let Some(first) = hits.first() else { return };
    // Largest load first, ties in net order.
    let mut order: Vec<usize> = (0..hits.len()).collect();
    order.sort_by(|&a, &b| hits[b].load_ff.total_cmp(&hits[a].load_ff).then(a.cmp(&b)));
    let top: Vec<String> = order
        .iter()
        .take(10)
        .map(|&i| {
            let h = &hits[i];
            format!(
                "`{}`: {} sinks, {:.3} fF, {}",
                tm.net_name(h.net),
                h.sinks,
                h.load_ff,
                h.over
            )
        })
        .collect();
    ctx.env.emit(Diagnostic::new(
        crate::codes::STAGE_NETS,
        format!(
            "{} nets need more than one stage of `{}`; the {} of the largest load: {}",
            hits.len(),
            first.buffer,
            top.len(),
            top.join("; ")
        ),
    ));
}

/// The trees of the nets chosen by `select`, committed in one transaction. Returns whether
/// anything was committed.
#[allow(clippy::too_many_lines, reason = "the steps of the command in order")]
fn trees(
    ctx: &mut Cx<'_>,
    snap: &Snapshot,
    hier: &Hier<'_>,
    t: &TreeIn<'_>,
    st: &mut TreeState,
    out: &mut BufferOut,
) -> Result<bool, Diagnostic> {
    let design = &snap.design;
    let (libs, ids, logical, hk) = (t.libs, t.ids, t.logical, t.hk);
    let committed = craft_db::DesignPlacement::of(ctx.db.id(), snap);
    let at: &dyn craft_db::PlacementView = match &st.overlay {
        Some(o) => o,
        None => &committed,
    };
    // The timer, the selection and the trees.
    let build = ctx.env.live.phase("build");
    let timing = ctx.env.live.phase("timing");
    let cfg = Rules {
        fanout_fallback: t.fallback,
        margin: t.margin,
    };
    let (view, notes) = st.timers.placed(ctx.db, at, cfg, &ctx.env.job)?;
    for n in notes {
        ctx.env.emit(n);
    }
    let marks = st.hier.marks(|| view.timer().dont_touch());
    let first = DrcCounts::of(&view.design_rules(DrcNets::All)?);
    let tm = view.timer();
    out.drc_before = Some(first);
    // The command's first figures, before the trees are built.
    st.rows.start(
        &ctx.env.live,
        first.transition + first.capacitance + first.fanout,
    );
    // The required times of the sinks, in mode `full`.
    // `select = stage` reads no slack and no required time: the trees are built for the limits.
    let by_slack = t.select == Select::Threshold;
    // The sinks no required time reaches: no constrained path for setup or hold (an asynchronous
    // pin whose recovery and removal checks have no launch, a false path, an endpoint with no
    // check). A cluster of them is sized by the limits alone (`sc_buffer::Term::timed`). Read
    // only when a net is at the threshold (the rule of `select_nets`): two backward passes of
    // the timer, setup and hold; a sink reads its two slacks when its net is built.
    let any_net = by_slack && (0..tm.net_count()).any(|n| at_threshold(tm.net_sinks(n), hk));
    // `opt.buffer.timing_trees`: the nets the step model of the remap prices as a tree get a
    // tree built for the required times of their sinks (`crate::CritNet`); they need the late
    // slacks too.
    // Mode `full` keeps its own rule of the critical sinks.
    let crit_on =
        by_slack && t.bk.timing_trees && t.bk.mode != "full" && !armed(TreesFault::CritNotSelected);
    // The trees are for a target that the step model misses. A target that it meets needs no
    // tree for its timing: the slacks of the trial placement, read before the design-rule
    // repair, are negative on the unbuffered nets whatever the target, so they cannot say it.
    // `opt.buffer.gain_trees`: the nets that miss their required time in the step model and are
    // above the target gain or the fanout bound get such a tree. Its selection takes the place
    // of the one of `opt.buffer.timing_trees`, so one selection runs. A design whose target the
    // step model meets has no such net, and its net slacks are not read.
    let gain_on =
        by_slack && t.bk.gain_trees && t.bk.mode != "full" && !armed(TreesFault::GainNotSelected);
    let (misses, step_slacks) = if crit_on || gain_on {
        step_model(ctx, t.unit.clone(), gain_on.then(|| design.nets.len()))?
    } else {
        (false, Vec::new())
    };
    let gain_sel = gain_on && misses;
    let crit_sel = (crit_on && misses) || gain_sel;
    let (late, early) = if any_net || crit_sel {
        (
            tm.pin_slack_all(sc_timing::Scenario::WORST, sc_timing::El::Late)?,
            tm.pin_slack_all(sc_timing::Scenario::WORST, sc_timing::El::Early)?,
        )
    } else {
        (Vec::new(), Vec::new())
    };
    // The delay of the worst path, which the band of the critical sinks is a share of: one
    // walk of one path.
    let crit_path = if crit_sel && !gain_sel && !armed(TreesFault::CritBandOfSlack) {
        tm.worst_path_delay(sc_timing::Scenario::WORST, sc_timing::El::Late)?
    } else {
        None
    };
    let band_of_slack = armed(TreesFault::CritBandOfSlack);
    // The faults are read here, on the caller, before any parallel work.
    let untimed = if armed(TreesFault::UntimedByGain) {
        super::source::Untimed::default()
    } else {
        super::source::Untimed {
            late: &late,
            early: &early,
            all: armed(TreesFault::AllUntimed),
        }
    };
    let slacks: &[f64] = if t.bk.mode == "full" && !logical && by_slack {
        &late
    } else {
        &[]
    };
    drop(timing);
    let guard = Ready::guard(tm, &ctx.env.job)?;
    let tm = Ready::of(&guard);
    let (bufs, buf_notes) = buffer_list(&tm, libs, ids);
    for n in buf_notes {
        ctx.env.emit(n);
    }
    if bufs.is_empty() {
        return Err(Diagnostic::new(
            crate::codes::NO_BUFFER,
            "no usable buffer has the pins and the timing arc of a buffer for the timer",
        ));
    }
    // The nets of the tree regime of the step model, with the load at which the regime starts
    // on their driver, in net order. One unit per net with two load terminals or more, costed by
    // its terminals; the result is the same at any thread count.
    let gain_rule = gain_sel.then(|| GainRule {
        fanout: usize::try_from(t.bk.gain_fanout).unwrap_or(usize::MAX),
        step: &step_slacks,
        no_fanout: armed(TreesFault::GainNoFanout),
        met: armed(TreesFault::GainMetTaken),
    });
    let crit_nets: Vec<(u32, f64)> = if crit_sel {
        let regime = tm.timer().tree_regime(libs, t.tk.gain_target)?;
        crit_nets(
            tm.timer(),
            &regime,
            &late,
            t.ok.critical_slack,
            &CritBand {
                range: t.critical_range,
                path_ps: crit_path,
                of_slack: band_of_slack,
            },
            crit_sel,
            gain_rule,
        )?
    } else {
        Vec::new()
    };
    let crit_faults = (
        armed(TreesFault::CritRootFree),
        armed(TreesFault::CritNoHoldOut),
    );
    // What a tree of the gain rule adds to a tree for the required times: the fanout bound of
    // each stage, and the levels that fill their input side with the most critical terminals.
    let gain_tree = (
        if gain_sel && !armed(TreesFault::GainNoFanout) {
            #[allow(clippy::cast_precision_loss, reason = "a limit")]
            let v = t.bk.gain_fanout as f64;
            v
        } else {
            f64::INFINITY
        },
        gain_sel && !armed(TreesFault::GainNoFill),
    );
    let source = Source {
        timer: tm,
        at,
        hier,
        design,
        libs,
        logical,
        slacks,
        untimed,
        crit_slacks: if crit_nets.is_empty() { &[] } else { &late },
        root_stage: t.select == Select::Stage && !armed(TreesFault::StageNoRoot),
        keep_through: !armed(TreesFault::ThroughDriverMoves),
        movable_ports: st.overlay.is_none() && !logical,
        dont_touch: &marks,
    };
    let ix = tm.drc_index();
    let inputs = tm.driver_inputs();
    let model = tm
        .timer()
        .stage_calc(
            sc_timing::Scenario(0),
            StageWire::of(logical || !tm.has_wire_model()),
        )?
        .with_inputs(&inputs);
    // Mode `full` reads the delays and keeps the rule of the timer for them; the other modes
    // read the limits only, which the ranking takes with the full rule behind it.
    let model = if t.bk.mode == "full" {
        model
    } else {
        model.with_exact_limits()
    };
    let bknobs = t.knobs(tm.dbu_per_um(), by_slack);
    let classify = ctx.env.live.phase("classify");
    // The nets that get a tree, in net order.
    let chosen: Vec<u32> = match t.select {
        Select::Threshold => {
            let mut v = select_nets(tm, hk);
            v.extend(crit_nets.iter().map(|&(n, _)| n));
            v.sort_unstable();
            v.dedup();
            v
        }
        Select::Stage => {
            let hits = stage_nets(&source, &ix, &bufs, &model, &bknobs)?;
            stage_note(ctx, &hits, tm);
            hits.into_iter().map(|h| h.net).collect()
        }
    };
    // The classification of the chosen nets runs in parallel, one unit per net costed by its
    // terminals, and the counts are made in net order from the results; nothing here grows
    // serially with the design but the sum of the counts.
    let classified = try_map_costed(
        &chosen,
        |&n| tm.net_sinks(n) as u64,
        |_, &n| Ok::<_, Diagnostic>(source.classify(&ix, n)),
    )?;
    let mut jobs: Vec<NetJob> = Vec::new();
    let mut timing_trees = 0_u64;
    for (c, &chosen_net) in classified.into_iter().zip(&chosen) {
        out.nets_selected += 1;
        match c {
            Ok(mut j) => {
                if let Ok(k) = crit_nets.binary_search_by_key(&chosen_net, |&(n, _)| n) {
                    let (root_free, no_hold) = crit_faults;
                    j.crit = Some(crate::CritNet {
                        root_cap_ff: if root_free {
                            f64::INFINITY
                        } else {
                            crit_nets[k].1
                        },
                        hold_out: !no_hold,
                        max_fanout: gain_tree.0,
                        fill: gain_tree.1,
                    });
                    timing_trees += 1;
                }
                jobs.push(j);
            }
            Err(Skip::DontTouch) => {
                for (o, f) in source.touched(chosen_net) {
                    st.hier.blocked.add(o, f);
                }
            }
            Err(s) => {
                let c = match s {
                    Skip::DontTouch => continue,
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
    if gain_on {
        ctx.env.emit(Diagnostic::new(
            crate::codes::GAIN_TREES,
            if gain_sel {
                format!(
                    "{} nets that miss their required time in the step model are above the \
                     target gain {} of their driver at its largest size or have more than {} \
                     sinks, {} of them take a tree with their critical sinks near the root; the \
                     others cannot take a tree",
                    crit_nets.len(),
                    t.tk.gain_target,
                    t.bk.gain_fanout,
                    timing_trees
                )
            } else {
                "the step model meets the setup target, so no net takes a tree for the target \
                 gain or the fanout bound"
                    .to_owned()
            },
        ));
    } else if crit_on {
        ctx.env.emit(Diagnostic::new(
            crate::codes::TIMING_TREES,
            format!(
                "{} nets are in the tree regime of the step model (gain {}), {} of them take a \
                 tree for the required times of their sinks; the others cannot take a tree",
                crit_nets.len(),
                t.tk.gain_target,
                timing_trees
            ),
        ));
    }
    jobs.sort_by_key(|j| j.root);
    drop(classify);
    let trees_phase = ctx.env.live.phase("trees");
    let ticks = Ticks::new(&ctx.env.live, jobs.len());
    // The cost of a net is its terminals, so the largest nets start first and the many small
    // ones fill the other threads behind them. The runs of a level above `dp_sinks` terminals and
    // the solutions of each candidate of the dynamic program of one net run on all threads too
    // (`crate::run`, `sc_buffer::vg`), so a net with a long clock tree does not hold one thread;
    // the levels cut the terminal order in one serial scan, which is small beside them. Peak
    // memory is the timer and the hierarchy index plus, per thread, the arrays of the net it
    // builds and of its run (`crate::run`).
    let builds = try_map_costed(&jobs, NetJob::terminals, |_, job| {
        let _tick = ticks.tick();
        let input = source.input(job, &bufs, &model, bknobs)?;
        build_net(&input)
    })?;
    drop(trees_phase);
    drop(build);
    // Plans in net order, and the notes.
    let mut plans = Vec::new();
    let mut touched: Vec<ModuleId> = Vec::new();
    // The nets whose tree stopped at a block (`OPT0156`), with the block modules.
    let mut at_blocks = 0_usize;
    let mut block_modules: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    // The nets whose root stays above one stage of the largest buffer (`OPT0300`): the count and
    // the first net that is farthest above.
    let mut roots_over: Option<(usize, String, sc_buffer::cluster::Over)> = None;
    // The nets whose driver stayed on the net for an exception (`OPT0302`): the count and the
    // first.
    let mut kept: Option<(usize, String)> = None;
    for (job, b) in jobs.iter().zip(builds) {
        if let Some(m) = &b.block_stop {
            at_blocks += 1;
            block_modules.insert(m.clone());
        }
        let name = tm.net_name(job.flat);
        if b.driver_kept {
            kept.get_or_insert_with(|| (0, name.clone())).0 += 1;
        }
        if let Some(over) = b.root_over {
            match &mut roots_over {
                None => roots_over = Some((1, name.clone(), over)),
                Some((n, first, worst)) => {
                    *n += 1;
                    if over.ratio() > worst.ratio() {
                        (*first, *worst) = (name.clone(), over);
                    }
                }
            }
        }
        out.vg_work += b.vg_work;
        out.vg_candidates += b.vg_candidates;
        for n in b.notes {
            ctx.env.emit(n);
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
                *out.area_by_cell.entry(b.name.clone()).or_default() += b.area;
                out.buffer_area_um2 += b.area;
            }
        }
        st.rows.tree_net(tm.timer().design_nets(job.flat));
        touched.extend(plan.nets.iter().copied());
        touched.extend(plan.buffers.iter().map(|x| x.module));
        ctx.env.emit(Diagnostic::new(
            BUFFERED,
            format!(
                "net `{name}`: {} buffers in {} levels, {} fF of pin load left on the driver",
                plan.buffers.len(),
                b.levels,
                b.root_load_ff
            ),
        ));
        // The sinks no required time reaches are named: their clusters are sized by the limits.
        if b.untimed_sinks > 0 {
            let (fo, backstop) = b.untimed_fanout;
            let source = if backstop {
                "the built-in bound of the trees: no limit from the library, the constraints \
                 or `opt.max_fanout`"
            } else {
                "the limit of the largest buffer or `opt.max_fanout`"
            };
            ctx.env.emit(Diagnostic::new(
                crate::codes::UNTIMED_SINKS,
                format!(
                    "net `{name}`: {} of {} sinks have no required time; their clusters are \
                     sized by the design-rule limits, with a fanout of at most {fo} ({source})",
                    b.untimed_sinks, b.sinks
                ),
            ));
        }
        plans.push(plan);
    }
    if let Some((n, name, over)) = roots_over.filter(|_| !armed(TreesFault::NoRootOverNote)) {
        ctx.env.emit(Diagnostic::new(
            crate::codes::ROOT_OVER_STAGE,
            format!(
                "{n} nets keep a root above one stage of the largest buffer, within the limits \
                 of their driver: the levels and repeaters do not reduce it further; farthest \
                 above: `{name}`, {over}"
            ),
        ));
    }
    if let Some((n, name)) = kept {
        ctx.env.emit(Diagnostic::new(
            crate::codes::DRIVER_KEPT,
            format!(
                "{n} nets keep their driver, with no buffer in front of their ports: a \
                 `-through` list of an exception names the net, and its other loads would leave \
                 the exception with the driver; first `{name}`"
            ),
        ));
    }
    if at_blocks > 0 {
        ctx.env.emit(crate::engine::cross::block_stop_note(
            at_blocks,
            &block_modules,
        ));
    }
    skip_notes(ctx, &out.skipped);
    // The edit, its check and the commit.
    let verify_phase = ctx.env.live.phase("verify");
    let mut names = Names::scan(design, &touched);
    let mut txn = ctx.db.begin();
    let applied = match apply_placed(
        &mut txn,
        libs,
        &mut names,
        &plans,
        &[],
        st.place,
        t.trees_only,
        &marks,
    ) {
        Ok(a) => a,
        Err(e) => {
            drop(txn);
            return Err(e);
        }
    };
    if let Err(e) = super::verify_edit(ctx.env, hier, &txn) {
        drop(txn);
        return Err(e);
    }
    drop(verify_phase);
    let commit_phase = ctx.env.live.phase("commit");
    if !plans.is_empty() {
        let delta = HierDelta::of(design, txn.design(), txn.ops());
        let change = txn.commit(t.label);
        st.hier.commit = Some((snap.epoch, change.epoch, delta));
    }
    drop(commit_phase);
    drop(guard);
    // The new buffers are placed at their centroids.
    if let Some(o) = st.overlay.as_mut() {
        for &(inst, at) in &applied.buffers {
            o.place(inst, at, Orient::N);
        }
    }
    Ok(!plans.is_empty())
}

fn skip_notes(ctx: &mut Cx<'_>, s: &Skipped) {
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

pub(super) fn record_out(ctx: &mut Cx<'_>, o: &BufferOut) {
    record(ctx, o);
}

fn record(ctx: &mut Cx<'_>, o: &BufferOut) {
    count(ctx, "opt.buffer.nets_selected", o.nets_selected);
    count(ctx, "opt.buffer.nets_buffered", o.nets_buffered);
    count(ctx, "opt.buffer.buffers", o.buffers);
    metric(ctx, "opt.buffer.area_um2", o.buffer_area_um2);
    metric(ctx, "opt.buffer.levels", f64::from(o.max_levels));
    count(ctx, "opt.buffer.vg_work", o.vg_work);
    count(ctx, "opt.buffer.vg_candidates", o.vg_candidates);
    metric(ctx, "opt.buffer.root_load_ff", o.max_root_load_ff);
    if let Some(r) = &o.repair {
        count(ctx, "opt.buffer.repair.total.upsized", r.upsized);
        count(ctx, "opt.buffer.repair.total.nets", r.nets);
        count(ctx, "opt.buffer.repair.total.buffers", r.buffers);
        metric(ctx, "opt.buffer.repair.total.area_um2", r.area_um2);
    }
    for (cell, n) in &o.by_cell {
        count(ctx, &format!("opt.buffer.cell.{cell}"), *n);
    }
    for (cell, a) in &o.area_by_cell {
        metric(ctx, &format!("opt.buffer.cell_area_um2.{cell}"), *a);
    }
    for (when, c) in [
        ("drc_before", o.drc_before),
        ("drc_trees", o.drc_trees),
        ("drc_after", o.drc_after),
    ] {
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

/// Counts the nets whose tree is built, from any thread, and reports about every 1 % to the
/// live handle. Most ticks only add to an atomic: `Live::progress` (a lock) is called about
/// 100 times, and the count does not touch any result.
struct Ticks<'a> {
    live: &'a craft_api::live::Live,
    done: std::sync::atomic::AtomicU64,
    total: u64,
    step: u64,
}

impl<'a> Ticks<'a> {
    fn new(live: &'a craft_api::live::Live, total: usize) -> Self {
        let total = total as u64;
        Ticks {
            live,
            done: std::sync::atomic::AtomicU64::new(0),
            total,
            step: (total / 100).max(1),
        }
    }

    /// Counts the net when the guard drops.
    fn tick(&self) -> Tick<'_, 'a> {
        Tick(self)
    }
}

struct Tick<'t, 'a>(&'t Ticks<'a>);

impl Drop for Tick<'_, '_> {
    fn drop(&mut self) {
        let t = self.0;
        let n = t.done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n.is_multiple_of(t.step) || n == t.total {
            t.live.progress(n, t.total);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::takes_tree;

    /// Every trial slack negative, as before the repair on a large design: a met target takes
    /// no tree, a missed one takes the nets below `critical`.
    #[test]
    fn a_met_target_takes_no_tree_whatever_the_trial_slacks() {
        let slacks = [-3000.0, -50.0, -0.5];
        let taken = |misses: bool, critical: f64| -> Vec<usize> {
            (0..slacks.len())
                .filter(|&i| takes_tree(misses, slacks[i], critical))
                .collect()
        };
        assert_eq!(taken(false, 0.0), Vec::<usize>::new(), "met: no tree");
        assert_eq!(taken(true, 0.0), vec![0, 1, 2], "missed: all below 0");
        assert_eq!(taken(true, -10.0), vec![0, 1], "missed: below -10 only");
        assert_eq!(
            taken(true, -3000.0),
            Vec::<usize>::new(),
            "bound is exclusive"
        );
    }
}
