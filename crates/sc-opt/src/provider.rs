//! The timing provider of synthesis on the netlist timer: [`NetlistTiming`] implements
//! [`sc_synth::TimingProvider`].
//!
//! It builds one [`Timer`] on the netlist of a snapshot with the knobs of the caller, except the
//! delay calculation and the wire, which the delay mode and the wire model set: `nldm` times on
//! the NLDM tables (`timing.delay_calc = correlate`), `gain` in the gain mode of the timer
//! (`timing.delay_calc = gain` at the caller's `timing.gain_target`), and `nldm_drc` is
//! `SYN0702` until design-rule buffering exists. The wire model is asked about every net; a
//! model that gives a net a wire is `SYN0703`, so only `none` runs. Every value is read from
//! one timer state, after one full update.
//!
//! A cut point of a module is a literal of [`LitNets`]. Its net is a design net of the module;
//! the timer joins it into a net of the flat netlist. The inputs are the literals that no gate
//! of the module drives; the arrival is the arrival at the driver pin of the flat net. The
//! outputs are the roots of gates of the module whose nets have another sink than a gate input
//! of the module; the required time is the earliest over those sinks: the input pins of the
//! other cells of the module on the net, and, when the net leaves the module through an output
//! port or an instance of another module, every sink of the flat net outside the module. A flat
//! net has one driver, so the walks over flat nets cost the design once over all modules. Pins
//! of the ideal clock network carry no data: they have no arrival and are no sinks of a cut
//! point.
//!
//! The scalar of a pin: the latest late arrival over its tags and edges; the earliest late
//! required time over its tags and edges that have one. Pin slack is the timer's
//! (`Timer::slack`), the worse edge. Cut points where tags of different exception states have
//! different required times are counted in the note `SYN0701`, once per module.
//!
//! Work and memory: the indexes (pins by net, ports by net, pins by instance, instances by
//! region) are built once per snapshot in one pass over each table; a query costs its module or
//! region and the sinks of its nets, never the design.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_bit::{BModuleId, Lit};
use sc_core::geom::{Orient, Point};
use sc_core::id::{DpRegionId, Epoch, InstId, ModuleId, NetId, PinId, PortId};
use sc_core::names::NameLookup;
use sc_db::library::PinDirection;
use sc_db::{Db, Design, MasterRef, PlacementOverlay, PortDir, Snapshot};
use sc_kernel::{Env, Job};

use crate::timing::step_model;
use sc_synth::WireTrialKnobs;

use crate::place::trial::trial_placement;
use sc_synth::codes::{SYN0701, SYN0702, SYN0703, SYN0704, SYN0705, SYN0706, SYN0707};
use sc_synth::net_region::GateInst;
use sc_synth::{
    Bounds, DelayMode, LitNets, ModuleNets, NetShape, PlacedWire, RegionBounds, TimingProvider,
    WireModel,
};
use sc_timing::graph::NONE;
use sc_timing::prop::tags::ExcState;
use sc_timing::source::SrcPin;
use sc_timing::{Buffered, El, Rf, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

/// The slack of the driver pin of net `n` in the view `tr` of one scenario: NaN when the timer
/// does not know the net, `+inf` for a net without a driver or a constraint.
fn net_slack_at(d: &Design, tr: &sc_timing::TimingReady<'_>, n: NetId) -> f64 {
    let known = n.raw() < d.nets.len() && d.nets.is_alive(n);
    let Some(f) = known.then(|| tr.graph_net(n)).flatten() else {
        return f64::NAN;
    };
    let v = tr.graph().nets.driver[f as usize];
    if v == NONE {
        return f64::INFINITY;
    }
    tr.slack(VertexId(v), El::Late)
        .map_or(f64::INFINITY, |[r, f]| r.min(f))
}

/// The cone of a move that [`NetlistTiming::downsize_fits`] follows, in vertices.
const CONE_LIMIT: u32 = 100_000;

/// The codes of a move that the timer cannot judge: the move is refused, the run goes on.
const UNJUDGEABLE: [&str; 7] = [
    "TIM0604", "TIM0605", "TIM0606", "TIM0607", "TIM0611", "TIM0612", "TIM0806",
];

/// The change of the setup slack that the downsizing moves of a pass have taken so far, by
/// scenario and endpoint vertex and by edge: a move may use what is left of an endpoint's
/// slack after them (their losses are added, which is the bound when the moves share a path).
#[derive(Debug, Default)]
pub struct SlackBudget {
    used: BTreeMap<(u16, u32), [f64; 2]>,
}

/// `read(view, k)` for `k` in `0..n` in parallel, once for each scenario of `scs` with the view
/// of that scenario, combined by the worst (the least; NaN is no value).
fn worst_ready<F>(
    timer: &mut Timer,
    scs: &[Scenario],
    n: usize,
    read: F,
) -> Result<Vec<f64>, Diagnostic>
where
    F: Fn(&sc_timing::TimingReady<'_>, usize) -> f64 + Sync,
{
    let mut out: Vec<f64> = vec![f64::NAN; n];
    for &sc in scs {
        let guard = timer.timing_ready(sc)?;
        let tr = guard.ready();
        let part = sc_kernel::map_range(n, |k| read(&tr, k));
        for (o, x) in out.iter_mut().zip(part) {
            if !x.is_nan() && (o.is_nan() || x < *o) {
                *o = x;
            }
        }
    }
    Ok(out)
}

/// The settings of the provider besides the knobs of the timer. The target gain of the delay
/// mode `gain` is the timer knob `timing.gain_target`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderOpts {
    /// The delay mode.
    pub delay: DelayMode,
}

/// Rows `(key, value)` sorted by key, read by key range, with an overlay: the rows of the keys
/// a commit changed replace the built rows of those keys (the pattern of `NetSegments::apply`).
#[derive(Debug, Default)]
struct Index {
    rows: Vec<(u32, u32)>,
    over: BTreeMap<u32, Vec<u32>>,
}

impl Index {
    fn new(mut rows: Vec<(u32, u32)>) -> Self {
        rows.sort_unstable();
        Index {
            rows,
            over: BTreeMap::new(),
        }
    }

    fn get(&self, key: u32) -> Box<dyn Iterator<Item = u32> + '_> {
        if let Some(r) = self.over.get(&key) {
            return Box::new(r.iter().copied());
        }
        let start = self.rows.partition_point(|r| r.0 < key);
        Box::new(
            self.rows[start..]
                .iter()
                .take_while(move |r| r.0 == key)
                .map(|r| r.1),
        )
    }

    /// Makes `row` (sorted, without duplicates) the row of `key`.
    fn set(&mut self, key: u32, row: Vec<u32>) {
        self.over.insert(key, row);
    }
}

/// What the provider reads from the design besides the timer.
struct Tables {
    d: Design,
    /// Live pins by net.
    net_pins: Index,
    /// Live ports by net.
    net_ports: Index,
    /// Live pins by instance.
    inst_pins: Index,
    /// Live instances by datapath region.
    region_insts: Index,
}

impl Tables {
    fn new(snap: &Snapshot) -> Tables {
        let d = snap.design.clone();
        let mut net_pins = Vec::new();
        let mut inst_pins = Vec::new();
        for p in 0..d.pins.len() {
            if !*d.pins.alive.get(p) {
                continue;
            }
            inst_pins.push((d.pins.inst.get(p).raw(), p));
            if let Some(n) = *d.pins.net.get(p) {
                net_pins.push((n.raw(), p));
            }
        }
        let mut net_ports = Vec::new();
        for p in 0..d.ports.len() {
            if d.ports.is_alive(sc_core::id::PortId::new(p))
                && let Some(n) = d.ports.net_of(sc_core::id::PortId::new(p))
            {
                net_ports.push((n.raw(), p));
            }
        }
        let mut region_insts = Vec::new();
        for i in 0..d.insts.len() {
            if *d.insts.alive.get(i)
                && let Some(r) = *d.insts.dp_region.get(i)
            {
                region_insts.push((r.raw(), i));
            }
        }
        Tables {
            d,
            net_pins: Index::new(net_pins),
            net_ports: Index::new(net_ports),
            inst_pins: Index::new(inst_pins),
            region_insts: Index::new(region_insts),
        }
    }

    /// Patches the rows by what a commit changed (`dirty`, from `Db::changes_since`) in the
    /// design `new`: the rows of the changed instances, of the nets they and the commit touched
    /// and of the datapath regions of the changed instances are made again from the old rows and
    /// the new design. Returns `false` and changes nothing for a change it cannot take: a bulk
    /// edit, a library change, a change of datapath regions or of a module instance.
    ///
    /// Work: the changed instances and nets and the length of their old rows; the port rows are
    /// made again only for the nets a port was connected, taken off or deleted on.
    #[allow(
        clippy::too_many_lines,
        reason = "the four tables, each from the old rows and the new design"
    )]
    fn patch(&mut self, new: &Design, dirty: &sc_db::Dirty) -> bool {
        if dirty.netlist || dirty.library || !dirty.dp_regions.is_empty() {
            return false;
        }
        let old = &self.d;
        let module = |d: &Design, i: InstId| {
            i.raw() < d.insts.len() && matches!(*d.insts.master.get(i.raw()), MasterRef::Module(_))
        };
        if dirty
            .insts
            .iter()
            .any(|&i| module(old, i) || module(new, i))
        {
            return false;
        }
        let live = |i: InstId| i.raw() < new.insts.len() && *new.insts.alive.get(i.raw());
        // The rows of the changed instances.
        let mut inst_rows: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &i in &dirty.insts {
            let row: Vec<u32> = if live(i) {
                let mut r: Vec<u32> = new.pins_of(i).iter().map(|p| p.raw()).collect();
                r.sort_unstable();
                r
            } else {
                Vec::new()
            };
            inst_rows.insert(i.raw(), row);
        }
        // The datapath regions of the changed instances, before and after.
        let mut regions: BTreeSet<u32> = BTreeSet::new();
        for &i in &dirty.insts {
            if i.raw() < old.insts.len()
                && *old.insts.alive.get(i.raw())
                && let Some(r) = *old.insts.dp_region.get(i.raw())
            {
                regions.insert(r.raw());
            }
            if live(i)
                && let Some(r) = *new.insts.dp_region.get(i.raw())
            {
                regions.insert(r.raw());
            }
        }
        let mut region_rows: Vec<(u32, Vec<u32>)> = Vec::new();
        for &r in &regions {
            let mut row: Vec<u32> = self
                .region_insts
                .get(r)
                .filter(|&i| {
                    live(InstId::new(i)) && *new.insts.dp_region.get(i) == Some(DpRegionId::new(r))
                })
                .collect();
            row.extend(dirty.insts.iter().filter_map(|&i| {
                (live(i) && *new.insts.dp_region.get(i.raw()) == Some(DpRegionId::new(r)))
                    .then_some(i.raw())
            }));
            row.sort_unstable();
            row.dedup();
            region_rows.push((r, row));
        }
        // The rows of the changed nets: the old pins still on the net, and the pins of the
        // changed instances on it.
        let mut net_rows: Vec<(u32, Vec<u32>)> = Vec::new();
        let mut port_rows: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for &n in &dirty.nets {
            if n.raw() >= new.nets.len() {
                net_rows.push((n.raw(), Vec::new()));
                continue;
            }
            let mut row: Vec<u32> = self
                .net_pins
                .get(n.raw())
                .filter(|&p| {
                    p < new.pins.len() && *new.pins.alive.get(p) && *new.pins.net.get(p) == Some(n)
                })
                .collect();
            for pins in inst_rows.values() {
                row.extend(
                    pins.iter()
                        .copied()
                        .filter(|&p| *new.pins.net.get(p) == Some(n)),
                );
            }
            row.sort_unstable();
            row.dedup();
            net_rows.push((n.raw(), row));
        }
        // The port rows of the nets a port was connected to, taken off or deleted on: the old
        // ports still on the net, and the ports that changed and are on it now.
        for &n in &dirty.port_nets {
            let mut row: Vec<u32> = if n.raw() < new.nets.len() {
                self.net_ports
                    .get(n.raw())
                    .filter(|&p| {
                        let id = sc_core::id::PortId::new(p);
                        p < new.ports.len()
                            && new.ports.is_alive(id)
                            && new.ports.net_of(id) == Some(n)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            row.extend(dirty.ports.iter().filter_map(|&id| {
                (id.raw() < new.ports.len()
                    && new.ports.is_alive(id)
                    && new.ports.net_of(id) == Some(n))
                .then_some(id.raw())
            }));
            row.sort_unstable();
            row.dedup();
            port_rows.insert(n.raw(), row);
        }
        self.d = new.clone();
        for (i, row) in inst_rows {
            self.inst_pins.set(i, row);
        }
        for (r, row) in region_rows {
            self.region_insts.set(r, row);
        }
        for (n, row) in net_rows {
            self.net_pins.set(n, row);
        }
        for (n, row) in port_rows {
            self.net_ports.set(n, row);
        }
        true
    }

    /// The instance of leaf pin `p`, when it is a pin of a library cell.
    fn leaf_inst(&self, p: u32) -> Option<InstId> {
        let i = *self.d.pins.inst.get(p);
        matches!(*self.d.insts.master.get(i.raw()), MasterRef::LibCell(_)).then_some(i)
    }

    /// The design pin of source pin `s`, when it is a leaf pin (not a top port).
    fn pin_of(&self, s: SrcPin) -> Option<u32> {
        (s.0 < self.d.pins.len()).then_some(s.0)
    }

    /// Whether pin `p` of a library cell is an input pin.
    fn pin_is_input(&self, p: u32) -> bool {
        let i = *self.d.pins.inst.get(p);
        let (MasterRef::LibCell(c), Some(libs)) =
            (*self.d.insts.master.get(i.raw()), self.d.libs.as_deref())
        else {
            return false;
        };
        let name = self.d.name(*self.d.pins.port.get(p));
        libs.master(c)
            .pins
            .iter()
            .any(|mp| mp.name == name && mp.direction == PinDirection::Input)
    }

    /// The capacitance of the input pin `p` of a library cell, 0 for anything else.
    fn pin_cap(&self, p: u32) -> f64 {
        let i = *self.d.pins.inst.get(p);
        let (MasterRef::LibCell(c), Some(libs)) =
            (*self.d.insts.master.get(i.raw()), self.d.libs.as_deref())
        else {
            return 0.0;
        };
        let name = self.d.name(*self.d.pins.port.get(p));
        libs.master(c)
            .pins
            .iter()
            .find(|mp| mp.name == name && mp.direction == PinDirection::Input)
            .map_or(0.0, |mp| mp.cap_ff)
    }
}

/// A provider on the netlist of `snap` for the delay mode and wire model of the knobs. A placed
/// wire model (`trial`) first runs the trial placement (`synth.wire.*`, nothing committed) and
/// times the nets on it. Every step that builds a provider goes through here, so none times
/// `trial` without a placement.
///
/// # Errors
/// The errors of the trial placement and of [`NetlistTiming::new_placed`].
pub(super) fn build_provider(
    env: &mut Env,
    snap: &Snapshot,
    nets: LitNets,
    delay: DelayMode,
    wire: Box<dyn WireModel>,
) -> Result<NetlistTiming, Diagnostic> {
    let tk = TimingKnobs::from_values(&env.knobs)?;
    let wk = WireKnobs::from_values(&env.knobs)?;
    let model = match snap.design.libs.as_deref() {
        Some(libs) => crate::timing::buffered::of_knobs(env, libs, &tk, &wk)?,
        None => None,
    };
    if let Some((_, notes)) = &model {
        for n in notes {
            env.emit(n.clone());
        }
    }
    let trial = if wire.placed().is_some() {
        let k = WireTrialKnobs::from_values(&env.knobs)?;
        let t = trial_placement(snap, &k, env)?;
        #[allow(clippy::cast_precision_loss, reason = "a count for a metric")]
        env.events.metric(None, "synth.trial.iters", t.iters as f64);
        env.events.metric(None, "synth.trial.hpwl.dbu", t.hpwl_dbu);
        Some((Arc::new(t.overlay), k.refresh_share))
    } else {
        None
    };
    NetlistTiming::new_placed(
        snap,
        &tk,
        &wk,
        model.as_ref().map(|m| &m.0),
        ProviderOpts { delay },
        wire,
        nets,
        trial,
        &env.job,
    )
}

/// The timing provider of synthesis on the netlist timer.
pub struct NetlistTiming {
    timer: Timer,
    tables: Tables,
    nets: LitNets,
    opts: ProviderOpts,
    wire: Box<dyn WireModel>,
    notes: Vec<Diagnostic>,
    /// The modules that have their `SYN0701` note already.
    noted: BTreeSet<u32>,
    /// The trial placement a placed wire model reads; `None` for a lumped model.
    trial: Option<Trial>,
    /// The epoch the timer and the tables are at.
    epoch: Epoch,
    /// Builds of the tables after the first: syncs whose commit the overlay could not take.
    table_rebuilds: u64,
}

/// What a provider of the analysis manager covers: the model of the step or the provider of
/// synthesis. The knobs of the key are every knob value of the step.
#[derive(Clone, Debug, PartialEq)]
pub enum ProviderScope {
    /// The provider of the step model of `opt.remap_timing` ([`NetlistTiming::for_model_in`]),
    /// bound to the database so a sync patches it.
    StepModel,
    /// The provider of `synth.map` with a scope (`scoped::provider`): the delay mode and the
    /// wire model of `synth.provider.*`, with a trial placement when the wire model is placed.
    Synth,
    /// The provider of a trial map of `synth.datapath`: the step model on the fork the trial
    /// was mapped into, with the table of the literals of its nets.
    Trial(Box<LitNets>),
}

impl sc_kernel::Rollback for NetlistTiming {}

impl sc_kernel::Analysis for NetlistTiming {
    const NAME: &'static str = "netlist_timing";
    const CROSSES_STEPS: bool = false;
    type Scope = ProviderScope;
    type Knobs = sc_api::knob::KnobValues;

    fn build(
        db: &Db,
        env: &mut Env,
        scope: &ProviderScope,
        _: &sc_api::knob::KnobValues,
    ) -> Result<NetlistTiming, Diagnostic> {
        match scope {
            ProviderScope::StepModel => NetlistTiming::for_model_in(db, env),
            ProviderScope::Synth => super::scoped::provider(env, &db.snapshot()),
            ProviderScope::Trial(nets) => build_provider(
                env,
                &db.snapshot(),
                (**nets).clone(),
                step_model::delay_mode(),
                step_model::wire(),
            ),
        }
    }

    fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Not counted: a value of this type never crosses a step, so no figure is reported.
    fn bytes(&self) -> u64 {
        0
    }

    fn sync(&mut self, db: &Db, env: &mut Env) -> Result<sc_kernel::Refresh, Diagnostic> {
        // A provider with a trial placement refreshes (the overlay grows at the centroids of
        // the fan-in), which is no fresh build: it is made again.
        if self.trial.is_some() || db.changes_since(self.epoch).is_none() {
            return Ok(sc_kernel::Refresh::Rebuild);
        }
        NetlistTiming::sync(self, db, &env.job)?;
        Ok(sc_kernel::Refresh::Synced)
    }
}

/// The figures of the timer at its latest sync: the worst (over the scenarios) and total
/// negative (summed over them) setup slack, in fixed point (what two states compare by) and in ps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct StepFigures {
    /// The worst slack at `sc_timing::path::TNS_SCALE`; `None` without a timed endpoint.
    pub wns_fixed: Option<i64>,
    /// The total negative slack at the same scale.
    pub tns_fixed: i64,
    /// The worst slack in ps.
    pub wns_ps: Option<f64>,
    /// The total negative slack in ps.
    pub tns_ps: f64,
    /// The endpoints with a negative setup slack, summed over the scenarios.
    pub violators: u64,
}

/// The trial placement of a provider with a placed wire model, and what a rebuild needs.
struct Trial {
    overlay: Arc<PlacementOverlay>,
    /// The share of new instances from which the trial is noted as out of date.
    refresh_share: f64,
    /// The instances that refreshes put at a centroid since the trial.
    extended: usize,
    knobs: TimingKnobs,
    wire_knobs: WireKnobs,
    buffered: Option<Buffered>,
}

/// The sums of positions of the neighbours of a new instance.
#[derive(Clone, Default)]
struct Centroid {
    x: i64,
    y: i64,
    n: i64,
}

impl Centroid {
    fn add(&mut self, p: Point) {
        self.x += i64::from(p.x);
        self.y += i64::from(p.y);
        self.n += 1;
    }

    /// The mean rounded towards minus infinity, or `None` without a point.
    fn mean(&self) -> Option<Point> {
        (self.n > 0).then(|| Point {
            // The mean of 32-bit coordinates fits 32 bits.
            x: i32::try_from(self.x.div_euclid(self.n)).unwrap_or(0),
            y: i32::try_from(self.y.div_euclid(self.n)).unwrap_or(0),
        })
    }
}

/// What [`extend_overlay`] did.
struct Extended {
    overlay: PlacementOverlay,
    /// Leaf instances without a place in the old overlay, now placed.
    added: usize,
    /// Of those, the ones with no placed neighbour, put at the centre of the core.
    unanchored: usize,
    /// Live leaf instances in all.
    leaves: usize,
}

/// Gives every live leaf instance without a place in `ov` one: the centroid of the placed
/// drivers of the nets it reads (an input port counts as a driver), else of the other placed pins
/// on its nets, else the centre of the core. Instances go in ID order, so an earlier new one
/// can anchor a later one. A buffer on a net sits at the place of the driver. The mean rounds
/// towards minus infinity.
///
/// Time and memory: one pass over the pins of the placed instances to sum, per net, the places
/// of its placed drivers and of all its placed pins (two sums of 24 bytes per net), then the
/// pins of the new instances. A new instance reads two sums per pin, so a net of any fanout
/// costs O(1) per reader. The overlay is copied.
fn extend_overlay(t: &Tables, ov: &PlacementOverlay) -> Extended {
    let d = &t.d;
    let mut out = ov.clone();
    let centre = Point {
        x: i32::midpoint(ov.core().lo.x, ov.core().hi.x),
        y: i32::midpoint(ov.core().lo.y, ov.core().hi.y),
    };
    // Per net: the sum over its placed drivers, and over all its placed pins.
    let nets = d.nets.len() as usize;
    let mut drivers = vec![Centroid::default(); nets];
    let mut all = vec![Centroid::default(); nets];
    for p in 0..d.pins.len() {
        let Some(net) = *d.pins.net.get(p) else {
            continue;
        };
        if !*d.pins.alive.get(p) {
            continue;
        }
        let Some(pl) = out.inst_place(*d.pins.inst.get(p)) else {
            continue;
        };
        all[net.index()].add(pl.at);
        if !t.pin_is_input(p) {
            drivers[net.index()].add(pl.at);
        }
    }
    for p in 0..d.ports.len() {
        let Some(net) = d.ports.net_of(PortId::new(p)) else {
            continue;
        };
        if let Some(io) = out.io_pin(PortId::new(p)) {
            all[net.index()].add(io.at);
            if *d.ports.dir.get(p) == PortDir::Input {
                drivers[net.index()].add(io.at);
            }
        }
    }
    let (mut added, mut unanchored, mut leaves) = (0, 0, 0);
    for i in 0..d.insts.len() {
        let id = InstId::new(i);
        if !*d.insts.alive.get(i) || !matches!(*d.insts.master.get(i), MasterRef::LibCell(_)) {
            continue;
        }
        leaves += 1;
        if out.inst_place(id).is_some() {
            continue;
        }
        added += 1;
        let (mut fan_in, mut near) = (Centroid::default(), Centroid::default());
        let mut nets_of = Vec::new();
        for p in t.inst_pins.get(i) {
            let Some(net) = *d.pins.net.get(p) else {
                continue;
            };
            nets_of.push((net.index(), t.pin_is_input(p)));
            let (dr, al) = (&drivers[net.index()], &all[net.index()]);
            if t.pin_is_input(p) {
                fan_in.x += dr.x;
                fan_in.y += dr.y;
                fan_in.n += dr.n;
            }
            near.x += al.x;
            near.y += al.y;
            near.n += al.n;
        }
        let at = fan_in.mean().or_else(|| near.mean()).unwrap_or_else(|| {
            unanchored += 1;
            centre
        });
        out.place(id, at, Orient::N);
        for (n, input) in nets_of {
            all[n].add(at);
            if !input {
                drivers[n].add(at);
            }
        }
    }
    Extended {
        overlay: out,
        added,
        unanchored,
        leaves,
    }
}

/// The notes on an extension: `SYN0706` when the instances put at a centroid since the trial
/// (`since` counts the earlier extensions too) are above the share limit, `SYN0707` when some
/// had no placed neighbour.
fn stale_notes(e: &Extended, since: usize, limit: f64) -> Vec<Diagnostic> {
    #[allow(clippy::cast_precision_loss, reason = "counts far below 2^53")]
    let share = if e.leaves == 0 {
        0.0
    } else {
        since as f64 / e.leaves as f64
    };
    let mut out = Vec::new();
    if share > limit {
        out.push(Diagnostic::new(
            SYN0706,
            format!(
                "{since} of {} instances have been put at the centroid of their fan-in since the trial placement ({share:.4} of the netlist, limit synth.wire.refresh_share {limit}); run the trial placement again",
                e.leaves
            ),
        ));
    }
    if e.unanchored > 0 {
        out.push(Diagnostic::new(
            SYN0707,
            format!(
                "{} new instances have no placed neighbour and sit at the centre of the core",
                e.unanchored
            ),
        ));
    }
    out
}

/// The knobs of the timer for `opts`: the caller's, with the delay calculation of the mode and
/// no wire (the wire model is the provider's argument).
fn timer_knobs(
    knobs: &TimingKnobs,
    opts: ProviderOpts,
    wire: Option<PlacedWire>,
) -> Result<TimingKnobs, Diagnostic> {
    let mut k = knobs.clone();
    match wire {
        None => "none",
        Some(PlacedWire::Steiner) => "steiner",
    }
    .clone_into(&mut k.wire);
    match opts.delay {
        DelayMode::Nldm => "correlate".clone_into(&mut k.delay_calc),
        DelayMode::Gain => "gain".clone_into(&mut k.delay_calc),
        DelayMode::NldmDrc => {
            return Err(Diagnostic::new(
                SYN0702,
                "the delay mode nldm_drc needs design-rule buffering, which this build does not \
                 have; use nldm or gain",
            ));
        }
    }
    Ok(k)
}

impl NetlistTiming {
    /// Times the netlist of `snap` under `opts` and `wire`, with `nets` the table that the
    /// mapping of that netlist wrote.
    ///
    /// # Errors
    /// `SYN0702` for the delay mode `nldm_drc`; `SYN0703` for a wire model that gives a net a
    /// wire; the errors of [`Timer::new`] and [`Timer::update_full`].
    pub fn new(
        snap: &Snapshot,
        knobs: &TimingKnobs,
        wire_knobs: &WireKnobs,
        opts: ProviderOpts,
        wire: Box<dyn WireModel>,
        nets: LitNets,
        job: &Job,
    ) -> Result<NetlistTiming, Diagnostic> {
        NetlistTiming::new_placed(snap, knobs, wire_knobs, None, opts, wire, nets, None, job)
    }

    /// As [`NetlistTiming::new`], with the buffered-net model `buffered` and the trial placement
    /// `trial` (the overlay and the share of new instances from which it is out of date, `synth.wire.refresh_share`) for a
    /// placed wire model: the timer times the nets on the Steiner trees of the overlay's
    /// positions. A lumped model ignores `trial`.
    ///
    /// # Errors
    /// As [`NetlistTiming::new`]; `SYN0705` for a placed wire model and no trial; `TIM0411`
    /// for an overlay of another generation of the design.
    #[allow(
        clippy::too_many_arguments,
        reason = "the knob sets of one timer build"
    )]
    pub fn new_placed(
        snap: &Snapshot,
        knobs: &TimingKnobs,
        wire_knobs: &WireKnobs,
        buffered: Option<&Buffered>,
        opts: ProviderOpts,
        wire: Box<dyn WireModel>,
        nets: LitNets,
        trial: Option<(Arc<PlacementOverlay>, f64)>,
        job: &Job,
    ) -> Result<NetlistTiming, Diagnostic> {
        NetlistTiming::build(
            snap, knobs, wire_knobs, buffered, opts, wire, nets, trial, None, job,
        )
    }

    /// [`NetlistTiming::new_placed`] with the timer bound to `bind` (`Timer::from_db`), so that
    /// [`NetlistTiming::sync`] patches it instead of building it again.
    #[allow(
        clippy::too_many_arguments,
        reason = "the knob sets of one timer build"
    )]
    fn build(
        snap: &Snapshot,
        knobs: &TimingKnobs,
        wire_knobs: &WireKnobs,
        buffered: Option<&Buffered>,
        opts: ProviderOpts,
        wire: Box<dyn WireModel>,
        nets: LitNets,
        trial: Option<(Arc<PlacementOverlay>, f64)>,
        bind: Option<&Db>,
        job: &Job,
    ) -> Result<NetlistTiming, Diagnostic> {
        let placed = wire.placed();
        if placed.is_some() && trial.is_none() {
            return Err(Diagnostic::new(
                SYN0705,
                format!(
                    "the wire model {} times nets on a trial placement, and the provider has none",
                    wire.name()
                ),
            ));
        }
        let k = timer_knobs(knobs, opts, placed)?;
        let trial = trial
            .filter(|_| placed.is_some())
            .map(|(overlay, share)| Trial {
                overlay,
                refresh_share: share,
                extended: 0,
                knobs: k.clone(),
                wire_knobs: wire_knobs.clone(),
                buffered: buffered.cloned(),
            });
        let (mut timer, mut notes) = match &trial {
            Some(t) => Timer::new_placed(
                snap,
                &*t.overlay,
                &mut sc_timing::Estimator::new(),
                &k,
                wire_knobs,
                buffered,
                job,
            )?,
            None => match bind {
                Some(db) => Timer::from_db_buffered(
                    db,
                    &sc_db::DesignPlacement::of(db.id(), snap),
                    &mut sc_timing::Estimator::new(),
                    &k,
                    wire_knobs,
                    buffered,
                    job,
                )?,
                None => Timer::new_buffered(snap, &k, wire_knobs, buffered, job)?,
            },
        };
        timer.update_full(job)?;
        notes.extend(timer.notes()?.iter().cloned());
        let tables = Tables::new(snap);
        check_wires(&timer, &tables, &*wire)?;
        Ok(NetlistTiming {
            timer,
            tables,
            nets,
            opts,
            wire,
            notes,
            noted: BTreeSet::new(),
            trial,
            epoch: snap.epoch,
            table_rebuilds: 0,
        })
    }

    /// The provider of `model` on `snap`: delay mode, wire and no buffered-net model from
    /// `model`, the knobs of the timer from `env`, no literal table.
    ///
    /// # Errors
    /// The errors of [`NetlistTiming::new`] and of reading the knobs.
    pub fn for_model(snap: &Snapshot, env: &Env) -> Result<NetlistTiming, Diagnostic> {
        let tk = TimingKnobs::from_values(&env.knobs)?;
        let wk = WireKnobs::from_values(&env.knobs)?;
        NetlistTiming::new(
            snap,
            &tk,
            &wk,
            ProviderOpts {
                delay: step_model::delay_mode(),
            },
            step_model::wire(),
            LitNets::default(),
            &env.job,
        )
    }

    /// [`NetlistTiming::for_model`] on the latest snapshot of `db`, with the timer bound to
    /// `db`, so that [`NetlistTiming::sync`] patches it with the commits that follow.
    ///
    /// # Errors
    /// As [`NetlistTiming::for_model`].
    pub fn for_model_in(db: &Db, env: &Env) -> Result<NetlistTiming, Diagnostic> {
        let tk = TimingKnobs::from_values(&env.knobs)?;
        let wk = WireKnobs::from_values(&env.knobs)?;
        NetlistTiming::build(
            &db.snapshot(),
            &tk,
            &wk,
            None,
            ProviderOpts {
                delay: step_model::delay_mode(),
            },
            step_model::wire(),
            LitNets::default(),
            None,
            Some(db),
            &env.job,
        )
    }

    /// Brings the timer and the pin tables to the latest snapshot of `db`: `Timer::sync` (the
    /// design's placement view; a wire model of `none` reads no position), then `Timer::update`,
    /// never `update_full`. The tables are an overlay of the rows that the commits since the
    /// last sync changed (read from the change log of `db`), laid over the built rows; a change
    /// the overlay cannot take builds the tables again, counted in
    /// [`NetlistTiming::table_rebuilds`]. A provider with a trial placement is refreshed instead.
    /// Work: the edit.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn sync(&mut self, db: &Db, job: &Job) -> Result<(), Diagnostic> {
        if self.trial.is_some() {
            let nets = self.nets.clone();
            return self.refresh(db, nets, job);
        }
        let snap = db.snapshot();
        if snap.epoch == self.epoch {
            return Ok(());
        }
        self.timer.sync(
            db,
            &sc_db::DesignPlacement::of(db.id(), &snap),
            &mut sc_timing::Estimator::new(),
            job,
        )?;
        self.timer.update(job)?;
        let patched = db
            .changes_since(self.epoch)
            .is_some_and(|d| self.tables.patch(&snap.design, &d));
        if !patched {
            self.tables = Tables::new(&snap);
            self.table_rebuilds += 1;
        }
        self.epoch = snap.epoch;
        self.noted.clear();
        self.notes = self.timer.build_notes().to_vec();
        self.notes.extend(self.timer.notes()?.iter().cloned());
        Ok(())
    }

    /// Whether design net `n` is a constant of the timer: tied to 0 or 1, or driven by a tie
    /// cell. A net the timer does not know is not.
    #[must_use]
    pub fn net_is_constant(&self, n: NetId) -> bool {
        self.timer
            .graph_net(n)
            .is_some_and(|f| self.timer.graph().nets.tie[f as usize])
    }

    /// The cells and nets the constraints mark `set_dont_touch`.
    #[must_use]
    pub fn dont_touch(&self) -> sc_db::dont_touch::DontTouch {
        self.timer.dont_touch()
    }

    /// The gain unit of the tree regime of a net that `cell` drives: the timer's own
    /// (`Timer::tree_unit_ff`), the one source of the regime for the recovery of the step.
    #[must_use]
    pub fn tree_unit_ff(&self, cell: sc_core::id::LibCellId) -> f64 {
        self.timer.tree_unit_ff(cell)
    }

    /// The load in fF of the ports on design net `n`: the `set_load` of the output ports of its
    /// flat net (the timer's load of the sinks that are no pin of a cell).
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn port_load_ff(&self, n: NetId) -> Result<f64, Diagnostic> {
        let Some(f) = self.timer.graph_net(n) else {
            return Ok(0.0);
        };
        let g = self.timer.graph();
        let ports: Vec<u32> = g
            .nets
            .sinks
            .row(f as usize)
            .iter()
            .copied()
            .filter(|&v| self.tables.pin_of(g.vertex_src[v as usize]).is_none())
            .collect();
        self.max_load(&ports)
    }

    /// The builds of the pin tables after the first.
    #[must_use]
    pub fn table_rebuilds(&self) -> u64 {
        self.table_rebuilds
    }

    /// The timer's rebuilds since the build, by reason; a reason with none is absent.
    #[must_use]
    pub fn timer_rebuilds(&self) -> BTreeMap<&'static str, u64> {
        let s = self.timer.incr_stats();
        [
            ("no_log", s.rebuilds_no_log),
            ("library", s.rebuilds_library),
            ("constraints", s.rebuilds_constraints),
            ("topology", s.rebuilds_topology),
            ("constants", s.rebuilds_constants),
            ("clock_network", s.rebuilds_clock_network),
            ("resolution", s.rebuilds_resolution),
        ]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .collect()
    }

    /// The driver-pin slack of each net (as [`NetlistTiming::net_slack`]: the worst over the
    /// scenarios) after one `timing_ready` per scenario; the reads, the lookup of the driver
    /// vertex included, run in parallel, results in net order.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn net_slack_ready(&mut self, nets: &[NetId], job: &Job) -> Result<Vec<f64>, Diagnostic> {
        job.check()?;
        let scs = self.each_scenario();
        let d = &self.tables.d;
        worst_ready(&mut self.timer, &scs, nets.len(), |tr, k| {
            net_slack_at(d, tr, nets[k])
        })
    }

    /// The slack of each gate of `gates`, module by module in the order given and instance by
    /// instance: the least over its output nets, the worst over the scenarios, NaN for a gate
    /// none of whose nets the timer knows. One `timing_ready` per scenario; the work of every
    /// gate (the lookup of its driver vertices included) runs in parallel, one slot per gate.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn gate_slack_ready(
        &mut self,
        gates: &[(ModuleId, Vec<GateInst>)],
        job: &Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        job.check()?;
        // The first gate of each module in the flat order.
        let mut start: Vec<usize> = Vec::with_capacity(gates.len() + 1);
        let mut total = 0usize;
        for (_, g) in gates {
            start.push(total);
            total += g.len();
        }
        let scs = self.each_scenario();
        let d = &self.tables.d;
        worst_ready(&mut self.timer, &scs, total, |tr, k| {
            let m = start.partition_point(|&s| s <= k) - 1;
            let g = &gates[m].1[k - start[m]];
            let mut worst = f64::NAN;
            for &n in &g.outputs {
                let x = net_slack_at(d, tr, n);
                if !x.is_nan() && (worst.is_nan() || x < worst) {
                    worst = x;
                }
            }
            worst
        })
    }

    /// Judges the downsizing of `inst` to `to` against the slack that is left: the cone of the
    /// move ([`Timer::evaluate`], in each scenario) must keep every endpoint it reaches met, or
    /// no worse than it is when it is not met, counting the changes of the moves `budget` already holds.
    /// A move that passes is added to `budget`; the timer is not changed (nothing is
    /// committed). A move the timer cannot judge (another shape, a cone cut at the limit) is
    /// refused. Work: the cone of the move, never the design.
    ///
    /// # Errors
    /// The errors of the timer other than those that make a move unjudgeable; `KRN0002` and
    /// `KRN0003` from the job.
    ///
    /// Serial: `Timer::evaluate` takes `&mut Timer` (it writes the cone into the timer and
    /// puts it back), so one timer judges one move at a time, and the budget makes the answer of
    /// a move depend on the moves accepted before it.
    pub fn downsize_fits(
        &mut self,
        place: &dyn sc_db::PlacementView,
        inst: InstId,
        to: sc_core::id::LibCellId,
        budget: &mut SlackBudget,
        job: &Job,
    ) -> Result<bool, Diagnostic> {
        let mv = sc_timing::Move::Resize { inst, to };
        let mut added: Vec<((u16, u32), [f64; 2])> = Vec::new();
        for sc in self.each_scenario() {
            let delta = match self.timer.evaluate(
                &mv,
                sc,
                CONE_LIMIT,
                place,
                &mut sc_timing::Estimator::new(),
                job,
            ) {
                Ok(d) => d,
                Err(e) if UNJUDGEABLE.contains(&e.code().as_str()) => return Ok(false),
                Err(e) => return Err(e),
            };
            if delta.truncated {
                return Ok(false);
            }
            for &(v, [dr, df]) in &delta.endpoints {
                let Some(old) = self.timer.slack(v, sc, El::Late)? else {
                    continue;
                };
                let used = budget.used.get(&(sc.0, v.0)).copied().unwrap_or([0.0; 2]);
                let (r, f) = (old[0] + used[0] + dr, old[1] + used[1] + df);
                // An endpoint that is met stays met; one that is not stays as bad as it is,
                // never worse (its worst path is another one). An infinite old slack (no
                // constraint) never refuses a move.
                if r < old[0].min(0.0) || f < old[1].min(0.0) {
                    return Ok(false);
                }
                // Only a loss is taken: a gain on one path is no slack for another.
                added.push(((sc.0, v.0), [dr.min(0.0), df.min(0.0)]));
            }
        }
        for (k, [dr, df]) in added {
            let u = budget.used.entry(k).or_insert([0.0; 2]);
            u[0] += dr;
            u[1] += df;
        }
        Ok(true)
    }

    /// The setup figures after one `timing_ready` per scenario: the worst slack is the worst
    /// over the scenarios, the total negative slack is the sum over them.
    ///
    /// # Errors
    /// The errors of the timer and `TIM0001` when a slack does not fit the fixed point.
    pub fn figures(&mut self) -> Result<StepFigures, Diagnostic> {
        let mut out = StepFigures {
            wns_fixed: None,
            tns_fixed: 0,
            wns_ps: None,
            tns_ps: 0.0,
            violators: 0,
        };
        for sc in self.each_scenario() {
            let guard = self.timer.timing_ready(sc)?;
            let tr = guard.ready();
            let (wns_fixed, tns_fixed) = tr.wns_tns_fixed(El::Late)?;
            let (wns_ps, tns_ps) = tr.wns_tns(El::Late);
            out.wns_fixed = match (out.wns_fixed, wns_fixed) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            out.wns_ps = match (out.wns_ps, wns_ps) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            out.tns_fixed = out.tns_fixed.saturating_add(tns_fixed);
            out.tns_ps += tns_ps;
            out.violators += tr.violating_count(El::Late) as u64;
        }
        Ok(out)
    }

    /// The trial placement a placed wire model times on, with the instances that a refresh
    /// put at the centroid of their fan-in; `None` for a lumped model.
    #[must_use]
    #[doc(hidden)]
    pub fn trial_overlay(&self) -> Option<&PlacementOverlay> {
        self.trial.as_ref().map(|t| &*t.overlay)
    }

    /// The timer the provider reads, for the queries that take `&mut` (lazy values). Do not
    /// change its design or constraints.
    #[doc(hidden)]
    pub fn timer_mut(&mut self) -> &mut Timer {
        &mut self.timer
    }

    /// The timer the provider reads.
    #[must_use]
    pub fn timer(&self) -> &Timer {
        &self.timer
    }

    fn module(&self, m: BModuleId) -> Result<&ModuleNets, Diagnostic> {
        self.nets.module(m).ok_or_else(|| {
            Diagnostic::new(
                SYN0704,
                format!("the literal table has no module {}", m.raw()),
            )
        })
    }

    /// The flat net of design net `n`.
    fn flat(&self, n: NetId) -> Result<u32, Diagnostic> {
        let d = &self.tables.d;
        let alive = n.raw() < d.nets.len() && d.nets.is_alive(n);
        alive
            .then(|| self.timer.graph_net(n))
            .flatten()
            .ok_or_else(|| {
                Diagnostic::new(
                    SYN0704,
                    format!(
                        "the literal table names net {} ({}), which the timed netlist lacks",
                        n.raw(),
                        self.net_text(n)
                    ),
                )
            })
    }

    fn net_text(&self, n: NetId) -> String {
        let d = &self.tables.d;
        if n.raw() >= d.nets.len() {
            return "no such net".to_owned();
        }
        d.name(*d.nets.name.get(n.raw())).to_owned()
    }

    /// The scenarios of the timer in order: a value that has no worst over the scenarios is
    /// read in each in turn and combined by the caller.
    fn each_scenario(&self) -> Vec<Scenario> {
        (0..self.timer.scenarios().len())
            .map(|i| Scenario(u16::try_from(i).unwrap_or(u16::MAX)))
            .collect()
    }

    /// The largest load of the sinks `vs` over the scenarios, in fF.
    fn max_load(&self, vs: &[u32]) -> Result<f64, Diagnostic> {
        let mut best: Option<f64> = None;
        for sc in self.each_scenario() {
            let x = self.timer.sinks_load_ff(sc, vs)?;
            best = Some(best.map_or(x, |b| b.max(x)));
        }
        Ok(best.unwrap_or(0.0))
    }

    /// The latest late arrival at `v` over its tags, edges and scenarios; NaN without one, and
    /// for a pin of the ideal clock network, which carries no data.
    fn arrival(&mut self, v: u32) -> Result<f64, Diagnostic> {
        if self.timer.clock_net().is_ideal(VertexId(v)) {
            return Ok(f64::NAN);
        }
        let mut best = f64::NAN;
        for sc in self.each_scenario() {
            let per = self.timer.arrival(VertexId(v), sc)?;
            for (_, a) in &per {
                for rf in Rf::ALL {
                    let x = a[El::Late.idx()][rf.idx()];
                    if x.is_finite() && (best.is_nan() || x > best) {
                        best = x;
                    }
                }
            }
        }
        Ok(best)
    }

    /// The earliest late required time at `v` over its tags, edges and scenarios that have one
    /// (infinite without one), and whether tags of different exception states give different
    /// required times there (one of them none), so the scalar is pessimistic for some launch.
    fn required(&mut self, v: u32) -> Result<(f64, bool), Diagnostic> {
        let mut best = f64::INFINITY;
        // The required time of each exception state: the earliest over its tags, edges and
        // scenarios (the exception states are those of the one mode of the timer).
        let mut by_state: std::collections::BTreeMap<u32, f64> = std::collections::BTreeMap::new();
        for sc in self.each_scenario() {
            let per = self.timer.required(VertexId(v), sc)?;
            let tags = self.timer.tags(sc)?;
            for (tag, r) in &per {
                let state = tags.get(*tag).map_or(ExcState::NONE, |t| t.exc).0;
                let mut t_best = f64::INFINITY;
                for rf in Rf::ALL {
                    let x = r[El::Late.idx()][rf.idx()];
                    if x.is_finite() {
                        t_best = t_best.min(x);
                    }
                }
                best = best.min(t_best);
                let e = by_state.entry(state).or_insert(f64::INFINITY);
                *e = e.min(t_best);
            }
        }
        let mut values = by_state.values();
        let first = values.next().copied();
        let mixed = first.is_some_and(|f| values.any(|x| x.to_bits() != f.to_bits()));
        Ok((best, mixed))
    }

    /// The setup slack of `v`, the worse edge; infinite without a constraint.
    fn pin_slack(&mut self, v: u32) -> Result<f64, Diagnostic> {
        let s = self.timer.slack(VertexId(v), Scenario::WORST, El::Late)?;
        Ok(s.map_or(f64::INFINITY, |[r, f]| r.min(f)))
    }

    /// The vertex of design pin `p`.
    fn pin_vertex(&self, p: u32) -> Option<u32> {
        self.timer.graph().vertex(SrcPin(p))
    }
}

/// Asks `wire` about every net of the timer; `SYN0703` for the first net it gives a wire.
fn check_wires(timer: &Timer, t: &Tables, wire: &dyn WireModel) -> Result<(), Diagnostic> {
    let g = timer.graph();
    for n in 0..g.nets.driver.len() {
        let sinks = g.nets.sinks.row(n);
        let pin_cap_ff: f64 = sinks
            .iter()
            .filter_map(|&v| t.pin_of(g.vertex_src[v as usize]))
            .map(|p| t.pin_cap(p))
            .sum();
        let shape = NetShape {
            sinks: u32::try_from(sinks.len()).unwrap_or(u32::MAX),
            pin_cap_ff,
        };
        if wire.net(&shape).is_some() {
            return Err(Diagnostic::new(
                SYN0703,
                format!(
                    "the wire model {} gives net {} a wire, and the provider times nets by \
                     their pins only",
                    wire.name(),
                    timer.net_name(u32::try_from(n).unwrap_or(u32::MAX))
                ),
            ));
        }
    }
    Ok(())
}

impl TimingProvider for NetlistTiming {
    fn delay(&self) -> DelayMode {
        self.opts.delay
    }

    fn wire(&self) -> &dyn WireModel {
        &*self.wire
    }

    fn bounds(&mut self, module: BModuleId, job: &Job) -> Result<Bounds, Diagnostic> {
        let e = self.module(module)?.clone();
        let gates: BTreeSet<u32> = e.gates.iter().map(|g| g.1.raw()).collect();
        // The nets that a gate of the module drives: a literal on one of them (a gate root or
        // a wire of the cover to one) is an output of the logic, never an input.
        // A literal has a net for each copy of its gate, copy 0 first; the net of a source comes
        // first and is no gate net, so only the last `gates_of(l)` rows are.
        let gate_nets: BTreeSet<u32> = e
            .nets
            .iter()
            .map(|(l, _)| *l)
            .filter(|l| e.is_gate(*l))
            .collect::<BTreeSet<Lit>>()
            .into_iter()
            .flat_map(|l| {
                let rows = e.nets_of(l);
                let skip = rows.len().saturating_sub(e.gates_of(l).len());
                rows[skip..].iter().map(|r| r.1.raw()).collect::<Vec<_>>()
            })
            .collect();
        let (mut inputs, mut arrival) = (Vec::new(), Vec::new());
        let (mut outputs, mut required, mut load) = (Vec::new(), Vec::new(), Vec::new());
        let mut partial = 0u64;
        for &(lit, net) in &e.nets {
            job.check()?;
            let f = self.flat(net)? as usize;
            let driver = self.timer.graph().nets.driver[f];
            if !gate_nets.contains(&net.raw()) {
                inputs.push(lit);
                arrival.push(if driver == NONE {
                    f64::NAN
                } else {
                    self.arrival(driver)?
                });
                continue;
            }
            let (sinks, outside) = self.cut_sinks(&e, &gates, net, f, driver);
            if sinks.is_empty() {
                continue;
            }
            let mut req = f64::INFINITY;
            let mut mixed = false;
            for v in sinks {
                let (r, x) = self.required(v)?;
                req = req.min(r);
                mixed |= x;
            }
            partial += u64::from(mixed);
            outputs.push(lit);
            required.push(req);
            load.push(self.max_load(&outside)?);
        }
        // The copies of a gate are rows of one literal: each keeps the load of its own net, and
        // all take the least required time of the copies, so a literal has one time.
        let mut k = 0;
        while k < outputs.len() {
            let n = outputs[k..]
                .iter()
                .take_while(|l| **l == outputs[k])
                .count();
            if n > 1 {
                let least = required[k..k + n]
                    .iter()
                    .copied()
                    .fold(f64::INFINITY, f64::min);
                required[k..k + n].fill(least);
            }
            k += n;
        }
        if partial > 0 && self.noted.insert(e.module.raw()) {
            self.notes.push(Diagnostic::new(
                SYN0701,
                format!(
                    "{partial} cut points of module {} keep the tighter required time of \
                     launches with different timing exceptions",
                    self.tables
                        .d
                        .name(*self.tables.d.modules.name.get(e.module.raw()))
                ),
            ));
        }
        Ok(Bounds {
            scenarios: 1,
            inputs,
            arrival,
            outputs,
            required,
            load,
        })
    }

    fn slack(&mut self, m: BModuleId, lits: &[Lit], job: &Job) -> Result<Vec<f64>, Diagnostic> {
        let e = self.module(m)?.clone();
        self.slack_in(&e, lits, job)
    }

    fn times(
        &mut self,
        m: BModuleId,
        gates: &[InstId],
        inputs: &[Lit],
        outputs: &[Lit],
        job: &Job,
    ) -> Result<Bounds, Diagnostic> {
        let e = self.module(m)?.clone();
        self.times_in(&e, gates, inputs, outputs, job)
    }
    fn region_bounds(&mut self, r: DpRegionId, job: &Job) -> Result<RegionBounds, Diagnostic> {
        let insts: Vec<u32> = self.tables.region_insts.get(r.raw()).collect();
        let in_region = |t: &Tables, s: SrcPin| {
            t.pin_of(s).is_some_and(|p| {
                let i = *t.d.pins.inst.get(p);
                *t.d.insts.dp_region.get(i.raw()) == Some(r)
            })
        };
        let mut ins: Vec<(u32, u32)> = Vec::new();
        let mut outs: Vec<(u32, u32)> = Vec::new();
        for &i in &insts {
            job.check()?;
            for p in self.tables.inst_pins.get(i) {
                let (Some(v), Some(net)) = (self.pin_vertex(p), *self.tables.d.pins.net.get(p))
                else {
                    continue;
                };
                let Some(f) = self.timer.graph_net(net) else {
                    continue;
                };
                let g = self.timer.graph();
                let f = f as usize;
                let driver = g.nets.driver[f];
                if driver == v {
                    let leaves = g
                        .nets
                        .sinks
                        .row(f)
                        .iter()
                        .any(|&s| !in_region(&self.tables, g.vertex_src[s as usize]));
                    if leaves {
                        outs.push((p, v));
                    }
                } else if driver == NONE || !in_region(&self.tables, g.vertex_src[driver as usize])
                {
                    ins.push((p, v));
                }
            }
        }
        ins.sort_unstable();
        outs.sort_unstable();
        let mut arrival = Vec::with_capacity(ins.len());
        for &(_, v) in &ins {
            arrival.push(self.arrival(v)?);
        }
        let mut required = Vec::with_capacity(outs.len());
        let mut slack = f64::INFINITY;
        for &(_, v) in &outs {
            required.push(self.required(v)?.0);
            slack = slack.min(self.pin_slack(v)?);
        }
        Ok(RegionBounds {
            scenarios: 1,
            inputs: ins.iter().map(|x| PinId::new(x.0)).collect(),
            arrival,
            outputs: outs.iter().map(|x| PinId::new(x.0)).collect(),
            required,
            slack: vec![slack],
        })
    }

    fn refresh(&mut self, db: &Db, nets: LitNets, job: &Job) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        if let Some(tr) = &self.trial {
            // The overlay is not part of the timer's incremental update: extend it with the
            // new instances and build the timer again.
            let tables = Tables::new(&snap);
            let ext = extend_overlay(&tables, &tr.overlay);
            let since = tr.extended + ext.added;
            let stale = stale_notes(&ext, since, tr.refresh_share);
            let overlay = Arc::new(ext.overlay);
            let (mut timer, mut notes) = Timer::new_placed(
                &snap,
                &*overlay,
                &mut sc_timing::Estimator::new(),
                &tr.knobs,
                &tr.wire_knobs,
                tr.buffered.as_ref(),
                job,
            )?;
            timer.update_full(job)?;
            notes.extend(timer.notes()?.iter().cloned());
            notes.extend(stale);
            check_wires(&timer, &tables, &*self.wire)?;
            self.timer = timer;
            self.tables = tables;
            self.nets = nets;
            self.noted.clear();
            self.notes = notes;
            if let Some(tr) = &mut self.trial {
                tr.overlay = overlay;
                tr.extended = since;
            }
            self.epoch = snap.epoch;
            return Ok(());
        }
        // The committed placement. A provider without a trial has no wire model
        // (`timing.wire = none`), so the estimator is not read.
        self.timer.sync(
            db,
            &sc_db::DesignPlacement::of(db.id(), &snap),
            &mut sc_timing::Estimator::new(),
            job,
        )?;
        self.timer.update_full(job)?;
        let tables = Tables::new(&snap);
        check_wires(&self.timer, &tables, &*self.wire)?;
        self.tables = tables;
        self.nets = nets;
        self.noted.clear();
        self.notes = self.timer.build_notes().to_vec();
        self.notes.extend(self.timer.notes()?.iter().cloned());
        self.epoch = snap.epoch;
        Ok(())
    }

    fn notes(&self) -> &[Diagnostic] {
        &self.notes
    }
}

impl NetlistTiming {
    /// [`TimingProvider::slack`] of the literals of `e`, which may be a copy of the module the
    /// table names.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn slack_in(
        &mut self,
        e: &ModuleNets,
        lits: &[Lit],
        job: &Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        let mut out = Vec::with_capacity(lits.len());
        // The k-th time `l` is asked for is the k-th copy of its gate (a literal asked once
        // per row of the table has each copy once); more asks than copies read the last one.
        let mut seen: BTreeMap<u32, usize> = BTreeMap::new();
        for &l in lits {
            job.check()?;
            let k = seen.entry(l.raw()).or_insert(0);
            let rows = e.nets_of(l);
            let net = rows.get(*k).or(rows.last()).map(|r| r.1);
            *k += 1;
            out.push(match net {
                Some(net) => self.driver_slack(net)?,
                None => f64::NAN,
            });
        }
        Ok(out)
    }

    /// The slack of the driver pin of each net of `nets`, in ps: `+inf` for a net without a
    /// driver, NaN for a net the timer does not know. Needs no literal table.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn net_slack(&mut self, nets: &[NetId], job: &Job) -> Result<Vec<f64>, Diagnostic> {
        let mut out = Vec::with_capacity(nets.len());
        for &n in nets {
            job.check()?;
            let known = n.raw() < self.tables.d.nets.len()
                && self.tables.d.nets.is_alive(n)
                && self.timer.graph_net(n).is_some();
            out.push(if known {
                self.driver_slack(n)?
            } else {
                f64::NAN
            });
        }
        Ok(out)
    }

    /// The slack of the driver of design net `net`.
    fn driver_slack(&mut self, net: NetId) -> Result<f64, Diagnostic> {
        let f = self.flat(net)? as usize;
        let driver = self.timer.graph().nets.driver[f];
        if driver == NONE {
            Ok(f64::INFINITY)
        } else {
            self.pin_slack(driver)
        }
    }

    /// [`TimingProvider::times`] of a region of `e`, which may be a copy of the module the
    /// table names.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn times_in(
        &mut self,
        e: &ModuleNets,
        gates: &[InstId],
        inputs: &[Lit],
        outputs: &[Lit],
        job: &Job,
    ) -> Result<Bounds, Diagnostic> {
        let region: BTreeSet<u32> = gates.iter().map(|i| i.raw()).collect();
        let mut arrival = Vec::with_capacity(inputs.len());
        for &l in inputs {
            job.check()?;
            let Some(net) = e.net(l) else {
                arrival.push(f64::NAN);
                continue;
            };
            let f = self.flat(net)? as usize;
            let driver = self.timer.graph().nets.driver[f];
            arrival.push(if driver == NONE {
                f64::NAN
            } else {
                self.arrival(driver)?
            });
        }
        let (mut required, mut load) = (Vec::new(), Vec::new());
        for &l in outputs {
            job.check()?;
            // The copy of the gate that is in the region. The nets of a literal are the net of
            // a source first (when the gates are a buffer tree on it) and then one for each
            // gate.
            let rows = e.nets_of(l);
            let skip = rows.len().saturating_sub(e.gates_of(l).len());
            let in_region = e
                .gates_of(l)
                .iter()
                .position(|g| region.contains(&g.1.raw()))
                .and_then(|k| rows.get(skip + k))
                .map(|r| r.1);
            let Some(net) = in_region.or_else(|| e.net(l)) else {
                required.push(f64::INFINITY);
                load.push(0.0);
                continue;
            };
            let f = self.flat(net)? as usize;
            let driver = self.timer.graph().nets.driver[f];
            let (sinks, _) = self.cut_sinks(e, &region, net, f, driver);
            let mut req = f64::INFINITY;
            for &v in &sinks {
                req = req.min(self.required(v)?.0);
            }
            required.push(req);
            load.push(self.max_load(&sinks)?);
        }
        Ok(Bounds {
            scenarios: 1,
            inputs: inputs.to_vec(),
            arrival,
            outputs: outputs.to_vec(),
            required,
            load,
        })
    }
}

impl NetlistTiming {
    /// The vertices of the cut-point sinks of design net `net` of module `e` (flat net `f`,
    /// driver vertex `driver`), ascending: see the module comment. Second, those of them
    /// outside the module (output ports, the pins behind instances and output ports), ascending.
    fn cut_sinks(
        &self,
        e: &ModuleNets,
        gates: &BTreeSet<u32>,
        net: NetId,
        f: usize,
        driver: u32,
    ) -> (Vec<u32>, Vec<u32>) {
        let t = &self.tables;
        let module: ModuleId = e.module;
        let mut out: BTreeSet<u32> = BTreeSet::new();
        let mut boundary = t
            .net_ports
            .get(net.raw())
            .any(|p| *t.d.ports.module.get(p) == module && *t.d.ports.dir.get(p) != PortDir::Input);
        for p in t.net_pins.get(net.raw()) {
            let i = *t.d.pins.inst.get(p);
            match *t.d.insts.master.get(i.raw()) {
                MasterRef::Module(_) => boundary = true,
                MasterRef::LibCell(_) => {
                    if gates.contains(&i.raw()) {
                        continue;
                    }
                    if let Some(v) = self.pin_vertex(p)
                        && v != driver
                        && !self.timer.clock_net().is_ideal(VertexId(v))
                    {
                        out.insert(v);
                    }
                }
            }
        }
        let mut outside: BTreeSet<u32> = BTreeSet::new();
        if boundary {
            let g = self.timer.graph();
            for &s in g.nets.sinks.row(f) {
                let local = t
                    .pin_of(g.vertex_src[s as usize])
                    .and_then(|p| t.leaf_inst(p))
                    .is_some_and(|i| *t.d.insts.parent.get(i.raw()) == module);
                if !local && !self.timer.clock_net().is_ideal(VertexId(s)) {
                    out.insert(s);
                    outside.insert(s);
                }
            }
        }
        (out.into_iter().collect(), outside.into_iter().collect())
    }
}

#[cfg(test)]
#[path = "provider_tests.rs"]
mod tests;
