//! `rebuffer`: takes the buffers out of every net on the committed placement and builds a
//! timing-driven buffer tree for each, level by level.
//!
//! The roots are the drivers of the nets that are no tree net (the output of a buffer that the
//! removal of every buffer takes out), listed once before any edit as `(level, root)` sorted by
//! level descending (`Graph::levels`, the forward level of the driver pin). A tree above
//! `opt.buffer.dp_sinks` leaves is planned at its root on its critical sinks and clusters of the
//! others (`crate::isolate`); the tree buffers nearest the root whose subtree is small enough
//! become roots of their own first. Each level is one barrier:
//!
//! 1. the trees of the roots are walked (`crate::rebuffer::walk`) and their pins read from the
//!    timer, in parallel;
//! 2. the times are read serially (`Timer::required`, `arrival`, `slack`): per leaf the late
//!    required time minus the late arrival at the root, paired by tag and edge (the tag of the
//!    root stepped to the leaf by `Timer::step_tag`);
//! 3. the plans are made in parallel by `crate::rebuffer::plan_net`, largest first;
//! 4. one transaction strips the old buffers (`remove::apply_cells`, checked by
//!    `remove::verify_cells`), the hierarchy index is patched by it, and one transaction builds
//!    the new trees (`crate::apply`, checked by `crate::verify`), which is patched too;
//! 5. the timer is synced once, by the next read.
//!
//! The two transactions keep both independent checks valid without a new one: `OPT0004` refuses
//! deletions in a build, and `OPT0094` refuses connects onto new nets in a removal. After the last
//! level the nets the strips left empty are deleted in one commit, since a net deleted in the
//! middle would make the timer number the flat nets again.
//!
//! Serial parts, all inherently ordered: the time read follows the leaves of the level, the two
//! commits and their checks follow the edits, the sync follows the changed cones. A level with
//! few roots leaves threads idle. Output is the same at any thread count: plans are pure
//! functions of their inputs, they are joined and committed in net ID order and the arrays are
//! dense and local to the level; no hash order reaches an output.
//!
//! The levels run from the last to the first, so a required time that depends on a latch borrow
//! across a cut arc is read as it stands at its level; the roots with such a leaf are counted
//! (`latch_leaves`).
//!
//! Memory: the timer, the hierarchy index and the removable buffers of the command; the list of
//! roots; the trees, times and plans of one level (its leaves and its edits); per thread the
//! dynamic program of the largest net (bound in `sc_buffer::vg`) and its stage trees; the list of
//! empty nets.

use std::collections::{BTreeMap, HashMap};

use crate::codes::{
    REBUFFER_AREA_BOUND, REBUFFER_DISAGREE, REBUFFER_DONE, REBUFFER_NO_SITES, REBUFFER_NOT_FAILING,
    REBUFFER_OUT_PORT, REBUFFER_PORT_NO_DRIVE, REBUFFER_PORT_UNPLACED, REBUFFER_RESIZED,
    SKIP_BUFFER_SITES, SKIP_CLOCK, SKIP_CONSTANT, SKIP_FIXED, SKIP_GUARDED, SKIP_IDEAL, SKIP_MULTI,
    SKIP_NO_VERTEX, SKIP_PORT_ENTRY, SKIP_SEGMENTS, SKIP_SHAPE, SKIP_TRISTATE,
};
use crate::engine::moves::swappable;
use crate::rebuffer::{
    Case, Front, NetPlan, Pick, SinkLimit, SinkRef, SizeCell, Sizing, Strip, Walk, plan_net, walk,
};
use crate::remove::{self, Guard, RemovePlan, Scope};
use crate::{Entry, Hier, HierDelta, Names, OptBufferKnobs, OptKnobs, site_widths, usable_buffers};
use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_buffer::Sizes;
use sc_buffer::choose::{fast_buffers, target_slew};
use sc_buffer::tree::{BufStage, Load, RootStage, StageTree, TreeSink};
use sc_buffer::vg::Source as VgSource;
use sc_buffer::vg::critical_len;
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, Q_FREE, Src, StageModel, StageSink, Term};
use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, ModuleId, NetId, PinId, PortId};
use sc_db::{DesignPlacement, LibSet, PlacementView, PortDir, Snapshot};
use sc_kernel::{Cx, try_map_costed};
use sc_synth::DontUse;
use sc_timing::drc::{DrcIndex, GenericLimits};
use sc_timing::stage::StageWire;
use sc_timing::wire::steiner_knobs;
use sc_timing::{El, HfnKnobs, Rf, Scenario, TimingKnobs, VertexId, WireKnobs};
use schemars::JsonSchema;
use serde::Serialize;

use crate::HierState;
use crate::buffering::buffer::apply_placed;
use crate::buffering::buffer::step_dbu;
use crate::buffering::drc_view::Ready;
use crate::buffering::source::{Skip, Source};
use crate::buffers::{Buf, buffer_list, cells_of, sites_of};
use crate::hooks::{RebufferFault, armed};
use crate::remove_guard;
use sc_timing::{Rules, Timing, TimingKey};

/// One level of the loop.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct LevelRow {
    /// The level of the roots.
    pub level: u32,
    /// The roots of the level.
    pub roots: u64,
    /// The roots that got a new tree.
    pub rebuffered: u64,
    /// The roots whose old tree was kept.
    pub kept: u64,
    /// The buffers taken out.
    pub buffers_out: u64,
    /// The buffers put in.
    pub buffers_in: u64,
    /// The drivers that got another cell.
    pub resized: u64,
}

/// The nets and trees left out, by reason.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct RebufferSkipped {
    /// Roots driven from the clock network (`OPT0010`).
    pub clock: u64,
    /// Roots of ideal networks (`OPT0011`).
    pub ideal: u64,
    /// Roots with a fixed driver (`OPT0012`).
    pub fixed: u64,
    /// Nets with several drivers (`OPT0013`).
    pub multi_driver: u64,
    /// Roots with a three-state driver (`OPT0021`).
    pub three_state: u64,
    /// Constant nets (`OPT0022`).
    pub constant: u64,
    /// Roots with a segment in a guarded module (`OPT0023`).
    pub guarded: u64,
    /// Nets with no driver, a bidirectional terminal, or in a module the top does not reach
    /// (`OPT0028`).
    pub shape: u64,
    /// Roots whose tree has a buffer or a net that `set_dont_touch` marks (`OPT0090`).
    pub dont_touch: u64,
    /// Nets with more than one segment, or a segment with a pin of a lower module (`OPT0104`).
    pub segments: u64,
    /// Nets with an input or bidirectional port beside the driver, or an entry that is neither
    /// a driver pin nor an input port (`OPT0105`).
    pub port_entry: u64,
    /// Nets with a pin or port the timer has no vertex for (`OPT0106`).
    pub no_vertex: u64,
    /// Roots with a buffer of no width in whole sites (`OPT0107`).
    pub no_sites: u64,
    /// Roots with no leaf that has a finite required time.
    pub no_required: u64,
    /// Roots whose net has an output port that stays on it (`OPT0099`).
    pub output_port: u64,
    /// Roots whose net drives an output port of the top with no place (`OPT0101`).
    pub port_unplaced: u64,
    /// Input ports without a driving cell (`OPT0098`).
    pub port_no_drive: u64,
}

/// A root with its gain.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Gain {
    /// The root net.
    pub net: String,
    /// The gain in ps in the slack frame: the model's required time of the new tree minus that
    /// of the old tree.
    pub gain_ps: f64,
}

/// A tree above `opt.buffer.dp_sinks` leaves that was not rebuffered at its root.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct AboveRow {
    /// The root net.
    pub net: String,
    /// Its leaves.
    pub leaves: u64,
    /// The slack at the root pin in ps, `null` when it has none.
    pub slack_ps: Option<f64>,
}

/// The output of `rebuffer`.
#[derive(Clone, Debug, Default, Serialize, JsonSchema)]
pub struct RebufferOut {
    /// The roots looked at (the trees of the levels).
    pub roots: u64,
    /// The roots that got a new tree.
    pub rebuffered: u64,
    /// The roots whose old tree was kept.
    pub kept: u64,
    /// The trees with more than `opt.buffer.dp_sinks` leaves: their roots are planned with the
    /// critical sinks and clusters of the others as terminals.
    pub above_dp_sinks: u64,
    /// Of those, the roots that got a new tree.
    pub above_rebuffered: u64,
    /// The other roots left out, by reason.
    pub skipped: RebufferSkipped,
    /// The buffers taken out.
    pub buffers_out: u64,
    /// The buffers put in.
    pub buffers_in: u64,
    /// The buffers put in, by library cell.
    pub by_cell: BTreeMap<String, u64>,
    /// The drivers that got another cell with their tree.
    pub drivers_resized: u64,
    /// The first of them by net, as the name of the instance.
    pub first_resized: Option<String>,
    /// The change of the buffer area in um^2.
    pub area_delta_um2: f64,
    /// The change of the buffer width in placement sites.
    pub area_delta_sites: i64,
    /// The work units of the dynamic programs, summed.
    pub vg_work: u64,
    /// The most work units of one root.
    pub vg_work_max: u64,
    /// The roots whose recovery pass gave up at the work cap.
    pub recover_capped: u64,
    /// The roots where the area bound per gain changed the tree kept (`OPT0145`).
    pub area_bounded: u64,
    /// The roots left as they are because their slack is 0 or more (`opt.rebuffer.failing_only`,
    /// `OPT0146`).
    pub not_failing: u64,
    /// The roots by the work of their plan: bin `k` holds a work of `10^k` up to below `10^(k+1)`
    /// (the last bin everything above).
    pub work_decades: Vec<u64>,
    /// The candidate positions of the dynamic programs.
    pub vg_candidates: u64,
    /// The worst model difference `|slack - (q_root + d_drv)|` of an old tree in ps, for the
    /// record only.
    pub model_diff_worst_ps: f64,
    /// The median model difference in ps.
    pub model_diff_median_ps: f64,
    /// Roots whose tree of the timing pass the evaluation finds slower than the old tree (a lower
    /// required time at the driver input): the dynamic program took it for the best tree.
    pub timing_slower_roots: u64,
    /// The required time those roots lose, summed, in ps.
    pub timing_slower_ps: f64,
    /// The largest difference in ps between the score the dynamic program gives the tree of its
    /// timing pass and the evaluation of that tree.
    pub dp_diff_worst_ps: f64,
    /// That difference summed over the roots, in ps.
    pub dp_diff_sum_ps: f64,
    /// Roots with a leaf that is a latch (read at its level).
    pub latch_leaves: u64,
    /// Roots (not ports) whose old stage carries more than the capacitance limit of the driver
    /// (the limit of the net: the Liberty `max_capacitance` of the output pin or the constraint).
    pub over_cap_drivers: u64,
    /// The rebuilds of the timer the command's edits made (a moved output port of the top that
    /// does not keep the net of its name is one; a pin move is none).
    pub timer_rebuilds: u64,
    /// The levels, from the last to the first.
    pub levels: Vec<LevelRow>,
    /// The ten largest gains.
    pub top_gains: Vec<Gain>,
    /// The ten trees above `opt.buffer.dp_sinks` leaves with the worst slack.
    pub above: Vec<AboveRow>,
}

/// What a root is: a pin of a cell, or a top-level input port.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum RootId {
    Pin(PinId),
    Port(PortId),
}

/// Why a net gives no root or tree.
enum Why {
    Skip(Skip),
    /// The driver is the output of a tree buffer: no root of its own.
    TreeNet,
    /// The net of the root carries an output port of a module that is not the top; the net.
    OutPort(NetId),
    /// The net of the root carries an output port of the top that has no place; the net.
    PortUnplaced(NetId),
    /// The input port has no driving cell.
    PortNoDrive(PortId),
    /// A buffer or a net of the tree is `set_dont_touch`: the marked objects.
    DontTouch(Vec<(crate::Object, crate::Fix)>),
    NoRequired,
    /// The net has more than one segment, or a segment with a pin of a lower module (`OPT0104`).
    Segments,
    /// The net has an input or bidirectional port beside its driver, or its entry is neither a
    /// driver pin nor an input port (`OPT0105`).
    PortEntry,
    /// The timer has no vertex or leaf pin for a pin or port of the net (`OPT0106`).
    NoVertex,
    /// A buffer of the tree has no width in whole sites (`OPT0107`): the cell.
    NoSites(LibCellId),
    Fail(Box<Diagnostic>),
}

/// The driver of a tree.
struct RootInfo {
    id: RootId,
    vertex: VertexId,
    at: Point,
    cell: LibCellId,
    out_pin: u16,
    port: Option<u32>,
    driver: DriverIn,
}

/// A leaf as the timer has it.
struct LeafData {
    /// A pin of a cell, or an output port of the top module.
    src: Src,
    at: Point,
    cap_ff: f64,
    fanout: f64,
    max_trans: f64,
    vertex: VertexId,
}

/// A tree buffer as the timer has it.
struct BufData {
    cell: LibCellId,
    in_at: Point,
    in_cap: f64,
    out_at: Point,
    /// The width in placement sites.
    sites: u32,
    /// The transition limit of the input pin in ps.
    max_trans: f64,
    /// The `fanout_load` of the input pin.
    fanout: f64,
}

/// An input pin of a driver that may be the pin of the path: what the stage in front of it is.
struct InPin {
    vertex: VertexId,
    /// The pin on the current cell.
    lib_pin: u16,
    /// The capacitance of the pin on the current cell in fF.
    cap_ff: f64,
    /// The cell and output pin that drive the net in front, `None` for a port.
    front: Option<(LibCellId, u16)>,
    /// The other loads of the net in front.
    sides: Vec<VertexId>,
    /// The net in front, an index of the timer's nets.
    front_net: u32,
    /// The driver of that net when it is a pin of a cell, and the pins of its loads: what a
    /// change of the capacitance of this input leaves pending in the timer.
    front_edit: Option<(PinId, Vec<PinId>)>,
}

/// A cell that may stand for the driver, read in the parallel part.
struct CellIn {
    cell: LibCellId,
    out_pin: u16,
    out_at: Point,
    d_sites: f64,
    max_cap_ff: f64,
    max_fanout: f64,
    max_trans_ps: f64,
}

/// The driver of a root that may change its cell.
struct SizeIn {
    inst: InstId,
    cells: Vec<CellIn>,
    /// The inputs that can be the pin of the path; empty for a register.
    inputs: Vec<InPin>,
}

/// A root with its tree, read from the timer.
struct Prepared {
    job: crate::buffering::source::NetJob,
    root_net: NetId,
    root: RootInfo,
    walk: Walk,
    /// The output port of the top that has the name of the root net, with the driver pin.
    keep_port: Option<(PortId, PinId)>,
    leaves: Vec<LeafData>,
    bufs: Vec<BufData>,
    latch: bool,
    size: Option<SizeIn>,
}

/// What the preparation of a net reads.
struct Env<'a> {
    /// The nets and cells the constraints name.
    guard: &'a Guard,
    tm: Ready<'a>,
    ix: &'a DrcIndex<'a>,
    source: &'a Source<'a>,
    hier: &'a Hier<'a>,
    members: &'a [InstId],
    at: &'a dyn PlacementView,
    libs: &'a LibSet,
    swap_groups: &'a Sizes,
    /// The area of one core site in um^2.
    site_um2: f64,
    faults: Faults,
}

/// The test faults of the pass, read once on the thread of the command: a worker thread of the
/// maps never sees the faults armed on the caller.
#[derive(Clone, Copy, Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each test fault"
)]
struct Faults {
    dont_touch: bool,
    out_port: bool,
    no_drive: bool,
    clock: bool,
    dp_exclusive: bool,
    always_new: bool,
    max_slack: bool,
    no_charge: bool,
    side_ignored: bool,
    marked_resized: bool,
    no_cheapest: bool,
    two_outputs: bool,
    base_slack_ignored: bool,
    no_area_bound: bool,
    failing_only_off: bool,
    flat_wire: bool,
}

impl Faults {
    fn read() -> Faults {
        Faults {
            dont_touch: armed(RebufferFault::DontTouchIgnored),
            out_port: armed(RebufferFault::OutputPortDropped),
            no_drive: armed(RebufferFault::PortNoDriveMiscounted),
            clock: armed(RebufferFault::ClockNetTaken),
            dp_exclusive: armed(RebufferFault::DpSinksExclusive),
            always_new: armed(RebufferFault::AlwaysNew),
            max_slack: armed(RebufferFault::DriverMaxSlack),
            no_charge: armed(RebufferFault::NoUpstreamCharge),
            side_ignored: armed(RebufferFault::SideLoadsIgnored),
            marked_resized: armed(RebufferFault::DriverMarkedResized),
            no_cheapest: armed(RebufferFault::NoCheapest),
            two_outputs: armed(RebufferFault::TwoOutputsResized),
            base_slack_ignored: armed(RebufferFault::BaseSlackIgnored),
            no_area_bound: armed(RebufferFault::NoAreaBound),
            failing_only_off: armed(RebufferFault::FailingOnlyOff),
            flat_wire: armed(RebufferFault::FlatWire),
        }
    }
}

const SC: Scenario = Scenario(0);

fn fail_why(d: Diagnostic) -> Why {
    Why::Fail(Box::new(d))
}

/// The root of flat net `flat` with its tree, or why not. `inner`: a root driven by a tree
/// buffer is allowed (a buffer that stays and roots a small subtree).
#[allow(
    clippy::too_many_lines,
    reason = "the checks and the reads of one tree in order"
)]
fn prepare(env: &Env<'_>, flat: u32, inner: bool) -> Result<Prepared, Why> {
    let tm = env.tm;
    let d = env.source.design;
    let job = env
        .source
        .classify_with(env.ix, flat, env.faults.clock)
        .map_err(|k| match k {
            Skip::DontTouch => Why::DontTouch(env.source.touched(flat)),
            k => Why::Skip(k),
        })?;
    let [seg] = job.segs.segs.as_slice() else {
        return Err(Why::Segments);
    };
    if !seg.pins.is_empty() {
        return Err(Why::Segments);
    }
    // The ports of the net: an output port of the top is a sink like a pin; any other port
    // keeps the net as it is.
    let top_module = d.top == Some(seg.module);
    // A net that a constraint names (a `-through`, `-from` or `-to` list, `set_load` or a limit on
    // the net) keeps its ports: a load that moves to another net leaves what names the net.
    let through = tm.timer().is_shared_through(flat)
        || (!seg.ports.is_empty() && env.guard.named_nets.contains_key(&seg.net));
    let mut out_ports: Vec<PortId> = Vec::new();
    for pe in &seg.ports {
        if *d.ports.dir.get(pe.port.raw()) != PortDir::Output {
            return Err(Why::PortEntry);
        }
        if !top_module || pe.link != crate::Link::Open || through {
            return Err(Why::OutPort(seg.net));
        }
        out_ports.push(pe.port);
    }
    let inf = f64::INFINITY;
    let driver_in = |cell: LibCellId, out_pin: u16, pin: u32| DriverIn {
        cell,
        out_pin,
        pin,
        max_trans: job
            .limits
            .driver_transition
            .iter()
            .flatten()
            .map(|l| l.0)
            .fold(inf, f64::min),
        max_cap: job.limits.cap.map_or(inf, |l| l.0),
        max_fanout: job.limits.fanout.map_or(inf, |l| l.0),
    };
    let unplaced = |what: &str| {
        fail_why(Diagnostic::new(
            sc_timing::codes::PIN_UNPLACED,
            format!("{what} of a net has no place on the committed placement"),
        ))
    };
    let root = match seg.entry {
        Entry::Driver(pin) => {
            let inst = *d.pins.inst.get(pin.raw());
            if !inner && env.members.binary_search(&inst).is_ok() {
                return Err(Why::TreeNet);
            }
            let lp = tm.leaf_pin(SC, pin, env.at).ok_or(Why::NoVertex)?;
            let at = lp.at.ok_or_else(|| unplaced("the driver pin"))?;
            RootInfo {
                id: RootId::Pin(pin),
                vertex: VertexId(lp.vertex),
                at,
                cell: lp.cell,
                out_pin: lp.lib_pin,
                port: None,
                driver: driver_in(lp.cell, lp.lib_pin, lp.vertex),
            }
        }
        Entry::TopPort(port) => {
            let (cell, out_pin) =
                tm.timer()
                    .port_driving_cell(port)
                    .ok_or(if env.faults.no_drive {
                        Why::NoVertex
                    } else {
                        Why::PortNoDrive(port)
                    })?;
            let at = tm
                .top_port(port, env.at)
                .and_then(|p| p.0)
                .ok_or_else(|| unplaced("the input port"))?;
            let v = tm.timer().port_vertex(port).ok_or(Why::NoVertex)?;
            RootInfo {
                id: RootId::Port(port),
                vertex: VertexId(v),
                at,
                cell,
                out_pin,
                port: Some(port.raw()),
                driver: driver_in(cell, out_pin, sc_buffer::NO_DRIVER),
            }
        }
        _ => return Err(Why::PortEntry),
    };
    let root_net = seg.net;
    let w = walk(env.hier, env.members, root_net);
    // A member buffer or a net of the tree that is marked keeps the whole tree as it is.
    let dt = env.source.dont_touch;
    if !dt.is_empty() {
        let hits: Vec<(crate::Object, crate::Fix)> = w
            .bufs
            .iter()
            .filter(|&&b| dt.inst(b))
            .map(|&b| (crate::Object::Inst(b), crate::Fix::Remove))
            .chain(
                w.nets
                    .iter()
                    .filter(|&&n| dt.net(n))
                    .map(|&n| (crate::Object::Net(n), crate::Fix::Buffer)),
            )
            .collect();
        if !hits.is_empty() && !env.faults.dont_touch {
            return Err(Why::DontTouch(hits));
        }
    }
    // The transition limits of the sinks of every net of the tree.
    let mut limit: HashMap<u32, f64> = HashMap::new();
    for l in &job.limits.sinks {
        if let Some(m) = l.min_transition() {
            limit.insert(l.src_pin, m);
        }
    }
    for &n in w.nets.iter().skip(1) {
        let nl = tm
            .timer()
            .flat_net(n)
            .and_then(|f| tm.net_limits(env.ix, f));
        for l in nl.iter().flat_map(|nl| nl.sinks.iter()) {
            if let Some(m) = l.min_transition() {
                limit.insert(l.src_pin, m);
            }
        }
    }
    let mut leaves = Vec::with_capacity(w.leaves.len());
    let mut latch = false;
    for &p in &w.leaves {
        let lp = tm.leaf_pin(SC, p, env.at).ok_or(Why::NoVertex)?;
        let at = lp.at.ok_or_else(|| unplaced("a sink pin"))?;
        latch |= env
            .libs
            .master(lp.cell)
            .seq
            .as_ref()
            .is_some_and(|s| s.kind == sc_db::library::SeqKind::Latch);
        leaves.push(LeafData {
            src: Src::Pin(p),
            at,
            cap_ff: lp.cap_ff,
            fanout: lp.fanout_load.unwrap_or(1.0),
            max_trans: limit.get(&p.raw()).copied().unwrap_or(inf),
            vertex: VertexId(lp.vertex),
        });
    }
    // The output ports follow the pins, as sinks of the root stage.
    let port_base = tm.timer().pin_base().unwrap_or(u32::MAX);
    for &q in &out_ports {
        if env.faults.out_port {
            break;
        }
        let (at, load) = tm.top_port(q, env.at).ok_or(Why::NoVertex)?;
        let at = at.ok_or(Why::PortUnplaced(root_net))?;
        let v = tm.timer().port_vertex(q).ok_or(Why::NoVertex)?;
        leaves.push(LeafData {
            src: Src::Port(q),
            at,
            cap_ff: load,
            fanout: 1.0,
            max_trans: limit
                .get(&port_base.saturating_add(q.raw()))
                .copied()
                .unwrap_or(inf),
            vertex: VertexId(v),
        });
    }
    let mut bufs = Vec::with_capacity(w.bufs.len());
    for (&i, &o) in w.bufs_in.iter().zip(&w.bufs_out) {
        let a = tm.leaf_pin(SC, i, env.at).ok_or(Why::NoVertex)?;
        let z = tm.leaf_pin(SC, o, env.at).ok_or(Why::NoVertex)?;
        let sites = sites_of(env.libs, a.cell).ok_or(Why::NoSites(a.cell))?;
        bufs.push(BufData {
            cell: a.cell,
            sites,
            in_at: a.at.ok_or_else(|| unplaced("a buffer input"))?,
            in_cap: a.cap_ff,
            out_at: z.at.ok_or_else(|| unplaced("a buffer output"))?,
            max_trans: limit.get(&i.raw()).copied().unwrap_or(inf),
            fanout: a.fanout_load.unwrap_or(1.0),
        });
    }
    let size = size_in(env, &job, &root);
    let keep_port = match root.id {
        RootId::Pin(driver) => {
            let net = d.net_name(root_net);
            out_ports
                .iter()
                .copied()
                .find(|&q| {
                    let (name, alt) = d.port_names(q.raw());
                    name == net || alt.is_some_and(|a| a == net)
                })
                .map(|q| (q, driver))
        }
        RootId::Port(_) => None,
    };
    Ok(Prepared {
        job,
        root_net,
        root,
        walk: w,
        keep_port,
        leaves,
        bufs,
        latch,
        size,
    })
}

/// The capacitance of the pin `name` of `m` in fF, the larger edge as the timer reads it; NaN
/// for a cell with no such pin.
fn pin_cap(m: &sc_db::library::Master, name: &str) -> f64 {
    m.pins
        .iter()
        .find(|p| p.name == name)
        .map_or(f64::NAN, |p| {
            p.rise_cap_ff
                .unwrap_or(p.cap_ff)
                .max(p.fall_cap_ff.unwrap_or(p.cap_ff))
        })
}

/// The inputs of the driver `inst` of cell `cur` that have a net with a vertex of the timer, each
/// with what the stage in front of it is.
fn input_pins(env: &Env<'_>, inst: InstId, cur: &sc_db::library::Master) -> Option<Vec<InPin>> {
    let d = env.source.design;
    let mut inputs: Vec<InPin> = Vec::new();
    for p in d.pins_of(inst) {
        if env.hier.pin_drives(d, p) != Some(false) {
            continue;
        }
        let Some(lp) = env.tm.leaf_pin(SC, p, env.at) else {
            continue;
        };
        let Some(flat) = env.tm.timer().vertex_net(VertexId(lp.vertex)) else {
            continue;
        };
        let Some(nl) = env.tm.net_limits(env.ix, flat) else {
            continue;
        };
        let sides = nl
            .sinks
            .iter()
            .map(|s| s.vertex)
            .filter(|&v| v.0 != lp.vertex)
            .collect();
        let front_edit = env.tm.timer().vertex_pin(nl.driver).map(|d| {
            let loads = nl
                .sinks
                .iter()
                .filter_map(|s| env.tm.timer().vertex_pin(s.vertex))
                .collect();
            (d, loads)
        });
        inputs.push(InPin {
            front_net: flat,
            front_edit,
            vertex: VertexId(lp.vertex),
            lib_pin: lp.lib_pin,
            cap_ff: pin_cap(cur, &cur.pins.get(usize::from(lp.lib_pin))?.name),
            front: env.tm.timer().vertex_cell_pin(nl.driver),
            sides,
        });
    }
    Some(inputs)
}

/// The cells that may stand for the driver of `root` and the inputs that may be the pin of its
/// path, `None` for a root that keeps its cell: a port, a driver that `set_dont_touch` marks, a
/// driver that is no cell of the library, or a cell with no other size.
fn size_in(
    env: &Env<'_>,
    job: &crate::buffering::source::NetJob,
    root: &RootInfo,
) -> Option<SizeIn> {
    let RootId::Pin(pin) = root.id else {
        return None;
    };
    let d = env.source.design;
    let inst = *d.pins.inst.get(pin.raw());
    if env.source.dont_touch.inst(inst) && !env.faults.marked_resized {
        return None;
    }
    if !matches!(*d.insts.master.get(inst.raw()), sc_db::MasterRef::LibCell(c) if c == root.cell) {
        return None;
    }
    // A cell that drives two nets is a root twice, with two plans for one resize: it keeps its
    // cell (a resize changes the stage of both outputs).
    let outputs = d
        .pins_of(inst)
        .into_iter()
        .filter(|&p| env.hier.pin_drives(d, p) == Some(true) && d.pins.net.get(p.raw()).is_some())
        .count();
    if outputs > 1 && !env.faults.two_outputs {
        return None;
    }
    let libs = env.libs;
    let place = env.at.inst_place(inst)?;
    let cur = libs.master(root.cell);
    let cur_area = cur.area_um2?;
    if !(env.site_um2.is_finite() && env.site_um2 > 0.0) {
        return None;
    }
    let out_name = &cur.pins.get(usize::from(root.out_pin))?.name;
    let mut cells: Vec<CellIn> = Vec::new();
    for c in swappable(libs, env.swap_groups, root.cell) {
        if c == root.cell {
            continue;
        }
        let m = libs.master(c);
        let Some(area) = m.area_um2 else { continue };
        let Some(op) = m
            .pins
            .iter()
            .position(|p| &p.name == out_name)
            .and_then(|i| u16::try_from(i).ok())
        else {
            continue;
        };
        let l = env.tm.driver_limits(&job.limits, c, op);
        cells.push(CellIn {
            cell: c,
            out_pin: op,
            out_at: sc_timing::stage::pin_at(m, usize::from(op), place.at, place.orient)
                .unwrap_or(root.at),
            d_sites: (area - cur_area) / env.site_um2,
            max_cap_ff: l.max_cap.unwrap_or(f64::INFINITY),
            max_fanout: l.max_fanout.unwrap_or(f64::INFINITY),
            max_trans_ps: l.max_transition.unwrap_or(f64::INFINITY),
        });
    }
    if cells.is_empty() {
        return None;
    }
    cells.sort_by(|a, b| a.d_sites.total_cmp(&b.d_sites));
    let inputs = if cur.seq.is_none() {
        input_pins(env, inst, cur)?
    } else {
        Vec::new()
    };
    Some(SizeIn {
        inst,
        cells,
        inputs,
    })
}

/// Of the resizes of one level that grow the input of a cell on one net in front, the first in
/// net order stays and the others keep their cell and their tree: each plan saw only its own
/// growth, so two together would slow the net in front by more than either was checked for.
fn drop_sibling_growth(planned: &mut [Planned]) {
    let mut order: Vec<usize> = (0..planned.len()).collect();
    order.sort_by_key(|&i| planned[i].plan.root_net);
    let mut grown: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
    for i in order {
        let pl = &mut planned[i].plan;
        if let (Some(_), Some((net, g))) = (pl.driver, pl.front_growth)
            && g > 0.0
            && !grown.insert(net)
        {
            pl.keep_old();
        }
    }
}

/// The flat net of a root, `None` when the root is no longer a vertex of the graph.
fn flat_of(tm: &sc_timing::Timer, id: RootId) -> Option<u32> {
    let v = match id {
        RootId::Pin(p) => tm.pin_vertex(p)?,
        RootId::Port(p) => VertexId(tm.port_vertex(p)?),
    };
    tm.vertex_net(v)
}

/// The hops of the fan-out past the sinks of an edited net that the partial update of the timer
/// brings up to date (`Timer::bring_partial`): the cell each sink drives, its output net and the
/// cell after it, so the arcs that read the new slews of the sinks are computed. Ours, measured
/// on `ibex.minimal` and `serial_link.default`: the leaf required times differ from those of an
/// exact update by at most 69 ps (99th percentile 18 ps, median 0) at 3 and no less at 5, against
/// 194 ps at 1 and 1116 ps at none.
const PARTIAL_BEYOND: u32 = 3;

/// The level of a root.
fn level_of(tm: &sc_timing::Timer, id: RootId) -> Option<u32> {
    let v = match id {
        RootId::Pin(p) => tm.pin_vertex(p)?,
        RootId::Port(p) => VertexId(tm.port_vertex(p)?),
    };
    tm.graph().vlevel.get(v.0 as usize).copied()
}

/// The result of the look at one net of the graph at the start.
enum Seed {
    /// Not a root, or a root that is skipped.
    None(Option<Why>),
    /// The roots (one, or the small subtrees of a large tree), and the large tree.
    Roots {
        roots: Vec<(u32, RootId)>,
        above: Option<(RootId, u64, VertexId)>,
    },
}

/// What a level reads from the timer for a root.
struct Times {
    slack_old: f64,
    q: Vec<f64>,
    /// The input of the driver the path comes through (an index of `SizeIn::inputs`) with the
    /// stored slacks of the other loads of the net in front; `None` for a register, a port in
    /// front, or an input with no arrival.
    front: Option<(usize, Vec<f64>)>,
}

/// The path input of a driver and the slacks of the other loads in front of it: the input with
/// the latest arrival, as read from the stored values (serial: the timer is read with `&mut`).
fn read_front(
    tm: &mut sc_timing::Timer,
    sz: &SizeIn,
) -> Result<Option<(usize, Vec<f64>)>, Diagnostic> {
    let mut best: Option<(usize, f64)> = None;
    for (k, i) in sz.inputs.iter().enumerate() {
        let mut at = f64::NEG_INFINITY;
        for (_, a) in tm.arrival_stored(i.vertex, SC)? {
            for rf in Rf::ALL {
                let v = a[El::Late.idx()][rf.idx()];
                if v.is_finite() {
                    at = at.max(v);
                }
            }
        }
        if at.is_finite() && best.is_none_or(|(_, b)| at > b) {
            best = Some((k, at));
        }
    }
    let Some((k, _)) = best else {
        return Ok(None);
    };
    if sz.inputs[k].front.is_none() {
        return Ok(None);
    }
    let mut sides = Vec::new();
    for &v in &sz.inputs[k].sides {
        if let Some(sl) = tm.slack_stored(v, SC, El::Late)? {
            let m = sl[0].min(sl[1]);
            if m.is_finite() {
                sides.push(m);
            }
        }
    }
    Ok(Some((k, sides)))
}

/// The slack and the required times of the leaves in the frame of the arrival at the root
/// (serial: the timer is read with `&mut`). `None` when the root has no slack or no leaf has a
/// finite required time.
fn read_times(tm: &mut sc_timing::Timer, p: &Prepared) -> Result<Option<Times>, Diagnostic> {
    let Some(sl) = tm.slack_stored(p.root.vertex, SC, El::Late)? else {
        return Ok(None);
    };
    let slack_old = sl[0].min(sl[1]);
    if !slack_old.is_finite() {
        return Ok(None);
    }
    let arr = tm.arrival_stored(p.root.vertex, SC)?;
    let mut q = Vec::with_capacity(p.leaves.len());
    let mut any = false;
    for l in &p.leaves {
        let req = tm.required_stored(l.vertex, SC)?;
        let mut best = f64::INFINITY;
        for (tag, a) in &arr {
            for rf in Rf::ALL {
                let at = a[El::Late.idx()][rf.idx()];
                if !at.is_finite() {
                    continue;
                }
                // The tag of the root path at the leaf.
                let Some(lt) = tm.step_tag(SC, *tag, l.vertex, rf) else {
                    continue;
                };
                if let Some((_, r)) = req.iter().find(|(t, _)| *t == lt) {
                    let rt = r[El::Late.idx()][rf.idx()];
                    if rt.is_finite() {
                        best = best.min(rt - at);
                    }
                }
            }
        }
        if best.is_finite() {
            any = true;
            q.push(best);
        } else {
            q.push(Q_FREE);
        }
    }
    if !any {
        return Ok(None);
    }
    let front = match &p.size {
        Some(sz) if !sz.inputs.is_empty() => read_front(tm, sz)?,
        _ => None,
    };
    Ok(Some(Times {
        slack_old,
        q,
        front,
    }))
}

/// What the plans of a command read besides the timer.
struct Setup {
    bufs: Vec<Buf>,
    widths: Vec<u32>,
    fast: Vec<usize>,
    knobs: BuildKnobs,
    slew_ps: f64,
    isolate: bool,
    faults: Faults,
    /// The area bound per gain in ps per site, 0 for none, and the unit buffer it was read
    /// from (name, width in sites, delay in ps).
    per_site_ps: f64,
    unit: Option<(String, u32, f64)>,
    /// Only the roots with a slack below 0 are planned.
    failing_only: bool,
}

impl Setup {
    /// The buffers the dynamic program may use on a net with the generic limits `g`.
    fn cells(&self, tm: &sc_timing::drc::DrcReady<'_>, g: &GenericLimits) -> Vec<BufferCell> {
        cells_of(tm, g, &self.bufs, &self.widths, Some(&self.fast))
    }
}

/// The unit of the area bound per gain: the narrowest buffer of `all` with a width in sites
/// (ties to the smaller area, then the list order) and its stage delay in ps, the worse edge,
/// driving ten times its own input capacitance at the input slew `slew_ps`, the load of the
/// characterisation of the buffers of the published resizer (`findBufferTargetSlews`). `None`
/// without such a buffer or with a delay that is not positive.
fn unit_buffer(
    model: &dyn StageModel,
    all: &[BufferCell],
    slew_ps: f64,
) -> Result<Option<(String, u32, f64)>, Diagnostic> {
    let Some(b) = all.iter().filter(|b| b.width_sites > 0).min_by(|a, b| {
        a.width_sites
            .cmp(&b.width_sites)
            .then(a.area_um2.total_cmp(&b.area_um2))
    }) else {
        return Ok(None);
    };
    let out = b.out_at(Point { x: 0, y: 0 });
    let sink = [StageSink {
        at: out,
        cap_ff: 10.0 * b.in_cap_ff,
        pin: None,
    }];
    let d = model.stage_detail(b.cell, out, &sink, slew_ps)?;
    let delay = d.delay_ps.iter().copied().fold(0.0_f64, f64::max);
    Ok((delay > 0.0 && delay.is_finite()).then(|| (b.name.clone(), b.width_sites, delay)))
}

/// The output ports of the top on the root net, as sinks of its stage: the leaves after those of
/// the walk.
fn port_sinks(p: &Prepared) -> impl Iterator<Item = SinkRef> {
    (p.walk.leaves.len()..p.leaves.len())
        .map(|i| SinkRef::Leaf(u32::try_from(i).unwrap_or(u32::MAX)))
}

/// The tree of stages of the old tree.
fn old_tree(p: &Prepared, q: &[f64]) -> StageTree {
    let sink_of = |k: SinkRef| match k {
        SinkRef::Leaf(i) => {
            let l = &p.leaves[i as usize];
            TreeSink {
                at: l.at,
                cap_ff: l.cap_ff,
                load: Load::Leaf {
                    q_ps: q[i as usize],
                },
            }
        }
        SinkRef::Buf(j) => {
            let b = &p.bufs[j as usize];
            TreeSink {
                at: b.in_at,
                cap_ff: b.in_cap,
                load: Load::Buf(j),
            }
        }
    };
    StageTree {
        root: RootStage {
            cell: p.root.cell,
            out_pin: p.root.out_pin,
            driver: p.root.vertex.0,
            port: p.root.port,
            at: p.root.at,
            sinks: p.walk.stages[0]
                .iter()
                .copied()
                .chain(port_sinks(p))
                .map(sink_of)
                .collect(),
        },
        bufs: p
            .bufs
            .iter()
            .enumerate()
            .map(|(j, b)| BufStage {
                cell: b.cell,
                out_at: b.out_at,
                sites: b.sites,
                sinks: p.walk.stages[j + 1].iter().map(|&k| sink_of(k)).collect(),
            })
            .collect(),
    }
}

/// What a plan carries back besides itself.
struct Planned {
    plan: NetPlan,
    slack_old: f64,
    over_cap: bool,
    latch: bool,
}

/// Rebuffers every net on the committed placement (the body of the pass `rebuffer`).
///
/// `name` is how the run names itself in its notes: `optimize` for the phase of that command,
/// `rebuffer` for `pass.run`. The note of the first scenario is the caller's: a phase that
/// rebuffers in its rounds would repeat it.
///
/// # Errors
/// The codes of the pass; a failed run takes back every commit it made.
pub fn run(
    ctx: &mut Cx<'_>,
    name: &str,
    failing_only: bool,
    area_bound: Option<f64>,
) -> Result<RebufferOut, Diagnostic> {
    let fail_after = armed(RebufferFault::FailAfterSecondLevel).then_some(2);
    run_with(ctx, name, fail_after, failing_only, area_bound)
}

fn run_with(
    ctx: &mut Cx<'_>,
    name: &str,
    fail_after: Option<u32>,
    failing_only: bool,
    area_bound: Option<f64>,
) -> Result<RebufferOut, Diagnostic> {
    let mut an = sc_kernel::take(ctx.env);
    let mut commits = 0_u32;
    let r = match body(
        ctx,
        name,
        &mut an,
        &mut commits,
        fail_after,
        failing_only,
        area_bound,
    ) {
        Ok(o) => Ok(o),
        Err(e) => Err(crate::buffering::undo_commits(&mut *ctx, commits, e)),
    };
    sc_kernel::put_back(ctx.env, an, r)
}

#[allow(clippy::too_many_lines, reason = "the steps of the command in order")]
fn body(
    ctx: &mut Cx<'_>,
    name: &str,
    an: &mut sc_kernel::Analyses,
    commits: &mut u32,
    fail_after: Option<u32>,
    failing_only: bool,
    area_bound: Option<f64>,
) -> Result<RebufferOut, Diagnostic> {
    let ok = OptKnobs::from_values(&ctx.env.knobs)?;
    let bk = OptBufferKnobs::from_values(&ctx.env.knobs)?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let hk = HfnKnobs::from_values(&ctx.env.knobs)?;
    let map_gain = sc_synth::MapKnobs::from_values(&ctx.env.knobs)?.gain;
    let tk2 = tk.for_drc(true);
    let mut out = RebufferOut::default();
    let snap0 = ctx.db.snapshot();
    let Some(libs) = snap0.design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let marks = sc_timing::ctx::dont_touch_marks_in(ctx)?;
    let mut blocked = crate::Blocked::default();
    let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
        Ok(d) => d,
        Err(diags) => {
            return Err(sc_kernel::ctx::fail_in(
                ctx.env,
                diags,
                "reading synth.dont_use",
            ));
        }
    };
    let ids = match usable_buffers(libs, &ok.buffers, &dont_use) {
        Ok(ids) => ids,
        Err(diags) => {
            return Err(sc_kernel::ctx::fail_in(
                ctx.env,
                diags,
                "choosing the buffers",
            ));
        }
    };
    // The removable buffers, the keep set and the members of the trees.
    let hier0 = Hier::new(&snap0.design, libs)?;
    let set = crate::remove::candidates_of(&snap0, Scope::All(&Guard::default()))?;
    let guard = remove_guard::guard(&mut *ctx, &snap0, libs, &set)?;
    let routed = remove::routed_nets(&snap0.design);
    let members = remove::tree_members(&hier0, &routed, &guard, &set);
    drop(set);
    let mut hs = an.lease::<HierState>(ctx.db, ctx.env, (), false)?;
    hs.keep(hier0, snap0.epoch);
    let modules: Vec<ModuleId> = (0..snap0.design.modules.len()).map(ModuleId::new).collect();
    let mut names = Names::scan(&snap0.design, &modules);
    let fallback = (ok.max_fanout > 0).then(|| {
        #[allow(clippy::cast_precision_loss, reason = "a limit")]
        let v = ok.max_fanout as f64;
        v
    });
    let cfg = Rules {
        fanout_fallback: fallback,
        margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
    };
    let mut timers = an.lease::<Timing>(
        ctx.db,
        ctx.env,
        (),
        TimingKey {
            tk: tk2.clone(),
            wk: wk.clone(),
            bound: u32::try_from(hk.threshold).unwrap_or(u32::MAX),
            per_call: false,
            self_check: sc_kernel::self_check_requested(&ctx.env.knobs)?,
            unit: None,
        },
    )?;
    let dp_sinks = u32::try_from(bk.dp_sinks).unwrap_or(u32::MAX);
    // The cells that may stand for a driver (`synth.dont_use` leaves some out) and the area of
    // one site, which turns an area difference into the unit of the tree widths.
    let swap_groups = Sizes::new(libs, |n| dont_use.matches(n));
    let site_um2 = crate::engine::read::site_area(libs, "").unwrap_or(f64::NAN);

    // The setup and the roots, from the timer on the placement as it is.
    let timing = ctx.env.live.phase("timing");
    let committed = DesignPlacement::of(ctx.db.id(), &snap0);
    let (tm_view, notes) = timers.placed(ctx.db, &committed, cfg, &ctx.env.job)?;
    let tm = tm_view.timer();
    let rebuilds_at_start = tm.incr_stats().rebuilds;
    for n in notes {
        ctx.env.emit(n);
    }
    drop(timing);
    let setup;
    let mut roots: Vec<(u32, RootId)> = Vec::new();
    let mut above: Vec<(RootId, u64, VertexId)> = Vec::new();
    // The first name of the reasons that note one (`OPT0098`, `OPT0099`, `OPT0107`).
    let mut first: BTreeMap<&'static str, String> = BTreeMap::new();
    {
        let g = Ready::guard(tm, &ctx.env.job)?;
        let tmr = Ready::of(&g);
        let (bufs, notes) = buffer_list(tmr.timer(), libs, &ids);
        for n in notes {
            ctx.env.emit(n);
        }
        if bufs.is_empty() {
            return Err(Diagnostic::new(
                crate::codes::NO_BUFFER,
                "no usable buffer has the pins and the timing arc of a buffer for the timer",
            ));
        }
        // The cost of a buffer is its width in sites; a cell without one is left out.
        let (kept, wnotes) = site_widths(libs, &bufs.iter().map(|b| b.cell).collect::<Vec<_>>());
        for n in wnotes {
            debug_assert_eq!(n.code(), SKIP_BUFFER_SITES);
            ctx.env.emit(n);
        }
        let bufs: Vec<Buf> = bufs
            .into_iter()
            .filter(|b| kept.iter().any(|k| k.0 == b.cell))
            .collect();
        if bufs.is_empty() {
            return Err(Diagnostic::new(
                crate::codes::NO_BUFFER,
                "no usable buffer has a width of a whole number of sites",
            ));
        }
        let widths: Vec<u32> = bufs
            .iter()
            .map(|b| kept.iter().find(|k| k.0 == b.cell).map_or(0, |k| k.1))
            .collect();
        let inputs = tmr.driver_inputs();
        let model = tmr
            .timer()
            .placed_stage(SC, StageWire::of(!tmr.has_wire_model()), &inputs)?;
        // The buffer list and the candidate step are those of the library under its own limits,
        // once per command (ours: the limits of a net do not change which buffer outmatches).
        let none = GenericLimits {
            cap: None,
            fanout: None,
            transition: None,
        };
        let all = cells_of(&tmr, &none, &bufs, &widths, None);
        let fast = fast_buffers(&model, &all, bk.limit_share)?;
        let fast_cells: Vec<BufferCell> = fast.iter().map(|&i| all[i].clone()).collect();
        let mut knobs = BuildKnobs {
            share: bk.limit_share,
            gain: if ok.fanout_gain > 0.0 {
                ok.fanout_gain
            } else {
                map_gain
            },
            max_fanout: if ok.max_fanout > 0 {
                #[allow(clippy::cast_precision_loss, reason = "a limit")]
                let v = ok.max_fanout as f64;
                v
            } else {
                f64::INFINITY
            },
            logical: false,
            steiner: steiner_knobs(&tk),
            full: true,
            critical_slack: ok.critical_slack,
            vg: true,
            dp_sinks: usize::try_from(bk.dp_sinks).unwrap_or(usize::MAX),
            punch: false,
            curve_terms: usize::try_from(bk.curve_terms).unwrap_or(usize::MAX),
            step_dbu: step_dbu(bk.dp_step_um, tmr.dbu_per_um()),
            segments: bk.dp_segments,
        };
        if knobs.segments > 0
            && knobs.step_dbu > 0
            && let Some(l) = critical_len(&model, &fast_cells, knobs.share)?
        {
            knobs.step_dbu = knobs.step_dbu.max(l / knobs.segments);
        }
        let rk = crate::OptRebufferKnobs::from_values(&ctx.env.knobs)?;
        let faults = Faults::read();
        let slew_ps = target_slew(&model, &fast_cells)?;
        let bound = area_bound.unwrap_or(rk.area_bound);
        let unit = if bound > 0.0 && !faults.no_area_bound {
            unit_buffer(&model, &all, slew_ps)?
        } else {
            None
        };
        let per_site_ps = unit
            .as_ref()
            .map_or(0.0, |(_, w, d)| bound * d / f64::from(*w));
        setup = Setup {
            bufs,
            widths,
            fast,
            knobs,
            slew_ps,
            isolate: rk.isolate && !armed(RebufferFault::IsolateOff),
            per_site_ps,
            unit,
            failing_only: (rk.failing_only || failing_only) && !faults.failing_only_off,
            faults,
        };
        // The roots: every net of the graph that is no tree net.
        let _classify = ctx.env.live.phase("classify");
        let ix = tmr.drc_index();
        let h = hier_of(&mut hs, &snap0, libs)?;
        let source = Source {
            timer: tmr,
            at: &committed,
            hier: &h,
            design: &snap0.design,
            libs,
            logical: false,
            slacks: &[],
            untimed: super::source::Untimed::default(),
            crit_slacks: &[],
            root_stage: false,
            keep_through: true,
            movable_ports: true,
            dont_touch: &marks,
        };
        let env = Env {
            guard: &guard,
            tm: tmr,
            ix: &ix,
            source: &source,
            hier: &h,
            members: &members,
            at: &committed,
            libs,
            swap_groups: &swap_groups,
            site_um2,
            faults: setup.faults,
        };
        let nets: Vec<u32> = (0..tmr.net_count()).collect();
        let seeds = try_map_costed(
            &nets,
            |&n| tmr.net_sinks(n) as u64,
            |_, &n| Ok(seed(&env, n, dp_sinks, setup.isolate)),
        )?;
        for s in seeds {
            match s {
                Seed::Roots { roots: r, above: a } => {
                    roots.extend(r);
                    above.extend(a);
                }
                Seed::None(Some(w)) => {
                    skip_or_fail(&mut out, &mut first, &mut blocked, &snap0.design, w)?;
                }
                Seed::None(None) => {}
            }
        }
        hs.keep(h, snap0.epoch);
    }
    out.above_dp_sinks = above.len() as u64;
    let above_ids: std::collections::BTreeSet<RootId> = above.iter().map(|a| a.0).collect();
    roots.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    roots.dedup();
    // The ten worst large trees by slack at their root.
    {
        let mut rows: Vec<AboveRow> = Vec::new();
        let d = &snap0.design;
        for (id, leaves, v) in &above {
            let tmm = timers
                .placed(ctx.db, &committed, cfg, &ctx.env.job)?
                .0
                .timer();
            let slack = tmm
                .slack(*v, SC, El::Late)?
                .map(|s| s[0].min(s[1]))
                .filter(|s| s.is_finite());
            let name = match id {
                RootId::Pin(p) => d
                    .pins
                    .net
                    .get(p.raw())
                    .map(|n| net_name(d, n))
                    .unwrap_or_default(),
                RootId::Port(_) => String::new(),
            };
            rows.push(AboveRow {
                net: name,
                leaves: *leaves,
                slack_ps: slack,
            });
        }
        rows.sort_by(|a, b| {
            a.slack_ps
                .unwrap_or(f64::INFINITY)
                .total_cmp(&b.slack_ps.unwrap_or(f64::INFINITY))
                .then(b.leaves.cmp(&a.leaves))
                .then(a.net.cmp(&b.net))
        });
        rows.truncate(10);
        out.above = rows;
    }
    out.roots = roots.len() as u64;

    // The level loop.
    let mut dead: Vec<NetId> = Vec::new();
    let mut gains: Vec<(f64, String)> = Vec::new();
    let mut diffs: Vec<f64> = Vec::new();
    let mut edited_levels = 0_u32;
    // The roots the last level edited and the pins of their leaves, by name: a sync can number
    // the vertices of the graph again. The forward frontier is brought up to date between them
    // only (`Timer::bring_partial`).
    let mut edited_roots: Vec<RootId> = Vec::new();
    let mut edited_leaves: Vec<Src> = Vec::new();
    let mut at = 0;
    while at < roots.len() {
        let level = roots[at].0;
        let end = roots[at..]
            .iter()
            .position(|r| r.0 != level)
            .map_or(roots.len(), |k| at + k);
        let ids_of: Vec<RootId> = roots[at..end].iter().map(|r| r.1).collect();
        at = end;
        let mut row = LevelRow {
            level,
            roots: ids_of.len() as u64,
            ..LevelRow::default()
        };
        let snap = ctx.db.snapshot();
        let committed = DesignPlacement::of(ctx.db.id(), &snap);
        let read = ctx.env.live.phase("read");
        let tm = timers
            .placed(ctx.db, &committed, cfg, &ctx.env.job)?
            .0
            .timer();
        // The values this level reads: the stages the last level edited and the required times
        // down to the roots of this one; what lies downstream keeps the slews it had.
        let lo = ids_of
            .iter()
            .filter_map(|&id| level_of(tm, id))
            .min()
            .unwrap_or(0);
        let starts: Vec<VertexId> = edited_roots
            .iter()
            .filter_map(|&id| match id {
                RootId::Pin(p) => tm.pin_vertex(p),
                RootId::Port(p) => tm.port_vertex(p).map(VertexId),
            })
            .collect();
        let stops: Vec<VertexId> = edited_leaves
            .iter()
            .filter_map(|&k| match k {
                Src::Pin(p) => tm.pin_vertex(p),
                Src::Port(q) => tm.port_vertex(q).map(VertexId),
                Src::Buf(_) | Src::Outer => None,
            })
            .collect();
        tm.bring_partial(
            &starts,
            &stops,
            PARTIAL_BEYOND,
            lo,
            &Timing::meter(&ctx.env.job),
        )?;
        // 1. The trees of the roots, in parallel.
        let hier = hs.get(snap.epoch, &snap.design, libs)?;
        let prepared: Vec<Result<Prepared, Why>> = {
            let g = Ready::guard(tm, &ctx.env.job)?;
            let tmr = Ready::of(&g);
            let ix = tmr.drc_index();
            let source = Source {
                timer: tmr,
                at: &committed,
                hier: &hier,
                design: &snap.design,
                libs,
                logical: false,
                slacks: &[],
                untimed: super::source::Untimed::default(),
                crit_slacks: &[],
                root_stage: false,
                keep_through: true,
                movable_ports: true,
                dont_touch: &marks,
            };
            let env = Env {
                guard: &guard,
                tm: tmr,
                ix: &ix,
                source: &source,
                hier: &hier,
                members: &members,
                at: &committed,
                libs,
                swap_groups: &swap_groups,
                site_um2,
                faults: setup.faults,
            };
            try_map_costed(
                &ids_of,
                |_| 1,
                |_, &id| {
                    Ok(match flat_of(tmr.timer(), id) {
                        Some(f) => prepare(&env, f, matches!(id, RootId::Pin(_))),
                        None => Err(Why::NoVertex),
                    })
                },
            )?
        };
        // 2. The times, serially.
        let mut work: Vec<(Prepared, Times)> = Vec::new();
        for p in prepared {
            match p {
                Ok(p) => match read_times(tm, &p)? {
                    Some(t) if setup.failing_only && t.slack_old >= 0.0 => {
                        out.not_failing += 1;
                    }
                    Some(t) => work.push((p, t)),
                    None => count_skip(
                        &mut out,
                        &mut first,
                        &mut blocked,
                        &snap.design,
                        &Why::NoRequired,
                    ),
                },
                Err(w) => skip_or_fail(&mut out, &mut first, &mut blocked, &snap.design, w)?,
            }
        }
        drop(read);
        // 3. The plans, in parallel, largest first.
        let plan_phase = ctx.env.live.phase("plan");
        let mut planned: Vec<Planned> = {
            let g = Ready::guard(tm, &ctx.env.job)?;
            let tmr = Ready::of(&g);
            let inputs = tmr.driver_inputs();
            let model = tmr
                .timer()
                .placed_stage(SC, StageWire::of(!tmr.has_wire_model()), &inputs)?
                .with_ranking();
            // The dynamic program asks this model for the wire of a net: the rate the timer
            // gives a net of that length and those pins.
            let model = if setup.faults.flat_wire {
                model.with_flat_wire()
            } else {
                model
            };
            let strip = Strip {
                hier: &hier,
                routed: &routed,
                guard: &guard,
            };
            try_map_costed(
                &work,
                |(p, _)| (p.leaves.len() * setup.fast.len().max(1)) as u64,
                |_, (p, t)| {
                    let cells = setup.cells(&tmr, &p.job.limits.generic);
                    let leaves: Vec<Term> = p
                        .leaves
                        .iter()
                        .zip(&t.q)
                        .map(|(l, &q)| Term {
                            src: l.src,
                            at: l.at,
                            cap_ff: l.cap_ff,
                            fanout: l.fanout,
                            max_trans: l.max_trans,
                            q_ps: q,
                            timed: true,
                            pts: None,
                        })
                        .collect();
                    let old = old_tree(p, &t.q);
                    let old_limits: Vec<SinkLimit> = p.walk.stages[0]
                        .iter()
                        .copied()
                        .chain(port_sinks(p))
                        .map(|k| match k {
                            SinkRef::Leaf(i) => SinkLimit {
                                max_trans: p.leaves[i as usize].max_trans,
                                fanout: p.leaves[i as usize].fanout,
                            },
                            SinkRef::Buf(j) => SinkLimit {
                                max_trans: p.bufs[j as usize].max_trans,
                                fanout: p.bufs[j as usize].fanout,
                            },
                        })
                        .collect();
                    let sizing = p.size.as_ref().map(|sz| {
                        let cur = libs.master(p.root.cell);
                        let path = t.front.as_ref().map(|(k, sides)| {
                            let i = &sz.inputs[*k];
                            let r_prev = i
                                .front
                                .map_or(0.0, |(c, o)| model.drive_resistance_pin(c, o, None));
                            (
                                cur.pins[usize::from(i.lib_pin)].name.as_str(),
                                Front {
                                    net: i.front_net,
                                    from_cap_ff: i.cap_ff,
                                    r_prev,
                                    sides: sides.clone(),
                                },
                            )
                        });
                        Sizing {
                            inst: sz.inst,
                            cells: sz
                                .cells
                                .iter()
                                .map(|c| SizeCell {
                                    cell: c.cell,
                                    out_pin: c.out_pin,
                                    out_at: c.out_at,
                                    d_sites: c.d_sites,
                                    max_cap_ff: c.max_cap_ff,
                                    max_fanout: c.max_fanout,
                                    max_trans_ps: c.max_trans_ps,
                                    from_cap_ff: path
                                        .as_ref()
                                        .map_or(f64::NAN, |(n, _)| pin_cap(libs.master(c.cell), n)),
                                })
                                .collect(),
                            front: path.map(|(_, f)| f),
                            max_slack: setup.faults.max_slack,
                            no_charge: setup.faults.no_charge,
                            side_ignored: setup.faults.side_ignored,
                            no_cheapest: setup.faults.no_cheapest,
                            base_slack_ignored: setup.faults.base_slack_ignored,
                        }
                    });
                    let case = Case {
                        root_net: p.root_net,
                        root_pin: match p.root.id {
                            RootId::Pin(x) => x,
                            RootId::Port(_) => {
                                p.walk.leaves.first().copied().unwrap_or(PinId::new(0))
                            }
                        },
                        module: p.job.segs.segs[0].module,
                        tree_insts: p.walk.insts(),
                        leaves,
                        entry: p.root.at,
                        source: match p.root.port {
                            Some(port) => VgSource::Port(p.root.driver, port),
                            None => VgSource::Driver(p.root.driver),
                        },
                        root: RootStage {
                            sinks: Vec::new(),
                            ..old.root.clone()
                        },
                        old,
                        slack_old: t.slack_old,
                        buffers: &cells,
                        knobs: setup.knobs,
                        model: &model,
                        in_slew_ps: Some(setup.slew_ps),
                        isolate: setup.isolate,
                        always_new: setup.faults.always_new,
                        old_limits,
                        sizing,
                        per_site_ps: setup.per_site_ps,
                        keep_port: p.keep_port,
                    };
                    let over_cap = p.root.port.is_none()
                        && model
                            .estimate_driver(
                                p.root.cell,
                                p.root.out_pin,
                                p.root.vertex.0,
                                p.root.at,
                                &case
                                    .old
                                    .root
                                    .sinks
                                    .iter()
                                    .map(|s| StageSink {
                                        at: s.at,
                                        cap_ff: s.cap_ff,
                                        pin: None,
                                    })
                                    .collect::<Vec<_>>(),
                            )?
                            .load_ff
                            > p.root.driver.max_cap;
                    let pn = plan_net(&case, &strip)?;
                    Ok(Planned {
                        plan: pn,
                        slack_old: t.slack_old,
                        over_cap,
                        latch: p.latch,
                    })
                },
            )?
        };
        drop(plan_phase);
        drop_sibling_growth(&mut planned);
        // The records of the level, in root order.
        let d = &snap.design;
        let mut ordered: Vec<&Planned> = planned.iter().collect();
        ordered.sort_by_key(|p| p.plan.root_net);
        for (p, (w, _)) in planned.iter().zip(&work) {
            let pl = &p.plan;
            out.above_rebuffered +=
                u64::from(pl.pick != Pick::Old && above_ids.contains(&w.root.id));
            out.vg_work += pl.work;
            out.vg_work_max = out.vg_work_max.max(pl.work);
            out.recover_capped += u64::from(pl.capped);
            out.area_bounded += u64::from(pl.bounded);
            if out.work_decades.is_empty() {
                out.work_decades = vec![0; 9];
            }
            let bin = (pl.work.max(1).ilog10() as usize).min(8);
            out.work_decades[bin] += 1;
            out.vg_candidates += pl.candidates;
            out.latch_leaves += u64::from(p.latch);
            out.over_cap_drivers += u64::from(p.over_cap);
            diffs.push((p.slack_old - (pl.old.q_root + pl.old.d_drv_ps)).abs());
            if let (Some(b), Some(q)) = (pl.best, pl.dp_q) {
                let lost = pl.old.q_root - b.q_root;
                if lost > 0.0 {
                    out.timing_slower_roots += 1;
                    out.timing_slower_ps += lost;
                }
                let d = (q - b.q_root).abs();
                out.dp_diff_worst_ps = out.dp_diff_worst_ps.max(d);
                out.dp_diff_sum_ps += d;
            }
            let chosen = match pl.pick {
                Pick::Old => None,
                Pick::Best => pl.best,
                Pick::Rec => pl.rec,
                Pick::Cheapest => pl.cheapest,
            };
            match chosen {
                None => row.kept += 1,
                Some(c) => {
                    row.rebuffered += 1;
                    gains.push((c.q_root - pl.old.q_root, net_name(d, pl.root_net)));
                }
            }
        }
        // 4. The strip.
        let strip_phase = ctx.env.live.phase("strip");
        let mut strip_plan = RemovePlan::default();
        for p in &ordered {
            strip_plan.trees.extend(p.plan.strip.trees.iter().cloned());
        }
        if !strip_plan.trees.is_empty() {
            let mut txn = ctx.db.begin();
            if let Err(e) = remove::apply_cells(&mut txn, &strip_plan) {
                drop(txn);
                return Err(e);
            }
            if let Err(e) =
                crate::buffering::verify_cells_edit(ctx.env, &hier, &txn, Scope::All(&guard))
            {
                drop(txn);
                return Err(e);
            }
            let delta = HierDelta::of(&snap.design, txn.design(), txn.ops());
            let change = txn.commit("rebuffer strip");
            *commits += 1;
            hs.commit = Some((snap.epoch, change.epoch, delta));
            row.buffers_out = strip_plan.buffers() as u64;
            out.buffers_out += row.buffers_out;
            for t in &strip_plan.trees {
                for &i in &t.insts {
                    let sites = match *snap.design.insts.master.get(i.raw()) {
                        // The roots were prepared with whole widths only (`OPT0107`), so a
                        // buffer of the strip with none is a disagreement of the two rule sets.
                        sc_db::MasterRef::LibCell(c) => sites_of(libs, c).ok_or_else(|| {
                            Diagnostic::new(
                                REBUFFER_DISAGREE,
                                format!(
                                    "the strip took out a buffer of `{}`, which has no width in \
                                     whole sites",
                                    libs.master(c).name
                                ),
                            )
                        })?,
                        sc_db::MasterRef::Module(_) => 0,
                    };
                    out.area_delta_sites -= i64::from(sites);
                    if let sc_db::MasterRef::LibCell(c) = *snap.design.insts.master.get(i.raw()) {
                        out.area_delta_um2 -= libs.master(c).area_um2.unwrap_or(0.0);
                    }
                }
            }
            dead.extend(strip_plan.nets());
        }
        hs.keep(hier, snap.epoch);
        drop(strip_phase);
        // 5. The build, against the index patched by the strip.
        let build_phase = ctx.env.live.phase("build");
        let snap1 = ctx.db.snapshot();
        let hier1 = hs.get(snap1.epoch, &snap1.design, libs)?;
        let plans: Vec<crate::BufferPlan> = ordered
            .iter()
            .filter(|p| !p.plan.build.buffers.is_empty())
            .map(|p| p.plan.build.clone())
            .collect();
        // The drivers that change their cell with their tree, in net order.
        let mut resizes: Vec<(NetId, crate::ResizePlan)> = work
            .iter()
            .zip(&planned)
            .filter_map(|((p, _), pl)| {
                let to = pl.plan.driver?;
                let inst = p.size.as_ref()?.inst;
                Some((
                    pl.plan.root_net,
                    crate::ResizePlan {
                        inst,
                        from: p.root.cell,
                        to,
                    },
                ))
            })
            .collect();
        resizes.sort_by_key(|r| r.0);
        let resizes: Vec<crate::ResizePlan> = resizes.into_iter().map(|r| r.1).collect();
        if !plans.is_empty() || !resizes.is_empty() {
            let mut txn = ctx.db.begin();
            let applied = match apply_placed(
                &mut txn, libs, &mut names, &plans, &resizes, true, false, &marks,
            ) {
                Ok(a) => a,
                Err(e) => {
                    drop(txn);
                    return Err(e);
                }
            };
            if let Err(e) = crate::buffering::verify_edit(ctx.env, &hier1, &txn) {
                drop(txn);
                return Err(e);
            }
            let delta = HierDelta::of(&snap1.design, txn.design(), txn.ops());
            let change = txn.commit("rebuffer build");
            *commits += 1;
            hs.commit = Some((snap1.epoch, change.epoch, delta));
            row.buffers_in = applied.buffers.len() as u64;
            out.buffers_in += row.buffers_in;
            for nb in plans.iter().flat_map(|p| p.buffers.iter()) {
                if let Some(b) = setup.bufs.iter().position(|b| b.cell == nb.cell) {
                    *out.by_cell.entry(setup.bufs[b].name.clone()).or_default() += 1;
                    out.area_delta_um2 += setup.bufs[b].area;
                    out.area_delta_sites += i64::from(setup.widths[b]);
                }
            }
            for r in &resizes {
                let (a, b) = (libs.master(r.from), libs.master(r.to));
                out.area_delta_um2 += b.area_um2.unwrap_or(0.0) - a.area_um2.unwrap_or(0.0);
                out.area_delta_sites += i64::from(sites_of(libs, r.to).unwrap_or(0))
                    - i64::from(sites_of(libs, r.from).unwrap_or(0));
            }
            if let Some(r) = resizes.first() {
                out.first_resized
                    .get_or_insert_with(|| snap1.design.inst_name(r.inst).into_owned());
            }
            row.resized = resizes.len() as u64;
            out.drivers_resized += row.resized;
        }
        hs.keep(hier1, snap1.epoch);
        drop(build_phase);
        out.rebuffered += row.rebuffered;
        out.kept += row.kept;
        edited_roots.clear();
        edited_leaves.clear();
        for ((p, _), pl) in work.iter().zip(&planned) {
            if pl.plan.pick != Pick::Old || pl.plan.driver.is_some() {
                edited_roots.push(p.root.id);
                edited_leaves.extend(p.leaves.iter().map(|l| l.src));
            }
            // A resize changes the pin capacitance of every input of the cell, so each net in
            // front has a load that changed: its driver is a start and its loads are stops.
            if pl.plan.driver.is_some() {
                for i in p.size.iter().flat_map(|z| &z.inputs) {
                    if let Some((d, loads)) = &i.front_edit {
                        edited_roots.push(RootId::Pin(*d));
                        edited_leaves.extend(loads.iter().map(|&l| Src::Pin(l)));
                    }
                }
            }
        }
        let edited = row.buffers_out > 0 || row.buffers_in > 0 || row.resized > 0;
        out.levels.push(row);
        if edited {
            edited_levels += 1;
            if fail_after == Some(edited_levels) {
                return Err(Diagnostic::new(
                    REBUFFER_DISAGREE,
                    "an error injected after a level for a test",
                ));
            }
        }
    }
    // The nets the strips left empty, in one commit.
    dead.sort_unstable();
    dead.dedup();
    if !dead.is_empty() {
        let _p = ctx.env.live.phase("sync");
        let mut txn = ctx.db.begin();
        if let Err(e) = txn.delete_nets(&dead) {
            drop(txn);
            return Err(e.into());
        }
        let _ = txn.commit("rebuffer nets");
        *commits += 1;
    }
    // The summary.
    gains.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    out.top_gains = gains
        .iter()
        .take(10)
        .map(|(g, n)| Gain {
            net: n.clone(),
            gain_ps: *g,
        })
        .collect();
    diffs.sort_by(f64::total_cmp);
    out.model_diff_worst_ps = diffs.last().copied().unwrap_or(0.0);
    out.model_diff_median_ps = diffs.get(diffs.len() / 2).copied().unwrap_or(0.0);
    out.timer_rebuilds = timers
        .placed(
            ctx.db,
            &DesignPlacement::of(ctx.db.id(), &ctx.db.snapshot()),
            cfg,
            &ctx.env.job,
        )?
        .0
        .timer()
        .incr_stats()
        .rebuilds
        - rebuilds_at_start;
    end_notes(ctx, &out, &first, dp_sinks);
    if setup.failing_only && out.not_failing > 0 {
        ctx.env.emit(Diagnostic::new(
            REBUFFER_NOT_FAILING,
            format!(
                "{} roots with a slack of 0 or more keep their trees: only failing roots are rebuffered",
                out.not_failing
            ),
        ));
    }
    if out.area_bounded > 0
        && let Some((cell, w, d)) = &setup.unit
    {
        ctx.env.emit(Diagnostic::new(
            REBUFFER_AREA_BOUND,
            format!(
                "{} roots keep a narrower tree than the one they would have taken: it gains less \
                 than {:.3} ps per site it adds (the area bound times the delay {:.3} ps \
                 of `{cell}` over its {w} sites)",
                out.area_bounded, setup.per_site_ps, d
            ),
        ));
    }
    for n in blocked.diagnostics(name, &snap0.design, &snap0.design) {
        ctx.env.emit(n);
    }
    record(ctx, name, &out);
    an.give_back(ctx.db, timers);
    an.give_back(ctx.db, hs);
    Ok(out)
}

/// The hierarchy of `snap` from the command's index.
fn hier_of<'a>(
    hs: &mut HierState,
    snap: &'a Snapshot,
    libs: &'a LibSet,
) -> Result<Hier<'a>, Diagnostic> {
    hs.get(snap.epoch, &snap.design, libs)
}

fn net_name(d: &sc_db::Design, n: NetId) -> String {
    d.net_name(n).into_owned()
}

/// The look at one net of the graph at the start: a root, the small subtrees of a large tree,
/// or the reason it gives none.
fn seed(env: &Env<'_>, flat: u32, dp_sinks: u32, isolate: bool) -> Seed {
    match prepare(env, flat, false) {
        Ok(p) => {
            let n = p.leaves.len();
            if n == 0 {
                // A net nothing loads has no tree to build.
                return Seed::None(None);
            }
            if n < dp_sinks as usize + usize::from(!env.faults.dp_exclusive) {
                let Some(l) = level_of(env.tm.timer(), p.root.id) else {
                    return Seed::None(None);
                };
                return Seed::Roots {
                    roots: vec![(l, p.root.id)],
                    above: None,
                };
            }
            // The root itself is planned too: the dynamic program takes the critical sinks and
            // the clusters of the others (`crate::rebuffer`), and the tree it builds replaces
            // the old one only where it wins; the small subtrees below are rebuffered first, as
            // roots of their own, and the root then reads the result.
            let mut roots = Vec::new();
            if isolate && let Some(l) = level_of(env.tm.timer(), p.root.id) {
                roots.push((l, p.root.id));
            }
            for j in p.walk.small_subtrees(dp_sinks) {
                let id = RootId::Pin(p.walk.bufs_out[j]);
                if let Some(l) = level_of(env.tm.timer(), id) {
                    roots.push((l, id));
                }
            }
            Seed::Roots {
                roots,
                above: Some((p.root.id, n as u64, p.root.vertex)),
            }
        }
        Err(Why::TreeNet) => Seed::None(None),
        Err(w) => Seed::None(Some(w)),
    }
}

/// A reason that is an error (`Why::Fail`, such as a pin with no place) ends the command, at the
/// first look at the nets and in the levels alike; any other reason is counted.
fn skip_or_fail(
    out: &mut RebufferOut,
    first: &mut BTreeMap<&'static str, String>,
    blocked: &mut crate::Blocked,
    d: &sc_db::Design,
    w: Why,
) -> Result<(), Diagnostic> {
    if let Why::Fail(e) = w {
        return Err(*e);
    }
    count_skip(out, first, blocked, d, &w);
    Ok(())
}

/// Counts a skip and keeps the first name of the reasons that note one.
fn count_skip(
    out: &mut RebufferOut,
    first: &mut BTreeMap<&'static str, String>,
    blocked: &mut crate::Blocked,
    d: &sc_db::Design,
    w: &Why,
) {
    use sc_core::names::NameLookup as _;
    let s = &mut out.skipped;
    match w {
        Why::Skip(Skip::Clock) => s.clock += 1,
        Why::Skip(Skip::Ideal) => s.ideal += 1,
        Why::Skip(Skip::Fixed) => s.fixed += 1,
        Why::Skip(Skip::Multi) => s.multi_driver += 1,
        Why::Skip(Skip::TriState) => s.three_state += 1,
        Why::Skip(Skip::Constant) => s.constant += 1,
        Why::Skip(Skip::Guarded) => s.guarded += 1,
        Why::Skip(Skip::Shape) => s.shape += 1,
        Why::Skip(Skip::DontTouch) => s.dont_touch += 1,
        Why::DontTouch(objs) => {
            s.dont_touch += 1;
            for &(o, f) in objs {
                blocked.add(o, f);
            }
        }
        Why::NoRequired => s.no_required += 1,
        Why::OutPort(n) => {
            s.output_port += 1;
            first
                .entry("output_port")
                .or_insert_with(|| net_name(d, *n));
        }
        Why::PortUnplaced(n) => {
            s.port_unplaced += 1;
            first
                .entry("port_unplaced")
                .or_insert_with(|| net_name(d, *n));
        }
        Why::PortNoDrive(p) => {
            s.port_no_drive += 1;
            first
                .entry("port_no_drive")
                .or_insert_with(|| d.name(*d.ports.name.get(p.raw())).to_owned());
        }
        Why::Segments => s.segments += 1,
        Why::PortEntry => s.port_entry += 1,
        Why::NoVertex => s.no_vertex += 1,
        Why::NoSites(c) => {
            s.no_sites += 1;
            first.entry("no_sites").or_insert_with(|| {
                d.libs
                    .as_deref()
                    .map_or_else(String::new, |l| l.master(*c).name.clone())
            });
        }
        Why::TreeNet | Why::Fail(_) => {}
    }
}

/// The notes of the end of the command.
#[allow(clippy::too_many_lines, reason = "one note per reason, in order")]
fn end_notes(
    ctx: &mut Cx<'_>,
    o: &RebufferOut,
    first: &BTreeMap<&'static str, String>,
    dp_sinks: u32,
) {
    let s = &o.skipped;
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
            "with no driver, a bidirectional terminal or in a module the top does not reach",
        ),
        (
            SKIP_SEGMENTS,
            s.segments,
            "with more than one segment or a pin of a lower module",
        ),
        (
            SKIP_PORT_ENTRY,
            s.port_entry,
            "with an input or bidirectional port beside the driver or an unusable entry",
        ),
        (
            SKIP_NO_VERTEX,
            s.no_vertex,
            "with a pin or port that the timer has no vertex for",
        ),
    ];
    for (code, n, what) in rows {
        if n > 0 {
            ctx.env.emit(Diagnostic::new(
                code,
                format!("{n} nets {what} are not rebuffered"),
            ));
        }
    }
    let named = |k: &str| first.get(k).map_or("", String::as_str);
    if s.port_no_drive > 0 {
        ctx.env.emit(Diagnostic::new(
            REBUFFER_PORT_NO_DRIVE,
            format!(
                "{} input ports have no driving cell, such as `{}`; their nets are not rebuffered",
                s.port_no_drive,
                named("port_no_drive")
            ),
        ));
    }
    if s.output_port > 0 {
        ctx.env.emit(Diagnostic::new(
            REBUFFER_OUT_PORT,
            format!(
                "{} nets drive an output port that stays on it, such as `{}`; they are not \
                 rebuffered",
                s.output_port,
                named("output_port")
            ),
        ));
    }
    if s.port_unplaced > 0 {
        ctx.env.emit(Diagnostic::new(
            REBUFFER_PORT_UNPLACED,
            format!(
                "{} nets drive an output port of the top with no place, such as `{}`; they are \
                 not rebuffered",
                s.port_unplaced,
                named("port_unplaced")
            ),
        ));
    }
    if s.no_sites > 0 {
        ctx.env.emit(Diagnostic::new(
            REBUFFER_NO_SITES,
            format!(
                "{} roots have a buffer of no width in whole sites, such as `{}`; they are not \
                 rebuffered",
                s.no_sites,
                named("no_sites")
            ),
        ));
    }
    if o.drivers_resized > 0 {
        ctx.env.emit(Diagnostic::new(
            REBUFFER_RESIZED,
            format!(
                "{} drivers got another cell with their buffer tree, such as `{}`",
                o.drivers_resized,
                o.first_resized.as_deref().unwrap_or("")
            ),
        ));
    }
    let top: Vec<String> = o
        .top_gains
        .iter()
        .map(|g| format!("`{}` {:.1} ps", g.net, g.gain_ps))
        .collect();
    let other = s.clock
        + s.ideal
        + s.fixed
        + s.multi_driver
        + s.three_state
        + s.constant
        + s.guarded
        + s.dont_touch
        + s.shape
        + s.segments
        + s.port_entry
        + s.no_vertex
        + s.no_required
        + s.output_port
        + s.port_unplaced
        + s.port_no_drive
        + s.no_sites;
    ctx.env.emit(Diagnostic::new(
        REBUFFER_DONE,
        format!(
            "{} roots rebuffered, {} kept, {} trees above `opt.buffer.dp_sinks` = {dp_sinks} \
             ({} of them rebuffered), {other} nets left out for other reasons; \
             {} buffers out, {} in; largest gains in the slack frame: {}",
            o.rebuffered,
            o.kept,
            o.above_dp_sinks,
            o.above_rebuffered,
            o.buffers_out,
            o.buffers_in,
            if top.is_empty() {
                "none".to_owned()
            } else {
                top.join(", ")
            }
        ),
    ));
}

#[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
fn record(ctx: &mut Cx<'_>, name: &str, o: &RebufferOut) {
    // `rebuffer.<key>` for the pass, `<command>.rebuffer.<key>` when a command runs it.
    let prefix = if name == "rebuffer" {
        name.to_owned()
    } else {
        format!("{name}.rebuffer")
    };
    let rows: [(&str, f64); 23] = [
        ("roots", o.roots as f64),
        ("rebuffered", o.rebuffered as f64),
        ("kept", o.kept as f64),
        ("above_dp_sinks", o.above_dp_sinks as f64),
        ("above_rebuffered", o.above_rebuffered as f64),
        ("skipped_output_port", o.skipped.output_port as f64),
        ("skipped_port_no_drive", o.skipped.port_no_drive as f64),
        ("buffers_out", o.buffers_out as f64),
        ("buffers_in", o.buffers_in as f64),
        ("area_delta_um2", o.area_delta_um2),
        ("area_delta_sites", o.area_delta_sites as f64),
        ("vg_work", o.vg_work as f64),
        ("vg_work_max", o.vg_work_max as f64),
        ("recover_capped", o.recover_capped as f64),
        ("model_diff_worst_ps", o.model_diff_worst_ps),
        ("model_diff_median_ps", o.model_diff_median_ps),
        ("timing_slower_roots", o.timing_slower_roots as f64),
        ("timing_slower_ps", o.timing_slower_ps),
        ("dp_diff_worst_ps", o.dp_diff_worst_ps),
        ("dp_diff_sum_ps", o.dp_diff_sum_ps),
        ("latch_leaves", o.latch_leaves as f64),
        ("over_cap_drivers", o.over_cap_drivers as f64),
        ("timer_rebuilds", o.timer_rebuilds as f64),
    ];
    for (name, v) in rows {
        ctx.env.events.metric(None, &format!("{prefix}.{name}"), v);
    }
    for (k, l) in o.levels.iter().enumerate() {
        let round = u32::try_from(k).unwrap_or(u32::MAX);
        for (name, v) in [
            ("level.roots", l.roots as f64),
            ("level.rebuffered", l.rebuffered as f64),
            ("level.kept", l.kept as f64),
            ("level.buffers_out", l.buffers_out as f64),
            ("level.buffers_in", l.buffers_in as f64),
        ] {
            ctx.env
                .events
                .metric(Some(round), &format!("{prefix}.{name}"), v);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test code")]
mod tests {
    use super::*;

    /// A reason that is an error is an error, not a count that is dropped: the same at the first
    /// look at the nets and in the levels.
    #[test]
    fn a_failing_reason_is_returned_and_a_skip_is_counted() {
        let (mut out, mut first, mut blocked) = (
            RebufferOut::default(),
            BTreeMap::new(),
            crate::Blocked::default(),
        );
        let d = sc_db::Design::default();
        let fail = fail_why(Diagnostic::new(
            sc_timing::codes::PIN_UNPLACED,
            "the driver pin of a net has no place on the committed placement",
        ));
        let e = skip_or_fail(&mut out, &mut first, &mut blocked, &d, fail).unwrap_err();
        assert_eq!(e.code().as_str(), "TIM0401");
        assert_eq!(out.skipped, RebufferSkipped::default());
        skip_or_fail(&mut out, &mut first, &mut blocked, &d, Why::NoRequired).unwrap();
        skip_or_fail(&mut out, &mut first, &mut blocked, &d, Why::Segments).unwrap();
        assert_eq!((out.skipped.no_required, out.skipped.segments), (1, 1));
    }

    fn plan_of(net: u32, grow: Option<(u32, f64)>) -> Planned {
        use sc_buffer::tree::TreeEval;
        let eval = TreeEval {
            q_root: 0.0,
            d_drv_ps: 0.0,
            area_sites: 0,
            crit_ps: 0.0,
        };
        Planned {
            plan: NetPlan {
                root_net: NetId::new(net),
                root_pin: PinId::new(net),
                pick: Pick::Cheapest,
                strip: RemovePlan::default(),
                build: crate::BufferPlan::default(),
                old: eval,
                best: None,
                dp_q: None,
                rec: None,
                cheapest: None,
                driver: grow.map(|_| LibCellId::new(1)),
                front_growth: grow,
                slack_best: 0.0,
                relax: 0.0,
                dp_floor: None,
                work: 0,
                candidates: 0,
                old_buffers: 0,
                capped: false,
                bounded: false,
            },
            slack_old: 0.0,
            over_cap: false,
            latch: false,
        }
    }

    /// Of two roots of one level whose drivers grow an input on one net in front the first in net
    /// order keeps its resize, the second keeps its cell and its tree; a driver that shrinks, a
    /// driver on another net in front and a plan with no resize are left as they are.
    #[test]
    fn the_second_resize_that_grows_one_net_in_front_is_dropped() {
        // Net order 1, 2, 3, 4, 5; the plans are in another order.
        let mut planned = vec![
            plan_of(4, Some((7, 3.0))),
            plan_of(2, Some((7, 5.0))),
            plan_of(3, Some((8, 2.0))),
            plan_of(1, Some((7, -4.0))),
            plan_of(5, None),
        ];
        drop_sibling_growth(&mut planned);
        let kept: Vec<(u32, bool)> = planned
            .iter()
            .map(|p| (p.plan.root_net.raw(), p.plan.driver.is_some()))
            .collect();
        // Net 2 grows net 7 first; net 4 grows it too and is dropped; net 3 grows net 8; net 1
        // shrinks net 7; net 5 has no resize.
        assert_eq!(
            kept,
            [(4, false), (2, true), (3, true), (1, true), (5, false)]
        );
        assert_eq!(planned[0].plan.pick, Pick::Old);
        assert_eq!(planned[0].plan.front_growth, None);
        assert_eq!(planned[1].plan.pick, Pick::Cheapest);
    }
}
