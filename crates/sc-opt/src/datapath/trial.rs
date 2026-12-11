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
use sc_timing::codes::NET_NOT_TIMED;
use sc_timing::{GainView, Timing};

/// The times a region reads from a trial: arrivals of its operand nodes, required times and
/// loads of its outputs.
pub(super) struct Times {
    pub(super) arrive: BTreeMap<u32, Fs>,
    pub(super) required: Vec<Fs>,
    pub(super) load: Vec<f64>,
}

/// A trial map timed: the timer view, its table and the netlist design (`fork`).
pub(super) struct Trial {
    pub(super) prov: sc_kernel::Lease<Timing>,
    pub(super) fork: Db,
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
    let mut fork = {
        let _s = tracing::info_span!("dp_trial_fork").entered();
        db.fork()
    };
    let mut t = fork.begin();
    let mapped = {
        let _s = tracing::info_span!("dp_trial_map").entered();
        match map_design(bit, lib, libs, opts, &mut t) {
            Ok(m) => m,
            Err(diags) => {
                drop(t);
                return Err(fail_in(env, diags, "the trial map"));
            }
        }
    };
    {
        let _s = tracing::info_span!("dp_trial_commit").entered();
        let _ = t.commit("synth.datapath trial");
    }
    // The timing remap of the flow runs on the trial, so the times are those of the netlist that
    // the flow reaches and not of the first cover (which is slower by the rounds of the remap).
    {
        let _s = tracing::info_span!("dp_trial_remap").entered();
        crate::remap::run_rounds(&mut sc_kernel::Cx { db: &mut fork, env })?;
    }
    let nets = mapped.stats.lit_nets.clone();
    // The times are those of the step model of the flow (`step_model`: the delay of each arc
    // at its gain, a net above the gain target priced as an ideal buffer tree), not the tables
    // at the loads of a netlist that has no buffer trees and no sizing yet.
    let key = sc_timing::TimingKey::of(env)?;
    let mut prov = {
        let _s = tracing::info_span!("dp_trial_lease").entered();
        an.lease::<Timing>(&fork, env, (), key)?
    };
    {
        let _s = tracing::info_span!("dp_trial_gain").entered();
        prov.gain(&fork, env)?;
    }
    Ok(Trial { prov, fork, nets })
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
        let b = {
            let _s = tracing::info_span!("dp_site_boundary").entered();
            trial.prov.gain(&trial.fork, env)?.boundary(
                e.module,
                &[],
                &leaf_nets,
                &root_nets,
                &env.job,
            )?
        };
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use sc_api::knob::Knobs as _;
    use sc_bit::BModuleId;
    use sc_bit::NodeId;
    use sc_core::id::{InstId, ModuleId};
    use sc_core::names::NameLookup as _;

    use super::*;
    use crate::rewrite::fixtures::chain;

    fn lit(n: u32, c: bool) -> Lit {
        Lit::new(NodeId::new(n), c)
    }

    fn table(nets: Vec<(Lit, NetId)>) -> ModuleNets {
        ModuleNets {
            bit: BModuleId::new(0),
            module: ModuleId::new(0),
            nets,
            gates: vec![(lit(3, false), InstId::new(0))],
        }
    }

    /// The k-th ask for a literal is its k-th copy; more asks than copies read the last one;
    /// a literal without a row has no net.
    #[test]
    fn the_kth_ask_of_a_literal_reads_the_kth_copy() {
        let (a, b, c) = (NetId::new(1), NetId::new(2), NetId::new(3));
        let e = table(vec![
            (lit(2, false), a),
            (lit(3, false), b),
            (lit(3, false), c),
        ]);
        let asks = [
            lit(3, false),
            lit(2, false),
            lit(3, false),
            lit(3, false),
            lit(9, false),
        ];
        assert_eq!(
            copy_nets(&e, &asks),
            vec![Some(b), Some(a), Some(c), Some(c), None]
        );
    }

    fn timing() -> (sc_db::Db, Timing, sc_kernel::Env) {
        let (db, _, _) = chain(2);
        let mut c = sc_kernel::Ctx::new(sc_db::Db::new());
        let mut knobs = sc_api::knob::KnobValues::new();
        for d in sc_timing::TimingKnobs::defs()
            .into_iter()
            .chain(sc_timing::WireKnobs::defs())
        {
            knobs.insert(d.name.clone(), d.default.clone());
        }
        c.env.knobs = knobs;
        let t = Timing::new(&db, &c.env).unwrap();
        (db, t, c.env)
    }

    /// A net the timed netlist lacks is `TIM0824`, not a slack that reads as not negative; a
    /// literal without a net stays NaN and a net without a constraint is `+inf`.
    #[test]
    fn a_net_the_timed_netlist_lacks_is_tim0824() {
        let (db, mut t, env) = timing();
        let snap = db.snapshot();
        let n1 = (0..snap.design.nets.len())
            .map(NetId::new)
            .find(|&n| snap.design.name(*snap.design.nets.name.get(n.raw())) == "n1")
            .unwrap();
        let ok = table(vec![(lit(3, false), n1)]);
        let got = slack_in(
            t.gain(&db, &env).unwrap(),
            &ok,
            &[lit(3, false), lit(7, false)],
            &env.job,
        )
        .unwrap();
        assert_eq!(got[0], f64::INFINITY);
        assert!(got[1].is_nan());
        let bad = table(vec![(lit(3, false), NetId::new(9999))]);
        let e = slack_in(t.gain(&db, &env).unwrap(), &bad, &[lit(3, false)], &env.job).unwrap_err();
        assert_eq!(e.code().as_str(), "TIM0824", "{e:?}");
        assert!(e.message.contains("9999"), "{}", e.message);
    }
}
