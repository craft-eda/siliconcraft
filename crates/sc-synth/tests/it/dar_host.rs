//! The rewrite step of `&dc2` (`rw`, `rwz`) on the rewrite driver (`DarRewriteGen` on
//! `BitTarget`): the per-step ladder against the serial step on the 30 rows' inputs, the function
//! kept, the result the same at 1, 8 and 16 threads.
//!
//! The ladder: the serial steps of `compress2` before step `k` run on the input (each with its copy
//! in the order of a walk from the outputs), the state is committed and cloned. On one copy the
//! serial step `k` runs (with the session `replace` and without the visit of the first new gate:
//! the two departures that live in the serial loop), on the other the host step with every switch
//! on: waves of one root (a), the sets of the serial loop made at the visit (b) with its restart
//! rule (c), the sites in id order (f). After a copy of both in the order of a walk from the
//! outputs (j) the networks are equal up to renumbering. Then each switch is turned off alone and
//! the gates and levels it changes are printed.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests"
)]

use sc_api::live::Live;
use sc_bit::aiger::aig_to_module;
use sc_bit::flat::Serial;
use sc_bit::{BModuleId, BitIr};
use sc_logic::dar::{DarStep, RECYCLE_EVERY, RwrParams, SerialOpts, dar_rewrite_with, dar_step_in};
use sc_logic::fixtures::dc2_inputs;
use sc_logic::inc::IncAig;
use sc_logic::net::from_aig;
use sc_logic::{AigOps, AigPackage, BitNet, Edit, Faults, Network, Storage, depth, isomorphic};
use sc_pass::Pass;
use sc_pass::rewrite::{RoundCfg, run_round};
use sc_synth::LogicCommand;
use sc_synth::rewrite::{BitCfg, BitTarget, DarRewriteGen};

use super::logic_command::{env, live_gates, random_module, subject, with_roles};
use super::rewrite_host::{array_region, truth};
use sc_core::id::DpRegionId;

/// The steps of `Dar_ManCompress2` after the copies: (step, level rule, zeros).
pub(crate) const SCRIPT: [(DarStep, bool, bool); 9] = [
    (DarStep::Rewrite, false, false),
    (DarStep::Refactor, true, false),
    (DarStep::Balance, true, false),
    (DarStep::Rewrite, true, false),
    (DarStep::Rewrite, true, true),
    (DarStep::Balance, true, false),
    (DarStep::Refactor, true, true),
    (DarStep::Rewrite, true, true),
    (DarStep::Balance, true, false),
];

/// The rewrite steps of the script (1-based index in [`SCRIPT`]).
const RW_STEPS: [usize; 4] = [1, 4, 5, 8];

/// The module `m` of `ir` after the four copies and the steps before step `k` of the script,
/// committed.
pub(crate) fn prepare(ir: &mut BitIr, m: BModuleId, k: usize) {
    let (mut net, _) = BitNet::open_with(ir, m, &Serial, Faults::default()).unwrap();
    for _ in 0..4 {
        net.aig_dup_dfs();
    }
    for &(step, level, zeros) in &SCRIPT[..k - 1] {
        dar_step_in(&mut net, step, level, zeros);
    }
    net.commit().unwrap();
}

/// The input as a committed module after the four copies and the steps before step `k`.
fn state(x: &IncAig, k: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let (m, _) = aig_to_module(&x.to_aig(), &mut ir, "m").unwrap();
    prepare(&mut ir, m, k);
    (ir, m)
}

/// Which departures the host step has removed.
#[derive(Clone, Copy)]
pub(crate) struct Switches {
    /// (a) waves of one root.
    pub(crate) wave_one: bool,
    /// (b) and (c) the sets of the serial loop, with its restart rule every `recycle` roots.
    pub(crate) lazy_sets: Option<u32>,
    /// (f) sites in id order.
    pub(crate) by_id: bool,
}

impl Switches {
    pub(crate) const ALL: Switches = Switches {
        wave_one: true,
        lazy_sets: Some(RECYCLE_EVERY),
        by_id: true,
    };
}

/// The host step on `ir`, then the copy in the order of a walk from the outputs. Returns the gates
/// and levels and the counters of the round.
pub(crate) fn host_step(
    ir: &mut BitIr,
    m: BModuleId,
    p: RwrParams,
    sw: Switches,
) -> (BitNet<&mut BitIr>, sc_pass::rewrite::RoundOut<u32>) {
    let mut t = BitTarget::open(ir, m, BitCfg::default(), &[]).unwrap();
    Edit::cleanup(t.net_mut());
    if p.update_level {
        t.net_mut().start_reverse_levels();
    }
    let t = t.without_cuts();
    let mut t = match sw.lazy_sets {
        Some(r) => t.with_dar_lazy_sets(r),
        None => t.with_dar_bank().unwrap(),
    };
    let mut g = DarRewriteGen::new(p);
    g.sites_by_id = sw.by_id;
    let cfg = RoundCfg {
        claim_wave: if sw.wave_one { 1 } else { 256 },
    };
    let out = run_round(&mut t, &g, &Live::none(), None, &cfg).unwrap();
    let mut net = t.into_checked_net().unwrap();
    net.aig_dup_dfs();
    (net, out)
}

pub(crate) fn serial_step(
    ir: &mut BitIr,
    m: BModuleId,
    p: RwrParams,
    o: SerialOpts,
) -> BitNet<&mut BitIr> {
    let (mut net, _) = BitNet::open_with(ir, m, &Serial, Faults::default()).unwrap();
    dar_rewrite_with(&mut net, p, o);
    net
}

fn rows<S: Storage>(n: &S) -> (u32, u32) {
    (n.num_ands(), depth(n))
}

/// The serial loop with the two departures of its own, `session_replace` and no visit of the
/// first new gate, is the host with every switch on, up to renumbering.
pub(crate) const VARIANT: SerialOpts = SerialOpts {
    session_replace: true,
    visit_first_new: false,
    recycle_every: RECYCLE_EVERY,
};

#[test]
fn the_host_step_with_every_switch_on_is_the_serial_step_up_to_renumbering() {
    let (mut checked, mut changed) = (0, 0);
    for (name, aig) in dc2_inputs() {
        for k in RW_STEPS {
            let (_, level, zeros) = SCRIPT[k - 1];
            let p = RwrParams {
                update_level: level,
                use_zeros: zeros,
            };
            let (ir, m) = state(&from_aig(&aig).unwrap(), k);
            let (mut a, mut b) = (ir.clone(), ir);
            let want = serial_step(&mut a, m, p, VARIANT);
            let (got, out) = host_step(&mut b, m, p, Switches::ALL);
            assert_eq!(out.refused_at_splice, 0, "{name} step {k}");
            assert!(
                isomorphic(&got, &want),
                "{name} step {k}: {:?} {:?}",
                rows(&got),
                rows(&want)
            );
            changed += usize::from(out.spliced > 0);
            checked += 1;
        }
    }
    assert_eq!(checked, 30 * 4);
    assert!(changed > 0, "the steps changed nothing");
}

/// The restart rule: with a period of 7 roots both loops restart the cut memory at the same
/// roots, and the results are equal.
#[test]
fn the_restart_rule_of_the_serial_loop_is_the_host_with_lazy_sets() {
    for (name, aig) in dc2_inputs().into_iter().take(12) {
        let p = RwrParams {
            update_level: false,
            use_zeros: false,
        };
        let (ir, m) = state(&from_aig(&aig).unwrap(), 1);
        let (mut a, mut b) = (ir.clone(), ir);
        let o = SerialOpts {
            recycle_every: 7,
            ..VARIANT
        };
        let want = serial_step(&mut a, m, p, o);
        let sw = Switches {
            lazy_sets: Some(7),
            ..Switches::ALL
        };
        let (got, _) = host_step(&mut b, m, p, sw);
        assert!(isomorphic(&got, &want), "{name}");
    }
}

/// Every switch off alone: the gates and levels after the step, against the variant of the
/// serial loop. Printed (run with `--nocapture`); no check of the function here (the function tests are below).
#[test]
fn each_departure_alone_changes_the_rows() {
    let names = [
        "(a) waves of 256",
        "(b) sets from the bank",
        "(f) sites by level",
    ];
    let mut sum = [(0i64, 0i64); 4];
    for (_, aig) in dc2_inputs().into_iter().step_by(3) {
        for k in RW_STEPS {
            let (_, level, zeros) = SCRIPT[k - 1];
            let p = RwrParams {
                update_level: level,
                use_zeros: zeros,
            };
            let (ir, m) = state(&from_aig(&aig).unwrap(), k);
            let mut a = ir.clone();
            let base = rows(&serial_step(&mut a, m, p, VARIANT));
            let variants = [
                Switches {
                    wave_one: false,
                    ..Switches::ALL
                },
                Switches {
                    lazy_sets: None,
                    ..Switches::ALL
                },
                Switches {
                    by_id: false,
                    ..Switches::ALL
                },
            ];
            for (i, sw) in variants.into_iter().enumerate() {
                let mut b = ir.clone();
                let (net, _) = host_step(&mut b, m, p, sw);
                let r = rows(&net);
                sum[i].0 += i64::from(r.0) - i64::from(base.0);
                sum[i].1 += i64::from(r.1) - i64::from(base.1);
            }
            // (i): the serial loop that visits the first new gate
            let mut c = ir.clone();
            let r = rows(&serial_step(
                &mut c,
                m,
                p,
                SerialOpts {
                    visit_first_new: true,
                    ..VARIANT
                },
            ));
            sum[3].0 += i64::from(r.0) - i64::from(base.0);
            sum[3].1 += i64::from(r.1) - i64::from(base.1);
        }
    }
    for (n, s) in names.iter().chain(&["(i) first new gate visited"]).zip(sum) {
        println!("departure {n}: gates {:+}, levels {:+}", s.0, s.1);
    }
}

/// The function of random modules with XOR rows is kept and the text is the same at 1, 8 and 16
/// threads.
#[test]
fn the_host_keeps_the_function_and_is_the_same_text_at_any_thread_count() {
    let mut spliced = 0;
    for seed in 1..=10u64 {
        let (ir, m, _) = random_module(seed, 11, 700, 8);
        let want = truth(&ir, m);
        for (zeros, level) in [(false, false), (false, true), (true, true)] {
            let run = || {
                let mut s = subject(ir.clone(), 0);
                let mut pass = LogicCommand::dar_rewrite(RwrParams {
                    update_level: level,
                    use_zeros: zeros,
                });
                pass.run(&mut s, &mut env()).unwrap();
                (
                    sc_bit::text::print(&s.ir, &sc_db::Db::new().snapshot().design),
                    s.ir,
                    pass.report.spliced,
                )
            };
            let (t1, after, n) = sc_kernel::run_at(1, run).unwrap();
            assert_eq!(truth(&after, m), want, "seed {seed}");
            spliced += n;
            for th in [8, 16] {
                let (t, _, n2) = sc_kernel::run_at(th, run).unwrap();
                assert_eq!((t, n2), (t1.clone(), n), "seed {seed} {th} threads");
            }
        }
    }
    assert!(spliced > 0);
}

fn dar_pass(zeros: bool) -> LogicCommand {
    LogicCommand::dar_rewrite(RwrParams {
        update_level: true,
        use_zeros: zeros,
    })
}

/// Roles of an arithmetic region stay, the function is kept and no role is dropped at the commit.
#[test]
fn the_host_keeps_the_roles_and_the_function_of_modules_with_roles() {
    let mut spliced = 0;
    for seed in 1..=12u64 {
        let (ir, m) = with_roles(seed);
        let want = truth(&ir, m);
        let roles = ir.arith_ports(m, DpRegionId::new(0)).len();
        let mut s = subject(ir, 1);
        let mut pass = dar_pass(false);
        pass.run(&mut s, &mut env()).unwrap();
        spliced += pass.report.spliced;
        assert_eq!(pass.report.roles_dropped, 0, "seed {seed}");
        assert_eq!(
            s.ir.arith_ports(m, DpRegionId::new(0)).len(),
            roles,
            "seed {seed}"
        );
        assert_eq!(truth(&s.ir, m), want, "seed {seed}");
    }
    assert!(spliced > 0);
}

/// The gates of a region with an array read are frozen: the host leaves them alone.
#[test]
fn the_host_leaves_a_frozen_region_alone() {
    let (ir, m) = array_region();
    let mut s = subject(ir, 1);
    dar_pass(false).run(&mut s, &mut env()).unwrap();
    assert_eq!(live_gates(&s.ir, m), 6);
}

/// After a pass the ids of the stored body are not topological: a replacement has a higher id than
/// the readers it was given. The sites by level put every gate after its fanins; the sites by id
/// (the fault `dar_sites_by_id`) visit a reader before a fanin with a higher id.
#[test]
fn the_sites_by_level_follow_the_fanins_where_the_ids_do_not() {
    let (ir0, m, pool) = random_module(7, 6, 400, 2);
    let mut ir = ir0;
    for (i, l) in pool.iter().enumerate().skip(6).step_by(2) {
        ir.add_output(m, &format!("p{i}"), 0, *l).unwrap();
    }
    let mut s = subject(ir, 0);
    dar_pass(false).run(&mut s, &mut env()).unwrap();
    let mut ir = s.ir;
    let m = ir.modules()[0];
    let t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let order = |by_id: bool| {
        let mut sites = t.dar_sites(by_id);
        sites.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        sites.into_iter().map(|s| s.0).collect::<Vec<u32>>()
    };
    // readers visited before a fanin that is a site too
    let inversions = |o: &[u32]| {
        let at: std::collections::BTreeMap<u32, usize> =
            o.iter().enumerate().map(|(i, &n)| (n, i)).collect();
        o.iter()
            .filter(|&&n| {
                t.net().gate_of(n).is_some_and(|g| {
                    g.fanins
                        .iter()
                        .any(|f| at.get(&f.node()).is_some_and(|&j| j > at[&n]))
                })
            })
            .count()
    };
    assert_eq!(inversions(&order(false)), 0, "by level");
    assert!(
        inversions(&order(true)) > 0,
        "by id: a reader before its higher fanin"
    );
}
