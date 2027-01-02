//! The trial map of a Bit IR pass that reads real times before the map (the passes `datapath` and
//! `late_cofactor`): the Bit IR mapped into a fork of the database, the timing remap of
//! the flow run on it, and the timer view of the step model leased for the reads; with blocks
//! that several instances use, the trial is timed as units or with copies.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, BitIr, Lit};
use craft_core::id::{InstId, ModuleId, NetId};
use craft_db::{Db, LibSet, block::BlockCopy};
use craft_kernel::{Analyses, Env, fail_in};
use sc_synth::timing::ModuleNets;
use sc_synth::{LitNets, MapKnobs, MapOpts, MatchLib, map_design_live};
use sc_timing::codes::NET_NOT_TIMED;
use sc_timing::{GainView, Timing, TimingKey};

use crate::codes::UNIT_FALLBACK;
use crate::hooks::{DatapathFault, armed};
use crate::remap::UnitRun;
use crate::units::{Units, falls_back};

/// The map options of the flow from the knobs, with `exact` exact passes.
/// The options of the area map of the flow (the stage `map`), for a caller that must map as
/// the flow does: the exact passes until one gains nothing, at most `map.exact_passes`.
#[allow(
    clippy::expect_used,
    reason = "the knob registry keeps map.exact_passes in 0..=64"
)]
pub(crate) fn flow_map_opts(map: &MapKnobs) -> MapOpts {
    MapOpts {
        exact_passes: u8::try_from(map.exact_passes).expect("map.exact_passes is in 0..=64"),
        exact_stop: true,
        ..map_opts(map, 0)
    }
}

#[allow(
    clippy::expect_used,
    reason = "the knob registry keeps map.cut_size in 2..=6, map.priority_cuts in 1..=64"
)]
pub(crate) fn map_opts(map: &MapKnobs, exact: u8) -> MapOpts {
    MapOpts {
        cut_size: u8::try_from(map.cut_size).expect("map.cut_size is in 2..=6"),
        priority_cuts: u16::try_from(map.priority_cuts).expect("map.priority_cuts is in 1..=64"),
        node_limit: craft_bit::MAX_NODES,
        multi_output: map.multi_output == "on",
        scan: None,
        exact_passes: exact,
        exact_stop: false,
    }
}

/// A trial map timed: the timer view, its table and the netlist design (`fork`).
pub(crate) struct Trial {
    pub(crate) prov: craft_kernel::Lease<Timing>,
    pub(crate) fork: Db,
    pub(crate) nets: LitNets,
    /// The nets of the copies that the trial made of a module that several instances share, with
    /// the Bit IR module of the original. Empty for one instance of each module.
    pub(crate) copies: Vec<ModuleNets>,
    /// The blocks of a trial timed as units, ascending by module: each a design of its own with
    /// the seeded timer that reads it. Empty for a trial timed with copies; then `prov` and
    /// `fork` are the whole design, and with units they are the top with its blocks cut.
    pub(crate) units: Vec<BlockUnit>,
}

/// A block of the trial as a unit: the copy of its design and the timer of the reads.
pub(crate) struct BlockUnit {
    pub(crate) copy: BlockCopy,
    pub(crate) prov: craft_kernel::Lease<Timing>,
}

impl Trial {
    /// Ends the trial: the timers go back to `an` for good and the netlists are dropped.
    pub(crate) fn discard(self, an: &mut Analyses) {
        let Trial {
            prov,
            fork,
            nets,
            copies,
            units,
        } = self;
        an.discard(prov);
        for u in units {
            an.discard(u.prov);
        }
        drop((fork, nets, copies));
    }
}

/// The worst of two slacks in ps; a missing one is no slack.
fn worse(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, y) => x.or(y),
    }
}

/// The worst slack of the endpoints of the timers of the trial: that of the design, and that of
/// each unit when the trial is timed as units. `None` with no timed endpoint. The figure is kept
/// by the timer, so the read costs nothing in the size of the design.
fn worst_slack(env: &Env, t: &mut Trial) -> Result<Option<f64>, Diagnostic> {
    let mut worst = t.prov.gain(&t.fork, env)?.figures()?.wns_ps;
    for u in &mut t.units {
        env.job.check()?;
        worst = worse(worst, u.prov.gain(u.copy.db(), env)?.figures()?.wns_ps);
    }
    Ok(worst)
}

/// The two reads of a gate on the slack of a trial (the passes `relax_area` and
/// `late_cofactor`): the worst slack of its timers in ps ([`worst_slack`]) and the longest
/// clock period of its constraints in ps (`crate::engine::legacy::longest_period`; `None` with
/// no clock that has a period).
pub(crate) fn worst_and_period(
    env: &Env,
    t: &mut Trial,
) -> Result<(Option<f64>, Option<f64>), Diagnostic> {
    let worst = worst_slack(env, t)?;
    let period = t
        .prov
        .gain(&t.fork, env)
        .map(|g| crate::engine::legacy::longest_period(g.timer_mut()))?;
    Ok((worst, period))
}

/// Maps `bit` with `opts` into a fork of `db` and times the netlist: the estimate.
pub(crate) fn trial(
    env: &mut Env,
    db: &Db,
    an: &mut craft_kernel::Analyses,
    bit: &BitIr,
    lib: &MatchLib,
    libs: &LibSet,
    opts: &MapOpts,
) -> Result<Trial, Diagnostic> {
    let mut fork = db.fork();
    // The fork is scratch: the map group is not kept for an undo. Its `after` design would keep
    // the columns of the netlist the map wrote alive for the life of the fork, so the first
    // edit of the remap would copy each column it touches.
    fork.set_undo_limit(0);
    let mut t = fork.begin();
    // The fork is scratch and nothing undoes or replays its group, so the netlist calls are
    // counted and not logged one operation each (48 bytes a call, a few for every gate).
    t.bulk();
    let map_phase = env.live.phase("trial_map");
    let mut mapped = match map_design_live(bit, lib, libs, opts, &mut t, &|_, _| {}, &env.live) {
        Ok(m) => m,
        Err(diags) => {
            drop(t);
            return Err(fail_in(env, diags, "the trial map"));
        }
    };
    let _ = t.commit("synth.datapath trial");
    // The rounds of the remap mark their groups and take them back; the groups are kept again.
    fork.set_undo_limit(usize::MAX);
    drop(map_phase);
    // With a block that several instances use the trial holds a module that they share, and the
    // timer needs one instance of each module. The first instance keeps the original module
    // and its nets; every later instance gets a copy. A site is timed in the original and in
    // each copy and keeps the worst of them (`site_times`). The fork is scratch: the design of
    // the flow is not changed. A design of one module has nothing to copy.
    let mut copies = Vec::new();
    let mut by_units = None;
    if sc_synth::needs_copies(&fork.snapshot().design)
        && let Some(defs) = unit_plan(env, &fork)
    {
        let mark = env.events.diag_mark();
        match time_units(env, an, &fork, &defs) {
            Ok(u) => by_units = Some(u),
            // The units were dropped on the way out (no second peak of memory): the trial is
            // timed with copies as before, and the notes of the unit runs go with them.
            Err(e) if falls_back(&e) => {
                env.events.drop_diags_since(mark);
                env.emit(Diagnostic::new(
                    UNIT_FALLBACK,
                    format!(
                        "the trial is timed with copies: {}: {}",
                        e.code().as_str(),
                        e.message
                    ),
                ));
            }
            Err(e) => return Err(e),
        }
    }
    if by_units.is_none() && live_modules(&fork) > 1 {
        let mut t = fork.begin();
        let made = craft_db::uniquify(&mut t).map_err(Diagnostic::from)?;
        if made > 0 {
            let _ = t.commit("synth.datapath trial uniquify");
            copies = made_copy_nets(&fork, &mapped.stats.lit_nets);
        }
    }
    // The table moves out of the result of the map: a copy of it beside it is one more row for
    // every literal of the design while the remap and the timer run.
    let nets = std::mem::take(&mut mapped.stats.lit_nets);
    drop(mapped);
    if let Some(u) = by_units {
        // The units have run the remap and hold the timers of the reads. The fork of the trial
        // is the top unit; the copies of the blocks are dropped with the trial and never written
        // back: only the times leave it (`site_times`), the architecture is chosen into the Bit
        // IR.
        return Ok(Trial {
            prov: u.top_prov,
            fork: u.top,
            nets,
            copies,
            units: u.blocks,
        });
    }
    // The timing remap of the flow runs on the trial, so the times are those of the netlist that
    // the flow reaches and not of the first cover (which is slower by the rounds of the remap).
    let remap_phase = env.live.phase("trial_remap");
    crate::remap::run_rounds(&mut craft_kernel::Cx { db: &mut fork, env }, an)?;
    drop(remap_phase);
    // The times are those of the step model of the flow (`step_model`: the delay of each arc
    // at its gain, a net above the gain target priced as an ideal buffer tree), not the tables
    // at the loads of a netlist that has no buffer trees and no sizing yet.
    let _time_phase = env.live.phase("trial_time");
    let key = sc_timing::TimingKey::of(env)?;
    let mut prov = an.lease::<Timing>(&fork, env, (), key)?;
    prov.gain(&fork, env)?;
    Ok(Trial {
        prov,
        fork,
        nets,
        copies,
        units: Vec::new(),
    })
}

/// The faults of the units, read once on the caller.
#[derive(Clone, Copy)]
struct UnitFaults {
    unseeded: bool,
    top_keeps_blocks: bool,
    clock_dropped: bool,
}

impl UnitFaults {
    fn current() -> UnitFaults {
        UnitFaults {
            unseeded: armed(DatapathFault::UnitUnseeded),
            top_keeps_blocks: armed(DatapathFault::UnitTopKeepsBlocks),
            clock_dropped: armed(DatapathFault::UnitClockDropped),
        }
    }
}

/// The units of a trial that the timing remap has run on and the timers that read them.
struct TimedUnits {
    top: Db,
    top_prov: craft_kernel::Lease<Timing>,
    blocks: Vec<BlockUnit>,
}

/// Times the trial as units: the top with its blocks cut and each block as a design of its own,
/// the times at the ports exchanged ([`sc_timing::exchange`]), the timing remap run on each unit,
/// the times exchanged again and one seeded timer of each unit built for the reads.
///
/// The units run one after the other: the memory bound is one remap state at a time (each
/// unit's timer, gate lists and undo records), where the units together would hold one state for
/// each. The timers of one unit are parallel inside.
///
/// The remap of a unit takes the seeds of the first exchange, which the exchange of the remapped
/// units then replaces for the reads: one pass of the remap, a stated departure from rounds of
/// the remap and the exchange alternating.
///
/// The top unit is a scratch copy of the fork, so the fork is as it was when the units give
/// up (`falls_back`). Its peak is the fork, the edited rows of the top, the timer of the top,
/// one timer of each distinct block and one remap state.
fn time_units(
    env: &mut Env,
    an: &mut Analyses,
    fork: &Db,
    defs: &[ModuleId],
) -> Result<TimedUnits, Diagnostic> {
    let faults = UnitFaults::current();
    let mut units = Units::build(env, fork, defs, faults.clock_dropped)?;
    // The blocks are remapped on the seeds with the required times of the top also on the
    // paths across a block (`top_seeding`), so a path from port to port is as critical as on the
    // copies path; that timer is never exchanged back.
    let (block_seed, top_seed) = (units.block_seed.clone(), units.top_seed.clone());
    // The remap of each unit.
    let remap_phase = env.live.phase("unit_remap");
    let mut top = fork.fork();
    top.set_undo_limit(usize::MAX);
    for copy in &mut units.copies {
        let seeding = (!faults.unseeded).then(|| (false, block_seed.clone()));
        crate::remap::run_rounds_on(
            &mut craft_kernel::Cx {
                db: copy.db_mut(),
                env,
            },
            an,
            &UnitRun {
                unit: seeding,
                frozen: &[],
            },
        )?;
    }
    let frozen: Vec<ModuleId> = if faults.top_keeps_blocks {
        Vec::new()
    } else {
        let mut f: Vec<ModuleId> = units
            .copies
            .iter()
            .flat_map(|c| c.members().to_vec())
            .collect();
        f.sort_unstable();
        f.dedup();
        f
    };
    crate::remap::run_rounds_on(
        &mut craft_kernel::Cx { db: &mut top, env },
        an,
        &UnitRun {
            unit: Some((true, top_seed)),
            frozen: &frozen,
        },
    )?;
    drop(remap_phase);
    // The times at the ports of the remapped units, and a seeded timer of each for the reads;
    // the timers of the exchange go once the seeds are taken.
    let _time_phase = env.live.phase("unit_time");
    let second = units.exchange(env, &top.snapshot())?;
    for n in &second.notes {
        env.emit(n.clone());
    }
    let (read_block, read_top) = (second.for_blocks, second.for_top);
    let base = TimingKey::of(env)?;
    let mut blocks = Vec::with_capacity(units.copies.len());
    for copy in units.copies {
        let unit = (!faults.unseeded).then(|| (false, read_block.clone()));
        let key = TimingKey {
            unit,
            ..base.clone()
        };
        let mut prov = an.lease::<Timing>(copy.db(), env, (), key)?;
        prov.gain(copy.db(), env)?;
        blocks.push(BlockUnit { copy, prov });
    }
    let key = TimingKey {
        unit: Some((true, read_top)),
        ..base
    };
    let mut top_prov = an.lease::<Timing>(&top, env, (), key)?;
    top_prov.gain(&top, env)?;
    Ok(TimedUnits {
        top,
        top_prov,
        blocks,
    })
}

/// Whether the trial is timed as units: the definitions of its blocks, else `None`, with the
/// note `OPT0235` when a shared module is the reason and `OPT0237` for a block in a block.
fn unit_plan(env: &mut Env, fork: &Db) -> Option<Vec<ModuleId>> {
    match sc_synth::block_units(&fork.snapshot().design) {
        Ok(defs) => Some(defs),
        Err(r) => {
            env.emit(crate::units::refusal_note(&r));
            None
        }
    }
}

/// The number of live modules of `db`.
fn live_modules(db: &Db) -> usize {
    let snap = db.snapshot();
    let d = &snap.design;
    (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .count()
}

/// The nets of each copy that `uniquify` made of a module of `nets`, in the table of the
/// original: a net of the copy has the name and bit of the net it is a copy of.
fn made_copy_nets(fork: &Db, nets: &LitNets) -> Vec<ModuleNets> {
    use craft_core::names::NameLookup;
    let snap = fork.snapshot();
    let d = &snap.design;
    let Some(rec) = d.ext::<craft_db::HierRecord>(&craft_db::HIER) else {
        return Vec::new();
    };
    let key = |n: NetId| (d.net_local(n).to_owned(), d.nets.bit_of(n));
    let mut out = Vec::new();
    for m in (0..d.modules.len()).filter(|&m| *d.modules.alive.get(m)) {
        let name = d.name(*d.modules.name.get(m));
        let def = rec.definition(name);
        if def == name {
            continue;
        }
        let Some(orig) = nets
            .modules
            .iter()
            .find(|e| d.name(*d.modules.name.get(e.module.raw())) == def)
        else {
            continue;
        };
        let mut by_key: BTreeMap<(String, Option<i32>), NetId> = BTreeMap::new();
        for n in
            (0..d.nets.len()).filter(|&n| *d.nets.alive.get(n) && d.nets.parent.get(n).raw() == m)
        {
            by_key.insert(key(NetId::new(n)), NetId::new(n));
        }
        let nets: Vec<(Lit, NetId)> = orig
            .nets
            .iter()
            .filter_map(|&(l, n)| by_key.get(&key(n)).map(|&c| (l, c)))
            .collect();
        out.push(ModuleNets {
            bit: orig.bit,
            module: craft_core::id::ModuleId::new(m),
            nets,
            gates: Vec::new(),
        });
    }
    out
}

/// The literal of `l` or of its complement that has a net in `e`.
pub(crate) fn with_net(e: &ModuleNets, l: Lit) -> Lit {
    if e.net(l).is_some() { l } else { l.not() }
}

/// The net each literal of `lits` is read at (`e` may be a copy of the module the timer holds):
/// the k-th time a literal is asked for is the k-th copy of its gate, and more asks than copies
/// read the last one. `None` for a literal without a net.
fn copy_nets(e: &ModuleNets, lits: &[Lit]) -> Vec<Option<NetId>> {
    let mut seen: BTreeMap<u32, usize> = BTreeMap::new();
    lits.iter()
        .map(|&l| {
            let k = seen.entry(l.raw()).or_insert(0);
            let rows = e.nets_of(l);
            let net = rows.get(*k).or(rows.last()).map(|r| r.1);
            *k += 1;
            net
        })
        .collect()
}

/// The slack of the driver of each literal of `lits` (see [`copy_nets`]): NaN for a literal
/// without a net, `+inf` for a net without a constraint.
///
/// # Errors
/// `TIM0824` for a net of the table that the timed netlist lacks; the errors of the timer.
pub(crate) fn slack_in(
    timing: &mut GainView,
    e: &ModuleNets,
    lits: &[Lit],
    job: &craft_kernel::Job,
) -> Result<Vec<f64>, Diagnostic> {
    let nets = copy_nets(e, lits);
    let known: Vec<NetId> = nets.iter().flatten().copied().collect();
    let slack = timing.net_slack(&known, job)?;
    if let Some((n, _)) = known.iter().zip(&slack).find(|(_, s)| s.is_nan()) {
        return Err(Diagnostic::new(
            NET_NOT_TIMED,
            format!(
                "the literal table names net {}, which the timed netlist lacks",
                n.raw()
            ),
        ));
    }
    let mut slack = slack.into_iter();
    Ok(nets
        .iter()
        .map(|n| n.map_or(f64::NAN, |_| slack.next().unwrap_or(f64::NAN)))
        .collect())
}

/// The least slack in ps of the nets of `lits` (each read at the literal or at its complement,
/// whichever has a net) of module `m` in the trial: `+inf` when none of them has a net or a
/// constraint. A module that a unit holds is read in that unit, else in the top; with copies,
/// the least over the module and its copies. One serial call for each module read, sized by
/// `lits`.
///
/// # Errors
/// The errors of the timer.
pub(crate) fn least_slack(
    env: &Env,
    t: &mut Trial,
    m: BModuleId,
    lits: &[Lit],
) -> Result<f64, Diagnostic> {
    let Some(e) = t.nets.module(m) else {
        return Ok(f64::INFINITY);
    };
    let least = |slack: Vec<f64>| {
        slack
            .into_iter()
            .filter(|v| !v.is_nan())
            .fold(f64::INFINITY, f64::min)
    };
    let with: Vec<Lit> = lits.iter().map(|&l| with_net(e, l)).collect();
    if !t.units.is_empty() {
        let held = t
            .units
            .iter_mut()
            .find(|u| u.copy.members().binary_search(&e.module).is_ok());
        return Ok(least(match held {
            Some(u) => slack_in(u.prov.gain(u.copy.db(), env)?, e, &with, &env.job)?,
            None => slack_in(t.prov.gain(&t.fork, env)?, e, &with, &env.job)?,
        }));
    }
    let mut worst = least(slack_in(t.prov.gain(&t.fork, env)?, e, &with, &env.job)?);
    for c in t.copies.iter().filter(|c| c.bit == m) {
        let with: Vec<Lit> = lits.iter().map(|&l| with_net(c, l)).collect();
        worst = worst.min(least(slack_in(
            t.prov.gain(&t.fork, env)?,
            c,
            &with,
            &env.job,
        )?));
    }
    Ok(worst)
}

/// The time of one node of a Bit IR module in a trial.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct NodeTime {
    /// The node.
    pub(crate) node: u32,
    /// The arrival of its net in ps, NaN without one.
    pub(crate) arrival: f64,
    /// The slack of its net in ps, `+inf` without a required time. Read at the net of the
    /// table whatever `arrival_trusted` says: the output net of a region is kept by the remap.
    pub(crate) slack: f64,
    /// Whether the net still carries the signal of the node. The timing remap of the trial
    /// replaces the cells of its regions and reuses their inner nets for other signals, so the
    /// net of a literal names its signal only when the literal is a cut point (no gate of the
    /// cover) or its gates are still in the design; with units or copies the instances are
    /// those of another design, and only the cut points are trusted.
    pub(crate) arrival_trusted: bool,
}

/// The literal of node `n`.
fn lit_of(n: u32) -> Lit {
    Lit::new(craft_bit::NodeId::new(n), false)
}

/// The nodes of module entry `e` that have a net, ascending, with the net of the literal or of
/// its complement (the first copy).
fn nodes_with_nets(e: &ModuleNets) -> Vec<(u32, NetId)> {
    let mut out: Vec<(u32, NetId)> = Vec::new();
    for &(l, n) in &e.nets {
        let node = l.node().raw();
        if node != 0 && out.last().is_none_or(|x| x.0 != node) {
            out.push((node, n));
        }
    }
    out
}

/// The times of the nodes of `e` in the timer `prov` of `fork` (`arrival_trusted` not set).
fn read_entry(
    env: &Env,
    prov: &mut craft_kernel::Lease<Timing>,
    fork: &Db,
    e: &ModuleNets,
) -> Result<Vec<NodeTime>, Diagnostic> {
    let nodes = nodes_with_nets(e);
    let nets: Vec<NetId> = nodes.iter().map(|x| x.1).collect();
    let leaves: Vec<Option<NetId>> = nets.iter().copied().map(Some).collect();
    let b = prov
        .gain(fork, env)?
        .boundary(e.module, &[], &leaves, &[], &env.job)?;
    let slack = prov.gain(fork, env)?.net_slack(&nets, &env.job)?;
    Ok(nodes
        .iter()
        .zip(b.arrival.iter().zip(&slack))
        .map(|(&(node, _), (&arrival, &slack))| NodeTime {
            node,
            arrival,
            slack,
            arrival_trusted: false,
        })
        .collect())
}

/// The worse of two reads of the same nodes (a module and a copy of it): the later arrival, the
/// smaller slack. Both are ascending by node; a node of one only keeps its time.
fn worst(a: Vec<NodeTime>, b: &[NodeTime]) -> Vec<NodeTime> {
    let mut out = a;
    for x in b {
        match out.binary_search_by_key(&x.node, |y| y.node) {
            Ok(i) => {
                let y = &mut out[i];
                if !x.arrival.is_nan() && (y.arrival.is_nan() || x.arrival > y.arrival) {
                    y.arrival = x.arrival;
                }
                if x.slack < y.slack {
                    y.slack = x.slack;
                }
            }
            Err(i) => out.insert(i, *x),
        }
    }
    out
}

/// The arrival and slack of every node with a net of each module of `bit` that the trial maps,
/// ascending by module and by node; met nodes are listed too. A module that a unit holds is
/// read in that unit, else in the top; with copies, the worst over the module and its copies.
/// The reads are serial (the timer view takes `&mut self`), one call for each module, sized by
/// its nodes with a net.
///
/// # Errors
/// The errors of the timer; a cancelled job.
pub(crate) fn node_times(
    env: &Env,
    t: &mut Trial,
    bit: &BitIr,
) -> Result<Vec<(BModuleId, Vec<NodeTime>)>, Diagnostic> {
    let mut out = Vec::new();
    for m in bit.modules() {
        env.job.check()?;
        let Some(e) = t.nets.module(m) else { continue };
        let mut times = if t.units.is_empty() {
            let mut w = read_entry(env, &mut t.prov, &t.fork, e)?;
            for c in t.copies.iter().filter(|c| c.bit == m) {
                let more = read_entry(env, &mut t.prov, &t.fork, c)?;
                w = worst(w, &more);
            }
            w
        } else {
            match t
                .units
                .iter_mut()
                .find(|u| u.copy.members().binary_search(&e.module).is_ok())
            {
                Some(u) => read_entry(env, &mut u.prov, u.copy.db(), e)?,
                None => read_entry(env, &mut t.prov, &t.fork, e)?,
            }
        };
        let plain = t.units.is_empty() && t.copies.iter().all(|c| c.bit != m);
        let snap = t.fork.snapshot();
        let alive = |i: &(Lit, InstId)| snap.design.insts.is_alive(i.1);
        for x in &mut times {
            let (p, n) = (lit_of(x.node), lit_of(x.node).not());
            let (gp, gn) = (e.gates_of(p), e.gates_of(n));
            x.arrival_trusted =
                (gp.is_empty() && gn.is_empty()) || (plain && gp.iter().chain(gn).all(alive));
        }
        out.push((m, times));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The worst of the timers is the least slack, and a timer with no endpoint is no slack.
    #[test]
    fn the_worst_slack_skips_a_timer_with_no_endpoint() {
        assert_eq!(worse(Some(3.0), Some(-2.0)), Some(-2.0));
        assert_eq!(worse(None, Some(4.0)), Some(4.0));
        assert_eq!(worse(Some(4.0), None), Some(4.0));
        assert_eq!(worse(None, None), None);
    }

    fn t(node: u32, arrival: f64, slack: f64) -> NodeTime {
        NodeTime {
            node,
            arrival,
            slack,
            arrival_trusted: false,
        }
    }

    /// The worse of two reads takes the later arrival and the smaller slack, and keeps a node of
    /// one read only.
    #[test]
    fn the_worst_of_two_reads_is_the_later_arrival_and_the_smaller_slack() {
        let a = vec![t(1, 10.0, 5.0), t(3, f64::NAN, f64::INFINITY)];
        let b = [t(1, 12.0, 7.0), t(2, 1.0, -1.0), t(3, 4.0, 2.0)];
        let w = worst(a, &b);
        let got: Vec<(u32, f64, f64)> = w.iter().map(|x| (x.node, x.arrival, x.slack)).collect();
        assert_eq!(
            got,
            vec![(1, 12.0, 5.0), (2, 1.0, -1.0), (3, 4.0, 2.0)],
            "{got:?}"
        );
    }

    /// A node with a net on its literal and on its complement is listed once.
    #[test]
    fn a_node_with_two_nets_is_listed_once() {
        let e = ModuleNets {
            bit: BModuleId::new(0),
            module: ModuleId::new(0),
            nets: vec![
                (lit_of(0), NetId::new(9)),
                (lit_of(2), NetId::new(4)),
                (lit_of(2).not(), NetId::new(5)),
                (lit_of(3).not(), NetId::new(6)),
            ],
            gates: Vec::new(),
        };
        assert_eq!(
            nodes_with_nets(&e),
            vec![(2, NetId::new(4)), (3, NetId::new(6))]
        );
    }
}
