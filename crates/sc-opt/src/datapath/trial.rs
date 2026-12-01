//! The trial map of the stage `datapath` and the times a region reads from it.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_bit::{BitIr, Lit};
use sc_core::id::NetId;
use sc_db::{Db, LibSet};
use sc_kernel::{Env, fail_in};
use sc_synth::datapath::AdderSite;
use sc_synth::timing::ModuleNets;
use sc_synth::{FS_INF, Fs, LitNets, MapOpts, MatchLib, fs_of_ps, map_design};
use sc_timing::Timing;

/// The times a region reads from a trial: arrivals of its operand nodes, required times and
/// loads of its outputs.
pub(super) struct Times {
    pub(super) arrive: BTreeMap<u32, Fs>,
    pub(super) required: Vec<Fs>,
    pub(super) load: Vec<f64>,
}

/// A trial map timed: the provider, its table and the netlist design.
pub(super) struct Trial {
    pub(super) prov: sc_kernel::Lease<Timing>,
    pub(super) nets: LitNets,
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
    let mut t = fork.begin();
    let mapped = match map_design(bit, lib, libs, opts, &mut t) {
        Ok(m) => m,
        Err(diags) => {
            drop(t);
            return Err(fail_in(env, diags, "the trial map"));
        }
    };
    let _ = t.commit("synth.datapath trial");
    // The timing remap of the flow runs on the trial, so the times are those of the netlist that
    // the flow reaches and not of the first cover (which is slower by the rounds of the remap).
    crate::remap::run_rounds(&mut sc_kernel::Cx {
        db: &mut fork,
        env,
    })?;
    let nets = mapped.stats.lit_nets.clone();
    // The times are those of the step model of the flow (`step_model`: the delay of each arc
    // at its gain, a net above the gain target priced as an ideal buffer tree), not the tables
    // at the loads of a netlist that has no buffer trees and no sizing yet.
    let knobs = env.knobs.clone();
    let prov = an.lease::<Timing>(&fork, env, (), knobs)?;
    Ok(Trial { prov, nets })
}

/// The literal of `l` or of its complement that has a net in `e`.
pub(super) fn with_net(e: &ModuleNets, l: Lit) -> Lit {
    if e.net(l).is_some() { l } else { l.not() }
}

/// The slack of the driver of each literal of `lits` (nets of `e`, which may be a copy of the
/// module the timer holds): the k-th time a literal is asked for is the k-th copy of its gate,
/// and more asks than copies read the last one.
pub(super) fn slack_in(
    timing: &mut Timing,
    e: &ModuleNets,
    lits: &[Lit],
    job: &sc_kernel::Job,
) -> Result<Vec<f64>, Diagnostic> {
    let mut seen: BTreeMap<u32, usize> = BTreeMap::new();
    let mut nets: Vec<Option<NetId>> = Vec::with_capacity(lits.len());
    for &l in lits {
        let k = seen.entry(l.raw()).or_insert(0);
        let rows = e.nets_of(l);
        nets.push(rows.get(*k).or(rows.last()).map(|r| r.1));
        *k += 1;
    }
    let known: Vec<NetId> = nets.iter().flatten().copied().collect();
    let mut slack = timing.net_slack(&known, job)?.into_iter();
    Ok(nets
        .iter()
        .map(|n| n.map_or(f64::NAN, |_| slack.next().unwrap_or(f64::NAN)))
        .collect())
}

/// The times of every site from `trial`.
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
            });
            continue;
        };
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
        let b = trial
            .prov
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
        out.push(Times {
            arrive,
            required,
            load,
        });
    }
    Ok(out)
}

