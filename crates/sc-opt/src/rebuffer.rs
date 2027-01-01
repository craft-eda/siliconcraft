//! The plan of `rebuffer` for one root: its old tree of buffers is judged, a new tree for the
//! best required time at the driver is built by the dynamic program, and a third one that gives
//! some of that required time back for less buffer area. One of the three is kept.
//!
//! The steps of [`plan_net`], all on plain data and the stage model, no timer and no database:
//!
//! 1. The old tree ([`Case::old`]) is evaluated by [`sc_buffer::tree::evaluate`], the model of a tree of
//!    stages. Every tree, old or new, is judged by this one function. The dynamic program closes
//!    its stages with the same model, so its score of a tree is that evaluation up to the
//!    first-order slew rule of `sc_buffer::vg` and, above `dp_sinks`, the cluster terminals of
//!    the isolation, which are timed at the fixed slew (`NetPlan::dp_q`); a port root is timed by
//!    the stage of the port in both ([`Source::Port`]).
//! 2. The timing pass: [`Vg::solve`] in mode `full` over the Steiner tree of the root and the
//!    leaves, with the delay-pruned buffer list. Its solution `sol_best` is lowered to a
//!    [`StageTree`] and evaluated: `best`. The slack frame: the timer's slack of the root plus
//!    the required time of `best` less that of the old tree (`slack_best`), the slack moved by
//!    the model's difference between the two trees; the offset of the driver cancels.
//! 3. The relaxation, the rule of the `OpenROAD` resizer \[@openroad-rsz-source\] (public source, not a
//!    paper): `relax = max(0, slack_top) / 4 + 0.01 (d_drv + crit(top))`, with `top` the faster
//!    of `best` and the old tree ([`reference()`]), `slack_top` its slack in the slack frame,
//!    `d_drv` the delay of the stage of the driver in `top` and `crit` the delay from its output
//!    to the most critical leaf ([`TreeEval::crit_ps`]). Measuring from the old tree when it is
//!    the faster one is ours: the timing tree can be the slower one when the program solved the
//!    reduced problem of a net above `dp_sinks` (`crate::isolate`) or its search does not reach
//!    the old tree (its candidate positions, its buffer list, its prune), and a floor below the
//!    old tree would then let a narrower, slower tree replace it.
//! 4. The recovery pass (ours: one pass, the competitor runs five): [`Vg::solve_recover`] with
//!    the floor `sol_best.q + (top.q_root - best.q_root) - relax` in the model of the dynamic
//!    program, then evaluated: `rec`. A floor above `sol_best.q` has no solution and the pass
//!    does not run.
//! 5. The keep rule ([`choose`]): over old, best and rec by their evaluated numbers, exact
//!    comparisons, those at or above the evaluated floor `top.q_root - relax` compete, the least
//!    width in sites wins, ties go to the larger required time and then to the order old, best,
//!    rec. `top` always competes.
//!
//! The strip of the old buffers is planned by the removal planner on exactly the tree buffers
//! ([`remove::group_with`] under [`Scope::All`]); a tree it keeps is an error (`OPT0100`), since
//! the members were chosen by the same rules ([`remove::tree_members`]).
//!
//! Work and memory: one net, one thread. The work is [`NetPlan::work`], the units of the dynamic
//! programs of [`Out::work`](sc_buffer::vg::Out::work); the memory is the dynamic program of the
//! net (bound in `sc_buffer::vg`) and the stage trees of the three candidates. The caller runs
//! nets in parallel, so the peak is the number of threads times the largest net.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_buffer::StageSink;
use sc_buffer::tree::{BufStage, Load, RootStage, StageTree, TreeEval, TreeSink, evaluate};
use sc_buffer::vg::{Extra, Node, Out, Recover, Shape, Solution, Source, Vg};
use sc_buffer::{BufferCell, BuildKnobs, Src, StageModel, Term};
use sc_core::geom::Point;
use sc_core::id::{InstId, LibCellId, ModuleId, NetId, PinId, PortId};
use sc_db::InstOrigin;
use sc_steiner::Lut;

use crate::codes::REBUFFER_DISAGREE;
use crate::isolate::{Isolation, expand, isolate};
use crate::plan::{BufferPlan, NetRef, NewBuffer, PinMove, PortMove};
use crate::remove::{self, Guard, RemovePlan, Scope};
use crate::segment::Hier;

/// A sink of a stage of a walked tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SinkRef {
    /// The leaf `Walk::leaves[k]`.
    Leaf(u32),
    /// The input of the buffer `Walk::bufs[j]`.
    Buf(u32),
}

/// The tree of buffers below a root net: stage 0 is the root net, stage `j + 1` the net
/// driven by `bufs[j]`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Walk {
    /// The member buffers in the order of discovery (depth first, pin ID order); ascending
    /// instance IDs are [`Walk::insts`].
    pub bufs: Vec<InstId>,
    /// The input pin of each buffer.
    pub bufs_in: Vec<PinId>,
    /// The output pin of each buffer.
    pub bufs_out: Vec<PinId>,
    /// The nets of the stages: the root net, then the output net of each buffer.
    pub nets: Vec<NetId>,
    /// The sinks of each stage, in pin ID order.
    pub stages: Vec<Vec<SinkRef>>,
    /// The leaf pins: the pins on the nets of the tree that are not inputs of member buffers.
    pub leaves: Vec<PinId>,
}

impl Walk {
    /// The member buffers, ascending: the buffers a strip of the tree takes out.
    #[must_use]
    pub fn insts(&self) -> Vec<InstId> {
        let mut v = self.bufs.clone();
        v.sort_unstable();
        v
    }

    /// The number of leaves under each stage, in the order of the stages.
    #[must_use]
    pub fn leaves_below(&self) -> Vec<u32> {
        let mut n = vec![0_u32; self.stages.len()];
        // A stage's buffers come after it in discovery order (a child stage is made when its
        // input pin is met in the parent), so the reverse order sums children first.
        for s in (0..self.stages.len()).rev() {
            for k in &self.stages[s] {
                n[s] += match *k {
                    SinkRef::Leaf(_) => 1,
                    SinkRef::Buf(j) => n[j as usize + 1],
                };
            }
        }
        n
    }

    /// The buffers nearest the root among those with at most `limit` leaves below them: the
    /// roots of their own when the whole tree has more than `limit` leaves. They never overlap,
    /// since none lies below another.
    #[must_use]
    pub fn small_subtrees(&self, limit: u32) -> Vec<usize> {
        let below = self.leaves_below();
        let mut out = Vec::new();
        let mut stack: Vec<usize> = vec![0];
        while let Some(s) = stack.pop() {
            for k in self.stages[s].iter().rev() {
                if let SinkRef::Buf(j) = *k {
                    if below[j as usize + 1] <= limit {
                        out.push(j as usize);
                    } else {
                        stack.push(j as usize + 1);
                    }
                }
            }
        }
        out.sort_unstable();
        out
    }
}

/// The tree below `root_net`: its sinks in pin ID order; the input pin of a buffer of `members`
/// (ascending, [`remove::tree_members`]) is not a leaf but the start of a stage on the net that
/// buffer drives. A pin that does not load its net (a driver) is not a sink.
#[must_use]
#[allow(
    clippy::many_single_char_names,
    reason = "d the design, w the walk, p a pin, n a net, s a stage"
)]
pub fn walk(hier: &Hier<'_>, members: &[InstId], root_net: NetId) -> Walk {
    let d = hier.design;
    let mut w = Walk {
        nets: vec![root_net],
        stages: vec![Vec::new()],
        ..Walk::default()
    };
    let mut seen: BTreeSet<NetId> = BTreeSet::from([root_net]);
    let mut s = 0;
    // Stages in creation order: the loop visits each once; a child stage is appended.
    while s < w.nets.len() {
        let net = w.nets[s];
        for &p in hier.pins_of(net) {
            if hier.pin_drives(d, p) != Some(false) {
                continue;
            }
            let inst = *d.pins.inst.get(p.raw());
            let member = members.binary_search(&inst).is_ok();
            let io = member
                .then(|| remove::member_pins(d, hier.libs, inst))
                .flatten();
            let out_net = io
                .and_then(|(a, z)| (a == p).then_some(z))
                .and_then(|z| (*d.pins.net.get(z.raw())).map(|n| (z, n)));
            match (io, out_net) {
                (Some((a, _)), Some((z, n))) if a == p && seen.insert(n) => {
                    let j = u32::try_from(w.bufs.len()).unwrap_or(u32::MAX);
                    w.bufs.push(inst);
                    w.bufs_in.push(p);
                    w.bufs_out.push(z);
                    w.nets.push(n);
                    w.stages.push(Vec::new());
                    w.stages[s].push(SinkRef::Buf(j));
                }
                _ => {
                    let k = u32::try_from(w.leaves.len()).unwrap_or(u32::MAX);
                    w.leaves.push(p);
                    w.stages[s].push(SinkRef::Leaf(k));
                }
            }
        }
        s += 1;
    }
    w
}

/// Everything the plan of one root reads.
pub struct Case<'a> {
    /// The net of the root: the net the leaves return to when the old buffers are stripped.
    pub root_net: NetId,
    /// The driver pin, or the first pin of the net for a port; names the root in messages.
    pub root_pin: PinId,
    /// The module the nets and buffers of the tree live in.
    pub module: ModuleId,
    /// The buffers of the old tree, ascending: the strip takes exactly these out.
    pub tree_insts: Vec<InstId>,
    /// The leaves of the tree: `Src::Pin` terminals, and `Src::Port` for an output port of the
    /// top module, at their places with the required time `q_ps` in the frame of the root's
    /// arrival (the required time minus the arrival).
    pub leaves: Vec<Term>,
    /// Where the output pin of the driver is.
    pub entry: Point,
    /// The driver as the dynamic program reads it.
    pub source: Source,
    /// The stage of the driver as [`sc_buffer::tree::evaluate`] reads it, with no sinks.
    pub root: RootStage,
    /// The old tree as a tree of stages.
    pub old: StageTree,
    /// The slack in ps the timer gives the root pin, the smallest over its tags and edges.
    pub slack_old: f64,
    /// The buffers the dynamic program may use, each with `width_sites` as its cost.
    pub buffers: &'a [BufferCell],
    /// The knobs of the builder, with `full` set and the candidate step.
    pub knobs: BuildKnobs,
    /// The stage model.
    pub model: &'a dyn StageModel,
    /// The input slew in ps at which the dynamic program times a buffer: the target slew of the
    /// buffer list (`sc_buffer::choose::target_slew`).
    pub in_slew_ps: Option<f64>,
    /// Whether a root above `dp_sinks` leaves is planned by the isolation of its critical sinks
    /// (`opt.rebuffer.isolate`).
    pub isolate: bool,
    /// The fault `rebuffer.always_new`, read once on the caller: the old tree never competes.
    pub always_new: bool,
    /// The limits of the sinks of the root stage of [`Case::old`], in its order.
    pub old_limits: Vec<SinkLimit>,
    /// The driver cells to choose from with the tree, `None` for a root that keeps its cell (a
    /// port, a marked driver, a cell with no other size).
    pub sizing: Option<Sizing>,
    /// The area bound per gain in ps per site (`opt.rebuffer.area_bound` times the unit delay
    /// over the unit width): a tree wider than the old one competes only when it gains at least
    /// this much required time per site it adds. 0 sets no bound.
    pub per_site_ps: f64,
    /// The output port of the top that has the name of the root net, with the driver pin of the
    /// root: a port keeps the net of its name (a net written under the name of a port it is not
    /// on would be the port's signal in the text), so when that port ends behind a buffer, the
    /// buffer takes the root net and the driver and the loads that stay with it move to the new
    /// net of that buffer (`lower`).
    pub keep_port: Option<(PortId, PinId)>,
}

/// What a sink of the stage of the driver demands of the driver cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SinkLimit {
    /// The transition limit of the pin in ps (`f64::INFINITY` for none).
    pub max_trans: f64,
    /// The `fanout_load` of the pin.
    pub fanout: f64,
}

/// A cell that may stand for the driver of a root.
#[derive(Clone, Debug, PartialEq)]
pub struct SizeCell {
    /// The cell.
    pub cell: LibCellId,
    /// Its output pin: the pin of the driver's output pin by name.
    pub out_pin: u16,
    /// Where its output pin is when it stands for the driver at the place of the driver.
    pub out_at: Point,
    /// Its area less that of the current cell, in placement sites (fractional: the width of a
    /// cell is not asked to be whole).
    pub d_sites: f64,
    /// The capacitance limit of the output pin in fF (`f64::INFINITY` for none).
    pub max_cap_ff: f64,
    /// The fanout limit in `fanout_load` units.
    pub max_fanout: f64,
    /// The transition limit of the output pin in ps.
    pub max_trans_ps: f64,
    /// The capacitance in fF of the pin of the path (by name) on this cell; NaN for no such pin.
    pub from_cap_ff: f64,
}

/// The stage in front of the driver, on the path pin: what a larger input capacitance slows.
#[derive(Clone, Debug, PartialEq)]
pub struct Front {
    /// The net in front, an index of the timer's nets: two resizes that grow the input of a
    /// cell on one net in front are one level's siblings.
    pub net: u32,
    /// The capacitance of the path pin on the current cell in fF.
    pub from_cap_ff: f64,
    /// The drive resistance of the cell in front in ps per fF.
    pub r_prev: f64,
    /// The stored slacks in ps of the other loads of the net in front.
    pub sides: Vec<f64>,
}

/// The choice of the driver cell with the tree (`sizeDriverWithTree` of the published
/// resizer): the cells in order of area, the current one left out.
#[derive(Clone, Debug, PartialEq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each test fault"
)]
pub struct Sizing {
    /// The driver instance.
    pub inst: InstId,
    /// The other cells that fit, ascending by area (stable on the order of the list).
    pub cells: Vec<SizeCell>,
    /// The stage in front, `None` when the driver has no path pin (a register) or the net in
    /// front has no driving cell.
    pub front: Option<Front>,
    /// The fault `rebuffer.driver_max_slack`.
    pub max_slack: bool,
    /// The fault `rebuffer.no_upstream_charge`.
    pub no_charge: bool,
    /// The fault `rebuffer.side_loads_ignored`.
    pub side_ignored: bool,
    /// The fault `rebuffer.no_cheapest`.
    pub no_cheapest: bool,
    /// The fault `rebuffer.base_slack_ignored`.
    pub base_slack_ignored: bool,
}

/// What the strip of a tree reads from the design.
pub struct Strip<'a> {
    /// The hierarchy index bound to the design the strip is made on.
    pub hier: &'a Hier<'a>,
    /// [`remove::routed_nets`] of the design.
    pub routed: &'a BTreeSet<NetId>,
    /// The keep set of the removal of every buffer.
    pub guard: &'a Guard,
}

/// The tree that is kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    /// The old tree: nothing changes.
    Old,
    /// The tree of the timing pass.
    Best,
    /// The tree of the recovery pass.
    Rec,
    /// The tree of least width with the required time of no floor, offered with the driver cells.
    Cheapest,
}

/// The plan of one root.
#[derive(Clone, Debug)]
pub struct NetPlan {
    /// The net of the root.
    pub root_net: NetId,
    /// The root pin.
    pub root_pin: PinId,
    /// The tree kept.
    pub pick: Pick,
    /// The strip of the old buffers; empty when the old tree is kept.
    pub strip: RemovePlan,
    /// The new buffers and pin moves; empty when the old tree is kept.
    pub build: BufferPlan,
    /// The old tree by the model.
    pub old: TreeEval,
    /// The tree of the timing pass, `None` when the dynamic program found no solution.
    pub best: Option<TreeEval>,
    /// The required time at the driver input that the dynamic program gives the tree of the
    /// timing pass (its score), `None` without one: [`NetPlan::best`] is the same tree judged by
    /// `sc_buffer::tree::evaluate`.
    pub dp_q: Option<f64>,
    /// The tree of the recovery pass, `None` when it found none.
    pub rec: Option<TreeEval>,
    /// The tree of least width, `None` when it was not made.
    pub cheapest: Option<TreeEval>,
    /// The cell the driver gets, `None` when it keeps its own.
    pub driver: Option<LibCellId>,
    /// The net in front of the driver and the delay in ps its larger input pin adds to it, for
    /// the driver cell of [`NetPlan::driver`] (zero or negative for a cell that does not grow).
    pub front_growth: Option<(u32, f64)>,
    /// The slack of the root with the tree of the timing pass, in the slack frame.
    pub slack_best: f64,
    /// The relaxation in ps.
    pub relax: f64,
    /// The floor in the model of the dynamic program computed for the recovery pass, `None` when
    /// the timing pass gave no tree.
    pub dp_floor: Option<f64>,
    /// The work units of the dynamic programs.
    pub work: u64,
    /// The candidate positions of the dynamic programs.
    pub candidates: u64,
    /// The number of buffers the old tree has.
    pub old_buffers: usize,
    /// The recovery pass gave up at [`RECOVER_WORK_CAP`], or did not run because the timing pass
    /// had spent [`RECOVER_SKIP_WORK`]: the timing tree or the old tree is kept.
    pub capped: bool,
    /// The area bound per gain ([`Case::per_site_ps`]) changed the pick: without it another
    /// tree would have been kept.
    pub bounded: bool,
}

/// The relaxation: a quarter of a positive slack plus 1 % of the delay of the driver stage and
/// of the path to the most critical leaf, after the `OpenROAD` resizer. Never negative.
#[must_use]
pub fn relax(slack: f64, d_drv_ps: f64, crit_ps: f64) -> f64 {
    slack.max(0.0) / 4.0 + 0.01 * (d_drv_ps + crit_ps)
}

/// The faster of the old tree and the timing tree: the tree the relaxation and the floor of the
/// keep rule are measured from. The timing tree is the faster one unless the program solved a
/// reduced problem (`crate::isolate`) or its model and the evaluation disagree; then the floor
/// is the old tree's, so no tree that is slower than the old one by more than the relaxation is
/// kept for its width.
#[must_use]
pub fn reference<'a>(old: &'a TreeEval, best: &'a TreeEval) -> &'a TreeEval {
    if old.q_root > best.q_root { old } else { best }
}

/// The keep rule: among old, best and rec (when it exists) those with a required time at or
/// above the floor `reference(old, best).q_root - relax` compete; the least width in sites wins,
/// ties go to the larger required time, then to the order old, best, rec. All comparisons are
/// exact.
#[must_use]
pub fn choose(old: &TreeEval, best: &TreeEval, rec: Option<&TreeEval>, relax: f64) -> Pick {
    choose_with(old, best, rec, relax, false, 0.0)
}

/// Whether a new tree pays for its width: a tree no wider than the old one always does, a
/// wider one when it gains at least `per_site_ps` of required time at the root per site it
/// adds. 0 sets no bound. The trade of delay gained per area added is the sensitivity of
/// \[@fishburn85\]; the bound on it is ours.
#[must_use]
pub fn pays(old: &TreeEval, new: &TreeEval, per_site_ps: f64) -> bool {
    if per_site_ps <= 0.0 || new.area_sites <= old.area_sites {
        return true;
    }
    #[allow(clippy::cast_precision_loss, reason = "a width in sites")]
    let added = (new.area_sites - old.area_sites) as f64;
    new.q_root - old.q_root >= per_site_ps * added
}

/// The reference of the floor under the area bound `per_site_ps`: [`reference()`] when the
/// timing tree pays for its width ([`pays`]), else the old tree, so a tree the bound leaves out
/// does not set the floor of the others.
#[must_use]
pub fn paying_reference<'a>(
    old: &'a TreeEval,
    best: &'a TreeEval,
    per_site_ps: f64,
) -> &'a TreeEval {
    if pays(old, best, per_site_ps) {
        reference(old, best)
    } else {
        old
    }
}

/// [`choose`], with the old tree left out of the competition when `drop_old` is set (the fault
/// `rebuffer.always_new`), and the area bound per gain `per_site_ps` ([`pays`]): a new tree
/// that does not pay for its width does not compete, and when no tree is left the old one is
/// kept, whatever its required time.
#[must_use]
pub fn choose_with(
    old: &TreeEval,
    best: &TreeEval,
    rec: Option<&TreeEval>,
    relax: f64,
    drop_old: bool,
    per_site_ps: f64,
) -> Pick {
    let floor = paying_reference(old, best, per_site_ps).q_root - relax;
    let mut all = vec![(Pick::Old, old), (Pick::Best, best)];
    if let Some(r) = rec {
        all.push((Pick::Rec, r));
    }
    let mut win: Option<(Pick, &TreeEval)> = None;
    for (p, e) in all {
        if p == Pick::Old && drop_old {
            continue;
        }
        if p != Pick::Old && !pays(old, e, per_site_ps) {
            continue;
        }
        if e.q_root.total_cmp(&floor).is_lt() {
            continue;
        }
        let better = win.is_none_or(|(_, w)| {
            e.area_sites
                .cmp(&w.area_sites)
                .then(w.q_root.total_cmp(&e.q_root))
                .is_lt()
        });
        if better {
            win = Some((p, e));
        }
    }
    // Without a bound the reference meets the floor, so a winner exists; with one, no tree
    // left keeps the old one.
    match win {
        Some((p, _)) => p,
        None if per_site_ps > 0.0 && !drop_old => Pick::Old,
        None => Pick::Best,
    }
}

/// The strip of the old buffers of `case` by the removal planner.
///
/// # Errors
/// `OPT0100` when the planner keeps the tree or a buffer of it.
fn strip_of(case: &Case<'_>, strip: &Strip<'_>) -> Result<RemovePlan, Diagnostic> {
    if case.tree_insts.is_empty() {
        return Ok(RemovePlan::default());
    }
    let disagree = |why: String| {
        Diagnostic::new(
            REBUFFER_DISAGREE,
            format!(
                "root pin {}: the removal planner does not take out the tree: {why}",
                case.root_pin
            ),
        )
    };
    let g = remove::group_with(
        strip.hier,
        &case.tree_insts,
        strip.routed,
        Scope::All(strip.guard),
        InstOrigin::Repair,
    );
    if g.trees() != 1 {
        return Err(disagree(format!(
            "{} trees for the buffers of one",
            g.trees()
        )));
    }
    let first = g.tree(0);
    let plan = g.finish(vec![first]);
    if let Some(k) = plan.kept.first() {
        return Err(disagree(k.why.text().to_owned()));
    }
    match plan.trees.as_slice() {
        [t] if t.insts == case.tree_insts => Ok(plan),
        _ => Err(disagree(
            "the buffers it takes out are not the tree's".to_owned(),
        )),
    }
}

/// The port `port` of the root net `root` moves to the new net `k` of a buffer: the buffer takes
/// the root net instead, so `port` stays on the net of its name, and what stayed on the root net
/// (the driver pin `driver`, the pins `stay_pins`, the ports `stay_ports` and the inputs of the
/// first buffers) goes to the new net. Without such a move the plan is left as it is.
fn swap_root_net(
    plan: &mut BufferPlan,
    root: NetId,
    port: PortId,
    driver: PinId,
    stay_pins: &[PinId],
    stay_ports: &[PortId],
) {
    let Some(at) = plan.port_moves.iter().position(|m| m.port == port) else {
        return;
    };
    let NetRef::New(k) = plan.port_moves.remove(at).to else {
        return;
    };
    let (old, new) = (NetRef::Existing(root), NetRef::New(k));
    let flip = |r: NetRef| {
        if r == new {
            old
        } else if r == old {
            new
        } else {
            r
        }
    };
    for b in &mut plan.buffers {
        b.input = flip(b.input);
        b.output = flip(b.output);
    }
    // What was behind the buffer is on the root net now: no move.
    plan.moves.retain_mut(|m| {
        m.to = flip(m.to);
        m.to != old
    });
    plan.port_moves.retain_mut(|m| {
        m.to = flip(m.to);
        m.to != old
    });
    plan.moves.push(PinMove {
        pin: driver,
        to: new,
    });
    for &pin in stay_pins {
        plan.moves.push(PinMove { pin, to: new });
    }
    for &q in stay_ports {
        if q != port {
            plan.port_moves.push(PortMove { port: q, to: new });
        }
    }
}

/// A solution of the dynamic program as the edit that builds it and as a tree of stages. The
/// leaves that stay on the root net need no move; a buffer gets one new net, the same index as
/// the buffer.
fn lower(sol: &Solution, case: &Case<'_>) -> (BufferPlan, StageTree, Vec<SinkLimit>) {
    let mut plan = BufferPlan {
        net: Some(case.root_net),
        ..BufferPlan::default()
    };
    let mut bufs: Vec<BufStage> = Vec::new();
    let mut root_sinks: Vec<TreeSink> = Vec::new();
    let mut root_limits: Vec<SinkLimit> = Vec::new();
    // The pins and ports that stay on the root net.
    let mut stay_pins: Vec<PinId> = Vec::new();
    let mut stay_ports: Vec<PortId> = Vec::new();
    let mut stack: Vec<(u32, Option<u32>)> = vec![(sol.root, None)];
    while let Some((n, dest)) = stack.pop() {
        let mut put = |bufs: &mut Vec<BufStage>, s: TreeSink, lim: SinkLimit| match dest {
            None => {
                root_sinks.push(s);
                root_limits.push(lim);
            }
            Some(d) => bufs[d as usize].sinks.push(s),
        };
        match sol.arena[n as usize] {
            Node::Leaf(i) => {
                let t = &case.leaves[i as usize];
                put(
                    &mut bufs,
                    TreeSink {
                        at: t.at,
                        cap_ff: t.cap_ff,
                        load: Load::Leaf { q_ps: t.q_ps },
                    },
                    SinkLimit {
                        max_trans: t.max_trans,
                        fanout: t.fanout,
                    },
                );
                match (dest, t.src) {
                    (Some(d), Src::Pin(pin)) => plan.moves.push(PinMove {
                        pin,
                        to: NetRef::New(d),
                    }),
                    (Some(d), Src::Port(port)) => plan.port_moves.push(PortMove {
                        port,
                        to: NetRef::New(d),
                    }),
                    (None, Src::Pin(pin)) => stay_pins.push(pin),
                    (None, Src::Port(port)) => stay_ports.push(port),
                    _ => {}
                }
            }
            Node::Join(a, b) => {
                stack.push((b, dest));
                stack.push((a, dest));
            }
            Node::Buf { at, buf, child, .. } => {
                let cell = &case.buffers[buf as usize];
                let j = u32::try_from(bufs.len()).unwrap_or(u32::MAX);
                plan.nets.push(case.module);
                plan.buffers.push(NewBuffer {
                    module: case.module,
                    cell: cell.cell,
                    at,
                    input: match dest {
                        None => NetRef::Existing(case.root_net),
                        Some(d) => NetRef::New(d),
                    },
                    output: NetRef::New(j),
                });
                put(
                    &mut bufs,
                    TreeSink {
                        at: cell.in_at(at),
                        cap_ff: cell.in_cap_ff,
                        load: Load::Buf(j),
                    },
                    SinkLimit {
                        max_trans: cell.in_max_trans,
                        fanout: cell.in_fanout,
                    },
                );
                bufs.push(BufStage {
                    cell: cell.cell,
                    out_at: cell.out_at(at),
                    sites: cell.width_sites,
                    sinks: Vec::new(),
                });
                stack.push((child, Some(j)));
            }
        }
    }
    if let Some((port, driver)) = case.keep_port {
        swap_root_net(
            &mut plan,
            case.root_net,
            port,
            driver,
            &stay_pins,
            &stay_ports,
        );
    }
    let mut root = case.root.clone();
    root.sinks = root_sinks;
    (plan, StageTree { root, bufs }, root_limits)
}

/// The most work units of the area recovery of one net. A net past it keeps the tree of the
/// timing run (`Pick::Best`) or its old tree: the recovery sets grow with the product of the
/// subtree sets, and a tree of 40 to 60 leaves costs seconds of one thread. No published value:
/// a departure, with its measurement inputs and numbers on the design page ("Constants of the
/// recovery pass").
pub const RECOVER_WORK_CAP: u64 = 100_000;

/// The work of the timing pass above which the recovery does not run: its own work is two to ten
/// times that of the timing pass on the nets that matter, so past this it reaches
/// [`RECOVER_WORK_CAP`] and gives no tree after spending it. Ours, measured on ibex.full: of the
/// 857 roots whose timing pass is above it, 844 reach the cap and the 13 others spend 1.1 e6 of
/// the 2.6 e8 units of the step.
pub const RECOVER_SKIP_WORK: u64 = 15_000;

/// The resolution of the required time in the area recovery, as a share of the relaxation: a
/// solution is dropped when a kept one of no larger width and capacitance is at most this far
/// below it in required time. The recovery gives back up to `relax` of required time, so the
/// tolerance of one prune is a tenth of it, and the final tree is judged again by the exact
/// model of a tree (`choose`). A tolerance prune of the kind of the approximations of
/// \[@li05\] with a value of our own: a departure, with its measurement on the design page
/// ("Constants of the recovery pass").
pub const RECOVER_RES_SHARE: f64 = 0.1;

/// The resolution of the open capacitance in fF per ps of the resolution of the required time.
/// Ours, a departure measured on the design page ("Constants of the recovery pass"): it changes
/// the work by 1 % and nothing else.
pub const RECOVER_C_PER_PS: f64 = 0.1;

/// The least delay of the driver stage over any load a solution of `case` leaves on it: over the
/// smallest pin of the leaves and the buffers (`Recover::drv_min_ps`). 0 without a driver cell,
/// and 0 for a port, whose stage is the delay its driving cell adds for the load of the port.
fn driver_delay_min(case: &Case<'_>) -> Result<f64, Diagnostic> {
    match case.source {
        Source::Driver(d) => Recover::drv_min_of(
            case.model,
            &d,
            case.entry,
            case.buffers
                .iter()
                .map(|b| b.in_cap_ff)
                .chain(case.leaves.iter().map(|t| t.cap_ff))
                .fold(f64::INFINITY, f64::min),
        ),
        Source::Port(..) | Source::Stage => Ok(0.0),
    }
}

/// The width bound of the recovery pass in sites: `timing_sites`, the width of the tree of the
/// timing pass, and the width of the old tree too when the old tree meets the floor of
/// [`choose`]. A tree the recovery finds above the old tree's width loses to the old tree in
/// [`choose`] (the least width wins), so the bound does not change which tree is kept; it stops
/// the search for what cannot win.
#[must_use]
pub fn recover_bound(timing_sites: u64, old: &TreeEval, best: &TreeEval, relax: f64) -> u64 {
    if old
        .q_root
        .total_cmp(&(reference(old, best).q_root - relax))
        .is_ge()
    {
        timing_sites.min(old.area_sites)
    } else {
        timing_sites
    }
}

/// The plan of the root of `case`: see the module documentation.
///
/// # Errors
/// What the stage model reports; `STN0001` for the FLUTE tables; `OPT0100` when the planner
/// does not take out the tree.
pub fn plan_net(case: &Case<'_>, strip: &Strip<'_>) -> Result<NetPlan, Diagnostic> {
    plan_net_with(case, strip, RECOVER_SKIP_WORK)
}

impl NetPlan {
    /// Takes the cell and the tree that [`choose_driver`] picked, if it picked any.
    fn take_driver(&mut self, case: &Case<'_>, picked: Option<(LibCellId, Pick)>) {
        if let Some((cell, pick)) = picked {
            self.driver = Some(cell);
            self.pick = pick;
            self.front_growth = front_growth(case, cell);
        }
    }

    /// The plan with no edit: the old tree and the cell the driver has.
    pub fn keep_old(&mut self) {
        self.pick = Pick::Old;
        self.driver = None;
        self.front_growth = None;
        self.strip = RemovePlan::default();
        self.build = BufferPlan::default();
    }

    /// The plan that keeps the old tree of `case`, evaluated as `old`: nothing planned yet.
    fn keep(case: &Case<'_>, old: TreeEval) -> NetPlan {
        NetPlan {
            root_net: case.root_net,
            root_pin: case.root_pin,
            pick: Pick::Old,
            strip: RemovePlan::default(),
            build: BufferPlan::default(),
            old,
            best: None,
            dp_q: None,
            rec: None,
            cheapest: None,
            driver: None,
            front_growth: None,
            slack_best: case.slack_old,
            relax: 0.0,
            dp_floor: None,
            work: 0,
            candidates: 0,
            old_buffers: case.tree_insts.len(),
            capped: false,
            bounded: false,
        }
    }
}

/// [`plan_net`] with the work of the timing pass above which the recovery does not run
/// (`RECOVER_SKIP_WORK`) given, for tests.
///
/// # Errors
/// As [`plan_net`].
pub fn plan_net_with(
    case: &Case<'_>,
    strip: &Strip<'_>,
    skip_work: u64,
) -> Result<NetPlan, Diagnostic> {
    let old = evaluate(case.model, &case.old)?;
    let mut plan = NetPlan::keep(case, old);
    // A net above `dp_sinks` leaves: the critical sinks and clusters of the others are the
    // terminals of the dynamic programs.
    let iso = if case.isolate { isolate(case)? } else { None };
    // The program does not take more than `dp_sinks` terminals (its work and memory grow with
    // them): a net above the limit without a reduced problem keeps its old tree.
    if iso.is_none() && case.leaves.len() > case.knobs.dp_sinks {
        return Ok(plan);
    }
    let terms: &[Term] = iso.as_ref().map_or(&case.leaves[..], |i| &i.terms[..]);
    let widen = |s: &Solution| -> Solution {
        iso.as_ref()
            .map_or_else(|| s.clone(), |i: &Isolation| expand(s, i))
    };
    let shape = Shape::new(case.entry, terms, &case.knobs, Lut::load()?);
    let vg = Vg {
        model: case.model,
        buffers: case.buffers,
        knobs: &case.knobs,
        prune_by_cost: true,
        in_slew_ps: case.in_slew_ps,
    };
    let extra = Extra::default();
    let timing = vg.solve(case.source, &shape, terms, &extra)?;
    plan.work += timing.work;
    plan.candidates += timing.candidates;
    let Some(sol_best) = timing.sol else {
        return Ok(plan);
    };
    let (best_plan, best_tree, best_lim, best) = built(&widen(&sol_best), case)?;
    plan.dp_q = Some(sol_best.q);
    plan.slack_best = case.slack_old + best.q_root - old.q_root;
    // The relaxation and the floor are measured from the faster of the old and the timing tree.
    let top = *reference(&old, &best);
    plan.relax = relax(
        case.slack_old + top.q_root - old.q_root,
        top.d_drv_ps,
        top.crit_ps,
    );
    plan.best = Some(best);
    // The floor is in the model of the program, raised by what the old tree has over the best.
    let floor = sol_best.q + (top.q_root - best.q_root) - plan.relax;
    plan.dp_floor = Some(floor);
    let rec_in = recover_in(case, &sol_best, (&old, &best), plan.relax, floor)?;
    let skipped = timing.work >= skip_work;
    // A floor above the timing tree of the program has no solution: the recovery cannot win.
    let futile = floor > sol_best.q;
    let recovered = if skipped || futile {
        Out::default()
    } else {
        vg.solve_recover(case.source, &shape, terms, &extra, &rec_in)?
    };
    plan.work += recovered.work;
    plan.capped = skipped || (recovered.sol.is_none() && recovered.work > RECOVER_WORK_CAP);
    plan.candidates += recovered.candidates;
    let rec = match recovered.sol {
        Some(sol) => Some(built(&widen(&sol), case)?),
        None => None,
    };
    plan.rec = rec.as_ref().map(|r| r.3);
    (plan.pick, plan.bounded) = pick_bounded(&old, &best, plan.rec.as_ref(), plan.relax, case);
    // The driver cell is chosen with the tree among the old, timing, recovery and least trees.
    let mut pick_driver: Option<(LibCellId, Pick)> = None;
    let mut cheap: Option<Built> = None;
    if let Some(sz) = case.sizing.as_ref().filter(|z| !z.cells.is_empty()) {
        let base_sites = match plan.pick {
            Pick::Old | Pick::Cheapest => old.area_sites,
            Pick::Best => best.area_sites,
            Pick::Rec => plan.rec.map_or(best.area_sites, |r| r.area_sites),
        };
        if base_sites > 0 && !skipped && !sz.no_cheapest {
            let all_in = Recover {
                floor: CHEAPEST_FLOOR,
                ..rec_in
            };
            let found = vg.solve_recover(case.source, &shape, terms, &extra, &all_in)?;
            plan.work += found.work;
            plan.candidates += found.candidates;
            if let Some(sol) = found.sol {
                let b = built(&widen(&sol), case)?;
                plan.cheapest = Some(b.3);
                cheap = Some(b);
            }
        }
        let trees = Trees {
            old,
            best: (&best_tree, &best_lim, best),
            rec: rec.as_ref(),
            cheap: cheap.as_ref(),
        };
        pick_driver = driver_pick(case, sz, &plan, &trees);
    }
    plan.take_driver(case, pick_driver);
    plan.build = match (plan.pick, rec, cheap) {
        (Pick::Old, _, _) | (Pick::Rec, None, _) | (Pick::Cheapest, _, None) => {
            BufferPlan::default()
        }
        (Pick::Best, _, _) => best_plan,
        (Pick::Rec, Some((p, ..)), _) | (Pick::Cheapest, _, Some((p, ..))) => p,
    };
    if plan.pick != Pick::Old {
        plan.strip = strip_of(case, strip)?;
    }
    Ok(plan)
}

/// The keep rule under the area bound of `case`, and whether the bound changed what it keeps.
fn pick_bounded(
    old: &TreeEval,
    best: &TreeEval,
    rec: Option<&TreeEval>,
    relax: f64,
    case: &Case<'_>,
) -> (Pick, bool) {
    let pick = choose_with(old, best, rec, relax, case.always_new, case.per_site_ps);
    let bounded =
        case.per_site_ps > 0.0 && pick != choose_with(old, best, rec, relax, case.always_new, 0.0);
    (pick, bounded)
}

/// A solution lowered to its edit and stages, and evaluated.
fn built(sol: &Solution, case: &Case<'_>) -> Result<Built, Diagnostic> {
    let (plan, tree, limits) = lower(sol, case);
    let eval = evaluate(case.model, &tree)?;
    Ok((plan, tree, limits, eval))
}

/// The input of the recovery pass at `floor`: the width bound is that of the timing tree `sol_best`
/// (and of the old tree when it meets the floor), `trees` is the old tree and the timing tree.
fn recover_in(
    case: &Case<'_>,
    sol_best: &Solution,
    trees: (&TreeEval, &TreeEval),
    relax: f64,
    floor: f64,
) -> Result<Recover, Diagnostic> {
    Ok(Recover {
        floor,
        // A port stage has the slope of its drive, not of the driving cell: no bound.
        r_min: match case.source {
            Source::Driver(d) => Recover::r_min_of(case.model, d.cell, case.buffers),
            Source::Port(..) | Source::Stage => None,
        },
        quadratic: false,
        work_cap: Some(RECOVER_WORK_CAP),
        product_join: false,
        drv_min_ps: driver_delay_min(case)?,
        max_sites: Some(recover_bound(
            sol_best
                .buffers()
                .iter()
                .map(|&(_, b)| u64::from(case.buffers[b as usize].width_sites))
                .sum(),
            trees.0,
            trees.1,
            relax,
        )),
        q_res_ps: relax * RECOVER_RES_SHARE,
        c_res_ff: relax * RECOVER_RES_SHARE * RECOVER_C_PER_PS,
    })
}

/// The net in front of the driver and the delay in ps that the input pin of `cell` adds to it.
fn front_growth(case: &Case<'_>, cell: LibCellId) -> Option<(u32, f64)> {
    let sz = case.sizing.as_ref()?;
    let f = sz.front.as_ref()?;
    let c = sz.cells.iter().find(|c| c.cell == cell)?;
    Some((f.net, f.r_prev * (c.from_cap_ff - f.from_cap_ff)))
}

/// A tree as the plan of a root keeps it: its edit, its stages, the limits of the sinks of its
/// root stage and its evaluation.
type Built = (BufferPlan, StageTree, Vec<SinkLimit>, TreeEval);

/// The trees that compete for the driver cell.
struct Trees<'a> {
    old: TreeEval,
    best: (&'a StageTree, &'a [SinkLimit], TreeEval),
    rec: Option<&'a Built>,
    cheap: Option<&'a Built>,
}

/// The cell and the tree [`choose_driver`] picks among `trees` for the root of `case`, `None` when
/// the driver keeps its cell. The target is the floor of the keep rule in the slack frame.
fn driver_pick(
    case: &Case<'_>,
    sz: &Sizing,
    plan: &NetPlan,
    trees: &Trees<'_>,
) -> Option<(LibCellId, Pick)> {
    let mut offers: Vec<Offer<'_>> = Vec::new();
    for (pick, b) in [(Pick::Cheapest, trees.cheap), (Pick::Rec, trees.rec)] {
        if let Some((_, t, l, e)) = b {
            offers.push(Offer {
                pick,
                tree: t.clone(),
                limits: l,
                eval: *e,
            });
        }
    }
    let (bt, bl, be) = trees.best;
    offers.push(Offer {
        pick: Pick::Best,
        tree: bt.clone(),
        limits: bl,
        eval: be,
    });
    if !case.always_new {
        offers.push(Offer {
            pick: Pick::Old,
            tree: case.old.clone(),
            limits: &case.old_limits,
            eval: trees.old,
        });
    }
    // The area bound holds for the driver choice too: a tree that does not pay for its width is
    // not offered, and the target comes from the trees that pay.
    offers.retain(|o| o.pick == Pick::Old || pays(&trees.old, &o.eval, case.per_site_ps));
    let old_q = trees.old.q_root;
    let floor = paying_reference(&trees.old, &be, case.per_site_ps).q_root;
    let target = case.slack_old + (floor - plan.relax) - old_q;
    choose_driver(case, sz, &mut offers, plan.pick, target, old_q)
}

/// The floor of the tree of least width, in ps: below every required time, so the recovery gives
/// the least width that meets the limits at any speed (`recoverArea` with `-INF` as the target).
const CHEAPEST_FLOOR: f64 = -1.0e12;

/// The least slack gain in ps that makes a driver cell of the same area worth a resize (the
/// equal-area gain of the published resizer, 1 ps), which costs an update of the stage in front.
const EQUAL_AREA_MIN_GAIN_PS: f64 = 1.0;

/// A tree of the competition for the driver cell.
struct Offer<'a> {
    pick: Pick,
    tree: StageTree,
    limits: &'a [SinkLimit],
    eval: TreeEval,
}

/// The slack of the root in the slack frame with `offer` driven by `cell`, `None` when the cell
/// breaks a limit with it (`slackWithDriverCell`): the tree is timed with the driver cell by
/// the stage model, the capacitance, fanout and transition limits of the new output pin and the
/// limits of the sinks of the stage must hold, and the larger input capacitance of the path
/// pin is charged to the stage in front (its drive resistance times the change).
fn slack_with(
    case: &Case<'_>,
    sz: &Sizing,
    offer: &mut Offer<'_>,
    cell: &SizeCell,
    old_q: f64,
) -> Option<f64> {
    let was = (
        offer.tree.root.cell,
        offer.tree.root.out_pin,
        offer.tree.root.at,
    );
    offer.tree.root.cell = cell.cell;
    offer.tree.root.out_pin = cell.out_pin;
    offer.tree.root.at = cell.out_at;
    let out = timed_with(case, offer.limits, &offer.tree, cell);
    (
        offer.tree.root.cell,
        offer.tree.root.out_pin,
        offer.tree.root.at,
    ) = was;
    let q = out?;
    let charge = match (&sz.front, sz.no_charge) {
        (Some(f), false) if cell.from_cap_ff.is_finite() => {
            f.r_prev * (cell.from_cap_ff - f.from_cap_ff)
        }
        _ => 0.0,
    };
    Some(case.slack_old + q - old_q - charge)
}

/// The required time at the driver input of `tree`, with its root cell already swapped to
/// `cell`, `None` when a limit of the cell or of a sink of the stage fails.
fn timed_with(
    case: &Case<'_>,
    limits: &[SinkLimit],
    tree: &StageTree,
    cell: &SizeCell,
) -> Option<f64> {
    let sinks: Vec<StageSink> = tree
        .root
        .sinks
        .iter()
        .map(|s| StageSink {
            at: s.at,
            cap_ff: s.cap_ff,
            pin: None,
        })
        .collect();
    let d = case
        .model
        .driver_stage_detail(
            cell.cell,
            cell.out_pin,
            tree.root.driver,
            tree.root.at,
            &sinks,
        )
        .ok()?;
    let worst = |v: &[f64]| {
        v.iter()
            .copied()
            .filter(|x| !x.is_nan())
            .fold(f64::NEG_INFINITY, f64::max)
    };
    if worst(&d.load_ff) > cell.max_cap_ff || worst(&d.out_slew_ps) > cell.max_trans_ps {
        return None;
    }
    if limits.iter().map(|l| l.fanout).sum::<f64>() > cell.max_fanout {
        return None;
    }
    for edge in &d.sink {
        for (w, l) in edge.iter().zip(limits) {
            if !w.slew_ps.is_nan() && w.slew_ps > l.max_trans {
                return None;
            }
        }
    }
    evaluate(case.model, tree).ok().map(|e| e.q_root)
}

/// Whether the other loads of the net in front stay above `limit` when the path pin of the
/// driver grows to the capacitance it has on `cell` (`upstreamSideLoadsOk`): a load whose stored
/// slack, less the added delay of the stage in front, falls below `limit` and below itself.
fn side_loads_ok(sz: &Sizing, cell: &SizeCell, limit: f64) -> bool {
    if sz.side_ignored {
        return true;
    }
    let Some(f) = &sz.front else {
        return true;
    };
    if !cell.from_cap_ff.is_finite() {
        return true;
    }
    let delta = f.r_prev * (cell.from_cap_ff - f.from_cap_ff);
    if delta <= 0.0 {
        return true;
    }
    f.sides.iter().all(|&s| {
        let after = s - delta;
        !(after < s && after < limit)
    })
}

/// The tree and the driver cell together (`chooseTreeAndDriver`): the pair of least area (the
/// tree width plus the area the cell adds) whose slack meets `target`; an equal area wins with
/// more slack by [`EQUAL_AREA_MIN_GAIN_PS`]. The current cell with the tree of `base` is the
/// pair to beat (the keep rule of [`choose`] has chosen it); the cells follow in order of area,
/// and the search stops where even the narrowest tree cannot match the best area. A cell
/// that would win must keep the other loads in front above `target` ([`side_loads_ok`]).
/// `None` when the driver keeps its cell.
#[allow(
    clippy::cast_precision_loss,
    reason = "widths in sites are far below 2^52"
)]
fn choose_driver(
    case: &Case<'_>,
    sz: &Sizing,
    offers: &mut [Offer<'_>],
    base: Pick,
    target: f64,
    old_q: f64,
) -> Option<(LibCellId, Pick)> {
    const EPS: f64 = 1e-9;
    let b = offers.iter().find(|o| o.pick == base)?;
    let mut best_area = b.eval.area_sites as f64;
    let mut best_slack = case.slack_old + b.eval.q_root - old_q;
    // A new cell must keep the slack of the pair that the keep rule chose, not only the relaxed
    // target: the recovery of area does not give slack away through the driver.
    let target = if sz.base_slack_ignored {
        target
    } else {
        target.max(best_slack)
    };
    let min_area = offers
        .iter()
        .map(|o| o.eval.area_sites as f64)
        .fold(f64::INFINITY, f64::min);
    let mut won: Option<(LibCellId, Pick)> = None;
    for cell in &sz.cells {
        if !sz.max_slack && min_area + cell.d_sites > best_area + EPS {
            break;
        }
        let mut side: Option<bool> = None;
        for o in offers.iter_mut() {
            let area = o.eval.area_sites as f64 + cell.d_sites;
            if !sz.max_slack && area > best_area + EPS {
                continue;
            }
            let Some(slack) = slack_with(case, sz, o, cell, old_q) else {
                continue;
            };
            if slack < target {
                continue;
            }
            let wins = if sz.max_slack {
                slack > best_slack
            } else {
                area < best_area - EPS || slack > best_slack + EQUAL_AREA_MIN_GAIN_PS
            };
            if !wins {
                continue;
            }
            if !*side.get_or_insert_with(|| side_loads_ok(sz, cell, target)) {
                break;
            }
            best_area = area;
            best_slack = slack;
            won = Some((cell.cell, o.pick));
        }
    }
    won
}
