//! [`Timing`]: the view of the netlist timer that synthesis and the remap read.
//!
//! One [`Timer`] on the netlist of a snapshot in the [`Regime`] of the design (the gain
//! regime), bound to the database so that [`Timing::sync`] patches it with the commits that
//! follow, plus the pin tables of the nets and ports. Every value is read from one timer state
//! after one update.
//!
//! The boundary of a region is given by nets: the leaves feed the logic of the region, the
//! roots are the nets it drives. The arrival of a leaf is the latest late arrival over the tags
//! and edges at the driver pin of its flat net, scenarios included; `NaN` where none reaches it
//! and for a pin of the ideal clock network, which carries no data. The required time of a root
//! is the earliest over its sinks that are no gate of the region: the input pins of the other
//! cells on the net, and, when the net leaves the module through an output port or an instance
//! of another module, every sink of the flat net outside the module. A flat net has one driver,
//! so the walks over flat nets cost the region once. Pins of the ideal clock network carry no
//! data: they have no arrival and are no sinks.
//!
//! The scalar of a pin: the latest late arrival over its tags and edges; the earliest late
//! required time over its tags and edges that have one. Pin slack is the timer's, the worse
//! edge, the worst over the scenarios.
//!
//! Work and memory: the pin tables (pins by net, ports by net) are built once per snapshot in
//! one pass over each table and patched by the rows a commit changed; a query costs its region
//! and the sinks of its nets, never the design.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_core::id::{Epoch, InstId, ModuleId, NetId};
use sc_core::names::NameLookup;
use sc_db::{Db, Design, MasterRef, PortDir, Snapshot};
use sc_kernel::{Env, Job};

use crate::codes::NET_NOT_TIMED;
use crate::graph::NONE;
use crate::prop::tags::ExcState;
use crate::regime::{Regime, regime};
use crate::source::SrcPin;
use crate::{El, Rf, Scenario, Timer, TimingKnobs, VertexId, WireKnobs};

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
        let part = sc_kernel::map_range(n, |k| read(&tr, k));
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
            if d.ports.is_alive(sc_core::id::PortId::new(p))
                && let Some(n) = d.ports.net_of(sc_core::id::PortId::new(p))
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
    fn patch(&mut self, new: &Design, dirty: &sc_db::Dirty) -> bool {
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

/// The timer view of synthesis: see the module.
pub struct Timing {
    timer: Timer,
    tables: Tables,
    regime: Regime,
    notes: Vec<Diagnostic>,
    epoch: Epoch,
    /// Builds of the tables after the first: syncs whose commit the patch could not take.
    table_rebuilds: u64,
}

impl sc_kernel::Rollback for Timing {}

impl sc_kernel::Analysis for Timing {
    const NAME: &'static str = "timing";
    const CROSSES_STEPS: bool = false;
    type Scope = ();
    type Knobs = sc_api::knob::KnobValues;

    fn build(
        db: &Db,
        env: &mut Env,
        &(): &(),
        _: &sc_api::knob::KnobValues,
    ) -> Result<Timing, Diagnostic> {
        Timing::new(db, env)
    }

    fn epoch(&self) -> Epoch {
        self.epoch
    }

    /// Not counted: a value of this type never crosses a step, so no figure is reported.
    fn bytes(&self) -> u64 {
        0
    }

    fn sync(&mut self, db: &Db, env: &mut Env) -> Result<sc_kernel::Refresh, Diagnostic> {
        if db.changes_since(self.epoch).is_none() {
            return Ok(sc_kernel::Refresh::Rebuild);
        }
        Timing::sync(self, db, &env.job)?;
        Ok(sc_kernel::Refresh::Synced)
    }
}

impl Timing {
    /// The view of the latest snapshot of `db` in the regime of its design, with the timer
    /// knobs of `env`, bound to `db` so that [`Timing::sync`] patches it.
    ///
    /// # Errors
    /// The errors of reading the knobs, of [`Timer::from_db_buffered`] and of
    /// [`Timer::update_full`].
    pub fn new(db: &Db, env: &Env) -> Result<Timing, Diagnostic> {
        let tk = TimingKnobs::from_values(&env.knobs)?;
        let wk = WireKnobs::from_values(&env.knobs)?;
        let snap = db.snapshot();
        let regime = regime(&snap.design);
        let k = regime.knobs(&tk);
        let (mut timer, mut notes) = Timer::from_db_buffered(
            db,
            &sc_db::DesignPlacement::of(db.id(), &snap),
            &mut crate::Estimator::new(),
            &k,
            &wk,
            None,
            &env.job,
        )?;
        timer.update_full(&env.job)?;
        notes.extend(timer.notes()?.iter().cloned());
        Ok(Timing {
            timer,
            tables: Tables::new(&snap),
            regime,
            notes,
            epoch: snap.epoch,
            table_rebuilds: 0,
        })
    }

    /// The regime of the view.
    #[must_use]
    pub fn regime(&self) -> Regime {
        self.regime
    }

    /// The notes of the timer build and update.
    #[must_use]
    pub fn notes(&self) -> &[Diagnostic] {
        &self.notes
    }

    /// Brings the timer and the pin tables to the latest snapshot of `db`: `Timer::sync`, then
    /// `Timer::update`, never `update_full`. The tables are an overlay of the rows that the
    /// commits since the last sync changed (read from the change log of `db`), laid over the
    /// built rows; a change the overlay cannot take builds the tables again, counted in
    /// [`Timing::table_rebuilds`]. Work: the edit.
    ///
    /// # Errors
    /// The errors of the timer.
    pub fn sync(&mut self, db: &Db, job: &Job) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        if snap.epoch == self.epoch {
            return Ok(());
        }
        self.timer.sync(
            db,
            &sc_db::DesignPlacement::of(db.id(), &snap),
            &mut crate::Estimator::new(),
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
        self.notes = self.timer.build_notes().to_vec();
        self.notes.extend(self.timer.notes()?.iter().cloned());
        Ok(())
    }

    /// Whether design net `n` is a constant of the timer: tied to 0 or 1, or driven by a tie
    /// cell. A net the timer does not know is not.
    #[must_use]
    pub fn is_constant(&self, n: NetId) -> bool {
        self.timer
            .graph_net(n)
            .is_some_and(|f| self.timer.graph().nets.tie[f as usize])
    }

    /// The cells and nets the constraints mark `set_dont_touch`.
    #[must_use]
    pub fn dont_touch(&self) -> sc_db::dont_touch::DontTouch {
        self.timer.dont_touch()
    }

    /// The gain unit of the tree regime of a net that `cell` drives: the timer's own, the one
    /// source of the regime for the recovery of the step.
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
        let d = &self.tables.d;
        worst_ready(&mut self.timer, &scs, nets.len(), |tr, k| {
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
        job.check()?;
        let scs = self.scenarios();
        let d = &self.tables.d;
        worst_ready(&mut self.timer, &scs, outs.len(), |tr, k| {
            let mut worst = f64::NAN;
            for &n in outs[k] {
                let x = net_slack_at(d, tr, n);
                if !x.is_nan() && (worst.is_nan() || x < worst) {
                    worst = x;
                }
            }
            worst
        })
    }

    /// The setup figures after one `timing_ready` per scenario: the worst slack is the worst
    /// over the scenarios, the total negative slack is the sum over them.
    ///
    /// # Errors
    /// The errors of the timer and `TIM0001` when a slack does not fit the fixed point.
    pub fn figures(&mut self) -> Result<Figures, Diagnostic> {
        let mut out = Figures::default();
        for sc in self.scenarios() {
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
        let region: BTreeSet<u32> = inside.iter().map(|i| i.raw()).collect();
        let mut arrival = Vec::with_capacity(leaves.len());
        for &leaf in leaves {
            job.check()?;
            let Some(net) = leaf else {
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
        let (mut required, mut load_ff) = (Vec::with_capacity(roots.len()), Vec::new());
        for &root in roots {
            job.check()?;
            let Some(net) = root else {
                required.push(f64::INFINITY);
                load_ff.push(0.0);
                continue;
            };
            let f = self.flat(net)? as usize;
            let driver = self.timer.graph().nets.driver[f];
            let (sinks, _) = self.cut_sinks(module, &region, net, f, driver);
            let mut req = f64::INFINITY;
            for &v in &sinks {
                req = req.min(self.required(v)?.0);
            }
            required.push(req);
            load_ff.push(self.max_load(&sinks)?);
        }
        Ok(BoundaryTimes {
            arrival,
            required,
            load_ff,
        })
    }

    /// The timer, for the queries that take `&mut` (a move judged by [`Timer::evaluate`]). Do
    /// not change its design or constraints.
    #[doc(hidden)]
    pub fn timer_mut(&mut self) -> &mut Timer {
        &mut self.timer
    }

    /// The timer the view reads.
    #[must_use]
    pub fn timer(&self) -> &Timer {
        &self.timer
    }

    /// The scenarios of the timer in order: a value that has no worst over the scenarios is
    /// read in each in turn and combined by the caller.
    #[must_use]
    pub fn scenarios(&self) -> Vec<Scenario> {
        (0..self.timer.scenarios().len())
            .map(|i| Scenario(u16::try_from(i).unwrap_or(u16::MAX)))
            .collect()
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
                    NET_NOT_TIMED,
                    format!(
                        "net {} ({}) is not in the timed netlist",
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

    /// The largest load of the sinks `vs` over the scenarios, in fF.
    fn max_load(&self, vs: &[u32]) -> Result<f64, Diagnostic> {
        let mut best: Option<f64> = None;
        for sc in self.scenarios() {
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
        for sc in self.scenarios() {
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
        let mut by_state: BTreeMap<u32, f64> = BTreeMap::new();
        for sc in self.scenarios() {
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

    /// The vertex of design pin `p`.
    fn pin_vertex(&self, p: u32) -> Option<u32> {
        self.timer.graph().vertex(SrcPin(p))
    }

    /// The vertices of the sinks of design net `net` of `module` (flat net `f`, driver vertex
    /// `driver`) that no instance of `gates` holds, ascending. Second, those of them outside
    /// the module (output ports, the pins behind instances and output ports), ascending.
    fn cut_sinks(
        &self,
        module: ModuleId,
        gates: &BTreeSet<u32>,
        net: NetId,
        f: usize,
        driver: u32,
    ) -> (Vec<u32>, Vec<u32>) {
        let t = &self.tables;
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
#[path = "view_tests.rs"]
mod tests;
