//! The tree of one flat net: the segments in post-order, each reduced level by level.
//!
//! Ours, after the bottom-up clustering idea of \[@alpert02\] (see `cluster`). The rule for a
//! segment (one module-local net, see `segment`):
//!
//! 1. The movable terminals are its leaf sinks and the pins of child instances that the signal
//!    goes down into. A child segment (done earlier, post-order) has exposed the load of its
//!    port-bound net; that load is one terminal at the child pin, or, behind a port of this
//!    segment, a fixed load. It carries the pins it stands for at their own places, and every
//!    stage estimate uses those places, so the wire to each pin is counted as the check counts
//!    it. A segment with nothing on its input net exposes nothing.
//! 2. Levels run while the terminals do not fit the input side of the segment: the driver for
//!    the root (its own capacitance and fanout limits), one stage of the largest allowed buffer
//!    for any other segment. Each level must strictly reduce the number of terminals, else the
//!    segment stays as it is: `NetBuild::root_over` when the terminals meet every limit of the
//!    driver and only the one stage that `select = stage` asks at the root is exceeded, `OPT0301`
//!    when the driver is over its slew limit with one buffer input at its pin, else `OPT0018`.
//! 3. A segment with fixed ports keeps them on its port-bound net. When the fixed loads fit
//!    one stage but the terminals and the fixed loads together do not fit the input side, the
//!    input side gets its own net and a buffer drives the port-bound net from it (the upward
//!    rule). The input side is the driver pin or the entry pin; an entry through a port or a
//!    driver that is a port cannot move, so nothing is inserted there. If the fixed loads alone
//!    exceed one stage, the output ports that lead to movable segments of the parent module are
//!    punched (`try_punch`; the loads behind them get levels and, when a level cannot reduce
//!    them, repeaters in the parent). Else, when their pin load and fanout fit one stage and
//!    only the wire from the input side does not, a buffer at their centroid drives them
//!    (`drive_far`) and its input joins the terminals, which the levels and the repeaters
//!    bring to the input side; when that fails, or the fixed loads exceed one stage by pin
//!    load or fanout, the loads behind them that can move are brought to the input side
//!    (`pull`), through the ports of the segments behind them as well (`roots`, `behind`). A
//!    segment entered through a port (`through_port`) instead brings the loads behind its
//!    fixed ports to its entry (`pull`), or moves its entry to them when one stage there
//!    fits them (below the top), whichever lies nearer the driver of the flat net first. Else
//!    the fixed loads stay on the net over their limit and the tree is built around them (`OPT0024`, with the test that failed). When the fixed loads of a
//!    segment entered through a port fit one stage alone but the repeaters fail with them at
//!    the entry, they are pulled to the entry and the repeaters run again
//!    (`pull_for_repeaters`, taken back when that does not help).
//! 4. The load left on the input side of the segment is exposed to the segment on the other
//!    side of that boundary.
//!
//! A sink whose pin capacitance alone is above the capacitance limit of every allowed buffer
//! is put alone behind the largest buffer (`OPT0016`); so is the load a child module exposes
//! at a pin when it is above that limit (`OPT0045`).
//!
//! A new buffer is placed with its origin at its place; its pins are at the offsets of
//! `BufferCell`, as the timer places them. Every stage of a buffer starts at its output pin
//! (`BufferCell::out_at`) and every buffer input is a terminal at its pin
//! (`BufferCell::input_term`), so the stage estimated is the stage built.
//!
//! Memory: the terminals of one segment (about 64 B each) plus the order, one cluster list and
//! the plan of the net, twice while a punch or a pull runs (its roll-back copy) and three times
//! with the roots of the segments it takes while `pull_for_repeaters` runs its pull; the exposed
//! pins of every segment (24 B each), a pin listed once per segment between it and the root,
//! shared by the terminals that stand for it. The caller runs nets in parallel, so the peak is
//! the number of threads times the arrays of the largest net times its depth of segments. The runs
//! of a split level and the solutions of a candidate of the dynamic program run on all threads
//! (nested in the nets), so a thread that waits inside one may start another net: the peak is
//! the arrays of the nets in flight, bounded by the nets the workers hold together with the
//! fragments of the runs of the net they are on (one plan fragment per run, a few hundred bytes
//! per buffer).

use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, manhattan};
use craft_core::id::{LibCellId, ModuleId};
use craft_kernel::try_map_costed;
use sc_buffer::choose::{Stage, by_area, largest, pick, pick_timed};
use sc_buffer::cluster::{Cx, Over, centroid};
use sc_buffer::vg::{Extra, Node, Out, Shape, Solution, Source, Vg, critical_len};
use sc_buffer::{BuildKnobs, DriverIn, Q_FREE, Src, StageSink, Term};
use sc_steiner::Lut;

use crate::codes::{
    DP_FALLBACK, DP_SINKS, DRIVER_SLEW, FIXED_PORTS, LARGE_EXPOSURE, LARGE_PORT, LARGE_SINK,
    NO_PROGRESS, PUNCHED,
};
use crate::plan::{BufferPlan, NetRef, NewBuffer, PinMove, PortMove, Punch};
use crate::segment::{Entry, Link};
use crate::tree::{CritNet, NetBuild, NetInput};

/// What the builder of one run of `split_repeaters` made, with the numbers of that builder.
struct RunFrag {
    plan: BufferPlan,
    /// The inputs it gave to buffers of the plan before it.
    foreign: Vec<(u32, NetRef)>,
    /// The work and the candidates of its dynamic programs.
    work: u64,
    candidates: u64,
    /// The terminals the run left.
    out: Vec<Term>,
    depth: u32,
}

/// A fixed load on the port-bound net of a segment.
#[derive(Clone)]
struct Fixed {
    /// The index of the port in `Segment::ports`, `usize::MAX` for none.
    port: usize,
    /// The segment behind the port, when the port leads to one.
    child: Option<u32>,
    at: Point,
    cap: f64,
    fanout: f64,
    max_trans: f64,
    /// The pins of the load at their places, `None` for one at `at` (see `Term::pts`).
    pts: Option<Arc<[StageSink]>>,
    /// Whether a required time reaches the load (`Term::timed`): the load a child segment
    /// exposes says so; an open output port counts as timed.
    timed: bool,
}

impl Fixed {
    /// Appends its pins at their places.
    fn sinks_into(&self, out: &mut Vec<StageSink>) {
        match &self.pts {
            Some(p) => out.extend_from_slice(p),
            None => out.push(StageSink {
                at: self.at,
                cap_ff: self.cap,
                pin: None,
            }),
        }
    }
}

/// The sinks of a stage over `terms` and `fixed`: every pin at its place.
fn stage_sinks<'t>(terms: impl IntoIterator<Item = &'t Term>, fixed: &[Fixed]) -> Vec<StageSink> {
    let mut out = Vec::new();
    for t in terms {
        t.sinks_into(&mut out);
    }
    for f in fixed {
        f.sinks_into(&mut out);
    }
    out
}

/// The load a segment exposes at its input boundary: `at` stands for it in orders and
/// centroids, `pts` are the pins it leaves on its input net, at their places.
#[derive(Clone)]
struct Expo {
    at: Point,
    cap: f64,
    fanout: f64,
    max_trans: f64,
    pts: Arc<[StageSink]>,
    /// Whether a required time reaches a pin of the load (`Term::timed`).
    timed: bool,
}

/// The terminals a solution leaves on its input net: unbuffered terminals and top buffers.
fn tops(sol: &Solution) -> usize {
    let mut stack = vec![sol.root];
    let mut n = 0;
    while let Some(i) = stack.pop() {
        match sol.arena[i as usize] {
            Node::Join(a, b) => stack.extend([a, b]),
            Node::Leaf(_) | Node::Buf { .. } => n += 1,
        }
    }
    n
}

/// What `Builder::pull_for_repeaters` gives: the terminals left on the input net and the depth
/// of the repeaters, or why not (`None` when it was not tried).
type PulledRepeaters = Result<(Vec<Term>, u32), Option<String>>;

/// Which limits the input side of a segment has.
#[derive(Clone, Copy)]
enum Top {
    /// The driver cell of the flat net, with its limits.
    Driver {
        cap: f64,
        fanout: f64,
        trans: f64,
        cell: LibCellId,
        out_pin: u16,
        pin: u32,
    },
    /// One stage of the largest buffer.
    Stage,
}

struct Builder<'a> {
    input: &'a NetInput<'a>,
    cx: Cx<'a>,
    order: Vec<usize>,
    big: usize,
    plan: BufferPlan,
    notes: Vec<Diagnostic>,
    expo: Vec<Option<Expo>>,
    /// The final terminals of a segment whose load a pull can bring elsewhere: entered by a pin,
    /// no cycle pin, no input buffer, no far buffer, no punch or pull of its own, and every port
    /// leads to such a segment or to one that exposes nothing (see `behind`); a port of its own
    /// that leaves the design stops it, loaded or not, since what it drives outside stays at its
    /// place (an unloaded port further on, behind a segment that exposes nothing, is not seen:
    /// the builder counts no wire to an unloaded port anywhere). A punch takes only those
    /// without a port.
    roots: Vec<Option<Vec<Term>>>,
    /// For a segment in `roots`: the segments behind its ports that have a load, in port order.
    behind: Vec<Vec<u32>>,
    punched: u32,
    /// The block module a punch stopped at (`OPT0156`).
    block_stop: Option<String>,
    levels: u32,
    root_load: f64,
    /// See `NetBuild::root_over`.
    root_over: Option<Over>,
    /// See `NetBuild::driver_kept`.
    driver_kept: bool,
    vg_work: u64,
    vg_candidates: u64,
    /// The candidate spacing of the dynamic program of this net, set at its first use.
    step: std::cell::OnceCell<i64>,
    /// The number of the first new net and of the first new buffer of `plan`: zero for the
    /// builder of a net, the sizes of the plan at the start for the builder of one run of
    /// `split_repeaters`, whose numbers follow on those of the plan it is merged into.
    net_base: u32,
    buf_base: u32,
    /// The inputs this builder gave to buffers below `buf_base`.
    foreign: Vec<(u32, NetRef)>,
    /// A net the step model prices as a tree (`NetInput::crit`), with the input slew its
    /// buffers are timed at (`choose::target_slew`).
    crit: Option<(CritNet, f64)>,
    /// Whether the root of such a net is still held to the load of the model: it is let go when
    /// a level cannot reduce the terminals and they fit the driver without it.
    crit_open: std::cell::Cell<bool>,
}

/// The rule of a net the step model prices as a tree (`NetInput::crit`) with the input slew of
/// its buffers; `None` for another net or one with no finite required time.
///
/// # Errors
/// What the stage model reports.
fn crit_of(input: &NetInput<'_>) -> Result<Option<(CritNet, f64)>, Diagnostic> {
    let Some(c) = input.crit else {
        return Ok(None);
    };
    let any = input
        .segments
        .iter()
        .flat_map(|s| &s.sinks)
        .any(|t| t.timed && t.q_ps < Q_FREE);
    if !any {
        return Ok(None);
    }
    let slew = sc_buffer::choose::target_slew(input.model, &input.buffers)?;
    Ok(Some((c, slew)))
}

/// Builds the tree of one flat net. The plan is empty when the net needs nothing.
///
/// # Errors
/// What the stage model reports; `STN0001` for the FLUTE tables.
pub fn build_net(input: &NetInput<'_>) -> Result<NetBuild, Diagnostic> {
    let big = largest(&input.buffers);
    let cx = Cx {
        model: input.model,
        bmax: &input.buffers[big],
        knobs: &input.knobs,
        lut: Lut::load()?,
    };
    let mut b = Builder {
        input,
        cx,
        order: by_area(&input.buffers),
        big,
        plan: BufferPlan::default(),
        notes: Vec::new(),
        expo: vec![None; input.segs.segs.len()],
        roots: vec![None; input.segs.segs.len()],
        behind: vec![Vec::new(); input.segs.segs.len()],
        punched: 0,
        block_stop: None,
        levels: 0,
        root_load: 0.0,
        root_over: None,
        driver_kept: false,
        vg_work: 0,
        vg_candidates: 0,
        step: std::cell::OnceCell::new(),
        net_base: 0,
        buf_base: 0,
        foreign: Vec::new(),
        crit: crit_of(input)?,
        crit_open: std::cell::Cell::new(true),
    };
    for &s in &input.segs.post {
        b.segment(s as usize)?;
    }
    // A port keeps the net of its name: see `BufferPlan::swap_root_net`.
    if let (Some(port), Some(Entry::Driver(driver))) =
        (input.keep_port, input.segs.segs.first().map(|s| s.entry))
    {
        let seg = &input.segs.segs[0];
        let moved: std::collections::BTreeSet<craft_core::id::PinId> =
            b.plan.moves.iter().map(|m| m.pin).collect();
        let stay_pins: Vec<craft_core::id::PinId> = seg
            .sinks
            .iter()
            .copied()
            .filter(|p| !moved.contains(p))
            .collect();
        let moved_ports: std::collections::BTreeSet<_> =
            b.plan.port_moves.iter().map(|m| m.port).collect();
        let stay_ports: Vec<_> = seg
            .ports
            .iter()
            .map(|e| e.port)
            .filter(|q| !moved_ports.contains(q))
            .collect();
        b.plan
            .swap_root_net(seg.net, port, driver, &stay_pins, &stay_ports);
    }
    Ok(NetBuild {
        plan: b.plan,
        notes: b.notes,
        block_stop: b.block_stop,
        levels: b.levels,
        root_load_ff: b.root_load,
        root_over: b.root_over,
        driver_kept: b.driver_kept,
        vg_work: b.vg_work,
        vg_candidates: b.vg_candidates,
        sinks: input.segments.iter().map(|s| s.sinks.len() as u64).sum(),
        untimed_sinks: input
            .segments
            .iter()
            .flat_map(|s| &s.sinks)
            .filter(|t| !t.timed)
            .count() as u64,
        untimed_fanout: {
            let lim = input.buffers[big]
                .out_max_fanout
                .min(input.knobs.max_fanout);
            (sc_buffer::cluster::untimed_fanout(lim), !lim.is_finite())
        },
    })
}

/// The first limit that one stage of the largest of `buffers` breaks for `terms` at their
/// centroid, with the name of that buffer; `None` when the stage carries them. This is
/// `Cx::one_stage`, the test of the builder, for the selection of the nets that need a tree
/// (`select = stage`). The arrays are the sinks of one net, so per thread the memory is that
/// of the largest net.
///
/// # Errors
/// What the stage model reports; `STN0001` for the FLUTE tables.
pub fn stage_over(
    buffers: &[sc_buffer::BufferCell],
    model: &dyn sc_buffer::StageModel,
    knobs: &BuildKnobs,
    terms: &[Term],
) -> Result<Option<(Over, String)>, Diagnostic> {
    if buffers.is_empty() {
        return Ok(None);
    }
    let big = largest(buffers);
    let cx = Cx {
        model,
        bmax: &buffers[big],
        knobs,
        lut: Lut::load()?,
    };
    Ok(cx.one_stage(terms)?.map(|o| (o, buffers[big].name.clone())))
}

/// A builder for one run of `split_repeaters`, numbering on from `net_base` and `buf_base`.
fn run_builder<'a>(
    (input, cx, order, big): (&'a NetInput<'a>, &Cx<'a>, &[usize], usize),
    net_base: usize,
    buf_base: usize,
    step: Option<i64>,
) -> Builder<'a> {
    Builder {
        input,
        cx: Cx { ..*cx },
        order: order.to_vec(),
        big,
        plan: BufferPlan::default(),
        notes: Vec::new(),
        expo: Vec::new(),
        roots: Vec::new(),
        behind: Vec::new(),
        punched: 0,
        block_stop: None,
        levels: 0,
        root_load: 0.0,
        root_over: None,
        driver_kept: false,
        vg_work: 0,
        vg_candidates: 0,
        step: step.map_or_else(std::cell::OnceCell::new, std::cell::OnceCell::from),
        net_base: u32::try_from(net_base).unwrap_or(u32::MAX),
        buf_base: u32::try_from(buf_base).unwrap_or(u32::MAX),
        foreign: Vec::new(),
        // The runs of a split level are cut by the limits and the gain alone.
        crit: None,
        crit_open: std::cell::Cell::new(true),
    }
}
/// Whether a stage over `terms` and the fixed loads `fixed` has a sink with a required time: a
/// timed terminal or a timed fixed load (`Fixed::timed`).
fn timed(terms: &[Term], fixed: &[Fixed]) -> bool {
    fixed.iter().any(|f| f.timed) || terms.iter().any(|t| t.timed)
}

fn min_trans<'t>(it: impl IntoIterator<Item = &'t f64>) -> f64 {
    it.into_iter().copied().fold(f64::INFINITY, f64::min)
}

impl Builder<'_> {
    fn attach(&mut self, t: &Term, to: NetRef) {
        match t.src {
            Src::Pin(pin) => self.plan.moves.push(PinMove { pin, to }),
            Src::Port(port) => self.plan.port_moves.push(PortMove { port, to }),
            Src::Buf(j) => self.set_input(j, to),
            // The load is behind a punched port: its terminals were attached already.
            Src::Outer => {}
        }
    }

    fn new_net(&mut self, module: ModuleId) -> u32 {
        self.plan.nets.push(module);
        u32::try_from(self.plan.nets.len() - 1)
            .unwrap_or(u32::MAX)
            .saturating_add(self.net_base)
    }

    /// Sets the input net of the buffer `j` (a number of the plan of the whole net). A buffer
    /// below `buf_base` belongs to the builder this one runs for, and its input is kept apart
    /// until the fragment is merged.
    fn set_input(&mut self, j: u32, to: NetRef) {
        match j.checked_sub(self.buf_base) {
            Some(k) => self.plan.buffers[k as usize].input = to,
            None => self.foreign.push((j, to)),
        }
    }

    /// The number of the last buffer of the plan, in the plan of the whole net.
    fn last_buffer(&self) -> u32 {
        u32::try_from(self.plan.buffers.len() - 1)
            .unwrap_or(u32::MAX)
            .saturating_add(self.buf_base)
    }

    /// Whether the terminals and the fixed loads fit the input side `top`.
    fn fits(
        &self,
        terms: &[Term],
        fixed: &[Fixed],
        top: Top,
        entry: Point,
    ) -> Result<bool, Diagnostic> {
        Ok(self.check(terms, fixed, top, entry)?.is_none())
    }

    /// The first limit of the input side `top` that the terminals and the fixed loads break,
    /// `None` when they fit. The tests run in the order pin load, fanout, load with the wire,
    /// slew.
    fn check(
        &self,
        terms: &[Term],
        fixed: &[Fixed],
        top: Top,
        entry: Point,
    ) -> Result<Option<Over>, Diagnostic> {
        let cap: f64 =
            terms.iter().map(|t| t.cap_ff).sum::<f64>() + fixed.iter().map(|f| f.cap).sum::<f64>();
        let fo: f64 = terms.iter().map(|t| t.fanout).sum::<f64>()
            + fixed.iter().map(|f| f.fanout).sum::<f64>();
        let mt = min_trans(
            terms
                .iter()
                .map(|t| &t.max_trans)
                .chain(fixed.iter().map(|f| &f.max_trans)),
        );
        if matches!(top, Top::Stage) {
            // One stage of the largest buffer: the rule of `Cx::one_stage`, shared with the
            // selection of the nets that need a tree. The input side of a segment that is not
            // driven by a cell keeps the gain bound whether its terminals are timed or not: what
            // it leaves there is a load on a stage of the parent (or of the port), which may serve
            // timed sinks, so it stays as small as before; the clusters below it are sized by
            // their own terminals (`Cx::cut`).
            if terms.is_empty() && fixed.is_empty() {
                let (cap_lim, fo_lim) = (self.cx.cap_limit(), self.cx.fanout_limit());
                if cap > cap_lim {
                    return Ok(Some(Over::PinCap(cap, cap_lim)));
                }
                return Ok((fo > fo_lim).then_some(Over::Fanout(fo, fo_lim)));
            }
            let sinks = stage_sinks(terms, fixed);
            return self.cx.stage_over(cap, fo, &sinks, mt, entry, true);
        }
        if let Some(over) = self.driver_over(terms, fixed, top, entry)? {
            return Ok(Some(over));
        }
        if terms.is_empty() && fixed.is_empty() {
            return Ok(None);
        }
        // A net the step model prices as a tree: the driver sees no more pin load than the
        // model priced, the load at which its tree regime starts.
        if let Some((c, _)) = self.crit
            && self.crit_open.get()
            && timed(terms, fixed)
            && cap > c.root_cap_ff
        {
            return Ok(Some(Over::PinCap(cap, c.root_cap_ff)));
        }
        if self.input.root_stage {
            // Under `select = stage` the root also has to be one stage of the largest buffer.
            let sinks = stage_sinks(terms, fixed);
            return self
                .cx
                .stage_over(cap, fo, &sinks, mt, entry, timed(terms, fixed));
        }
        Ok(None)
    }

    /// The first limit of the driver of the net that the terminals and the fixed loads break,
    /// `None` when they meet all of them or `top` is no driver: the design rules of the root,
    /// without the bounds on its load that the trees add (`CritNet`, `NetInput::root_stage`).
    fn driver_over(
        &self,
        terms: &[Term],
        fixed: &[Fixed],
        top: Top,
        entry: Point,
    ) -> Result<Option<Over>, Diagnostic> {
        let Top::Driver {
            cap: d_cap,
            fanout: d_fanout,
            trans,
            cell,
            out_pin,
            pin,
        } = top
        else {
            return Ok(None);
        };
        let k = &self.input.knobs;
        let cap: f64 =
            terms.iter().map(|t| t.cap_ff).sum::<f64>() + fixed.iter().map(|f| f.cap).sum::<f64>();
        let fo: f64 = terms.iter().map(|t| t.fanout).sum::<f64>()
            + fixed.iter().map(|f| f.fanout).sum::<f64>();
        let mt = min_trans(
            terms
                .iter()
                .map(|t| &t.max_trans)
                .chain(fixed.iter().map(|f| &f.max_trans)),
        );
        // A driver with no limit takes the built-in bound of the trees when no sink is timed, as a
        // cluster of untimed terminals does (`Cx::fanout_limit_of`).
        let drv_fo = d_fanout.min(k.max_fanout);
        let drv_fo = if timed(terms, fixed) {
            drv_fo
        } else {
            sc_buffer::cluster::untimed_fanout(drv_fo)
        };
        let (cap_lim, fo_lim) = (k.share * d_cap, k.share * drv_fo);
        if cap > cap_lim {
            return Ok(Some(Over::PinCap(cap, cap_lim)));
        }
        if fo > fo_lim {
            return Ok(Some(Over::Fanout(fo, fo_lim)));
        }
        if terms.is_empty() && fixed.is_empty() {
            return Ok(None);
        }
        let sinks = stage_sinks(terms, fixed);
        // The driver's own stage: load, and the worst slew at its pin and its sinks.
        let est = self
            .input
            .model
            .estimate_driver(cell, out_pin, pin, entry, &sinks)?;
        let tr_lim = k.share * trans.min(mt);
        if est.load_ff > cap_lim {
            return Ok(Some(Over::Load(est.load_ff, cap_lim)));
        }
        if est.worst_slew_ps > tr_lim {
            return Ok(Some(Over::Slew(est.worst_slew_ps, tr_lim)));
        }
        Ok(None)
    }

    /// Why the levels and the repeaters of segment `s` stop with `terms` on an input side that
    /// does not carry them; `why` is what became of the repeaters.
    fn stopped(
        &mut self,
        s: usize,
        terms: &[Term],
        fixed: &[Fixed],
        top: Top,
        entry: Point,
        why: &str,
    ) -> Result<(), Diagnostic> {
        let input = self.input;
        let Some(over) = self.check(terms, fixed, top, entry)? else {
            return Ok(());
        };
        let net = format!(
            "net `{}`, segment {s} (module `{}`)",
            input.net_name, input.segments[s].module_name
        );
        if matches!(top, Top::Driver { .. }) {
            // The design rules hold: only the load the trees want at the root is exceeded.
            if self.driver_over(terms, fixed, top, entry)?.is_none() {
                self.root_over = Some(over);
                return Ok(());
            }
            // The least a driver with a tree behind it can see: one buffer input at its pin.
            let least = input
                .buffers
                .iter()
                .min_by(|a, b| a.in_cap_ff.total_cmp(&b.in_cap_ff));
            if let Some(b) = least {
                let probe = [Term {
                    at: entry,
                    ..b.input_term(Src::Buf(u32::MAX), entry, Q_FREE)
                }];
                if let Some(Over::Slew(v, l)) = self.driver_over(&probe, &[], top, entry)? {
                    self.notes.push(Diagnostic::new(
                        DRIVER_SLEW,
                        format!(
                            "{net}: the slew of the driver is {v} ps with one input of `{}` at \
                             its pin, above the limit {l} ps, so no tree meets it: the slew at \
                             the inputs of the driver or its size causes it; the tree stops at \
                             {} terminals",
                            b.name,
                            terms.len()
                        ),
                    ));
                    return Ok(());
                }
            }
        }
        let side = match top {
            Top::Driver { .. } => "the driver".to_owned(),
            Top::Stage => format!("one stage of `{}`", input.buffers[self.big].name),
        };
        self.notes.push(Diagnostic::new(
            NO_PROGRESS,
            format!(
                "{net}: a level did not reduce the {} terminals and {side} does not carry them: \
                 {over}; {why}; the tree stops here",
                terms.len()
            ),
        ));
        Ok(())
    }

    /// One level. `None` when no cluster holds two terminals.
    fn level(
        &mut self,
        module: ModuleId,
        entry: Point,
        terms: &[Term],
    ) -> Result<Option<Vec<Term>>, Diagnostic> {
        // Mode `full`: the most critical sinks stay on the input net [@singh90], as many as fit
        // half a stage of the largest buffer; the rest is clustered.
        let mut crit_idx: Vec<usize> = (0..terms.len())
            .filter(|&i| self.input.knobs.full && terms[i].q_ps < self.input.knobs.critical_slack)
            .collect();
        let mut cap_room = 0.5 * self.cx.cap_limit();
        if !self.input.knobs.full
            && let Some((c, slew)) = self.crit.filter(|(c, _)| c.hold_out)
        {
            // A net the step model prices as a tree: the timed sinks within one cluster-buffer
            // delay of the most critical one stay near the root, as many as half the load of
            // the root allows, and never more than half a timed stage of the largest buffer.
            let q_min = terms
                .iter()
                .filter(|t| t.timed && t.q_ps < Q_FREE)
                .map(|t| t.q_ps)
                .fold(f64::INFINITY, f64::min);
            if q_min < Q_FREE {
                let band = self.cx.isolation_band(entry, slew)?;
                crit_idx = (0..terms.len())
                    .filter(|&i| terms[i].timed && terms[i].q_ps <= q_min + band)
                    .collect();
                cap_room = 0.5 * c.root_cap_ff.min(self.cx.cap_limit());
            }
        }
        crit_idx.sort_by(|&a, &b| terms[a].q_ps.total_cmp(&terms[b].q_ps).then(a.cmp(&b)));
        let fo_room = 0.5 * self.cx.fanout_limit();
        let (mut cap, mut fo) = (0.0, 0.0);
        crit_idx.retain(|&i| {
            let fits = cap + terms[i].cap_ff <= cap_room && fo + terms[i].fanout <= fo_room;
            if fits {
                cap += terms[i].cap_ff;
                fo += terms[i].fanout;
            }
            fits
        });
        crit_idx.sort_unstable();
        let held = |i: usize| crit_idx.binary_search(&i).is_ok();
        let crit: Vec<Term> = (0..terms.len())
            .filter(|&i| held(i))
            .map(|i| terms[i].clone())
            .collect();
        let rest: Vec<Term> = (0..terms.len())
            .filter(|&i| !held(i))
            .map(|i| terms[i].clone())
            .collect();
        let terms = rest.as_slice();
        let order = self.cx.order(entry, terms);
        let clusters = self.cx.cut(terms, &order)?;
        if clusters.iter().all(|c| c.len() == 1) {
            return Ok(None);
        }
        let mut out = Vec::with_capacity(clusters.len() + crit.len());
        for c in clusters {
            if let [one] = c.as_slice() {
                out.push(terms[*one].clone());
                continue;
            }
            let members: Vec<&Term> = c.iter().map(|&i| &terms[i]).collect();
            out.push(self.buffer_for(module, &members, None)?);
        }
        out.extend(crit);
        Ok(Some(out))
    }

    /// The level of a net of `opt.buffer.gain_trees` that fills its input side
    /// (`CritNet::fill`): the terminals in the order of their required times, the most critical
    /// first, stay on the input net, as many as leave it within its limits together with the
    /// buffer inputs of the clusters of the others. The published rule of the fanout problem:
    /// the sinks sorted by required time, the critical ones on the driver and the others
    /// behind buffers (\[@singh90\]; the command `buffer` of \[@abc-repo\] groups the least
    /// critical fanouts of a node behind a buffer until the node meets its gain and fanout
    /// bounds). `None` when no count of held terminals fits, which is the case
    /// of a net of more terminals than one level of buffers under the fanout bound can serve:
    /// the level of the band of the critical sinks (`level`) takes it then.
    ///
    /// Work: at most one cut and one stage estimate of the input side for each count of held
    /// terminals, which the fanout bound of the stage limits.
    fn fill_level(
        &mut self,
        module: ModuleId,
        entry: Point,
        terms: &[Term],
        fixed: &[Fixed],
        top: Top,
    ) -> Result<Option<Vec<Term>>, Diagnostic> {
        if self.input.knobs.full || !self.crit.is_some_and(|(c, _)| c.fill) {
            return Ok(None);
        }
        let n = terms.len();
        let fo = self.cx.fanout_limit();
        if n < 3 || !fo.is_finite() {
            return Ok(None);
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a small positive bound"
        )]
        let fo = fo.max(0.0).floor() as usize;
        // The most critical first; a terminal with no required time last, ties by index.
        let q_of = |t: &Term| if t.timed { t.q_ps } else { f64::INFINITY };
        let mut by_q: Vec<usize> = (0..n).collect();
        by_q.sort_by(|&a, &b| q_of(&terms[a]).total_cmp(&q_of(&terms[b])).then(a.cmp(&b)));
        for k in (1..=fo.saturating_sub(1).min(n - 2)).rev() {
            // The others need at least `(n - k) / fo` buffers, each a terminal of the input net.
            // The room of the input net is read as that of a buffer stage here: a driver with a
            // larger limit of its own has some counts left out, never a wrong one tried.
            if (n - k).div_ceil(fo.max(1)) > fo - k {
                continue;
            }
            let mut held = vec![false; n];
            for &i in &by_q[..k] {
                held[i] = true;
            }
            let rest: Vec<Term> = (0..n)
                .filter(|&i| !held[i])
                .map(|i| terms[i].clone())
                .collect();
            let order = self.cx.order(entry, &rest);
            let clusters = self.cx.cut(&rest, &order)?;
            if clusters.iter().all(|c| c.len() == 1) {
                continue;
            }
            // The input side as it would be: the held terminals and one buffer input for each
            // cluster, the buffer that `buffer_for` picks.
            let mut probe: Vec<Term> = (0..n)
                .filter(|&i| held[i])
                .map(|i| terms[i].clone())
                .collect();
            for c in &clusters {
                if let [one] = c.as_slice() {
                    probe.push(rest[*one].clone());
                    continue;
                }
                let members: Vec<&Term> = c.iter().map(|&i| &rest[i]).collect();
                let at = centroid(members.iter().map(|t| t.at));
                let sinks = stage_sinks(members.iter().copied(), &[]);
                let st = Stage {
                    at,
                    sinks: &sinks,
                    fanout: members.iter().map(|t| t.fanout).sum(),
                    min_trans: min_trans(members.iter().map(|t| &t.max_trans)),
                };
                let bi = pick(&self.cx, &self.input.buffers, &self.order, self.big, &st)?;
                probe.push(Term {
                    timed: members.iter().any(|t| t.timed),
                    ..self.input.buffers[bi].input_term(Src::Buf(u32::MAX), at, Q_FREE)
                });
            }
            if !self.fits(&probe, fixed, top, entry)? {
                continue;
            }
            let mut out = Vec::with_capacity(clusters.len() + k);
            for c in clusters {
                if let [one] = c.as_slice() {
                    out.push(rest[*one].clone());
                    continue;
                }
                let members: Vec<&Term> = c.iter().map(|&i| &rest[i]).collect();
                out.push(self.buffer_for(module, &members, None)?);
            }
            out.extend((0..n).filter(|&i| held[i]).map(|i| terms[i].clone()));
            return Ok(Some(out));
        }
        Ok(None)
    }

    /// A buffer for `members`: a new net for them, the buffer driving it. Returns the terminal
    /// of the buffer input. `forced` is the buffer of a sink that is too large.
    fn buffer_for(
        &mut self,
        module: ModuleId,
        members: &[&Term],
        forced: Option<usize>,
    ) -> Result<Term, Diagnostic> {
        let at = centroid(members.iter().map(|t| t.at));
        let sinks = stage_sinks(members.iter().copied(), &[]);
        let fanout: f64 = members.iter().map(|t| t.fanout).sum();
        let mt = min_trans(members.iter().map(|t| &t.max_trans));
        let st = Stage {
            at,
            sinks: &sinks,
            fanout,
            min_trans: mt,
        };
        // A net the step model prices as a tree: the required time at the buffer input, which the
        // hold-out of the level above reads.
        let mut crit_q = None;
        let bi = if let Some(i) = forced {
            i
        } else if let Some((_, slew)) = self.crit
            && !self.input.knobs.full
            && members.iter().any(|t| t.timed)
        {
            let mut q = Vec::with_capacity(sinks.len());
            for t in members {
                let n = t.pts.as_ref().map_or(1, |p| p.len());
                q.extend(std::iter::repeat_n(t.q_ps, n));
            }
            let (i, r) = pick_timed(
                &self.cx,
                &self.input.buffers,
                &self.order,
                self.big,
                &st,
                &q,
                slew,
            )?;
            crit_q = Some(r);
            i
        } else {
            pick(&self.cx, &self.input.buffers, &self.order, self.big, &st)?
        };
        let net = self.new_net(module);
        let cell = self.input.buffers[bi].clone();
        for m in members {
            self.attach(m, NetRef::New(net));
        }
        self.plan.buffers.push(NewBuffer {
            module,
            cell: cell.cell,
            at,
            input: NetRef::New(u32::MAX),
            output: NetRef::New(net),
        });
        let q = if self.input.knobs.full {
            members.iter().map(|t| t.q_ps).fold(f64::INFINITY, f64::min)
        } else if let Some(r) = crit_q {
            r
        } else if self.crit.is_some() {
            Q_FREE
        } else {
            0.0
        };
        let j = self.last_buffer();
        Ok(Term {
            timed: members.iter().any(|t| t.timed),
            ..cell.input_term(Src::Buf(j), at, q)
        })
    }

    /// Writes the decisions of `sol` into the plan and returns the terminals left on the input
    /// net: unbuffered terminals and the inputs of the top buffers. A buffer input is untimed
    /// when no terminal of `terms` is timed.
    fn apply_vg(&mut self, module: ModuleId, sol: &Solution, terms: &[Term]) -> (Vec<Term>, u32) {
        let timed = terms.iter().any(|t| t.timed);
        let mut top = Vec::new();
        let mut deepest = 0_u32;
        let mut stack: Vec<(u32, Option<u32>, u32)> = vec![(sol.root, None, 0)];
        while let Some((n, dest, depth)) = stack.pop() {
            match sol.arena[n as usize] {
                Node::Leaf(i) => {
                    let t = terms[i as usize].clone();
                    match dest {
                        None => top.push(t),
                        Some(net) => self.attach(&t, NetRef::New(net)),
                    }
                }
                Node::Join(a, b) => {
                    stack.push((b, dest, depth));
                    stack.push((a, dest, depth));
                }
                Node::Buf { at, buf, child, q } => {
                    let cell = self.input.buffers[buf as usize].clone();
                    let net = self.new_net(module);
                    self.plan.buffers.push(NewBuffer {
                        module,
                        cell: cell.cell,
                        at,
                        input: NetRef::New(u32::MAX),
                        output: NetRef::New(net),
                    });
                    let j = self.last_buffer();
                    let t = Term {
                        timed,
                        ..cell.input_term(Src::Buf(j), at, q)
                    };
                    match dest {
                        None => top.push(t),
                        Some(d) => self.attach(&t, NetRef::New(d)),
                    }
                    deepest = deepest.max(depth + 1);
                    stack.push((child, Some(net), depth + 1));
                }
            }
        }
        (top, deepest)
    }

    /// The distance between the candidate positions of the dynamic program: `dp_step_um`, or a
    /// fraction of the critical length of the buffers when that is longer (`dp_segments`).
    fn candidate_step(&self) -> Result<i64, Diagnostic> {
        let k = &self.input.knobs;
        if let Some(s) = self.step.get() {
            return Ok(*s);
        }
        let step = if k.segments > 0 && k.step_dbu > 0 {
            match critical_len(self.input.model, &self.input.buffers, k.share)? {
                Some(l) => k.step_dbu.max(l / k.segments),
                None => k.step_dbu,
            }
        } else {
            k.step_dbu
        };
        Ok(*self.step.get_or_init(|| step))
    }

    /// Runs the dynamic program on `terms` entered at `entry`. With no timed terminal its stage
    /// at the entry is held to the limits only, as a cluster of untimed terminals
    /// (`Cx::cap_limit_of`, `Cx::fanout_limit_of`).
    fn run_vg(
        &mut self,
        source: Source,
        entry: Point,
        terms: &[Term],
        extra: &Extra,
    ) -> Result<Out, Diagnostic> {
        let input = self.input;
        let step = self.candidate_step()?;
        let any_timed = terms.iter().any(|t| t.timed);
        let knobs = BuildKnobs {
            step_dbu: step,
            gain: if any_timed {
                input.knobs.gain
            } else {
                f64::INFINITY
            },
            // The built-in bound only when no buffer and no knob gives a limit, the rule of
            // `Cx::fanout_limit_of`; a buffer with a limit of its own keeps it.
            max_fanout: if any_timed
                || input.knobs.max_fanout.is_finite()
                || input.buffers.iter().any(|b| b.out_max_fanout.is_finite())
            {
                input.knobs.max_fanout
            } else {
                sc_buffer::FANOUT_BACKSTOP
            },
            ..input.knobs
        };
        let shape = Shape::new(entry, terms, &knobs, self.cx.lut);
        let vg = Vg {
            model: input.model,
            buffers: &input.buffers,
            knobs: &knobs,
            prune_by_cost: true,
            in_slew_ps: None,
        };
        let out = vg.solve(source, &shape, terms, extra)?;
        self.vg_work += out.work;
        self.vg_candidates += out.candidates;
        Ok(out)
    }

    /// Repeaters: when no cluster holds two terminals, the dynamic program puts buffers along
    /// the Steiner edges so that every stage meets the limits. The terminals left on the input
    /// net, or the reason it could not be done.
    fn repeaters(
        &mut self,
        module: ModuleId,
        entry: Point,
        terms: &[Term],
        fixed: &[Fixed],
        top: Top,
    ) -> Result<Result<(Vec<Term>, u32), String>, Diagnostic> {
        let k = &self.input.knobs;
        if k.logical {
            return Ok(Err(
                "the logical topology has no distances to bridge".to_owned()
            ));
        }
        if k.dp_sinks >= 2 && terms.len() > k.dp_sinks {
            return Ok(Ok(self.split_repeaters(module, entry, terms)?));
        }
        if terms.len() > k.dp_sinks {
            return Ok(Err(format!(
                "{} terminals are more than `opt.buffer.dp_sinks` = {}",
                terms.len(),
                k.dp_sinks
            )));
        }
        let source = match top {
            Top::Driver {
                cap,
                fanout,
                trans,
                cell,
                out_pin,
                pin,
            } => Source::Driver(DriverIn {
                cell,
                out_pin,
                pin,
                max_trans: trans,
                max_cap: cap,
                max_fanout: fanout,
            }),
            Top::Stage => Source::Stage,
        };
        let extra = Extra {
            sinks: stage_sinks([], fixed),
            fanout: fixed.iter().map(|f| f.fanout).sum(),
            mt: min_trans(fixed.iter().map(|f| &f.max_trans)),
        };
        let out = self.run_vg(source, entry, terms, &extra)?;
        match out.sol {
            None => Ok(Err(format!(
                "no placement of buffers at the candidates (step {} database units) gives \
                 every stage within the limits",
                k.step_dbu
            ))),
            Some(sol) if sol.cost <= 0.0 => Ok(Err(
                "the dynamic program needs no buffer for the stage at the entry; the levels \
                 do not fit for another reason"
                    .to_owned(),
            )),
            Some(sol) => Ok(Ok(self.apply_vg(module, &sol, terms))),
        }
    }

    /// Repeaters for more terminals than `opt.buffer.dp_sinks`: the terminals are cut along their
    /// Steiner order into runs of at most `dp_sinks`, so the dynamic program stays bounded, and
    /// each run is covered by [`Builder::cover_run`]. Returns the terminals left and the depth; as
    /// many terminals as `terms` when no run could be covered. Ours.
    fn split_repeaters(
        &mut self,
        module: ModuleId,
        entry: Point,
        terms: &[Term],
    ) -> Result<(Vec<Term>, u32), Diagnostic> {
        let order = self.cx.order(entry, terms);
        let groups: Vec<Vec<Term>> = order
            .chunks(self.input.knobs.dp_sinks)
            .map(|run| run.iter().map(|&i| terms[i].clone()).collect())
            .collect();
        // The runs do not read each other's results: each is covered by a builder of its own,
        // numbering its nets and buffers on from the plan so far, and the fragments are merged
        // in run order, so the plan is that of the serial order at any thread count. The
        // memory is the fragment of one run per thread beside the fragments done.
        // The step is made lazily by each run when this net has none yet, as the serial order
        // did at its first dynamic program.
        let step = self.step.get().copied();
        let (net_base, buf_base) = (self.plan.nets.len(), self.plan.buffers.len());
        let shared = (self.input, &self.cx, self.order.as_slice(), self.big);
        let frags = try_map_costed(
            &groups,
            |g| g.len() as u64,
            |_, group| {
                let mut b = run_builder(shared, net_base, buf_base, step);
                let mut out = Vec::new();
                let depth = b.cover_run(module, group, &mut out)?;
                debug_assert!(
                    b.notes.is_empty() && b.levels == 0 && b.punched == 0,
                    "a run writes nothing a fragment does not carry"
                );
                Ok(RunFrag {
                    plan: b.plan,
                    foreign: b.foreign,
                    work: b.vg_work,
                    candidates: b.vg_candidates,
                    out,
                    depth,
                })
            },
        )?;
        let mut out = Vec::new();
        let mut deepest = 0_u32;
        for f in frags {
            deepest = deepest.max(f.depth);
            self.merge_run(f, net_base, buf_base, &mut out);
        }
        Ok((out, deepest))
    }

    /// Appends the fragment of a run to the plan, moving its numbers up by what the runs before
    /// it made.
    fn merge_run(&mut self, f: RunFrag, net_base: usize, buf_base: usize, out: &mut Vec<Term>) {
        let RunFrag {
            plan,
            foreign,
            work,
            candidates,
            out: left,
            ..
        } = f;
        let dn = u32::try_from(self.plan.nets.len() - net_base).unwrap_or(u32::MAX);
        let db = u32::try_from(self.plan.buffers.len() - buf_base).unwrap_or(u32::MAX);
        let (nb, bb) = (
            u32::try_from(net_base).unwrap_or(u32::MAX),
            u32::try_from(buf_base).unwrap_or(u32::MAX),
        );
        let net = |r: NetRef| match r {
            // `u32::MAX` is a buffer input not set yet.
            NetRef::New(k) if k >= nb && k != u32::MAX => NetRef::New(k + dn),
            r => r,
        };
        self.plan.nets.extend(plan.nets);
        self.plan
            .buffers
            .extend(plan.buffers.into_iter().map(|b| NewBuffer {
                input: net(b.input),
                output: net(b.output),
                ..b
            }));
        self.plan.moves.extend(
            plan.moves
                .into_iter()
                .map(|m| PinMove { to: net(m.to), ..m }),
        );
        for (j, to) in foreign {
            self.set_input(j, net(to));
        }
        out.extend(left.into_iter().map(|t| Term {
            src: match t.src {
                Src::Buf(j) if j >= bb => Src::Buf(j + db),
                s => s,
            },
            ..t
        }));
        self.vg_work += work;
        self.vg_candidates += candidates;
    }

    /// Covers the run `group`: one buffer when it is one stage by the gain (the capacitance limit
    /// of `Cx`), else repeaters from the dynamic program, entered at its centroid. The program
    /// reads the limits only, so when it leaves the run unbuffered, the run is halved along the
    /// order: one buffer over it could carry a wire far above the gain of a stage, where the
    /// timers agree least. Two terminals that neither fit one stage nor get repeaters stay as they
    /// are: no stage above its limits is built. The terminals left go to `out`; returns the depth.
    /// The recursion halves, so its depth is the logarithm of `dp_sinks`.
    fn cover_run(
        &mut self,
        module: ModuleId,
        group: &[Term],
        out: &mut Vec<Term>,
    ) -> Result<u32, Diagnostic> {
        if let [one] = group {
            out.push(one.clone());
            return Ok(0);
        }
        let at = centroid(group.iter().map(|t| t.at));
        let members: Vec<&Term> = group.iter().collect();
        if self.one_stage(at, &members)? {
            out.push(self.buffer_for(module, &members, None)?);
            return Ok(1);
        }
        let none = Extra {
            sinks: Vec::new(),
            fanout: 0.0,
            mt: f64::INFINITY,
        };
        let solved = self.run_vg(Source::Stage, at, group, &none)?.sol;
        if let Some(sol) = solved
            && sol.cost > 0.0
            && tops(&sol) < group.len()
        {
            let (left, depth) = self.apply_vg(module, &sol, group);
            out.extend(left);
            return Ok(depth);
        }
        if group.len() == 2 {
            out.extend(group.iter().cloned());
            return Ok(0);
        }
        let (a, b) = group.split_at(group.len() / 2);
        let da = self.cover_run(module, a, out)?;
        let db = self.cover_run(module, b, out)?;
        Ok(da.max(db))
    }

    /// Whether the repeaters may run again after they took `before` terminals to `after`: only a
    /// level split above `dp_sinks` that left fewer, so the loops end.
    fn split_reduced(&self, before: usize, after: usize) -> bool {
        let d = self.input.knobs.dp_sinks;
        d >= 2 && before > d && after < before
    }

    /// Whether `members` at `at` are one stage of the largest buffer by the gain (when a member
    /// is timed) and the limits (`Cx::stage_over`, the rule of the selection of the nets).
    fn one_stage(&self, at: Point, members: &[&Term]) -> Result<bool, Diagnostic> {
        let sinks = stage_sinks(members.iter().copied(), &[]);
        let over = self.cx.stage_over(
            members.iter().map(|t| t.cap_ff).sum(),
            members.iter().map(|t| t.fanout).sum(),
            &sinks,
            min_trans(members.iter().map(|t| &t.max_trans)),
            at,
            members.iter().any(|t| t.timed),
        )?;
        Ok(over.is_none())
    }

    /// A buffer that drives the fixed loads of a segment from their centroid, for loads within
    /// one stage there that the wire from the entry puts beyond it. It drives the port-bound net
    /// `net`; its input is the terminal returned, at the centroid, which the levels and the
    /// repeaters of the segment then reach. Ours. `Err` gives why it cannot be done.
    fn drive_far(
        &mut self,
        module: ModuleId,
        net: craft_core::id::NetId,
        fixed: &[Fixed],
    ) -> Result<Result<Term, String>, Diagnostic> {
        let at = centroid(fixed.iter().map(|f| f.at));
        if let Some(over) = self.check(&[], fixed, Top::Stage, at)? {
            return Ok(Err(format!(
                "at their centroid one stage does not fit them either: {over}"
            )));
        }
        let sinks = stage_sinks([], fixed);
        let st = Stage {
            at,
            sinks: &sinks,
            fanout: fixed.iter().map(|f| f.fanout).sum(),
            min_trans: min_trans(fixed.iter().map(|f| &f.max_trans)),
        };
        let bi = pick(&self.cx, &self.input.buffers, &self.order, self.big, &st)?;
        let cell = self.input.buffers[bi].clone();
        self.plan.buffers.push(NewBuffer {
            module,
            cell: cell.cell,
            at,
            input: NetRef::New(u32::MAX),
            output: NetRef::Existing(net),
        });
        let j = self.last_buffer();
        Ok(Ok(Term {
            timed: timed(&[], fixed),
            ..cell.input_term(Src::Buf(j), at, Q_FREE)
        }))
    }

    /// Port punching. The fixed ports of segment `s` put more on its net than one stage drives;
    /// the segments behind them are in the one parent module of `s` (the module has one
    /// instance), entered by the pins of that instance. Their terminals join one new net of the
    /// parent, whose tree is built here, and one new output port brings that net up: a buffer
    /// in the module drives it from the net of the segment. The ports that led to the merged
    /// segments keep their pins on nets that are left without a load. Ours; the tree in the
    /// parent is the usual levels, with the repeaters once when a level cannot reduce the
    /// loads, and the buffer is chosen as for a cluster. Returns `Ok(())` when it punched, else
    /// why not.
    #[allow(
        clippy::too_many_lines,
        reason = "one punch in its steps, with the roll-back of a failed one"
    )]
    fn try_punch(
        &mut self,
        s: usize,
        terms: &mut Vec<Term>,
        fixed: &mut Vec<Fixed>,
    ) -> Result<Result<(), String>, Diagnostic> {
        let input = self.input;
        let seg = &input.segs.segs[s];
        let inp = &input.segments[s];
        let Some(inst) = inp.parent_inst else {
            return Ok(Err("the module is the top".to_owned()));
        };
        if inp.block {
            self.block_stop
                .get_or_insert_with(|| inp.module_name.clone());
            return Ok(Err("the module is a block".to_owned()));
        }
        if !input.knobs.punch {
            return Ok(Err("`opt.buffer.punch` is off".to_owned()));
        }
        let elig: Vec<usize> = (0..fixed.len())
            .filter(|&i| {
                // The new net of the parent takes the final terminals of segments without ports
                // of their own; a port with no such terminals behind it has no load to bring up
                // (the new buffer would drive a port that nothing reads).
                fixed[i].child.is_some_and(|c| {
                    input.segs.segs[c as usize].ports.is_empty()
                        && self.roots[c as usize]
                            .as_ref()
                            .is_some_and(|r| !r.is_empty())
                }) && inp.port_out.get(fixed[i].port).copied().unwrap_or(false)
            })
            .collect();
        if elig.len() < 2 {
            // Why each other fixed port cannot join a new net, counted by reason.
            let mut reasons: Vec<(&str, usize)> = Vec::new();
            for i in (0..fixed.len()).filter(|i| !elig.contains(i)) {
                let r = match fixed[i].child {
                    None => "leads nowhere in the design",
                    Some(c) if !input.segs.segs[c as usize].ports.is_empty() => {
                        "the segment behind it has ports of its own"
                    }
                    Some(c)
                        if self.roots[c as usize]
                            .as_ref()
                            .is_none_or(std::vec::Vec::is_empty) =>
                    {
                        "nothing behind it can move"
                    }
                    Some(_) => "it is not an output port",
                };
                match reasons.iter_mut().find(|(k, _)| *k == r) {
                    Some((_, n)) => *n += 1,
                    None => reasons.push((r, 1)),
                }
            }
            let reasons: Vec<String> = reasons
                .iter()
                .map(|(r, n)| format!("{n} port(s): {r}"))
                .collect();
            return Ok(Err(format!(
                "{} of the ports lead to segments of the parent module that can move, fewer \
                 than two ({})",
                elig.len(),
                reasons.join(", ")
            )));
        }
        let kids: Vec<u32> = elig.iter().filter_map(|&i| fixed[i].child).collect();
        let outer_module = input.segs.segs[kids[0] as usize].module;
        // All or nothing: the levels below change the plan, and a punch that fails must leave
        // it and the roots as they were, since the segment goes on without it. One copy of the
        // plan of this net per attempt.
        let saved_plan = self.plan.clone();
        let saved_roots: Vec<(u32, Option<Vec<Term>>)> = kids
            .iter()
            .map(|&c| (c, self.roots[c as usize].clone()))
            .collect();
        let mut group: Vec<Term> = Vec::new();
        for &c in &kids {
            group.extend(self.roots[c as usize].take().into_iter().flatten());
        }
        let n_group = group.len();
        let at = centroid(group.iter().map(|t| t.at));
        let mut depth = 0_u32;
        // Levels while they reduce the group, then the repeaters once, as in `pull`.
        let mut repeated = false;
        while !self.fits(&group, &[], Top::Stage, at)? {
            if let Some(next) = self.level(outer_module, at, &group)? {
                group = next;
                depth += 1;
                continue;
            }
            let why = if repeated {
                "the repeaters were built and the loads still do not fit".to_owned()
            } else {
                match self.repeaters(outer_module, at, &group, &[], Top::Stage)? {
                    Ok((next, deepest)) => {
                        repeated = !self.split_reduced(group.len(), next.len());
                        group = next;
                        depth += deepest;
                        continue;
                    }
                    Err(why) => why,
                }
            };
            self.notes.push(Diagnostic::new(
                NO_PROGRESS,
                format!(
                    "net `{}`, segment {s} (module `{}`): the {n_group} loads behind the fixed \
                     ports, {} terminals after {depth} levels, are too far apart for one stage \
                     of `{}` and the repeaters could not bridge them: {why}, so the new port \
                     was not made",
                    input.net_name,
                    inp.module_name,
                    group.len(),
                    input.buffers[self.big].name
                ),
            ));
            self.plan = saved_plan;
            for (c, r) in saved_roots {
                self.roots[c as usize] = r;
            }
            return Ok(Err(
                "the loads behind the ports are too far apart for one stage (`OPT0018`)".to_owned(),
            ));
        }
        let outer = self.new_net(outer_module);
        for t in &group {
            self.attach(t, NetRef::New(outer));
        }
        let member = Term {
            src: Src::Outer,
            at,
            cap_ff: group.iter().map(|t| t.cap_ff).sum(),
            fanout: group.iter().map(|t| t.fanout).sum(),
            max_trans: min_trans(group.iter().map(|t| &t.max_trans)),
            q_ps: Q_FREE,
            timed: group.iter().any(|t| t.timed),
            pts: Some(stage_sinks(&group, &[]).into()),
        };
        let buf = self.buffer_for(seg.module, &[&member], None)?;
        let NetRef::New(net) = self.plan.buffers[self.plan.buffers.len() - 1].output else {
            unreachable!("a buffer of the builder drives a new net");
        };
        self.plan.punches.push(Punch {
            module: seg.module,
            inst,
            net,
            outer,
            input: false,
        });
        terms.push(buf);
        // `+ 0.0` turns a sum of -0.0 into 0.
        let load: f64 = elig.iter().map(|&i| fixed[i].cap).sum::<f64>() + 0.0;
        let mut k = 0;
        fixed.retain(|_| {
            k += 1;
            !elig.contains(&(k - 1))
        });
        self.punched += 1;
        self.levels = self.levels.max(depth + 1);
        self.notes.push(Diagnostic::new(
            PUNCHED,
            format!(
                "net `{}`, module `{}`: one new port takes the {} fixed port boundaries \
                 ({load} fF of pin load); their {n_group} loads are on one net of the parent \
                 module, {} terminals after {depth} levels",
                input.net_name,
                inp.module_name,
                elig.len(),
                group.len()
            ),
        ));
        Ok(Ok(()))
    }

    /// Far fixed loads of segment `s`, which is entered through a port: nothing can go between
    /// the entry port and the fixed ports, so the port-bound net must be made compact. Two
    /// moves, each tried once (`tried`: pull, push): the loads behind the fixed ports are
    /// brought to the entry (`pull`), or the entry of a segment below the top moves to the
    /// centroid of the fixed loads when one stage there fits them, and the levels and repeaters
    /// of the segment then bring its own terminals there (push). The one tried first is the one
    /// whose place is nearer the driver of the flat net, so the signal does not go out to the
    /// far loads and back. Ours. `Err` gives why neither was done.
    fn through_port(
        &mut self,
        s: usize,
        entry_at: &mut Point,
        fixed: &mut [Fixed],
        tried: &mut (bool, bool),
    ) -> Result<Result<(), String>, Diagnostic> {
        let seg = &self.input.segs.segs[s];
        let f_at = centroid(fixed.iter().map(|f| f.at));
        let d_at = self.input.segments[0].entry_at;
        let pull_first = manhattan(d_at, *entry_at) <= manhattan(d_at, f_at);
        let mut why: Vec<String> = Vec::new();
        for pull in if pull_first {
            [true, false]
        } else {
            [false, true]
        } {
            if pull && !tried.0 {
                tried.0 = true;
                match self.pull(*entry_at, fixed)? {
                    Ok(()) => return Ok(Ok(())),
                    Err(w) => why.push(w),
                }
            } else if !pull && !tried.1 {
                tried.1 = true;
                if !matches!(seg.entry, Entry::Port(_)) {
                    why.push(
                        "the entry is an input port of the top module, which stays".to_owned(),
                    );
                } else if let Some(over) = self.check(&[], fixed, Top::Stage, f_at)? {
                    why.push(format!(
                        "at their centroid one stage does not fit them either: {over}"
                    ));
                } else {
                    *entry_at = f_at;
                    return Ok(Ok(()));
                }
            }
        }
        if why.is_empty() {
            why.push("they were moved once and still do not fit".to_owned());
        }
        Ok(Err(why.join("; ")))
    }

    /// The segment `c` and the segments behind its ports, depth first in port order (see
    /// `behind`).
    fn subtree(&self, c: usize) -> Vec<usize> {
        let mut out = Vec::new();
        let mut stack = vec![c];
        while let Some(v) = stack.pop() {
            out.push(v);
            stack.extend(self.behind[v].iter().rev().map(|&d| d as usize));
        }
        out
    }

    /// The pull of `through_port`: the final terminals of every segment behind a fixed load
    /// that can move (see `roots`), and of the segments behind the ports of that segment, get
    /// levels and repeaters in their own module from `entry` until they fit one stage there,
    /// and a buffer at `entry` on their net drives them. A segment that only passes the signal
    /// on through its ports gets nothing. Every pin on the nets behind the fixed load is then a
    /// buffer input at `entry` or a port, and the fixed load is those inputs. All or nothing.
    /// `Err` gives why it was not done.
    #[allow(
        clippy::too_many_lines,
        reason = "one pull in its steps, with the roll-back of a failed one"
    )]
    fn pull(
        &mut self,
        entry: Point,
        fixed: &mut [Fixed],
    ) -> Result<Result<(), String>, Diagnostic> {
        // Per fixed load that can move: the segments behind it.
        let idx: Vec<(usize, Vec<usize>)> = (0..fixed.len())
            .filter_map(|i| {
                let c = fixed[i].child? as usize;
                self.roots[c].as_ref()?;
                let sub = self.subtree(c);
                sub.iter()
                    .any(|&v| self.roots[v].as_ref().is_some_and(|r| !r.is_empty()))
                    .then_some((i, sub))
            })
            .collect();
        if idx.is_empty() {
            return Ok(Err(
                "no load behind the fixed ports can move to the entry".to_owned()
            ));
        }
        let saved_plan = self.plan.clone();
        let saved_roots: Vec<(usize, Option<Vec<Term>>)> = idx
            .iter()
            .flat_map(|(_, sub)| sub.iter().map(|&v| (v, self.roots[v].clone())))
            .collect();
        let mut done: Vec<(usize, usize, Vec<Term>)> = Vec::new();
        let mut deepest_group = 0_u32;
        for (i, sub) in &idx {
            for &c in sub {
                let module = self.input.segs.segs[c].module;
                let mut group = self.roots[c].take().unwrap_or_default();
                if group.is_empty() {
                    continue;
                }
                let mut repeated = false;
                let mut depth = 0_u32;
                let failed = loop {
                    if self.fits(&group, &[], Top::Stage, entry)? {
                        break None;
                    }
                    if let Some(next) = self.level(module, entry, &group)? {
                        group = next;
                        depth += 1;
                        continue;
                    }
                    if repeated {
                        break Some(
                            "the repeaters were built and the loads still do not fit".to_owned(),
                        );
                    }
                    match self.repeaters(module, entry, &group, &[], Top::Stage)? {
                        Ok((next, deepest)) => {
                            repeated = !self.split_reduced(group.len(), next.len());
                            group = next;
                            depth += deepest;
                        }
                        Err(w) => break Some(w),
                    }
                };
                if let Some(w) = failed {
                    self.plan = saved_plan;
                    for (c, r) in saved_roots {
                        self.roots[c] = r;
                    }
                    return Ok(Err(format!(
                        "the loads behind a fixed port cannot be brought to the entry: {w}"
                    )));
                }
                deepest_group = deepest_group.max(depth);
                done.push((*i, c, group));
            }
        }
        // The buffer at the entry is one more level.
        self.levels = self.levels.max(deepest_group + 1);
        // The buffer inputs at the entry, per fixed load.
        let mut inputs: Vec<Vec<Term>> = vec![Vec::new(); fixed.len()];
        // A buffer at the entry drives each group, so the port-bound nets only reach the
        // entry: the group alone fits one stage from there, the groups and the terminals of the
        // segment together need not.
        for (i, c, group) in done {
            let (module, net) = (self.input.segs.segs[c].module, self.input.segs.segs[c].net);
            let sinks = stage_sinks(&group, &[]);
            let st = Stage {
                at: entry,
                sinks: &sinks,
                fanout: group.iter().map(|t| t.fanout).sum(),
                min_trans: min_trans(group.iter().map(|t| &t.max_trans)),
            };
            let bi = pick(&self.cx, &self.input.buffers, &self.order, self.big, &st)?;
            let cell = self.input.buffers[bi].clone();
            let out = self.new_net(module);
            for t in &group {
                self.attach(t, NetRef::New(out));
            }
            self.plan.buffers.push(NewBuffer {
                module,
                cell: cell.cell,
                at: entry,
                input: NetRef::Existing(net),
                output: NetRef::New(out),
            });
            let j = self.last_buffer();
            inputs[i].push(Term {
                timed: group.iter().any(|t| t.timed),
                ..cell.input_term(Src::Buf(j), entry, Q_FREE)
            });
        }
        for (i, ins) in inputs.into_iter().enumerate() {
            if ins.is_empty() {
                continue;
            }
            let f = &mut fixed[i];
            f.at = entry;
            f.cap = ins.iter().map(|t| t.cap_ff).sum();
            f.fanout = ins.iter().map(|t| t.fanout).sum();
            f.max_trans = min_trans(ins.iter().map(|t| &t.max_trans));
            f.pts = Some(stage_sinks(&ins, &[]).into());
        }
        Ok(Ok(()))
    }

    /// The repeaters of a segment entered through a port failed with its fixed loads in the
    /// stage at the entry, though those loads alone fit one stage there: their wire can take
    /// the stage and leave no room for the input of a repeater. The loads behind the fixed
    /// ports are pulled to the entry (`pull`) and the repeaters run again with the buffer
    /// inputs there. Kept only when the fixed loads still fit one stage alone and the repeaters
    /// succeed; otherwise the plan, the roots, the levels and `fixed` are put back. Ours.
    /// `Err(None)` when it was not tried (an entry that can move has the upward rule, the pull
    /// was tried, no load behind the fixed ports can move, or the repeaters fail for a reason a
    /// pull does not change),
    /// `Err(Some(why))` when it failed.
    #[allow(
        clippy::too_many_arguments,
        reason = "the state of `segment` that a kept pull changes"
    )]
    fn pull_for_repeaters(
        &mut self,
        module: ModuleId,
        entry: Point,
        terms: &[Term],
        fixed: &mut Vec<Fixed>,
        top: Top,
        can_move_input: bool,
        tried: &mut (bool, bool),
    ) -> Result<PulledRepeaters, Diagnostic> {
        let k = &self.input.knobs;
        if can_move_input || fixed.is_empty() || tried.0 || k.logical || terms.len() > k.dp_sinks {
            return Ok(Err(None));
        }
        // The segments a pull can take (as in `pull`); with none of them loaded it has nothing
        // to move, and nothing is copied.
        let subs: Vec<usize> = fixed
            .iter()
            .filter_map(|f| f.child)
            .map(|c| c as usize)
            .filter(|&c| self.roots[c].is_some())
            .flat_map(|c| self.subtree(c))
            .collect();
        if !subs
            .iter()
            .any(|&v| self.roots[v].as_ref().is_some_and(|r| !r.is_empty()))
        {
            return Ok(Err(None));
        }
        tried.0 = true;
        // One more copy of the plan of this net while the pull and the repeaters run (the
        // pull keeps its own): `segment` goes on without them when they do not help.
        let saved_plan = self.plan.clone();
        let saved_roots: Vec<(usize, Option<Vec<Term>>)> =
            subs.iter().map(|&v| (v, self.roots[v].clone())).collect();
        let saved_fixed = fixed.clone();
        let saved_levels = self.levels;
        let why = match self.pull(entry, fixed)? {
            Err(w) => w,
            Ok(()) => match self.check(&[], fixed, Top::Stage, entry)? {
                Some(over) => format!(
                    "the loads behind the fixed ports were pulled to the entry and their \
                     buffer inputs do not fit one stage there: {over}"
                ),
                None => match self.repeaters(module, entry, terms, fixed, top)? {
                    Ok(out) => return Ok(Ok(out)),
                    Err(w) => format!(
                        "the loads behind the fixed ports were pulled to the entry and the \
                         repeaters still cannot bridge the terminals: {w}"
                    ),
                },
            },
        };
        self.plan = saved_plan;
        for (v, r) in saved_roots {
            self.roots[v] = r;
        }
        *fixed = saved_fixed;
        self.levels = saved_levels;
        Ok(Err(Some(why)))
    }

    /// Processes segment `s`.
    #[allow(
        clippy::too_many_lines,
        reason = "one pass over a segment, in the order of its rules"
    )]
    fn segment(&mut self, s: usize) -> Result<(), Diagnostic> {
        let input = self.input;
        let seg = &input.segs.segs[s];
        let inp = &input.segments[s];
        // The place of the load of open port `i`, when it has one.
        let open_at = |i: usize| {
            let (cap, fanout) = inp.port_loads.get(i).copied().unwrap_or((0.0, 0.0));
            if cap > 0.0 || fanout > 0.0 {
                inp.port_at.get(i).copied().flatten()
            } else {
                None
            }
        };
        // A segment entered through a pin or a port with no leaf sink of its own has no
        // place for its entry; the centroid of what it leads to stands in: the loads of its
        // child segments and of its open ports.
        let mut entry_at =
            if inp.sinks.is_empty() && !matches!(seg.entry, Entry::Driver(_) | Entry::TopPort(_)) {
                let kids = seg
                    .pins
                    .iter()
                    .map(|e| e.link)
                    .chain(seg.ports.iter().map(|e| e.link))
                    .filter_map(|l| match l {
                        Link::Child(c) => self.expo[c as usize].as_ref().map(|e| e.at),
                        _ => None,
                    })
                    .chain(
                        (0..seg.ports.len())
                            .filter(|&i| seg.ports[i].link == Link::Open)
                            .filter_map(open_at),
                    );
                let mut v: Vec<Point> = kids.collect();
                if v.is_empty() {
                    v.push(inp.entry_at);
                }
                centroid(v)
            } else {
                inp.entry_at
            };
        let mut terms: Vec<Term> = Vec::new();
        for (i, &p) in seg.sinks.iter().enumerate() {
            let mut t = inp.sinks[i].clone();
            t.src = Src::Pin(p);
            terms.push(t);
        }
        for pe in &seg.pins {
            if let Link::Child(c) = pe.link
                && let Some(e) = &self.expo[c as usize]
            {
                terms.push(Term {
                    src: Src::Pin(pe.pin),
                    at: e.at,
                    cap_ff: e.cap,
                    fanout: e.fanout,
                    max_trans: e.max_trans,
                    q_ps: Q_FREE,
                    timed: e.timed,
                    pts: Some(e.pts.clone()),
                });
            }
        }
        let mut fixed: Vec<Fixed> = Vec::new();
        // An output port of the top with a place is a sink of the tree, after the pins.
        let mut fixed_ports = 0_usize;
        for (i, pe) in seg.ports.iter().enumerate() {
            if let Some(t) = inp.port_terms.get(i).and_then(Option::as_ref) {
                terms.push(t.clone());
                continue;
            }
            fixed_ports += 1;
            match pe.link {
                Link::Child(c) => {
                    if let Some(e) = &self.expo[c as usize] {
                        fixed.push(Fixed {
                            port: i,
                            child: Some(c),
                            at: e.at,
                            cap: e.cap,
                            fanout: e.fanout,
                            max_trans: e.max_trans,
                            pts: Some(e.pts.clone()),
                            timed: e.timed,
                        });
                    }
                }
                Link::Open => {
                    let (cap, fanout) = inp.port_loads[i];
                    if cap > 0.0 || fanout > 0.0 {
                        fixed.push(Fixed {
                            port: i,
                            child: None,
                            at: open_at(i).unwrap_or(entry_at),
                            cap,
                            fanout,
                            max_trans: f64::INFINITY,
                            pts: None,
                            timed: true,
                        });
                    }
                }
                Link::Cycle => {}
            }
        }
        let port_bound = fixed_ports > 0 || matches!(seg.entry, Entry::Port(_) | Entry::TopPort(_));
        let can_move_input = matches!(seg.entry, Entry::Driver(_) | Entry::Pin(_));
        let keep_driver = input.keep_driver && matches!(seg.entry, Entry::Driver(_));
        let top = match (seg.entry, input.driver) {
            (Entry::Driver(_), Some(d)) => Top::Driver {
                cap: d.max_cap,
                fanout: d.max_fanout,
                trans: d.max_trans,
                cell: d.cell,
                out_pin: d.out_pin,
                pin: d.pin,
            },
            _ => Top::Stage,
        };
        // Sinks too large for any buffer go alone behind the largest one.
        let cap_max = input
            .buffers
            .iter()
            .map(|b| b.out_max_cap)
            .fold(0.0, f64::max);
        let mut i = 0;
        while i < terms.len() {
            if terms[i].cap_ff > cap_max {
                let t = terms[i].clone();
                if let Src::Pin(p) = t.src {
                    // The terminals after the sinks are the pins that lead into a child.
                    let note = if i < seg.sinks.len() {
                        Diagnostic::new(
                            LARGE_SINK,
                            format!(
                                "pin {p} of net `{}` has an input capacitance of {} fF, above \
                                 the largest capacitance limit of the allowed buffers, \
                                 {cap_max} fF; it goes alone behind `{}`",
                                input.net_name, t.cap_ff, input.buffers[self.big].name
                            ),
                        )
                    } else {
                        Diagnostic::new(
                            LARGE_EXPOSURE,
                            format!(
                                "pin {p} of net `{}` leads into a child module that puts {} fF \
                                 on the net, above the largest capacitance limit of the \
                                 allowed buffers, {cap_max} fF; it goes alone behind `{}`",
                                input.net_name, t.cap_ff, input.buffers[self.big].name
                            ),
                        )
                    };
                    self.notes.push(note);
                } else if let Src::Port(q) = t.src {
                    self.notes.push(Diagnostic::new(
                        LARGE_PORT,
                        format!(
                            "output port {q} of net `{}` has a load of {} fF, above the largest \
                             capacitance limit of the allowed buffers, {cap_max} fF; it goes alone \
                             behind `{}`",
                            input.net_name, t.cap_ff, input.buffers[self.big].name
                        ),
                    ));
                }
                terms[i] = self.buffer_for(seg.module, &[&t], Some(self.big))?;
            }
            i += 1;
        }
        // Levels until the terminals fit.
        let big_cell = &input.buffers[self.big];
        // The buffer that would drive the fixed loads from the input side: chosen once, for
        // the fixed loads alone.
        let mut drive_buf: Option<usize> = None;
        let mut mode_b = false;
        // A buffer of the plan drives the fixed loads from their own place (`drive_far`); its
        // input is among the terminals.
        let mut far_drive = false;
        let mut depth = 0_u32;
        let mut repeated = false;
        let mut punched_here = false;
        // Why the last try to punch a port failed; a punch is not tried again after that.
        let mut punch_failed: Option<String> = None;
        // Fixed loads that no way fits in one stage: they stay on the net as they are, over
        // the limit, and the tree is built around them.
        let mut over_fixed: Vec<Fixed> = Vec::new();
        // A segment entered through a port: whether its far fixed loads were pulled to the
        // entry, and whether the entry was pushed to them (`through_port`).
        let mut tried = (false, false);
        // The whole net by the dynamic program: one plain segment with its driver.
        let mut done = false;
        let plain = input.knobs.vg
            && !input.knobs.logical
            && input.knobs.step_dbu > 0
            && s == 0
            && input.segs.segs.len() == 1
            && seg.pins.is_empty()
            && fixed_ports == 0
            && matches!(seg.entry, Entry::Driver(_));
        if plain && let Some(d) = input.driver {
            if terms.len() > input.knobs.dp_sinks {
                self.notes.push(Diagnostic::new(
                    DP_SINKS,
                    format!(
                        "net `{}` has {} sinks, above `opt.buffer.dp_sinks` = {}; the cluster \
                         builder takes it",
                        input.net_name,
                        terms.len(),
                        input.knobs.dp_sinks
                    ),
                ));
            } else if !terms.is_empty() {
                let out = self.run_vg(Source::Driver(d), entry_at, &terms, &Extra::default())?;
                if let Some(sol) = out.sol {
                    let (next, deepest) = self.apply_vg(seg.module, &sol, &terms);
                    terms = next;
                    depth = deepest;
                    // Under `select = stage` a root that one stage cannot carry goes on to the
                    // levels, which check both the driver and one stage.
                    done = !(input.root_stage
                        && self.check(&terms, &fixed, Top::Stage, entry_at)?.is_some());
                } else {
                    self.notes.push(Diagnostic::new(
                        DP_FALLBACK,
                        format!(
                            "net `{}`: no placement of buffers at the candidates (step {} \
                             database units) gives every stage within the limits; the cluster \
                             builder takes it",
                            input.net_name, input.knobs.step_dbu
                        ),
                    ));
                }
            }
        }
        if !done {
            loop {
                if self.fits(&terms, &fixed, top, entry_at)? {
                    break;
                }
                if port_bound && !fixed.is_empty() {
                    let over = self.check(&[], &fixed, Top::Stage, entry_at)?;
                    let f_alone = over.is_none();
                    if !f_alone && punch_failed.is_none() && !punched_here {
                        match self.try_punch(s, &mut terms, &mut fixed)? {
                            Ok(()) => {
                                punched_here = true;
                                continue;
                            }
                            Err(why) => punch_failed = Some(why),
                        }
                    }
                    let no_punch = punch_failed
                        .clone()
                        .unwrap_or_else(|| "a port was punched already".to_owned());
                    if let Some(over) = over {
                        // Far fixed loads within one stage at their own place: a buffer there
                        // drives them, and its input joins the terminals, so the levels and the
                        // repeaters bridge the wire from the entry to it.
                        let why = if keep_driver {
                            self.driver_kept = true;
                            Some("an exception names the net, so its driver stays".to_owned())
                        } else if can_move_input {
                            let mut why: Vec<String> = Vec::new();
                            if !matches!(over, Over::PinCap(..) | Over::Fanout(..)) {
                                match self.drive_far(seg.module, seg.net, &fixed)? {
                                    Ok(t) => {
                                        terms.push(t);
                                        fixed.clear();
                                        far_drive = true;
                                        continue;
                                    }
                                    Err(w) => why.push(w),
                                }
                            }
                            // Fixed loads too far apart or too large for one stage: each group
                            // behind them is brought to the entry on its own.
                            if !tried.0 {
                                tried.0 = true;
                                match self.pull(entry_at, &mut fixed)? {
                                    Ok(()) => continue,
                                    Err(w) => why.push(w),
                                }
                            }
                            (!why.is_empty()).then(|| why.join("; "))
                        } else {
                            // Nothing can go between the entry port and the fixed ports: bring
                            // the far loads to the entry, or the entry to them.
                            match self.through_port(s, &mut entry_at, &mut fixed, &mut tried)? {
                                Ok(()) => continue,
                                Err(why) => Some(why),
                            }
                        };
                        let why = why.map_or(String::new(), |w| format!("; {w}"));
                        // `+ 0.0` turns a sum of -0.0 into 0.
                        let load: f64 = fixed.iter().map(|f| f.cap).sum::<f64>() + 0.0;
                        let far = fixed
                            .iter()
                            .map(|f| {
                                (i64::from(f.at.x) - i64::from(entry_at.x)).abs()
                                    + (i64::from(f.at.y) - i64::from(entry_at.y)).abs()
                            })
                            .max()
                            .unwrap_or(0);
                        self.notes.push(Diagnostic::new(
                            FIXED_PORTS,
                            format!(
                                "net `{}`, module `{}`: the {} fixed port boundaries put {load} fF \
                                 of pin load on one net, the farthest {far} database units from \
                                 the entry, and they do not fit one stage of `{}`: {over}; no \
                                 new port: {no_punch}{why}; they stay on the net over the \
                                 limit and the tree is built around them",
                                input.net_name, inp.module_name, fixed_ports, big_cell.name
                            ),
                        ));
                        // The rest of the net still gets its tree: the fixed loads stay on the
                        // net as they are (the stage that drives them is over its limit by
                        // the amount named above), and the levels below run on the terminals.
                        over_fixed = std::mem::take(&mut fixed);
                        continue;
                    }
                    // Nothing can be put in front of a port-bound net entered through a port.
                    if keep_driver {
                        self.driver_kept = true;
                    } else if can_move_input {
                        // With the input buffer the terminals and its input pin share the input net.
                        let bi = if let Some(i) = drive_buf {
                            i
                        } else {
                            let sinks = stage_sinks([], &fixed);
                            let st = Stage {
                                at: entry_at,
                                sinks: &sinks,
                                fanout: fixed.iter().map(|f| f.fanout).sum(),
                                min_trans: min_trans(fixed.iter().map(|f| &f.max_trans)),
                            };
                            let i = pick(&self.cx, &input.buffers, &self.order, self.big, &st)?;
                            drive_buf = Some(i);
                            i
                        };
                        let bc = &input.buffers[bi];
                        let mut probe = terms.clone();
                        probe.push(Term {
                            timed: timed(&[], &fixed),
                            ..bc.input_term(Src::Buf(u32::MAX), entry_at, Q_FREE)
                        });
                        if self.fits(&probe, &[], top, entry_at)? {
                            mode_b = true;
                            break;
                        }
                    }
                }
                if let Some(next) =
                    match self.fill_level(seg.module, entry_at, &terms, &fixed, top)? {
                        Some(next) => Some(next),
                        None => self.level(seg.module, entry_at, &terms)?,
                    }
                {
                    terms = next;
                    depth += 1;
                } else if self.crit.is_some()
                    && self.crit_open.get()
                    && matches!(top, Top::Driver { .. })
                    && {
                        // The levels cannot bring the root to the load of the model: it is
                        // held to the limits of its driver alone.
                        self.crit_open.set(false);
                        self.fits(&terms, &fixed, top, entry_at)?
                    }
                {
                    break;
                } else {
                    let why = if repeated {
                        "the repeaters were built and the terminals left still do not fit"
                            .to_owned()
                    } else {
                        repeated = true;
                        match self.repeaters(seg.module, entry_at, &terms, &fixed, top)? {
                            Ok((next, deepest)) => {
                                // A level split above `dp_sinks` that left fewer terminals: the
                                // levels and the repeaters may go on from its roots.
                                repeated = !self.split_reduced(terms.len(), next.len());
                                terms = next;
                                depth += deepest;
                                continue;
                            }
                            Err(why) => match self.pull_for_repeaters(
                                seg.module,
                                entry_at,
                                &terms,
                                &mut fixed,
                                top,
                                can_move_input,
                                &mut tried,
                            )? {
                                Ok((next, deepest)) => {
                                    terms = next;
                                    depth += deepest;
                                    continue;
                                }
                                Err(None) => format!("no repeaters were built: {why}"),
                                Err(Some(w)) => format!("no repeaters were built: {why}; {w}"),
                            },
                        }
                    };
                    self.stopped(s, &terms, &fixed, top, entry_at, &why)?;
                    break;
                }
            }
        }
        self.levels = self.levels.max(depth);
        fixed.append(&mut over_fixed);
        // The roots go to the input net.
        let cap_t: f64 = terms.iter().map(|t| t.cap_ff).sum();
        let fo_t: f64 = terms.iter().map(|t| t.fanout).sum();
        let mt = min_trans(terms.iter().map(|t| &t.max_trans));
        let expo = if far_drive {
            // The input side moves to a new net with the terminals, the input of the far
            // buffer among them (behind repeaters or not).
            let n_new = self.new_net(seg.module);
            let (Entry::Driver(pin) | Entry::Pin(pin)) = seg.entry else {
                unreachable!("a far buffer is made only for an input pin that can move");
            };
            self.plan.moves.push(PinMove {
                pin,
                to: NetRef::New(n_new),
            });
            for t in &terms {
                self.attach(t, NetRef::New(n_new));
            }
            Some(Expo {
                at: if terms.is_empty() {
                    entry_at
                } else {
                    centroid(terms.iter().map(|t| t.at))
                },
                cap: cap_t,
                fanout: fo_t,
                max_trans: mt,
                pts: stage_sinks(&terms, &[]).into(),
                timed: timed(&terms, &[]),
            })
        } else if mode_b {
            let n_new = self.new_net(seg.module);
            // Where the stage was checked.
            let at = entry_at;
            let bi = drive_buf.unwrap_or(self.big);
            let cell = input.buffers[bi].clone();
            let (Entry::Driver(pin) | Entry::Pin(pin)) = seg.entry else {
                unreachable!("an input buffer needs a pin to move");
            };
            self.plan.buffers.push(NewBuffer {
                module: seg.module,
                cell: cell.cell,
                at,
                input: NetRef::New(n_new),
                output: NetRef::Existing(seg.net),
            });
            self.plan.moves.push(PinMove {
                pin,
                to: NetRef::New(n_new),
            });
            for t in &terms {
                self.attach(t, NetRef::New(n_new));
            }
            let mut pts = stage_sinks(&terms, &[]);
            pts.push(StageSink {
                at: cell.in_at(at),
                cap_ff: cell.in_cap_ff,
                pin: None,
            });
            Some(Expo {
                at,
                cap: cap_t + cell.in_cap_ff,
                fanout: fo_t + cell.in_fanout,
                max_trans: mt.min(cell.in_max_trans),
                pts: pts.into(),
                timed: timed(&terms, &fixed),
            })
        } else {
            for t in &terms {
                // A pin that no level moved is on the net already.
                if matches!(t.src, Src::Buf(_)) {
                    self.attach(t, NetRef::Existing(seg.net));
                }
            }
            // A segment that leaves nothing on its input net has no load to expose: its pin
            // in the parent is no terminal, and its entry, without a place of its own, does not
            // pull a centroid.
            (!terms.is_empty() || !fixed.is_empty()).then(|| Expo {
                at: if terms.is_empty() {
                    entry_at
                } else {
                    centroid(terms.iter().map(|t| t.at))
                },
                cap: cap_t + fixed.iter().map(|f| f.cap).sum::<f64>(),
                fanout: fo_t + fixed.iter().map(|f| f.fanout).sum::<f64>(),
                max_trans: mt.min(min_trans(fixed.iter().map(|f| &f.max_trans))),
                pts: stage_sinks(&terms, &fixed).into(),
                timed: timed(&terms, &fixed),
            })
        };
        if s == 0 {
            self.root_load = expo.as_ref().map_or(0.0, |e| e.cap);
        }
        // A pull can take the segment when its fixed loads are still those its ports lead to,
        // each behind a segment it can take as well.
        let mut behind = Vec::new();
        let mut movable = matches!(seg.entry, Entry::Pin(_))
            && seg.fixed_pins() == 0
            && !mode_b
            && !far_drive
            && !punched_here
            && !tried.0;
        // A port that leaves the design stays where it is, with what it drives outside.
        for pe in &seg.ports {
            if !movable {
                break;
            }
            match pe.link {
                Link::Child(d) if self.expo[d as usize].is_none() => {}
                Link::Child(d) if self.roots[d as usize].is_some() => behind.push(d),
                _ => movable = false,
            }
        }
        if movable {
            self.roots[s] = Some(terms);
            self.behind[s] = behind;
        }
        self.expo[s] = expo;
        Ok(())
    }
}
