//! [`Timing`]: the view of the netlist timer that synthesis, the remap and the repair commands read.
//!
//! A value holds the state of one regime. The [`GainView`] is one [`Timer`] on the netlist of a
//! snapshot in the gain [`crate::Regime`], bound to the database so that [`GainView::sync`] patches it
//! with the commits that follow, plus the pin tables of the nets and ports; every value is read
//! from one timer state after one update. The [`PlacedView`] is the timer of the knobs of a
//! repair command with the estimator of its wires; it crosses steps. The reads of a region
//! round ([`RegionTimer`]) are one body for both (`region`): [`GainView`] in the gain regime,
//! [`PlacedRegions`] over the placed view with the wires of the placement.
//!
//! The boundary of a region is given by nets: the leaves feed the logic of the region, the
//! roots are the nets it drives. The arrival of a leaf is the latest late arrival over the tags
//! and edges at the driver pin of its flat net, over the scenarios with a setup check; `NaN`
//! where none reaches it and for a pin of the ideal clock network, which carries no data. The required time of a root
//! is the earliest over its sinks that are no gate of the region: the input pins of the other
//! cells on the net, and, when the net leaves the module through an output port or an instance
//! of another module, every sink of the flat net outside the module. A flat net has one driver,
//! so the walks over flat nets cost the region once. Pins of the ideal clock network carry no
//! data: they have no arrival and are no sinks.
//!
//! The scalar of a pin: the latest late arrival over its tags and edges; the earliest late
//! required time over its tags and edges that have one. Pin slack is the timer's, the worse
//! edge, the worst over the scenarios with a setup check.
//!
//! Work and memory: the pin tables (pins by net, ports by net) are built once per snapshot in
//! one pass over each table and patched by the rows a commit changed; a query costs its region
//! and the sinks of its nets, never the design.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_core::id::{Epoch, InstId, ModuleId, NetId};
use craft_db::{Db, Design, DesignPlacement, MasterRef, PlacementView, Snapshot};
use craft_kernel::{Env, Job, Refresh};

use crate::boundary::Seeding;
use crate::drc::{DrcNets, DrcReport, LimitMargin};
use crate::graph::NONE;
use crate::incr::IncrStats;
use crate::para::ParaStats;
use crate::regime::regime;
use crate::source::SrcPin;
use crate::{El, Estimator, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

mod metrics;
mod region;
pub use metrics::record_rows;
pub use region::PlacedRegions;

/// The slack of the driver pin of net `n` in the view `tr` of one scenario: NaN when the timer
/// does not know the net, `+inf` for a net without a driver or a constraint.
fn net_slack_at(d: &Design, tr: &crate::TimingReady<'_>, n: NetId) -> f64 {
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

/// `read(view, k)` for `k` in `0..n` in parallel, once for each scenario of `scs` with the view
/// of that scenario, combined by the worst (the least; NaN is no value).
fn worst_ready<F>(
    timer: &mut Timer,
    scs: &[Scenario],
    n: usize,
    read: F,
) -> Result<Vec<f64>, Diagnostic>
where
    F: Fn(&crate::TimingReady<'_>, usize) -> f64 + Sync,
{
    let mut out: Vec<f64> = vec![f64::NAN; n];
    for &sc in scs {
        let guard = timer.timing_ready(sc)?;
        let tr = guard.ready();
        let part = craft_kernel::map_range(n, |k| read(&tr, k));
        for (o, x) in out.iter_mut().zip(part) {
            if !x.is_nan() && (o.is_nan() || x < *o) {
                *o = x;
            }
        }
    }
    Ok(out)
}

/// Rows `(key, value)` sorted by key, read by key range, with an overlay: the rows of the keys
/// a commit changed replace the built rows of those keys.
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

    /// The bytes of the rows and of the overlay.
    fn bytes(&self) -> u64 {
        let rows = self.rows.len() * size_of::<(u32, u32)>();
        let over: usize = self.over.values().map(|r| r.len() * size_of::<u32>()).sum();
        (rows + over) as u64
    }
}

/// What the view reads from the design besides the timer.
struct Tables {
    d: Design,
    /// Live pins by net.
    net_pins: Index,
    /// Live ports by net.
    net_ports: Index,
}

impl Tables {
    fn new(snap: &Snapshot) -> Tables {
        let d = snap.design.clone();
        let mut net_pins = Vec::new();
        for p in 0..d.pins.len() {
            if !*d.pins.alive.get(p) {
                continue;
            }
            if let Some(n) = *d.pins.net.get(p) {
                net_pins.push((n.raw(), p));
            }
        }
        let mut net_ports = Vec::new();
        for p in 0..d.ports.len() {
            if d.ports.is_alive(craft_core::id::PortId::new(p))
                && let Some(n) = d.ports.net_of(craft_core::id::PortId::new(p))
            {
                net_ports.push((n.raw(), p));
            }
        }
        Tables {
            d,
            net_pins: Index::new(net_pins),
            net_ports: Index::new(net_ports),
        }
    }

    /// Patches the rows by what a commit changed (`dirty`, from `Db::changes_since`) in the
    /// design `new`: the rows of the nets the commit touched are made again from the old rows
    /// and the new design. Returns `false` and changes nothing for a change it cannot take: a
    /// bulk edit, a library change or a change of a module instance.
    ///
    /// Work: the changed instances and nets and the length of their old rows; the port rows are
    /// made again only for the nets a port was connected, taken off or deleted on.
    fn patch(&mut self, new: &Design, dirty: &craft_db::Dirty) -> bool {
        if dirty.netlist || dirty.library {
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
        // The pins of the changed instances.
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
                        let id = craft_core::id::PortId::new(p);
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
        for (n, row) in net_rows {
            self.net_pins.set(n, row);
        }
        for (n, row) in port_rows {
            self.net_ports.set(n, row);
        }
        true
    }

    /// The bytes of the two tables (the design is shared with the snapshot).
    fn bytes(&self) -> u64 {
        self.net_pins.bytes() + self.net_ports.bytes()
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
}

/// The figures of the timer at its latest sync: the worst (over the scenarios) and total
/// negative (summed over them) setup slack, in fixed point (what two states compare by) and in ps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Figures {
    /// The worst slack at `crate::path::TNS_SCALE`; `None` without a timed endpoint.
    pub wns_fixed: Option<i64>,
    /// The total negative slack at the same scale.
    pub tns_fixed: i64,
    /// The worst slack in ps.
    pub wns_ps: Option<f64>,
    /// The total negative slack in ps.
    pub tns_ps: f64,
    /// The part of `tns_ps` on endpoints of the kind `EndKind::Boundary` (the pins that end at
    /// the required times of the other side of a block boundary): 0 for a timer with no seeds.
    pub tns_boundary_ps: f64,
    /// The endpoints with a negative setup slack, summed over the scenarios.
    pub violators: u64,
}

/// The times at the boundary of a region, in ps, one entry per leaf and per root in the order
/// asked.
#[derive(Clone, Debug, PartialEq)]
pub struct BoundaryTimes {
    /// The latest late arrival at the driver of each leaf; NaN where no arrival reaches it.
    pub arrival: Vec<f64>,
    /// The earliest late required time at the sinks of each root; `+inf` without one.
    pub required: Vec<f64>,
    /// The late load in fF of the sinks of each root, the larger edge.
    pub load_ff: Vec<f64>,
}

/// The timer reads of one round of the region engine (`sc_synth::rewrite`): the slack of the
/// gates that seed the regions, the times at the boundary of each region, the constant nets
/// and the sync after a commit of the round. The engine reads the timer of its regime through
/// this trait only, so one round loop serves every regime: [`GainView`] is the gain regime,
/// [`PlacedRegions`] the placed one.
/// A round holds the timer while its covers run in parallel, so the timer is `Sync`; every read
/// is serial.
pub trait RegionTimer: Sync {
    /// The slack of each instance given by the output nets of `outs`: the least over its nets,
    /// NaN for an instance none of whose nets the timer knows.
    ///
    /// # Errors
    /// The errors of the timer.
    fn inst_slack(&mut self, outs: &[&[NetId]], job: &Job) -> Result<Vec<f64>, Diagnostic>;

    /// The delay in ps of the worst setup path, which the band of a round may be a share of.
    /// `None` without a timed endpoint.
    ///
    /// # Errors
    /// The errors of the timer.
    fn worst_path_delay_ps(&mut self) -> Result<Option<f64>, Diagnostic>;

    /// The times at the boundary of the region of `inside` instances of `module`: the arrival
    /// at each leaf net (`None`: NaN) and the required time and load at each root net (`None`:
    /// no required time, no load). The sinks that count for a root are those of its net that
    /// are no instance of `inside`.
    ///
    /// # Errors
    /// `TIM0824` for a net the timed netlist lacks; the errors of the timer.
    fn boundary(
        &mut self,
        module: ModuleId,
        inside: &[InstId],
        leaves: &[Option<NetId>],
        roots: &[Option<NetId>],
        job: &Job,
    ) -> Result<BoundaryTimes, Diagnostic>;

    /// Whether design net `n` is a constant of the timer.
    fn is_constant(&self, n: NetId) -> bool;

    /// Brings the timer and its tables to the latest snapshot of `db`. Work: the edit.
    ///
    /// # Errors
    /// The errors of the timer.
    fn sync(&mut self, db: &Db, job: &Job) -> Result<(), Diagnostic>;
}

impl RegionTimer for GainView {
    fn inst_slack(&mut self, outs: &[&[NetId]], job: &Job) -> Result<Vec<f64>, Diagnostic> {
        GainView::inst_slack(self, outs, job)
    }

    fn worst_path_delay_ps(&mut self) -> Result<Option<f64>, Diagnostic> {
        GainView::worst_path_delay_ps(self)
    }

    fn boundary(
        &mut self,
        module: ModuleId,
        inside: &[InstId],
        leaves: &[Option<NetId>],
        roots: &[Option<NetId>],
        job: &Job,
    ) -> Result<BoundaryTimes, Diagnostic> {
        GainView::boundary(self, module, inside, leaves, roots, job)
    }

    fn is_constant(&self, n: NetId) -> bool {
        GainView::is_constant(self, n)
    }

    fn sync(&mut self, db: &Db, job: &Job) -> Result<(), Diagnostic> {
        GainView::sync(self, db, job)
    }
}

/// Every value a [`Timing`] is built with: the knobs of its key.
///
/// A gain reader (`synthesize`, the remap, the datapath trial) takes the knobs of its step
/// ([`TimingKey::of`]), with no strip bound and one timer; a repair command names the bound and
/// the reference path of the tests.
#[derive(Clone, Debug, PartialEq)]
pub struct TimingKey {
    /// The timer knobs.
    pub tk: TimingKnobs,
    /// The wire knobs.
    pub wk: WireKnobs,
    /// The nets with at least this many load terminals get the strip bound of their wire
    /// (`Estimator::bounded`, `TIM0419`).
    pub bound: u32,
    /// A new estimator and timer at every call.
    pub per_call: bool,
    /// `run.self_check`: the timer checks the resolutions that its edits kept against one
    /// global resolution at the end of the step ([`Timer::check_kept_resolution`]).
    pub self_check: bool,
    /// A timer of a top with cut blocks (`true`) or rooted at a block (`false`), with the
    /// times of the other side of the boundary ([`crate::boundary`]); `None` for a whole
    /// design. A key with a unit is equal to another when the boundary is the same value (the
    /// same `Arc`, never a deep comparison), so a lease is reused only for the unit that made
    /// it. The timer builds again on every sync ([`Timer::new_seeded`]); the seeding has the
    /// limits of the exchange (ideal clocks; a wire model only when every cut pin has a place in
    /// the placement of the view, the placed view of a trial overlay).
    pub unit: Option<(bool, Seeding)>,
}

impl TimingKey {
    /// The key of a gain reader: the timer and wire knobs of `env`, no strip bound, one timer.
    ///
    /// # Errors
    /// The errors of reading the knobs.
    pub fn of(env: &Env) -> Result<TimingKey, Diagnostic> {
        Ok(TimingKey {
            tk: TimingKnobs::from_values(&env.knobs)?,
            wk: WireKnobs::from_values(&env.knobs)?,
            bound: 0,
            per_call: false,
            self_check: craft_kernel::self_check_requested(&env.knobs)?,
            unit: None,
        })
    }
}

/// What steers the design-rule queries, set again by every read and no part of the key: the
/// fanout limit a net with none takes and what the repair multiplies the limits by. Commands
/// that differ only in them share one timer.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// The fanout limit a net with none takes.
    pub fanout_fallback: Option<f64>,
    /// What the repair multiplies the limits by.
    pub margin: LimitMargin,
}

/// The timer view of synthesis and of the repair commands: see the module. A value holds the
/// state of one regime, so a query of the other regime does not compile: [`Timing::gain`] gives
/// the [`GainView`], [`Timing::placed`] the [`PlacedView`].
pub struct Timing {
    key: TimingKey,
    /// The epoch of the value when it is empty or placed.
    epoch: Epoch,
    state: State,
}

enum State {
    /// Made by the manager, nothing built yet.
    Empty,
    Gain(Box<GainView>),
    Placed(Box<PlacedView>),
}

/// The view of the gain regime (no wire, no buffered-net model): the timer, the pin tables and
/// the queries of the synthesis steps. It never crosses a step.
pub struct GainView {
    timer: Timer,
    tables: Tables,
    /// The `APP1439` notes of the regime for the knobs the view was built with.
    model_notes: Vec<Diagnostic>,
    notes: Vec<Diagnostic>,
    epoch: Epoch,
    /// The step that built the view has ended: it is built again, never served.
    crossed: bool,
    /// Builds of the tables after the first: syncs whose commit the patch could not take.
    table_rebuilds: u64,
}

/// The view of the placed setup: the timer of the knobs of the command, with the estimator of
/// its wires. It is what the repair commands read, on a netlist with positions or without.
pub struct PlacedView {
    timer: Timer,
    para: Estimator,
    /// The statistics of the timer and of the estimator at the last record.
    seen: (IncrStats, ParaStats),
    /// The timers built since the value was made (one for the command; the reference path builds
    /// at every call).
    built: u64,
    /// Whether the last call timed the committed placement of the database.
    committed: bool,
    /// Whether the next call serves the notes of the timer again: the value crossed the end of
    /// a step, and the next step has not seen them.
    notes_due: bool,
    /// Whether a holder gave the value back since the last call: the next call reads the notes
    /// of the values again and serves them when they differ from `served`.
    values_due: bool,
    /// The notes of the values of the timer as they were last served.
    served: Vec<Diagnostic>,
}

impl State {
    fn gain(&mut self) -> Result<&mut GainView, Diagnostic> {
        match self {
            State::Gain(g) => Ok(g),
            _ => Err(wrong_state("gain")),
        }
    }

    fn placed(&mut self) -> Result<&mut PlacedView, Diagnostic> {
        match self {
            State::Placed(p) => Ok(p),
            _ => Err(wrong_state("placed")),
        }
    }
}

fn wrong_state(want: &str) -> Diagnostic {
    Diagnostic::new(
        crate::codes::INVARIANT,
        format!("the timing view is not in the {want} state after it was made so"),
    )
}

/// The build notes of the timer and those of its values, once its values are up to date.
fn timer_notes(t: &mut Timer) -> Result<Vec<Diagnostic>, Diagnostic> {
    let mut notes = t.build_notes().to_vec();
    notes.extend(t.notes()?.iter().cloned());
    Ok(notes)
}

impl std::fmt::Debug for Timing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let built = match &self.state {
            State::Placed(p) => p.built,
            _ => 0,
        };
        f.debug_struct("Timing")
            .field("per_call", &self.key.per_call)
            .field("built", &built)
            .finish_non_exhaustive()
    }
}

impl craft_kernel::Rollback for Timing {}

impl craft_kernel::Analysis for Timing {
    const NAME: &'static str = "timing";
    const CROSSES_STEPS: bool = true;
    type Scope = ();
    type Knobs = TimingKey;

    /// An empty value: a gain reader calls [`Timing::gain`], a repair command [`Timing::placed`].
    fn build(db: &Db, _: &mut Env, &(): &(), key: &TimingKey) -> Result<Timing, Diagnostic> {
        Ok(Timing {
            key: key.clone(),
            epoch: db.snapshot().epoch,
            state: State::Empty,
        })
    }

    fn epoch(&self) -> Epoch {
        match &self.state {
            State::Gain(g) => g.epoch,
            _ => self.epoch,
        }
    }

    fn bytes(&self) -> u64 {
        match &self.state {
            State::Empty => 0,
            State::Gain(g) => g.timer.value_bytes() + g.tables.bytes(),
            State::Placed(p) => p.timer.value_bytes() + p.para.bytes(),
        }
    }

    /// A gain value is served and synced inside the step that built it and built again after
    /// it (`cross_step`): its notes are those of the env of the step that made it. A placed value is served as it is when it was given back at the epoch of the
    /// database, last read at the committed placement, and is not in the partial mode of
    /// `rebuffer`, which leaves part of the forward frontier pending.
    fn current(&self, snap: &Snapshot) -> bool {
        match &self.state {
            State::Empty => self.epoch == snap.epoch,
            State::Gain(g) => !g.crossed && g.epoch == snap.epoch,
            State::Placed(p) => {
                !self.key.per_call
                    && p.committed
                    && self.epoch == snap.epoch
                    && !p.timer.is_partial()
            }
        }
    }

    /// A placed value syncs the timer and the estimator to the committed placement of `db`,
    /// charged to the meter, ends the partial mode and brings the propagation the sync left
    /// pending up to date, so the value is what a build and a full update on this snapshot give.
    /// An empty value, a gain value of an earlier step, the reference path of the tests and a value last timed at a trial
    /// overlay are built again.
    fn sync(&mut self, db: &Db, env: &mut Env) -> Result<Refresh, Diagnostic> {
        if let State::Gain(g) = &mut self.state {
            if g.crossed || db.changes_since(g.epoch).is_none() {
                return Ok(Refresh::Rebuild);
            }
            g.sync(db, &env.job)?;
            return Ok(Refresh::Synced);
        }
        let State::Placed(p) = &mut self.state else {
            return Ok(Refresh::Rebuild);
        };
        if self.key.per_call || !p.committed {
            return Ok(Refresh::Rebuild);
        }
        let snap = db.snapshot();
        let job = Timing::meter(&env.job);
        let at = DesignPlacement::of(db.id(), &snap);
        p.timer.end_partial(&job)?;
        p.timer.sync(db, &at, &mut p.para, &job)?;
        p.timer.update(&job)?;
        self.epoch = snap.epoch;
        // The work of this sync belongs to no round of the next step.
        p.seen = p.now();
        Ok(Refresh::Synced)
    }

    /// A holder gave the value back: the next holder reads the notes of the values again and
    /// gets them when they are not the ones last served, so a wire fallback or a count that an
    /// edit of this holder caused is raised in the step, and an unchanged note is not repeated.
    fn settle(&mut self, _: Epoch) {
        if let State::Placed(p) = &mut self.state {
            p.values_due = true;
        }
    }

    /// A placed value that is kept for the next step serves the notes of its timer again with
    /// the first call of that step, so the notes of a step do not depend on whether its timer
    /// was built or kept. Inside a step the build notes are raised once: a second holder of the
    /// same step (the next pass of the command) gets only the notes of the values that changed.
    ///
    /// A placed value whose estimator holds a table (`timing.wire = table`) does not cross: the
    /// table is of the placement and the route of the step that made it, and the next step
    /// builds its own.
    fn cross_step(&mut self) {
        match &mut self.state {
            State::Gain(g) => g.crossed = true,
            State::Placed(p) if p.para.table().is_some() => self.state = State::Empty,
            State::Placed(p) => p.notes_due = true,
            State::Empty => {}
        }
    }

    /// With `run.self_check` on, the placed timer checks the resolutions that its edits kept or
    /// patched: one global resolution of the constraints, compared with the kept one
    /// ([`Timer::check_kept_resolution`]), once at the end of the step, and only when an edit
    /// kept or patched one since the last check; when an edit patched one, the whole check of a
    /// fresh build against the timer ([`Timer::check_patched`]) instead. The timer is brought
    /// to the design as the step left it first; a timer that must be built again has no kept
    /// resolution.
    fn end_step(&mut self, db: &Db, env: &mut Env) -> Result<(), Diagnostic> {
        if !self.key.self_check || self.key.per_call {
            return Ok(());
        }
        match &self.state {
            State::Placed(p) if p.committed => {}
            _ => return Ok(()),
        }
        let snap = db.snapshot();
        if self.epoch != snap.epoch && matches!(self.sync(db, env)?, Refresh::Rebuild) {
            return Ok(());
        }
        let State::Placed(p) = &mut self.state else {
            return Ok(());
        };
        let at = DesignPlacement::of(db.id(), &snap);
        p.timer
            .check_patched(&snap, &at, &p.para, &Timing::meter(&env.job))
    }
}

impl Timing {
    /// A view with the timer knobs of `env`, bound to nothing yet: [`Timing::gain`] or
    /// [`Timing::placed`] builds it.
    ///
    /// # Errors
    /// The errors of reading the knobs.
    pub fn new(db: &Db, env: &Env) -> Result<Timing, Diagnostic> {
        Ok(Timing {
            key: TimingKey::of(env)?,
            epoch: db.snapshot().epoch,
            state: State::Empty,
        })
    }

    /// The view of the gain regime on the latest snapshot of `db` (at the committed
    /// placement), with the timer knobs of `env`: built here unless this value holds it already.
    /// Bring it to a later snapshot with [`GainView::sync`].
    ///
    /// # Errors
    /// The errors of reading the knobs, of [`Timer::from_db_buffered`] and of
    /// [`Timer::update_full`].
    pub fn gain(&mut self, db: &Db, env: &Env) -> Result<&mut GainView, Diagnostic> {
        if !matches!(self.state, State::Gain(_)) {
            self.state = State::Gain(Box::new(GainView::build(db, env, &self.key)?));
        }
        self.state.gain()
    }

    /// The view of the `job` that every charge of a timer of a repair command goes to: the
    /// meter of this analysis, never the budget of the step. A caller that reads the timer with
    /// a job of its own (`Timer::forward_ready`, `Timer::bring_partial`) passes this.
    #[must_use]
    pub fn meter(job: &Job) -> Job {
        job.meter(<Timing as craft_kernel::Analysis>::NAME)
    }

    /// The placed view at the latest snapshot of `db` and the positions of `at` (the trial
    /// overlay, or the committed placement), and the notes of a build (of the build and of its
    /// full update); none after a sync. Values may be pending after a sync: read them through
    /// the guards of the timer. The work of the call is not recorded. A view that was built in
    /// the gain state is built again.
    ///
    /// A netlist with no position is read here too, with the tables of the command and no wire:
    /// the rules read of the pass `logical_trees`, the stage `buffer` with `topology = logical` and
    /// `synthesize` with `buffering = logical`, never the gain state, which treats a net above
    /// the gain target as an ideal tree and so hides the overloaded nets that a rule check must
    /// see. This is the one exception to the choice of the regime by the state; it goes when
    /// those commands move onto the engine.
    ///
    /// # Errors
    /// The errors of the build, of its update and of `Timer::sync`.
    pub fn placed(
        &mut self,
        db: &Db,
        at: &dyn PlacementView,
        rules: Rules,
        job: &Job,
    ) -> Result<(&mut PlacedView, Vec<Diagnostic>), Diagnostic> {
        let meter = Timing::meter(job);
        let committed = at.id() == DesignPlacement::id_of(db.id());
        let notes = if let State::Placed(p) = &mut self.state {
            p.committed = committed;
            p.refresh(db, at, &self.key, rules, &meter)?
        } else {
            let (p, notes) = PlacedView::build(db, at, &self.key, rules, &meter, committed)?;
            self.state = State::Placed(Box::new(p));
            notes
        };
        self.epoch = db.snapshot().epoch;
        Ok((self.state.placed()?, notes))
    }

    /// Records the work of the timer and of the estimator since the last record as the
    /// metrics `prefix.*` of `round`. A value that was never read placed has done none.
    pub fn record(&mut self, env: &mut Env, prefix: &str, round: u32) {
        if let State::Placed(p) = &mut self.state {
            let now = p.now();
            let was = std::mem::replace(&mut p.seen, now);
            record_rows(env, prefix, round, &was, &now);
        }
    }
}

impl PlacedView {
    /// The first timer of the value, with the notes of its build and full update.
    fn build(
        db: &Db,
        at: &dyn PlacementView,
        key: &TimingKey,
        rules: Rules,
        job: &Job,
        committed: bool,
    ) -> Result<(PlacedView, Vec<Diagnostic>), Diagnostic> {
        let mut para = Estimator::bounded(key.bound);
        let (mut timer, notes) = PlacedView::timer_for(db, at, &mut para, key, rules, job)?;
        let served = timer.notes()?.to_vec();
        let view = PlacedView {
            timer,
            para,
            seen: (IncrStats::default(), ParaStats::default()),
            built: 1,
            committed,
            notes_due: false,
            values_due: false,
            served,
        };
        Ok((view, notes))
    }

    /// A timer for the latest snapshot: a fresh one on the per-call path, one bound to `db`
    /// otherwise, with the rules set and its values brought up to date.
    fn timer_for(
        db: &Db,
        at: &dyn PlacementView,
        para: &mut Estimator,
        key: &TimingKey,
        rules: Rules,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        let mut t = match (&key.unit, key.per_call) {
            // A top with cut blocks (or a block) with the times of the other side at the
            // boundary, under the wire model of the placement: every cut pin has its place in
            // `at`. Its sync is a rebuild.
            (Some(unit), _) => {
                Timer::from_db_seeded(db, at, para, &key.tk, &key.wk, unit.clone(), job)?.0
            }
            (None, true) => {
                let like = &mut para.fresh();
                Timer::new_placed(&db.snapshot(), at, like, &key.tk, &key.wk, None, job)?.0
            }
            (None, false) => Timer::from_db(db, at, para, &key.tk, &key.wk, job)?.0,
        };
        t.set_fanout_fallback(rules.fanout_fallback);
        t.set_limit_margin(rules.margin);
        t.update_full(job)?;
        let notes = timer_notes(&mut t)?;
        Ok((t, notes))
    }

    /// The next call on a value that holds a timer: a timer of its own on the per-call path, a
    /// sync otherwise. Returns the notes of the build, or of the timer again at the first call of
    /// a step that got the value from the step before, or the notes of the values at the first
    /// call of a holder when the edits since the last holder changed them; none otherwise.
    fn refresh(
        &mut self,
        db: &Db,
        at: &dyn PlacementView,
        key: &TimingKey,
        rules: Rules,
        job: &Job,
    ) -> Result<Vec<Diagnostic>, Diagnostic> {
        if key.per_call {
            let (t, notes) = PlacedView::timer_for(db, at, &mut self.para, key, rules, job)?;
            self.timer = t;
            self.seen = (IncrStats::default(), ParaStats::default());
            self.built += 1;
            return Ok(notes);
        }
        // What steers the design-rule queries is the caller's, not the timer's.
        self.timer.set_fanout_fallback(rules.fanout_fallback);
        self.timer.set_limit_margin(rules.margin);
        self.timer.sync(db, at, &mut self.para, job)?;
        let step = std::mem::take(&mut self.notes_due);
        if !step && !std::mem::take(&mut self.values_due) {
            return Ok(Vec::new());
        }
        self.values_due = false;
        let values = self.timer.notes()?.to_vec();
        let changed = values != self.served;
        if changed {
            self.served.clone_from(&values);
        }
        if step {
            let mut notes = self.timer.build_notes().to_vec();
            notes.extend(values);
            return Ok(notes);
        }
        Ok(if changed { values } else { Vec::new() })
    }

    fn now(&self) -> (IncrStats, ParaStats) {
        (self.timer.incr_stats(), self.para.stats())
    }

    /// The timer, for the edit loops that read and move it.
    pub fn timer(&mut self) -> &mut Timer {
        &mut self.timer
    }

    /// The timer with the estimator of its wires, for a move judged by [`Timer::evaluate`] on
    /// the wires of the committed placement. Do not change the design or the constraints of
    /// the timer.
    pub fn timer_and_wires(&mut self) -> (&mut Timer, &mut Estimator) {
        (&mut self.timer, &mut self.para)
    }

    /// The design-rule violations of `nets` in the first scenario (the forward pass only, no
    /// required times).
    ///
    /// # Errors
    /// As `Timer::drc_ready`.
    pub fn design_rules(&mut self, nets: DrcNets) -> Result<DrcReport, Diagnostic> {
        Ok(self
            .timer
            .drc_ready(Scenario(0))?
            .ready()
            .design_rules(nets))
    }
}

impl GainView {
    /// The timer and the tables on the latest snapshot of `db`, in the regime of its design at
    /// the committed placement.
    fn build(db: &Db, env: &Env, key: &TimingKey) -> Result<GainView, Diagnostic> {
        let snap = db.snapshot();
        let at = DesignPlacement::of(db.id(), &snap);
        let regime = regime(&snap.design, &at);
        let knobs = regime.knobs(&key.tk);
        let (mut timer, _) = match &key.unit {
            None => Timer::from_db_buffered(
                db,
                &at,
                &mut Estimator::new(),
                &knobs,
                &key.wk,
                None,
                &env.job,
            )?,
            Some(unit) => Timer::from_db_seeded(
                db,
                &at,
                &mut Estimator::new(),
                &knobs,
                &key.wk,
                unit.clone(),
                &env.job,
            )?,
        };
        timer.update_full(&env.job)?;
        let mut view = GainView {
            timer,
            tables: Tables::new(&snap),
            model_notes: regime.notes(&env.knobs),
            notes: Vec::new(),
            epoch: snap.epoch,
            crossed: false,
            table_rebuilds: 0,
        };
        view.take_notes()?;
        Ok(view)
    }

    /// The notes of the view: those of its regime, then those of the timer.
    fn take_notes(&mut self) -> Result<(), Diagnostic> {
        self.notes = self.model_notes.clone();
        self.notes.extend(timer_notes(&mut self.timer)?);
        Ok(())
    }

    /// Brings the timer and the pin tables to the latest snapshot of `db`: `Timer::sync`, then
    /// `Timer::update`, never `update_full`. The tables are an overlay of the rows that the
    /// commits since the last sync changed (read from the change log of `db`), laid over the
    /// built rows; a change the overlay cannot take builds the tables again, counted in
    /// [`GainView::table_rebuilds`]. Work: the edit.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn sync(&mut self, db: &Db, job: &Job) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        if snap.epoch == self.epoch {
            return Ok(());
        }
        let patched_from = self.epoch;
        self.timer.sync(
            db,
            &craft_db::DesignPlacement::of(db.id(), &snap),
            &mut crate::Estimator::new(),
            job,
        )?;
        self.timer.update(job)?;
        let patched = db
            .changes_since(patched_from)
            .is_some_and(|d| self.tables.patch(&snap.design, &d));
        if !patched {
            self.tables = Tables::new(&snap);
            self.table_rebuilds += 1;
        }
        self.epoch = snap.epoch;
        self.take_notes()
    }

    /// The `APP1439` notes of the regime alone: what a step that reads no other note of the
    /// timer raises.
    #[must_use]
    pub fn model_notes(&self) -> &[Diagnostic] {
        &self.model_notes
    }

    /// The notes of the view: the `APP1439` notes of its regime (a knob the regime fixes was
    /// given another value), then those of the timer build and update.
    #[must_use]
    pub fn notes(&self) -> &[Diagnostic] {
        &self.notes
    }

    /// Whether design net `n` is a constant of the timer: tied to 0 or 1, or driven by a tie
    /// cell. A net the timer does not know is not.
    #[must_use]
    pub fn is_constant(&self, n: NetId) -> bool {
        region::Reads::is_constant(&self.timer, n)
    }

    /// The cells and nets the constraints mark `set_dont_touch`.
    #[must_use]
    pub fn dont_touch(&self) -> craft_db::dont_touch::DontTouch {
        self.timer.dont_touch()
    }

    /// The gain unit of the tree regime of a net that `cell` drives: the timer's own, the one
    /// source of the regime for the recovery of the step.
    #[must_use]
    pub fn tree_unit_ff(&self, cell: craft_core::id::LibCellId) -> f64 {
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
        region::max_load(&self.timer, &self.scenarios(), &ports)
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

    /// The driver-pin slack of each net, the worst over the scenarios, after one `timing_ready`
    /// per scenario: `+inf` for a net without a driver, NaN for a net the timer does not know;
    /// the reads, the lookup of the driver vertex included, run in parallel, results in net
    /// order.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn net_slack(&mut self, nets: &[NetId], job: &Job) -> Result<Vec<f64>, Diagnostic> {
        job.check()?;
        let scs = self.scenarios();
        let (timer, tables) = (&mut self.timer, &self.tables);
        let d = &tables.d;
        worst_ready(timer, &scs, nets.len(), |tr, k| {
            net_slack_at(d, tr, nets[k])
        })
    }

    /// The slack of each instance given by the output nets of `outs`: the least over its nets,
    /// the worst over the scenarios, NaN for an instance none of whose nets the timer knows.
    /// One `timing_ready` per scenario; the work of every instance runs in parallel, one slot
    /// per instance.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn inst_slack(&mut self, outs: &[&[NetId]], job: &Job) -> Result<Vec<f64>, Diagnostic> {
        let scs = self.scenarios();
        self.reads(&scs).inst_slack(outs, job)
    }

    /// The setup figures after one `timing_ready` per scenario: the worst slack is the worst
    /// over the scenarios, the total negative slack is the sum over them.
    ///
    /// # Errors
    /// The errors of the timer and `TIM0001` when a slack does not fit the fixed point.
    pub fn figures(&mut self) -> Result<Figures, Diagnostic> {
        let scs = self.scenarios();
        self.reads(&scs).figures()
    }

    /// The delay in ps of the worst setup path over the scenarios
    /// ([`Timer::worst_path_delay`]). `None` without a timed endpoint.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn worst_path_delay_ps(&mut self) -> Result<Option<f64>, Diagnostic> {
        self.timer.worst_path_delay(Scenario::WORST, El::Late)
    }

    /// The times at the boundary of the region of `inside` instances of `module`: the arrival
    /// at each leaf net (`None`: NaN) and the required time and load at each root net (`None`:
    /// no required time, no load). The sinks that count for a root are those of its net that
    /// are no instance of `inside`.
    ///
    /// # Errors
    /// `TIM0824` for a net the timed netlist lacks; the errors of the timer.
    pub fn boundary(
        &mut self,
        module: ModuleId,
        inside: &[InstId],
        leaves: &[Option<NetId>],
        roots: &[Option<NetId>],
        job: &Job,
    ) -> Result<BoundaryTimes, Diagnostic> {
        let scs = self.scenarios();
        self.reads(&scs)
            .boundary(module, inside, leaves, roots, job)
    }

    /// The reads of a region round on this view: the scenarios `scs` ([`GainView::scenarios`]),
    /// no wire.
    fn reads<'a>(&'a mut self, scs: &'a [Scenario]) -> region::Reads<'a> {
        region::Reads {
            timer: &mut self.timer,
            tables: &self.tables,
            scs,
            wires: false,
        }
    }

    /// The timer, for the queries that take `&mut` (a move judged by [`Timer::evaluate`]). Do
    /// not change its design or constraints.
    #[doc(hidden)]
    pub fn timer_mut(&mut self) -> &mut Timer {
        &mut self.timer
    }

    /// The scenarios the late reads of the view take the worst over, in order: those with
    /// `setup = true`, as `Timer::slack(v, Scenario::WORST, El::Late)` reads them. A scenario
    /// that covers hold only has no late side to read.
    #[must_use]
    pub fn scenarios(&self) -> Vec<Scenario> {
        self.timer
            .scenario_list(Scenario::WORST, Some(El::Late))
            .unwrap_or_default()
            .into_iter()
            .map(Scenario)
            .collect()
    }
}

#[cfg(test)]
#[path = "view_tests.rs"]
mod tests;
