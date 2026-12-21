//! The pass `recover_area`, the phase `recovery` of `optimize`: area recovery under the
//! required times on the placed timer, after the setup repair. It is the greedy sizing step of
//! TILOS \[@fishburn85\] run in reverse (down in size where the slack allows), as the recovery
//! step of the published resizer walks the drivers with slack one size down
//! \[@openroad-rsz-source\], judged under the required times as an area recovery of a mapping is
//! \[@chen04\].
//!
//! A pass:
//! 1. The candidates are the live library cells whose size family has a member of strictly
//!    smaller area in their own Vt class ([`next_smaller`]) and that the guards leave to a
//!    resize (`candidates`: a fixed place, a cell the hold repair inserted, the clock
//!    network, a `set_dont_touch` mark). A cell at the least area of its family is never a candidate, so
//!    the work follows the cells that were sized up, not the design.
//! 2. Each candidate takes the next smaller member, one step per pass, and only when the
//!    design rules of the nets around it hold with that cell (`rules_hold`: the trial of a
//!    resized driver that the design-rule repair makes, and the transition limit of the new
//!    input pins).
//! 3. The step is judged by [`crate::remap::downsize_judged_on`] on the placed timer with the
//!    wires of the committed placement: every endpoint of the cone of the move stays at or
//!    above the margin of the setup repair (`opt.repair_timing.setup_margin`), or no worse when
//!    it is below, with the losses of the steps already accepted in the pass counted.
//! 4. The accepted steps are one transaction and one timer sync, then the keep rule on the
//!    figures of the timer ([`crate::remap::no_worse_above`] on the worst slack, the total
//!    slack below the margin and the endpoints below it; no design-rule violation that was not there before on the
//!    nets around the steps; no hold endpoint harmed, by the guard of the hold repair). A part
//!    that is worse is taken back and tried again as two halves (in the order of the steps,
//!    the first half first), down to one step; a single step that is worse is left out of the
//!    later passes. The judgement of step 3 reads one step at a time on the timer before the
//!    pass, and the slack of an endpoint is that of its worst path: two steps that slow
//!    another path of the endpoint each change nothing alone and are worse together, which
//!    only the timer after the commit sees. The bisection keeps every step that is not part
//!    of such a set, at a cost of at most two tries for each step of the pass.
//!
//! A step that the slack refuses alone, or that the timer judges worse alone after its
//! commit, is settled: it is judged again only after a cell next to its cell changed (a
//! driver of its input nets or a load of its nets), so a pass judges what the pass before it
//! may have changed and not every candidate again.
//!
//! The passes end when one accepts no step, or at `opt.recovery.max_passes`.
//!
//! Hold: a smaller cell is slower, so the delay of the cell itself never lowers a hold slack,
//! but its smaller input pins speed up the stage in front of it. `Timer::evaluate` gives the
//! setup side of a cone only, so hold is judged on the timer after the sync of the pass: an
//! endpoint below zero hold slack that is below its slack at the start of the phase by more
//! than `opt.repair_timing.ripple_ps` takes the part back. The floor is that of the start, not
//! of the last kept part, so the ripple is allowed once and not once for each part.
//! `Names::none()` serves the commits: a resize adds no name, so no commit scans the design.
//!
//! Sequential cells are not sized: their clock pin is on the clock network.
//!
//! Parallel and serial: the scan for the candidates and the design-rule trials run in
//! parallel, one slot per input in input order. The judgement of the steps is serial, because
//! `Timer::evaluate` takes `&mut Timer` and the budget makes the answer of a step depend on
//! the steps accepted before it; its work is the candidates times the cone of a step. The
//! result is the same at any thread count.
//!
//! Memory: the candidate list, the budget (one entry per endpoint that a cone of the pass
//! reached) and the nets around the steps of a part. Nothing is sized by the design.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_buffer::Sizes;
use sc_core::id::{InstId, LibCellId, NetId};
use sc_db::library::PinDirection;
use sc_db::{DesignPlacement, InstOrigin, LibSet, MasterRef, PlaceStatus, Snapshot};
use sc_kernel::{Analyses, Cx, Env, fail_in, try_map};
use sc_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_synth::{DontUse, NetlistSubject};
use sc_timing::cons::DrcClass;
use sc_timing::drc::{DrcIndex, DrcReady, NetKind};
use sc_timing::path::TNS_SCALE;
use sc_timing::stage::StageCalc;
use sc_timing::types::{El, Rf, Scenario, VertexId};
use sc_timing::{Figures, HfnKnobs, Rules, Timing, TimingKey};
use schemars::JsonSchema;
use serde::Serialize;

use crate::codes::{
    RECOVERY_PART_UNDONE, RECOVERY_PASS_LIMIT, RECOVERY_SUMMARY, RECOVERY_UNDO_FAILED,
    RECOVERY_UNTIMED,
};
use crate::engine::drv::net::{TrialNet, stage_trial};
use crate::engine::vt::VtMap;
use crate::hold::guard::{hold_base, hold_harm};
use crate::hooks::{RecoverFault, armed};
use crate::remap::{Fit, FitTimer, SlackBudget, downsize_judged_on, no_worse_above};
use crate::rewrite::topo_order;
use crate::{
    Blocked, Fix, HierState, Names, Object, OptBufferKnobs, OptKnobs, OptRecoveryKnobs,
    OptRepairTimingKnobs, ResizePlan,
};

/// The instances of one block of the parallel scan for the candidates.
const BLOCK: u32 = 4096;

/// Why the passes ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// A pass accepted no step: nothing is left to take.
    #[default]
    NoStep,
    /// `opt.recovery.max_passes` passes ran and the last one still took cells.
    PassLimit,
    /// The design has no timed setup endpoint: no required time to recover under.
    Untimed,
}

/// The figures of the placed timer and the cell area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct RecoverFigures {
    /// The worst setup slack in ps.
    pub wns_ps: Option<f64>,
    /// The total negative setup slack in ps.
    pub tns_ps: f64,
    /// The endpoints below the setup margin.
    pub violating: u64,
    /// The cell area in um^2.
    pub area_um2: f64,
}

/// The candidates the guards hold, by guard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Held {
    /// A fixed place.
    pub fixed: u64,
    /// A cell the hold repair inserted.
    pub hold: u64,
    /// A pin on the clock network.
    pub clock: u64,
    /// A `set_dont_touch` mark.
    pub dont_touch: u64,
}

/// One pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct RecoverPass {
    /// The candidates the pass looked at.
    pub candidates: u64,
    /// The steps a design rule refused.
    pub refused_rules: u64,
    /// The steps the slack of an endpoint refused.
    pub refused_slack: u64,
    /// The steps accepted.
    pub accepted: u64,
    /// The steps kept after the timer judged them.
    pub kept: u64,
    /// The parts of the pass taken back.
    pub undone_parts: u64,
    /// The figures after the pass.
    pub after: RecoverFigures,
}

/// The output of the pass `recover_area`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct RecoverOut {
    /// The figures before the first pass.
    pub start: RecoverFigures,
    /// The figures at the end.
    pub end: RecoverFigures,
    /// The candidates at the start: the cells above the least area of their family, before
    /// the guards.
    pub candidates: u64,
    /// The candidates the guards hold.
    pub held: Held,
    /// The passes.
    pub passes: Vec<RecoverPass>,
    /// The cells that ended smaller than they started.
    pub cells: u64,
    /// The size steps kept, over all passes.
    pub steps: u64,
    /// The single steps the timer judged worse after their commit, left out of the later
    /// passes.
    pub left_out: u64,
    /// Why the passes ended.
    pub stop: Stop,
}

/// The pass that takes area back under the required times of a placed netlist.
#[derive(Debug, Default)]
pub struct RecoverArea {
    /// What the last run did.
    pub out: RecoverOut,
}

impl RecoverArea {
    /// The description of the pass. Its check is exempt: a resize keeps the function of the
    /// cell, and `run.self_check` runs the independent check of every edit (`OPT0004`).
    pub const META: PassMeta = PassMeta::new(
        "recover_area",
        "Take area back on a placed netlist: each cell above the least area of its family goes one size down per pass while the design rules hold and every endpoint of its cone keeps the setup margin",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&[
        "opt",
        "opt.buffer",
        "opt.repair_timing",
        "opt.recovery",
        "synth",
        "run.self_check",
        "timing",
        "wire",
        "kernel.backend.sta",
    ])
    .with_codes(&[
        "OPT0004", "OPT0090", "OPT0174", "OPT0175", "OPT0176", "OPT0177", "OPT0178", "DB0225",
        "TIM0108", "TIM0401", "APP1426", "KRN0002", "KRN0003",
    ])
    .with_phases(&["recover", "candidates", "rules", "judge", "edit", "sync"])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "a resize keeps the function of the cell and run.self_check checks each edit independently",
    });
}

impl Pass<NetlistSubject> for RecoverArea {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = RecoverOut::default();
        let mut an = sc_kernel::take(env);
        // The commits of the kept passes, to take back when the pass fails.
        let start = an.mark(subject.db_mut(), &mut []);
        let mut cx = Cx {
            db: subject.db_mut(),
            env,
        };
        let r = body(&mut cx, &mut an);
        let r = match r {
            Ok(o) => an.release(cx.db, start, &mut []).map(|()| o),
            Err(mut e) => {
                if let Err(u) = an.back_to(cx.db, start, &mut []) {
                    e.message = format!(
                        "{} (and the commits of the earlier passes could not be taken back: {})",
                        e.message, u.message
                    );
                }
                Err(e)
            }
        };
        self.out = sc_kernel::put_back(cx.env, an, r)?;
        Ok(())
    }
}

/// The faults of the pass, read once on the caller: the trials run on pool threads.
#[derive(Clone, Copy, Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each test fault"
)]
struct Faults {
    smallest_member: bool,
    rules_unchecked: bool,
    slack_unchecked: bool,
    keep_worse: bool,
    no_retry: bool,
    hold_unchecked: bool,
    fixed_goes: bool,
    clock_goes: bool,
    marked_goes: bool,
    no_pass_limit: bool,
    no_margin: bool,
    by_instance: bool,
    budget_reset: bool,
    judge_settled: bool,
}

impl Faults {
    fn current() -> Faults {
        Faults {
            smallest_member: armed(RecoverFault::SmallestMember),
            rules_unchecked: armed(RecoverFault::RulesUnchecked),
            slack_unchecked: armed(RecoverFault::SlackUnchecked),
            keep_worse: armed(RecoverFault::KeepWorse),
            no_retry: armed(RecoverFault::NoRetry),
            hold_unchecked: armed(RecoverFault::HoldUnchecked),
            fixed_goes: armed(RecoverFault::FixedGoes),
            clock_goes: armed(RecoverFault::ClockGoes),
            marked_goes: armed(RecoverFault::MarkedGoes),
            no_pass_limit: armed(RecoverFault::NoPassLimit),
            no_margin: armed(RecoverFault::NoMargin),
            by_instance: armed(RecoverFault::ByInstance),
            budget_reset: armed(RecoverFault::BudgetReset),
            judge_settled: armed(RecoverFault::JudgeSettled),
        }
    }
}

/// The step of `cell`: the member of its size family with the largest area strictly below
/// its own, in its own Vt class (a recovery makes no Vt swap). A repeater (a buffer or an
/// inverter by its function) stays in its Liberty `cell_footprint` when it has one, so a data
/// buffer does not become a clock buffer or a delay cell of the same function. `None` for a
/// cell at the least area of its family.
#[must_use]
pub fn next_smaller(
    libs: &LibSet,
    sizes: &Sizes,
    vt: &VtMap,
    cell: LibCellId,
) -> Option<LibCellId> {
    next_smaller_with(libs, sizes, vt, cell, false)
}

fn next_smaller_with(
    libs: &LibSet,
    sizes: &Sizes,
    vt: &VtMap,
    cell: LibCellId,
    smallest: bool,
) -> Option<LibCellId> {
    let m = libs.master(cell);
    let own = Member {
        cell,
        class: vt.class(cell),
        family: m.liberty_footprint.as_deref(),
    };
    let smaller = sizes.smaller(cell).map(|c| Member {
        cell: c,
        class: vt.class(c),
        family: libs.master(c).liberty_footprint.as_deref(),
    });
    step_of(
        &own,
        crate::edit::buffer_pins(m).is_some(),
        smaller,
        smallest,
    )
}

/// A member of a size family as [`step_of`] reads it.
#[derive(Clone, Copy, Debug)]
struct Member<'a> {
    cell: LibCellId,
    /// Its Vt class.
    class: u32,
    /// Its Liberty `cell_footprint`.
    family: Option<&'a str>,
}

/// The step of the cell `own` among the members `smaller` of its size family with a smaller
/// area, the nearest in size first: the first of its Vt class, and for a repeater with a
/// footprint the first of its footprint too. `smallest` (a test fault) takes the last one.
fn step_of<'a>(
    own: &Member<'_>,
    repeater: bool,
    smaller: impl Iterator<Item = Member<'a>>,
    smallest: bool,
) -> Option<LibCellId> {
    let mut fits = smaller.filter(|c| {
        c.class == own.class && (!repeater || own.family.is_none() || c.family == own.family)
    });
    if smallest {
        return fits.last().map(|c| c.cell);
    }
    fits.next().map(|c| c.cell)
}

/// Why a guard holds a candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hold {
    Fixed,
    HoldCell,
}

/// The candidates of one block of the instance table, with the cells the guards that need no
/// timer hold: a fixed place and the origin of the hold repair.
fn scan_block(
    snap: &Snapshot,
    libs: &LibSet,
    sizes: &Sizes,
    vt: &VtMap,
    faults: Faults,
    block: u32,
) -> (Vec<InstId>, Vec<Hold>) {
    let d = &snap.design;
    let lo = block.saturating_mul(BLOCK);
    let hi = d.insts.len().min(lo.saturating_add(BLOCK));
    let (mut free, mut held) = (Vec::new(), Vec::new());
    for i in (lo..hi).map(InstId::new) {
        if !d.insts.is_alive(i) {
            continue;
        }
        let MasterRef::LibCell(cur) = *d.insts.master.get(i.raw()) else {
            continue;
        };
        if next_smaller_with(libs, sizes, vt, cur, faults.smallest_member).is_none() {
            continue;
        }
        if *d.insts.status.get(i.raw()) == PlaceStatus::Fixed && !faults.fixed_goes {
            held.push(Hold::Fixed);
        } else if d.insts.origin_of(i) == InstOrigin::Hold {
            held.push(Hold::HoldCell);
        } else {
            free.push(i);
        }
    }
    (free, held)
}

/// What the design-rule trial of a step reads.
struct RuleCx<'a> {
    drc: DrcReady<'a>,
    ix: &'a DrcIndex<'a>,
    calc: &'a StageCalc<'a>,
    snap: &'a Snapshot,
    libs: &'a LibSet,
    at: &'a dyn sc_db::PlacementView,
    fallback: Option<f64>,
}

/// Whether the design rules of the nets around `inst` hold with the cell `to`: each net an
/// output pin drives is tried with `to` as its driver (the trial of a resized driver of the
/// design-rule repair, [`stage_trial`]) against the capacitance, transition and fanout limits of
/// the pin of `to` and the transition limits of the sinks, and the slew at each input pin is
/// held to the transition limit of the pin of `to`. A net the trial cannot read (no driver
/// place, another driver, not a data net) refuses the step. Work: the pins of the nets of the
/// instance.
fn rules_hold(cx: &RuleCx<'_>, inst: InstId, to: LibCellId) -> Result<bool, Diagnostic> {
    let d = &cx.snap.design;
    let tm = cx.drc.timer();
    let m = cx.libs.master(to);
    for q in d.pins_of(inst) {
        let Some(vid) = tm.pin_vertex(q) else {
            continue;
        };
        let lib_pin = tm.vertex_info(vid).pin;
        let Some(pin) = m.pins.get(usize::from(lib_pin)) else {
            return Ok(false);
        };
        let Some(net) = *d.pins.net.get(q.raw()) else {
            continue;
        };
        let Some(flat) = cx.drc.flat_net(net) else {
            return Ok(false);
        };
        match pin.direction {
            PinDirection::Output => {
                if cx.drc.net_kind(flat) != NetKind::Data {
                    return Ok(false);
                }
                let (Some(ns), Some(nl)) = (
                    cx.drc.net_stage(flat, cx.at),
                    cx.drc.net_limits(cx.ix, flat),
                ) else {
                    return Ok(false);
                };
                let (Some(at), Some((dp, _, out_pin))) = (ns.at, ns.driver) else {
                    return Ok(false);
                };
                if dp != q {
                    return Ok(false);
                }
                let lim = crate::engine::read::limits(
                    cx.drc.pin_limits(&nl.driver_sdc, to, out_pin),
                    cx.fallback,
                );
                let tree = cx.calc.stage_tree(at, &ns.sinks)?;
                let net = TrialNet {
                    ns: &ns,
                    nl: &nl,
                    at,
                    inputs: &[],
                };
                let t = stage_trial(cx.calc, &net, &tree, to, out_pin)?;
                if t.load_viol
                    || t.load_ff > lim.max_cap_ff
                    || t.out_slew > lim.max_trans_ps
                    || ns.fanout_load > lim.max_fanout
                {
                    return Ok(false);
                }
            }
            PinDirection::Input => {
                let Some(nl) = cx.drc.net_limits(cx.ix, flat) else {
                    continue;
                };
                let Some(limit) = cx.drc.pin_limits(&nl.generic, to, lib_pin).max_transition else {
                    continue;
                };
                let s = tm.slew_ready(vid, Scenario(0))?[El::Late.idx()];
                if s[0].max(s[1]) > limit {
                    return Ok(false);
                }
            }
            _ => {}
        }
    }
    Ok(true)
}

/// The nets whose design rules a resize of `insts` can change: the nets on their pins and the
/// nets the loads of their output nets drive (a slower edge at a load pin is a slower edge at
/// its output). In net order, each once. The loads of a net are read from the graph of
/// `timer`. Work: the pins of those nets.
fn nets_around(
    timer: &sc_timing::Timer,
    snap: &Snapshot,
    libs: &LibSet,
    insts: &[InstId],
) -> Vec<NetId> {
    let design = &snap.design;
    let is_output = |q: sc_core::id::PinId| -> bool {
        let i = *design.pins.inst.get(q.raw());
        let MasterRef::LibCell(c) = *design.insts.master.get(i.raw()) else {
            return false;
        };
        timer.pin_vertex(q).is_some_and(|v| {
            libs.master(c)
                .pins
                .get(usize::from(timer.vertex_info(v).pin))
                .is_some_and(|p| p.direction == PinDirection::Output)
        })
    };
    let graph = timer.graph();
    let mut out: BTreeSet<NetId> = BTreeSet::new();
    for &i in insts {
        for q in design.pins_of(i) {
            let Some(net) = *design.pins.net.get(q.raw()) else {
                continue;
            };
            out.insert(net);
            if !is_output(q) {
                continue;
            }
            let Some(flat) = timer.graph_net(net) else {
                continue;
            };
            for &sv in graph.nets.sinks.row(flat as usize) {
                let Some(load) = timer.vertex_pin(VertexId(sv)) else {
                    continue;
                };
                let li = *design.pins.inst.get(load.raw());
                for o in design.pins_of(li) {
                    if is_output(o)
                        && let Some(on) = *design.pins.net.get(o.raw())
                    {
                        out.insert(on);
                    }
                }
            }
        }
    }
    out.into_iter().collect()
}

/// The cells next to the cells `insts`: the cells with a pin on a net of one of them (the
/// drivers of their input nets, the loads of their output nets and the other loads of their
/// input nets), read from the graph of `timer`. Work: the pins of those nets.
fn cells_around(timer: &sc_timing::Timer, snap: &Snapshot, insts: &[InstId]) -> BTreeSet<InstId> {
    let d = &snap.design;
    let g = timer.graph();
    let mut out: BTreeSet<InstId> = BTreeSet::new();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    for &i in insts {
        for q in d.pins_of(i) {
            let Some(f) = (*d.pins.net.get(q.raw())).and_then(|n| timer.graph_net(n)) else {
                continue;
            };
            if !seen.insert(f) {
                continue;
            }
            let driver = g.nets.driver[f as usize];
            let sinks = g.nets.sinks.row(f as usize).iter().copied();
            for v in sinks.chain((driver != sc_timing::graph::NONE).then_some(driver)) {
                if let Some(p) = timer.vertex_pin(VertexId(v)) {
                    out.insert(*d.pins.inst.get(p.raw()));
                }
            }
        }
    }
    for i in insts {
        out.remove(i);
    }
    out
}

/// What the timer says of a state: the figures the keep rule compares, the design-rule
/// violations on the nets asked and the hold endpoints below zero.
struct Judged {
    f: Figures,
    rules: BTreeSet<RuleKey>,
    hold: Vec<(usize, f64)>,
}

/// One design-rule violation as the keep rule reads it: the net of the graph, the pin, the
/// class and the edge. A resize changes no pin and no net, so the key of a violation is the
/// same before and after the commit of a part.
type RuleKey = (u32, VertexId, DrcClass, Option<Rf>);

/// The session of one run: the knobs, the library tables and the timer.
struct Run<'a> {
    sizes: Sizes,
    vt: VtMap,
    rules: Rules,
    margin_ps: f64,
    margin_fixed: i64,
    ripple_ps: f64,
    max_passes: u32,
    check: bool,
    faults: Faults,
    timing: &'a mut Timing,
}

impl Run<'_> {
    /// The timer at the latest snapshot of `cx`, read for `nets`.
    fn judge(&mut self, cx: &mut Cx<'_>, nets: &[NetId]) -> Result<Judged, Diagnostic> {
        let snap = cx.db.snapshot();
        let at = DesignPlacement::of(cx.db.id(), &snap);
        // The notes of a timer this call built (the pass ran first, or alone) are raised once.
        let (view, notes) = self.timing.placed(cx.db, &at, self.rules, &cx.env.job)?;
        for n in notes {
            cx.env.emit(n);
        }
        let timer = view.timer();
        timer.update(&Timing::meter(&cx.env.job))?;
        let (f, hold) = {
            let guard = timer.timing_ready(Scenario(0))?;
            let tr = guard.ready();
            let (sf, _) = tr.slack_figures(self.margin_ps)?;
            let (wns_ps, tns_ps) = tr.wns_tns(El::Late);
            (
                Figures {
                    wns_fixed: sf.wns,
                    tns_fixed: sf.tns,
                    wns_ps,
                    tns_ps,
                    violators: sf.violating,
                },
                hold_base(&tr.violating_endpoints(El::Early)),
            )
        };
        let rules = rule_violations(timer, nets)?;
        Ok(Judged { f, rules, hold })
    }

    /// The design-rule violations on `nets` at the latest snapshot of `cx`: the one read of a
    /// try before its commit, whose figures are those of the state before it.
    fn rules_on(
        &mut self,
        cx: &mut Cx<'_>,
        nets: &[NetId],
    ) -> Result<BTreeSet<RuleKey>, Diagnostic> {
        let snap = cx.db.snapshot();
        let at = DesignPlacement::of(cx.db.id(), &snap);
        let (view, _) = self.timing.placed(cx.db, &at, self.rules, &cx.env.job)?;
        rule_violations(view.timer(), nets)
    }
}

/// The design-rule violations (transition, capacitance, fanout) on `nets` in the first
/// scenario, the records `sc_timing::PlacedRegions::rule_violations` counts, each by its key:
/// a count would let a new violation hide behind one the part cleared. Work: the pins of the
/// nets and the untimed cone behind them.
fn rule_violations(
    timer: &mut sc_timing::Timer,
    nets: &[NetId],
) -> Result<BTreeSet<RuleKey>, Diagnostic> {
    let flat: BTreeSet<u32> = nets.iter().filter_map(|&n| timer.graph_net(n)).collect();
    let flat: Vec<u32> = flat.into_iter().collect();
    let guard = timer.drc_ready(Scenario(0))?;
    Ok(guard
        .ready()
        .design_rules_of(&flat)
        .records
        .iter()
        .map(|r| (r.net, r.vertex, r.class, r.edge))
        .collect())
}

fn figures(f: &Figures, area_um2: f64) -> RecoverFigures {
    RecoverFigures {
        wns_ps: f.wns_ps,
        tns_ps: f.tns_ps,
        violating: f.violators,
        area_um2,
    }
}

fn show_ps(v: Option<f64>) -> String {
    v.map_or_else(|| "none".to_owned(), |v| format!("{v:.3}"))
}

/// What a part of a pass was worse by, for the note of its undo.
fn worse_by(now: &Judged, base: &Judged, margin_fixed: i64, harmed: u64) -> Option<String> {
    if !no_worse_above(&now.f, &base.f, margin_fixed) {
        return Some(format!(
            "the setup figures are worse (worst slack {} ps after {} ps, {} endpoints below the margin after {})",
            show_ps(now.f.wns_ps),
            show_ps(base.f.wns_ps),
            now.f.violators,
            base.f.violators
        ));
    }
    let new = now.rules.difference(&base.rules).count();
    if new > 0 {
        return Some(format!(
            "the nets around its cells break {new} design rules that held before ({} violations after {})",
            now.rules.len(),
            base.rules.len()
        ));
    }
    if harmed > 0 {
        return Some(format!("{harmed} hold endpoints are worse"));
    }
    None
}

/// The key and the rules of the timer of the pass: those of the setup repair, so the phases of
/// `optimize` share one timer.
fn timer_key(env: &Env) -> Result<(TimingKey, Rules), Diagnostic> {
    let ok = OptKnobs::from_values(&env.knobs)?;
    let bk = OptBufferKnobs::from_values(&env.knobs)?;
    let mut key = TimingKey::of(env)?;
    key.bound = u32::try_from(HfnKnobs::from_values(&env.knobs)?.threshold).unwrap_or(u32::MAX);
    let rules = Rules {
        fanout_fallback: (ok.max_fanout > 0).then(|| {
            #[allow(clippy::cast_precision_loss, reason = "a limit")]
            let v = ok.max_fanout as f64;
            v
        }),
        margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
    };
    Ok((key, rules))
}

fn body(cx: &mut Cx<'_>, an: &mut Analyses) -> Result<RecoverOut, Diagnostic> {
    let _phase = cx.env.live.phase("recover");
    let rk = OptRepairTimingKnobs::from_values(&cx.env.knobs)?;
    let ck = OptRecoveryKnobs::from_values(&cx.env.knobs)?;
    let dont_use = match DontUse::from_knobs(&cx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail_in(cx.env, diags, "reading synth.dont_use")),
    };
    let check = sc_synth::self_check_on(&cx.env.knobs)?;
    let (key, rules) = timer_key(cx.env)?;
    let faults = Faults::current();
    let snap0 = cx.db.snapshot();
    let Some(libs0) = snap0.design.libs.clone() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let margin_ps = if faults.no_margin {
        0.0
    } else {
        rk.setup_margin
    };
    let mut timing = an.lease::<Timing>(cx.db, cx.env, (), key)?;
    let mut hs = if check {
        Some(an.lease::<HierState>(cx.db, cx.env, (), false)?)
    } else {
        None
    };
    let mut run = Run {
        sizes: Sizes::new(&libs0, |n| dont_use.matches(n)),
        vt: VtMap::new(&libs0, &[]),
        rules,
        margin_ps,
        margin_fixed: TNS_SCALE.to_fixed(margin_ps).unwrap_or(0),
        ripple_ps: rk.ripple_ps,
        max_passes: u32::try_from(ck.max_passes).unwrap_or(1),
        check,
        faults,
        timing: &mut timing,
    };
    let r = passes(cx, an, &mut run, hs.as_deref_mut(), &snap0, &libs0);
    drop(run);
    an.give_back(cx.db, timing);
    if let Some(hs) = hs {
        an.give_back(cx.db, hs);
    }
    r
}

/// The candidates of the design that the guards leave to a resize, in instance order, with the
/// counts of the held ones.
fn candidates(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    snap: &Snapshot,
    libs: &LibSet,
    out: &mut RecoverOut,
    blocked: &mut Blocked,
) -> Result<Vec<InstId>, Diagnostic> {
    let _p = cx.env.live.phase("candidates");
    let d = &snap.design;
    let blocks = d.insts.len().div_ceil(BLOCK) as usize;
    let (sizes, vt, faults) = (&run.sizes, &run.vt, run.faults);
    let parts = sc_kernel::map_range(blocks, |b| {
        scan_block(
            snap,
            libs,
            sizes,
            vt,
            faults,
            u32::try_from(b).unwrap_or(u32::MAX),
        )
    });
    let mut free: Vec<InstId> = Vec::new();
    for (f, h) in parts {
        out.candidates += (f.len() + h.len()) as u64;
        out.held.fixed += h.iter().filter(|x| **x == Hold::Fixed).count() as u64;
        out.held.hold += h.iter().filter(|x| **x == Hold::HoldCell).count() as u64;
        free.extend(f);
    }
    // The guards that read the timer: the clock network and the marks of the constraints.
    // Serial, one read per pin of a candidate.
    let at = DesignPlacement::of(cx.db.id(), snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    let timer = view.timer();
    let marks = timer.dont_touch();
    let mut cands = Vec::with_capacity(free.len());
    for i in free {
        let on_clock = d.pins_of(i).iter().any(|&q| {
            timer
                .pin_vertex(q)
                .is_some_and(|v| timer.clock_net().is_member(v))
        });
        if on_clock && !faults.clock_goes {
            out.held.clock += 1;
        } else if marks.inst(i) && !faults.marked_goes {
            out.held.dont_touch += 1;
            blocked.add(Object::Inst(i), Fix::Resize);
        } else {
            cands.push(i);
        }
    }
    Ok(cands)
}

/// The order of the candidates of a pass: topological (a cell after the candidates that drive
/// its inputs, ties by instance), the order of the recovery of the remap. The steps that
/// share an endpoint take its slack in this order.
fn ordered(snap: &Snapshot, run: &Run<'_>, cands: &[InstId]) -> Vec<InstId> {
    if run.faults.by_instance {
        return cands.to_vec();
    }
    topo_order(&snap.design, cands)
}

/// One step: the cell, its master and the next smaller one.
type Step = (InstId, LibCellId, LibCellId);

/// What the passes of a run carry from one to the next.
struct State {
    /// The figures of the last kept state.
    base: Judged,
    /// The hold floor of the whole run: the violators at its start. A kept part never replaces
    /// it, so an endpoint cannot fall by one ripple in each part.
    hold0: Vec<(usize, f64)>,
    /// The cell area in um^2.
    area: f64,
    /// The master each resized cell had at the start.
    first: BTreeMap<InstId, LibCellId>,
    /// The steps that are settled, (cell, the master it keeps): refused alone by the slack of
    /// an endpoint, or judged worse alone by the timer after their commit. A settled step is
    /// not judged again until a cell next to its cell changes, so a pass judges what the pass
    /// before it may have changed, not every candidate again.
    settled: BTreeSet<(InstId, LibCellId)>,
    /// The single steps left out of the later passes.
    left_out: u64,
    /// The number of the pass, from 1.
    pass_no: u32,
    /// The row of the pass.
    row: RecoverPass,
}

/// Rules 1 to 3 of a pass: the step of each candidate in the order of the pass, the design-rule
/// trials in parallel and the fit rule one step at a time. Returns the accepted steps and counts
/// the refused ones in the row of the pass.
fn pick_steps(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    libs: &LibSet,
    snap: &Snapshot,
    cands: &[InstId],
    st: &mut State,
) -> Result<Vec<Step>, Diagnostic> {
    let d = &snap.design;
    let at = DesignPlacement::of(cx.db.id(), snap);
    // The step of each candidate; a cell at the least area leaves the candidates.
    let steps: Vec<(InstId, LibCellId, LibCellId)> = ordered(snap, run, cands)
        .into_iter()
        .filter_map(|i| {
            let MasterRef::LibCell(cur) = *d.insts.master.get(i.raw()) else {
                return None;
            };
            let to = next_smaller_with(libs, &run.sizes, &run.vt, cur, run.faults.smallest_member)?;
            (!st.settled.contains(&(i, cur))).then_some((i, cur, to))
        })
        .collect();
    st.row.candidates = steps.len() as u64;
    // Rule 2: the design rules of the nets around each step, in parallel.
    let fits: Vec<bool> = {
        let _p = cx.env.live.phase("rules");
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        let timer = view.timer();
        let guard = timer.drc_ready(Scenario(0))?;
        let drc = guard.ready();
        let ix = drc.drc_index();
        let calc = drc.stage()?;
        let rc = RuleCx {
            drc,
            ix: &ix,
            calc: &calc,
            snap,
            libs,
            at: &at,
            fallback: run.rules.fanout_fallback,
        };
        let unchecked = run.faults.rules_unchecked;
        try_map(&steps, |_, &(i, _, to)| {
            Ok(unchecked || rules_hold(&rc, i, to)?)
        })?
    };
    // Rule 3: the slack of the endpoints of each cone, one step at a time.
    let mut picks: Vec<(InstId, LibCellId, LibCellId)> = Vec::new();
    {
        let _p = cx.env.live.phase("judge");
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        let (timer, wires) = view.timer_and_wires();
        let mut on = FitTimer {
            timer,
            scenarios: &[Scenario(0)],
            place: &at,
            wires,
            floor_ps: run.margin_ps,
        };
        let mut budget = SlackBudget::default();
        for (k, &(i, cur, to)) in steps.iter().enumerate() {
            if !fits[k] {
                st.row.refused_rules += 1;
                continue;
            }
            if run.faults.budget_reset {
                budget = SlackBudget::default();
            }
            let fit = if run.faults.slack_unchecked {
                Fit::Fits
            } else {
                downsize_judged_on(&mut on, i, to, &mut budget, &cx.env.job)?
            };
            if fit == Fit::Fits {
                picks.push((i, cur, to));
                continue;
            }
            st.row.refused_slack += 1;
            // A step that does not fit alone (with none of the losses of this pass
            // counted) is settled: it is not judged again until a cell next to it
            // changes. One refused for the steps before it is judged again in the next
            // pass, on the timer those steps leave.
            let alone = fit == Fit::Alone;
            if alone && !run.faults.judge_settled {
                st.settled.insert((i, cur));
            }
        }
    }
    Ok(picks)
}

/// Rule 4 of a pass, for its accepted steps `picks`. Returns the cells whose step was kept.
fn keep_parts(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    mut hs: Option<&mut HierState>,
    libs: &LibSet,
    st: &mut State,
    picks: Vec<Step>,
) -> Result<Vec<InstId>, Diagnostic> {
    let area_of = |c: LibCellId| libs.master(c).area_um2.unwrap_or(0.0);
    let pass_no = st.pass_no;
    // Rule 4: one transaction and one sync, then the keep rule. A part that is worse is
    // taken back and tried again as two halves, in the order of the steps, down to one
    // step, which is then left out: the steps that are worse only together with others
    // are found by bisection, at most two tries for each step of the pass.
    let all = picks.len();
    let mut changed: Vec<InstId> = Vec::new();
    let mut work: Vec<Vec<(InstId, LibCellId, LibCellId)>> = vec![picks];
    let (mut largest, mut left) = (None::<(usize, String)>, 0_u64);
    while let Some(part) = work.pop() {
        cx.env.job.check()?;
        // The design of this try: going back to a mark is a new epoch of the old design.
        let snap = cx.db.snapshot();
        let at = DesignPlacement::of(cx.db.id(), &snap);
        let insts: Vec<InstId> = part.iter().map(|p| p.0).collect();
        let nets = {
            let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
            nets_around(view.timer(), &snap, libs, &insts)
        };
        // The state before the try is the one the last kept part left: only its rules on
        // these nets are read.
        let before = Judged {
            f: st.base.f,
            rules: run.rules_on(cx, &nets)?,
            hold: Vec::new(),
        };
        let mark = an.mark(cx.db, &mut []);
        {
            let _p = cx.env.live.phase("edit");
            commit(cx, hs.as_deref_mut(), &snap, libs, &part, run)?;
        }
        let now = {
            let _p = cx.env.live.phase("sync");
            run.judge(cx, &nets)?
        };
        let harmed = if run.faults.hold_unchecked {
            0
        } else {
            hold_harm(&st.hold0, &now.hold, run.ripple_ps).endpoints
        };
        let worse = worse_by(&now, &before, run.margin_fixed, harmed);
        let Some(why) = worse.filter(|_| !run.faults.keep_worse) else {
            an.release(cx.db, mark, &mut [])?;
            st.area -= part
                .iter()
                .map(|&(_, c, t)| area_of(c) - area_of(t))
                .sum::<f64>();
            for &(i, cur, _) in &part {
                st.first.entry(i).or_insert(cur);
            }
            st.row.kept += part.len() as u64;
            changed.extend(insts);
            st.base = now;
            continue;
        };
        an.back_to(cx.db, mark, &mut []).map_err(|e| {
            Diagnostic::new(
                RECOVERY_UNDO_FAILED,
                format!(
                    "a part of a pass of the area recovery could not be taken back: {}",
                    e.message
                ),
            )
        })?;
        if let Some(h) = hs.as_deref_mut() {
            h.reset();
        }
        st.row.undone_parts += 1;
        if largest.as_ref().is_none_or(|(n, _)| part.len() > *n) {
            largest = Some((part.len(), why));
        }
        let half = part.len() / 2;
        if half == 0 || run.faults.no_retry {
            for &(i, cur, _) in &part {
                st.settled.insert((i, cur));
            }
            left += part.len() as u64;
            continue;
        }
        // The first half is tried first, then the second on what the first left.
        work.push(part[half..].to_vec());
        work.push(part[..half].to_vec());
    }
    if let Some((n, why)) = largest {
        st.left_out += left;
        cx.env.emit(Diagnostic::new(
            RECOVERY_PART_UNDONE,
            format!(
                "pass {pass_no} of the area recovery: {} parts of its {all} cells were worse on the timer and were taken back, the largest of {n} cells since {why}; {} of the cells were kept in smaller parts and {left} are left out of the later passes",
                st.row.undone_parts, st.row.kept
            ),
        ));
    }
    Ok(changed)
}

/// The summary of a run (`OPT0174`).
fn emit_summary(cx: &mut Cx<'_>, out: &RecoverOut) {
    let (rr, rs): (u64, u64) = out.passes.iter().fold((0, 0), |a, p| {
        (a.0 + p.refused_rules, a.1 + p.refused_slack)
    });
    cx.env.emit(Diagnostic::new(
        RECOVERY_SUMMARY,
        format!(
            "the area recovery took {} cells down by {} size steps in {} passes: cell area {:.3} um2 after {:.3} um2, worst setup slack {} ps after {} ps; of {} cells above the least area of their family the guards held {} (fixed {}, hold repair {}, clock network {}, dont_touch {}); steps refused: {} by a design rule, {} by the slack of an endpoint, {} by the timer after their commit; it ended {}",
            out.cells,
            out.steps,
            out.passes.len(),
            out.end.area_um2,
            out.start.area_um2,
            show_ps(out.end.wns_ps),
            show_ps(out.start.wns_ps),
            out.candidates,
            out.held.fixed + out.held.hold + out.held.clock + out.held.dont_touch,
            out.held.fixed,
            out.held.hold,
            out.held.clock,
            out.held.dont_touch,
            rr,
            rs,
            out.left_out,
            match out.stop {
                Stop::NoStep => "when a pass took no cell",
                Stop::PassLimit => "at the pass limit",
                Stop::Untimed => "with no timed endpoint",
            }
        ),
    ));
}

fn passes(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    mut hs: Option<&mut HierState>,
    snap0: &Snapshot,
    libs: &LibSet,
) -> Result<RecoverOut, Diagnostic> {
    let mut out = RecoverOut::default();
    let mut blocked = Blocked::default();
    let area0 = crate::area::design_area(snap0)?;
    let mut base = run.judge(cx, &[])?;
    // The hold floor of the whole run: the violators at its start. A kept part never replaces
    // it, so an endpoint cannot fall by one ripple in each part.
    let hold0 = std::mem::take(&mut base.hold);
    out.start = figures(&base.f, area0);
    out.end = out.start;
    if base.f.wns_fixed.is_none() {
        out.stop = Stop::Untimed;
        cx.env.emit(Diagnostic::new(
            RECOVERY_UNTIMED,
            "the design has no timed setup endpoint, so there is no required time to recover area under; nothing was changed",
        ));
        return Ok(out);
    }
    let mut cands = candidates(cx, run, snap0, libs, &mut out, &mut blocked)?;
    for n in blocked.diagnostics("recover_area", &snap0.design, &snap0.design) {
        cx.env.emit(n);
    }
    let mut st = State {
        base,
        hold0,
        area: area0,
        first: BTreeMap::new(),
        settled: BTreeSet::new(),
        left_out: 0,
        pass_no: 0,
        row: RecoverPass::default(),
    };
    loop {
        if st.pass_no >= run.max_passes && !run.faults.no_pass_limit {
            out.stop = Stop::PassLimit;
            cx.env.emit(Diagnostic::new(
                RECOVERY_PASS_LIMIT,
                format!(
                    "the area recovery stopped at `opt.recovery.max_passes` = {} passes and the last pass still took {} cells down; a higher limit may take more",
                    run.max_passes,
                    out.passes.last().map_or(0, |p| p.kept)
                ),
            ));
            break;
        }
        cx.env.job.check()?;
        st.pass_no += 1;
        let snap = cx.db.snapshot();
        st.row = RecoverPass::default();
        let picks = pick_steps(cx, run, libs, &snap, &cands, &mut st)?;
        st.row.accepted = picks.len() as u64;
        if picks.is_empty() {
            st.row.after = figures(&st.base.f, st.area);
            out.passes.push(st.row);
            out.stop = Stop::NoStep;
            break;
        }
        let changed = keep_parts(cx, an, run, hs.as_deref_mut(), libs, &mut st, picks)?;
        // The cells next to a cell that changed are judged again in the next pass.
        if !st.settled.is_empty() && !changed.is_empty() {
            let snap = cx.db.snapshot();
            let at = DesignPlacement::of(cx.db.id(), &snap);
            let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
            let near = cells_around(view.timer(), &snap, &changed);
            st.settled.retain(|(i, _)| !near.contains(i));
        }
        out.steps += st.row.kept;
        st.row.after = figures(&st.base.f, st.area);
        out.passes.push(st.row);
        // A cell at the least area of its family is no candidate of the next pass.
        let snap = cx.db.snapshot();
        cands.retain(|&i| {
            matches!(*snap.design.insts.master.get(i.raw()), MasterRef::LibCell(c)
                if next_smaller_with(libs, &run.sizes, &run.vt, c, run.faults.smallest_member).is_some())
        });
    }
    let snap = cx.db.snapshot();
    out.cells = st.first
        .iter()
        .filter(|&(&i, &c)| !matches!(*snap.design.insts.master.get(i.raw()), MasterRef::LibCell(n) if n == c))
        .count() as u64;
    out.end = figures(&st.base.f, st.area);
    out.left_out = st.left_out;
    emit_summary(cx, &out);
    metrics(cx, &out);
    Ok(out)
}

/// The edit of a part: its resizes in one transaction, in instance order, after the
/// independent check with `run.self_check` on.
fn commit(
    cx: &mut Cx<'_>,
    hs: Option<&mut HierState>,
    snap: &Snapshot,
    libs: &LibSet,
    part: &[(InstId, LibCellId, LibCellId)],
    run: &Run<'_>,
) -> Result<(), Diagnostic> {
    let design = &snap.design;
    let mut resizes: Vec<ResizePlan> = part
        .iter()
        .map(|&(inst, from, to)| ResizePlan { inst, from, to })
        .collect();
    resizes.sort_by_key(|r| r.inst);
    // A resize adds no instance and no net: no name is read, so nothing is scanned.
    let mut names = Names::none();
    let mut txn = cx.db.begin();
    let r = crate::apply(
        &mut txn,
        libs,
        &mut names,
        &[],
        &resizes,
        InstOrigin::Repair,
        &sc_db::dont_touch::DontTouch::none(),
    );
    if let Err(e) = r {
        drop(txn);
        return Err(e);
    }
    if let (true, Some(hs)) = (run.check, hs) {
        let hier = hs.get(snap.epoch, design, libs)?;
        if let Err(e) = crate::verify(&hier, &txn) {
            drop(txn);
            return Err(e);
        }
        let delta = crate::HierDelta::of(design, txn.design(), txn.ops());
        let change = txn.commit("recover_area");
        hs.commit = Some((snap.epoch, change.epoch, delta));
        hs.keep(hier, snap.epoch);
        for n in change.notes {
            cx.env.emit(n);
        }
        return Ok(());
    }
    let change = txn.commit("recover_area");
    for n in change.notes {
        cx.env.emit(n);
    }
    Ok(())
}

/// The metrics `opt.recovery.*` of a run.
fn metrics(cx: &mut Cx<'_>, out: &RecoverOut) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    let n = |v: u64| v as f64;
    let ev = &mut cx.env.events;
    ev.metric(None, "opt.recovery.candidates", n(out.candidates));
    ev.metric(None, "opt.recovery.cells", n(out.cells));
    ev.metric(None, "opt.recovery.steps", n(out.steps));
    ev.metric(None, "opt.recovery.passes", n(out.passes.len() as u64));
    ev.metric(None, "opt.recovery.left_out", n(out.left_out));
    ev.metric(
        None,
        "opt.recovery.area_delta_um2",
        out.end.area_um2 - out.start.area_um2,
    );
    for (k, p) in out.passes.iter().enumerate() {
        let r = Some(u32::try_from(k + 1).unwrap_or(u32::MAX));
        ev.metric(r, "opt.recovery.pass.candidates", n(p.candidates));
        ev.metric(r, "opt.recovery.pass.refused_rules", n(p.refused_rules));
        ev.metric(r, "opt.recovery.pass.refused_slack", n(p.refused_slack));
        ev.metric(r, "opt.recovery.pass.kept", n(p.kept));
        ev.metric(r, "opt.recovery.pass.undone_parts", n(p.undone_parts));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(cell: u32, class: u32, family: Option<&'static str>) -> Member<'static> {
        Member {
            cell: LibCellId::new(cell),
            class,
            family,
        }
    }

    #[test]
    fn a_step_stays_in_the_vt_class_of_the_cell() {
        // The nearest smaller member is of another class: the step is the next one of the
        // class of the cell, and a cell with none of its class has no step.
        let own = member(9, 1, None);
        let smaller = [member(8, 2, None), member(7, 1, None), member(6, 1, None)];
        assert_eq!(
            step_of(&own, false, smaller.into_iter(), false),
            Some(LibCellId::new(7))
        );
        let other = [member(8, 2, None), member(7, 0, None)];
        assert_eq!(step_of(&own, false, other.into_iter(), false), None);
    }

    #[test]
    fn a_repeater_stays_in_its_footprint_and_a_gate_does_not_read_it() {
        let own = member(9, 0, Some("buf"));
        let smaller = [
            member(8, 0, Some("clkbuf")),
            member(7, 0, Some("buf")),
            member(6, 0, None),
        ];
        assert_eq!(
            step_of(&own, true, smaller.into_iter(), false),
            Some(LibCellId::new(7))
        );
        // A gate that is no repeater takes the nearest member whatever the footprints say.
        assert_eq!(
            step_of(&own, false, smaller.into_iter(), false),
            Some(LibCellId::new(8))
        );
        // A repeater with no footprint has no family to stay in.
        let bare = member(9, 0, None);
        assert_eq!(
            step_of(&bare, true, smaller.into_iter(), false),
            Some(LibCellId::new(8))
        );
    }

    #[test]
    fn a_step_is_the_nearest_member_not_the_smallest() {
        let own = member(9, 0, None);
        let smaller = [member(8, 0, None), member(7, 0, None)];
        assert_eq!(
            step_of(&own, false, smaller.into_iter(), false),
            Some(LibCellId::new(8))
        );
        assert_eq!(
            step_of(&own, false, smaller.into_iter(), true),
            Some(LibCellId::new(7))
        );
        assert_eq!(step_of(&own, false, std::iter::empty(), false), None);
    }

    /// The key of a transition violation at vertex `v` of net `v`.
    fn rule(v: u32) -> RuleKey {
        (v, VertexId(v), DrcClass::Transition, Some(Rf::Rise))
    }

    fn judged(wns: Option<i64>, tns: i64, violators: u64, rules: u32) -> Judged {
        Judged {
            f: Figures {
                wns_fixed: wns,
                tns_fixed: tns,
                wns_ps: None,
                tns_ps: 0.0,
                violators,
            },
            rules: (0..rules).map(rule).collect(),
            hold: Vec::new(),
        }
    }

    #[test]
    fn a_new_violation_is_not_hidden_by_one_the_part_cleared() {
        let base = judged(Some(500), 0, 0, 2);
        // The part cleared the violation 0 and made the violation 7: two before, two after.
        let mut now = judged(Some(500), 0, 0, 2);
        now.rules = [rule(1), rule(7)].into_iter().collect();
        let w = worse_by(&now, &base, 100, 0).unwrap();
        assert!(
            w.contains("1 design rules that held before (2 violations after 2)"),
            "{w}"
        );
        // The same pin on its other edge, or in another class, is another violation.
        now.rules = [
            rule(0),
            (1, VertexId(1), DrcClass::Transition, Some(Rf::Fall)),
        ]
        .into_iter()
        .collect();
        assert!(worse_by(&now, &base, 100, 0).is_some());
        now.rules = [rule(0), (1, VertexId(1), DrcClass::Capacitance, None)]
            .into_iter()
            .collect();
        assert!(worse_by(&now, &base, 100, 0).is_some());
    }

    #[test]
    fn the_hold_floor_of_the_start_allows_the_ripple_once() {
        // An endpoint with hold slack at the start is not in the floor list: its floor is 0.
        let start = hold_base(&[]);
        let (one, two) = ([(7_usize, -0.4)], [(7_usize, -0.8)]);
        assert_eq!(hold_harm(&start, &one, 0.5).endpoints, 0);
        assert_eq!(hold_harm(&start, &two, 0.5).endpoints, 1);
        // Against the state the first part left, the second fall would pass: the floor of a
        // run is that of its start.
        assert_eq!(hold_harm(&hold_base(&one), &two, 0.5).endpoints, 0);
    }

    #[test]
    fn a_part_is_worse_by_its_slack_its_rules_or_its_hold_endpoints() {
        let base = judged(Some(500), 0, 0, 2);
        // The worst slack may fall to the margin (100), never below it.
        assert!(worse_by(&judged(Some(100), 0, 0, 2), &base, 100, 0).is_none());
        let w = worse_by(&judged(Some(99), 0, 0, 2), &base, 100, 0).unwrap();
        assert!(w.contains("setup figures"), "{w}");
        // A worst slack below the margin at the start may not fall at all.
        let low = judged(Some(-50), -50, 1, 2);
        assert!(worse_by(&judged(Some(-50), -50, 1, 2), &low, 100, 0).is_none());
        assert!(worse_by(&judged(Some(-51), -51, 1, 2), &low, 100, 0).is_some());
        // The total below the margin and the endpoints below it may not grow.
        assert!(worse_by(&judged(Some(-50), -60, 1, 2), &low, 100, 0).is_some());
        assert!(worse_by(&judged(Some(-50), -50, 2, 2), &low, 100, 0).is_some());
        // One more design-rule violation on the nets around the cells.
        let w = worse_by(&judged(Some(500), 0, 0, 3), &base, 100, 0).unwrap();
        assert!(
            w.contains("1 design rules that held before (3 violations after 2)"),
            "{w}"
        );
        assert!(worse_by(&judged(Some(500), 0, 0, 1), &base, 100, 0).is_none());
        // A harmed hold endpoint.
        let w = worse_by(&judged(Some(500), 0, 0, 2), &base, 100, 4).unwrap();
        assert!(w.contains("4 hold endpoints"), "{w}");
    }
}
