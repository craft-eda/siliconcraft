//! The timer build on a checkpoint: wall, CPU, parallel efficiency, the share of wall time with
//! one thread busy and peak memory, at several thread counts (ignored).
//!
//! `SC_TIMER_CKPT` names a checkpoint with a flat netlist, a library set and constraints;
//! `SC_TIMER_DIR` (optional) is the folder its flow ran in, which its library paths are
//! relative to. `SC_TIMER_THREADS` lists the thread counts (default `1,8,16`) and
//! `SC_TIMER_REPS` the builds per count (default 3; the best wall is reported). Each build is
//! `Timer::new` with the default knobs. The test samples the CPU time of every thread of the
//! process every 10 ms (`/proc/self/task/*/schedstat`): a window is "one thread busy" when
//! at most one thread ran for half of it or more. Efficiency is CPU / (wall x threads). It
//! prints a digest of the timer state (graph, constraints, clock network, endpoints, notes,
//! and after a full update the values) and requires the same digest at every thread count.
//!
//! Run: `SC_TIMER_CKPT=<path> nix develop -c cargo nextest run -p sc-app --release
//! --test timer_build_measure --run-ignored only --no-capture`.

#![allow(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    reason = "a measurement: it prints times, nothing reads them back"
)]

use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sc_db::Db;
use sc_db::checkpoint::Reader;
use sc_kernel::{Job, run_at};
use sc_timing::{Timer, TimingKnobs, WireKnobs};

/// A hasher written to through `fmt::Write`, so a `Debug` dump is hashed without a string.
struct HashWriter(DefaultHasher);

impl std::fmt::Write for HashWriter {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0.write(s.as_bytes());
        Ok(())
    }
}

fn digest(t: &mut Timer) -> (u64, u64) {
    let mut h = HashWriter(DefaultHasher::new());
    write!(h, "{:?}", t.graph()).unwrap();
    write!(h, "{:?}", t.resolved()).unwrap();
    write!(h, "{:?}", t.clock_net()).unwrap();
    write!(h, "{:?}", t.endpoints()).unwrap();
    for d in t.build_notes() {
        write!(h, "{} {}", d.code().as_str(), d.message).unwrap();
    }
    let built = h.0.finish();
    let job = Job::new(None);
    t.update_full(&job).unwrap();
    let mut h = HashWriter(DefaultHasher::new());
    write!(h, "{:?}", t.values().unwrap()).unwrap();
    write!(h, "{:?}", t.tags().unwrap()).unwrap();
    (built, h.0.finish())
}

/// The CPU nanoseconds of each thread of the process but `skip`, by thread ID.
fn thread_cpu(skip: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir("/proc/self/task").unwrap() {
        let e = e.unwrap();
        let tid = e.file_name().to_string_lossy().into_owned();
        if tid == skip {
            continue;
        }
        let Ok(s) = std::fs::read_to_string(e.path().join("schedstat")) else {
            continue;
        };
        let ns = s.split_whitespace().next().unwrap().parse().unwrap();
        out.push((tid, ns));
    }
    out
}

fn self_tid() -> String {
    std::fs::read_link("/proc/thread-self")
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn vm(field: &str) -> u64 {
    let s = std::fs::read_to_string("/proc/self/status").unwrap();
    s.lines()
        .find(|l| l.starts_with(field))
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap()
        .parse()
        .unwrap()
}

struct Sample {
    wall: f64,
    cpu: f64,
    one_busy: f64,
    peak_kib: u64,
}

/// One build of the timer, sampled.
fn sampled_build(db: &Db, threads: usize) -> (Sample, (u64, u64)) {
    let snap = db.snapshot();
    // Peak resident set from here on.
    let _ = std::fs::write("/proc/self/clear_refs", "5");
    let base_kib = vm("VmRSS:");
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = Arc::clone(&stop);
    let sampler = std::thread::spawn(move || {
        let me = self_tid();
        let window = Duration::from_millis(10);
        let mut prev = thread_cpu(&me);
        let (mut windows, mut one) = (0_u64, 0_u64);
        let mut total = 0_u64;
        while !s2.load(Ordering::Relaxed) {
            std::thread::sleep(window);
            let now = thread_cpu(&me);
            let mut busy = 0;
            for (tid, ns) in &now {
                let before = prev.iter().find(|(t, _)| t == tid).map_or(0, |p| p.1);
                let d = ns.saturating_sub(before);
                total += d;
                if d >= 5_000_000 {
                    busy += 1;
                }
            }
            windows += 1;
            if busy <= 1 {
                one += 1;
            }
            prev = now;
        }
        (windows, one, total)
    });
    let t0 = Instant::now();
    let mut t = run_at(threads, || {
        Timer::new(
            &snap,
            &TimingKnobs::default(),
            &WireKnobs::default(),
            &Job::new(None),
        )
        .unwrap()
        .0
    })
    .unwrap();
    let wall = t0.elapsed().as_secs_f64();
    stop.store(true, Ordering::Relaxed);
    let (windows, one, cpu_ns) = sampler.join().unwrap();
    let peak_kib = vm("VmHWM:").saturating_sub(base_kib);
    let d = run_at(threads, || digest(&mut t)).unwrap();
    (
        Sample {
            wall,
            cpu: cpu_ns as f64 / 1e9,
            one_busy: one as f64 / windows.max(1) as f64,
            peak_kib,
        },
        d,
    )
}

#[test]
#[ignore = "measurement: needs SC_TIMER_CKPT"]
fn measure_timer_build() {
    let path = std::env::var("SC_TIMER_CKPT").unwrap();
    if let Ok(dir) = std::env::var("SC_TIMER_DIR") {
        std::env::set_current_dir(dir).unwrap();
    }
    let threads: Vec<usize> = std::env::var("SC_TIMER_THREADS")
        .unwrap_or_else(|_| "1,8,16".to_owned())
        .split(',')
        .map(|s| s.trim().parse().unwrap())
        .collect();
    let reps: usize = std::env::var("SC_TIMER_REPS").map_or(3, |s| s.parse().unwrap());
    let scratch = tempfile::tempdir().unwrap();
    let r = Reader::open_copy(std::path::Path::new(&path), scratch.path()).unwrap();
    let db = Db::from_checkpoint(&r, &sc_app::sections::section_registry()).unwrap();
    let snap = db.snapshot();
    println!(
        "design: {} instances, {} pins, {} nets",
        snap.design.insts.len(),
        snap.design.pins.len(),
        snap.design.nets.len()
    );
    drop(snap);
    let mut first = None;
    for &n in &threads {
        let mut best: Option<Sample> = None;
        for _ in 0..reps {
            let (s, d) = sampled_build(&db, n);
            match first {
                None => first = Some(d),
                Some(f) => assert_eq!(f, d, "the timer state differs at {n} threads"),
            }
            if best.as_ref().is_none_or(|b| s.wall < b.wall) {
                best = Some(s);
            }
        }
        let b = best.unwrap();
        println!(
            "threads {n:2}: wall {:.3} s, cpu {:.3} s, efficiency {:.2}, one thread busy {:.0} %, \
             build peak +{} MiB",
            b.wall,
            b.cpu,
            b.cpu / (b.wall * n as f64),
            b.one_busy * 100.0,
            b.peak_kib / 1024
        );
    }
    let (b, v) = first.unwrap();
    println!("digest: build {b:016x}, values {v:016x}");
}
