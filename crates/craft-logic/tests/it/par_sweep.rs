//! The parallel sweeper: the same network at any thread count, the network of `fraig` where
//! every call is decided, no merge without a proof, the shards cut by cost only.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test helpers: the sizes are small and a failure is the test failing"
)]

use craft_bit::BitIr;
use craft_kernel::{Job, run_at};
use craft_logic::inc::IncAig;
use craft_logic::net::{NetError, from_aig};
use craft_logic::parity::{Compare, Verdict, data_dir, equivalent, run};
use craft_logic::{
    FraigParams, Kind, LocalLit, ParParams, ParStats, SweepError, SweepStats, fraig_in, isomorphic,
    par_fraig_in,
};

use craft_logic::BitNet;
use craft_logic::prelude::*;

use super::build::Mod;

/// The network after a sweep and its counts.
#[derive(Debug)]
struct Swept<S> {
    xag: IncAig,
    stats: S,
}

fn par(x: &IncAig, p: &ParParams) -> Swept<ParStats> {
    par_with(x, p, &Job::default()).unwrap()
}

fn par_with(x: &IncAig, p: &ParParams, job: &Job) -> Result<Swept<ParStats>, SweepError> {
    let mut y = x.clone();
    let stats = par_fraig_in(&mut y, p, job)?;
    Ok(Swept { xag: y, stats })
}

fn fraig(x: &IncAig, p: &FraigParams, job: &Job) -> Result<Swept<SweepStats>, SweepError> {
    let mut y = x.clone();
    let stats = fraig_in(&mut y, p, job)?;
    Ok(Swept { xag: y, stats })
}

fn xorshift(s: &mut u64) -> u64 {
    *s ^= *s << 13;
    *s ^= *s >> 7;
    *s ^= *s << 17;
    *s
}

/// A random network of about `gates` gates over `inputs` inputs with planted redundancy:
/// re-associated copies of gates (equal, different structure) and wide ANDs next to the same
/// AND without one operand (equal on all but a few patterns).
fn redundant_net(seed: u64, inputs: u32, gates: usize) -> IncAig {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut x = IncAig::new(inputs);
    let ins: Vec<LocalLit> = (0..inputs).map(|i| x.input(i)).collect();
    let mut pool = ins.clone();
    grow(&mut x, &mut s, &mut pool, &ins, gates);
    for (k, &l) in pool.iter().enumerate().skip(ins.len()) {
        if k % 5 == 0 {
            x.add_output(l);
        }
    }
    x.cleanup_dangling()
}

/// [`redundant_net`] as many independent blocks of `block` gates, each over 24 of the inputs:
/// cones stay as small as in a design of modules, so the work grows with the network.
pub(crate) fn blocked_net(seed: u64, inputs: u32, gates: usize, block: usize) -> IncAig {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut x = IncAig::new(inputs);
    let mut left = gates;
    while left > 0 {
        let ins: Vec<LocalLit> = (0..24)
            .map(|_| x.input((xorshift(&mut s) % u64::from(inputs)) as u32))
            .collect();
        let mut pool = ins.clone();
        let n = block.min(left);
        grow(&mut x, &mut s, &mut pool, &ins, n);
        for (k, &l) in pool.iter().enumerate().skip(ins.len()) {
            if k % 5 == 0 {
                x.add_output(l);
            }
        }
        left -= n;
    }
    x.cleanup_dangling()
}

/// Adds about `gates` gates to `pool` (the literals a new gate may read, `ins` the inputs of the
/// wide ANDs).
fn grow(x: &mut IncAig, s: &mut u64, pool: &mut Vec<LocalLit>, ins: &[LocalLit], gates: usize) {
    let target = pool.len() + gates;
    let pick = |s: &mut u64, pool: &[LocalLit]| {
        let span = pool.len().min(300);
        let l = pool[pool.len() - 1 - (xorshift(s) % span as u64) as usize];
        l.not_if(xorshift(s) & 1 == 1)
    };
    while pool.len() < target {
        match xorshift(s) % 8 {
            0 => {
                let l = pick(s, pool);
                if let Some(g) = x.gate_of(l.node()) {
                    let (f0, f1) = (g.fanins[0], g.fanins[1]);
                    let inner_gate = x.gate_of(f0.node());
                    let new = match (g.kind, inner_gate) {
                        (Kind::And, Some(h)) if !f0.is_compl() && h.kind == Kind::And => {
                            let inner = x.and(h.fanins[1], f1);
                            Some(x.and(h.fanins[0], inner))
                        }
                        _ => None,
                    };
                    if let Some(n) = new {
                        pool.push(n.not_if(l.is_compl()));
                    }
                }
            }
            1 => {
                let k = 10 + (xorshift(s) % 6) as usize;
                let ops: Vec<LocalLit> = (0..k)
                    .map(|_| {
                        ins[(xorshift(s) % ins.len() as u64) as usize].not_if(xorshift(s) & 1 == 1)
                    })
                    .collect();
                let chain = |skip: Option<usize>, x: &mut IncAig| {
                    let mut f = LocalLit::TRUE;
                    for (i, &o) in ops.iter().enumerate() {
                        if Some(i) != skip {
                            f = x.and(f, o);
                        }
                    }
                    f
                };
                let skip = (xorshift(s) % k as u64) as usize;
                let (a, b) = (chain(None, x), chain(Some(skip), x));
                pool.push(a);
                pool.push(b);
            }
            _ => {
                let (a, b) = (pick(s, pool), pick(s, pool));
                let g = x.and(a, b);
                pool.push(g);
            }
        }
    }
}

fn dump(x: &IncAig) -> String {
    format!(
        "{:?} {:?} {}",
        x.gates().collect::<Vec<_>>(),
        x.outputs(),
        x.num_inputs()
    )
}

/// Equal on 512 seeded patterns: the function is kept.
fn same_on_patterns(a: &IncAig, b: &IncAig) {
    let mut s = 0xDEAD_BEEF_u64;
    let ins: Vec<Vec<u64>> = (0..a.num_inputs())
        .map(|_| (0..8).map(|_| xorshift(&mut s)).collect())
        .collect();
    assert_eq!(a.simulate(&ins), b.simulate(&ins));
}

fn blind() -> FraigParams {
    FraigParams {
        words: 1,
        rounds: 0,
        gen_iters: 0,
        ..FraigParams::default()
    }
}

fn at(threads: usize, x: &IncAig, p: &ParParams) -> (String, ParStats) {
    run_at(threads, || {
        let s = par(x, p);
        (dump(&s.xag), s.stats)
    })
    .unwrap()
}

#[test]
fn the_result_is_the_same_at_1_8_and_16_threads() {
    for (seed, gates, fp) in [
        (1, 5_000, FraigParams::default()),
        (2, 5_000, blind()),
        (3, 12_000, FraigParams::default()),
    ] {
        let x = redundant_net(seed, 64, gates);
        assert!(x.num_gates() > 5_000, "{}", x.num_gates());
        let p = ParParams {
            fraig: fp,
            shard_cost: 16_000,
            cex_cap: 16,
        };
        let one = at(1, &x, &p);
        assert!(one.1.shards > 4 && one.1.sweep.proved > 0, "{:?}", one.1);
        for t in [8, 16] {
            assert_eq!(at(t, &x, &p), one, "seed {seed} at {t} threads");
        }
        if seed != 1 {
            continue;
        }
        let s = par(&x, &p);
        same_on_patterns(&x, &s.xag);
        assert!(s.xag.num_gates() < x.num_gates());
    }
}

#[test]
fn blind_simulation_makes_counter_examples_and_rounds() {
    let x = redundant_net(9, 64, 4_000);
    let p = ParParams {
        fraig: blind(),
        shard_cost: 1_000,
        cex_cap: 4,
    };
    let s = par(&x, &p);
    assert!(s.stats.sweep.disproved > 0, "{:?}", s.stats);
    assert!(s.stats.rounds > 1, "{:?}", s.stats);
    assert!(s.stats.deferred > 0, "{:?}", s.stats);
    assert_eq!(s.stats.sweep.open, 0);
    same_on_patterns(&x, &s.xag);
    // The same network as the serial sweep, whose calls are all decided too.
    let f = fraig(&x, &blind(), &Job::default()).unwrap();
    assert!(isomorphic(&s.xag, &f.xag));
}

fn or(x: &mut IncAig, a: LocalLit, b: LocalLit) -> LocalLit {
    x.and(a.not(), b.not()).not()
}

fn xor(x: &mut IncAig, a: LocalLit, b: LocalLit) -> LocalLit {
    let (l, r) = (x.and(a, b.not()), x.and(a.not(), b));
    or(x, l, r)
}

/// The AND of `v` as a balanced tree: with twelve inputs it is 1 on one row of 4096, so the 65
/// patterns of a blind simulation leave it with the signature of the constant.
fn rare_and(x: &mut IncAig, v: &[LocalLit]) -> LocalLit {
    if v.len() == 1 {
        return v[0];
    }
    let (l, r) = v.split_at(v.len() / 2);
    let (l, r) = (rare_and(x, l), rare_and(x, r));
    x.and(l, r)
}

/// One shard, one counter-example allowed. The first pair of the constant class ends in a
/// counter-example that makes a rare node 1, and that row also separates `z ^ r` from `z` and
/// `w ^ r` from `w`, classes that the shard has not called. The counter-example is written into
/// the pattern words, and a node whose pair is next ready is checked against it (`Man::local_repr`,
/// `Cec4_ManFindRepr`): it has no representative any more and is done without a call, so the
/// next round does not call their pairs. Without the check (`par_sweep_no_local_check`) every
/// candidate is called.
#[test]
fn a_counter_example_splits_the_classes_that_are_not_called_yet() {
    let mut x = IncAig::new(14);
    let (z, w) = (x.input(0), x.input(1));
    let v: Vec<LocalLit> = (2..14).map(|i| x.input(i)).collect();
    let r = rare_and(&mut x, &v);
    let (a, b) = (xor(&mut x, z, r), xor(&mut x, w, r));
    x.add_output(a);
    x.add_output(b);
    let p = ParParams {
        fraig: blind(),
        shard_cost: u64::MAX,
        cex_cap: 1,
    };
    let s = par(&x, &p);
    assert!(s.stats.deferred > 0, "{:?}", s.stats);
    // Every candidate is a false pair; the counter-examples split most of them before they are
    // called (the parent scheme calls all eight).
    assert_eq!(s.stats.sweep.candidates, 8, "{:?}", s.stats);
    assert_eq!(s.stats.sweep.sat_calls, 4, "{:?}", s.stats);
    assert!(s.stats.local_checks > 0, "{:?}", s.stats);
    assert_eq!(s.xag.num_gates(), x.num_gates());
    let mut y = x.clone();
    y.aux_mut().faults.par_sweep_no_local_check = true;
    let n = par_fraig_in(&mut y, &p, &Job::default()).unwrap();
    assert_eq!(n.local_checks, 0, "{n:?}");
    assert_eq!(n.sweep.sat_calls, 8, "{n:?}");
}

/// The proofs of a later round read the merges of the earlier ones: `a` is 0 because two products
/// of 4-bit numbers added in two orders are equal, a proof of some conflicts. One shard, one
/// counter-example: the first round proves `0 = a` and ends in the counter-example of a rare
/// node. The nodes that read `a` are then read through the merge (`through_merges` counts them),
/// where the fault `par_sweep_plain_view` reads the network as it was and counts none. This
/// asserts the counter only: whether a proof is cheaper on the reduced network is not measured
/// here.
#[test]
fn the_proofs_read_the_network_reduced_by_the_merges() {
    let mut x = IncAig::new(40);
    let xs: Vec<LocalLit> = (0..4).map(|i| x.input(i)).collect();
    let ys: Vec<LocalLit> = (4..8).map(|i| x.input(i)).collect();
    let (m1, m2) = (
        product(&mut x, &xs, &ys, false),
        product(&mut x, &xs, &ys, true),
    );
    let mut a = LocalLit::FALSE;
    for k in 0..8 {
        let d = xor(&mut x, m1[k], m2[k]);
        a = or(&mut x, a, d);
    }
    let v: Vec<LocalLit> = (8..20).map(|i| x.input(i)).collect();
    let r = rare_and(&mut x, &v);
    let mut big = x.input(20);
    for i in 21..36 {
        let next = x.input(i);
        big = xor(&mut x, big, next);
    }
    let ab = x.and(a, big);
    let h = x.and(x.input(36), x.input(37));
    let g = xor(&mut x, h, ab);
    x.add_output(g);
    x.add_output(r);
    let at = |conflicts: u64, plain: bool| {
        let p = ParParams {
            fraig: FraigParams {
                conflicts: Some(conflicts),
                ..blind()
            },
            shard_cost: u64::MAX,
            cex_cap: 1,
        };
        let mut y = x.clone();
        y.aux_mut().faults.par_sweep_plain_view = plain;
        par_fraig_in(&mut y, &p, &Job::default()).unwrap()
    };
    let (red, plain) = (at(100, false), at(100, true));
    assert!(red.rounds > 1, "{red:?}");
    assert!(red.through_merges > 0, "{red:?}");
    assert_eq!(plain.through_merges, 0, "{plain:?}");
    // with a budget that proves everything the two read the same proofs
    let (red, plain) = (at(1_000_000, false), at(1_000_000, true));
    assert_eq!(red.sweep.proved, plain.sweep.proved, "{red:?} {plain:?}");
}

#[test]
fn the_shards_do_not_depend_on_the_thread_count() {
    let x = redundant_net(5, 64, 3_000);
    let p = ParParams {
        shard_cost: 300,
        ..ParParams::default()
    };
    let a = at(1, &x, &p);
    let b = at(7, &x, &p);
    assert_eq!(a.1.shards, b.1.shards);
    assert_eq!(a.1.rounds, b.1.rounds);
    assert!(a.1.shards > 8);
    let wide = ParParams {
        shard_cost: 1 << 30,
        ..p
    };
    assert!(at(1, &x, &wide).1.shards < a.1.shards);
}

fn ours(aig: &craft_aiger::Aig) -> Result<IncAig, NetError> {
    let x = from_aig(aig)?;
    par_with(&x, &ParParams::default(), &Job::default())
        .map(|s| s.xag)
        .map_err(|e| NetError(e.to_string()))
}

fn ours_small_shards(aig: &craft_aiger::Aig) -> Result<IncAig, NetError> {
    let x = from_aig(aig)?;
    let p = ParParams {
        shard_cost: 4,
        cex_cap: 1,
        ..ParParams::default()
    };
    par_with(&x, &p, &Job::default())
        .map(|s| s.xag)
        .map_err(|e| NetError(e.to_string()))
}

#[test]
fn the_nine_parity_rows_give_the_network_of_the_serial_sweep() {
    type Ours = fn(&craft_aiger::Aig) -> Result<IncAig, NetError>;
    for f in [ours as Ours, ours_small_shards as Ours] {
        let reports = run(&data_dir(), "fraig", Compare::Isomorphic, &f).unwrap();
        assert_eq!(reports.len(), 9);
        for r in &reports {
            assert_eq!(r.ours, r.reference, "{}: node count against ABC", r.name);
            assert_eq!(r.verdict, Verdict::Isomorphic, "{}", r.name);
        }
    }
}

/// `(a & b) & c` and `a & (b & c)`.
fn cones() -> IncAig {
    let mut x = IncAig::new(3);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and(a, b);
    let o1 = x.and(ab, c);
    let bc = x.and(b, c);
    let o2 = x.and(a, bc);
    x.add_output(o1);
    x.add_output(o2);
    x
}

#[test]
fn a_pair_the_budget_leaves_open_is_counted_and_never_merged() {
    let p = ParParams {
        fraig: FraigParams {
            conflicts: Some(0),
            ..FraigParams::default()
        },
        ..ParParams::default()
    };
    let s = par(&cones(), &p);
    assert_eq!(s.stats.sweep.open, 1, "{:?}", s.stats);
    assert_eq!(s.stats.sweep.proved, 0);
    assert_eq!(s.xag.num_gates(), 4);
    // And on a large network: the open pairs are counted.
    let x = redundant_net(11, 64, 6_000);
    let s = par(&x, &p);
    assert!(s.stats.sweep.open > 0, "{:?}", s.stats);
    // The pairs next to an open one get a tenth of the budget, at least one conflict, and some
    // of them are proved with it.
    assert!(s.stats.reduced_budget > 0, "{:?}", s.stats);
    same_on_patterns(&x, &s.xag);
}

/// The AND of 16 inputs and of the first 15: equal on all but one row of 65536.
fn nearly_equal() -> IncAig {
    let mut x = IncAig::new(16);
    let mut f = x.input(0);
    let mut g = LocalLit::TRUE;
    for i in 1..16 {
        f = x.and(f, x.input(i));
        if i == 14 {
            g = f;
        }
    }
    x.add_output(f);
    x.add_output(g);
    x
}

#[test]
fn a_pair_that_differs_is_not_merged() {
    let x = nearly_equal();
    let p = ParParams {
        fraig: blind(),
        ..ParParams::default()
    };
    let s = par(&x, &p);
    assert!(s.stats.sweep.disproved >= 1, "{:?}", s.stats);
    let (eq, exhaustive) = equivalent(&x, &s.xag).unwrap();
    assert!(exhaustive && eq);
    assert_eq!(s.xag.num_gates(), x.num_gates());
}

#[test]
fn nodes_with_another_tag_are_not_merged() {
    let mut m = Mod::new(3);
    let (a, b, c) = (m.input(0), m.input(1), m.input(2));
    let ab = m.and_tagged(a, b, 1);
    let o1 = m.and_tagged(ab, c, 1);
    let bc = m.and_tagged(b, c, 2);
    let o2 = m.and_tagged(a, bc, 2);
    m.add_output(o1);
    m.add_output(o2);
    let mut x = m.net();
    let stats = par_fraig_in(&mut x, &ParParams::default(), &Job::default()).unwrap();
    assert_eq!(craft_logic::reachable_gates(&x), 4);
    assert_eq!(stats.sweep.tag_skipped, 1);
    assert_eq!(stats.sweep.proved, 0);
}

#[test]
fn the_job_error_is_passed_up() {
    let job = Job::new(Some(0));
    match par_with(&cones(), &ParParams::default(), &job)
        .err()
        .unwrap()
    {
        SweepError::Job(d) => assert_eq!(d.code().as_str(), "KRN0002"),
        SweepError::Sim(e) | SweepError::Stalled(e) => panic!("{e}"),
    }
    let job = Job::default();
    job.cancel();
    match par_with(&cones(), &ParParams::default(), &job)
        .err()
        .unwrap()
    {
        SweepError::Job(d) => assert_eq!(d.code().as_str(), "KRN0003"),
        SweepError::Sim(e) | SweepError::Stalled(e) => panic!("{e}"),
    }
}

// The measurement of the parallel sweep on a generated network. Run by hand, in release:
// `SC_PAR_GATES=1000000 SC_PAR_THREADS=1,16 cargo nextest run --release -p craft-logic
// --run-ignored only --no-capture measure_par_sweep`.

fn task_times() -> Vec<(String, u64)> {
    let mut v = Vec::new();
    if let Ok(d) = std::fs::read_dir("/proc/self/task") {
        for e in d.flatten() {
            let t = e.file_name().to_string_lossy().into_owned();
            let ns = std::fs::read_to_string(format!("/proc/self/task/{t}/schedstat"))
                .ok()
                .and_then(|s| s.split_whitespace().next()?.parse().ok());
            if let Some(ns) = ns {
                v.push((t, ns));
            }
        }
    }
    v.sort();
    v
}

/// User plus system CPU seconds of the process, threads that ended included.
fn proc_cpu() -> f64 {
    let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let rest = s.rsplit(')').next().unwrap_or("");
    let f: Vec<&str> = rest.split_whitespace().collect();
    let tick = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    (tick(11) + tick(12)) / 100.0
}

fn status_kb(key: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .unwrap_or_default()
        .lines()
        .find(|l| l.starts_with(key))
        .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
        .unwrap_or(0)
}

#[test]
#[ignore = "a measurement, run by hand"]
#[allow(
    clippy::disallowed_methods,
    clippy::print_stderr,
    clippy::cast_precision_loss,
    reason = "a measurement: wall time, a sampler thread, numbers on stderr"
)]
fn measure_par_sweep() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let env = |k: &str| std::env::var(k).ok();
    let gates: usize = env("SC_PAR_GATES")
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000);
    let threads: Vec<usize> = env("SC_PAR_THREADS")
        .unwrap_or_else(|| "1,16".into())
        .split(',')
        .filter_map(|s| s.parse().ok())
        .collect();
    let cost: u64 = env("SC_PAR_SHARD")
        .and_then(|s| s.parse().ok())
        .unwrap_or(ParParams::default().shard_cost);
    // `SC_PAR_KIND=deep`: one block, so the cones grow with the network
    let x = if env("SC_PAR_KIND").as_deref() == Some("deep") {
        redundant_net(7, 256, gates)
    } else {
        blocked_net(7, 256, gates, 2_000)
    };
    eprintln!("network: {} gates", x.num_gates());
    let p = ParParams {
        shard_cost: cost,
        ..ParParams::default()
    };
    for t in threads {
        let load = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
        let cpu0 = proc_cpu();
        let stop = AtomicBool::new(false);
        let t0 = std::time::Instant::now();
        let (res, hist) = std::thread::scope(|sc| {
            let sampler = sc.spawn(|| {
                let mut hist = vec![0u32; 65];
                let mut last = task_times();
                while !stop.load(Ordering::Relaxed) {
                    std::thread::sleep(std::time::Duration::from_millis(2));
                    let now = task_times();
                    let busy = now
                        .iter()
                        .filter(|(id, ns)| {
                            last.iter()
                                .find(|(i, _)| i == id)
                                .is_some_and(|(_, o)| ns > o)
                        })
                        .count()
                        .saturating_sub(1);
                    hist[busy.min(64)] += 1;
                    last = now;
                }
                hist
            });
            let r = run_at(t, || {
                let s = par(&x, &p);
                (s.xag.num_gates(), s.stats)
            })
            .unwrap();
            stop.store(true, Ordering::Relaxed);
            (r, sampler.join().unwrap())
        });
        let wall = t0.elapsed().as_secs_f64();
        let cpu = proc_cpu() - cpu0;
        let active: u32 = hist[1..].iter().sum();
        eprintln!(
            "threads {t}: wall {wall:.2}s cpu {cpu:.2}s efficiency {:.2} one-thread share {:.2} peak RSS {} MB load {}",
            cpu / (wall * t as f64),
            f64::from(hist[1]) / f64::from(active.max(1)),
            status_kb("VmHWM:") / 1024,
            load.trim()
        );
        eprintln!("  result {} gates, {:?}", res.0, res.1);
    }
}

/// A call next to an open pair gets a tenth of the budget, and a call far from one the whole
/// budget (`Cec4_ManSolveTwo`). `product_net(4)` at a budget of 50 conflicts: the pairs that need
/// more are open, and the pairs above them are called in a later round with 5. Two faults
/// each give them the whole budget: the one that ignores open nodes (`full_budget_near_open`) and
/// the one that forgets the open nodes of the earlier rounds (`failed_in_shard_only`: the readers
/// of an open pair are called in the rounds after it, so only the flag that the earlier rounds
/// left knows it, not the open nodes of the shard's own calls). The flag is of the gate of the new
/// network, as `vFails` is, so a node with the key of an open node has it too.
#[test]
fn a_call_next_to_an_open_pair_gets_a_tenth_of_the_budget() {
    let x = product_net(4);
    let p = ParParams {
        fraig: FraigParams {
            conflicts: Some(50),
            ..FraigParams::default()
        },
        shard_cost: u64::MAX,
        cex_cap: 1,
    };
    let run = |f: &dyn Fn(&mut craft_logic::Faults)| {
        let mut y = x.clone();
        f(&mut y.aux_mut().faults);
        par_fraig_in(&mut y, &p, &Job::default()).unwrap()
    };
    let tenth = run(&|_| ());
    assert!(tenth.sweep.open > 0 && tenth.rounds > 1, "{tenth:?}");
    assert!(tenth.reduced_budget > 0, "{tenth:?}");
    for fault in [
        (|f: &mut craft_logic::Faults| f.par_sweep_full_budget_near_open = true)
            as fn(&mut craft_logic::Faults),
        |f| f.par_sweep_failed_in_shard_only = true,
    ] {
        let full = run(&fault);
        assert_eq!(full.reduced_budget, 0, "{full:?}");
        assert!(full.sweep.proved > tenth.sweep.proved, "{tenth:?} {full:?}");
    }
}

/// Two copies of a chain of 40 gates over two cones that are equal and built differently
/// (`cones`): one proof makes the 40 pairs above it the same gates in the hashed network.
fn duplicated_chain() -> IncAig {
    let mut x = IncAig::new(43);
    let (a, b, c) = (x.input(0), x.input(1), x.input(2));
    let ab = x.and(a, b);
    let mut p = x.and(ab, c);
    let bc = x.and(b, c);
    let mut q = x.and(a, bc);
    for k in 3..43 {
        let v = x.input(k);
        p = x.and(p, v);
        q = x.and(q, v);
        x.add_output(p);
        x.add_output(q);
    }
    x
}

/// A pair that the hashing of the new network makes the same gate is merged without a call: on
/// the chain the sweep makes the one call of the serial sweep, and the 40 pairs above it are
/// merged by the hash. Without it (the fault) every pair is called, and the result is the same.
#[test]
fn a_pair_over_merged_nodes_is_merged_by_the_hash_and_not_called() {
    let x = duplicated_chain();
    let f = fraig(&x, &FraigParams::default(), &Job::default()).unwrap();
    let s = par(&x, &ParParams::default());
    assert_eq!(f.stats.sat_calls, 1, "{:?}", f.stats);
    assert_eq!(f.stats.structural, 40, "{:?}", f.stats);
    assert_eq!(s.stats.sweep.sat_calls, f.stats.sat_calls, "{:?}", s.stats);
    assert_eq!(
        s.stats.sweep.structural, f.stats.structural,
        "{:?}",
        s.stats
    );
    assert!(isomorphic(&s.xag, &f.xag));

    let mut y = x.clone();
    y.aux_mut().faults.par_sweep_no_structural = true;
    let n = par_fraig_in(&mut y, &ParParams::default(), &Job::default()).unwrap();
    assert_eq!(n.sweep.structural, 0, "{n:?}");
    assert_eq!(n.sweep.sat_calls, 41, "{n:?}");
    assert!(isomorphic(&y, &f.xag));
}

/// `xs * ys` by the rows added from the first or from the last: the same product, two shapes.
fn product(x: &mut IncAig, xs: &[LocalLit], ys: &[LocalLit], reverse: bool) -> Vec<LocalLit> {
    let n = xs.len();
    let mut acc = vec![LocalLit::FALSE; 2 * n];
    let order: Vec<usize> = if reverse {
        (0..n).rev().collect()
    } else {
        (0..n).collect()
    };
    for j in order {
        let mut carry = LocalLit::FALSE;
        for k in 0..2 * n {
            let bit = if k >= j && k - j < n {
                x.and(xs[k - j], ys[j])
            } else {
                LocalLit::FALSE
            };
            let t = xor(x, acc[k], bit);
            let sum = xor(x, t, carry);
            let (g, p) = (x.and(acc[k], bit), x.and(t, carry));
            carry = or(x, g, p);
            acc[k] = sum;
        }
    }
    acc
}

/// A miter of two products of `bits`-bit numbers added in two orders, `a` (zero, a proof of some
/// conflicts), read by `h ^ (a & big)`.
fn product_net(bits: usize) -> IncAig {
    let mut x = IncAig::new(40);
    let xs: Vec<LocalLit> = (0..bits as u32).map(|i| x.input(i)).collect();
    let ys: Vec<LocalLit> = (bits as u32..2 * bits as u32).map(|i| x.input(i)).collect();
    let (m1, m2) = (
        product(&mut x, &xs, &ys, false),
        product(&mut x, &xs, &ys, true),
    );
    let mut a = LocalLit::FALSE;
    for k in 0..2 * bits {
        let d = xor(&mut x, m1[k], m2[k]);
        a = or(&mut x, a, d);
    }
    let big: Vec<LocalLit> = (20..36).map(|i| x.input(i)).collect();
    let mut chain = big[0];
    for &b in &big[1..] {
        chain = xor(&mut x, chain, b);
    }
    let h = x.and(x.input(36), x.input(37));
    let ab = x.and(a, chain);
    let g = xor(&mut x, h, ab);
    x.add_output(g);
    x.add_output(h);
    x
}

/// The pair above a pair in a class that a proof merged is merged by the hash when the
/// representative changes value: `r = x & y` heads the class of `m = x0 & y`, and `x0 = x` is
/// proved first, so `r` reads `x0` and has the value of `m`. The members of the class of a
/// representative whose value changed are settled again (`drain`); without it `m` is called.
fn class_of_a_changing_head() -> IncAig {
    let mut x = IncAig::new(4);
    let (a, b, c, y) = (x.input(0), x.input(1), x.input(2), x.input(3));
    let ab = x.and(a, b);
    let x0 = x.and(ab, c);
    let bc = x.and(b, c);
    let xx = x.and(a, bc);
    let r = x.and(xx, y);
    let m = x.and(x0, y);
    x.add_output(r);
    x.add_output(m);
    x
}

#[test]
fn a_member_of_the_class_of_a_changed_node_is_merged_by_the_hash() {
    let x = class_of_a_changing_head();
    let run = |fault: bool| {
        let mut y = x.clone();
        y.aux_mut().faults.par_sweep_no_class_push = fault;
        par_fraig_in(&mut y, &ParParams::default(), &Job::default()).unwrap()
    };
    let ok = run(false);
    assert_eq!((ok.sweep.sat_calls, ok.sweep.structural), (1, 1), "{ok:?}");
    let no = run(true);
    assert_eq!((no.sweep.sat_calls, no.sweep.structural), (2, 0), "{no:?}");
}

/// A pair is called when nothing is pending in the cones of its nodes: on the chain over two
/// equal cones the one call decides all 41 pairs (the hash merges the 40 above it), and the
/// fault that calls every pair at once calls them all.
#[test]
fn a_pair_waits_for_the_pairs_below_it() {
    let x = duplicated_chain();
    let run = |fault: bool| {
        let mut y = x.clone();
        y.aux_mut().faults.par_sweep_all_pairs_ready = fault;
        par_fraig_in(&mut y, &ParParams::default(), &Job::default()).unwrap()
    };
    let ok = run(false);
    assert_eq!(ok.sweep.sat_calls, 1, "{ok:?}");
    let all = run(true);
    assert_eq!(all.sweep.sat_calls, 41, "{all:?}");
}

fn blind_params(conflicts: u64) -> ParParams {
    ParParams {
        fraig: FraigParams {
            conflicts: Some(conflicts),
            ..blind()
        },
        shard_cost: 200,
        cex_cap: 3,
    }
}

/// A whole simulation (the patterns fill their words) that changes the representative of a node
/// settles the node again: without it nothing below the node is ready and the sweep stops with
/// pairs pending, which is an error and never a silent end.
#[test]
fn a_node_whose_class_a_simulation_split_is_settled_again() {
    let x = redundant_net(1, 24, 600);
    let run = |fault: bool| {
        let mut y = x.clone();
        y.aux_mut().faults.par_sweep_no_moved_push = fault;
        par_fraig_in(&mut y, &blind_params(3), &Job::default())
    };
    let ok = run(false).unwrap();
    assert!(ok.sweep.disproved > 62, "{ok:?}");
    match run(true) {
        Err(SweepError::Stalled(m)) => assert!(m.contains("none is ready"), "{m}"),
        other => panic!("{other:?}"),
    }
}

/// A node merged into a node whose value or flags change is settled again. `m` merged by the hash
/// into `t` while `t` waits on a pending node takes its `blk`; when the pending node is decided
/// `t` is settled and `m` must be too, else everything above `m` waits for good: the sweep stops
/// with pairs pending (the error `Stalled`). An open pair is on the path (budget 1).
#[test]
fn a_node_merged_into_a_changing_node_is_settled_again() {
    let x = redundant_net(26, 16, 800);
    let run = |fault: bool| {
        let mut y = x.clone();
        y.aux_mut().faults.par_sweep_no_merged_push = fault;
        par_fraig_in(&mut y, &blind_params(1), &Job::default())
    };
    let ok = run(false).unwrap();
    assert!(ok.sweep.open > 0, "{ok:?}");
    match run(true) {
        Err(SweepError::Stalled(m)) => assert!(m.contains("none is ready"), "{m}"),
        other => panic!("{other:?}"),
    }
}

/// Two chains of `r` steps over two equal cones, the second read by the frozen gate `f` and a
/// chain of `above` gates over `f`. Each step of the second chain is a pair that needs a call,
/// and only after the pair below it is merged: the pairs are decided in `r + 1` rounds, and
/// each round changes the value of the node that `f` reads.
fn staircase(r: u32, above: u32) -> (BitNet<Box<BitIr>>, u32) {
    let mut m = Mod::new(3 + 2 * r + 1 + above);
    let (a, b, c) = (m.input(0), m.input(1), m.input(2));
    let ab = m.and(a, b);
    let mut p = m.and(ab, c);
    let bc = m.and(b, c);
    let mut q = m.and(a, bc);
    for k in 0..r {
        let (s, t) = (m.input(3 + 2 * k), m.input(4 + 2 * k));
        let ps = m.and(p, s);
        p = m.and(ps, t);
        let st = m.and(s, t);
        q = m.and(q, st);
    }
    let z = m.input(3 + 2 * r);
    let f = m.and(q, z);
    let mut g = f;
    for k in 0..above {
        let v = m.input(4 + 2 * r + k);
        g = m.and(g, v);
        m.add_output(g);
    }
    m.add_output(g);
    m.add_output(p);
    let mut net = m.net();
    net.set_frozen_active(craft_logic::frozen::ACTIVE_SWEEP);
    net.freeze(f.node(), craft_logic::frozen::SWEEP);
    (net, f.node())
}

/// A frozen gate is never merged and keeps one value. It is settled again each round (the node it
/// reads changes), and if it got a new value each time every gate above it would get a new key,
/// up to the outputs. The 40 gates above the frozen gate have the keys of the first pass and no
/// more; with the fault `par_sweep_frozen_fresh` they get 40 keys again at each of the rounds.
#[test]
fn a_frozen_gate_keeps_its_value_so_the_gates_above_it_keep_their_keys() {
    let (net, f) = staircase(6, 40);
    assert!(craft_logic::Storage::frozen(&net, f));
    let run = |fault: bool| {
        let mut y = net.clone();
        y.aux_mut().faults.par_sweep_frozen_fresh = fault;
        par_fraig_in(&mut y, &ParParams::default(), &Job::default()).unwrap()
    };
    let ok = run(false);
    assert_eq!(ok.sweep.sat_calls, 7, "{ok:?}");
    assert!(ok.rounds >= 7, "{ok:?}");
    let fresh = run(true);
    assert!(fresh.keys >= ok.keys + 40, "{ok:?} {fresh:?}");
    // every node is settled about once for each flag that changes, not once for each merge below
    assert!(
        ok.settles <= 3 * u64::from(craft_logic::reachable_gates(&net)),
        "{ok:?}"
    );
}

/// A node is called once (`Cec4_ManPerformSweeping`, `sweep_into`): a node that a counter-example
/// disproved is done for the sweep at the end of the round, unless an earlier member of its class
/// has its values on all the patterns (then it is called against that member, as a sweep in node
/// order would have called it, and the network is the one of the serial sweep). With the fault
/// `par_sweep_retry_disproved` it keeps its pair until its pair is next ready, which takes a
/// round more for each node.
#[test]
fn a_node_that_a_counter_example_disproved_is_done_at_the_end_of_the_round() {
    let x = redundant_net(1, 24, 600);
    let run = |fault: bool| {
        let mut y = x.clone();
        y.aux_mut().faults.par_sweep_retry_disproved = fault;
        par_fraig_in(&mut y, &blind_params(3), &Job::default()).unwrap()
    };
    let ok = run(false);
    assert!(ok.sweep.disproved > 0, "{ok:?}");
    let again = run(true);
    assert!(again.rounds > ok.rounds, "{ok:?} {again:?}");
    assert!(again.local_checks > ok.local_checks, "{ok:?} {again:?}");
}

/// The patterns are applied to the classes when the pattern words are full (`Cec4_ManSimulate`
/// at `iPatsPi == 64 * nSimWords - 2`), not after each counter-example: with the fault
/// `par_sweep_flush_every_cex` the whole network is simulated for each counter-example.
#[test]
fn the_network_is_simulated_when_the_pattern_words_are_full() {
    let x = redundant_net(1, 24, 600);
    let run = |fault: bool| {
        let mut y = x.clone();
        y.aux_mut().faults.par_sweep_flush_every_cex = fault;
        par_fraig_in(&mut y, &blind_params(3), &Job::default()).unwrap()
    };
    let ok = run(false);
    let words = 62;
    assert!(
        ok.sweep.patterns > words && ok.flushes <= ok.sweep.patterns / words + 1,
        "{ok:?}"
    );
    let every = run(true);
    assert!(every.flushes > 10 * ok.flushes, "{ok:?} {every:?}");
}

#[test]
fn par_fraig_stops_in_simulation_stage_when_job_is_cancelled() {
    let mut x = IncAig::new(2);
    let (a, b) = (x.input(0), x.input(1));
    let y = x.and(a, b);
    x.add_output(y);
    let job = Job::default();
    job.cancel();
    match par_with(&x, &ParParams::default(), &job).unwrap_err() {
        SweepError::Job(d) => assert_eq!(d.code().as_str(), "KRN0003"),
        SweepError::Sim(e) | SweepError::Stalled(e) => panic!("{e}"),
    }
}

/// `copies` equal functions of 8 inputs, each an AND tree of its own shape (a random order and
/// association), so that they are one class of `copies` members that the sweep proves and merges.
fn one_big_class(seed: u64, copies: usize) -> IncAig {
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut x = IncAig::new(8);
    for _ in 0..copies {
        let mut pool: Vec<LocalLit> = (0..8).map(|i| x.input(i)).collect();
        while pool.len() > 1 {
            let a = pool.swap_remove((xorshift(&mut s) % pool.len() as u64) as usize);
            let b = pool.swap_remove((xorshift(&mut s) % pool.len() as u64) as usize);
            let g = x.and(a, b);
            pool.push(g);
        }
        x.add_output(pool[0]);
    }
    x.cleanup_dangling()
}

/// The members of a class are settled one by one, and only the representative of the class has
/// members to settle: the walk over the class that the drain makes is in proportion to the class,
/// and not to its square (it walked the rest of the class from every member). On a class twice
/// as large the walk is at most 2.5 times as long.
#[test]
fn the_drain_walks_a_class_once_and_not_from_every_member() {
    let steps = |copies: usize| {
        let x = one_big_class(5, copies);
        let s = par(&x, &ParParams::default());
        assert!(
            s.stats.sweep.proved + s.stats.sweep.structural > 0,
            "{:?}",
            s.stats
        );
        s.stats
    };
    let (a, b) = (steps(1500), steps(3000));
    assert!(a.class_steps > 0, "{a:?}");
    assert!(
        b.class_steps * 2 <= a.class_steps * 5,
        "the walk over the classes grew faster than the classes: {} then {} steps ({a:?} then {b:?})",
        a.class_steps,
        b.class_steps
    );
}
