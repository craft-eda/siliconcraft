//! The recovery of `opt.repair_design`: inserted buffers that are no longer needed are taken
//! out again after the repair.
//!
//! A buffer is a candidate when the driver above it, given the buffer's loads, still meets
//! `opt.buffer.limit_share` of its limits by the stage estimate (computed per buffer in parallel). A pass takes, in instance
//! order, the candidates whose input net no other chosen candidate drives (siblings may share an
//! input net), takes them out in one transaction (`sc_opt::remove::apply_cells`: the nets they
//! drove stay with no pin until the end, where one commit deletes them all, since a deleted
//! net makes the timer number the flat nets again), syncs the timer and keeps
//! the edit when, for each of them, no watched net (the input net, and the nets the cells of
//! the loads of the input and output net drive) has a class above its limit by more than
//! before, and the worst late slack at the driver of the input net is not below
//! `min(before, 0)`. Otherwise it undoes
//! the edit (IDs come back with it) and tries again without the members that got worse. When a
//! wave takes nothing out, the candidates it left out (a chain) are the next wave; a wave that
//! takes something out ends the pass. Passes repeat until one takes nothing out: that last
//! pass tried every candidate on the design as it is left, so a second run takes nothing out.
//!
//! The decisions are serial by nature: each one reads the timing after the last. The work is the
//! candidates the estimate keeps. Inside a try the forward pass of the timer and the limits and
//! slews of the watched nets are parallel, per level and per net (the units are single nets, for
//! work stealing); the sync of the timer, the edit, the undo and one slack query per member are
//! serial. Per pass, the hierarchy index and the routed nets are built once (design-sized, as
//! each repair round). Memory: per pass the
//! hierarchy index, the candidates with their watched nets, and per try its removal plan.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, NetId};
use sc_db::{Design, LibSet, MasterRef, PlacementView, Snapshot};
use sc_kernel::{Ctx, try_map};
use sc_opt::{Hier, buffer_pins};
use sc_timing::drc::DrcReady;
use sc_timing::drc::{DrcIndex, NetKind, SinkLimit};
use sc_timing::{El, Rf, Rules, Scenario, Timer};
use schemars::JsonSchema;
use serde::Serialize;

use super::drc_view::Ready;
use super::remove::inserted;
use super::repair::RepairState;

/// What the recovery reads.
pub(super) struct RecoverIn<'a> {
    pub cfg: &'a Rules,
    /// The fanout limit of a driver with none from the constraints or the library.
    pub fallback: Option<f64>,
    /// `opt.buffer.limit_share`: the share of each limit the trees fill, which the estimate
    /// of a candidate keeps too, so the recovery does not take out what a tree just built.
    pub share: f64,
    /// The gain target (`opt.fanout_gain`, else `map.gain`): a driver that is an inserted
    /// buffer keeps a load of at most this times its input capacitance. A rule of the recovery
    /// alone; the trees size their clusters by it but choose a buffer by the limits.
    pub gain: f64,
}

/// What the recovery did.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
pub struct RecoveryOut {
    /// The passes, the last of which took nothing out.
    pub passes: u32,
    /// The inserted buffers at the start.
    pub inserted: u64,
    /// The candidates of the first pass.
    pub candidates: u64,
    /// The edits tried (each a set of buffers).
    pub tries: u64,
    /// The states of the timer measured: one at the start of each wave, for every try of the
    /// wave (an undo restores it), and one after each edit.
    pub measures: u64,
    /// The buffers taken out.
    pub removed: u64,
}

/// A buffer that may go.
#[derive(Clone, Debug)]
struct Cand {
    inst: InstId,
    input: NetId,
    output: NetId,
    /// The nets whose design rules the removal can change: the input net, which takes the
    /// loads, and the output nets of the cells of those loads, whose input slew changes.
    watch: Vec<NetId>,
}

/// The input and output net of buffer `b`, by its Liberty function.
#[allow(
    clippy::many_single_char_names,
    reason = "a and z are the input and output net, b the buffer, c its cell, d the design"
)]
pub(super) fn nets_of(d: &Design, libs: &LibSet, b: InstId) -> Option<(NetId, NetId)> {
    let MasterRef::LibCell(c) = *d.insts.master.get(b.raw()) else {
        return None;
    };
    let (input, output) = buffer_pins(libs.master(c))?;
    let (mut a, mut z) = (None, None);
    for p in d.pins_of(b) {
        let name = sc_core::names::NameLookup::name(d, *d.pins.port.get(p.raw()));
        if name == input {
            a = *d.pins.net.get(p.raw());
        } else if name == output {
            z = *d.pins.net.get(p.raw());
        }
    }
    Some((a?, z?))
}

/// The smallest transition limit of the sinks of `nl`.
fn sink_transition(sinks: &[SinkLimit]) -> f64 {
    sinks
        .iter()
        .filter_map(SinkLimit::min_transition)
        .fold(f64::INFINITY, f64::min)
}

/// Whether the driver above `b` meets `share` of its limits by the stage estimate with the
/// loads of `b` added to its own (the input pin of `b` stays counted, so the estimate is on the
/// safe side).
#[allow(clippy::too_many_arguments, reason = "the reads of one estimate")]
fn candidate(
    tm: DrcReady<'_>,
    ix: &DrcIndex<'_>,
    d: &Design,
    libs: &LibSet,
    at: &dyn PlacementView,
    fallback: Option<f64>,
    share: f64,
    gain: f64,
    b: InstId,
) -> Result<Option<Cand>, Diagnostic> {
    let Some((input, output)) = nets_of(d, libs, b) else {
        return Ok(None);
    };
    let (Some(fi), Some(fo)) = (tm.flat_net(input), tm.flat_net(output)) else {
        return Ok(None);
    };
    if tm.net_kind(fi) != NetKind::Data || tm.net_kind(fo) != NetKind::Data {
        return Ok(None);
    }
    let (Some(si), Some(so)) = (tm.net_stage(fi, at), tm.net_stage(fo, at)) else {
        return Ok(None);
    };
    // A port drives the input net: not a candidate.
    let Some((dpin, cell, out_pin)) = si.driver else {
        return Ok(None);
    };
    // A driver that is an inserted buffer keeps the gain rule of the recovery.
    let dinst = *d.pins.inst.get(dpin.raw());
    let gain_cap = if d.insts.origin_of(dinst) == sc_db::InstOrigin::Repair {
        gain * libs.master(cell).gain_cap_ff(out_pin)
    } else {
        f64::INFINITY
    };
    let (Some(li), Some(lo)) = (tm.net_limits(ix, fi), tm.net_limits(ix, fo)) else {
        return Ok(None);
    };
    let lim = tm.pin_limits(&li.driver_sdc, cell, out_pin);
    let cap_lim = lim
        .max_cap
        .map_or(f64::INFINITY, |m| share * m)
        .min(gain_cap);
    // The checks that need no wire first: the pins alone and the fanout load. They reject the
    // buffers of a wide level without a Steiner tree each.
    let fanout = si.fanout_load + so.fanout_load;
    let ok_fo = lim
        .max_fanout
        .or(fallback)
        .is_none_or(|m| fanout <= share * m);
    let pins: f64 = si.sinks.iter().chain(&so.sinks).map(|s| s.cap_ff).sum();
    if !ok_fo || pins > cap_lim {
        return Ok(None);
    }
    let mut sinks = si.sinks;
    sinks.extend(so.sinks);
    let lumped = !tm.has_wire_model();
    let place = si.at.unwrap_or(sc_core::geom::Point { x: 0, y: 0 });
    let est =
        tm.driver_stage_estimate(sc_timing::Scenario(0), cell, out_pin, place, &sinks, lumped)?;
    let ok_cap = est.load_ff <= cap_lim;
    let tmax = lim
        .max_transition
        .unwrap_or(f64::INFINITY)
        .min(sink_transition(&li.sinks))
        .min(sink_transition(&lo.sinks));
    let ok_tr = est.worst_slew_ps <= share * tmax;
    Ok((ok_cap && ok_tr).then_some(Cand {
        inst: b,
        input,
        output,
        watch: Vec::new(),
    }))
}

/// The nets `c` watches: its input net and the nets that the cells of the loads of its input
/// and output net drive (their input slew changes), ascending.
fn watch(hier: &Hier<'_>, c: &Cand) -> Vec<NetId> {
    let d = hier.design;
    let mut out = vec![c.input];
    let pins = hier.pins_of(c.input).iter().chain(hier.pins_of(c.output));
    for &p in pins {
        let inst = *d.pins.inst.get(p.raw());
        if inst == c.inst || hier.pin_drives(d, p) != Some(false) {
            continue;
        }
        for q in d.pins_of(inst) {
            if hier.pin_drives(d, q) == Some(true)
                && let Some(n) = *d.pins.net.get(q.raw())
            {
                out.push(n);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The worst excess over its limit per class (transition, capacitance, fanout; negative when
/// within, `-inf` without a limit) of each design net of `nets`, by the timer: the late slews
/// of the driver and the sinks against their limits, the load of the driver, and the fanout
/// load. A pin with no timed slew is not counted (the design-rule check of the command and of
/// `timing.drc` gives such pins the slew of a source no launch reaches). The cost is the pins
/// of the nets.
fn excess(
    tm: &mut Timer,
    job: &sc_kernel::Job,
    at: &dyn PlacementView,
    nets: &[NetId],
) -> Result<BTreeMap<NetId, [f64; 3]>, Diagnostic> {
    let guard = Ready::guard(tm, job)?;
    let tm = Ready::of(&guard);
    let ix = tm.drc_index();
    let found = try_map(nets, |_, &n| {
        net_excess(*tm, &ix, at, n).map(|e| e.map(|e| (n, e)))
    })?;
    Ok(found.into_iter().flatten().collect())
}

/// The excess of one net, see [`excess`]; `None` for a net the timer does not check. The view
/// reads the first scenario: the design-rule repair works on one scenario.
///
/// # Errors
/// The errors of the slew and the load of a pin; none is dropped.
fn net_excess(
    tm: DrcReady<'_>,
    ix: &DrcIndex<'_>,
    at: &dyn PlacementView,
    n: NetId,
) -> Result<Option<[f64; 3]>, Diagnostic> {
    let Some(f) = tm.flat_net(n) else {
        return Ok(None);
    };
    let Some(fo) = tm.net_stage(f, at).map(|s| s.fanout_load) else {
        return Ok(None);
    };
    let Some(nl) = tm.net_limits(ix, f) else {
        return Ok(None);
    };
    let mut e = [f64::NEG_INFINITY; 3];
    let sinks = nl.sinks.iter().map(|s| (s.vertex, s.transition));
    for (v, lim) in std::iter::once((nl.driver, nl.driver_transition)).chain(sinks) {
        let slew = tm.slew_ready(v, sc_timing::Scenario(0))?[El::Late.idx()];
        for rf in Rf::ALL {
            if let Some((l, _)) = lim[rf.idx()]
                && slew[rf.idx()].is_finite()
            {
                e[0] = e[0].max(slew[rf.idx()] - l);
            }
        }
    }
    if let (Some((l, _)), Some(load)) = (nl.cap, tm.driven_load(sc_timing::Scenario(0), nl.driver)?)
    {
        e[1] = load - l;
    }
    if let Some((l, _)) = nl.fanout {
        e[2] = fo - l;
    }
    Ok(Some(e))
}

/// The worst late slack at the driver of design net `n`; infinite without a constraint or a
/// driver.
fn driver_slack(tm: &mut Timer, n: NetId) -> Result<f64, Diagnostic> {
    let Some(v) = tm.flat_net(n).and_then(|f| tm.net_driver(f)) else {
        return Ok(f64::INFINITY);
    };
    Ok(tm
        .slack(v, Scenario::WORST, El::Late)?
        .map_or(f64::INFINITY, |s| s[0].min(s[1])))
}

/// What a try compares: the excess of each watched net and the slack at the driver of the
/// input net of each candidate.
type Measure = (BTreeMap<NetId, [f64; 3]>, BTreeMap<InstId, f64>);

/// The state of the timer for the checks of a try, on the latest snapshot `snap`.
fn measure(
    ctx: &mut Ctx,
    st: &mut RepairState,
    inp: &RecoverIn<'_>,
    snap: &Snapshot,
    cands: &[Cand],
    out: &mut RecoveryOut,
) -> Result<Measure, Diagnostic> {
    out.measures += 1;
    let at = sc_db::DesignPlacement::of(ctx.db.id(), snap);
    let sync = ctx.env.live.phase("sync");
    let (tm_view, _) = st.timers.placed(&ctx.db, &at, *inp.cfg, &ctx.env.job)?;
    let tm = tm_view.timer();
    drop(sync);
    let mut nets: Vec<NetId> = cands.iter().flat_map(|c| c.watch.iter().copied()).collect();
    nets.sort_unstable();
    nets.dedup();
    let watch = ctx.env.live.phase("watch");
    let e = excess(tm, &ctx.env.job, &at, &nets)?;
    drop(watch);
    let slack = ctx.env.live.phase("slack");
    let mut s = BTreeMap::new();
    for c in cands {
        s.insert(c.inst, driver_slack(tm, c.input)?);
    }
    drop(slack);
    Ok((e, s))
}

/// Whether a watched net got worse: a class above its limit and above its excess before.
fn worse(before: &BTreeMap<NetId, [f64; 3]>, after: &BTreeMap<NetId, [f64; 3]>, n: NetId) -> bool {
    let none = [f64::NEG_INFINITY; 3];
    let (b, a) = (
        before.get(&n).unwrap_or(&none),
        after.get(&n).unwrap_or(&none),
    );
    (0..3).any(|c| a[c] > 0.0 && a[c] > b[c])
}

/// Tries to take out `cands` (independent): takes them out together and keeps the edit when
/// no member got worse; else undoes it, drops the members that got worse and tries the rest
/// again, until an edit is kept or no member is left. Returns the buffers taken out. A dropped
/// member is not tried alone in this pass: it got worse with the others out, and the next pass
/// (after a kept edit) tries it again. The steps are a function of the design, so a second
/// run on the result makes the same tries and takes nothing out. `hier` is the index of the
/// design at the start of the pass, and it stays exact: a pass ends at its first kept edit, so
/// every try of a pass starts from the pass-start design, restored by `Db::undo` with the same
/// IDs. A change that lets a pass go on after a kept edit must build the index again. For the
/// same reason the state before the edit is measured once, for every member, and each try
/// compares with it: the timer after an undo equals a full update of the restored design bit
/// for bit, so a measure after the undo would read the same values.
#[allow(
    clippy::too_many_arguments,
    reason = "the state of the pass and the set"
)]
fn try_set(
    ctx: &mut Ctx,
    st: &mut RepairState,
    inp: &RecoverIn<'_>,
    hier: &Hier<'_>,
    routed: &BTreeSet<NetId>,
    cands: &[Cand],
    out: &mut RecoveryOut,
    dead: &mut Vec<NetId>,
) -> Result<u64, Diagnostic> {
    if cands.is_empty() {
        return Ok(0);
    }
    let mut set: Vec<Cand> = cands.to_vec();
    let snap = ctx.db.snapshot();
    let before = measure(ctx, st, inp, &snap, &set, out)?;
    drop(snap);
    loop {
        if set.is_empty() {
            return Ok(0);
        }
        match try_once(ctx, st, inp, hier, routed, &set, &before, out)? {
            Tried::Kept(took, nets) => {
                dead.extend(nets);
                return Ok(took);
            }
            Tried::Worse(bad) => set.retain(|c| !bad.contains(&c.inst)),
        }
    }
}

/// The outcome of one try.
enum Tried {
    /// The edit is kept; the buffers taken out and the nets they drove, left with no pin.
    Kept(u64, Vec<NetId>),
    /// The edit was undone; the members that got worse.
    Worse(BTreeSet<InstId>),
}

#[allow(
    clippy::too_many_arguments,
    reason = "the state of the pass and the set"
)]
fn try_once(
    ctx: &mut Ctx,
    st: &mut RepairState,
    inp: &RecoverIn<'_>,
    hier: &Hier<'_>,
    routed: &BTreeSet<NetId>,
    cands: &[Cand],
    before: &Measure,
    out: &mut RecoveryOut,
) -> Result<Tried, Diagnostic> {
    out.tries += 1;
    let (v0, s0) = before;
    let edit = ctx.env.live.phase("edit");
    let insts: Vec<InstId> = cands.iter().map(|c| c.inst).collect();
    let mut plan = sc_opt::remove::plan_routed(hier, &insts, routed);
    let marks = st.hier.known_marks();
    if !marks.is_empty() {
        let mut g = sc_opt::Guard::new(hier.design, &marks);
        plan.keep_dont_touch(&mut g);
        st.hier.blocked.merge(g.finish());
    }
    let took = plan.buffers();
    if took == 0 {
        return Ok(Tried::Worse(insts.into_iter().collect()));
    }
    let mut txn = ctx.db.begin();
    if let Err(e) = sc_opt::remove::apply_cells(&mut txn, &plan) {
        drop(txn);
        return Err(e);
    }
    if let Err(e) = super::verify_cells_edit(&ctx.env, hier, &txn, sc_opt::remove::Scope::Marked) {
        drop(txn);
        return Err(e);
    }
    // The regions that name a net of the removed buffers go in this commit: the nets are deleted
    // at the end of the recovery, and a failure in between must not leave a record that names a
    // net with no driver. An undo of the try brings the regions back with the buffers.
    txn.dissolve_regions_on_nets(&plan.nets());
    let notes = txn.commit("opt.repair_design recover").notes;
    st.commits += 1;
    drop(edit);
    let after = ctx.db.snapshot();
    let (v1, s1) = measure(ctx, st, inp, &after, cands, out)?;
    let removed: BTreeSet<InstId> = plan.trees.iter().flat_map(|t| t.insts.clone()).collect();
    // A member the plan kept is no candidate in this pass.
    let bad: BTreeSet<InstId> = cands
        .iter()
        .filter(|c| {
            let (b, a) = (s0[&c.inst], s1[&c.inst]);
            !removed.contains(&c.inst)
                || c.watch.iter().any(|&n| worse(v0, &v1, n))
                || a < b.min(0.0)
        })
        .map(|c| c.inst)
        .collect();
    if bad.iter().all(|i| !removed.contains(i)) {
        // The try is kept: the marks that went with it are told.
        for note in notes {
            ctx.env.emit(note);
        }
        return Ok(Tried::Kept(took as u64, plan.nets()));
    }
    let undo = ctx.env.live.phase("undo");
    ctx.db.undo().map_err(|e| {
        Diagnostic::new(
            sc_opt::codes::RECOVER_UNDO,
            format!("the recovery could not undo a try: {e}"),
        )
    })?;
    drop(undo);
    st.commits -= 1;
    Ok(Tried::Worse(bad))
}

/// Runs the recovery passes on the committed placement.
///
/// # Errors
/// What the timer, the removal and its check report; the commits are counted in `st.commits`.
pub(super) fn recover(
    ctx: &mut Ctx,
    inp: &RecoverIn<'_>,
    st: &mut RepairState,
) -> Result<RecoveryOut, Diagnostic> {
    let mut out = RecoveryOut::default();
    // The nets of the kept removals, deleted together at the end.
    let mut dead: Vec<NetId> = Vec::new();
    loop {
        out.passes += 1;
        let phase = ctx.env.live.phase("recover");
        ctx.env
            .live
            .progress(u64::from(out.passes), u64::from(out.passes) + 1);
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let Some(libs) = d.libs.as_deref() else {
            return Err(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            ));
        };
        let marked = inserted(&snap)?;
        if out.passes == 1 {
            out.inserted = marked.len() as u64;
        }
        // The index of the command, patched by every commit of the trees and the rounds, for the
        // first pass; a pass after a removal builds its own.
        let hier = st.hier.get(snap.epoch, d, libs)?;
        let routed = sc_opt::remove::routed_nets(d);
        let at = sc_db::DesignPlacement::of(ctx.db.id(), &snap);
        let cand_phase = ctx.env.live.phase("candidates");
        let mut cands: Vec<Cand> = {
            let (tm_view, _) = st.timers.placed(&ctx.db, &at, *inp.cfg, &ctx.env.job)?;
            let tm = tm_view.timer();
            let guard = Ready::guard(tm, &ctx.env.job)?;
            let tm = Ready::of(&guard);
            let ix = tm.drc_index();
            let found = try_map(&marked, |_, &b| {
                candidate(*tm, &ix, d, libs, &at, inp.fallback, inp.share, inp.gain, b)
            })?;
            found.into_iter().flatten().collect()
        };
        drop(cand_phase);
        if out.passes == 1 {
            out.candidates = cands.len() as u64;
        }
        for c in &mut cands {
            c.watch = watch(&hier, c);
        }
        // Waves of independent candidates in instance order (no chosen buffer drives the
        // input net of another); a wave that takes something out ends the pass, so every
        // candidate of the last pass was tried on the design as it is left.
        let mut took = 0;
        while !cands.is_empty() && took == 0 {
            let mut ins: BTreeSet<NetId> = BTreeSet::new();
            let mut outs: BTreeSet<NetId> = BTreeSet::new();
            let mut set = Vec::new();
            let mut rest = Vec::new();
            for c in cands {
                if outs.contains(&c.input) || ins.contains(&c.output) {
                    rest.push(c);
                    continue;
                }
                ins.insert(c.input);
                outs.insert(c.output);
                set.push(c);
            }
            let tries = ctx.env.live.phase("tries");
            took = try_set(ctx, st, inp, &hier, &routed, &set, &mut out, &mut dead)?;
            drop(tries);
            cands = rest;
        }
        out.removed += took;
        drop(phase);
        if took == 0 {
            break;
        }
    }
    // The nets the kept removals left with no pin, in one commit: a net deleted in the middle
    // of the order of the flat nets makes the timer number the flat nets after it again (in
    // the size of the design), so the tries keep them and the timer patches only cells.
    dead.sort_unstable();
    dead.dedup();
    if !dead.is_empty() {
        let _p = ctx.env.live.phase("edit");
        let mut txn = ctx.db.begin();
        if let Err(e) = txn.delete_nets(&dead) {
            drop(txn);
            return Err(e.into());
        }
        let change = txn.commit("opt.repair_design recover nets");
        for note in change.notes {
            ctx.env.emit(note);
        }
        st.commits += 1;
    }
    Ok(out)
}
