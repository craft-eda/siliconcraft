//! The design-rule repair of the published resizer \[@openroad-rsz-design-code\]
//! (`RepairDesign.cc`) as a pass on a netlist: [`RepairDesign`].
//!
//! The kernels are plain data, no timer, no database:
//!
//! - `wire`: the walk over the buffered net of a driver (`repairNet`: wire, junction and load
//!   nodes), with the repeaters it asks for.
//! - `region`: the fanout repair by bisection of the load box (`subdivideRegion`,
//!   `makeRegionRepeaters`).
//! - `size`: the resize of a driver by least violation (`repairDriverSlew`). The cap limit a slew
//!   left after it implies (`findSlewLoadCap`) is `elmore::load_at_slew`.
//!
//! `net` reads one driver net from the timer and makes its plan; this module is the order.
//!
//! The drivers that violate a limit are repaired from the outputs to the inputs: in reverse level
//! order (the level of the driver pin in the timer, which keeps it up to date through the edits),
//! so a driver sees the loads its fan-out already repaired. Each level runs three sub-waves: the
//! fanout repair (its repeaters join the level, as the published repair repairs the net of each
//! repeater without the fanout check), the decision of each net by area with its driver resize
//! (`net::plan_resize`: a resize, repeaters, or both, whichever adds the least area and clears
//! the net; the published repair resizes for the slew of the driver pin only and never weighs
//! the two), and the repair of the Steiner tree from the driver's net, which makes the
//! repeaters of that decision from the timer state the resize left. A repeater is the smallest
//! buffer that meets the limits of its segment, of one list: the pruned list of `bufsel`, with
//! the data family only. A sub-wave reads its nets
//! in parallel from one state of the timer, applies the edits in net order through
//! `engine::apply` (one transaction), places the new cells with the shared placer when
//! legalising, and syncs the timer only when it made an edit. The output is the same at any
//! thread count: the reads are pure and the apply is ordered. A resized driver loads the nets
//! on its input pins more, so they join the work at their own, lower level. A cell with two
//! outputs is resized once in a wave, for the first of its nets; the other net reads the new
//! cell in the next wave.
//!
//! The waves end with a check of the design. What still breaks a limit is named: a net the
//! waves read has no move left (`OPT0137`); a net they did not read was moved over its limit by
//! an edit below it (`OPT0138`).
//!
//! Serial parts, each inherently ordered or small against the work around it: the levels (a
//! level reads what the level above left); the apply and the sync of each sub-wave; the first
//! check of the design (`design_rules`, parallel inside the timer) and the walk over its records,
//! which is the violations; the scan of the names of the design, once, in proportion to its
//! instances, nets and ports (then the rows of each commit only). With `max_wire_length_um` the
//! Steiner length of every data net is read once, in parallel. The design-sized state beyond the
//! timer is `clamp::ClampState` (48 bytes per graph vertex) and the slews of the first check at
//! the pins no launch reaches (24 bytes each), plus one level of plans and, per thread, the
//! arrays of the largest net.
//!
//! A pin no launch reaches (a reset tree with no input delay) has no slew in the timer. The
//! drivers there are read at the slews of the first check at their inputs, and the slew of a load
//! is that of the stage of its driver (`net::facts`). An edit in front of such a driver does not
//! refresh them: the first check is one sweep of the design, and a sweep per wave costs more than
//! the repair.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_core::id::{InstId, LibCellId, ModuleId, NetId, PinId};
use craft_db::dont_touch::DontTouch;
use craft_db::library::PinDirection;
use craft_db::{Db, DesignPlacement, InstOrigin, PlacementOverlay, PlacementView};
use craft_kernel::{Analyses, Env, Lease, map_range, try_map_costed};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_buffer::Sizes;
use sc_synth::{DontUse, NetlistSubject};
use sc_timing::cons::DrcClass;
use sc_timing::drc::{DrcNets, LimitMargin};
use sc_timing::{Rules, Timing, TimingKey};

use super::apply::{Applied, ApplyCx, apply};
use super::elmore::shape_factor;
use super::family::Edit;
use super::legacy::{pruned_list, with_drc_ready_at, with_drc_ready_until_at, with_placed_at};
use super::moves::TARGET_LOAD_FACTOR;
use super::read::DrcBasis;
use crate::buffering::place_changed::emit_moves;
use crate::buffers::{Buf, buffer_set, usable_buffers};
use crate::codes::{
    DRV_BUFFER_FAMILY_PER_SIZE, DRV_BUFFER_OTHER_FAMILY, DRV_BUFFER_UNCLASSIFIED,
    DRV_FALLBACK_FANOUT, DRV_LEFT_LATE, DRV_LEFT_OVER, DRV_LIMIT_BELOW_BUFFER,
    DRV_NO_BUFFER_FAMILIES, DRV_NO_PROGRESS, DRV_SUMMARY, SKIP_SHAPE,
};
use crate::hier_state::HierState;
use crate::hooks::{DrvFault, armed};
use crate::knobs::{OptBufferKnobs, OptKnobs, OptRepairDesignKnobs};
use crate::names::Names;
use crate::pass_placer::{Moved, PassPlacer, PlacerNotes, PlacerScope};
use crate::segment::HierDelta;
use clamp::{ClampState, CommitDelta};
use net::{Cx, DrvFaults, Facts, Params, Planned, Rung};

mod clamp;
pub mod net;
pub mod region;
pub mod size;
pub mod wire;

/// The violations of the three classes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Pins over their slew limit.
    pub slew: u64,
    /// Drivers over their capacitance limit.
    pub cap: u64,
    /// Drivers over their fanout limit.
    pub fanout: u64,
}

impl Counts {
    /// The violations of every class.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.slew + self.cap + self.fanout
    }
}

/// The nets that break a limit at the end, with their level.
#[derive(Default)]
struct Left {
    nets: Vec<(NetId, u32)>,
}

/// What a run did.
#[derive(Clone, Debug, Default)]
pub struct DrvOutcome {
    /// The violations at the start.
    pub start: Counts,
    /// The violations at the end.
    pub end: Counts,
    /// The drivers at the start whose fanout limit is the fallback limit.
    pub fallback_drivers: u64,
    /// The nets that got an edit.
    pub nets: u64,
    /// The buffers inserted.
    pub buffers: u64,
    /// The drivers resized.
    pub resizes: u64,
    /// The levels walked.
    pub levels: u64,
    /// The waves that made an edit (each one syncs the timer once).
    pub syncs: u64,
    /// The net evaluations run by the forward slew clamp.
    pub forward_evals: u64,
    /// The fresh builds of the forward clamp that `run.self_check` compared the kept values
    /// with: one at the end of the run, none with the check off or with no clamp to compare.
    pub clamp_checks: u64,
    /// The nets the waves read that still break a limit at the end: no move is left.
    pub left_over: u64,
    /// The nets the waves did not read that break a limit at the end: an edit moved them over.
    pub left_late: u64,
    /// The segments the walk gave up.
    pub stalls: u64,
    /// The limits below what the strongest buffer meets.
    pub below: u64,
    /// The nets whose plan the edit could not make: loads in other modules that the plan across
    /// modules does not reach (a second way up from one buffer, or a way up from behind a new
    /// input port).
    pub left_module: u64,
    /// The nets whose edit the guard of the marked objects left out.
    pub left_guard: u64,
    /// The nets with a terminal of no known direction, which get no buffers as in the trees
    /// (`OPT0028`); a resize still runs on them.
    pub left_shape: u64,
    /// The half-perimeter wirelength in database units after the cells the waves placed, from a
    /// new model of the committed design (which also checks the placement against the kept
    /// one); `None` when the pass did not place.
    pub hpwl_dbu: Option<f64>,
    /// The first net left for loads in other modules.
    pub first_left_module: Option<NetId>,
    /// The first net left for a marked object.
    pub first_left_guard: Option<NetId>,
}

/// The pass: repairs the slew, capacitance, fanout and (with `max_wire_length_um`) length
/// violations of a placed netlist.
pub struct RepairDesign {
    /// The sizes of the cells.
    pub sizes: Sizes,
    /// The buffers a repeater may be.
    pub buffers: Vec<LibCellId>,
    /// What steers the design-rule reads of the timer.
    pub rules: Rules,
    /// The margin of the slew limits in percent, which `rules` applies in the timer.
    pub slew_margin: f64,
    /// The longest wire in um, 0 for none.
    pub max_wire_length_um: f64,
    /// Whether the new cells are placed in each wave.
    pub legalize: bool,
    /// The trial placement the pass reads and puts its new buffers on, in place of the committed
    /// placement (the stage `buffer` of `synthesize`: the design has no place). The pass takes it
    /// out for its run and puts it back with the new buffers placed. Not with `legalize`.
    pub overlay: Option<PlacementOverlay>,
    /// The design is a top with blocks that several instances use: the hierarchy index keeps
    /// each block instance a leaf ([`crate::Hier::new_cut`]) and the timer is that of
    /// `unit`. Never a resize or clone of a block instance (`OPT0238`).
    pub cut: bool,
    /// The seeding of the timer of a top with cut blocks (`TimingKey::unit`): the times of the
    /// blocks at their pins.
    pub unit: Option<(bool, sc_timing::Seeding)>,
    /// Test only: one net per wave, strictly in the order of the published repair.
    pub serial: bool,
    /// The label of the commits.
    pub label: &'static str,
    /// What the last run did.
    pub out: DrvOutcome,
}

impl RepairDesign {
    /// The pass for the knobs of `db`'s run: the buffers of `opt.buffers`, the margins of
    /// The stage `buffer` (the margins of every limit the timer reads), the fanout limit of
    /// `opt.max_fanout` (none without it: a driver with no limit from the constraints or the
    /// library then has no fanout check) and `opt.repair_design.max_wire_length_um`.
    ///
    /// # Errors
    /// The errors of the knobs, of `synth.dont_use` and of the buffer list.
    pub fn from_knobs(
        db: &Db,
        knobs: &craft_api::knob::KnobValues,
        legalize: bool,
    ) -> Result<Self, Diagnostic> {
        let ok = OptKnobs::from_values(knobs)?;
        let bk = OptBufferKnobs::from_values(knobs)?;
        let rk = OptRepairDesignKnobs::from_values(knobs)?;
        let dont_use = DontUse::from_knobs(knobs).map_err(|mut d| d.remove(0))?;
        let snap = db.snapshot();
        let Some(libs) = snap.design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let buffers = usable_buffers(libs, &ok.buffers, &dont_use).map_err(|mut d| d.remove(0))?;
        let fallback = (ok.max_fanout > 0).then(|| {
            #[allow(clippy::cast_precision_loss, reason = "a limit")]
            let v = ok.max_fanout as f64;
            v
        });
        Ok(RepairDesign {
            sizes: Sizes::new(libs, |n| dont_use.matches(n)),
            buffers,
            rules: Rules {
                fanout_fallback: fallback,
                margin: LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
            },
            slew_margin: bk.slew_margin,
            max_wire_length_um: rk.max_wire_length_um,
            legalize,
            overlay: None,
            cut: false,
            unit: None,
            serial: false,
            label: "repair_design",
            out: DrvOutcome::default(),
        })
    }

    /// The description of the pass. Its check is exempt: every edit adds buffers or changes a
    /// cell to another of its function, and `run.self_check` runs the independent check of the
    /// edits.
    pub const META: PassMeta = PassMeta::new(
        "repair_design",
        "Repair the slew, capacitance, fanout and length violations of a placed netlist: fanout repeaters, driver resizes and buffers on the Steiner tree, from the outputs to the inputs",
        IrKind::Netlist,
    )
    .with_parts(
        &[craft_api::fact::Fact::Netlist, craft_api::fact::Fact::Placed],
        &[craft_api::fact::Fact::Netlist],
    )
    .with_knobs(&["opt", "timing", "wire", "run.self_check"])
    .with_codes(&[
        "OPT0004", "OPT0025", "OPT0026", "OPT0027", "OPT0028", "OPT0044", "OPT0117", "OPT0119", "OPT0128", "OPT0129",
        "OPT0130", "OPT0135", "OPT0139", "OPT0170", "OPT0171", "OPT0172", "OPT0173",
    ])
    .with_phases(&["repair", "rules", "read", "edit", "sync", "update", "clamp", "verify"])
    .with_facts(
        &[
            craft_api::fact::Fact::Library,
            craft_api::fact::Fact::Netlist,
            craft_api::fact::Fact::Constraints,
            craft_api::fact::Fact::Placed,
        ],
        &[],
        &[
            craft_api::fact::Fact::Legal,
            craft_api::fact::Fact::Parasitics,
            craft_api::fact::Fact::GlobalRouted,
        ],
    )
    .with_check(CheckKind::Exempt {
        reason: "every edit adds buffers or changes a cell to another of its function, and run.self_check checks each edit independently",
    });
}

/// What a run gives back: its outcome and the leases.
type Done = (
    DrvOutcome,
    Lease<Timing>,
    Lease<HierState>,
    Option<Lease<PassPlacer>>,
    Option<PlacementOverlay>,
);

/// The three sub-waves of a level.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Fanout,
    Resize,
    Tree,
}

/// What the start reads.
struct Start {
    counts: Counts,
    fallback_drivers: u64,
    work: BTreeMap<u32, BTreeSet<NetId>>,
    bufs: Vec<Buf>,
    ladder: Vec<Rung>,
    families: Families,
    tgt: [f64; 2],
    marks: DontTouch,
    r_strongest: f64,
    min_buf_cap: f64,
    shape: f64,
    unit: i64,
    max_length: i64,
}

/// The state of one run: the leases and what the waves share.
struct Drv<'a> {
    db: &'a mut Db,
    env: &'a mut Env,
    timing: Lease<Timing>,
    hier: Lease<HierState>,
    placer: Option<Lease<PassPlacer>>,
    overlay: Option<PlacementOverlay>,
    pass: &'a RepairDesign,
    check: bool,
    faults: DrvFaults,
    out: DrvOutcome,
    moved: Vec<Moved>,
    hidden: BTreeSet<NetId>,
    names: Option<Names>,
    rows: (u32, u32),
    repaired: BTreeSet<NetId>,
    left_module: BTreeSet<NetId>,
    left_guard: BTreeSet<NetId>,
    left_shape: BTreeSet<NetId>,
    /// The nets whose plan stopped at a block, with the block module.
    left_block: std::collections::BTreeMap<NetId, String>,
    /// The buffers the waves inserted.
    new_bufs: Vec<InstId>,
    /// The nets of output ports that a repeater drives since a commit, each with the pin that
    /// drove it before and drives a new net now.
    redriven: Vec<(NetId, craft_core::id::PinId)>,
    bufs: Vec<Buf>,
    ladder: Vec<Rung>,
    families: Families,
    tgt: [f64; 2],
    marks: DontTouch,
    params: Option<Params>,
    first_stall: Option<(NetId, wire::Stall)>,
    first_below: Option<(NetId, f64, f64)>,
    first_left_over: Option<NetId>,
    first_left_late: Option<NetId>,
    clamp: Option<ClampState>,
    /// The slews the check at the start read at the pins the timer has none at, by pin.
    untimed: Vec<(PinId, [f64; 2])>,
    no_clamp_propagate: bool,
    clamp_no_update: bool,
}

fn wave_levels(
    tm: &sc_timing::Timer,
    design: &craft_db::Design,
    base: u32,
    nets: &[NetId],
    insts: impl IntoIterator<Item = InstId>,
) -> (u32, u32) {
    let mut max_lvl = base;
    let mut max_v = base;
    let g = tm.graph();
    let mut visit_net = |id: NetId| {
        if let Some(f) = tm.flat_net(id) {
            let nl = tm.net_level(f).unwrap_or(0);
            max_lvl = max_lvl.max(nl);
            max_v = max_v.max(nl);
            for &s in g.nets.sinks.row(f as usize) {
                let vl = g.vlevel.get(s as usize).copied().unwrap_or(0);
                if vl != sc_timing::graph::NONE {
                    max_v = max_v.max(vl);
                }
            }
            // A cut arc into the driver (a register clock-to-output arc) is left out of the
            // levels: its clock pin can sit above the net, and a read of the driver reads it.
            let d = g.nets.driver[f as usize];
            if d != sc_timing::graph::NONE && (d as usize) < g.fanin.rows() {
                for &a in g.fanin.row(d as usize) {
                    let ai = a.0 as usize;
                    if g.arcs.cut[ai] && !g.arcs.disabled[ai] {
                        let vl = g.vlevel.get(g.arcs.from[ai] as usize).copied().unwrap_or(0);
                        if vl != sc_timing::graph::NONE {
                            max_lvl = max_lvl.max(vl);
                            max_v = max_v.max(vl);
                        }
                    }
                }
            }
        }
    };
    for &id in nets {
        visit_net(id);
    }
    for inst in insts {
        for q in design.pins_of(inst) {
            if let Some(n) = *design.pins.net.get(q.raw()) {
                visit_net(n);
            }
        }
    }
    (max_lvl, max_v.saturating_add(1))
}

fn collect_start_work(
    drc: &sc_timing::drc::DrcReady<'_>,
    design: &craft_db::Design,
    records: &[sc_timing::drc::DrcRecord],
    rd: &crate::engine::read::DrcReader<'_>,
    calc: &sc_timing::stage::StageCalc<'_>,
    max_length: i64,
) -> BTreeMap<u32, BTreeSet<NetId>> {
    let mut work: BTreeMap<u32, BTreeSet<NetId>> = BTreeMap::new();
    let mut queue = |flat: u32| {
        if let Some(k) = key_of(drc.timer(), design, flat) {
            work.entry(drc.net_level(flat).unwrap_or(0))
                .or_default()
                .insert(k);
        }
    };
    for r in records {
        queue(r.net);
    }
    if max_length > 0 && calc.wire_rc_per_dbu().is_some() {
        // The nets the Steiner length of which is over the limit violate it, whatever else they do.
        let long = map_range(drc.net_count() as usize, |f| {
            u32::try_from(f).is_ok_and(|f| net::too_long(rd, calc, f, max_length))
        });
        for (f, _) in long.iter().enumerate().filter(|(_, l)| **l) {
            queue(u32::try_from(f).unwrap_or(0));
        }
    }
    work
}

/// What the pruning says of the families of the buffer list, for the notes.
#[derive(Clone, Debug, Default)]
struct Families {
    /// The buffers with no family: their count and the first names (`OPT0170`).
    unclassified: (usize, Vec<String>),
    /// The buffers of another family: their count and the first names (`OPT0172`).
    other: (usize, Vec<String>),
    /// The count of the buffers when none has a family (`OPT0171`).
    none: Option<usize>,
    /// The count of the buffers when the footprints name one size each (`OPT0173`).
    per_size: Option<usize>,
}

/// The buffers of the run: the pruned list as cells and with what the timer knows of them, the
/// ladder, the buffers with no family (their count and the first names) and, when no buffer has
/// a family, the count of the buffers.
fn data_buffers(
    tm: &sc_timing::Timer,
    libs: &craft_db::LibSet,
    calc: &sc_timing::stage::StageCalc<'_>,
    ids: &[LibCellId],
    any_family: bool,
) -> (Vec<LibCellId>, Vec<Buf>, Vec<Rung>, Families) {
    let list = pruned_list(
        tm,
        libs,
        calc,
        ids,
        crate::engine::bufsel::Faults { any_family },
    );
    let named = |cells: &[LibCellId]| {
        (
            cells.len(),
            cells
                .iter()
                .take(3)
                .map(|&c| libs.master(c).name.clone())
                .collect::<Vec<String>>(),
        )
    };
    let usable = || buffer_set(tm, libs, ids).0.len();
    let families = Families {
        unclassified: list
            .as_ref()
            .map_or((0, Vec::new()), |p| named(&p.unclassified)),
        other: list
            .as_ref()
            .map_or((0, Vec::new()), |p| named(&p.other_family)),
        none: list
            .as_ref()
            .filter(|p| p.no_families && !any_family)
            .map(|_| usable()),
        per_size: list.as_ref().filter(|p| p.per_size).map(|_| usable()),
    };
    let pruned = list.map_or_else(Vec::new, |p| p.cells);
    let (bufs, _) = buffer_set(tm, libs, &pruned);
    let ladder = net::ladder(&bufs, |b| {
        calc.drive_resistance_pin(b.cell, b.timing.out_pin, None)
    });
    (pruned, bufs, ladder, families)
}

/// The key of a graph net: the net of its driver pin, else its first net.
fn key_of(tr: &sc_timing::Timer, design: &craft_db::Design, flat: u32) -> Option<NetId> {
    tr.net_driver(flat)
        .and_then(|v| tr.vertex_pin(v))
        .and_then(|p| *design.pins.net.get(p.raw()))
        .or_else(|| tr.design_nets(flat).first().copied())
}

impl<'a> Drv<'a> {
    fn new(
        db: &'a mut Db,
        an: &mut Analyses,
        env: &'a mut Env,
        pass: &'a RepairDesign,
        overlay: Option<PlacementOverlay>,
        check: bool,
    ) -> Result<Self, Diagnostic> {
        debug_assert!(
            overlay.is_none() || !pass.legalize,
            "the passer of the legaliser reads the committed placement"
        );
        // The delays from the Liberty tables and a Steiner wire, whatever the knobs say: the
        // gain mode hides an overloaded driver behind an ideal tree, and with no wire a tree repair
        // has nothing to repair. No strip bound (`timing.hfn.threshold` is not read; a bound of
        // 0 would give every net the strip bound): every net has its Steiner tree.
        let mut key = TimingKey::of(env)?;
        key.tk = key.tk.for_drc(true);
        key.bound = u32::MAX;
        key.unit.clone_from(&pass.unit);
        let timing = an.lease::<Timing>(db, env, (), key)?;
        let mut hier = an.lease::<HierState>(db, env, (), false)?;
        hier.cut = pass.cut;
        let placer = if pass.legalize {
            let scope = PlacerScope {
                label: pass.label,
                noted: PlacerNotes::default(),
            };
            Some(an.lease::<PassPlacer>(db, env, scope, ())?)
        } else {
            None
        };
        Ok(Drv {
            db,
            env,
            timing,
            hier,
            placer,
            overlay,
            pass,
            check,
            faults: DrvFaults {
                no_clamp: armed(DrvFault::NoClamp),
                no_untimed: armed(DrvFault::NoUntimed),
                untimed_input_default: armed(DrvFault::UntimedInputDefault),
                tristate_tree: armed(DrvFault::TristateTree),
                port_no_floor: armed(DrvFault::PortNoFloor),
                no_requeue: armed(DrvFault::NoRequeue),
                no_dedupe: armed(DrvFault::NoDedupe),
                port_no_fanout: armed(DrvFault::PortNoFanout),
                port_load_free: armed(DrvFault::PortLoadFree),
                resize_slew_only: armed(DrvFault::ResizeSlewOnly),
                resize_no_area: armed(DrvFault::ResizeNoArea),
                buffer_nearest_load: armed(DrvFault::BufferNearestLoad),
                plan_one_sink: armed(DrvFault::PlanOneSink),
                plan_pin_loads: armed(DrvFault::PlanPinLoads),
                port_load_stays: armed(DrvFault::PortLoadStays),
                port_load_any: armed(DrvFault::PortLoadAny),
                port_load_two: armed(DrvFault::PortLoadTwo),
                port_load_through: armed(DrvFault::PortLoadThrough),
                any_family: armed(DrvFault::AnyFamily),
                resize_largest: armed(DrvFault::ResizeLargest),
                resize_table_only: armed(DrvFault::ResizeTableOnly),
                no_slew_cap: armed(DrvFault::NoSlewCap),
                fixed_shape: armed(DrvFault::FixedShape),
                region_flat: armed(DrvFault::RegionFlat),
                cross: crate::engine::cross::Faults {
                    no_reuse: armed(DrvFault::CrossNoReuse),
                    reuse_any: armed(DrvFault::CrossReuseAny),
                    bidir_moves: armed(DrvFault::BidirMoves),
                },
                walk: wire::Faults {
                    junction_other: armed(DrvFault::JunctionOther),
                    no_length_margin: armed(DrvFault::NoLengthMargin),
                    driver_cap_for_repeaters: armed(DrvFault::DriverCapForRepeaters),
                },
            },
            out: DrvOutcome::default(),
            moved: Vec::new(),
            hidden: BTreeSet::new(),
            names: None,
            rows: (0, 0),
            repaired: BTreeSet::new(),
            left_module: BTreeSet::new(),
            left_guard: BTreeSet::new(),
            left_shape: BTreeSet::new(),
            left_block: std::collections::BTreeMap::new(),
            new_bufs: Vec::new(),
            redriven: Vec::new(),
            bufs: Vec::new(),
            ladder: Vec::new(),
            families: Families::default(),
            tgt: [0.0; 2],
            marks: DontTouch::default(),
            params: None,
            first_stall: None,
            first_below: None,
            first_left_over: None,
            first_left_late: None,
            clamp: None,
            untimed: Vec::new(),
            no_clamp_propagate: armed(DrvFault::NoClampPropagate),
            clamp_no_update: armed(DrvFault::ClampNoUpdate),
        })
    }

    /// Reads the violations, the levels, the buffers and the limits of the run.
    fn start(&mut self) -> Result<Start, Diagnostic> {
        let _rules = self.env.live.clone().phase("rules");
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let committed = DesignPlacement::of(self.db.id(), &snap);
        let at: &dyn PlacementView = match &self.overlay {
            Some(o) => o,
            None => &committed,
        };
        let pass = self.pass;
        let faults = self.faults;
        let hier = &mut self.hier;
        let clamp = &mut self.clamp;
        let untimed = &mut self.untimed;
        let no_propagate = self.no_clamp_propagate;
        let no_update = self.clamp_no_update;
        with_drc_ready_at(&mut self.timing, self.db, at, self.env, pass.rules, |drc| {
            let (rep, slews) = drc.design_rules_and_untimed(DrcNets::All);
            *untimed = slews;
            let count = |c: DrcClass| rep.of(c).count() as u64;
            let counts = Counts {
                slew: count(DrcClass::Transition),
                cap: count(DrcClass::Capacitance),
                fanout: count(DrcClass::Fanout),
            };
            let calc_raw = drc.stage()?;
            let (pruned, bufs, ladder, families) = data_buffers(
                drc.timer(),
                libs,
                &calc_raw,
                &pass.buffers,
                faults.any_family,
            );
            let tgt = calc_raw.target_slews(&pruned, TARGET_LOAD_FACTOR);
            let positive = |x: &f64| *x > 0.0;
            let r_strongest = bufs
                .iter()
                .map(|b| calc_raw.drive_resistance_pin(b.cell, b.timing.out_pin, None))
                .filter(positive)
                .fold(f64::INFINITY, f64::min);
            let min_buf_cap = bufs
                .iter()
                .map(|b| b.timing.in_cap_ff)
                .fold(f64::INFINITY, f64::min);
            let shape = if faults.fixed_shape {
                9.0_f64.ln() * 1.1
            } else {
                shape_factor(libs)
            };
            let unit = i64::from(libs.dbu_per_micron());
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_precision_loss,
                reason = "a length in database units"
            )]
            let max_length = (pass.max_wire_length_um * unit as f64) as i64;
            let basis = DrcBasis::new(*drc, design, libs, at, pass.rules.fanout_fallback);
            let rd = basis.reader();
            let calc = basis.model()?;
            let work = collect_start_work(drc, design, &rep.records, &rd, &calc, max_length);
            if !work.is_empty() {
                let mut st =
                    ClampState::new(&rd, &calc, pass.slew_margin, faults.no_clamp, no_propagate)?;
                st.no_update = no_update;
                *clamp = Some(st);
            }
            let marks = hier.marks(|| drc.timer().dont_touch());
            Ok(Start {
                counts,
                fallback_drivers: rep.fallback_fanout_limits,
                work,
                bufs,
                ladder,
                families,
                tgt,
                marks,
                r_strongest: if r_strongest.is_finite() {
                    r_strongest
                } else {
                    0.0
                },
                min_buf_cap: if min_buf_cap.is_finite() {
                    min_buf_cap
                } else {
                    0.0
                },
                shape,
                unit,
                max_length,
            })
        })
    }

    fn run(mut self) -> Result<Done, Diagnostic> {
        let st = self.start()?;
        self.out.start = st.counts;
        self.out.fallback_drivers = st.fallback_drivers;
        self.bufs = st.bufs;
        self.ladder = st.ladder;
        self.families = st.families;
        self.tgt = st.tgt;
        self.marks = st.marks;
        self.params = Some(Params {
            // The timer's limits carry the margins (`Rules::margin`), so the plans apply none.
            timer_slew_margin: self.pass.slew_margin,
            shape: st.shape,
            max_length: st.max_length,
            unit: st.unit,
            r_strongest: st.r_strongest,
            min_buf_cap: st.min_buf_cap,
            faults: self.faults,
        });
        let mut work = st.work;
        let mut tried: BTreeSet<NetId> = work.values().flatten().copied().collect();
        self.waves(&mut work)?;
        // A last check of the design: what still breaks a limit is named. A net the waves read
        // has no move left; a net they did not read was within its limits when its level came
        // and an edit below it moved it over (a buffer gave its loads another slew, a legalised
        // cell moved its wire). The published repair does not read it again either: a resize to
        // fix it loads the nets in front of it, which then break their limits in turn.
        let (mut end, mut left) = self.leftover()?;
        // The nets of the repeaters the repair made are its own: a repeater that the placement of
        // the new cells left over its limit is sized and cut again, until its net meets it or the
        // moves are spent.
        self.follow_drivers(&mut tried);
        loop {
            let reps: BTreeSet<NetId> =
                self.out_nets(&self.new_bufs.clone())?.into_iter().collect();
            let mut again: BTreeMap<u32, BTreeSet<NetId>> = BTreeMap::new();
            for (n, l) in &left.nets {
                if reps.contains(n) && !tried.contains(n) {
                    again.entry(*l).or_default().insert(*n);
                }
            }
            if again.is_empty() {
                break;
            }
            tried.extend(again.values().flatten().copied());
            let before = end.total();
            self.waves(&mut again)?;
            self.follow_drivers(&mut tried);
            (end, left) = self.leftover()?;
            if end.total() >= before {
                break;
            }
        }
        for (n, _) in left.nets.iter().filter(|(n, _)| tried.contains(n)) {
            self.out.left_over += 1;
            self.first_left_over = self.first_left_over.or(Some(*n));
        }
        for (n, _) in left.nets.iter().filter(|(n, _)| !tried.contains(n)) {
            self.out.left_late += 1;
            self.first_left_late = self.first_left_late.or(Some(*n));
        }
        self.out.end = end;
        self.out.nets = self.repaired.len() as u64;
        self.out.forward_evals = self.clamp.as_ref().map_or(0, |c| c.evals);
        if self.check {
            self.check_clamp()?;
            self.out.clamp_checks = self.clamp.as_ref().map_or(0, |c| c.checks);
        }
        self.out.left_module = self.left_module.len() as u64;
        self.out.left_guard = self.left_guard.len() as u64;
        self.out.left_shape = self.left_shape.len() as u64;
        if let Some(pl) = self.placer.as_deref() {
            let wire = pl.finish(self.db, self.env)?;
            let dbu = pl.dbu_per_um();
            let moved = std::mem::take(&mut self.moved);
            emit_moves(
                &mut craft_kernel::Cx {
                    db: &mut *self.db,
                    env: &mut *self.env,
                },
                &moved,
                dbu,
            );
            self.env.events.metric(None, "place.hpwl.dbu", wire);
            self.out.hpwl_dbu = Some(wire);
        }
        self.report();
        let Drv {
            out,
            timing,
            hier,
            placer,
            overlay,
            ..
        } = self;
        Ok((out, timing, hier, placer, overlay))
    }

    /// Brings the set of the nets the waves read after the edits that put a repeater in front of an
    /// output port: the driver the waves read is on a new net, and the net of the port is the
    /// net of a repeater.
    fn follow_drivers(&mut self, tried: &mut BTreeSet<NetId>) {
        let snap = self.db.snapshot();
        for (net, pin) in self.redriven.drain(..) {
            tried.remove(&net);
            tried.extend(*snap.design.pins.net.get(pin.raw()));
        }
    }

    /// Walks the levels of `work` from the highest, each one in three sub-waves.
    fn waves(&mut self, work: &mut BTreeMap<u32, BTreeSet<NetId>>) -> Result<(), Diagnostic> {
        let _p = self.env.live.clone().phase("repair");
        // Waves pop in non-increasing level order and requeues only enter strictly lower levels
        // (`l < lvl`), so `ClampState` updates never need to propagate above the wave's `max_lvl`.
        let mut prev_lvl: Option<u32> = None;
        while let Some((lvl, set)) = work.pop_last() {
            debug_assert!(
                prev_lvl.is_none_or(|prev| lvl <= prev),
                "waves must pop in non-increasing level order: {lvl} after {prev_lvl:?}"
            );
            prev_lvl = Some(lvl);
            self.out.levels += 1;
            let nets: Vec<NetId> = set.into_iter().collect();
            let groups: Vec<Vec<NetId>> = if self.pass.serial {
                nets.iter().map(|&n| vec![n]).collect()
            } else {
                vec![nets]
            };
            for mut g in groups {
                self.level(lvl, &mut g, work)?;
            }
            self.record_timer();
        }
        Ok(())
    }

    /// The violations of the design as it is, and the nets that break one.
    fn leftover(&mut self) -> Result<(Counts, Left), Diagnostic> {
        let _rules = self.env.live.clone().phase("rules");
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Ok((Counts::default(), Left::default()));
        };
        let committed = DesignPlacement::of(self.db.id(), &snap);
        let at: &dyn PlacementView = match &self.overlay {
            Some(o) => o,
            None => &committed,
        };
        let meter = sc_timing::Timing::meter(&self.env.job);
        with_placed_at(
            &mut self.timing,
            self.db,
            at,
            self.env,
            self.pass.rules,
            |tr| tr.end_partial(&meter),
        )?;
        let fallback = self.pass.rules.fanout_fallback;
        let max_length = self.params.as_ref().map_or(0, |p| p.max_length);
        with_drc_ready_at(
            &mut self.timing,
            self.db,
            at,
            self.env,
            self.pass.rules,
            |drc| {
                let rep = drc.design_rules(DrcNets::All);
                let count = |c: DrcClass| rep.of(c).count() as u64;
                let counts = Counts {
                    slew: count(DrcClass::Transition),
                    cap: count(DrcClass::Capacitance),
                    fanout: count(DrcClass::Fanout),
                };
                let basis = DrcBasis::new(*drc, design, libs, at, fallback);
                let rd = basis.reader();
                let calc = basis.model()?;
                let work = collect_start_work(drc, design, &rep.records, &rd, &calc, max_length);
                let mut left = Left::default();
                for (l, nets) in &work {
                    left.nets.extend(nets.iter().map(|&n| (n, *l)));
                }
                Ok((counts, left))
            },
        )
    }

    /// The self-check of the forward clamp (`run.self_check`), once at the end: the kept values,
    /// brought up to the end of the graph, equal a fresh build from the final timer state. A
    /// check after every commit would rebuild the whole graph each time, in proportion to the
    /// design and not to the edit.
    fn check_clamp(&mut self) -> Result<(), Diagnostic> {
        let _verify = self.env.live.clone().phase("verify");
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Ok(());
        };
        let committed = DesignPlacement::of(self.db.id(), &snap);
        let at: &dyn PlacementView = match &self.overlay {
            Some(o) => o,
            None => &committed,
        };
        let fallback = self.pass.rules.fanout_fallback;
        let clamp = &mut self.clamp;
        with_drc_ready_at(
            &mut self.timing,
            self.db,
            at,
            self.env,
            self.pass.rules,
            |drc| {
                let Some(clamp) = clamp.as_mut() else {
                    return Ok(());
                };
                let basis = DrcBasis::new(*drc, design, libs, at, fallback);
                let rd = basis.reader();
                let calc = basis.model()?;
                clamp.catch_up(&rd, &calc, u32::MAX)?;
                clamp.check_matches(&rd, &calc, u32::MAX)
            },
        )
    }

    fn level(
        &mut self,
        lvl: u32,
        g: &mut Vec<NetId>,
        work: &mut BTreeMap<u32, BTreeSet<NetId>>,
    ) -> Result<(), Diagnostic> {
        // Fanout: the repeaters join the level; a driver resized for its fanout loads the nets on
        // its input pins as any resized driver does.
        let planned = self.read(Kind::Fanout, g)?;
        if let Some(a) = self.commit(lvl, &planned, g)? {
            for p in planned.iter().filter(|p| p.edit.is_some()) {
                if self.faults.no_requeue {
                    continue;
                }
                for &(net, l) in &p.upstream {
                    if l < lvl {
                        work.entry(l).or_default().insert(net);
                    }
                }
            }
            let outs = self.out_nets(&a.buffers.iter().map(|b| b.0).collect::<Vec<_>>())?;
            g.extend(outs);
        }
        // The decision of each net by area, with its resize: the nets on the input pins load
        // more and join the work at their level.
        let planned = self.read(Kind::Resize, g)?;
        if self.commit(lvl, &planned, g)?.is_some() {
            for (p, id) in planned.iter().zip(g.iter()) {
                if p.edit.is_none() {
                    continue;
                }
                // A resize that clears the net repaired the slew the clamp hid at its first read.
                if let Some(n) = p.cleared
                    && !self.left_guard.contains(id)
                {
                    self.hidden.remove(&n);
                }
                if self.faults.no_requeue {
                    continue;
                }
                for &(net, l) in &p.upstream {
                    if l < lvl {
                        work.entry(l).or_default().insert(net);
                    }
                }
            }
        }
        // Tree.
        let planned = self.read(Kind::Tree, g)?;
        self.commit(lvl, &planned, g)?;
        Ok(())
    }

    /// The output nets of the cells `insts`, after the sync that followed their commit.
    fn out_nets(&mut self, insts: &[InstId]) -> Result<Vec<NetId>, Diagnostic> {
        if insts.is_empty() {
            return Ok(Vec::new());
        }
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Ok(Vec::new());
        };
        let committed = DesignPlacement::of(self.db.id(), &snap);
        let at: &dyn PlacementView = match &self.overlay {
            Some(o) => o,
            None => &committed,
        };
        with_placed_at(
            &mut self.timing,
            self.db,
            at,
            self.env,
            self.pass.rules,
            |tr| {
                let mut v = Vec::new();
                for &i in insts {
                    for q in design.pins_of(i) {
                        let Some(vid) = tr.pin_vertex(q) else {
                            continue;
                        };
                        let vi = tr.vertex_info(vid);
                        let Some(cell) = vi.cell else {
                            continue;
                        };
                        let out = libs
                            .master(cell)
                            .pins
                            .get(usize::from(vi.pin))
                            .is_some_and(|p| p.direction == PinDirection::Output);
                        if out && let Some(n) = *design.pins.net.get(q.raw()) {
                            v.push(n);
                        }
                    }
                }
                Ok(v)
            },
        )
    }

    /// Reads and plans the nets of one sub-wave in parallel, in net order.
    fn read(&mut self, kind: Kind, nets: &[NetId]) -> Result<Vec<Planned>, Diagnostic> {
        let live = self.env.live.clone();
        let _read = live.phase("read");
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Ok(Vec::new());
        };
        let committed = DesignPlacement::of(self.db.id(), &snap);
        let at: &dyn PlacementView = match &self.overlay {
            Some(o) => o,
            None => &committed,
        };
        let hier = self.hier.get(snap.epoch, design, libs)?;
        let hier_ref = &hier;
        let (pass, bufs, tgt, hidden) = (self.pass, &self.bufs, self.tgt, &self.hidden);
        let ladder = &self.ladder;
        let untimed = &self.untimed;
        let faults = self.faults;
        let Some(params) = self.params.as_ref() else {
            return Ok(Vec::new());
        };
        let fallback = pass.rules.fanout_fallback;
        let Some(clamp) = self.clamp.as_mut() else {
            return Ok(std::iter::repeat_with(Planned::default)
                .take(nets.len())
                .collect());
        };
        let planned = with_drc_ready_until_at(
            &mut self.timing,
            self.db,
            at,
            self.env,
            pass.rules,
            |tm| wave_levels(tm, design, 0, nets, []).1,
            |drc| {
                let basis = DrcBasis::new(*drc, design, libs, at, fallback);
                let rd = basis.reader();
                let calc = basis.model()?;
                // The commit before kept the values up to its own level bound; this wave may read
                // higher (the clock pins behind its register drivers), so bring them up first.
                let need = wave_levels(drc.timer(), design, 0, nets, []).0;
                let clamp_phase = live.phase("clamp");
                clamp.catch_up(&rd, &calc, need)?;
                drop(clamp_phase);
                let clamp = &*clamp;
                let cx = Cx {
                    rd: &rd,
                    calc: &calc,
                    clamp,
                    untimed,
                    design,
                    hier: hier_ref,
                    libs,
                    sizes: &pass.sizes,
                    bufs,
                    ladder,
                    tgt,
                    p: params,
                };
                // A flat net of several modules is in the work under the net of its driver and under
                // the nets of its segments the timer finds no driver for. Each key reads the same
                // flat net, so the first key in net order plans it and the others plan nothing.
                let mut seen = BTreeSet::new();
                let first: Vec<bool> = nets
                    .iter()
                    .map(|&id| faults.no_dedupe || drc.flat_net(id).is_none_or(|f| seen.insert(f)))
                    .collect();
                try_map_costed(
                    nets,
                    |&id| drc.flat_net(id).map_or(1, |f| drc.net_sinks(f) as u64 + 1),
                    |k, &id| {
                        if !first[k] {
                            return Ok(Planned::default());
                        }
                        let Some(n) = net::open(&cx, id)? else {
                            return Ok(Planned::default());
                        };
                        let f: Facts = net::facts(&cx, &n)?;
                        match kind {
                            Kind::Fanout => net::plan_fanout(&cx, &n, &f),
                            Kind::Resize => net::plan_resize(&cx, &n, &f, hidden.contains(&n.id)),
                            Kind::Tree => net::plan_tree(&cx, &n, &f, hidden.contains(&n.id)),
                        }
                    },
                )
            },
        );
        self.hier.keep(hier, snap.epoch);
        let mut planned = planned?;
        self.finish_read(kind, nets, &mut planned);
        Ok(planned)
    }

    fn finish_read(&mut self, kind: Kind, nets: &[NetId], planned: &mut [Planned]) {
        if kind != Kind::Tree {
            // A cell with two outputs is resized once: the first net in net order; the other
            // net reads the new cell in the next wave.
            let mut seen = BTreeSet::new();
            for p in planned.iter_mut() {
                if let Some(Edit::Resize(r)) = &p.edit
                    && !seen.insert(r.inst)
                {
                    p.edit = None;
                    p.upstream.clear();
                    p.cleared = None;
                }
            }
        }
        for (p, &id) in planned.iter().zip(nets) {
            if let Some(h) = p.hidden {
                self.hidden.insert(h);
            }
            self.out.stalls += p.stalls.len() as u64;
            if self.first_stall.is_none()
                && let Some(s) = p.stalls.first()
            {
                self.first_stall = Some((id, *s));
            }
            self.out.below += p.below.len() as u64;
            if self.first_below.is_none()
                && let Some(b) = p.below.first()
            {
                self.first_below = Some((id, b.0, b.1));
            }
            if p.shape {
                self.left_shape.insert(id);
            }
            if let Some(m) = &p.block {
                self.left_block.insert(id, m.clone());
            }
            if p.left && self.left_module.insert(id) && self.out.first_left_module.is_none() {
                self.out.first_left_module = Some(id);
            }
        }
    }

    /// Makes the edits of a sub-wave in one transaction, places the new cells and syncs the
    /// timer. `None` when no net has an edit.
    fn commit(
        &mut self,
        lvl: u32,
        planned: &[Planned],
        nets: &[NetId],
    ) -> Result<Option<Applied>, Diagnostic> {
        let (edits, edit_nets): (Vec<Edit>, Vec<NetId>) = planned
            .iter()
            .zip(nets)
            .filter_map(|(p, &n)| p.edit.clone().map(|e| (e, n)))
            .unzip();
        if edits.is_empty() {
            return Ok(None);
        }
        let _edit = self.env.live.clone().phase("edit");
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Ok(None);
        };
        let hier = self.hier.get(snap.epoch, design, libs)?;
        // The names are scanned once for every module; a commit then only adds its rows.
        let names = if let Some(mut nm) = self.names.take() {
            nm.scan_rows(
                design,
                self.rows.0..design.insts.len(),
                self.rows.1..design.nets.len(),
            );
            nm
        } else {
            let all: Vec<ModuleId> = (0..design.modules.len()).map(ModuleId::new).collect();
            Names::scan(design, &all)
        };
        let guard_marks = &self.marks;
        let mut cx = ApplyCx {
            libs,
            names,
            guard: crate::guard::Guard::new(design, guard_marks),
            marks: guard_marks,
            hier: &hier,
            origin: InstOrigin::Repair,
            place: self.overlay.is_none(),
            check: self.check,
            remove_guard: &crate::remove::Guard::default(),
        };
        let mut txn = self.db.begin();
        let applied = match apply(&mut txn, &mut cx, &edits) {
            Ok(a) => a,
            Err(e) => {
                drop(txn);
                return Err(e);
            }
        };
        let ApplyCx { guard, names, .. } = cx;
        self.names = Some(names);
        self.rows = (txn.design().insts.len(), txn.design().nets.len());
        let delta = HierDelta::of(design, txn.design(), txn.ops());
        let change = txn.commit(self.pass.label);
        self.hier.commit = Some((snap.epoch, change.epoch, delta));
        let blocked = guard.finish();
        self.hier.keep(hier, snap.epoch);
        self.hier.blocked.merge(blocked);
        let left_out: BTreeSet<usize> = applied.left_out.iter().copied().collect();
        self.note_edited(planned, &edit_nets, &left_out);
        self.out.buffers += applied.buffers.len() as u64;
        self.out.resizes += applied.resizes.len() as u64;
        self.out.syncs += 1;
        let buffers: Vec<InstId> = applied.buffers.iter().map(|b| b.0).collect();
        self.new_bufs.extend(buffers.iter().copied());
        let resized: Vec<InstId> = applied.resizes.iter().map(|r| r.inst).collect();
        self.place_on_overlay(&applied);
        let mut moved_neighbours: Vec<InstId> = Vec::new();
        if let Some(pl) = self.placer.as_deref_mut() {
            pl.add(self.db, &buffers)?;
            let cells: Vec<InstId> = resized.iter().chain(&buffers).copied().collect();
            let epoch0 = self.db.snapshot().epoch;
            let r = pl.place(
                self.db,
                self.env,
                &cells,
                "opt.repair_design place the cells of a wave",
            )?;
            if r.did {
                self.hier.advance(epoch0, self.db.snapshot().epoch);
            }
            for c in &r.neighbours {
                if c.to != c.from || c.to_orient != c.from_orient {
                    moved_neighbours.push(c.inst);
                }
            }
            self.moved.extend(r.cells);
        }
        self.sync_clamp(
            lvl,
            nets,
            &edit_nets,
            &applied,
            &left_out,
            &moved_neighbours,
        )?;
        Ok(Some(applied))
    }

    /// Records the nets of a commit: the repaired ones, and the ones the guard of the marked
    /// objects left out. `edit_nets` are the nets of the plans with an edit, in their order.
    fn note_edited(
        &mut self,
        planned: &[Planned],
        edit_nets: &[NetId],
        left_out: &BTreeSet<usize>,
    ) {
        let edited = planned.iter().filter(|p| p.edit.is_some());
        for (k, (p, &net)) in edited.zip(edit_nets).enumerate() {
            if left_out.contains(&k) {
                if self.left_guard.insert(net) && self.out.first_left_guard.is_none() {
                    self.out.first_left_guard = Some(net);
                }
            } else {
                self.repaired.insert(net);
                self.redriven.extend(p.redriven.map(|pin| (net, pin)));
            }
        }
    }

    fn sync_clamp(
        &mut self,
        lvl: u32,
        nets: &[NetId],
        edit_nets: &[NetId],
        applied: &Applied,
        left_out: &BTreeSet<usize>,
        moved_neighbours: &[InstId],
    ) -> Result<(), Diagnostic> {
        let live = self.env.live.clone();
        let _clamp = live.phase("clamp");
        let snap = self.db.snapshot();
        let Some(libs) = snap.design.libs.as_deref() else {
            return Ok(());
        };
        let committed = DesignPlacement::of(self.db.id(), &snap);
        let at: &dyn PlacementView = match &self.overlay {
            Some(o) => o,
            None => &committed,
        };
        let fallback = self.pass.rules.fanout_fallback;
        let clamp = &mut self.clamp;
        let insts = || {
            applied
                .buffers
                .iter()
                .map(|b| b.0)
                .chain(applied.resizes.iter().map(|r| r.inst))
        };
        with_drc_ready_until_at(
            &mut self.timing,
            self.db,
            at,
            self.env,
            self.pass.rules,
            |tm| {
                let (ml, end) = wave_levels(tm, &snap.design, lvl, nets, insts());
                end.max(ml.saturating_add(2))
            },
            |drc| {
                let Some(clamp) = clamp.as_mut() else {
                    return Ok(());
                };
                let basis = DrcBasis::new(*drc, &snap.design, libs, at, fallback);
                let rd = basis.reader();
                let calc = basis.model()?;
                let max_lvl = wave_levels(drc.timer(), &snap.design, lvl, nets, insts()).0;
                clamp.update_after_commit(
                    &rd,
                    &calc,
                    &CommitDelta {
                        edit_nets,
                        left_out,
                        buffers: &applied.buffers,
                        resizes: &applied.resizes,
                        moved: moved_neighbours,
                    },
                    max_lvl,
                )?;
                Ok(())
            },
        )
    }

    /// Puts the new buffers of a wave on the trial overlay, when the pass has one.
    fn place_on_overlay(&mut self, applied: &Applied) {
        if let Some(o) = self.overlay.as_mut() {
            for &(inst, at) in &applied.buffers {
                o.place(inst, at, craft_core::geom::Orient::N);
            }
        }
    }

    /// Records the work the timer did in the wave as the metrics `<label>.repair.timer.*` of the
    /// wave's number: the rebuilds by cause, the syncs that found it current, the patches.
    fn record_timer(&mut self) {
        let prefix = format!("{}.repair.timer", self.pass.label);
        let round = u32::try_from(self.out.levels).unwrap_or(u32::MAX);
        self.timing.record(self.env, &prefix, round);
    }

    /// The notes on the families of the buffer list (`OPT0170`, `OPT0171`).
    fn report_families(&mut self) {
        let fam = std::mem::take(&mut self.families);
        if fam.unclassified.0 > 0 {
            let msg = format!(
                "{} buffers have no `cell_footprint` in a library that gives its buffers one; they cannot be put in a family and are kept out of the list (first: {})",
                fam.unclassified.0,
                fam.unclassified.1.join(", ")
            );
            self.env.emit(Diagnostic::new(DRV_BUFFER_UNCLASSIFIED, msg));
        }
        if fam.other.0 > 0 {
            let msg = format!(
                "{} buffers have another `cell_footprint` than the data family and are kept out of the list (first: {})",
                fam.other.0,
                fam.other.1.join(", ")
            );
            self.env.emit(Diagnostic::new(DRV_BUFFER_OTHER_FAMILY, msg));
        }
        if let Some(k) = fam.none {
            let msg = format!(
                "no buffer of the list has a `cell_footprint`: the library does not tell its buffer families apart and each of the {k} buffers may be put on a data net"
            );
            self.env.emit(Diagnostic::new(DRV_NO_BUFFER_FAMILIES, msg));
        }
        if let Some(k) = fam.per_size {
            let msg = format!(
                "every cell of the `cell_footprint` that the most buffers have has one area: the footprints name sizes, not families, and each of the {k} buffers may be put on a data net"
            );
            self.env
                .emit(Diagnostic::new(DRV_BUFFER_FAMILY_PER_SIZE, msg));
        }
    }

    /// The notes of the run.
    fn report(&mut self) {
        self.report_families();
        let name = |id: NetId| {
            let d = self.db.snapshot().design;
            d.net_name(id).to_string()
        };
        if let Some((id, s)) = self.first_stall {
            let msg = format!(
                "{} segments given up after {} repeaters in a row made no progress, first on net `{}`: a repeater pin drives {:.3} ps against a slew budget of {:.3} ps",
                self.out.stalls,
                wire::STALL_LIMIT,
                name(id),
                s.drive_slew,
                s.budget
            );
            self.env.emit(Diagnostic::new(DRV_NO_PROGRESS, msg));
        }
        if let Some((id, limit, best)) = self.first_below {
            let msg = format!(
                "{} limits are below what the strongest buffer meets, first on net `{}`: limit {:.3}, best {:.3}",
                self.out.below,
                name(id),
                limit,
                best
            );
            self.env.emit(Diagnostic::new(DRV_LIMIT_BELOW_BUFFER, msg));
        }
        if let Some(id) = self
            .first_left_late
            .filter(|_| !armed(DrvFault::NoLeftLate))
        {
            let msg = format!(
                "{} nets were within their limits when the repair read them and an edit after it moved them over, first `{}`",
                self.out.left_late,
                name(id)
            );
            self.env.emit(Diagnostic::new(DRV_LEFT_LATE, msg));
        }
        if let Some(id) = self
            .first_left_over
            .filter(|_| !armed(DrvFault::NoLeftOver))
        {
            let msg = format!(
                "{} nets still break a limit and no move is left, first `{}`",
                self.out.left_over,
                name(id)
            );
            self.env.emit(Diagnostic::new(DRV_LEFT_OVER, msg));
        }
        if let Some(n) = block_note(&self.left_block) {
            self.env.emit(n);
        }
        if self.out.left_shape > 0 {
            let msg = format!(
                "{} nets with a terminal of no known direction get no buffers",
                self.out.left_shape
            );
            self.env.emit(Diagnostic::new(SKIP_SHAPE, msg));
        }
        if self.out.fallback_drivers > 0
            && !armed(DrvFault::NoFallbackNote)
            && let Some(limit) = self.pass.rules.fanout_fallback
        {
            let msg = format!(
                "{} drivers have no fanout limit from the constraints or the library; they get {} from `opt.max_fanout`",
                self.out.fallback_drivers, limit
            );
            self.env.emit(Diagnostic::new(DRV_FALLBACK_FANOUT, msg));
        }
        let first =
            |id: Option<NetId>| id.map_or_else(String::new, |i| format!(" (first `{}`)", name(i)));
        let o = &self.out;
        let msg = format!(
            "repaired {} nets over {} levels: {} buffers, {} resizes; left: {} nets with a load in another module{}, {} nets with a marked object{}; slew {} -> {}, capacitance {} -> {}, fanout {} -> {} (counted as `timing.drc` counts, with {}, the transition limits scaled by {} and the capacitance limits by {})",
            o.nets,
            o.levels,
            o.buffers,
            o.resizes,
            o.left_module,
            first(o.first_left_module),
            o.left_guard,
            first(o.first_left_guard),
            o.start.slew,
            o.end.slew,
            o.start.cap,
            o.end.cap,
            o.start.fanout,
            o.end.fanout,
            self.pass.rules.fanout_fallback.map_or_else(
                || "no fanout check of a driver with no limit".to_owned(),
                |f| format!("{f} as the fanout limit of a driver with none")
            ),
            self.pass.rules.margin.transition,
            self.pass.rules.margin.capacitance
        );
        self.env.emit(Diagnostic::new(DRV_SUMMARY, msg));
    }
}

impl Pass<NetlistSubject> for RepairDesign {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = DrvOutcome::default();
        if self.rules.fanout_fallback.is_none() && armed(DrvFault::Backstop) {
            self.rules.fanout_fallback = Some(50.0);
        }
        let check = sc_synth::self_check_on(&env.knobs)?;
        let overlay = self.overlay.take();
        let mut an = craft_kernel::take(env);
        let r = {
            let this: &RepairDesign = self;
            match Drv::new(subject.db_mut(), &mut an, env, this, overlay, check) {
                Ok(d) => d.run(),
                Err(e) => Err(e),
            }
        };
        match r {
            Ok((out, timing, hier, placer, overlay)) => {
                self.overlay = overlay;
                an.give_back(subject.db_mut(), timing);
                an.give_back(subject.db_mut(), hier);
                if let Some(pl) = placer {
                    an.discard(pl);
                }
                env.analyses = an;
                self.out = out;
                Ok(())
            }
            Err(e) => {
                an.fail();
                env.analyses = an;
                Err(e)
            }
        }
    }
}

/// The note `OPT0156` for the nets whose plan stopped at a block, when there are any.
fn block_note(stops: &std::collections::BTreeMap<NetId, String>) -> Option<Diagnostic> {
    if stops.is_empty() || armed(DrvFault::NoBlockNote) {
        return None;
    }
    let modules: BTreeSet<String> = stops.values().cloned().collect();
    Some(super::cross::block_stop_note(stops.len(), &modules))
}
