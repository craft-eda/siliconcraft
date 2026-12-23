//! The trial map of the stage `datapath` and the times a region reads from it.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs as _;
use sc_bit::{BitIr, Lit};
use sc_core::id::{ModuleId, NetId};
use sc_core::names::NameLookup as _;
use sc_db::{Db, LibSet, block::BlockCopy};
use sc_kernel::{Analyses, Env, fail_in};
use sc_synth::datapath::AdderSite;
use sc_synth::timing::ModuleNets;
use sc_synth::{FS_INF, Fs, LitNets, MapOpts, MatchLib, fs_of_ps, map_design_live};
use sc_timing::codes::NET_NOT_TIMED;
use sc_timing::{GainView, Regime, Scenario, Timer, Timing, TimingKey};

use crate::codes::{UNIT_FALLBACK, UNIT_NESTED_BLOCK, UNIT_SHARED_NOT_BLOCK};
use crate::hooks::{DatapathFault, armed};
use crate::remap::UnitRun;

/// The times a region reads from a trial: arrivals of its operand nodes, required times and
/// loads of its outputs.
pub(super) struct Times {
    pub(super) arrive: BTreeMap<u32, Fs>,
    pub(super) required: Vec<Fs>,
    pub(super) load: Vec<f64>,
    /// The least slack in ps at the result nets in the trial, as the region is now (`+inf`
    /// without a constraint or a net).
    pub(super) slack_ps: f64,
}

/// A trial map timed: the timer view, its table and the netlist design (`fork`).
pub(super) struct Trial {
    pub(super) prov: sc_kernel::Lease<Timing>,
    pub(super) fork: Db,
    pub(super) nets: LitNets,
    /// The nets of the copies that the trial made of a module that several instances share, with
    /// the Bit IR module of the original. Empty for one instance of each module.
    pub(super) copies: Vec<ModuleNets>,
    /// The blocks of a trial timed as units, ascending by module: each a design of its own with
    /// the seeded timer that reads it. Empty for a trial timed with copies; then `prov` and
    /// `fork` are the whole design, and with units they are the top with its blocks cut.
    pub(super) units: Vec<BlockUnit>,
}

/// A block of the trial as a unit: the copy of its design and the timer of the reads.
pub(super) struct BlockUnit {
    copy: BlockCopy,
    prov: sc_kernel::Lease<Timing>,
}

impl Trial {
    /// Ends the trial: the timers go back to `an` for good and the netlists are dropped.
    pub(super) fn discard(self, an: &mut Analyses) {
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

/// Maps `bit` with `opts` into a fork of `db` and times the netlist: the estimate.
pub(super) fn trial(
    env: &mut Env,
    db: &Db,
    an: &mut sc_kernel::Analyses,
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
        let made = sc_db::uniquify(&mut t).map_err(Diagnostic::from)?;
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
    crate::remap::run_rounds(&mut sc_kernel::Cx { db: &mut fork, env }, an)?;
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
    top_prov: sc_kernel::Lease<Timing>,
    blocks: Vec<BlockUnit>,
}

/// Whether the trial is timed as units: the definitions of its blocks, ascending, when every
/// module that several instances share is the definition of a block and no block lies in
/// another. Else `None`, with the note `OPT0235` when a shared module is the reason.
fn unit_plan(env: &mut Env, fork: &Db) -> Option<Vec<ModuleId>> {
    let snap = fork.snapshot();
    let d = &snap.design;
    let names: std::collections::BTreeSet<&str> = d
        .ext::<sc_db::HierRecord>(&sc_db::HIER)
        .map(|rec| sc_db::blocks(rec).collect())
        .unwrap_or_default();
    let name_of = |m: ModuleId| d.name(*d.modules.name.get(m.raw())).to_owned();
    let defs: Vec<ModuleId> = (0..d.modules.len())
        .filter(|&m| *d.modules.alive.get(m))
        .map(ModuleId::new)
        .filter(|&m| names.contains(name_of(m).as_str()))
        .collect();
    let why = |env: &mut Env, text: String| {
        env.emit(Diagnostic::new(UNIT_SHARED_NOT_BLOCK, text));
    };
    for m in sc_synth::shared_modules(d) {
        if !defs.contains(&m) {
            why(
                env,
                format!(
                    "the module `{}` is used by several instances and is no block",
                    name_of(m)
                ),
            );
            return None;
        }
    }
    let mut children: BTreeMap<ModuleId, Vec<ModuleId>> = BTreeMap::new();
    for i in 0..d.insts.len() {
        if let (true, sc_db::MasterRef::Module(c)) = (*d.insts.alive.get(i), *d.insts.master.get(i))
        {
            children.entry(*d.insts.parent.get(i)).or_default().push(c);
        }
    }
    for &b in &defs {
        let mut todo = vec![b];
        let mut seen = std::collections::BTreeSet::new();
        while let Some(m) = todo.pop() {
            for &c in children.get(&m).into_iter().flatten() {
                if seen.insert(c) {
                    if defs.contains(&c) {
                        env.emit(Diagnostic::new(
                            UNIT_NESTED_BLOCK,
                            format!(
                                "the block `{}` lies in the block `{}`",
                                name_of(c),
                                name_of(b)
                            ),
                        ));
                        return None;
                    }
                    todo.push(c);
                }
            }
        }
    }
    Some(defs)
}

/// The codes with which the trial goes back to the copies: what the constraints of a block and
/// the exchange of the port times cannot carry.
fn falls_back(e: &Diagnostic) -> bool {
    let c = e.code().as_str();
    matches!(
        c,
        "TIM0829" | "TIM0830" | "TIM0832" | "TIM0833" | "TIM0835" | "DB0225" | "DB0232"
    ) || ("TIM0836"..="TIM0844").contains(&c)
}

/// An error of the build of the top with cut blocks, as the units read it: the top has no cell of
/// a block, so a name of the constraints that lies inside one resolves to nothing there
/// (`TIM0201`), which is `TIM0838` for the units and sends the trial to the copies.
fn names_inside(e: Diagnostic) -> Diagnostic {
    if e.code() == sc_timing::codes::QUERY_EMPTY {
        Diagnostic::new(
            sc_timing::codes::BLOCK_NAMES_INSIDE,
            format!(
                "a command names an object that the top with its blocks cut lacks: {}",
                e.message
            ),
        )
    } else {
        e
    }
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
    let tk = sc_timing::TimingKnobs::from_values(&env.knobs)?;
    let wk = sc_timing::WireKnobs::from_values(&env.knobs)?;
    // The regime of the trial is the gain regime, as the leases read it.
    let gk = Regime::Gain.knobs(&tk);
    let boundary_phase = env.live.phase("unit_boundary");
    let snap = fork.snapshot();
    let mut copies: Vec<BlockCopy> = Vec::with_capacity(defs.len());
    {
        let (mut top, _) =
            Timer::new_cut_blocks(&snap, &gk, &wk, &env.job).map_err(names_inside)?;
        top.update(&env.job).map_err(names_inside)?;
        for &m in defs {
            let mut c = sc_timing::block_constraints(&top, &snap.design, m)?;
            if faults.clock_dropped {
                c.cmds
                    .retain(|c| !matches!(c.cmd, sc_db::constraints::Cmd::CreateClock { .. }));
            }
            let mut copy = BlockCopy::new_with_constraints(fork, m, &c.file, &c.mode, c.cmds)
                .map_err(Diagnostic::from)?;
            // The rounds of the remap mark their groups and take them back.
            copy.db_mut().set_undo_limit(usize::MAX);
            copies.push(copy);
        }
    }
    // The blocks are remapped on the seeds with the required times of the top also on the
    // paths across a block (`top_seeding`), so a path from port to port is as critical as on the
    // copies path; that timer is never exchanged back.
    let first = exchange_of(env, &snap, &copies, &gk, &wk)?;
    let (block_seed, top_seed) = (first.top_seeding(), first.block_seeding());
    drop(first);
    drop(boundary_phase);
    // The remap of each unit.
    let remap_phase = env.live.phase("unit_remap");
    let mut top = fork.fork();
    top.set_undo_limit(usize::MAX);
    for copy in &mut copies {
        let seeding = (!faults.unseeded).then(|| (false, block_seed.clone()));
        crate::remap::run_rounds_on(
            &mut sc_kernel::Cx {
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
        let mut f: Vec<ModuleId> = copies.iter().flat_map(|c| c.members().to_vec()).collect();
        f.sort_unstable();
        f.dedup();
        f
    };
    crate::remap::run_rounds_on(
        &mut sc_kernel::Cx { db: &mut top, env },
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
    let second = exchange_of(env, &top.snapshot(), &copies, &gk, &wk)?;
    for n in &second.notes {
        env.emit(n.clone());
    }
    let (read_block, read_top) = (second.top_seeding(), second.block_seeding());
    drop(second);
    let base = TimingKey::of(env)?;
    let mut blocks = Vec::with_capacity(copies.len());
    for copy in copies {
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

/// The exchange of the port times between the top `top` and the block copies, in the gain regime.
fn exchange_of(
    env: &Env,
    top: &sc_db::Snapshot,
    copies: &[BlockCopy],
    gk: &sc_timing::TimingKnobs,
    wk: &sc_timing::WireKnobs,
) -> Result<sc_timing::Exchange, Diagnostic> {
    let snaps: Vec<sc_db::Snapshot> = copies.iter().map(|c| c.db().snapshot()).collect();
    let refs: Vec<&sc_db::Snapshot> = snaps.iter().collect();
    sc_timing::exchange(top, &refs, (gk, wk), Scenario(0), &env.job)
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
    use sc_core::names::NameLookup;
    let snap = fork.snapshot();
    let d = &snap.design;
    let Some(rec) = d.ext::<sc_db::HierRecord>(&sc_db::HIER) else {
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
            module: sc_core::id::ModuleId::new(m),
            nets,
            gates: Vec::new(),
        });
    }
    out
}

/// The literal of `l` or of its complement that has a net in `e`.
pub(super) fn with_net(e: &ModuleNets, l: Lit) -> Lit {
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
pub(super) fn slack_in(
    timing: &mut GainView,
    e: &ModuleNets,
    lits: &[Lit],
    job: &sc_kernel::Job,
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

/// The times of every site from `trial`: the worst over the original module and its copies
/// (the latest arrival and load, the earliest required time, the least slack).
///
/// A trial timed as units has no copies: a site is read in the unit that holds its module, the
/// top for a module that is no member of a block.
pub(super) fn site_times(
    env: &Env,
    trial: &mut Trial,
    sites: &[AdderSite],
) -> Result<Vec<Times>, Diagnostic> {
    let wrong_unit = armed(DatapathFault::UnitWrongSiteUnit);
    let mut out = Vec::with_capacity(sites.len());
    for s in sites {
        env.job.check()?;
        let Some(e) = trial.nets.module(s.module) else {
            out.push(Times {
                arrive: BTreeMap::new(),
                required: vec![FS_INF; s.outs.len()],
                load: vec![0.0; s.outs.len()],
                slack_ps: f64::INFINITY,
            });
            continue;
        };
        if !trial.units.is_empty() {
            let held = trial
                .units
                .iter_mut()
                .find(|u| !wrong_unit && u.copy.members().binary_search(&e.module).is_ok());
            let t = match held {
                Some(u) => site_in(env, &mut u.prov, u.copy.db(), s, e)?,
                None => site_in(env, &mut trial.prov, &trial.fork, s, e)?,
            };
            out.push(t);
            continue;
        }
        let mut worst = site_in(env, &mut trial.prov, &trial.fork, s, e)?;
        for c in trial.copies.iter().filter(|c| c.bit == s.module) {
            let t = site_in(env, &mut trial.prov, &trial.fork, s, c)?;
            worst = worst_of(worst, t);
        }
        out.push(worst);
    }
    Ok(out)
}

/// The worse of two times of one site.
fn worst_of(a: Times, b: Times) -> Times {
    let mut arrive = a.arrive;
    for (n, t) in b.arrive {
        let e = arrive.entry(n).or_insert(t);
        *e = (*e).max(t);
    }
    Times {
        arrive,
        required: a
            .required
            .iter()
            .zip(&b.required)
            .map(|(x, y)| *x.min(y))
            .collect(),
        load: a.load.iter().zip(&b.load).map(|(x, y)| x.max(*y)).collect(),
        slack_ps: a.slack_ps.min(b.slack_ps),
    }
}

/// The times of site `s` in the module `e` of the trial.
fn site_in(
    env: &Env,
    prov: &mut sc_kernel::Lease<Timing>,
    fork: &Db,
    s: &AdderSite,
    e: &ModuleNets,
) -> Result<Times, Diagnostic> {
    let mut leaf_nodes: Vec<u32> =
        s.a.iter()
            .chain(&s.b)
            .chain(std::iter::once(&s.cin))
            .map(|l| l.node().raw())
            .filter(|n| *n != 0)
            .collect();
    leaf_nodes.sort_unstable();
    leaf_nodes.dedup();
    let inputs: Vec<Lit> = leaf_nodes
        .iter()
        .map(|&n| with_net(e, Lit::new(sc_bit::NodeId::new(n), false)))
        .collect();
    let outputs: Vec<Lit> = s.outs.iter().map(|&l| with_net(e, l)).collect();
    // The remap replaces cells, so the tag of a region is not read from the cells: the
    // times are those of the nets (the required time is the least of all the readers).
    let leaf_nets: Vec<Option<NetId>> = inputs.iter().map(|&l| e.net(l)).collect();
    let root_nets: Vec<Option<NetId>> = outputs.iter().map(|&l| e.net(l)).collect();
    let b = prov
        .gain(fork, env)?
        .boundary(e.module, &[], &leaf_nets, &root_nets, &env.job)?;
    let arrive = leaf_nodes
        .iter()
        .zip(&b.arrival)
        .map(|(&n, &t)| {
            (
                n,
                if t.is_nan() {
                    0
                } else {
                    fs_of_ps(t).unwrap_or(0)
                },
            )
        })
        .collect();
    let required = b
        .required
        .iter()
        .map(|&r| {
            if r.is_nan() || r.is_infinite() {
                FS_INF
            } else {
                fs_of_ps(r).unwrap_or(FS_INF)
            }
        })
        .collect();
    let load = b
        .load_ff
        .iter()
        .map(|&c| if c.is_nan() || c < 0.0 { 0.0 } else { c })
        .collect();
    let slack = slack_in(prov.gain(fork, env)?, e, &outputs, &env.job)?;
    let slack_ps = slack
        .into_iter()
        .filter(|v| !v.is_nan())
        .fold(f64::INFINITY, f64::min);
    Ok(Times {
        arrive,
        required,
        load,
        slack_ps,
    })
}
