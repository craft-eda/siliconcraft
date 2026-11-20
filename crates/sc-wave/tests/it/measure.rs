//! Measurements of the reader. All tests here are ignored; run each in its own process in a
//! release build, for example
//!
//! ```text
//! SC_WAVE_THREADS=8 cargo nextest run --release -p sc-wave --run-ignored only -E 'test(measure_activity)'
//! ```
//!
//! The file is generated once into `SC_WAVE_FILE` (default in the temp directory) with
//! `SC_WAVE_SIGNALS` signals (default 100000, one bit in ten is a byte), `SC_WAVE_STEPS` time
//! steps (default 1000) and a change of `SC_WAVE_PERCENT` percent of the signals per step
//! (default 10). Each run prints one line with the wall time, the CPU time, the peak resident
//! memory, the parallel efficiency (CPU time over wall time times threads), the share of the
//! wall time with exactly one thread running, and the load average.

#![allow(
    clippy::disallowed_methods,
    reason = "the measure tests read the wall clock; nothing reaches a result"
)]

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use sc_wave::{ActivityOptions, Edge, SampleOptions, Wave};

use crate::common::at;

fn env<T: std::str::FromStr>(name: &str, default: T) -> T {
    std::env::var(name)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

fn base94(mut i: usize, out: &mut Vec<u8>) {
    loop {
        out.push(b'!' + u8::try_from(i % 94).unwrap());
        i /= 94;
        if i == 0 {
            return;
        }
    }
}

/// Writes the VCD; returns its number of bits and changes.
fn write_vcd(path: &PathBuf, signals: usize, steps: u64, percent: u64) -> (usize, u64) {
    let file = std::fs::File::create(path).expect("create");
    let mut out = std::io::BufWriter::with_capacity(1 << 20, file);
    let width = |i: usize| if i % 10 == 9 { 8 } else { 1 };
    writeln!(out, "$timescale 1 ps $end\n$scope module m $end").unwrap();
    let mut id = Vec::new();
    let mut bits = 0;
    for i in 0..signals {
        id.clear();
        base94(i, &mut id);
        let w = width(i);
        bits += w;
        writeln!(
            out,
            "$var wire {w} {} n{i} $end",
            std::str::from_utf8(&id).unwrap()
        )
        .unwrap();
    }
    writeln!(out, "$upscope $end\n$enddefinitions $end").unwrap();
    let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut changes = 0u64;
    let mut line = Vec::new();
    for t in 0..steps {
        writeln!(out, "#{}", t * 10).unwrap();
        for i in 0..signals {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let r = state >> 33;
            if t > 0 && r % 100 >= percent {
                continue;
            }
            line.clear();
            let w = width(i);
            if w == 1 {
                line.push(if (r >> 8) & 1 == 0 { b'0' } else { b'1' });
            } else {
                line.push(b'b');
                for k in 0..w {
                    line.push(if (r >> (8 + k)) & 1 == 0 { b'0' } else { b'1' });
                }
                line.push(b' ');
            }
            base94(i, &mut line);
            line.push(b'\n');
            out.write_all(&line).unwrap();
            changes += 1;
        }
    }
    writeln!(out, "#{}", steps * 10).unwrap();
    (bits, changes)
}

/// `(CPU seconds, peak resident kilobytes)` of this process.
fn proc_usage() -> (f64, u64) {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    let after = stat.rsplit_once(')').map_or("", |x| x.1);
    let f: Vec<&str> = after.split_whitespace().collect();
    // After the command name: state is field 0, utime is 11, stime is 12 (clock ticks).
    let ticks: f64 = f.get(11).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0)
        + f.get(12).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let hwm = status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|l| l.split_whitespace().next()?.parse().ok())
        .unwrap_or(0);
    (ticks / 100.0, hwm)
}

/// Counts, every 5 ms, how many threads of the process are running; the sampler itself is
/// not counted.
struct Sampler {
    stop: Arc<AtomicBool>,
    one: Arc<AtomicU64>,
    all: Arc<AtomicU64>,
    /// The peaks of the anonymous and the file backed resident memory, in kilobytes.
    anon: Arc<AtomicU64>,
    file: Arc<AtomicU64>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Sampler {
    fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let one = Arc::new(AtomicU64::new(0));
        let all = Arc::new(AtomicU64::new(0));
        let anon = Arc::new(AtomicU64::new(0));
        let file = Arc::new(AtomicU64::new(0));
        let (s, o, a, an, fi) = (
            stop.clone(),
            one.clone(),
            all.clone(),
            anon.clone(),
            file.clone(),
        );
        let handle = std::thread::spawn(move || {
            let me = std::fs::read_to_string("/proc/thread-self/stat")
                .ok()
                .and_then(|s| s.split_whitespace().next().map(str::to_owned))
                .unwrap_or_default();
            while !s.load(Ordering::Relaxed) {
                let mut running = 0;
                if let Ok(dir) = std::fs::read_dir("/proc/self/task") {
                    for e in dir.flatten() {
                        if e.file_name().to_string_lossy() == me {
                            continue;
                        }
                        let st = std::fs::read_to_string(e.path().join("stat")).unwrap_or_default();
                        let state = st
                            .rsplit_once(')')
                            .and_then(|x| x.1.split_whitespace().next().map(str::to_owned));
                        if state.as_deref() == Some("R") {
                            running += 1;
                        }
                    }
                }
                let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
                let field = |name: &str| -> u64 {
                    status
                        .lines()
                        .find_map(|l| l.strip_prefix(name))
                        .and_then(|l| l.split_whitespace().next()?.parse().ok())
                        .unwrap_or(0)
                };
                an.fetch_max(field("RssAnon:"), Ordering::Relaxed);
                fi.fetch_max(field("RssFile:"), Ordering::Relaxed);
                a.fetch_add(1, Ordering::Relaxed);
                if running == 1 {
                    o.fetch_add(1, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        Self {
            stop,
            one,
            all,
            anon,
            file,
            handle: Some(handle),
        }
    }

    /// The share of the samples with exactly one running thread, and the peak anonymous and
    /// file backed memory in MiB.
    fn finish(mut self) -> (f64, u64, u64) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        let all = self.all.load(Ordering::Relaxed).max(1);
        (
            self.one.load(Ordering::Relaxed) as f64 / all as f64,
            self.anon.load(Ordering::Relaxed) >> 10,
            self.file.load(Ordering::Relaxed) >> 10,
        )
    }
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap_or_default()
        .split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

fn file() -> (PathBuf, usize, u64) {
    let path: PathBuf = std::env::var("SC_WAVE_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("sc-wave-measure.vcd"));
    let signals = env("SC_WAVE_SIGNALS", 100_000usize);
    let steps = env("SC_WAVE_STEPS", 1000u64);
    let percent = env("SC_WAVE_PERCENT", 10u64);
    if !path.exists() {
        let t = Instant::now();
        let (bits, changes) = write_vcd(&path, signals, steps, percent);
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        eprintln!(
            "generated {} in {:.1}s: {signals} signals, {bits} bits, {changes} changes, {} MiB",
            path.display(),
            t.elapsed().as_secs_f64(),
            size >> 20
        );
    }
    (path, signals, steps)
}

#[test]
#[ignore = "measurement"]
fn measure_activity() {
    let (path, _, _) = file();
    let threads = env("SC_WAVE_THREADS", 1usize);
    let size = std::fs::metadata(&path).map_or(0, |m| m.len());
    let (cpu0, _) = proc_usage();
    let load0 = load();
    let sampler = Sampler::start();
    let t = Instant::now();
    let w = Wave::open(&path).unwrap();
    let opened = t.elapsed();
    let all: Vec<usize> = (0..w.vars().len()).collect();
    let a = at(threads, || {
        w.activity(
            &all,
            &ActivityOptions {
                begin: None,
                end: None,
                range_bytes: 0,
            },
        )
    })
    .unwrap();
    let wall = t.elapsed().as_secs_f64();
    let (one, anon, filemem) = sampler.finish();
    let (cpu1, hwm) = proc_usage();
    let cpu = cpu1 - cpu0;
    let toggles: u64 = a.bits.iter().map(|b| b.transitions).sum();
    eprintln!(
        "MEASURE activity threads={threads} file={}MiB bits={} transitions={toggles} open={:.2}s wall={wall:.2}s cpu={cpu:.2}s peak_rss={}MiB peak_anon={anon}MiB peak_file={filemem}MiB efficiency={:.2} one_thread_share={:.2} load_before={load0} load_after={}",
        size >> 20,
        a.bits.len(),
        opened.as_secs_f64(),
        hwm >> 10,
        cpu / (wall * threads as f64),
        one,
        load()
    );
}

/// Reads the VCD and the FST of one simulation (`SC_WAVE_VCD`, `SC_WAVE_FST`), requires the
/// same numbers from both and prints the cost of each, at `SC_WAVE_THREADS` threads.
#[test]
#[ignore = "measurement"]
fn measure_vcd_and_fst_of_one_simulation() {
    let (Ok(vcd), Ok(fst)) = (std::env::var("SC_WAVE_VCD"), std::env::var("SC_WAVE_FST")) else {
        eprintln!("set SC_WAVE_VCD and SC_WAVE_FST");
        return;
    };
    let threads = env("SC_WAVE_THREADS", 1usize);
    let mut results = Vec::new();
    for (name, path) in [("vcd", vcd), ("fst", fst)] {
        let size = std::fs::metadata(&path).map_or(0, |m| m.len());
        let (cpu0, _) = proc_usage();
        let load0 = load();
        let sampler = Sampler::start();
        let t = Instant::now();
        let w = Wave::open(&path).unwrap();
        let all: Vec<usize> = (0..w.vars().len()).collect();
        let a = at(threads, || {
            w.activity(
                &all,
                &ActivityOptions {
                    begin: None,
                    end: None,
                    range_bytes: 0,
                },
            )
        })
        .unwrap();
        let wall = t.elapsed().as_secs_f64();
        let (one, anon, filemem) = sampler.finish();
        let (cpu1, hwm) = proc_usage();
        let cpu = cpu1 - cpu0;
        eprintln!(
            "MEASURE {name} threads={threads} file={}MiB bits={} wall={wall:.2}s cpu={cpu:.2}s peak_rss={}MiB peak_anon={anon}MiB peak_file={filemem}MiB efficiency={:.2} one_thread_share={one:.2} load_before={load0} load_after={}",
            size >> 20,
            a.bits.len(),
            hwm >> 10,
            cpu / (wall * threads as f64),
            load()
        );
        results.push(a.bits);
    }
    assert!(
        results[0] == results[1],
        "VCD and FST give different numbers"
    );
}

/// Writes a VCD of `flops` one bit flops and a clock of `cycles` periods; at every rising
/// edge each flop changes with the probability `percent`. Returns the number of changes.
fn write_sampling_vcd(path: &PathBuf, flops: usize, cycles: u64, percent: u64) -> u64 {
    let file = std::fs::File::create(path).expect("create");
    let mut out = std::io::BufWriter::with_capacity(1 << 20, file);
    writeln!(
        out,
        "$timescale 1 ps $end\n$scope module m $end\n$var wire 1 ~ clk $end"
    )
    .unwrap();
    let mut id = Vec::new();
    for i in 0..flops {
        id.clear();
        base94(i, &mut id);
        writeln!(
            out,
            "$var reg 1 {} q{i} $end",
            std::str::from_utf8(&id).unwrap()
        )
        .unwrap();
    }
    writeln!(out, "$upscope $end\n$enddefinitions $end\n#0\n0~").unwrap();
    let mut state: u64 = 0x2545_f491_4f6c_dd1d;
    let mut changes = 0u64;
    let mut line = Vec::new();
    for t in 0..cycles {
        // The flops change at the edge, in the file after the clock.
        writeln!(out, "#{}\n1~", t * 10 + 5).unwrap();
        for i in 0..flops {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let r = state >> 33;
            if t > 0 && r % 100 >= percent {
                continue;
            }
            line.clear();
            line.push(if (r >> 8) & 1 == 0 { b'0' } else { b'1' });
            base94(i, &mut line);
            line.push(b'\n');
            out.write_all(&line).unwrap();
            changes += 1;
        }
        writeln!(out, "#{}\n0~", t * 10 + 10).unwrap();
    }
    changes
}

/// Samples the flops of a generated trace at `SC_WAVE_THREADS` threads: `SC_WAVE_FLOPS` flops
/// (default 2000) over `SC_WAVE_CYCLES` clock cycles (default 100000), `SC_WAVE_WORDS` words
/// per bit (default 4), `SC_WAVE_PERCENT` percent of the flops change per cycle (default 20). An
/// existing file (`SC_WAVE_SAMPLE_FILE`, VCD or FST) is read as it is, with the clock `clk` and
/// the flops `q...`.
#[test]
#[ignore = "measurement"]
fn measure_sampling() {
    let flops = env("SC_WAVE_FLOPS", 2000usize);
    let cycles = env("SC_WAVE_CYCLES", 100_000u64);
    let percent = env("SC_WAVE_PERCENT", 20u64);
    let words = env("SC_WAVE_WORDS", 4usize);
    let threads = env("SC_WAVE_THREADS", 1usize);
    let path: PathBuf = std::env::var("SC_WAVE_SAMPLE_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("sc-wave-sampling.vcd"));
    if !path.exists() {
        let t = Instant::now();
        let changes = write_sampling_vcd(&path, flops, cycles, percent);
        eprintln!(
            "generated {} in {:.1}s: {flops} flops, {cycles} cycles, {changes} changes, {} MiB",
            path.display(),
            t.elapsed().as_secs_f64(),
            std::fs::metadata(&path).map_or(0, |m| m.len()) >> 20
        );
    }
    let size = std::fs::metadata(&path).map_or(0, |m| m.len());
    let w = Wave::open(&path).unwrap();
    // The clock is the variable `clk`; the flops are the one bit variables named `q...`.
    let clock = (0..w.vars().len())
        .find(|&v| w.vars()[v].name() == "clk")
        .expect("a variable clk");
    let ids: Vec<usize> = (0..w.vars().len())
        .filter(|&v| w.vars()[v].name().starts_with('q') && w.vars()[v].width() == 1)
        .collect();
    assert_ne!(ids.len(), 0);
    let o = SampleOptions {
        clock,
        edge: Edge::Rising,
        words,
        begin: None,
        end: None,
        chunk_bits: 0,
    };
    let (cpu0, _) = proc_usage();
    let load0 = load();
    let sampler = Sampler::start();
    let t = Instant::now();
    let blocks = std::sync::atomic::AtomicU64::new(0);
    let r = at(threads, || {
        w.sample(&ids, &o, |_| {
            blocks.fetch_add(1, Ordering::Relaxed);
        })
    })
    .unwrap();
    let wall = t.elapsed().as_secs_f64();
    let (one, anon, filemem) = sampler.finish();
    let (cpu1, hwm) = proc_usage();
    let cpu = cpu1 - cpu0;
    eprintln!(
        "MEASURE sampling threads={threads} file={}MiB bits={} cycles={} blocks={} unknown={} wall={wall:.2}s cpu={cpu:.2}s peak_rss={}MiB peak_anon={anon}MiB peak_file={filemem}MiB efficiency={:.2} one_thread_share={one:.2} load_before={load0} load_after={}",
        size >> 20,
        r.bits,
        r.cycles,
        blocks.load(Ordering::Relaxed),
        r.unknown_samples,
        hwm >> 10,
        cpu / (wall * threads as f64),
        load()
    );
}
