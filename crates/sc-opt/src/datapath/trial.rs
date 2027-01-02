//! The trial map of the stage `datapath` and the times a region reads from it: an adder region
//! of the pass `datapath` or a sum region of the pass `tree_arrival`, each by its boundary.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_bit::{BModuleId, Lit};
use craft_core::id::NetId;
use craft_db::Db;
use craft_kernel::Env;
use sc_synth::datapath::AdderSite;
use sc_synth::timing::ModuleNets;
use sc_synth::{FS_INF, Fs, fs_of_ps};
use sc_timing::Timing;

use crate::hooks::{DatapathFault, armed};
use crate::trial_map::{Trial, slack_in, with_net};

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

/// The boundary of a region as the times read it: its module, the literals of its operands
/// (leaves) and of its outputs.
pub(super) struct Boundary {
    pub(super) module: BModuleId,
    pub(super) leaves: Vec<Lit>,
    pub(super) outs: Vec<Lit>,
}

impl Boundary {
    /// The boundary of an adder site: both operands and the carry-in, and its outputs.
    pub(super) fn of_adder(s: &AdderSite) -> Boundary {
        Boundary {
            module: s.module,
            leaves: s
                .a
                .iter()
                .chain(&s.b)
                .chain(std::iter::once(&s.cin))
                .copied()
                .collect(),
            outs: s.outs.clone(),
        }
    }
}

/// The times of every site from `trial`: the worst over the original module and its copies
/// (the latest arrival and load, the earliest required time, the least slack).
///
/// A trial timed as units has no copies: a site is read in the unit that holds its module, the
/// top for a module that is no member of a block.
pub(super) fn site_times(
    env: &Env,
    trial: &mut Trial,
    sites: &[Boundary],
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
    prov: &mut craft_kernel::Lease<Timing>,
    fork: &Db,
    s: &Boundary,
    e: &ModuleNets,
) -> Result<Times, Diagnostic> {
    let mut leaf_nodes: Vec<u32> = s
        .leaves
        .iter()
        .map(|l| l.node().raw())
        .filter(|n| *n != 0)
        .collect();
    leaf_nodes.sort_unstable();
    leaf_nodes.dedup();
    let inputs: Vec<Lit> = leaf_nodes
        .iter()
        .map(|&n| with_net(e, Lit::new(craft_bit::NodeId::new(n), false)))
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
