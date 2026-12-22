//! The trial map of the stage `datapath` and the times a region reads from it.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::{BitIr, Lit};
use sc_core::id::NetId;
use sc_db::{Db, LibSet};
use sc_kernel::{Env, fail_in};
use sc_synth::datapath::AdderSite;
use sc_synth::timing::ModuleNets;
use sc_synth::{FS_INF, Fs, LitNets, MapOpts, MatchLib, fs_of_ps, map_design_live};
use sc_timing::codes::NET_NOT_TIMED;
use sc_timing::{GainView, Timing};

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
    if live_modules(&fork) > 1 {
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
    })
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
pub(super) fn site_times(
    env: &Env,
    trial: &mut Trial,
    sites: &[AdderSite],
) -> Result<Vec<Times>, Diagnostic> {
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
