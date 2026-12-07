//! The parallel sweeper: the same network at any thread count, the network of `fraig` where
//! every call is decided, no merge without a proof, the shards cut by cost only.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    reason = "test helpers: the sizes are small and a failure is the test failing"
)]

use sc_kernel::{Job, run_at};
use sc_logic::inc::IncAig;
use sc_logic::net::{NetError, from_aig};
use sc_logic::parity::{Compare, Verdict, data_dir, equivalent, run};
use sc_logic::{
    FraigParams, Kind, LocalLit, ParParams, ParStats, SweepError, SweepStats, fraig_in, isomorphic,
    par_fraig_in,
};

use sc_logic::prelude::*;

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

/// A counter-example splits every class it separates, the ones the sweep has not called yet too
/// (`Cec4_ManSimulate` over the whole network): a round of one pair makes fewer calls than one
/// wide round, and the network is the same.
#[test]
fn a_counter_example_splits_the_classes_that_are_not_called_yet() {
    let x = redundant_net(9, 64, 4_000);
    let wide = ParParams {
        fraig: blind(),
        shard_cost: 1_000,
        cex_cap: 1_000,
    };
    let one = ParParams { cex_cap: 1, ..wide };
    let (w, o) = (par(&x, &wide), par(&x, &one));
    assert!(
        o.stats.rounds > w.stats.rounds,
        "{:?} {:?}",
        o.stats,
        w.stats
    );
    assert!(
        o.stats.sweep.sat_calls < w.stats.sweep.sat_calls,
        "{:?} {:?}",
        o.stats,
        w.stats
    );
    assert!(isomorphic(&o.xag, &w.xag));
}

/// The proofs of a round read the merges of the earlier rounds (the reduced network, as the
/// serial sweep proves on its new network): the nodes read through a merge are counted, and with
/// the fault that reads the network as it was none are. The network is the same.
#[test]
fn the_proofs_of_a_round_read_the_merges_of_the_earlier_rounds() {
    let x = redundant_net(21, 64, 4_000);
    let p = ParParams {
        fraig: blind(),
        shard_cost: 1_000,
        cex_cap: 4,
    };
    let s = par(&x, &p);
    assert!(s.stats.rounds > 1, "{:?}", s.stats);
    assert!(s.stats.through_merges > 0, "{:?}", s.stats);
    let mut y = x.clone();
    y.aux_mut().faults.par_sweep_plain_view = true;
    let plain = par_fraig_in(&mut y, &p, &Job::default()).unwrap();
    assert_eq!(plain.through_merges, 0);
    assert!(isomorphic(&s.xag, &y));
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

fn ours(aig: &sc_aiger::Aig) -> Result<IncAig, NetError> {
    let x = from_aig(aig)?;
    par_with(&x, &ParParams::default(), &Job::default())
        .map(|s| s.xag)
        .map_err(|e| NetError(e.to_string()))
}

fn ours_small_shards(aig: &sc_aiger::Aig) -> Result<IncAig, NetError> {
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
    type Ours = fn(&sc_aiger::Aig) -> Result<IncAig, NetError>;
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
    // And on a large network: every open pair is counted, no node is merged.
    let x = redundant_net(11, 64, 6_000);
    let s = par(&x, &p);
    assert!(s.stats.sweep.open > 0, "{:?}", s.stats);
    assert_eq!(s.stats.sweep.proved, 0);
    assert_eq!(s.xag.num_gates(), x.num_gates());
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
    assert_eq!(sc_logic::reachable_gates(&x), 4);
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
        SweepError::Sim(e) => panic!("{e}"),
    }
    let job = Job::default();
    job.cancel();
    match par_with(&cones(), &ParParams::default(), &job)
        .err()
        .unwrap()
    {
        SweepError::Job(d) => assert_eq!(d.code().as_str(), "KRN0003"),
        SweepError::Sim(e) => panic!("{e}"),
    }
}

// The measurement of the parallel sweep on a generated network. Run by hand, in release:
// `SC_PAR_GATES=1000000 SC_PAR_THREADS=1,16 cargo nextest run --release -p sc-logic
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
        .unwrap_or(1 << 14);
    let x = blocked_net(7, 256, gates, 2_000);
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
