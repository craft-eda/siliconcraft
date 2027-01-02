//! The design-rule check: [`DrcReady::design_rules`] (`timing.drc`).
//!
//! Three classes, each against a limit that is the tighter of the SDC limits that apply to the
//! pin and the Liberty limit of the pin:
//!
//! - transition: the late slew of every pin of a net (the driver and its sinks), per edge,
//!   against `set_max_transition` and `max_transition`, else `default_max_transition`;
//! - capacitance: the late load of the net a driver pin drives, the larger edge, against
//!   `set_max_capacitance` and `max_capacitance`, else `default_max_capacitance`;
//! - fanout: the fanout load of the sinks of a driver pin against `set_max_fanout` and
//!   `max_fanout`, else `default_max_fanout`; a driver with no fanout limit is not checked.
//!
//! The check never reads the buffered-net model: it exists to check real nets, so a query goes
//! through [`DrcReady`], which [`Timer::drc_ready`] refuses (`TIM0721`) on a timer with the model,
//! and `timing.drc` and the stage `buffer` build with the model off. Nets of ideal networks (`set_ideal_network`) are
//! skipped and counted, and so are the nets of the ideal clock network (`DrcNets::All`) and constant nets (a tied net or a tie cell output does not
//! switch and has no slew). The result is in net order, the driver first, then the sinks in
//! the order of the graph; it holds the violations only and its size is that of the violations.
//! The work is one pass over the nets: the cost per net is its number of pins and the number
//! of limits on the pins of the net, and the working set is the index of the limits.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_db::constraints::PathClass;
use craft_kernel::Job;

use crate::codes::{
    DRC_ASSUMED_FANOUT_LOAD, DRC_BUFFERED, DRC_CAPACITANCE, DRC_CLOCK_SKIPPED,
    DRC_CONSTANT_SKIPPED, DRC_FANOUT, DRC_IDEAL_SKIPPED, DRC_NO_FANOUT_LIMIT, DRC_NO_SLEW,
    DRC_TRANSITION, DRC_UNSETTLED, DRC_UNTIMED_SLEW,
};
use crate::cons::{DrcClass, DrcLimit, DrcScope};
use crate::graph::{NONE, Values};
use crate::prop::NetHop;
use crate::prop::untimed::{LocalSlews, Untimed, untimed_slews};
use crate::scenario::Held;
use crate::source::PinKind;
use crate::timer::Timer;
use crate::types::{ClockId, El, Rf, Scenario, VertexId};
use crate::wire::{Fallback, FallbackLog};
use craft_core::id::{LibCellId, PinId};

/// Where a limit comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitSource {
    /// `set_max_*` on the pin or port.
    SdcPin,
    /// `set_max_*` on a clock whose paths reach the pin.
    SdcClock,
    /// `set_max_*` on the design.
    SdcDesign,
    /// The attribute of the pin in the Liberty file.
    LibertyPin,
    /// The `default_max_*` of the Liberty file.
    LibertyDefault,
    /// The fallback fanout limit of the caller ([`Timer::set_fanout_fallback`]), used where no
    /// other limit applies.
    Fallback,
    /// The attribute of the output pin of the driving cell of an input port
    /// (`set_driving_cell`) for that edge.
    DrivingCellPin(Rf),
    /// The `default_max_*` of the library of the driving cell of an input port for that edge.
    DrivingCellDefault(Rf),
}

impl LimitSource {
    /// The name in reports.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            LimitSource::SdcPin => "sdc_pin",
            LimitSource::SdcClock => "sdc_clock",
            LimitSource::SdcDesign => "sdc_design",
            LimitSource::LibertyPin => "liberty_pin",
            LimitSource::LibertyDefault => "liberty_default",
            LimitSource::Fallback => "fallback",
            LimitSource::DrivingCellPin(_) => "driving_cell_pin",
            LimitSource::DrivingCellDefault(_) => "driving_cell_default",
        }
    }
}

/// The nets a check covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrcNets {
    /// Every net but the nets of the ideal clock network: a clock pin has the ideal slew 0 and the
    /// reference timer does not check the load of an ideal clock net either.
    All,
    /// The nets of the clock network only, with their real loads.
    Clock,
}

/// What a check leaves to another timer of the same design: the units of a design with blocks
/// (`crate::boundary`) check each net at its driver in the unit of the driver, and each sink pin
/// in the unit that holds it, so every pin of the flat design is checked once. The fanout of a
/// net that crosses a block is the sum of both sides: the sinks of the unit and, at each pin of
/// a cut point, the fanout the exchange carried (`PortTimes::End::fanout`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrcSkip {
    /// Nothing.
    None,
    /// A timer of the top with its blocks cut: of a net driven by a pin of a cut cell only the
    /// sink pins are checked (the driver, its load and its fanout belong to the block, and the
    /// net is counted there), and a pin of a cut cell is no sink (the sinks behind it are those
    /// of the block).
    CutDriven,
    /// A timer rooted at a block: of a net driven by an input port only the sink pins are
    /// checked (the port, the load and the net belong to the top), and an output port is no sink
    /// (the sinks behind it are those of the top).
    PortDriven,
}

/// What the check of one net owns.
#[derive(Clone, Copy, Default)]
struct Own<'a> {
    /// Only the sink pins: the driver, the load, the fanout and the counts of the net belong to
    /// another timer.
    sinks_only: bool,
    /// An output port is no sink.
    no_out_ports: bool,
    /// The vertices (sorted) of the pins of the cut cells, which are no sinks: the sinks behind
    /// them belong to the block.
    cut_sinks: &'a [u32],
}

/// A limit and where it comes from.
pub type Lim = Option<(f64, LimitSource)>;

/// How the check treats a net of the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetKind {
    /// Nothing drives the net.
    NoDriver,
    /// A net of an ideal network: not checked.
    Ideal,
    /// A constant net (a tied net or a tie cell output): not checked.
    Constant,
    /// A net driven from the clock network.
    Clock,
    /// Any other net.
    Data,
}

/// The transition limits of one sink pin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SinkLimit {
    /// The vertex of the pin.
    pub vertex: VertexId,
    /// The source pin: for a pin of a leaf cell of the netlist source, its pin ID.
    pub src_pin: u32,
    /// The limit per edge.
    pub transition: [Lim; 2],
}

impl SinkLimit {
    /// The smaller limit of the two edges.
    #[must_use]
    pub fn min_transition(&self) -> Option<f64> {
        min_transition_of(&self.transition)
    }
}

pub(crate) fn min_transition_of(transition: &[Lim; 2]) -> Option<f64> {
    transition.iter().flatten().map(|l| l.0).reduce(f64::min)
}

/// The SDC limits that apply to any driver of a net: the design and clock limits and the
/// limits that `set_max_*` puts on the sink pins of the net. A limit on the driver pin itself
/// is not among them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GenericLimits {
    /// The capacitance limit in fF.
    pub cap: Option<f64>,
    /// The fanout limit in `fanout_load` units.
    pub fanout: Option<f64>,
    /// The transition limit in ps, the smaller of the two edges.
    pub transition: Option<f64>,
}

/// The limits of a driver pin or of a pin of a cell: the tighter of the SDC and the Liberty
/// limit, `None` for no limit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DriverLimits {
    /// The capacitance limit in fF.
    pub max_cap: Option<f64>,
    /// The fanout limit in `fanout_load` units.
    pub max_fanout: Option<f64>,
    /// The transition limit in ps.
    pub max_transition: Option<f64>,
}

/// Everything that limits one net of the graph, resolved once by [`DrcReady::net_limits`].
#[derive(Clone, Debug, PartialEq)]
pub struct NetLimits {
    /// The net, an index of the graph's nets.
    pub net: u32,
    /// The driver pin.
    pub driver: VertexId,
    /// The transition limit at the driver pin, per edge.
    pub driver_transition: [Lim; 2],
    /// The capacitance limit of the driver.
    pub cap: Lim,
    /// The fanout limit of the driver.
    pub fanout: Lim,
    /// The sink pins in the order of the graph, with their transition limits.
    pub sinks: Vec<SinkLimit>,
    /// The limits that apply to every driver of the net.
    pub generic: GenericLimits,
    /// The SDC limits at the driver pin, those of `generic` and the ones on the driver pin
    /// itself, without the Liberty limits: they still hold when the driver changes its cell.
    pub driver_sdc: GenericLimits,
}

impl NetLimits {
    /// The transition limit of a stage whose sinks are the source pins `pins`: the smallest
    /// over those sinks of the limit `limit_of` resolves at each (the smaller edge). A pin that
    /// is no sink of the net adds none; `None` when no sink has a limit.
    #[must_use]
    pub fn max_transition(&self, pins: impl IntoIterator<Item = u32>) -> Option<f64> {
        let mut out: Option<f64> = None;
        for p in pins {
            let hit = self.sinks.iter().find(|s| s.src_pin == p);
            if let Some(l) = hit.and_then(SinkLimit::min_transition) {
                out = Some(out.map_or(l, |o| o.min(l)));
            }
        }
        out
    }
}

/// One violation.
#[derive(Clone, Debug, PartialEq)]
pub struct DrcRecord {
    /// The net, an index of the graph's nets (the order of the net IDs of the source).
    pub net: u32,
    /// The pin: the driver for capacitance and fanout, the pin with the slew for transition.
    pub vertex: VertexId,
    /// The class.
    pub class: DrcClass,
    /// The edge of a transition violation.
    pub edge: Option<Rf>,
    /// The value: ps, fF or fanout load.
    pub value: f64,
    /// The limit, in the same unit.
    pub limit: f64,
    /// Where the limit comes from.
    pub source: LimitSource,
}

impl DrcRecord {
    /// The excess over the limit.
    #[must_use]
    pub fn excess(&self) -> f64 {
        self.value - self.limit
    }
}

/// The result of one check.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrcReport {
    /// The violations, in net order.
    pub records: Vec<DrcRecord>,
    /// The pins checked per class (transition, capacitance, fanout): pins that have a limit and
    /// a value.
    pub checked: [u64; 3],
    /// The driver pins with no fanout limit.
    pub no_fanout_limit: u64,
    /// The driver pins checked against the fallback fanout limit of the caller
    /// ([`LimitSource::Fallback`]).
    pub fallback_fanout_limits: u64,
    /// The nets of ideal networks that were skipped.
    pub ideal_nets: u64,
    /// The constant nets (tied nets and tie cell outputs) that were skipped.
    pub constant_nets: u64,
    /// The nets of the ideal clock network that were skipped (`DrcNets::All`).
    pub clock_nets: u64,
    /// The pins with a transition limit and no slew from any source: not checked.
    pub no_slew: u64,
    /// The pins checked with a slew that is not the timer's: a source no launch reaches gave
    /// it, or a larger one than the timer's (`prop::untimed`).
    pub untimed_slew: u64,
    /// The fallbacks of the wire model found by the slews of `untimed_slew` and not by the
    /// timer, one per reason and net, in net order.
    pub untimed_fallbacks: Vec<(Fallback, u32, Option<f64>)>,
    /// The pins whose untimed slew was still changing when its sweeps stopped at their limit.
    pub untimed_unsettled: u64,
    /// The sink terminals of checked fanouts that had no `fanout_load` and counted 1.
    pub assumed_fanout_loads: u64,
}

impl DrcReport {
    /// The violations of a class.
    pub fn of(&self, class: DrcClass) -> impl Iterator<Item = &DrcRecord> {
        self.records.iter().filter(move |r| r.class == class)
    }
}

fn class_ix(c: DrcClass) -> usize {
    match c {
        DrcClass::Transition => 0,
        DrcClass::Capacitance => 1,
        DrcClass::Fanout => 2,
    }
}

/// The limit on a value: the smallest so far and its source. The first of equal limits stays.
#[derive(Clone, Copy)]
struct Tightest(Option<(f64, LimitSource)>);

impl Tightest {
    fn offer(&mut self, value: f64, source: LimitSource) {
        if self.0.is_none_or(|(v, _)| value < v) {
            self.0 = Some((value, source));
        }
    }
}

/// The slews the transition check reads.
trait CheckSlews {
    /// The late slew of vertex `v` by edge.
    fn slew(&self, v: usize) -> [f64; 2];
    /// Whether it is not the timer's (`vals`) for edge `rf`.
    fn differs(&self, vals: &crate::graph::Values, v: usize, rf: Rf) -> bool;
}

impl CheckSlews for Untimed {
    fn slew(&self, v: usize) -> [f64; 2] {
        self.slew[v]
    }
    fn differs(&self, vals: &crate::graph::Values, v: usize, rf: Rf) -> bool {
        Untimed::differs(self, vals, v, rf)
    }
}

impl CheckSlews for LocalSlews<'_> {
    fn slew(&self, v: usize) -> [f64; 2] {
        LocalSlews::slew(self, v)
    }
    fn differs(&self, _: &crate::graph::Values, v: usize, rf: Rf) -> bool {
        LocalSlews::differs(self, v, rf)
    }
}

/// The SDC limits, indexed for the check: [`DrcReady::drc_index`].
#[derive(Clone)]
pub struct DrcIndex<'a> {
    design: Vec<&'a DrcLimit>,
    clock: Vec<&'a DrcLimit>,
    pub(crate) pin: BTreeMap<VertexId, Vec<&'a DrcLimit>>,
    /// The capacitance and fanout limits on a sink pin or output port, by the driver of its
    /// net: such a limit is on the load the net puts on its driver.
    pub(crate) sinks: BTreeMap<VertexId, Vec<&'a DrcLimit>>,
    /// The pins `redirect` visited.
    visited: u64,
}

impl<'a> DrcIndex<'a> {
    /// Moves the capacitance and fanout limits of pins that are sinks of a net to its driver.
    /// It visits the pins that have a limit (`pin`, ascending), and reads the driver through
    /// the net arc into each: its cost follows the SDC pin limits, never the nets of the
    /// design. A pin with no net arc into it (a driver, a pin on no net) has nothing to move.
    fn redirect(&mut self, graph: &crate::graph::Graph) {
        for (&v, ls) in &self.pin {
            self.visited += 1;
            let moved: Vec<&DrcLimit> = ls
                .iter()
                .copied()
                .filter(|l| l.class != DrcClass::Transition)
                .collect();
            if moved.is_empty() || v.0 as usize >= graph.fanin.rows() {
                continue;
            }
            for &a in graph.fanin.row(v.0 as usize) {
                if matches!(graph.arcs.kind[a.0 as usize], crate::graph::ArcKind::Net(_)) {
                    let d = graph.arcs.from[a.0 as usize];
                    self.sinks
                        .entry(VertexId(d))
                        .or_default()
                        .extend(moved.iter().copied());
                }
            }
        }
    }

    /// The number of pins with a limit that `redirect` visited to make this index: the work
    /// of the build.
    #[must_use]
    pub fn visited(&self) -> u64 {
        self.visited
    }

    fn new(limits: &'a [DrcLimit]) -> Self {
        let mut ix = DrcIndex {
            design: Vec::new(),
            clock: Vec::new(),
            pin: BTreeMap::new(),
            sinks: BTreeMap::new(),
            visited: 0,
        };
        for l in limits {
            match l.scope {
                DrcScope::Design => ix.design.push(l),
                DrcScope::Clock(_) => ix.clock.push(l),
                DrcScope::Pin(v) => ix.pin.entry(v).or_default().push(l),
            }
        }
        ix
    }
}

fn path_applies(path: PathClass, on_clock: bool) -> bool {
    match path {
        PathClass::Both => true,
        PathClass::Clock => on_clock,
        PathClass::Data => !on_clock,
    }
}

/// What a repair multiplies the transition and capacitance limits by, so that it overfixes: the
/// `-slew_margin` and `-cap_margin` of the reference repair command, here as factors. A fanout
/// limit has no margin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LimitMargin {
    /// The factor of a transition limit, above 0 and at most 1.
    pub transition: f64,
    /// The factor of a capacitance limit, above 0 and at most 1.
    pub capacitance: f64,
}

impl LimitMargin {
    /// No margin: every limit as it is.
    pub const NONE: Self = Self {
        transition: 1.0,
        capacitance: 1.0,
    };

    /// The margin of the percentages `transition` and `capacitance`.
    #[must_use]
    pub fn of_percent(transition: f64, capacitance: f64) -> Self {
        Self {
            transition: 1.0 - transition / 100.0,
            capacitance: 1.0 - capacitance / 100.0,
        }
    }

    /// The limit `value` of `class` under the margin.
    fn of(self, class: DrcClass, value: f64) -> f64 {
        match class {
            DrcClass::Transition => value * self.transition,
            DrcClass::Capacitance => value * self.capacitance,
            DrcClass::Fanout => value,
        }
    }
}

impl Timer {
    /// The clocks whose launch reaches pin `v` as data: the clocks of the tags at `v`.
    fn data_clocks(&self, v: VertexId) -> Vec<ClockId> {
        let mut out: Vec<ClockId> = self
            .slots(v)
            .filter_map(|s| {
                let a = self.sv[self.cur].vals.tag_slots[s];
                self.sv[self.cur].tags.get(a).map(|t| t.clock)
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The tightest SDC limit of `class` on pin `v` for edge `rf`. With `pin_scope` off the limits
    /// that `set_max_*` puts on the pin `v` itself are left out: what remains applies to a driver
    /// in the place of `v` (design, clock, and the limits of the sinks of the net).
    fn sdc_limit(
        &self,
        ix: &DrcIndex<'_>,
        class: DrcClass,
        v: VertexId,
        rf: Rf,
        clock_data: &mut Option<Vec<ClockId>>,
        pin_scope: bool,
    ) -> Tightest {
        let mut on_clock_cache: Option<bool> = None;
        let mut is_on_clock =
            || *on_clock_cache.get_or_insert_with(|| self.clk.members.contains(v));
        let mut best = Tightest(None);
        let ok = |l: &DrcLimit| l.class == class && l.rf[rf.idx()];
        let pin_limits = if pin_scope { ix.pin.get(&v) } else { None };
        // `redirect` puts only Capacitance and Fanout limits into `ix.sinks`.
        let sink_limits = if class == DrcClass::Transition {
            None
        } else {
            ix.sinks.get(&v)
        };
        for ls in [pin_limits, sink_limits].into_iter().flatten() {
            for l in ls.iter().filter(|l| ok(l)) {
                best.offer(l.value, LimitSource::SdcPin);
            }
        }
        for l in ix.clock.iter().filter(|l| ok(l)) {
            let on_clock = is_on_clock();
            if !path_applies(l.path, on_clock) {
                continue;
            }
            let DrcScope::Clock(c) = l.scope else {
                continue;
            };
            let reaches = if on_clock {
                self.clk.reach_at(v).iter().any(|r| r.1 == c)
            } else {
                clock_data
                    .get_or_insert_with(|| self.data_clocks(v))
                    .contains(&c)
            };
            if reaches {
                best.offer(l.value, LimitSource::SdcClock);
            }
        }
        for l in ix.design.iter().filter(|l| ok(l)) {
            let applies = l.path == PathClass::Both || path_applies(l.path, is_on_clock());
            if applies {
                best.offer(l.value, LimitSource::SdcDesign);
            }
        }
        best
    }

    /// The tightest limit of `class` on pin `v` for edge `rf`: the SDC limits, then the Liberty
    /// limit of the pin, scaled by `self.limit_margin`.
    pub(crate) fn limit_of(
        &self,
        ix: &DrcIndex<'_>,
        class: DrcClass,
        v: VertexId,
        rf: Rf,
    ) -> Option<(f64, LimitSource)> {
        let mut clock_data = None;
        let mut best = self.sdc_limit(ix, class, v, rf, &mut clock_data, true);
        let i = self.info[v.0 as usize];
        if let Some(c) = i.cell
            && let Some(p) = self.sv[self.cur].lib.pins_of(c).get(usize::from(i.pin))
        {
            let lim = match class {
                DrcClass::Transition => p.limits.max_transition,
                DrcClass::Capacitance => p.limits.max_cap,
                DrcClass::Fanout => p.limits.max_fanout,
            };
            if let Some(l) = lim {
                best.offer(
                    l.value,
                    if l.default {
                        LimitSource::LibertyDefault
                    } else {
                        LimitSource::LibertyPin
                    },
                );
            }
        } else if i.cell.is_none() {
            // An input port with a driving cell drives its net through that cell: the limits of
            // the cell's output pin hold. A transition is per edge; a load or a fanout takes the
            // tighter of the cells of the two edges (rise first on a tie).
            let edges: &[Rf] = if class == DrcClass::Transition {
                std::slice::from_ref(&rf)
            } else {
                &Rf::ALL
            };
            for &e in edges {
                let Some((cell, to_pin)) = self.driving_cell(v, e) else {
                    continue;
                };
                let Some(p) = self.sv[self.cur].lib.pins_of(cell).get(usize::from(to_pin)) else {
                    continue;
                };
                let lim = match class {
                    DrcClass::Transition => p.limits.max_transition,
                    DrcClass::Capacitance => p.limits.max_cap,
                    DrcClass::Fanout => p.limits.max_fanout,
                };
                if let Some(l) = lim {
                    best.offer(
                        l.value,
                        if l.default {
                            LimitSource::DrivingCellDefault(e)
                        } else {
                            LimitSource::DrivingCellPin(e)
                        },
                    );
                }
            }
        }
        if class == DrcClass::Fanout
            && best.0.is_none()
            && let Some(f) = self.fanout_fallback
        {
            best.offer(f, LimitSource::Fallback);
        }
        best.0.map(|(v, s)| (self.limit_margin.of(class, v), s))
    }

    pub(crate) fn transition_limits(&self, ix: &DrcIndex<'_>, v: VertexId) -> [Lim; 2] {
        Rf::ALL.map(|rf| self.limit_of(ix, DrcClass::Transition, v, rf))
    }

    /// The driving cell of input port `v` for the late analysis and edge `rf` at the port
    /// (`set_driving_cell`) and the index of its output pin, if it has one.
    #[must_use]
    pub fn driving_cell(&self, v: VertexId, rf: Rf) -> Option<(LibCellId, u16)> {
        let key = (v, rf, El::Late);
        let i = self
            .res
            .port_drive
            .binary_search_by(|p| (p.port, p.rf, p.el).cmp(&key))
            .ok()?;
        let pd = &self.res.port_drive[i];
        Some((pd.cell, pd.to_pin))
    }

    /// Sets the fanout limit that a driver gets when neither the constraints nor the library
    /// give one (`None`: no limit, the default). It counts for [`DrcReady::design_rules`] and
    /// [`DrcReady::net_limits`]; the timer has none until the caller sets it.
    pub fn set_fanout_fallback(&mut self, limit: Option<f64>) {
        self.fanout_fallback = limit;
    }

    /// Sets what the transition and capacitance limits are multiplied by (the default is 1), for
    /// a repair that overfixes. It counts for [`DrcReady::design_rules`], [`DrcReady::net_limits`],
    /// and [`DrcReady::pin_transition_limit`], and for a rebuild of this timer; a timer of its own, as in `timing.drc`, reads the limits
    /// as they are.
    pub fn set_limit_margin(&mut self, margin: LimitMargin) {
        self.limit_margin = margin;
    }

    /// The late load in fF that the driver of net `n` sees, the larger edge: the pi model of
    /// its wire, else the pin and port load. A design-rule timer has no buffered-net row.
    fn real_load(&self, n: usize) -> f64 {
        let mut worst = 0.0_f64;
        for rf in Rf::ALL {
            let c = match self.net_hop(n) {
                NetHop::Wire(Some(nw)) => nw.pi[rf.idx()].total(),
                _ => NetHop::Lumped.load(&self.sv[self.cur].loads[n], El::Late, rf),
            };
            worst = worst.max(c);
        }
        worst
    }

    /// The fanout load of the sinks of net `n` and how many of its sinks had no `fanout_load`
    /// (the pin's own, else the library's) and counted 1: an output port or a pin of a library
    /// that gives none. The 1 is our assumption, not a published default. A seeded pin of a cut
    /// point counts as the fanout the other side gave it (`PortTimes::End::fanout`) and, behind
    /// a feedthrough of the block (the output port is on the net of the input port), the fanout
    /// of the net that the same instance drives there. A seeded output port of a block timer
    /// counts only with `own_seeds`: a read of the fanout for the other side leaves it out, so
    /// the values the other side gave never come back to it (a net that loops back through
    /// blocks settles).
    pub(crate) fn fanout_load(&self, n: usize, own_seeds: bool) -> (f64, u64) {
        self.fanout_load_of(n, own_seeds, &mut Vec::new())
    }

    /// [`Timer::fanout_load`] with the nets being summed (`open`), so a loop of feedthroughs ends.
    fn fanout_load_of(&self, net: usize, own_seeds: bool, open: &mut Vec<usize>) -> (f64, u64) {
        if open.contains(&net) {
            return (0.0, 0);
        }
        open.push(net);
        let mut sum = 0.0;
        let mut assumed = 0;
        for &sink in self.graph.nets.sinks.row(net) {
            let info = self.info[sink as usize];
            let given = info
                .cell
                .and_then(|cell| {
                    self.sv[self.cur]
                        .lib
                        .pins_of(cell)
                        .get(usize::from(info.pin))
                })
                .and_then(|pin| pin.limits.fanout_load);
            // A seeded pin of a cut point is the sinks behind it on the other side.
            let seeded = self
                .bseeds
                .fanouts
                .binary_search_by_key(&sink, |entry| entry.0.0)
                .ok()
                .map(|at| &self.bseeds.fanouts[at].1);
            if seeded.is_some() && !own_seeds && info.kind == PinKind::OutPort {
                continue;
            }
            if let Some(fan) = seeded {
                sum += fan.load;
                assumed += fan.assumed;
                if let Ok(at) = self
                    .bseeds
                    .feeds
                    .binary_search_by_key(&sink, |entry| entry.0.0)
                {
                    for out_pin in &self.bseeds.feeds[at].1 {
                        let behind = self.drives[out_pin.0 as usize];
                        if behind != NONE {
                            let (load, extra) = self.fanout_load_of(behind as usize, true, open);
                            sum += load;
                            assumed += extra;
                        }
                    }
                }
            } else if let Some(lim) = given {
                sum += lim.value;
            } else {
                sum += 1.0;
                assumed += 1;
            }
        }
        open.pop();
        (sum, assumed)
    }

    /// The index of the SDC limits, for [`DrcReady::net_limits`] and [`DrcReady::design_rules`].
    #[must_use]
    pub(crate) fn drc_index(&self) -> DrcIndex<'_> {
        let mut ix = DrcIndex::new(&self.res.drc);
        ix.redirect(&self.graph);
        ix
    }

    /// The name of pin `pin` of library cell `cell`.
    #[must_use]
    pub fn lib_pin_name(&self, cell: LibCellId, pin: u16) -> &str {
        let c = self.sv[self.cur].lib.cell(cell);
        self.sv[self.cur]
            .lib
            .pins
            .get(c.pins.start as usize + usize::from(pin))
            .map_or("", |p| p.name.as_str())
    }

    /// The name of library cell `cell`.
    #[must_use]
    pub fn lib_cell_name(&self, cell: LibCellId) -> &str {
        &self.sv[self.cur].lib.cell(cell).name
    }

    /// Whether vertex `v` is in a `-through` list of an exception: the pin, its cell or its net is
    /// named.
    #[must_use]
    pub fn is_through(&self, v: VertexId) -> bool {
        self.res.exc_index.is_through(v.0)
    }

    /// Whether the net `n` of the graph has more than one load and the `-through` lists of the
    /// exceptions have its driver and all its loads, as they do when one names the net. A load
    /// that leaves such a net for another net of the driver leaves the exception. Lists that name
    /// each of these pins read the same.
    #[must_use]
    pub fn is_shared_through(&self, n: u32) -> bool {
        let sinks = self.graph.nets.sinks.row(n as usize);
        let driver = self.graph.nets.driver[n as usize];
        sinks.len() > 1
            && driver != NONE
            && self.is_through(VertexId(driver))
            && sinks.iter().all(|&s| self.is_through(VertexId(s)))
    }

    /// How the design-rule check treats the net `n` of the graph.
    #[must_use]
    pub fn net_kind(&self, n: u32) -> NetKind {
        let d = self.graph.nets.driver[n as usize];
        if d == NONE {
            return NetKind::NoDriver;
        }
        let dv = VertexId(d);
        if self.clk.in_ideal_net(dv) {
            NetKind::Ideal
        } else if self.graph.nets.tie[n as usize] {
            NetKind::Constant
        } else if self.clk.members.contains(dv) {
            NetKind::Clock
        } else {
            NetKind::Data
        }
    }

    /// The limits that apply to net `n` of the graph: the SDC limits (pin, clock and design
    /// scope) and the Liberty limits of its driver pin and its sink pins, resolved once. The
    /// timer must be up to date (a clock-scoped limit with `-data_path` reads the tags at the
    /// pin), so run [`Timer::forward_ready`] (or [`Timer::update`]) before a parallel phase,
    /// never inside one; a debug build asserts that no forward work is pending. `None` when the
    /// net has no driver.
    ///
    /// [`DrcReady::design_rules`] is made from this function, so a limit has one resolution.
    #[must_use]
    pub(crate) fn net_limits(&self, ix: &DrcIndex<'_>, n: u32) -> Option<NetLimits> {
        debug_assert!(
            !self.forward_pending_in(self.cur),
            "net_limits: forward work pending, call forward_ready first"
        );
        let d = self.graph.nets.driver[n as usize];
        if d == NONE {
            return None;
        }
        let dv = VertexId(d);
        let mut cd = None;
        let m = self.limit_margin;
        let cap = self
            .sdc_limit(ix, DrcClass::Capacitance, dv, Rf::Rise, &mut cd, false)
            .0
            .map(|l| m.of(DrcClass::Capacitance, l.0));
        let fanout = self
            .sdc_limit(ix, DrcClass::Fanout, dv, Rf::Rise, &mut cd, false)
            .0
            .map(|l| l.0);
        let transition = Rf::ALL
            .iter()
            .filter_map(|&rf| {
                self.sdc_limit(ix, DrcClass::Transition, dv, rf, &mut cd, false)
                    .0
                    .map(|l| m.of(DrcClass::Transition, l.0))
            })
            .reduce(f64::min);
        let mut cd2 = None;
        let pin = |class: DrcClass, rf: Rf, cd: &mut Option<Vec<ClockId>>| {
            self.sdc_limit(ix, class, dv, rf, cd, true)
                .0
                .map(|l| m.of(class, l.0))
        };
        let driver_sdc = GenericLimits {
            cap: pin(DrcClass::Capacitance, Rf::Rise, &mut cd2),
            fanout: pin(DrcClass::Fanout, Rf::Rise, &mut cd2),
            transition: Rf::ALL
                .iter()
                .filter_map(|&rf| pin(DrcClass::Transition, rf, &mut cd2))
                .reduce(f64::min),
        };
        Some(NetLimits {
            net: n,
            driver_sdc,
            driver: dv,
            driver_transition: self.transition_limits(ix, dv),
            cap: self.limit_of(ix, DrcClass::Capacitance, dv, Rf::Rise),
            fanout: self.limit_of(ix, DrcClass::Fanout, dv, Rf::Rise),
            sinks: self
                .graph
                .nets
                .sinks
                .row(n as usize)
                .iter()
                .map(|&s| SinkLimit {
                    vertex: VertexId(s),
                    src_pin: self.graph.vertex_src[s as usize].0,
                    transition: self.transition_limits(ix, VertexId(s)),
                })
                .collect(),
            generic: GenericLimits {
                cap,
                fanout,
                transition,
            },
        })
    }

    /// The limits of a driver that is a new instance of `cell` on a net with limits `nl`: its
    /// output pin `out_pin` (an index of the pins of the cell) with the Liberty limits of that
    /// pin, tightened by the SDC limits that apply to every driver of the net.
    #[must_use]
    pub(crate) fn driver_limits(
        &self,
        nl: &NetLimits,
        cell: LibCellId,
        out_pin: u16,
    ) -> DriverLimits {
        self.pin_limits(&nl.generic, cell, out_pin)
    }

    /// The limits of pin `pin` of `cell` (an input or an output) under the SDC limits `g`.
    #[must_use]
    pub(crate) fn pin_limits(&self, g: &GenericLimits, cell: LibCellId, pin: u16) -> DriverLimits {
        let lim = self.sv[self.cur]
            .lib
            .pins_of(cell)
            .get(usize::from(pin))
            .map(|p| p.limits);
        let min = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        DriverLimits {
            max_cap: min(
                g.cap,
                lim.and_then(|l| l.max_cap)
                    .map(|l| self.limit_margin.of(DrcClass::Capacitance, l.value)),
            ),
            max_fanout: min(g.fanout, lim.and_then(|l| l.max_fanout).map(|l| l.value)),
            max_transition: min(
                g.transition,
                lim.and_then(|l| l.max_transition)
                    .map(|l| self.limit_margin.of(DrcClass::Transition, l.value)),
            ),
        }
    }

    /// The input slews in ps, per edge of the input pin, that a stage estimate of the driver pin
    /// `driver` as cell `cell` takes at the input pin `from_pin` of `cell`, which is the input pin
    /// of the same name of the instance of `driver`: its slew on the side `el` in the timer per
    /// edge (an edge the timer has no slew for takes that of the other); on the late side else the
    /// transition limit the check applies there, the tightest of the SDC limits on
    /// the pin (pin, clock, design) and the Liberty limit of `from_pin` of `cell` (else of its
    /// output pin `out_pin`); else 0. `None` when the timer disabled every arc from that pin to
    /// `driver` (a constant input, a broken loop): the check sees no transition through it, so
    /// the stage has no such arc. The forward pass must be up to date.
    pub(crate) fn driver_in_slews(
        &self,
        ix: &DrcIndex<'_>,
        driver: VertexId,
        cell: LibCellId,
        from_pin: u16,
        out_pin: u16,
        el: El,
    ) -> Option<[f64; 2]> {
        let g = &self.graph;
        let name = self.lib_pin_name(cell, from_pin);
        // The input vertex of that name, and whether any of its arcs into the driver is timed.
        let mut input: Option<(VertexId, bool)> = None;
        // What the arcs from that pin read as their input: a cut arc starts a path and reads the
        // held slew of a latch or the clock slew, as the timer does (`prop::fwd::InKind`).
        let mut kind = crate::prop::fwd::InKind::Pin;
        let env = self.env();
        if let Some(cur) = self.info[driver.0 as usize].cell {
            for a in g.fanin.row(driver.0 as usize) {
                let ai = a.0 as usize;
                if !matches!(g.arcs.kind[ai], crate::graph::ArcKind::Cell(_)) {
                    continue;
                }
                let v = g.arcs.from[ai];
                if self.lib_pin_name(cur, self.info[v as usize].pin) != name {
                    continue;
                }
                let on = !g.arcs.disabled[ai];
                if g.arcs.cut[ai] {
                    let crate::graph::ArcKind::Cell(m) = g.arcs.kind[ai] else {
                        continue;
                    };
                    kind = match env.rec(m).map(|r| r.kind) {
                        Some(craft_db::library::ArcKind::Combinational) => {
                            crate::prop::fwd::InKind::Data
                        }
                        _ => crate::prop::fwd::InKind::Clock,
                    };
                }
                input = Some((VertexId(v), input.is_some_and(|(_, o)| o) || on));
            }
        }
        let Some((v, on)) = input else {
            // The limit is a bound for the late side only: the early side has no slew without a
            // timed one.
            return (el == El::Late)
                .then(|| [self.lib_trans(cell, from_pin, out_pin).unwrap_or(0.0); 2]);
        };
        if !on {
            return None;
        }
        let read = crate::prop::fwd::timer_slews(&env, &self.sv[self.cur].vals);
        let slews = Rf::ALL.map(|rf| read(kind, v.0 as usize, el, rf));
        if kind == crate::prop::fwd::InKind::Data && slews.iter().all(|s| s.is_nan()) {
            // A latch with no seed gives its output no arc, as the timer gives it none.
            return None;
        }
        let worst = slews
            .iter()
            .copied()
            .filter(|s| !s.is_nan())
            .fold(None, |m: Option<f64>, s| Some(m.map_or(s, |m| m.max(s))));
        if let Some(w) = worst {
            return Some(slews.map(|s| if s.is_nan() { w } else { s }));
        }
        if el == El::Early {
            return None;
        }
        let mut clock_data = None;
        let sdc = Rf::ALL
            .iter()
            .filter_map(|&rf| {
                self.sdc_limit(ix, DrcClass::Transition, v, rf, &mut clock_data, true)
                    .0
                    .map(|l| l.0)
            })
            .fold(None, |m: Option<f64>, s| Some(m.map_or(s, |m| m.min(s))));
        Some(
            [match (sdc, self.lib_trans(cell, from_pin, out_pin)) {
                (Some(a), Some(b)) => a.min(b),
                (a, b) => a.or(b).unwrap_or(0.0),
            }; 2],
        )
    }

    /// The Liberty transition limit of input pin `from_pin` of `cell`, else of its output pin
    /// `out_pin`.
    fn lib_trans(&self, cell: LibCellId, from_pin: u16, out_pin: u16) -> Option<f64> {
        let pins = self.sv[self.cur].lib.pins_of(cell);
        let limit = |p: u16| {
            pins.get(usize::from(p))
                .and_then(|r| r.limits.max_transition)
                .map(|l| l.value)
        };
        limit(from_pin).or_else(|| limit(out_pin))
    }

    /// The transition check of pin `p` of net `net` against its limits `lim`: its worse edge,
    /// if above its limit, and the counts.
    fn check_transition(
        &self,
        slews: &dyn CheckSlews,
        lim: [Lim; 2],
        net: u32,
        p: u32,
        rep: &mut DrcReport,
    ) {
        let v = VertexId(p);
        let mut worst: Option<DrcRecord> = None;
        let mut seen = false;
        let mut untimed = false;
        let mut unslewed = 0;
        let ideal = self.clk.is_member(v);
        for rf in Rf::ALL {
            let mut value = slews.slew(p as usize)[rf.idx()];
            // A pin of the ideal clock network has the ideal slew 0.
            if ideal && value.is_nan() {
                value = 0.0;
            }
            if !value.is_finite() {
                unslewed += 1;
                continue;
            }
            let Some((limit, source)) = lim[rf.idx()] else {
                continue;
            };
            seen = true;
            untimed |= !ideal && slews.differs(&self.sv[self.cur].vals, p as usize, rf);
            let rec = DrcRecord {
                net,
                vertex: v,
                class: DrcClass::Transition,
                edge: Some(rf),
                value,
                limit,
                source,
            };
            if value > limit && worst.as_ref().is_none_or(|w| rec.excess() > w.excess()) {
                worst = Some(rec);
            }
        }
        if unslewed == 2 && lim[Rf::Rise.idx()].is_some() {
            // No source reaches the pin, so it has no slew and cannot be checked.
            rep.no_slew += 1;
        }
        if seen {
            rep.checked[class_ix(DrcClass::Transition)] += 1;
            rep.untimed_slew += u64::from(untimed);
        }
        rep.records.extend(worst);
    }

    /// The token of the design-rule queries: it runs the forward frontier to the end
    /// ([`Timer::forward_ready`]), leaves the backward one pending and borrows the timer
    /// until the guard drops.
    /// There is no other way to these queries, so none reads the buffered-net model.
    ///
    /// The queries of the token read scenario `sc`: its corner's limits and tables, its
    /// slews. The token owns the cursor of the timer: it is at `sc` while the token lives and back
    /// at 0 when it drops, also on a panic. A design-rule check has no minimum over scenarios, so
    /// [`Scenario::WORST`] is refused.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; `TIM0721` for a
    /// timer with the buffered-net model; the errors of the update
    /// ([`Timer::forward_ready`]).
    pub fn drc_ready(&mut self, sc: Scenario) -> Result<DrcGuard<'_>, Diagnostic> {
        self.assert_home();
        let s = self.one_scenario(sc)?;
        if self.buffered.is_some() {
            return Err(Diagnostic::new(
                DRC_BUFFERED,
                "the design-rule check needs a timer without the buffered-net model \
                 (`timing.buffered`): the check exists to check real nets",
            ));
        }
        self.forward_ready(&Job::new(None))?;
        Ok(DrcGuard(Held::new(self, usize::from(s))))
    }

    /// Checks the design rules of the nets `nets`. It reads arrivals and slews only.
    pub(crate) fn design_rules(&self, nets: DrcNets) -> DrcReport {
        self.design_rules_skipping(nets, DrcSkip::None)
    }

    /// [`Timer::design_rules`] without the nets that `skip` names (they are not counted in any
    /// figure of the report).
    pub(crate) fn design_rules_skipping(&self, nets: DrcNets, skip: DrcSkip) -> DrcReport {
        let slews = untimed_slews(&self.env(), &self.sv[self.cur].vals, self.grain);
        self.design_rules_at(nets, skip, &slews)
    }

    /// [`Timer::design_rules`] and the slews it read at the pins where the timer has none on an
    /// edge, by pin. The slews are those of the one check: the sweep runs once.
    pub(crate) fn design_rules_and_untimed(
        &self,
        nets: DrcNets,
    ) -> (DrcReport, Vec<(PinId, [f64; 2])>) {
        let vals = &self.sv[self.cur].vals;
        let slews = untimed_slews(&self.env(), vals, self.grain);
        let rep = self.design_rules_at(nets, DrcSkip::None, &slews);
        let found = craft_kernel::compact(slews.slew.len(), |v| {
            let late = |rf: Rf| vals.slew[Values::slew_ix(v, El::Late, rf)];
            Rf::ALL
                .iter()
                .any(|&rf| late(rf).is_nan() && !slews.slew[v][rf.idx()].is_nan())
        });
        let mut out: Vec<(PinId, [f64; 2])> = found
            .into_iter()
            .filter_map(|v| Some((self.vertex_pin(VertexId(v))?, slews.slew[v as usize])))
            .collect();
        out.sort_unstable_by_key(|p| p.0);
        (rep, out)
    }

    /// The check of [`Timer::design_rules_skipping`] at the slews `slews`.
    fn design_rules_at(&self, nets: DrcNets, skip: DrcSkip, slews: &Untimed) -> DrcReport {
        let cut: Vec<u32> = if skip == DrcSkip::CutDriven {
            let mut v: Vec<u32> = self
                .src
                .as_netlist()
                .map(crate::source::netlist::NetlistSource::block_pin_refs)
                .unwrap_or_default()
                .into_iter()
                .filter_map(|r| self.graph.vertex(r.pin))
                .collect();
            v.sort_unstable();
            v
        } else {
            Vec::new()
        };
        let own = |n: usize| {
            let d = self.graph.nets.driver[n];
            Own {
                cut_sinks: &cut,
                sinks_only: d != NONE
                    && match skip {
                        DrcSkip::None => false,
                        DrcSkip::CutDriven => cut.binary_search(&d).is_ok(),
                        DrcSkip::PortDriven => self.info[d as usize].kind == PinKind::InPort,
                    },
                no_out_ports: skip == DrcSkip::PortDriven,
            }
        };
        let ix = self.drc_index();
        let mut rep = DrcReport {
            untimed_fallbacks: self.new_fallbacks(slews),
            untimed_unsettled: slews.unsettled,
            ..DrcReport::default()
        };
        for n in 0..self.graph.nets.driver.len() {
            self.check_net(
                &ix,
                slews,
                (u32::try_from(n).unwrap_or(NONE), own(n)),
                nets,
                &mut rep,
            );
        }
        rep
    }

    /// Checks the design rules of the flat nets `flat` only, as [`Timer::design_rules`] does for
    /// every net: the cost is the pins of the nets and the cone of the pins with no timer slew
    /// among them ([`LocalSlews`]), never an array or a sweep of the design. The data nets and
    /// the clock nets are both checked.
    pub(crate) fn design_rules_of(&self, flat: &[u32]) -> DrcReport {
        let env = self.env();
        let slews = LocalSlews::new(&env, &self.sv[self.cur].vals);
        let ix = self.drc_index();
        let mut rep = DrcReport::default();
        for &net in flat {
            self.check_net(&ix, &slews, (net, Own::default()), DrcNets::All, &mut rep);
        }
        rep
    }

    /// The check of one net: the body of [`Timer::design_rules`].
    fn check_net(
        &self,
        ix: &DrcIndex<'_>,
        slews: &dyn CheckSlews,
        (net, own): (u32, Own<'_>),
        nets: DrcNets,
        rep: &mut DrcReport,
    ) {
        let n = net as usize;
        match self.net_kind(net) {
            NetKind::NoDriver => return,
            NetKind::Ideal => {
                rep.ideal_nets += u64::from(!own.sinks_only);
                return;
            }
            NetKind::Constant => {
                rep.constant_nets += u64::from(!own.sinks_only);
                return;
            }
            NetKind::Clock if nets == DrcNets::All => {
                rep.clock_nets += u64::from(!own.sinks_only);
                return;
            }
            NetKind::Data if nets == DrcNets::Clock => return,
            NetKind::Clock | NetKind::Data => {}
        }
        let Some(nl) = self.net_limits(ix, net) else {
            return;
        };
        let dv = nl.driver;
        // Transition, at the driver and at every sink.
        if !own.sinks_only {
            self.check_transition(slews, nl.driver_transition, net, dv.0, rep);
        }
        for s in &nl.sinks {
            if (own.no_out_ports && self.info[s.vertex.0 as usize].kind == PinKind::OutPort)
                || own.cut_sinks.binary_search(&s.vertex.0).is_ok()
            {
                continue;
            }
            self.check_transition(slews, s.transition, net, s.vertex.0, rep);
        }
        if own.sinks_only {
            return;
        }
        // Capacitance and fanout, at the driver.
        if let Some((limit, source)) = nl.cap {
            rep.checked[class_ix(DrcClass::Capacitance)] += 1;
            let value = self.real_load(n);
            if value > limit {
                rep.records.push(DrcRecord {
                    net,
                    vertex: dv,
                    class: DrcClass::Capacitance,
                    edge: None,
                    value,
                    limit,
                    source,
                });
            }
        }
        match nl.fanout {
            Some((limit, source)) => {
                rep.checked[class_ix(DrcClass::Fanout)] += 1;
                rep.fallback_fanout_limits += u64::from(source == LimitSource::Fallback);
                let (value, assumed) = self.fanout_load(n, true);
                rep.assumed_fanout_loads += assumed;
                if value > limit {
                    rep.records.push(DrcRecord {
                        net,
                        vertex: dv,
                        class: DrcClass::Fanout,
                        edge: None,
                        value,
                        limit,
                        source,
                    });
                }
            }
            None => rep.no_fanout_limit += 1,
        }
    }

    /// The fallbacks of the slews of the check that the timer did not find itself: one per
    /// reason and net, in net order.
    fn new_fallbacks(&self, slews: &Untimed) -> Vec<(Fallback, u32, Option<f64>)> {
        let mut known: BTreeSet<(usize, u32)> = BTreeSet::new();
        for fbs in self.sv[self.cur].v_fallbacks.values() {
            known.extend(fbs.iter().map(|&(f, n, _)| (f as usize, n)));
        }
        if let Some(w) = &self.wire {
            known.extend(w.fallbacks.iter().map(|&(n, f)| (f as usize, n)));
        }
        let mut out: BTreeMap<(u32, usize), (Fallback, Option<f64>)> = BTreeMap::new();
        for &(f, n, r) in &slews.fallbacks {
            if !known.contains(&(f as usize, n)) {
                out.entry((n, f as usize)).or_insert((f, r));
            }
        }
        out.into_iter().map(|((n, _), (f, r))| (f, n, r)).collect()
    }

    /// The notes on what the check skipped or assumed.
    fn drc_skip_notes(&self, rep: &DrcReport) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if rep.no_slew > 0 {
            out.push(Diagnostic::new(
                DRC_NO_SLEW,
                format!(
                    "{} pins with a transition limit have no slew (no source reaches them: the \
                     output of a cell whose inputs are on nets with no driver or behind an arc \
                     the timer disables, or that has no arc for the slews at its inputs, an \
                     input port whose driving cell has no arc for an edge, and what they \
                     drive); they are not checked",
                    rep.no_slew
                ),
            ));
        }
        if rep.untimed_slew > 0 {
            out.push(Diagnostic::new(
                DRC_UNTIMED_SLEW,
                format!(
                    "{} pins are checked with a slew that a source no launch reaches gives or \
                     raises (an input port without an input delay, a register or latch behind \
                     one, and what they drive); the arrivals of the timer do not use these slews",
                    rep.untimed_slew
                ),
            ));
        }
        let names = self.src.names();
        let mut log = FallbackLog::default();
        for &(f, n, r) in &rep.untimed_fallbacks {
            let name = names.net(self.graph.nets.name_id[n as usize]);
            let detail = r.map(|r| format!("residual {r} fF"));
            log.record_with(f, &name, detail.as_deref());
        }
        out.extend(log.notes());
        if rep.untimed_unsettled > 0 {
            out.push(Diagnostic::new(
                DRC_UNSETTLED,
                format!(
                    "the slews of the design-rule check did not settle: {} pins behind \
                     registers or latches were still changing when the sweeps stopped at their \
                     limit, so their slews and those of the pins they drive may be too low",
                    rep.untimed_unsettled
                ),
            ));
        }
        if rep.assumed_fanout_loads > 0 {
            out.push(Diagnostic::new(
                DRC_ASSUMED_FANOUT_LOAD,
                format!(
                    "{} sink terminals of checked drivers have no `fanout_load` (an output port, \
                     or a pin whose library gives neither `fanout_load` nor \
                     `default_fanout_load`); each counts 1",
                    rep.assumed_fanout_loads
                ),
            ));
        }
        if rep.clock_nets > 0 {
            out.push(Diagnostic::new(
                DRC_CLOCK_SKIPPED,
                format!(
                    "{} nets of the ideal clock network are not checked for design rules; \
                     `nets = clock` checks them",
                    rep.clock_nets
                ),
            ));
        }
        if rep.constant_nets > 0 {
            out.push(Diagnostic::new(
                DRC_CONSTANT_SKIPPED,
                format!(
                    "{} constant nets (tied nets and tie cell outputs) are not checked for \
                     design rules",
                    rep.constant_nets
                ),
            ));
        }
        out
    }

    /// The diagnostics of a report: one per class with violations, naming the count and the
    /// worst violation (the largest excess, the first on a tie), then the notes.
    #[must_use]
    pub fn drc_diagnostics(&self, rep: &DrcReport) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        for class in [
            DrcClass::Transition,
            DrcClass::Capacitance,
            DrcClass::Fanout,
        ] {
            let all: Vec<&DrcRecord> = rep.of(class).collect();
            let Some(worst) = all.iter().copied().fold(None::<&DrcRecord>, |b, r| {
                if b.is_none_or(|b| r.excess() > b.excess()) {
                    Some(r)
                } else {
                    b
                }
            }) else {
                continue;
            };
            out.push(self.drc_class_diagnostic(class, all.len() as u64, worst, None));
        }
        out.extend(self.drc_notes(rep));
        out
    }

    /// The warning of one class: `count` violations and the worst one `worst` of this timer, in
    /// the unit `unit` when the count is that of a design read as units.
    #[must_use]
    pub fn drc_class_diagnostic(
        &self,
        class: DrcClass,
        count: u64,
        worst: &DrcRecord,
        unit: Option<&str>,
    ) -> Diagnostic {
        let (code, unit_of, what) = match class {
            DrcClass::Transition => (DRC_TRANSITION, "ps", "pins"),
            DrcClass::Capacitance => (DRC_CAPACITANCE, "fF", "nets"),
            DrcClass::Fanout => (DRC_FANOUT, "", "nets"),
        };
        let edge = worst.edge.map_or(String::new(), |e| {
            format!(" ({} edge)", if e == Rf::Rise { "rise" } else { "fall" })
        });
        let cell = match worst.source {
            LimitSource::DrivingCellPin(e) | LimitSource::DrivingCellDefault(e) => self
                .driving_cell(worst.vertex, e)
                .map_or(String::new(), |(c, _)| {
                    format!(", driving cell `{}`", self.lib_cell_name(c))
                }),
            _ => String::new(),
        };
        let sep = if unit_of.is_empty() { "" } else { " " };
        let in_unit = unit.map_or(String::new(), |u| format!(" in `{u}`"));
        Diagnostic::new(
            code,
            format!(
                "{count} {what} above their {} limit; worst: `{}`{in_unit}{edge} value {}{sep}{unit_of}, \
                 limit {}{sep}{unit_of} ({}{cell})",
                match class {
                    DrcClass::Transition => "transition",
                    DrcClass::Capacitance => "capacitance",
                    DrcClass::Fanout => "fanout",
                },
                self.name(worst.vertex),
                worst.value,
                worst.limit,
                worst.source.name()
            ),
        )
    }

    /// The notes of a report on what the check skipped or assumed, without the warnings of the
    /// classes.
    #[must_use]
    pub fn drc_notes(&self, rep: &DrcReport) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if rep.no_fanout_limit > 0 {
            out.push(Diagnostic::new(
                DRC_NO_FANOUT_LIMIT,
                format!(
                    "{} driver pins have no fanout limit: no `set_max_fanout` applies and \
                     neither the pin nor the library gives `max_fanout` or `default_max_fanout`; \
                     they are not checked for fanout",
                    rep.no_fanout_limit
                ),
            ));
        }
        if rep.ideal_nets > 0 {
            out.push(Diagnostic::new(
                DRC_IDEAL_SKIPPED,
                format!(
                    "{} nets of ideal networks are not checked for design rules",
                    rep.ideal_nets
                ),
            ));
        }
        out.extend(self.drc_skip_notes(rep));
        out
    }
}

/// The design-rule queries of a timer without the buffered-net model, up to date to the end of
/// the forward frontier ([`Timer::drc_ready`]). Holds the timer shared, so the queries run in
/// parallel and nothing can leave the values pending.
#[derive(Clone, Copy)]
pub struct DrcReady<'a> {
    t: &'a Timer,
    s: usize,
}

impl std::ops::Deref for DrcReady<'_> {
    type Target = Timer;
    fn deref(&self) -> &Timer {
        self.t
    }
}

impl<'a> DrcReady<'a> {
    /// The queries of a timer whose values are up to date to the end (made from a
    /// `TimingReady`).
    pub(crate) fn of(t: &'a Timer, s: usize) -> Result<DrcReady<'a>, Diagnostic> {
        debug_assert!(
            !t.forward_pending_in(s),
            "DrcReady::of: forward work pending"
        );
        if t.buffered.is_some() {
            return Err(Diagnostic::new(
                DRC_BUFFERED,
                "the design-rule check needs a timer without the buffered-net model \
                 (`timing.buffered`): the check exists to check real nets",
            ));
        }
        Ok(DrcReady { t, s })
    }

    /// The timer, for reading.
    #[must_use]
    pub fn timer(&self) -> &'a Timer {
        self.t
    }

    /// The output pins of the latches whose borrow moved since the last call, ascending, and
    /// forgets them. The slew at such a pin, and at the sinks of its net, can change with no
    /// edit of the net and no change of the slew at the data pin of the latch (the
    /// data-to-output arc reads the held slew and the tags of the borrow), so a reader that
    /// keeps slews across edits takes them here after each sync. One reader only: a second
    /// one would not see what the first took.
    #[must_use]
    pub fn take_latch_moves(&self) -> Vec<u32> {
        let mut g = self.t.sv[self.s]
            .latch_moved
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::mem::take(&mut *g).into_iter().collect()
    }

    /// The scenario the queries read.
    #[must_use]
    pub fn scenario(&self) -> Scenario {
        Scenario(u16::try_from(self.s).unwrap_or(u16::MAX))
    }

    /// Checks the design rules of the nets `nets`.
    #[must_use]
    pub fn design_rules(&self, nets: DrcNets) -> DrcReport {
        self.t.design_rules(nets)
    }

    /// [`DrcReady::design_rules`] and the late slews it read at the pins where the timer has
    /// none on an edge (no launch reaches them), sorted by pin. The memory follows those pins.
    #[must_use]
    pub fn design_rules_and_untimed(&self, nets: DrcNets) -> (DrcReport, Vec<(PinId, [f64; 2])>) {
        self.t.design_rules_and_untimed(nets)
    }

    /// [`DrcReady::design_rules`] without the nets that `skip` names: the check of one unit of
    /// a design with blocks, so that each net is checked once, in the unit of its driver.
    #[must_use]
    pub fn design_rules_skipping(&self, nets: DrcNets, skip: DrcSkip) -> DrcReport {
        self.t.design_rules_skipping(nets, skip)
    }

    /// The design-rule violations of the flat nets `flat` only: the cost follows their pins and
    /// the untimed cone behind them, no array or sweep of the design (see [`LocalSlews`]).
    #[must_use]
    pub fn design_rules_of(&self, flat: &[u32]) -> DrcReport {
        self.t.design_rules_of(flat)
    }

    /// The index of the SDC limits, for `net_limits` and `design_rules`.
    #[must_use]
    pub fn drc_index(&self) -> DrcIndex<'a> {
        self.t.drc_index()
    }

    /// The limits of net `n`, each resolved once; `None` for a net with no driver.
    #[must_use]
    pub fn net_limits(&self, ix: &DrcIndex<'_>, n: u32) -> Option<NetLimits> {
        self.t.net_limits(ix, n)
    }

    /// The limits of pin `out_pin` of `cell` as a driver of the net of `nl`.
    #[must_use]
    pub fn driver_limits(&self, nl: &NetLimits, cell: LibCellId, out_pin: u16) -> DriverLimits {
        self.t.driver_limits(nl, cell, out_pin)
    }

    /// The limits of pin `pin` of `cell` under the limits `g` of a net.
    #[must_use]
    pub fn pin_limits(&self, g: &GenericLimits, cell: LibCellId, pin: u16) -> DriverLimits {
        self.t.pin_limits(g, cell, pin)
    }

    /// The tighter transition limit of pin `v` over both edges (resolved by `Timer::limit_of`,
    /// which multiplies by the timer's limit margin).
    #[must_use]
    pub fn pin_transition_limit(&self, ix: &DrcIndex<'_>, v: VertexId) -> Option<f64> {
        min_transition_of(&self.t.transition_limits(ix, v))
    }

    /// The stage model of the timer (first scenario): the delay mode, the wire context and the
    /// library the timer runs, so an estimate reads what the timer reads.
    ///
    /// # Errors
    /// What `Timer::stage_calc` reports.
    pub fn stage(&self) -> Result<crate::stage::StageCalc<'a>, Diagnostic> {
        self.t.stage()
    }

    /// The input slews of the driver stages, for `StageCalc::with_inputs`.
    #[must_use]
    pub fn driver_inputs(&self) -> crate::stage::DriverInputs<'a> {
        self.t.driver_inputs()
    }

    /// The driver cell and the sinks of net `n` as a stage, at the positions of `placement`.
    #[must_use]
    pub fn net_stage(
        &self,
        n: u32,
        placement: &dyn craft_db::PlacementView,
    ) -> Option<crate::stage::NetStage> {
        self.t.net_stage(n, placement)
    }
}

/// The guard [`Timer::drc_ready`] returns: it owns the borrow of the timer and its scenario
/// cursor. [`DrcGuard::ready`] lends the queries; the cursor goes back to 0 when the guard drops.
pub struct DrcGuard<'a>(Held<'a>);

impl std::ops::Deref for DrcGuard<'_> {
    type Target = Timer;
    fn deref(&self) -> &Timer {
        self.0.get().0
    }
}

impl DrcGuard<'_> {
    /// The queries, up to date to the end of the forward frontier, for the scenario of the guard.
    #[must_use]
    pub fn ready(&self) -> DrcReady<'_> {
        let (t, s) = self.0.get();
        DrcReady { t, s }
    }

    /// The timer, for reading.
    #[must_use]
    pub fn timer(&self) -> &Timer {
        self.0.get().0
    }

    /// As [`DrcReady::design_rules`].
    #[must_use]
    pub fn design_rules(&self, nets: DrcNets) -> DrcReport {
        self.ready().design_rules(nets)
    }

    /// As [`DrcReady::drc_index`].
    #[must_use]
    pub fn drc_index(&self) -> DrcIndex<'_> {
        self.ready().drc_index()
    }

    /// As [`DrcReady::net_limits`].
    #[must_use]
    pub fn net_limits(&self, ix: &DrcIndex<'_>, n: u32) -> Option<NetLimits> {
        self.ready().net_limits(ix, n)
    }

    /// As [`DrcReady::driver_limits`].
    #[must_use]
    pub fn driver_limits(&self, nl: &NetLimits, cell: LibCellId, out_pin: u16) -> DriverLimits {
        self.ready().driver_limits(nl, cell, out_pin)
    }

    /// As [`DrcReady::pin_limits`].
    #[must_use]
    pub fn pin_limits(&self, g: &GenericLimits, cell: LibCellId, pin: u16) -> DriverLimits {
        self.ready().pin_limits(g, cell, pin)
    }

    /// As [`DrcReady::pin_transition_limit`].
    #[must_use]
    pub fn pin_transition_limit(&self, ix: &DrcIndex<'_>, v: VertexId) -> Option<f64> {
        self.ready().pin_transition_limit(ix, v)
    }

    /// As [`DrcReady::stage`].
    ///
    /// # Errors
    /// What [`DrcReady::stage`] reports.
    pub fn stage(&self) -> Result<crate::stage::StageCalc<'_>, Diagnostic> {
        self.timer().stage()
    }

    /// As [`DrcReady::driver_inputs`].
    #[must_use]
    pub fn driver_inputs(&self) -> crate::stage::DriverInputs<'_> {
        self.ready().driver_inputs()
    }

    /// As [`DrcReady::net_stage`].
    #[must_use]
    pub fn net_stage(
        &self,
        n: u32,
        placement: &dyn craft_db::PlacementView,
    ) -> Option<crate::stage::NetStage> {
        self.ready().net_stage(n, placement)
    }
}

#[cfg(test)]
mod margin_tests {
    use super::{DrcClass, LimitMargin};

    /// The margin scales transition and capacitance limits by their own factor, never fanout.
    #[test]
    fn the_margin_leaves_a_fanout_limit() {
        let m = LimitMargin::of_percent(10.0, 50.0);
        assert!((m.of(DrcClass::Transition, 100.0) - 90.0).abs() < 1e-12);
        assert!((m.of(DrcClass::Capacitance, 100.0) - 50.0).abs() < 1e-12);
        assert!((m.of(DrcClass::Fanout, 100.0) - 100.0).abs() < 1e-12);
        assert_eq!(LimitMargin::of_percent(0.0, 0.0), LimitMargin::NONE);
    }
}
