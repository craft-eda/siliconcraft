//! The timer build on a checkpoint: wall, CPU, parallel efficiency, the share of wall time with
//! one thread busy and peak memory, at several thread counts (ignored).
//!
//! `SC_TIMER_CKPT` names a checkpoint with a flat netlist, a library set and constraints;
//! `SC_TIMER_DIR` (optional) is the folder its flow ran in, which its library paths are
//! relative to. `SC_TIMER_THREADS` lists the thread counts (default `1,8,16`) and
//! `SC_TIMER_REPS` the builds per count (default 3; the best wall is reported). Each build is
//! `Timer::new` with the default knobs, or with `SC_TIMER_WIRE=steiner` the wire model on the
//! committed placement, or with `SC_TIMER_BUFFERS=<a,b,...>` the buffered-net model of those cells
//! (`timing.buffered = on`, characterised once before the builds; `SC_TIMER_BUFFERED_WIRE`
//! `tree` or `bound`, `SC_TIMER_RC=<r,c>` the explicit `wire.signal_*` pair). The test samples the CPU time of every thread of the
//! process every 10 ms (`/proc/self/task/*/schedstat`): a window is "one thread busy" when
//! at most one thread ran for half of it or more. Efficiency is CPU / (wall x threads). It
//! prints a digest of the timer state (graph, constraints, clock network, endpoints, notes,
//! and after a full update the values) and requires the same digest at every thread count.
//!
//! Run: `SC_TIMER_CKPT=<path> nix develop -c cargo nextest run -p sc-app --release
//! --test timer_build_measure --run-ignored only --no-capture`.
//!
//! `measure_clock_network` takes `SC_TIMER_CKPT`, `SC_TIMER_DIR`, `SC_TIMER_THREADS` and
//! `SC_TIMER_REPS` and the same sampling on the checkpoint of a flow after `cts.build`. It times
//! what `cts.report` asks of a timer, a full timer against the timer of the clock network, back
//! to back at each thread count: the build and the latencies of the clocks, on propagated clocks
//! with Steiner wires and the delay calculation of the corpus flow, with no buffered-net model.
//! `SC_TIMER_KIT_RC` is the unit RC of the kit, `signal_r,signal_c,clock_r,clock_c`. It requires
//! the two to give the same latencies bit for bit at every thread count and prints a digest of
//! them. `SC_TIMER_MODE` (`full` or `clock`) runs one of the two: the allocator keeps freed
//! memory, so the peak resident set of a mode is only its own in a process of its own. Peak is
//! the largest `VmHWM` over the runs of the mode, the database of the checkpoint included. Select
//! it with `-E 'test(measure_clock_network)'`.

#![allow(
    clippy::unwrap_used,
    clippy::print_stdout,
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    reason = "a measurement: it prints times, nothing reads them back"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

use std::fmt::Write as _;
use std::hash::{DefaultHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use craft_api::knob::{KnobValue, Knobs as _};
use craft_db::Db;
use craft_db::checkpoint::Reader;
use craft_kernel::{Ctx, Job, run_at};
use sc_timing::skew::{ClockNetworkTimer, SinkLatency};
use sc_timing::{Buffered, Timer, TimingKnobs, WireKnobs};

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
    write!(h, "{:?}", t.values(sc_timing::Scenario(0)).unwrap()).unwrap();
    write!(h, "{:?}", t.tags(sc_timing::Scenario(0)).unwrap()).unwrap();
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
    hwm_kib: u64,
}

/// The knobs of the environment and the model they ask for.
fn knobs_of_env(db: Db) -> (Db, TimingKnobs, WireKnobs, Option<Buffered>) {
    let reg =
        sc_app::Registry::standard(&craft_cmd_base::BuildId::from_parts("0.0.0", None, false))
            .unwrap();
    let mut c = Ctx::new(db);
    for k in reg.knobs() {
        c.env.knobs.insert(k.name.clone(), k.default.clone());
    }
    if let Ok(w) = std::env::var("SC_TIMER_WIRE") {
        c.env.knobs.insert("timing.wire".into(), KnobValue::Str(w));
    }
    if let Ok(rc) = std::env::var("SC_TIMER_RC") {
        let (r, cap) = rc.split_once(',').unwrap();
        let v = |x: &str| KnobValue::Float(x.parse().unwrap());
        c.env.knobs.insert("wire.signal_r_kohm_per_um".into(), v(r));
        c.env.knobs.insert("wire.signal_c_ff_per_um".into(), v(cap));
    }
    if let Ok(b) = std::env::var("SC_TIMER_BUFFERED_WIRE") {
        c.env
            .knobs
            .insert("timing.buffered_wire".into(), KnobValue::Str(b));
    }
    let mut model = None;
    if let Ok(list) = std::env::var("SC_TIMER_BUFFERS") {
        let cells = list.split(',').map(str::to_owned).collect();
        c.env
            .knobs
            .insert("opt.buffers".into(), KnobValue::List(cells));
        c.env
            .knobs
            .insert("timing.buffered".into(), KnobValue::Str("on".into()));
    }
    let tk = TimingKnobs::from_values(&c.env.knobs).unwrap();
    let wk = WireKnobs::from_values(&c.env.knobs).unwrap();
    if tk.buffered == "on" {
        let snap = c.db.snapshot();
        let t0 = Instant::now();
        let m = sc_opt::buffered::of_knobs(&c.env, snap.design.libs.as_deref().unwrap(), &tk, &wk)
            .unwrap()
            .unwrap();
        println!(
            "characterised in {:.3} s; notes {:?}",
            t0.elapsed().as_secs_f64(),
            m.1.iter().map(|d| d.message.clone()).collect::<Vec<_>>()
        );
        model = Some(m.0);
    }
    (c.db, tk, wk, model)
}

/// `work` at `threads` threads, sampled.
fn sampled<R: Send>(threads: usize, work: impl FnOnce() -> R + Send) -> (Sample, R) {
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
    let out = run_at(threads, work).unwrap();
    let wall = t0.elapsed().as_secs_f64();
    stop.store(true, Ordering::Relaxed);
    let (windows, one, cpu_ns) = sampler.join().unwrap();
    let hwm_kib = vm("VmHWM:");
    let peak_kib = hwm_kib.saturating_sub(base_kib);
    (
        Sample {
            wall,
            cpu: cpu_ns as f64 / 1e9,
            one_busy: one as f64 / windows.max(1) as f64,
            peak_kib,
            hwm_kib,
        },
        out,
    )
}

/// One build of the timer, sampled.
fn sampled_build(
    db: &Db,
    (tk, wk, model): (&TimingKnobs, &WireKnobs, Option<&Buffered>),
    threads: usize,
) -> (Sample, (u64, u64)) {
    let snap = db.snapshot();
    let (s, mut t) = sampled(threads, || {
        let (t, notes) = Timer::new_buffered(&snap, tk, wk, model, &Job::new(None)).unwrap();
        if model.is_some() {
            for n in notes.iter().filter(|d| d.code().as_str() == "TIM0421") {
                println!("{}", n.message);
            }
        }
        t
    });
    let d = run_at(threads, || digest(&mut t)).unwrap();
    (s, d)
}

/// The checkpoint of `SC_TIMER_CKPT` as a database, the thread counts and the runs per count.
fn from_env(scratch: &std::path::Path) -> (Db, Vec<usize>, usize) {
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
    let r = Reader::open_copy(std::path::Path::new(&path), scratch).unwrap();
    let db = Db::from_checkpoint(&r, &sc_app::sections::section_registry()).unwrap();
    (db, threads, reps)
}

/// The 1 minute load average of the host.
fn load() -> String {
    let s = std::fs::read_to_string("/proc/loadavg").unwrap();
    s.split_whitespace().next().unwrap().to_owned()
}

/// The latencies as bits.
fn latency_bits(s: &[SinkLatency]) -> Vec<(u32, u32, Vec<u64>)> {
    s.iter()
        .map(|x| {
            let bits = [x.source, x.network, x.slew]
                .iter()
                .flatten()
                .flatten()
                .map(|v| v.to_bits())
                .collect();
            (x.pin.0, x.clock.0, bits)
        })
        .collect()
}

/// The better of `reps` runs of `work` by wall, with the largest peak of the runs, and what it
/// gave.
fn best_of<R: Send>(
    reps: usize,
    threads: usize,
    work: impl Fn() -> R + Send + Sync,
) -> (Sample, R) {
    let mut best: Option<(Sample, R)> = None;
    let mut hwm_kib = 0;
    for _ in 0..reps {
        let got = sampled(threads, &work);
        hwm_kib = hwm_kib.max(got.0.hwm_kib);
        if best.as_ref().is_none_or(|b| got.0.wall < b.0.wall) {
            best = Some(got);
        }
    }
    let (mut s, r) = best.unwrap();
    s.hwm_kib = hwm_kib;
    (s, r)
}

fn row(name: &str, n: usize, s: &Sample) {
    println!(
        "threads {n:2} {name:13}: wall {:.3} s, cpu {:.3} s, efficiency {:.2}, one thread busy \
         {:.0} %, peak {} MiB",
        s.wall,
        s.cpu,
        s.cpu / (s.wall * n as f64),
        s.one_busy * 100.0,
        s.hwm_kib / 1024
    );
}

#[test]
#[ignore = "measurement: needs SC_TIMER_CKPT and SC_TIMER_KIT_RC"]
fn measure_clock_network() {
    let scratch = tempfile::tempdir().unwrap();
    let (db, threads, reps) = from_env(scratch.path());
    let rc: Vec<f64> = std::env::var("SC_TIMER_KIT_RC")
        .unwrap()
        .split(',')
        .map(|s| s.trim().parse().unwrap())
        .collect();
    let knobs = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "steiner".to_owned(),
        clocks: "propagated".to_owned(),
        ..TimingKnobs::default()
    };
    let wire = WireKnobs {
        signal_r_kohm_per_um: rc[0],
        signal_c_ff_per_um: rc[1],
        clock_r_kohm_per_um: rc[2],
        clock_c_ff_per_um: rc[3],
        ..WireKnobs::default()
    };
    let snap = db.snapshot();
    println!(
        "design: {} instances, {} pins, {} nets",
        snap.design.insts.len(),
        snap.design.pins.len(),
        snap.design.nets.len()
    );
    let mode = std::env::var("SC_TIMER_MODE").unwrap_or_default();
    let mut first = None;
    for &n in &threads {
        let before = load();
        let job = Job::new(None);
        let mut got = Vec::new();
        if mode != "clock" {
            let (f, a) = best_of(reps, n, || {
                let (mut t, _) = Timer::new(&snap, &knobs, &wire, &job).unwrap();
                latency_bits(&t.clock_latency(sc_timing::Scenario(0), &job).unwrap())
            });
            row("full", n, &f);
            got.push(a);
        }
        if mode != "full" {
            let (c, b) = best_of(reps, n, || {
                let (mut t, _) = ClockNetworkTimer::new(&snap, &knobs, &wire, &job).unwrap();
                latency_bits(&t.latency(sc_timing::Scenario(0), &job).unwrap())
            });
            row("clock network", n, &c);
            got.push(b);
        }
        for g in &got {
            assert!(first.get_or_insert_with(|| g.clone()) == g, "{n} threads");
        }
        let mut h = HashWriter(DefaultHasher::new());
        write!(h, "{:?}", first.as_ref().unwrap()).unwrap();
        println!(
            "threads {n:2} digest {:016x} load average {before} to {}",
            h.0.finish(),
            load()
        );
    }
}

#[test]
#[ignore = "measurement: needs SC_TIMER_CKPT"]
fn measure_timer_build() {
    let scratch = tempfile::tempdir().unwrap();
    let (db, threads, reps) = from_env(scratch.path());
    let snap = db.snapshot();
    println!(
        "design: {} instances, {} pins, {} nets",
        snap.design.insts.len(),
        snap.design.pins.len(),
        snap.design.nets.len()
    );
    drop(snap);
    let (db, tk, wk, model) = knobs_of_env(db);
    let mut first = None;
    for &n in &threads {
        let mut best: Option<Sample> = None;
        for _ in 0..reps {
            let (s, d) = sampled_build(&db, (&tk, &wk, model.as_ref()), n);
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
