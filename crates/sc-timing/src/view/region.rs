//! The reads of a region round ([`RegionTimer`]) in one place, for both regimes, and the view of
//! the placed regime ([`PlacedRegions`]).
//!
//! [`Reads`] is a timer, the pin tables and the scenarios a read takes the worst over. The gain
//! view and the placed view both read through it, so the slack of a gate, the sinks a region
//! cuts off a root, their load and the scalar of a pin are one body each. The two regimes differ
//! in two values only:
//!
//! - the scenarios: the gain view takes the worst over the scenarios with a setup check, the
//!   placed view reads the first scenario, as the repair commands do;
//! - the wires (`Reads::wires`, the placed view): see [`Reads::boundary`].

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_core::id::{Epoch, InstId, ModuleId, NetId};
use craft_db::{Db, DesignPlacement, MasterRef, PortDir};
use craft_kernel::Job;

use super::{
    BoundaryTimes, Figures, RegionTimer, Rules, Tables, Timing, net_slack_at, worst_ready,
};
use crate::codes::NET_NOT_TIMED;
use crate::graph::NONE;
use crate::source::SrcPin;
use crate::{El, Rf, Scenario, Timer, VertexId};

/// The scenario the placed view reads: the first, as the repair commands do.
const FIRST: [Scenario; 1] = [Scenario(0)];

/// One timer with the pin tables of its design and the scenarios its late reads take the worst
/// over: what every read of a region round goes through.
pub(super) struct Reads<'a> {
    pub(super) timer: &'a mut Timer,
    pub(super) tables: &'a Tables,
    pub(super) scs: &'a [Scenario],
    /// Whether the boundary of a region carries the wires of the placement.
    pub(super) wires: bool,
}

/// The largest load of the sinks `vs` over the scenarios `scs`, in fF: the input capacitances
/// of the pins and the load of the output ports among them, no wire.
pub(super) fn max_load(timer: &Timer, scs: &[Scenario], vs: &[u32]) -> Result<f64, Diagnostic> {
    let mut best: Option<f64> = None;
    for &sc in scs {
        let x = timer.sinks_load_ff(sc, vs)?;
        best = Some(best.map_or(x, |b| b.max(x)));
    }
    Ok(best.unwrap_or(0.0))
}

impl Reads<'_> {
    /// The slack of each instance given by the output nets of `outs`: the least over its nets,
    /// the worst over the scenarios, NaN for an instance none of whose nets the timer knows.
    /// One `timing_ready` per scenario; the work of every instance runs in parallel, one slot
    /// per instance.
    pub(super) fn inst_slack(
        &mut self,
        outs: &[&[NetId]],
        job: &Job,
    ) -> Result<Vec<f64>, Diagnostic> {
        job.check()?;
        let d = &self.tables.d;
        worst_ready(self.timer, self.scs, outs.len(), |tr, k| {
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
    pub(super) fn figures(&mut self) -> Result<Figures, Diagnostic> {
        let mut out = Figures::default();
        for &sc in self.scs {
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
            out.tns_boundary_ps += tr.tns_of_kind(El::Late, crate::checks::EndKind::Boundary);
            out.violators += tr.violating_count(El::Late) as u64;
        }
        Ok(out)
    }

    /// Whether design net `n` is a constant of the timer: tied to 0 or 1, or driven by a tie
    /// cell. A net the timer does not know is not.
    pub(super) fn is_constant(timer: &Timer, n: NetId) -> bool {
        timer
            .graph_net(n)
            .is_some_and(|f| timer.graph().nets.tie[f as usize])
    }

    /// The times at the boundary of the region of `inside` instances of `module`: see
    /// [`RegionTimer::boundary`].
    ///
    /// Without wires (the gain regime) the arrival of a leaf is that of the driver pin of its
    /// net, the required time of a root the earliest of the sinks the region cuts off, and its
    /// load their pins and ports.
    ///
    /// With wires (the placed regime) the three values are those the placed timer has at the
    /// pins of the region, so the cover is asked for the times its cells meet on the placement:
    ///
    /// - the arrival of a leaf is the latest over the input pins of the region on its net, so
    ///   it holds the wire from the driver of the leaf to the region (the driver pin when no
    ///   pin of the region has an arrival);
    /// - the required time of a root is the earliest over the sinks the region cuts off of the
    ///   required time of the sink less the wire delay to it (the arrival of the sink less that
    ///   of the driver of the root, never negative);
    /// - the load of a root is the pins and ports of those sinks plus the wire capacitance of
    ///   its net as the timer has it now: the load at the driver less the pins and ports of
    ///   all its sinks.
    ///
    /// What the wire values are not: the wire of a root is that of the whole net as it is
    /// placed now, the part to the sinks inside the region included, and the new driver of a
    /// root sits where its cell is placed after the cover, not where the old driver is. The
    /// judge of the round reads the timer after the splice, so the estimate decides the cover
    /// only.
    pub(super) fn boundary(
        &mut self,
        module: ModuleId,
        inside: &[InstId],
        leaves: &[Option<NetId>],
        roots: &[Option<NetId>],
        job: &Job,
    ) -> Result<BoundaryTimes, Diagnostic> {
        let region: BTreeSet<u32> = inside.iter().map(|i| i.raw()).collect();
        let at_pins = if self.wires {
            self.leaf_pin_arrivals(inside, leaves)?
        } else {
            BTreeMap::new()
        };
        let mut arrival = Vec::with_capacity(leaves.len());
        for &leaf in leaves {
            job.check()?;
            let Some(net) = leaf else {
                arrival.push(f64::NAN);
                continue;
            };
            let f = self.flat(net)? as usize;
            let driver = self.timer.graph().nets.driver[f];
            let at_driver = if driver == NONE {
                f64::NAN
            } else {
                self.arrival(driver)?
            };
            // A leaf with no arrival at its driver carries no data: it stays without one.
            arrival.push(match at_pins.get(&net.raw()) {
                Some(&a) if !at_driver.is_nan() && a > at_driver => a,
                _ => at_driver,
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
            let sinks = self.cut_sinks(module, &region, net, f, driver);
            let at_driver = if self.wires && driver != NONE {
                self.arrival(driver)?
            } else {
                f64::NAN
            };
            let mut req = f64::INFINITY;
            for &v in &sinks {
                let mut r = self.required(v)?;
                if at_driver.is_finite() && r.is_finite() {
                    let a = self.arrival(v)?;
                    if a.is_finite() && a > at_driver {
                        r -= a - at_driver;
                    }
                }
                req = req.min(r);
            }
            required.push(req);
            let wire = if self.wires {
                self.wire_cap(f, driver)?
            } else {
                0.0
            };
            // The load of a seeded endpoint on the net (the top's side of a block port) is no
            // sink of it.
            let seeded = self.timer.seeded_load_ff(f);
            load_ff.push(max_load(self.timer, self.scs, &sinks)? + wire + seeded);
        }
        Ok(BoundaryTimes {
            arrival,
            required,
            load_ff,
        })
    }

    /// The latest late arrival at the input pins of the instances `inside` on each of the nets
    /// `leaves`, by net; a net none of whose pins has an arrival has no entry. Work: the pins of
    /// the region.
    fn leaf_pin_arrivals(
        &mut self,
        inside: &[InstId],
        leaves: &[Option<NetId>],
    ) -> Result<BTreeMap<u32, f64>, Diagnostic> {
        let nets: BTreeSet<u32> = leaves.iter().flatten().map(|n| n.raw()).collect();
        let mut out: BTreeMap<u32, f64> = BTreeMap::new();
        for &i in inside {
            let pins = self.tables.d.pins_of(i);
            for p in pins {
                let Some(n) = *self.tables.d.pins.net.get(p.raw()) else {
                    continue;
                };
                if !nets.contains(&n.raw()) {
                    continue;
                }
                let Some(v) = self.pin_vertex(p.raw()) else {
                    continue;
                };
                let a = self.arrival(v)?;
                if a.is_nan() {
                    continue;
                }
                let e = out.entry(n.raw()).or_insert(a);
                if a > *e {
                    *e = a;
                }
            }
        }
        Ok(out)
    }

    /// The wire capacitance in fF of flat net `f` with the driver vertex `driver` as the timer
    /// has it: the late load at the driver less the pins and ports of every sink of the net, the
    /// largest over the scenarios; 0 for a net with no driver or no wire model.
    fn wire_cap(&self, f: usize, driver: u32) -> Result<f64, Diagnostic> {
        if driver == NONE {
            return Ok(0.0);
        }
        let sinks = self.timer.graph().nets.sinks.row(f);
        let mut best = 0.0_f64;
        for &sc in self.scs {
            let Some(total) = self.timer.driven_load(sc, VertexId(driver))? else {
                continue;
            };
            let pins = self.timer.sinks_load_ff(sc, sinks)?;
            best = best.max(total - pins);
        }
        Ok(best)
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
        d.net_name(n).into_owned()
    }

    /// The latest late arrival at `v` over its tags, edges and scenarios; NaN without one, and
    /// for a pin of the ideal clock network, which carries no data.
    fn arrival(&mut self, v: u32) -> Result<f64, Diagnostic> {
        if self.timer.clock_net().is_member(VertexId(v)) {
            return Ok(f64::NAN);
        }
        let mut best = f64::NAN;
        for &sc in self.scs {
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

    /// The earliest late required time at `v` over its tags, edges and scenarios that have
    /// one; infinite without one.
    fn required(&mut self, v: u32) -> Result<f64, Diagnostic> {
        let mut best = f64::INFINITY;
        for &sc in self.scs {
            let per = self.timer.required(VertexId(v), sc)?;
            for (_, r) in &per {
                for rf in Rf::ALL {
                    let x = r[El::Late.idx()][rf.idx()];
                    if x.is_finite() {
                        best = best.min(x);
                    }
                }
            }
        }
        Ok(best)
    }

    /// The vertex of design pin `p`.
    fn pin_vertex(&self, p: u32) -> Option<u32> {
        self.timer.graph().vertex(SrcPin(p))
    }

    /// The vertices of the sinks of design net `net` of `module` (flat net `f`, driver vertex
    /// `driver`) that no instance of `gates` holds, ascending, with those outside the module
    /// (output ports, the pins behind instances and output ports) when the net leaves it.
    fn cut_sinks(
        &self,
        module: ModuleId,
        gates: &BTreeSet<u32>,
        net: NetId,
        f: usize,
        driver: u32,
    ) -> Vec<u32> {
        let t = self.tables;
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
                        && !self.timer.clock_net().is_member(VertexId(v))
                    {
                        out.insert(v);
                    }
                }
            }
        }
        if boundary {
            let g = self.timer.graph();
            for &s in g.nets.sinks.row(f) {
                let local = t
                    .pin_of(g.vertex_src[s as usize])
                    .and_then(|p| t.leaf_inst(p))
                    .is_some_and(|i| *t.d.insts.parent.get(i.raw()) == module);
                if !local && !self.timer.clock_net().is_member(VertexId(s)) {
                    out.insert(s);
                }
            }
        }
        out.into_iter().collect()
    }
}

/// The view of the placed regime for a region round: the timer of a repair command at the
/// committed placement (the placed state of a [`Timing`]), with the pin tables of its design.
/// It is the [`RegionTimer`] of a round on a placed netlist, so the regions of the round are
/// timed with the wires of the placement (`Reads::boundary` with wires). Every read is of the
/// first scenario, as the repair commands read the timer.
///
/// Work and memory: the pin tables are built once (one pass over the pins and the ports) and
/// patched by the rows a commit changed; a query costs its region and the sinks of its nets.
pub struct PlacedRegions<'a> {
    timing: &'a mut Timing,
    rules: Rules,
    tables: Tables,
    epoch: Epoch,
    table_rebuilds: u64,
    /// See [`PlacedRegions::hold_required`].
    hold_ps: f64,
}

impl<'a> PlacedRegions<'a> {
    /// The view on the latest snapshot of `db` at its committed placement, and the notes of a
    /// timer build (none when `timing` held the timer already).
    ///
    /// # Errors
    /// The errors of [`Timing::placed`] and of the update of the timer.
    pub fn new(
        timing: &'a mut Timing,
        db: &Db,
        rules: Rules,
        job: &Job,
    ) -> Result<(PlacedRegions<'a>, Vec<Diagnostic>), Diagnostic> {
        let snap = db.snapshot();
        let at = DesignPlacement::of(db.id(), &snap);
        let (view, notes) = timing.placed(db, &at, rules, job)?;
        view.timer.update(&Timing::meter(job))?;
        let tables = Tables::new(&snap);
        Ok((
            PlacedRegions {
                timing,
                rules,
                tables,
                epoch: snap.epoch,
                table_rebuilds: 0,
                hold_ps: 0.0,
            },
            notes,
        ))
    }

    /// The timer, for the reads of the caller that are no region read (the clocks of the
    /// constraints, the marks of `set_dont_touch`). Do not change its design or constraints.
    ///
    /// # Errors
    /// `TIM0001` when the value left the placed state.
    pub fn timer(&mut self) -> Result<&mut Timer, Diagnostic> {
        Ok(&mut self.timing.state.placed()?.timer)
    }

    /// The setup figures of the first scenario, in fixed point and in ps.
    ///
    /// # Errors
    /// The errors of the timer and `TIM0001` when a slack does not fit the fixed point.
    pub fn figures(&mut self) -> Result<Figures, Diagnostic> {
        let tables = &self.tables;
        let timer = &mut self.timing.state.placed()?.timer;
        Reads {
            timer,
            tables,
            scs: &FIRST,
            wires: true,
        }
        .figures()
    }

    /// Whether a pin of instance `i` is a member of the clock network. Work: the pins of the
    /// instance.
    ///
    /// # Errors
    /// `TIM0001` when the value left the placed state.
    pub fn on_clock_network(&mut self, i: InstId) -> Result<bool, Diagnostic> {
        let pins = self.tables.d.pins_of(i);
        let timer = self.timer()?;
        Ok(pins.iter().any(|p| {
            timer
                .graph()
                .vertex(SrcPin(p.raw()))
                .is_some_and(|v| timer.clock_net().is_member(VertexId(v)))
        }))
    }

    /// The number of design-rule violations (transition, capacitance, fanout) on the nets
    /// `nets` in the first scenario, as `Timer::design_rules` counts them for every net; a net
    /// the timer does not have counts nothing. Work: the pins of the nets and the untimed cone
    /// behind them (`DrcReady::design_rules_of`), never the design.
    ///
    /// # Errors
    /// `TIM0001` when the value left the placed state; the errors of `Timer::drc_ready`.
    pub fn rule_violations(&mut self, nets: &[NetId]) -> Result<u64, Diagnostic> {
        let timer = self.timer()?;
        let flat: BTreeSet<u32> = nets.iter().filter_map(|&n| timer.graph_net(n)).collect();
        let flat: Vec<u32> = flat.into_iter().collect();
        let guard = timer.drc_ready(Scenario(0))?;
        Ok(guard.ready().design_rules_of(&flat).records.len() as u64)
    }

    /// The number of design-rule violations of the whole design in the first scenario
    /// (`Timer::design_rules` over every net but the ideal clock network). One pass over the
    /// design.
    ///
    /// # Errors
    /// `TIM0001` when the value left the placed state; the errors of `Timer::drc_ready`.
    pub fn all_rule_violations(&mut self) -> Result<u64, Diagnostic> {
        let timer = self.timer()?;
        let guard = timer.drc_ready(Scenario(0))?;
        Ok(guard
            .ready()
            .design_rules(crate::drc::DrcNets::All)
            .records
            .len() as u64)
    }

    /// Makes the required time of every root that [`RegionTimer::boundary`] gives later by
    /// `ps` (0 gives the times of the timer). With `ps` the distance of the worst slack plus a
    /// band below zero, a root whose slack is above the band is asked for the slack of the band
    /// only, so a cover is not made faster there than the band needs, and a root in the band
    /// still misses its time and gets the fastest cover.
    pub fn hold_required(&mut self, ps: f64) {
        self.hold_ps = ps;
    }

    /// The builds of the pin tables after the first.
    #[must_use]
    pub fn table_rebuilds(&self) -> u64 {
        self.table_rebuilds
    }
}

impl RegionTimer for PlacedRegions<'_> {
    fn inst_slack(&mut self, outs: &[&[NetId]], job: &Job) -> Result<Vec<f64>, Diagnostic> {
        let tables = &self.tables;
        let timer = &mut self.timing.state.placed()?.timer;
        Reads {
            timer,
            tables,
            scs: &FIRST,
            wires: true,
        }
        .inst_slack(outs, job)
    }

    fn worst_path_delay_ps(&mut self) -> Result<Option<f64>, Diagnostic> {
        self.timer()?.worst_path_delay(FIRST[0], El::Late)
    }

    fn boundary(
        &mut self,
        module: ModuleId,
        inside: &[InstId],
        leaves: &[Option<NetId>],
        roots: &[Option<NetId>],
        job: &Job,
    ) -> Result<BoundaryTimes, Diagnostic> {
        let hold = self.hold_ps;
        let tables = &self.tables;
        let timer = &mut self.timing.state.placed()?.timer;
        let mut at = Reads {
            timer,
            tables,
            scs: &FIRST,
            wires: true,
        }
        .boundary(module, inside, leaves, roots, job)?;
        if hold != 0.0 {
            for r in &mut at.required {
                *r += hold;
            }
        }
        Ok(at)
    }

    fn is_constant(&self, n: NetId) -> bool {
        match &self.timing.state {
            super::State::Placed(p) => Reads::is_constant(&p.timer, n),
            _ => false,
        }
    }

    /// Brings the timer to the latest snapshot of `db` at its committed placement
    /// ([`Timing::placed`], then `Timer::update`) and patches the pin tables by the rows the
    /// commits since the last sync changed; a change the patch cannot take builds the tables
    /// again ([`PlacedRegions::table_rebuilds`]). Work: the edit.
    fn sync(&mut self, db: &Db, job: &Job) -> Result<(), Diagnostic> {
        let snap = db.snapshot();
        if snap.epoch == self.epoch {
            return Ok(());
        }
        let at = DesignPlacement::of(db.id(), &snap);
        let (view, _) = self.timing.placed(db, &at, self.rules, job)?;
        view.timer.update(&Timing::meter(job))?;
        let patched = db
            .changes_since(self.epoch)
            .is_some_and(|d| self.tables.patch(&snap.design, &d));
        if !patched {
            self.tables = Tables::new(&snap);
            self.table_rebuilds += 1;
        }
        self.epoch = snap.epoch;
        Ok(())
    }
}
