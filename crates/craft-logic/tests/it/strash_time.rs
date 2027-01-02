//! Parallel efficiency of the structural hashing on the stored body (ignored, release).
//!
//! `SC_STRASH_GATES` (default 1048576) gates in layers of 16384 that read the layer before and
//! the inputs, with repeated gates and XOR shapes; `SC_STRASH_THREADS` (default `1,8,16`) and
//! `SC_STRASH_REPS` (default 5) set the points. The timed part is the session open, both passes
//! and the commit; the copy of the input is made before and the result is dropped after. The CPU
//! time is the sum of the nanoseconds of `/proc/self/task/*/schedstat` of the threads over the
//! call (the sampler left out); the one-thread share is the share of the 2 ms windows with a busy
//! thread in which exactly one thread was busy. Memory is the peak resident set above the
//! resident set at the start of the row (`/proc/self/clear_refs`); the row owns one copy of the
//! IR (the clone made before the timed part).
//!
//! `cargo nextest run --release -p craft-logic --run-ignored only --no-capture strash_par_efficiency`

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "a measurement harness, run by hand"
)]

use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, Ordering};

use craft_bit::{BModuleId, BitBody, BitIr, Lit};
use craft_logic::{KernelPar, StrashOpts};

use super::proc_stat::{reset_peak, status_kb, task_ns, wait_ns};

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
}

fn layered_ir(n: usize) -> (BitIr, BModuleId) {
    const WIDTH: usize = 16_384;
    let mut ir = BitIr::new();
    let m = ir.add_module("layered");
    let inputs: Vec<Lit> = (0..4096u32)
        .map(|i| ir.add_input(m, "i", i).expect("an input"))
        .collect();
    let mut rng = Rng(23);
    let mut prev = inputs.clone();
    let mut made: Vec<(Lit, Lit)> = Vec::new();
    let mut last: Vec<Lit> = Vec::new();
    for _ in 0..n / WIDTH {
        let mut layer: Vec<Lit> = Vec::with_capacity(WIDTH);
        while layer.len() < WIDTH {
            let (a, b) = if !made.is_empty() && rng.next().is_multiple_of(16) {
                made[rng.next() as usize % made.len()]
            } else {
                let pick = |rng: &mut Rng| {
                    let l = if rng.next().is_multiple_of(4) {
                        inputs[rng.next() as usize % inputs.len()]
                    } else {
                        prev[rng.next() as usize % prev.len()]
                    };
                    if rng.next() & 1 == 0 { l } else { l.not() }
                };
                (pick(&mut rng), pick(&mut rng))
            };
            if a.node() == b.node() {
                continue;
            }
            if made.len() < 4096 {
                made.push((a, b));
            }
            match rng.next() % 12 {
                0..=2 => layer.push(ir.xor(m, a, b, None).expect("an xor")),
                3 => {
                    let p = ir.and(m, a, b, None).expect("an and");
                    let q = ir.and(m, a.not(), b.not(), None).expect("an and");
                    layer.push(ir.and(m, p.not(), q.not(), None).expect("an and"));
                }
                _ => layer.push(ir.and(m, a, b, None).expect("an and")),
            }
        }
        last.clone_from(&layer);
        prev = layer;
    }
    for (bit, &o) in last.iter().enumerate() {
        ir.add_output(m, "o", bit as u32, o).expect("an output");
    }
    (ir, m)
}

struct Row {
    wall: f64,
    cpu: f64,
    hist: Vec<u32>,
    peak_kb: u64,
    report: String,
}

#[allow(
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    reason = "a measurement: wall time and a sampler thread"
)]
/// Opens the session on module `m` of `c`, runs both passes and commits; the phases as text
/// (wall and CPU of each, the CPU of every thread but `sampler`).
fn strash_timed(c: &mut BitIr, m: BModuleId, sampler: &str) -> (String, craft_logic::StrashRun) {
    let cpu_now = || -> f64 {
        task_ns()
            .iter()
            .filter(|(id, _)| id.as_str() != sampler)
            .map(|(_, ns)| *ns)
            .sum::<u64>() as f64
            / 1e9
    };
    let mut ph = String::new();
    let mut mark = (std::time::Instant::now(), cpu_now());
    let mut lap = |name: &str, mark: &mut (std::time::Instant, f64)| {
        let (t, c) = (std::time::Instant::now(), cpu_now());
        let _ = write!(
            ph,
            " {name} {:.3}s/{:.3}cpu",
            t.duration_since(mark.0).as_secs_f64(),
            c - mark.1
        );
        *mark = (t, c);
    };
    let mut body = BitBody::open_counts(c, m, &KernelPar).expect("opens").0;
    lap("open", &mut mark);
    let mut opts = StrashOpts::default();
    if let Some(c) = std::env::var("SC_STRASH_TASK_COST")
        .ok()
        .and_then(|s| s.parse().ok())
    {
        opts.task_cost = c;
    }
    let faults = craft_logic::StrashFaults::default();
    let (r1, held) =
        craft_logic::strash_pass1_held(&mut body, &KernelPar, opts, faults).expect("pass1");
    lap("pass1", &mut mark);
    let r2 =
        craft_logic::strash_pass2_with(&mut body, &KernelPar, opts, faults, &held).expect("pass2");
    lap("pass2", &mut mark);
    body.commit_with(&KernelPar).expect("commits");
    lap("commit", &mut mark);
    (
        ph,
        craft_logic::StrashRun {
            pass1: r1,
            pass2: r2,
        },
    )
}

#[allow(
    clippy::disallowed_methods,
    reason = "a measurement: wall time and a sampler thread"
)]
fn one(ir: &BitIr, m: BModuleId, threads: usize) -> Row {
    let mut c = ir.clone();
    c.unshare();
    let rss0 = status_kb("VmRSS:");
    reset_peak();
    let stop = AtomicBool::new(false);
    let sampler_id = std::sync::Mutex::new(String::new());
    let (wall, cpu, hist, report) = std::thread::scope(|sc| {
        let sampler = sc.spawn(|| {
            let me = std::fs::read_link("/proc/thread-self")
                .ok()
                .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
                .unwrap_or_default();
            sampler_id.lock().unwrap().clone_from(&me);
            let mut hist = vec![0u32; 65];
            let mut last = task_ns();
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(2));
                let now = task_ns();
                let busy = now
                    .iter()
                    .filter(|(id, ns)| **id != me && last.get(*id).is_some_and(|o| *ns > o))
                    .count();
                hist[busy.min(64)] += 1;
                last = now;
            }
            hist
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        let before = task_ns();
        let w0 = wait_ns();
        let t0 = std::time::Instant::now();
        let (cpu, wall, report) = craft_kernel::run_at(threads, || {
            let me0 = sampler_id.lock().unwrap().clone();
            let (ph, r) = strash_timed(&mut c, m, &me0);
            eprintln!("  phases:{ph}");
            let wall = t0.elapsed().as_secs_f64();
            eprintln!("  run-queue wait {:.3}s", (wait_ns() - w0) as f64 / 1e9);
            let after = task_ns();
            let me = sampler_id.lock().unwrap().clone();
            let cpu: u64 = after
                .iter()
                .filter(|(id, _)| **id != me)
                .map(|(id, ns)| ns.saturating_sub(before.get(id).copied().unwrap_or(0)))
                .sum();
            (
                cpu,
                wall,
                format!(
                    "p1 merged {} folded {} substituted {} waves {} split phases {} tasks {}; p2 merged {} folded {} recovered {} made {} rounds {} steps {}",
                    r.pass1.merged,
                    r.pass1.folded,
                    r.pass1.substituted,
                    r.pass1.waves,
                    r.pass1.split_phases,
                    r.pass1.tasks,
                    r.pass2.merged,
                    r.pass2.folded,
                    r.pass2.recovered,
                    r.pass2.made,
                    r.pass2.rounds,
                    r.pass2.steps
                ),
            )
        })
        .expect("a pool");
        stop.store(true, Ordering::Relaxed);
        (wall, cpu as f64 / 1e9, sampler.join().unwrap(), report)
    });
    let peak_kb = status_kb("VmHWM:").saturating_sub(rss0);
    drop(c);
    Row {
        wall,
        cpu,
        hist,
        peak_kb,
        report,
    }
}

#[test]
#[ignore = "a measurement, run by hand"]
#[allow(
    clippy::print_stderr,
    clippy::cast_precision_loss,
    reason = "a measurement"
)]
fn strash_par_efficiency() {
    let env = |k: &str| std::env::var(k).ok();
    let gates: usize = env("SC_STRASH_GATES")
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_048_576);
    let reps: usize = env("SC_STRASH_REPS")
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    let threads: Vec<usize> = env("SC_STRASH_THREADS")
        .unwrap_or_else(|| "1,8,16".into())
        .split(',')
        .filter_map(|s| s.parse().ok())
        .collect();
    let (ir, m) = layered_ir(gates);
    eprintln!(
        "layered:{gates}, load {}",
        std::fs::read_to_string("/proc/loadavg")
            .unwrap_or_default()
            .trim()
    );
    for t in threads {
        let mut rows: Vec<Row> = (0..reps).map(|_| one(&ir, m, t)).collect();
        rows.sort_by(|a, b| a.wall.total_cmp(&b.wall));
        let r = &rows[reps / 2];
        let active: u32 = r.hist[1..].iter().sum();
        eprintln!(
            "threads {t}: wall {:.3}s (min {:.3} max {:.3}) cpu {:.3}s efficiency {:.3} one-thread share {:.3} peak above start {} MB\n  {}",
            r.wall,
            rows[0].wall,
            rows[reps - 1].wall,
            r.cpu,
            r.cpu / (r.wall * t as f64),
            f64::from(r.hist[1]) / f64::from(active.max(1)),
            r.peak_kb / 1024,
            r.report
        );
    }
}
