//! The timer: a graph, its constraints and the values of one scenario.
//!
//! [`Timer::new`] builds everything that does not change between updates: the packed library,
//! the graph, the resolved constraints, the clock network, the endpoints and, with
//! `timing.wire = steiner`, the wire model. [`Timer::update_full`] runs the forward and the
//! backward pass over the whole graph; the readers call it when the state is stale. There is
//! no other update yet.
//!
//! Unconstrained endpoints (no capture clock, `TIM0501`; no launch reaches them, `TIM0505`)
//! have no slack and never enter the worst or the total negative slack.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use sc_api::diag::Diagnostic;
use sc_db::constraints::IoDir;
use sc_db::{LibSet, Snapshot};
use sc_kernel::Job;

use crate::checks::clock_arrival;
use crate::checks::flop::{CheckEnv, has_capture_clock};
use crate::checks::{EndKind, Endpoint, Relations};
use crate::codes::{
    ARC_MODEL_BAD, CHECK_KIND_MISSING, INPUT_DELAY_DROPPED, INVARIANT, LATCH_PESSIMISTIC,
    NO_LAUNCH, NO_LIBRARY, UNCONSTRAINED,
};
use crate::cons::clocks::{ClockNet, check_waveforms, trace};
use crate::cons::{Resolved, resolve};
use crate::delay::{ArcModel, DelayCalc, DelayMode, PackedLib, calc, out_of_range_note};
use crate::graph::{ArcKind, Graph, NONE, Values};
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::path::{Acc, TNS_SCALE};
use crate::prop::bwd::{backward, endpoint_requirements};
use crate::prop::fwd::forward;
use crate::prop::tags::{ExcState, Origin, Tag, TagTable};
use crate::prop::wire::{WireIn, WireModel, any_placed, build};
use crate::prop::{ArcDelay, Arr, Env, NetLoad, VInfo};
use crate::source::netlist::NetlistSource;
use crate::source::{CellModel, PinKind, TimingSource};
use crate::types::{ArcId, El, Rf, Scenario, TagId, VertexId};
use crate::wire::steiner::{Lut, SteinerKnobs};
use crate::wire::unit_rc::UnitRc;
use crate::wire::{FallbackLog, require_placed};

/// Values by tag: `[el][rf]` for each tag that reaches a vertex.
pub type PerTag = Vec<(TagId, Arr)>;

/// The most endpoint names a note lists.
pub(crate) const LISTED: usize = 10;

/// A timer for one design and one set of constraints.
pub struct Timer {
    pub(crate) src: Box<dyn TimingSource>,
    pub(crate) lib: PackedLib,
    pub(crate) graph: Graph,
    pub(crate) res: Resolved,
    pub(crate) clk: ClockNet,
    pub(crate) info: Vec<VInfo>,
    pub(crate) loads: Vec<NetLoad>,
    pub(crate) drives: Vec<u32>,
    pub(crate) in_delays: BTreeMap<VertexId, Range<usize>>,
    pub(crate) out_delays: BTreeMap<VertexId, Range<usize>>,
    pub(crate) rel: Relations,
    pub(crate) endpoints: Vec<Endpoint>,
    pub(crate) constrained: Vec<bool>,
    pub(crate) wire: Option<WireModel>,
    pub(crate) mode: DelayMode,
    pub(crate) ceff: bool,
    pub(crate) iters: u32,
    pub(crate) grain: usize,
    pub(crate) paths_per_endpoint: usize,
    pub(crate) vals: Values,
    pub(crate) tags: TagTable,
    pub(crate) arc_delay: Vec<ArcDelay>,
    pub(crate) stale: bool,
    pub(crate) notes: Vec<Diagnostic>,
    pub(crate) path_notes: Vec<Diagnostic>,
    pub(crate) walked: std::sync::atomic::AtomicU64,
}

pub(crate) fn invariant(msg: impl Into<String>) -> Diagnostic {
    Diagnostic::new(INVARIANT, msg)
}

pub(crate) fn check_scenario(sc: Scenario) -> Result<(), Diagnostic> {
    if sc == Scenario(0) {
        Ok(())
    } else {
        Err(invariant(format!(
            "scenario {} does not exist; the timer has scenario 0 only",
            sc.0
        )))
    }
}

impl Timer {
    /// A timer for the design of `snap` and its stored constraints.
    ///
    /// # Errors
    /// `TIM0108` when the design has no library set; otherwise the errors of
    /// [`Timer::with_source`] and of [`NetlistSource::new`].
    pub fn new(
        snap: &Snapshot,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        let src = NetlistSource::new(snap)?;
        let libs = snap
            .design
            .libs
            .clone()
            .ok_or_else(|| Diagnostic::new(NO_LIBRARY, "the design has no library set"))?;
        Timer::with_source(
            Box::new(src),
            &libs,
            &snap.design.constraints,
            knobs,
            wire,
            job,
        )
    }

    /// A timer for any source of timing graphs.
    ///
    /// The diagnostics are the notes and warnings of the build: arc kinds not timed, loops
    /// broken, constraint notes, clock network findings, `TIM0501` and `TIM0502`.
    ///
    /// # Errors
    /// The first error of constraint resolution; `TIM0277` and `TIM0278` for a clock that cannot
    /// be used; `TIM0109` for a cell arc given as a line in gain; `TIM0404` and `TIM0401` for
    /// `timing.wire = steiner` on a design that is not placed; the errors of the graph build
    /// and of the source.
    #[allow(clippy::too_many_lines, reason = "one step per table the passes read")]
    pub fn with_source(
        src: Box<dyn TimingSource>,
        libs: &LibSet,
        cons: &sc_db::constraints::Constraints,
        knobs: &TimingKnobs,
        wire: &WireKnobs,
        job: &Job,
    ) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
        let mode = DelayMode::from_knob(&knobs.delay_calc)
            .ok_or_else(|| invariant(format!("unknown delay mode `{}`", knobs.delay_calc)))?;
        let (lib, mut diags) = PackedLib::build(libs)?;
        if mode == DelayMode::Estimate {
            diags.extend(lib.estimate_fallback_note());
        }
        let input = src.input(&lib, job)?;
        let (graph, gd) = Graph::build(&input, &lib, job, src.names())?;
        diags.extend(gd);
        let lines = graph
            .models
            .iter()
            .filter(|m| matches!(m, ArcModel::Line { .. }))
            .count();
        if lines > 0 {
            return Err(Diagnostic::new(
                ARC_MODEL_BAD,
                format!("{lines} cell arcs are lines in gain, which have no input capacitance"),
            ));
        }
        let (res, rd) = resolve(cons, src.objects(), &graph, &lib, Some(libs))
            .map_err(|ds| first_error(&ds))?;
        diags.extend(rd);
        if let Some(d) = check_waveforms(&res).into_iter().next() {
            return Err(d);
        }
        let (rel, rn) = Relations::build(&res);
        diags.extend(rn);

        // What each vertex is.
        let nv = graph.vertices();
        let mut info = Vec::with_capacity(nv);
        let pin_rec: BTreeMap<u32, usize> = input
            .pins
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id.0, i))
            .collect();
        for &p in &graph.vertex_src {
            let rec = &input.pins[pin_rec[&p.0]];
            let cell = rec.cell.and_then(|c| match input.cells[c as usize].model {
                CellModel::Lib(id) => Some(id),
                CellModel::Arcs(_) => None,
            });
            info.push(VInfo {
                kind: rec.kind,
                cell,
                pin: rec.lib_pin.unwrap_or(0),
            });
        }

        let kinds: Vec<PinKind> = info.iter().map(|i| i.kind).collect();
        let (clk, cd) = trace(&graph, &lib, &res, src.names(), &kinds);
        diags.extend(cd);

        // Loads and drivers of the nets.
        let nn = graph.nets.driver.len();
        let mut loads = vec![NetLoad::default(); nn];
        let mut drives = vec![NONE; nv];
        for n in 0..nn {
            if graph.nets.driver[n] != NONE {
                drives[graph.nets.driver[n] as usize] = u32::try_from(n).unwrap_or(NONE);
            }
            for &s in graph.nets.sinks.row(n) {
                let i = &info[s as usize];
                if let Some(c) = i.cell {
                    for rf in Rf::ALL {
                        loads[n].pin[rf.idx()] += lib.pin_cap_ff(c, i.pin, rf);
                    }
                } else if let Ok(k) = res.out_load.binary_search_by_key(&VertexId(s), |l| l.0) {
                    for el in El::ALL {
                        loads[n].port[el.idx()] += res.out_load[k].1[el.idx()];
                    }
                }
            }
        }

        // The I/O delays of each port.
        let mut in_delays: BTreeMap<VertexId, Range<usize>> = BTreeMap::new();
        let mut out_delays: BTreeMap<VertexId, Range<usize>> = BTreeMap::new();
        for (i, d) in res.io_delays.iter().enumerate() {
            let map = if d.dir == IoDir::Input {
                &mut in_delays
            } else {
                &mut out_delays
            };
            map.entry(d.port)
                .and_modify(|r| r.end = i + 1)
                .or_insert(i..i + 1);
        }

        // Endpoints, in vertex order.
        let mut endpoints = Vec::new();
        for (v, vinfo) in info.iter().enumerate() {
            let vid = VertexId(u32::try_from(v).unwrap_or(NONE));
            if clk.is_member(vid) {
                continue;
            }
            let check: Vec<ArcId> = graph
                .fanin
                .row(v)
                .iter()
                .copied()
                .filter(|a| {
                    !graph.arcs.disabled[a.0 as usize]
                        && matches!(graph.arcs.kind[a.0 as usize], ArcKind::Check(_))
                })
                .collect();
            if !check.is_empty() {
                let kind = match vinfo.cell {
                    Some(c) if lib.cell(c).clock_gate => EndKind::IcgEnable,
                    Some(c) if lib.cell(c).latch => EndKind::LatchD,
                    _ => EndKind::FlopD,
                };
                endpoints.push(Endpoint {
                    vertex: vid,
                    kind,
                    check,
                });
            } else if matches!(vinfo.kind, PinKind::OutPort | PinKind::InOutPort)
                && graph
                    .fanin
                    .row(v)
                    .iter()
                    .any(|a| matches!(graph.arcs.kind[a.0 as usize], ArcKind::Net(_)))
            {
                endpoints.push(Endpoint {
                    vertex: vid,
                    kind: EndKind::Output,
                    check: Vec::new(),
                });
            }
        }
        let latches: Vec<String> = endpoints
            .iter()
            .filter(|e| e.kind == EndKind::LatchD)
            .map(|e| {
                let pin = src.names().pin(graph.vertex_src[e.vertex.0 as usize]);
                format!("`{}`", pin.rsplit_once('/').map_or(pin.as_str(), |p| p.0))
            })
            .collect();
        if !latches.is_empty() {
            diags.push(Diagnostic::new(
                LATCH_PESSIMISTIC,
                format!(
                    "{} latches are timed without time borrowing: the data must arrive before \
                     the latch opens, so slacks through them are pessimistic; first: {}",
                    latches.len(),
                    latches
                        .iter()
                        .take(LISTED)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        let constrained: Vec<bool> = endpoints
            .iter()
            .map(|e| has_capture_clock(&graph, &clk, &out_delays, e))
            .collect();
        let loose: Vec<String> = endpoints
            .iter()
            .zip(&constrained)
            .filter(|(_, c)| !**c)
            .map(|(e, _)| {
                format!(
                    "`{}`",
                    src.names().pin(graph.vertex_src[e.vertex.0 as usize])
                )
            })
            .collect();
        if !loose.is_empty() {
            diags.push(Diagnostic::new(
                UNCONSTRAINED,
                format!(
                    "{} endpoints have no capture clock and are not timed; first: {}",
                    loose.len(),
                    loose
                        .iter()
                        .take(LISTED)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }

        // The wire model.
        let wire_model = if knobs.wire == "steiner" {
            require_placed(any_placed(&graph, &*src))?;
            let first = libs
                .libs
                .first()
                .ok_or_else(|| invariant("the library set has no library"))?
                .library
                .clone();
            let unit = UnitRc::from_layers(
                &first.layers,
                u32::try_from(wire.layers).unwrap_or(u32::MAX),
            )?;
            let lut = Lut::load()?;
            Some(build(&WireIn {
                graph: &graph,
                lib: &lib,
                clk: &clk,
                info: &info,
                res: &res,
                src: &*src,
                names: src.names(),
                unit: &unit,
                dbu_per_um: f64::from(first.dbu_per_micron),
                knobs: SteinerKnobs::from_knobs(knobs),
                lut,
            })?)
        } else {
            None
        };

        let values = Values::new(&graph);
        let timer = Timer {
            src,
            lib,
            graph,
            res,
            clk,
            info,
            loads,
            drives,
            in_delays,
            out_delays,
            rel,
            endpoints,
            constrained,
            wire: wire_model,
            mode,
            ceff: knobs.net_model == "ceff",
            iters: u32::try_from(knobs.ceff_iterations).unwrap_or(1),
            grain: usize::try_from(knobs.grain).unwrap_or(1),
            paths_per_endpoint: usize::try_from(knobs.paths_per_endpoint).unwrap_or(1),
            vals: values,
            tags: TagTable::new(),
            arc_delay: Vec::new(),
            stale: true,
            notes: Vec::new(),
            path_notes: Vec::new(),
            walked: std::sync::atomic::AtomicU64::new(0),
        };
        Ok((timer, diags))
    }

    /// Runs the forward and the backward pass over the whole graph.
    ///
    /// One charge of `job` per level and pass. The notes of the run (`TIM0303`, the wire
    /// fallbacks, `TIM0505`) are in [`Timer::notes`] afterwards.
    ///
    /// # Errors
    /// `KRN0002` or `KRN0003` from the job; `TIM0001` when the arrays outgrow 32 bits.
    #[allow(
        clippy::too_many_lines,
        reason = "the passes, then one note per finding"
    )]
    pub fn update_full(&mut self, job: &Job) -> Result<(), Diagnostic> {
        let names = self.src.names();
        let mut log = FallbackLog::default();
        if let Some(w) = &self.wire {
            let mut done = BTreeSet::new();
            for &(n, f) in &w.fallbacks {
                if done.insert((f as usize, n)) {
                    log.record(f, &names.net(self.graph.nets.name_id[n as usize]));
                }
            }
        }
        let env = Env {
            graph: &self.graph,
            lib: &self.lib,
            calc: calc(self.mode),
            res: &self.res,
            clk: &self.clk,
            info: &self.info,
            loads: &self.loads,
            drives: &self.drives,
            wire: self.wire.as_ref(),
            ceff: self.ceff,
            iters: self.iters,
            names,
            in_delays: &self.in_delays,
        };
        let mut vals = std::mem::take(&mut self.vals);
        let mut tags = TagTable::new();
        let fwd = forward(&env, &mut vals, &mut tags, self.grain, job, log)?;
        let init = {
            let ce = CheckEnv {
                graph: &self.graph,
                lib: &self.lib,
                calc: calc(self.mode) as &dyn DelayCalc,
                res: &self.res,
                clk: &self.clk,
                rel: &self.rel,
                tags: &tags,
                vals: &vals,
                out_delays: &self.out_delays,
            };
            endpoint_requirements(&ce, &self.endpoints, self.grain)
        };
        backward(
            &self.graph,
            &init,
            &mut vals,
            &fwd.arc_delay,
            self.grain,
            job,
        )?;
        let mut notes = Vec::new();
        notes.extend(out_of_range_note(fwd.clamped));
        notes.extend(fwd.log.notes());
        self.vals = vals;
        self.tags = tags;
        self.arc_delay = fwd.arc_delay;
        self.stale = false;
        let unreached: Vec<String> = (0..self.endpoints.len())
            .filter(|&i| self.constrained[i])
            .filter(|&i| {
                let v = self.endpoints[i].vertex;
                El::ALL.iter().all(|&el| self.slack_of(v, el).is_none())
            })
            .map(|i| {
                format!(
                    "`{}`",
                    names.pin(self.graph.vertex_src[self.endpoints[i].vertex.0 as usize])
                )
            })
            .collect();
        // An endpoint with a slack for one kind only.
        for (el, name, other) in [
            (El::Late, "setup", El::Early),
            (El::Early, "hold", El::Late),
        ] {
            let missing: Vec<String> = (0..self.endpoints.len())
                .filter(|&i| self.constrained[i])
                .filter(|&i| {
                    let v = self.endpoints[i].vertex;
                    self.slack_of(v, el).is_none() && self.slack_of(v, other).is_some()
                })
                .map(|i| {
                    format!(
                        "`{}`",
                        names.pin(self.graph.vertex_src[self.endpoints[i].vertex.0 as usize])
                    )
                })
                .collect();
            if !missing.is_empty() {
                notes.push(Diagnostic::new(
                    CHECK_KIND_MISSING,
                    format!(
                        "{} endpoints have no {name} check; first: {}",
                        missing.len(),
                        missing
                            .iter()
                            .take(LISTED)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            }
        }
        if !fwd.dropped_inputs.is_empty() {
            let ports: Vec<String> = fwd
                .dropped_inputs
                .iter()
                .map(|&v| format!("`{}`", names.pin(self.graph.vertex_src[v as usize])))
                .collect();
            notes.push(Diagnostic::new(
                INPUT_DELAY_DROPPED,
                format!(
                    "{} input ports have an input delay for an edge on which the driving cell \
                     has no delay table; the delay is dropped; first: {}",
                    ports.len(),
                    ports
                        .iter()
                        .take(LISTED)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        if !unreached.is_empty() {
            notes.push(Diagnostic::new(
                NO_LAUNCH,
                format!(
                    "{} endpoints have a capture clock and no launch reaches them; first: {}",
                    unreached.len(),
                    unreached
                        .iter()
                        .take(LISTED)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ));
        }
        self.notes = notes;
        Ok(())
    }

    pub(crate) fn ensure(&mut self) -> Result<(), Diagnostic> {
        if self.stale {
            self.update_full(&Job::new(None))?;
        }
        Ok(())
    }

    /// The notes of the last update.
    #[must_use]
    pub fn notes(&self) -> &[Diagnostic] {
        &self.notes
    }

    /// The endpoints, in vertex order.
    #[must_use]
    pub fn endpoints(&self) -> &[Endpoint] {
        &self.endpoints
    }

    /// Whether endpoint `i` has a capture clock; one that has none has no slack.
    #[must_use]
    pub fn is_constrained(&self, i: usize) -> bool {
        self.constrained.get(i).copied().unwrap_or(false)
    }

    /// The graph.
    #[must_use]
    pub fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The resolved constraints.
    #[must_use]
    pub fn resolved(&self) -> &Resolved {
        &self.res
    }

    /// The clock network.
    #[must_use]
    pub fn clock_net(&self) -> &ClockNet {
        &self.clk
    }

    /// The tags of the last update.
    #[must_use]
    pub fn tags(&self) -> &TagTable {
        &self.tags
    }

    /// The values of the last update.
    #[must_use]
    pub fn values(&self) -> &Values {
        &self.vals
    }

    /// The vertex of the pin or port with this flat name.
    #[must_use]
    pub fn vertex(&self, name: &str) -> Option<VertexId> {
        let names = self.src.names();
        self.graph
            .vertex_src
            .iter()
            .position(|&p| names.pin(p) == name)
            .map(|v| VertexId(u32::try_from(v).unwrap_or(NONE)))
    }

    /// The name of vertex `v`.
    #[must_use]
    pub fn name(&self, v: VertexId) -> String {
        self.src.names().pin(self.graph.vertex_src[v.0 as usize])
    }

    pub(crate) fn slots(&self, v: VertexId) -> Range<usize> {
        self.vals.tag_off[v.0 as usize] as usize..self.vals.tag_off[v.0 as usize + 1] as usize
    }

    pub(crate) fn slack_of(&self, v: VertexId, el: El) -> Option<[f64; 2]> {
        let mut best = [f64::INFINITY; 2];
        for s in self.slots(v) {
            for rf in Rf::ALL {
                let a = self.vals.arrival[Values::time_ix(s, el, rf)];
                let r = self.vals.required[Values::time_ix(s, el, rf)];
                if !(a.is_finite() && r.is_finite()) {
                    continue;
                }
                let slack = match el {
                    El::Late => r - a,
                    El::Early => a - r,
                };
                best[rf.idx()] = best[rf.idx()].min(slack);
            }
        }
        (best[0].is_finite() || best[1].is_finite()).then_some(best)
    }

    /// The slack of vertex `v` for analysis kind `el` by edge: setup for late, hold for early.
    /// An edge with no constrained path has `INFINITY`; `None` when no edge has.
    ///
    /// # Errors
    /// `TIM0001` for a scenario other than 0; the errors of [`Timer::update_full`].
    pub fn slack(
        &mut self,
        v: VertexId,
        sc: Scenario,
        el: El,
    ) -> Result<Option<[f64; 2]>, Diagnostic> {
        check_scenario(sc)?;
        self.ensure()?;
        Ok(self.slack_of(v, el))
    }

    fn per_tag(&self, v: VertexId, array: &[f64]) -> PerTag {
        self.slots(v)
            .map(|s| {
                let mut a = [[f64::NAN; 2]; 2];
                for el in El::ALL {
                    for rf in Rf::ALL {
                        a[el.idx()][rf.idx()] = array[Values::time_ix(s, el, rf)];
                    }
                }
                (self.vals.tag_slots[s], a)
            })
            .collect()
    }

    /// The arrival times at `v` per tag, `[el][rf]`; NaN where there is none.
    ///
    /// # Errors
    /// As [`Timer::slack`].
    pub fn arrival(&mut self, v: VertexId, sc: Scenario) -> Result<PerTag, Diagnostic> {
        check_scenario(sc)?;
        self.ensure()?;
        if self.clk.is_member(v) {
            return Ok(self.clock_pin_arrival(v));
        }
        Ok(self.per_tag(v, &self.vals.arrival))
    }

    /// The ideal arrival of the clocks at a pin of the clock network: edge time plus latency, per launch tag
    /// (the clock and the edge at its source), at the edge of the pin that the source edge makes.
    fn clock_pin_arrival(&self, v: VertexId) -> PerTag {
        let mut by_tag: BTreeMap<TagId, Arr> = BTreeMap::new();
        for &(_, clock, pol) in self.clk.reach_at(v) {
            for pin_edge in Rf::ALL {
                for el in El::ALL {
                    let (edge, at) = clock_arrival(&self.res, v, clock, pol, pin_edge, el);
                    let tag = Tag {
                        clock,
                        edge,
                        from: Origin::Internal,
                        exc: ExcState::NONE,
                    };
                    if let Some(id) = self.tags.id_of(&tag) {
                        by_tag.entry(id).or_insert([[f64::NAN; 2]; 2])[el.idx()][pin_edge.idx()] =
                            at;
                    }
                }
            }
        }
        by_tag.into_iter().collect()
    }

    /// The required times at `v` per tag, `[el][rf]`; NaN where there is none.
    ///
    /// # Errors
    /// As [`Timer::slack`].
    pub fn required(&mut self, v: VertexId, sc: Scenario) -> Result<PerTag, Diagnostic> {
        check_scenario(sc)?;
        self.ensure()?;
        Ok(self.per_tag(v, &self.vals.required))
    }

    /// The slew at `v`, `[el][rf]`; NaN where there is none.
    ///
    /// # Errors
    /// As [`Timer::slack`].
    pub fn slew(&mut self, v: VertexId, sc: Scenario) -> Result<[[f64; 2]; 2], Diagnostic> {
        check_scenario(sc)?;
        self.ensure()?;
        let mut s = [[f64::NAN; 2]; 2];
        for el in El::ALL {
            for rf in Rf::ALL {
                s[el.idx()][rf.idx()] = self.vals.slew[Values::slew_ix(v.0 as usize, el, rf)];
            }
        }
        Ok(s)
    }

    /// The worst slack and the total negative slack of the constrained endpoints for `el`.
    /// Endpoints without a capture clock or without a launch are left out of both. The worst
    /// slack is `None` when no endpoint has a slack. The total is summed in fixed point at
    /// `TNS_SCALE`, as in the summary.
    ///
    /// # Errors
    /// As [`Timer::slack`].
    pub fn wns_tns(&mut self, sc: Scenario, el: El) -> Result<(Option<f64>, f64), Diagnostic> {
        check_scenario(sc)?;
        self.ensure()?;
        let mut acc = Acc::new(TNS_SCALE);
        for (i, e) in self.endpoints.iter().enumerate() {
            if !self.constrained[i] {
                continue;
            }
            if let Some(s) = self.slack_of(e.vertex, el) {
                acc.add(s[0].min(s[1]) + 0.0)?;
            }
        }
        Ok(((acc.wns.is_finite()).then_some(acc.wns), acc.tns_ps()))
    }
}

fn first_error(ds: &[Diagnostic]) -> Diagnostic {
    ds.iter()
        .find(|d| d.severity() == sc_api::diag::Severity::Error)
        .or_else(|| ds.first())
        .cloned()
        .unwrap_or_else(|| invariant("constraint resolution failed without a diagnostic"))
}

#[cfg(test)]
#[path = "timer_tests.rs"]
pub(crate) mod tests;
