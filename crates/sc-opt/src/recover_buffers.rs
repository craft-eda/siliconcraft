//! The pass `recover_buffers`, run by the phase `recovery` of `optimize` before the pass
//! `recover_area`: area recovery by taking out the buffers whose removal costs no timing.
//!
//! The placed optimisation leaves more buffers than the design needs: a buffer that a repair
//! put in for a state that later edits changed, or a buffer of the netlist on a net with slack.
//! The area recovery steps cells down in size and removes none, and the pass `remove_buffers`
//! takes buffers out with no timing judgement. This pass removes a buffer and asks the placed
//! timer whether the design is no worse without it.
//!
//! 1. The candidates, once for the run: every plain buffer the removal may take
//!    (`remove::candidates_of` under `Scope::All`: a buffer by its Liberty function with no
//!    other connected pin, not of origin `Hold`, no Liberty `dont_touch`), less
//!    - the buffers with a pin on the clock network (`remove_guard::guard_on`, read from the
//!      placed timer of the pass: no second timer is built);
//!    - the buffers that `set_dont_touch` marks or whose input or output net it marks
//!      (`OPT0090`);
//!    - the buffers whose input net a constraint names: the loads of the buffer would join a
//!      net that an exception reads;
//!    - the buffers the removal planner keeps (`remove::group_with` with that guard). The
//!      planner reads the buffer and the net it drives, never its input net: a fixed place, an
//!      output net with a port, routing, a constant or another driver, a buffer, a pin of it
//!      or an output net that a constraint names, a loop. A buffer whose input net has a port
//!      (a buffer behind an input port of the top) may go: that net stays as the root net.
//! 2. A pass filters the candidates that are not settled, in parallel, one unit per buffer. A
//!    buffer is held back for the pass when the setup slack at its output pin is below
//!    `opt.repair_timing.setup_margin` (a buffer on a failing path is left to the unbuffer
//!    move of the setup search), when `opt.max_fanout` is set and its loads do not fit that
//!    fanout limit on the driver in front (`engine::unbuffer::fanout_ok`; with no limit from
//!    the knob there is no fanout filter), or when the timer has no vertex for it. A buffer
//!    held back is not tried in the pass and is counted by reason; one that passes is decided
//!    by the judge of step 3, which also reads the limits of the library and the constraints.
//! 3. The buffers that pass are one part: one removal plan (`remove::group_with`, so buffers
//!    in series collapse as one tree), one transaction (`remove::apply_cells`, checked by
//!    `remove::verify_cells` with `run.self_check`), one timer sync and the keep rule of the
//!    area recovery (`recover::Run::judge`, `recover::worse_by_with`): the setup figures below
//!    the margin are no worse, the nets around the buffers break no design rule that held
//!    before (by key), and no hold endpoint is harmed against the start of the run.
//! 4. A part that is worse is read (`recover::near_cells`: the cells next to the endpoints
//!    that lost slack, the new violations and the harmed hold endpoints; a tree of buffers is
//!    named by its loads and the driver of its root net, because the buffers are gone), taken
//!    back through its mark and searched by `recover_search::search`: the rest first, then the
//!    suspects, or halves. A single buffer that is worse alone is settled: it stays and is not
//!    tried again in the run (`OPT0309`).
//! 5. The passes repeat while one takes a buffer out and a candidate is left that the filter
//!    held back, at most `opt.recovery.max_passes` (`OPT0312`). The nets the removals left with
//!    no pin are deleted once at the end: a net deleted in the middle of the run makes the
//!    timer number its nets again.
//!
//! The pass places nothing. Deleting a cell keeps a legal placement legal, so the pass is the
//! same in a step that must keep the placement legal.
//!
//! Parallel: the scan for the candidates, the filter of a pass and the plans
//! of the trees of a part (`map_range`, `try_map`, one small unit each). Serial: the commits
//! and the judgement of each (one timer), which are inherently ordered, since each part is
//! judged on the state the part before it left. A part is every buffer of a pass, so a pass
//! whose buffers all go costs one commit. The output is the same at any thread count: the
//! candidates, the parts and the trees are in instance and net order, and every set is a
//! `BTreeSet`.
//!
//! Memory: the candidate list, the settled set, the guard (the clock nets and named objects of
//! the candidates), the hierarchy index of the command (`HierState`, patched by each commit
//! and put back by an undo), per part its plan, the nets around its buffers and the cells next
//! to its trees. Nothing else is sized by the design.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::id::{InstId, NetId};
use craft_db::{DesignPlacement, LibSet, MasterRef, Snapshot};
use craft_kernel::{Analyses, Cx, Env, Rollback, map_range};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_buffer::Sizes;
use sc_synth::NetlistSubject;
use sc_timing::path::TNS_SCALE;
use sc_timing::types::{El, Scenario, VertexId};
use sc_timing::{Timer, Timing};
use schemars::JsonSchema;
use serde::Serialize;

use crate::buffering::remove::plan_routed;
use crate::codes::{
    BUFFER_RECOVERY_LEFT, BUFFER_RECOVERY_PASS_LIMIT, BUFFER_RECOVERY_SUMMARY,
    BUFFER_RECOVERY_UNDO_FAILED, BUFFER_RECOVERY_UNTIMED,
};
use crate::engine::unbuffer::fanout_ok;
use crate::engine::vt::VtMap;
use crate::hold::guard::hold_harm;
use crate::hooks::{RecoverBuffersFault, armed};
use crate::recover::{
    Judged, RecoverFigures, Run, Stop, cells_around, figures, near_cells, nets_around, show_ps,
    timer_key, worse_by_with,
};
use crate::recover_search::{Try, Verdict, search};
use crate::remove::{self, Keep, RemovePlan, Scope, Tree};
use crate::{
    Blocked, Fix, HierDelta, HierState, OptRecoveryKnobs, OptRepairTimingKnobs, remove_guard,
};

/// The candidates the guards hold, by guard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct BuffersHeld {
    /// A pin on the clock network.
    pub clock: u64,
    /// A `set_dont_touch` mark on the buffer, its input net or its output net.
    pub dont_touch: u64,
    /// The buffer, a pin of it, its input net or its output net is named by a constraint.
    pub constrained: u64,
    /// A fixed place.
    pub fixed: u64,
    /// A rule of the netlist: the net the buffer drives carries a port, has routing, is
    /// constant or has another driver, the buffer has no input net, or the buffers are in a
    /// loop.
    pub netlist: u64,
}

/// The candidates the filter of a pass holds back, by reason.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct Filtered {
    /// The setup slack at the output pin is below the margin.
    pub below_margin: u64,
    /// The loads do not fit the fanout limit `opt.max_fanout` on the driver in front.
    pub fanout: u64,
    /// The timer has no vertex or no net for the buffer.
    pub untimed: u64,
}

impl Filtered {
    fn total(&self) -> u64 {
        self.below_margin + self.fanout + self.untimed
    }
}

impl BuffersHeld {
    fn total(&self) -> u64 {
        self.clock + self.dont_touch + self.constrained + self.fixed + self.netlist
    }
}

/// One pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct RecoverBuffersPass {
    /// The candidates of the pass that are not settled.
    pub candidates: u64,
    /// Those the filter held back, by reason.
    pub filtered: Filtered,
    /// The buffers taken out and kept out.
    pub removed: u64,
    /// The parts taken back.
    pub undone_parts: u64,
    /// The parts that the endpoints, nets and hold endpoints that got worse split into the
    /// buffers next to them and the rest, not into halves.
    pub by_evidence: u64,
    /// The commits: one transaction, one timer sync and one keep rule each.
    pub commits: u64,
    /// The buffers whose removal alone was worse on the timer, settled in this pass.
    pub left_out: u64,
    /// The buffers the removal planner kept in the plan of a part, settled in this pass.
    pub planner_kept: u64,
    /// The figures after the pass.
    pub after: RecoverFigures,
}

/// The output of the pass `recover_buffers`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct RecoverBuffersOut {
    /// The figures before the first pass.
    pub start: RecoverFigures,
    /// The figures at the end.
    pub end: RecoverFigures,
    /// The plain buffers the removal may look at, before the guards.
    pub candidates: u64,
    /// The candidates the guards hold.
    pub held: BuffersHeld,
    /// The passes.
    pub passes: Vec<RecoverBuffersPass>,
    /// The buffers taken out.
    pub removed: u64,
    /// The buffers whose removal alone was worse on the timer: they stay.
    pub left_out: u64,
    /// The buffers the removal planner kept in the plan of a part, though it let them go in
    /// the plan of all candidates: they stay.
    pub planner_kept: u64,
    /// The candidates the filter of the last pass held back: they stay. With the buffers
    /// taken out, left out, kept by the planner and held by the guards they are the candidates.
    pub filtered: Filtered,
    /// The commits of all passes.
    pub commits: u64,
    /// The change of the cell area in um^2 (negative: area taken back).
    pub area_delta_um2: f64,
    /// Why the passes ended.
    pub stop: Stop,
}

/// The pass that takes out the buffers a placed netlist does not need for its timing.
#[derive(Debug, Default)]
pub struct RecoverBuffers {
    /// What the last run did.
    pub out: RecoverBuffersOut,
}

impl RecoverBuffers {
    /// The description of the pass. Its check is exempt: a removed buffer is the identity, and
    /// `run.self_check` runs the independent check of every removal (`OPT0094`).
    pub const META: PassMeta = PassMeta::new(
        "recover_buffers",
        "Take area back on a placed netlist: each plain buffer whose output has slack is taken out and stays out when the setup figures, the design rules around it and the hold endpoints are no worse on the placed timer",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&[
        "opt",
        "opt.buffer",
        "opt.repair_timing",
        "opt.recovery",
        "run.self_check",
        "timing",
        "wire",
        "kernel.backend.sta",
    ])
    .with_codes(&[
        "OPT0090", "OPT0094", "OPT0116", "OPT0308", "OPT0309", "OPT0310", "OPT0311", "OPT0312",
        "DB0225", "TIM0108", "TIM0401", "APP1426", "KRN0002", "KRN0003",
    ])
    .with_phases(&[
        "recover_buffers",
        "candidates",
        "judge",
        "suspects",
        "around",
        "edit",
        "sync",
        "undo",
    ])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "a removed buffer is the identity and run.self_check checks each removal independently",
    });
}

impl Pass<NetlistSubject> for RecoverBuffers {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = RecoverBuffersOut::default();
        let mut an = craft_kernel::take(env);
        // The commits of the kept parts, to take back when the pass fails.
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
                        "{} (and the commits of the earlier parts could not be taken back: {})",
                        e.message, u.message
                    );
                }
                Err(e)
            }
        };
        self.out = craft_kernel::put_back(cx.env, an, r)?;
        Ok(())
    }
}

/// The faults of the pass, read once on the caller: the filter runs on pool threads.
#[derive(Clone, Copy, Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each test fault"
)]
struct Faults {
    none_goes: bool,
    slack_unchecked: bool,
    rules_unchecked: bool,
    clock_goes: bool,
    marked_goes: bool,
    keep_worse: bool,
    no_margin: bool,
    hold_unchecked: bool,
    no_pass_limit: bool,
    fanout_unchecked: bool,
    named_input_goes: bool,
}

impl Faults {
    fn current() -> Faults {
        Faults {
            none_goes: armed(RecoverBuffersFault::NoneGoes),
            slack_unchecked: armed(RecoverBuffersFault::SlackUnchecked),
            rules_unchecked: armed(RecoverBuffersFault::RulesUnchecked),
            clock_goes: armed(RecoverBuffersFault::ClockGoes),
            marked_goes: armed(RecoverBuffersFault::MarkedGoes),
            keep_worse: armed(RecoverBuffersFault::KeepWorse),
            no_margin: armed(RecoverBuffersFault::NoMargin),
            hold_unchecked: armed(RecoverBuffersFault::HoldUnchecked),
            no_pass_limit: armed(RecoverBuffersFault::NoPassLimit),
            fanout_unchecked: armed(RecoverBuffersFault::FanoutUnchecked),
            named_input_goes: armed(RecoverBuffersFault::NamedInputGoes),
        }
    }
}

/// What the run reads besides the timer: the library, the guard of the removal, the routed
/// nets and the faults.
struct Setup<'a> {
    libs: &'a LibSet,
    guard: &'a remove::Guard,
    routed: &'a BTreeSet<NetId>,
    faults: Faults,
}

fn body(cx: &mut Cx<'_>, an: &mut Analyses) -> Result<RecoverBuffersOut, Diagnostic> {
    let _phase = cx.env.live.phase("recover_buffers");
    let rk = OptRepairTimingKnobs::from_values(&cx.env.knobs)?;
    let ck = OptRecoveryKnobs::from_values(&cx.env.knobs)?;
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
    let mut hs = an.lease::<HierState>(cx.db, cx.env, (), false)?;
    let mut run = Run {
        // A removal resizes nothing: no cell is left out of the size families.
        sizes: Sizes::new(&libs0, |_| false),
        vt: VtMap::new(&libs0, &[]),
        rules,
        margin_ps,
        margin_fixed: TNS_SCALE.to_fixed(margin_ps).unwrap_or(0),
        ripple_ps: rk.ripple_ps,
        max_passes: u32::try_from(ck.max_passes).unwrap_or(1),
        check,
        faults: crate::recover::Faults::default(),
        footprint: false,
        timing: &mut timing,
    };
    let r = passes(cx, an, &mut run, &mut hs, (&*libs0, faults), &snap0);
    drop(run);
    an.give_back(cx.db, timing);
    an.give_back(cx.db, hs);
    r
}

/// What the passes of a run carry from one to the next.
struct State {
    /// The figures of the last kept state.
    base: Judged,
    /// The hold floor of the whole run: the violators at its start.
    hold0: Vec<(usize, f64)>,
    /// The cell area in um^2.
    area: f64,
    /// The buffers whose removal alone was worse, or that the planner of a part kept: they
    /// stay for the run.
    settled: BTreeSet<InstId>,
    /// The nets the kept removals left with no pin.
    dead: Vec<NetId>,
    /// The number of the pass, from 1.
    pass_no: u32,
    /// The row of the pass.
    row: RecoverBuffersPass,
}

/// The removal plan of `set`: the trees of the removal planner under the guard, planned in
/// parallel and joined in root order.
fn plan_of(
    hier: &crate::Hier<'_>,
    set: &[InstId],
    setup: &Setup<'_>,
) -> Result<RemovePlan, Diagnostic> {
    plan_routed(hier, set, Scope::All(setup.guard), setup.routed)
}

/// The candidates of the run that the guards leave to a removal, in instance order, with the
/// counts of the held ones: step 1 of the module doc.
#[allow(
    clippy::many_single_char_names,
    reason = "d the design, i a buffer, a and z its nets, k, n"
)]
fn candidates(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    hs: &mut HierState,
    setup: &Setup<'_>,
    snap: &Snapshot,
    set: Vec<InstId>,
    out: &mut RecoverBuffersOut,
) -> Result<Vec<InstId>, Diagnostic> {
    let _p = cx.env.live.phase("candidates");
    let d = &snap.design;
    let faults = setup.faults;
    out.candidates = set.len() as u64;
    if set.is_empty() {
        return Ok(set);
    }
    // The guards of the run, in instance order: the clock network (the clock nets of the
    // guard are the nets of the pins of the candidates that are on it), the marks of the
    // constraints and a constraint that names the input net.
    let marks = {
        let at = DesignPlacement::of(cx.db.id(), snap);
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        view.timer().dont_touch()
    };
    let guard = setup.guard;
    let mut marked = crate::Guard::new(d, &marks);
    let mut open: Vec<InstId> = Vec::with_capacity(set.len());
    for i in set {
        let nets = crate::edit::buffer_nets(d, setup.libs, i);
        if nets.is_some_and(|(a, z)| guard.clock_nets.contains(&a) || guard.clock_nets.contains(&z))
        {
            out.held.clock += 1;
            continue;
        }
        if !faults.marked_goes {
            // A tree of any part has this buffer, the net it drives and, as its root, the
            // input net of a buffer of the part: with all three free, no part touches a mark.
            let mut free = marked.inst_free(i, Fix::Remove);
            if let Some((a, z)) = nets {
                free &= marked.net_free(a, Fix::Remove);
                free &= marked.net_free(z, Fix::Remove);
            }
            if !free {
                out.held.dont_touch += 1;
                continue;
            }
        }
        // The planner reads the net a buffer drives. The input net is read here: the loads of
        // the buffer would join a net that a constraint names.
        if !faults.named_input_goes && nets.is_some_and(|(a, _)| guard.named_nets.contains_key(&a))
        {
            out.held.constrained += 1;
            continue;
        }
        open.push(i);
    }
    let blocked: Blocked = marked.finish();
    for n in blocked.diagnostics("recover_buffers", d, d) {
        cx.env.emit(n);
    }
    // The rules of the netlist and the guard of the constraints, by the planner of the removal:
    // a buffer it keeps out of the plan of all candidates is in no plan of a part.
    let hier = hs.get(snap.epoch, d, setup.libs)?;
    let plan = plan_of(&hier, &open, setup);
    hs.keep(hier, snap.epoch);
    let plan = plan?;
    for k in &plan.kept {
        let n = k.insts.len() as u64;
        match k.why {
            Keep::Clock => out.held.clock += n,
            Keep::DontTouch => out.held.dont_touch += n,
            Keep::Constrained => out.held.constrained += n,
            Keep::Fixed => out.held.fixed += n,
            Keep::NotBuffer
            | Keep::Port
            | Keep::Routed
            | Keep::Constant
            | Keep::OtherDriver
            | Keep::Loop => out.held.netlist += n,
        }
    }
    let mut free: Vec<InstId> = plan
        .trees
        .iter()
        .flat_map(|t| t.insts.iter().copied())
        .collect();
    free.sort_unstable();
    Ok(free)
}

/// Why the filter of a pass holds a candidate back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    /// It passes.
    Goes,
    /// The setup slack at its output pin is below the margin.
    BelowMargin,
    /// Its loads do not fit the fanout of the driver in front.
    Fanout,
    /// The timer has no vertex or no net for it: it cannot be judged.
    Untimed,
}

/// Step 2 of a pass: the candidates that are not settled and pass the filter, in instance
/// order. The reads are parallel, one unit per candidate; the counts go to the row of the pass.
#[allow(
    clippy::many_single_char_names,
    reason = "d the design, t the timer, g its graph, a and z the pins of a buffer, k, s, f"
)]
fn pick(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    setup: &Setup<'_>,
    snap: &Snapshot,
    cands: &[InstId],
    st: &mut State,
) -> Result<Vec<InstId>, Diagnostic> {
    let _p = cx.env.live.phase("candidates");
    let d = &snap.design;
    let open: Vec<InstId> = cands
        .iter()
        .copied()
        .filter(|i| !st.settled.contains(i))
        .collect();
    st.row.candidates = open.len() as u64;
    if open.is_empty() || setup.faults.none_goes {
        return Ok(Vec::new());
    }
    let at = DesignPlacement::of(cx.db.id(), snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    let timer = view.timer();
    timer.update(&Timing::meter(&cx.env.job))?;
    let margin = run.margin_ps;
    // The fanout limit of the knob, when there is one: no built-in limit stands in for it.
    let limit = run
        .rules
        .fanout_fallback
        .filter(|_| !setup.faults.fanout_unchecked);
    let guard = timer.timing_ready(Scenario(0))?;
    let tr = guard.ready();
    let t = tr.timer();
    let g = t.graph();
    let seen: Vec<Seen> = map_range(open.len(), |k| {
        let Some((a, z)) = remove::member_pins(d, setup.libs, open[k]) else {
            return Seen::Untimed;
        };
        let flat =
            |p: craft_core::id::PinId| (*d.pins.net.get(p.raw())).and_then(|n| t.graph_net(n));
        let (Some(vz), Some(front), Some(behind)) = (t.pin_vertex(z), flat(a), flat(z)) else {
            return Seen::Untimed;
        };
        // An output with no constrained path has no slack to lose.
        if let Some(s) = tr.slack(vz, El::Late)
            && s[0].min(s[1]) < margin
        {
            return Seen::BelowMargin;
        }
        #[allow(clippy::cast_precision_loss, reason = "a count of sinks")]
        let sinks = |f: u32| g.nets.sinks.row(f as usize).len() as f64;
        match limit {
            Some(l) if !fanout_ok(sinks(front), sinks(behind), l) => Seen::Fanout,
            _ => Seen::Goes,
        }
    });
    let mut picks = Vec::new();
    for (i, s) in open.into_iter().zip(seen) {
        match s {
            Seen::Goes => picks.push(i),
            Seen::BelowMargin => st.row.filtered.below_margin += 1,
            Seen::Fanout => st.row.filtered.fanout += 1,
            Seen::Untimed => st.row.filtered.untimed += 1,
        }
    }
    Ok(picks)
}

/// What the commit of a part gave ([`commit_part`]).
enum Tried {
    /// The keep rule holds: the buffers `gone` stay out, with the figures of the timer after
    /// them (`None` for a part with no buffer to take), the nets they left with no pin, their
    /// area and the buffers of the part the planner kept.
    Kept {
        now: Option<Judged>,
        gone: Vec<InstId>,
        dead: Vec<NetId>,
        area: f64,
        stay: Vec<InstId>,
    },
    /// The part was worse and is taken back; why, and the indices of the buffers of the part
    /// the evidence of the timer names.
    Worse(String, Option<Vec<usize>>),
}

/// The tries of the parts of one pass: what [`search`] calls.
struct Tries<'a, 'b, 'c> {
    cx: &'a mut Cx<'b>,
    an: &'a mut Analyses,
    run: &'a mut Run<'c>,
    hs: &'a mut HierState,
    setup: &'a Setup<'a>,
    st: &'a mut State,
    /// The largest part that was taken back, with why.
    largest: Option<(usize, String)>,
}

impl Try<InstId> for Tries<'_, '_, '_> {
    fn judge(&mut self, part: &[InstId], _foresee: bool) -> Result<Verdict, Diagnostic> {
        // No cone stands for a removal: every part is judged by its commit.
        self.cx.env.job.check()?;
        let tried = commit_part(
            self.cx, self.an, self.run, self.hs, self.setup, self.st, part,
        )?;
        match tried {
            Tried::Kept {
                now,
                gone,
                dead,
                area,
                stay,
            } => {
                let st = &mut *self.st;
                st.area -= area;
                st.row.removed += gone.len() as u64;
                st.dead.extend(dead);
                st.row.planner_kept += stay.len() as u64;
                st.settled.extend(stay);
                // A part with no buffer to take made no commit.
                if let Some(now) = now {
                    st.row.commits += 1;
                    st.base = now;
                }
                Ok(Verdict::Kept)
            }
            Tried::Worse(why, suspects) => {
                self.st.row.commits += 1;
                self.st.row.undone_parts += 1;
                if self.largest.as_ref().is_none_or(|(n, _)| part.len() > *n) {
                    self.largest = Some((part.len(), why));
                }
                Ok(Verdict::Worse { suspects })
            }
        }
    }

    fn again(&mut self, _: &InstId) -> Option<InstId> {
        None
    }

    fn left_out(&mut self, part: &[InstId]) {
        self.st.settled.extend(part.iter().copied());
        self.st.row.left_out += part.len() as u64;
    }
}

/// The cells that stand for each tree of `plan` once its buffers are gone: the cells of the
/// pins that moved (the loads) and the cell that drives the root net, read from the timer
/// after the commit. Work: the moved pins.
fn stand_ins(timer: &Timer, snap: &Snapshot, plan: &RemovePlan) -> Vec<BTreeSet<InstId>> {
    let d = &snap.design;
    let g = timer.graph();
    plan.trees
        .iter()
        .map(|t: &Tree| {
            let mut cells: BTreeSet<InstId> =
                t.moves.iter().map(|p| *d.pins.inst.get(p.raw())).collect();
            if let Some(f) = timer.graph_net(t.root) {
                let driver = g.nets.driver[f as usize];
                if driver != sc_timing::graph::NONE
                    && let Some(p) = timer.vertex_pin(VertexId(driver))
                {
                    cells.insert(*d.pins.inst.get(p.raw()));
                }
            }
            cells
        })
        .collect()
}

/// The nets whose design rules the removal of the buffers `gone` can change: the nets of the
/// buffers, of the drivers in front and of the loads behind, and the nets the loads of those
/// drive. A removal changes the load of the driver and the edge at every pin of the joined net.
fn nets_near(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    setup: &Setup<'_>,
    snap: &Snapshot,
    gone: &[InstId],
) -> Result<Vec<NetId>, Diagnostic> {
    let at = DesignPlacement::of(cx.db.id(), snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    let timer = view.timer();
    let mut near = cells_around(timer, snap, gone);
    near.extend(gone.iter().copied());
    let near: Vec<InstId> = near.into_iter().collect();
    Ok(nets_around(timer, snap, setup.libs, &near))
}

/// The edit of a part: the removal `plan` in one transaction, after the independent check
/// with `run.self_check` on, and the index `hier` of the design before it patched by the commit.
fn edit(
    cx: &mut Cx<'_>,
    hs: &mut HierState,
    setup: &Setup<'_>,
    snap: &Snapshot,
    hier: crate::Hier<'_>,
    plan: &RemovePlan,
) -> Result<(), Diagnostic> {
    let _p = cx.env.live.phase("edit");
    let mut txn = cx.db.begin();
    if let Err(e) = remove::apply_cells(&mut txn, plan) {
        drop(txn);
        return Err(e);
    }
    if let Err(e) =
        crate::buffering::verify_cells_edit(cx.env, &hier, &txn, Scope::All(setup.guard))
    {
        drop(txn);
        return Err(e);
    }
    let delta = HierDelta::of(&snap.design, txn.design(), txn.ops());
    let change = txn.commit("recover_buffers");
    hs.commit = Some((snap.epoch, change.epoch, delta));
    hs.keep(hier, snap.epoch);
    for n in change.notes {
        cx.env.emit(n);
    }
    Ok(())
}

/// The keep rule of a part: why the state `now` is worse than the state `before` it, or
/// `None` when the part stays. The faults take a figure of the state before in its place.
fn worse_of(
    run: &Run<'_>,
    faults: Faults,
    st: &State,
    now: &Judged,
    before: &Judged,
) -> Option<String> {
    let harmed = if faults.hold_unchecked {
        0
    } else {
        hold_harm(&st.hold0, &now.hold, run.ripple_ps).endpoints
    };
    let seen = Judged {
        f: if faults.slack_unchecked {
            before.f
        } else {
            now.f
        },
        rules: if faults.rules_unchecked {
            before.rules.clone()
        } else {
            now.rules.clone()
        },
        hold: Vec::new(),
        below: Vec::new(),
    };
    worse_by_with(&seen, before, run.margin_fixed, harmed, false).filter(|_| !faults.keep_worse)
}

/// The buffers of `part` (by index) next to what made the state `now` worse than `before`,
/// by the cells that stand for their tree of `plan`; `snap` is the design before the commit.
/// `None` when nothing is named or every buffer is.
fn named_of(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    st: &State,
    (snap, plan, part): (&Snapshot, &RemovePlan, &[InstId]),
    (now, before): (&Judged, &Judged),
) -> Result<Option<Vec<usize>>, Diagnostic> {
    let near = near_cells(cx, run, &st.base.below, &st.hold0, now, before)?;
    let snap1 = cx.db.snapshot();
    let at1 = DesignPlacement::of(cx.db.id(), &snap1);
    let (view, _) = run.timing.placed(cx.db, &at1, run.rules, &cx.env.job)?;
    let stand = stand_ins(view.timer(), snap, plan);
    let mut named: BTreeSet<usize> = BTreeSet::new();
    for (t, cells) in plan.trees.iter().zip(&stand) {
        if cells.iter().any(|c| near.contains(c)) {
            named.extend(t.insts.iter().filter_map(|i| part.binary_search(i).ok()));
        }
    }
    let named: Vec<usize> = named.into_iter().collect();
    Ok((!named.is_empty() && named.len() < part.len()).then_some(named))
}

/// One try of a part: the removal of its buffers in one transaction, one timer sync and the
/// keep rule against the state the last kept part left (the figures of `st`, the design rules
/// on the nets around the buffers by their key, the hold floor of the start of the run). A
/// part that is worse is taken back through its mark, which also puts the hierarchy index back.
fn commit_part(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    hs: &mut HierState,
    setup: &Setup<'_>,
    st: &State,
    part: &[InstId],
) -> Result<Tried, Diagnostic> {
    // The design of this try: going back to a mark is a new epoch of the old design.
    let snap = cx.db.snapshot();
    let d = &snap.design;
    let hier = hs.get(snap.epoch, d, setup.libs)?;
    let plan = match plan_of(&hier, part, setup) {
        Ok(p) => p,
        Err(e) => {
            hs.keep(hier, snap.epoch);
            return Err(e);
        }
    };
    let mut gone: Vec<InstId> = plan
        .trees
        .iter()
        .flat_map(|t| t.insts.iter().copied())
        .collect();
    gone.sort_unstable();
    // The buffers of the part the planner kept: the candidates were planned once as a whole,
    // so this is empty unless a part groups differently from the whole.
    let stay: Vec<InstId> = part
        .iter()
        .copied()
        .filter(|i| gone.binary_search(i).is_err())
        .collect();
    if gone.is_empty() {
        hs.keep(hier, snap.epoch);
        return Ok(Tried::Kept {
            now: None,
            gone,
            dead: Vec::new(),
            area: 0.0,
            stay,
        });
    }
    let around = cx.env.live.phase("around");
    let nets = nets_near(cx, run, setup, &snap, &gone)?;
    // The state before the try is the one the last kept part left: only its rules on these
    // nets are read.
    let before = Judged {
        f: st.base.f,
        rules: run.rules_on(cx, &nets)?,
        hold: Vec::new(),
        below: Vec::new(),
    };
    drop(around);
    let mark = {
        let held: &mut [&mut dyn Rollback] = &mut [&mut *hs];
        an.mark(cx.db, held)
    };
    edit(cx, hs, setup, &snap, hier, &plan)?;
    let now = {
        let _p = cx.env.live.phase("sync");
        run.judge(cx, &nets)?
    };
    let Some(why) = worse_of(run, setup.faults, st, &now, &before) else {
        let held: &mut [&mut dyn Rollback] = &mut [&mut *hs];
        an.release(cx.db, mark, held)?;
        let area = gone
            .iter()
            .map(|&i| match *d.insts.master.get(i.raw()) {
                MasterRef::LibCell(c) => setup.libs.master(c).area_um2.unwrap_or(0.0),
                MasterRef::Module(_) => 0.0,
            })
            .sum();
        return Ok(Tried::Kept {
            now: Some(now),
            gone,
            dead: plan.nets(),
            area,
            stay,
        });
    };
    let named = named_of(cx, run, st, (&snap, &plan, part), (&now, &before))?;
    let _p = cx.env.live.phase("undo");
    let held: &mut [&mut dyn Rollback] = &mut [&mut *hs];
    an.back_to(cx.db, mark, held).map_err(|e| {
        Diagnostic::new(
            BUFFER_RECOVERY_UNDO_FAILED,
            format!(
                "a part of a pass of the buffer recovery could not be taken back: {}",
                e.message
            ),
        )
    })?;
    Ok(Tried::Worse(why, named))
}

/// One pass: the filter, then the search of the buffers that pass it as one part, with the
/// note of the parts taken back. The counts are in the row of `st`.
fn one_pass(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    hs: &mut HierState,
    setup: &Setup<'_>,
    st: &mut State,
    cands: &[InstId],
) -> Result<(), Diagnostic> {
    st.pass_no += 1;
    st.row = RecoverBuffersPass::default();
    let snap = cx.db.snapshot();
    let picks = pick(cx, run, setup, &snap, cands, st)?;
    let all = picks.len();
    if picks.is_empty() {
        return Ok(());
    }
    let _p = cx.env.live.phase("judge");
    let mut tries = Tries {
        cx: &mut *cx,
        an,
        run,
        hs,
        setup,
        st: &mut *st,
        largest: None,
    };
    let searched = search(picks, false, true, &mut tries)?;
    let largest = tries.largest;
    st.row.by_evidence = searched.by_evidence;
    if let Some((n, why)) = largest {
        cx.env.emit(Diagnostic::new(
            BUFFER_RECOVERY_LEFT,
            format!(
                "pass {} of the buffer recovery: {} parts of its {all} buffers were worse on the timer and were taken back, the largest of {n} buffers since {why}; {} of the buffers went in smaller parts and {} stay; the pass made {} commits, and {} parts were split by the endpoints, nets or hold endpoints that got worse, not in halves",
                st.pass_no,
                st.row.undone_parts,
                st.row.removed,
                st.row.left_out,
                st.row.commits,
                st.row.by_evidence
            ),
        ));
    }
    Ok(())
}

/// Deletes the nets `dead` that the removals left with no pin, in one commit: the timer is
/// not read after it, and the index of the command does not describe the design after it.
fn delete_dead(
    cx: &mut Cx<'_>,
    hs: &mut HierState,
    mut dead: Vec<NetId>,
) -> Result<(), Diagnostic> {
    dead.sort_unstable();
    dead.dedup();
    if dead.is_empty() {
        return Ok(());
    }
    let mut txn = cx.db.begin();
    if let Err(e) = txn.delete_nets(&dead) {
        drop(txn);
        return Err(e.into());
    }
    let change = txn.commit("recover_buffers nets");
    for n in change.notes {
        cx.env.emit(n);
    }
    hs.reset();
    Ok(())
}

/// The summary of a run (`OPT0308`).
fn emit_summary(cx: &mut Cx<'_>, out: &RecoverBuffersOut) {
    cx.env.emit(Diagnostic::new(
        BUFFER_RECOVERY_SUMMARY,
        format!(
            "the buffer recovery took {} buffers out in {} passes and {} commits: cell area {:.3} um2 after {:.3} um2, worst setup slack {} ps after {} ps; of {} plain buffers the guards held {} (clock network {}, dont_touch {}, named by a constraint {}, fixed {}, netlist rules {}), the filter of the last pass held back {} (slack below the margin {}, fanout {}, not timed {}), {} stay because the removal planner kept them in a part and {} stay because their removal alone was worse on the timer; it ended {}",
            out.removed,
            out.passes.len(),
            out.commits,
            out.end.area_um2,
            out.start.area_um2,
            show_ps(out.end.wns_ps),
            show_ps(out.start.wns_ps),
            out.candidates,
            out.held.total(),
            out.held.clock,
            out.held.dont_touch,
            out.held.constrained,
            out.held.fixed,
            out.held.netlist,
            out.filtered.total(),
            out.filtered.below_margin,
            out.filtered.fanout,
            out.filtered.untimed,
            out.planner_kept,
            out.left_out,
            match out.stop {
                Stop::NoStep => "when a pass took no buffer",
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
    hs: &mut HierState,
    (libs, faults): (&LibSet, Faults),
    snap0: &Snapshot,
) -> Result<RecoverBuffersOut, Diagnostic> {
    let mut out = RecoverBuffersOut::default();
    let area0 = crate::area::design_area(snap0)?;
    let base = run.judge(cx, &[])?;
    let hold0 = base.hold.clone();
    out.start = figures(&base.f, area0);
    out.end = out.start;
    if base.f.wns_fixed.is_none() {
        out.stop = Stop::Untimed;
        cx.env.emit(Diagnostic::new(
            BUFFER_RECOVERY_UNTIMED,
            "the design has no timed setup endpoint, so there is nothing to judge the removal of a buffer by; nothing was changed",
        ));
        return Ok(out);
    }
    // The plain buffers and the guard of their removal: the clock nets and the objects the
    // constraints name. With no plain buffer the guard reads nothing.
    let set = remove::candidates_of(snap0, Scope::All(&remove::Guard::default()))?;
    let mut guard = if set.is_empty() {
        remove::Guard::default()
    } else {
        // Read from the timer of the pass, which the judge above built: the clock network
        // and the resolver are its own, so no second timer is built.
        let at = DesignPlacement::of(cx.db.id(), snap0);
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        remove_guard::guard_on(view.timer(), &cx.env.job, snap0, libs, &set, true)?
    };
    if faults.clock_goes {
        guard.clock_nets.clear();
    }
    let routed = remove::routed_nets(&snap0.design);
    let setup = &Setup {
        libs,
        guard: &guard,
        routed: &routed,
        faults,
    };
    let mut cands = candidates(cx, run, hs, setup, snap0, set, &mut out)?;
    let mut st = State {
        base,
        hold0,
        area: area0,
        settled: BTreeSet::new(),
        dead: Vec::new(),
        pass_no: 0,
        row: RecoverBuffersPass::default(),
    };
    loop {
        if st.pass_no >= run.max_passes && !faults.no_pass_limit {
            out.stop = Stop::PassLimit;
            cx.env.emit(Diagnostic::new(
                BUFFER_RECOVERY_PASS_LIMIT,
                format!(
                    "the buffer recovery stopped at `opt.recovery.max_passes` = {} passes and the last pass still took {} buffers out; a higher limit may take more",
                    run.max_passes,
                    out.passes.last().map_or(0, |p| p.removed)
                ),
            ));
            break;
        }
        cx.env.job.check()?;
        one_pass(cx, an, run, hs, setup, &mut st, &cands)?;
        out.removed += st.row.removed;
        out.left_out += st.row.left_out;
        out.planner_kept += st.row.planner_kept;
        out.filtered = st.row.filtered;
        out.commits += st.row.commits;
        st.row.after = figures(&st.base.f, st.area);
        out.passes.push(st.row);
        if st.row.removed == 0 {
            out.stop = Stop::NoStep;
            break;
        }
        // A buffer that is gone or settled is no candidate of the next pass: what is left is
        // what the filter held back, read again on the timer the removals left.
        let snap = cx.db.snapshot();
        cands.retain(|&i| snap.design.insts.is_alive(i) && !st.settled.contains(&i));
        if cands.is_empty() {
            out.stop = Stop::NoStep;
            break;
        }
    }
    delete_dead(cx, hs, std::mem::take(&mut st.dead))?;
    out.end = figures(&st.base.f, st.area);
    out.area_delta_um2 = out.end.area_um2 - out.start.area_um2;
    emit_summary(cx, &out);
    metrics(cx, &out);
    Ok(out)
}

/// The metrics `opt.recovery.buffers.*` of a run.
fn metrics(cx: &mut Cx<'_>, out: &RecoverBuffersOut) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    let n = |v: u64| v as f64;
    let ev = &mut cx.env.events;
    ev.metric(None, "opt.recovery.buffers.candidates", n(out.candidates));
    ev.metric(None, "opt.recovery.buffers.held", n(out.held.total()));
    ev.metric(None, "opt.recovery.buffers.removed", n(out.removed));
    ev.metric(None, "opt.recovery.buffers.left_out", n(out.left_out));
    ev.metric(
        None,
        "opt.recovery.buffers.planner_kept",
        n(out.planner_kept),
    );
    ev.metric(
        None,
        "opt.recovery.buffers.filtered",
        n(out.filtered.total()),
    );
    ev.metric(
        None,
        "opt.recovery.buffers.passes",
        n(out.passes.len() as u64),
    );
    ev.metric(None, "opt.recovery.buffers.commits", n(out.commits));
    ev.metric(
        None,
        "opt.recovery.buffers.area_delta_um2",
        out.area_delta_um2,
    );
    for (k, p) in out.passes.iter().enumerate() {
        let r = Some(u32::try_from(k + 1).unwrap_or(u32::MAX));
        ev.metric(r, "opt.recovery.buffers.pass.candidates", n(p.candidates));
        ev.metric(
            r,
            "opt.recovery.buffers.pass.below_margin",
            n(p.filtered.below_margin),
        );
        ev.metric(r, "opt.recovery.buffers.pass.fanout", n(p.filtered.fanout));
        ev.metric(
            r,
            "opt.recovery.buffers.pass.untimed",
            n(p.filtered.untimed),
        );
        ev.metric(r, "opt.recovery.buffers.pass.removed", n(p.removed));
        ev.metric(
            r,
            "opt.recovery.buffers.pass.undone_parts",
            n(p.undone_parts),
        );
        ev.metric(r, "opt.recovery.buffers.pass.by_evidence", n(p.by_evidence));
        ev.metric(r, "opt.recovery.buffers.pass.commits", n(p.commits));
        ev.metric(r, "opt.recovery.buffers.pass.left_out", n(p.left_out));
    }
}
