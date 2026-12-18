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
//!
//! `measure_gate_level_simulation` simulates a gate-level netlist with random inputs under
//! Verilator, once with the VCD tracer and once with the FST tracer, and reads both. It is run
//! by hand and its files are never committed; its header says what it needs.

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
use crate::fst_build::generated;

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

/// Writes into `SC_WAVE_SAMPLE_FILE` an FST of one data section (the test builder; Icarus Verilog
/// and Verilator start a new section every 10 to 22 MiB of unpacked values): a clock `s0` and
/// `SC_WAVE_FLOPS` signals `s1...` (default 1000) of `SC_WAVE_WIDTH` bits (default 64) over
/// `SC_WAVE_CYCLES` clock steps (default 12000), each changing with the odds of the builder.
/// Measure it with `measure_sampling`, `SC_WAVE_CLOCK=s0 SC_WAVE_SELECT=s SC_WAVE_WIDE=1`.
#[test]
#[ignore = "measurement"]
fn measure_write_one_section_fst() {
    let path = PathBuf::from(std::env::var("SC_WAVE_SAMPLE_FILE").expect("SC_WAVE_SAMPLE_FILE"));
    let signals = env("SC_WAVE_FLOPS", 1000usize);
    let steps = env("SC_WAVE_CYCLES", 12_000u64);
    let width = env("SC_WAVE_WIDTH", 64u32);
    let mut widths = vec![1u32];
    widths.extend(std::iter::repeat_n(width, signals));
    let t = generated(&widths, steps, 1, 7);
    let bytes = t.fst();
    std::fs::write(&path, &bytes).unwrap();
    eprintln!(
        "wrote {} ({} MiB): one section, {signals} signals of {width} bits, {steps} steps",
        path.display(),
        bytes.len() >> 20
    );
}

/// Samples the flops of a generated trace at `SC_WAVE_THREADS` threads: `SC_WAVE_FLOPS` flops
/// (default 2000) over `SC_WAVE_CYCLES` clock cycles (default 100000), `SC_WAVE_WORDS` words
/// per bit (default 4), `SC_WAVE_PERCENT` percent of the flops change per cycle (default 20). An
/// existing file (`SC_WAVE_SAMPLE_FILE`, VCD or FST) is read as it is, with the clock named by
/// `SC_WAVE_CLOCK` (default `clk`) and the variables of one bit whose name starts with
/// `SC_WAVE_SELECT` (default `q`; empty selects every variable of one bit; with `SC_WAVE_WIDE=1`
/// every variable that matches, whatever its width). `SC_WAVE_GROUP` sets the unpacked bytes at
/// which the groups of runs of a section close (0 is the default).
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
    let clock_name = std::env::var("SC_WAVE_CLOCK").unwrap_or_else(|_| "clk".to_owned());
    let select = std::env::var("SC_WAVE_SELECT").unwrap_or_else(|_| "q".to_owned());
    let wide = env("SC_WAVE_WIDE", 0u8) == 1;
    let group = env("SC_WAVE_GROUP", 0usize);
    let clock = (0..w.vars().len())
        .find(|&v| w.vars()[v].name() == clock_name)
        .expect("the clock variable");
    let ids: Vec<usize> = (0..w.vars().len())
        .filter(|&v| w.vars()[v].name().starts_with(&select) && (wide || w.vars()[v].width() == 1))
        .collect();
    assert_ne!(ids.len(), 0);
    let o = SampleOptions {
        clock,
        edge: Edge::Rising,
        words,
        begin: None,
        end: None,
        chunk_bits: 0,
        group_bytes: 0,
    };
    let (cpu0, _) = proc_usage();
    let load0 = load();
    let sampler = Sampler::start();
    let t = Instant::now();
    let blocks = std::sync::atomic::AtomicU64::new(0);
    let r = at(threads, || {
        w.sample_groups(&ids, &o, 0, group, |_| {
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

/// The activity of the file at `threads` threads with the cost printed.
fn report_activity(
    name: &str,
    path: &std::path::Path,
    threads: usize,
) -> Vec<sc_wave::BitActivity> {
    let size = std::fs::metadata(path).map_or(0, |m| m.len());
    let (cpu0, _) = proc_usage();
    let load0 = load();
    let sampler = Sampler::start();
    let t = Instant::now();
    let w = Wave::open(path).unwrap();
    let all: Vec<usize> = (0..w.vars().len()).collect();
    let a = at(threads, || w.activity(&all, &ActivityOptions::default())).unwrap();
    let wall = t.elapsed().as_secs_f64();
    let (one, anon, filemem) = sampler.finish();
    let (cpu1, hwm) = proc_usage();
    let cpu = cpu1 - cpu0;
    eprintln!(
        "MEASURE {name} threads={threads} file={}MiB vars={} bits={} wall={wall:.2}s cpu={cpu:.2}s peak_rss={}MiB peak_anon={anon}MiB peak_file={filemem}MiB efficiency={:.2} one_thread_share={one:.2} load_before={load0} load_after={}",
        size >> 20,
        w.vars().len(),
        a.bits.len(),
        hwm >> 10,
        cpu / (wall * threads as f64),
        load()
    );
    a.bits
}

/// The names of the cells of the library in `netlist`, and the ports of the module `top` with
/// their widths: `(name, input, width)`.
fn netlist_shape(netlist: &str, top: &str) -> (Vec<String>, Vec<(String, bool, usize)>) {
    let mut cells = std::collections::BTreeSet::new();
    let mut rest = netlist;
    while let Some(at) = rest.find("sky130_fd_sc_hd__") {
        let tail = &rest[at + "sky130_fd_sc_hd__".len()..];
        let n = tail
            .bytes()
            .take_while(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
            .count();
        cells.insert(tail[..n].to_owned());
        rest = &tail[n..];
    }
    let head = netlist
        .find(&format!("module {top} ("))
        .expect("the top module");
    let body = &netlist[head..];
    let body = &body[..body.find("endmodule").expect("endmodule")];
    let mut ports = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        let (input, rest) = if let Some(r) = line.strip_prefix("input ") {
            (true, r)
        } else if let Some(r) = line.strip_prefix("output ") {
            (false, r)
        } else {
            continue;
        };
        let rest = rest.trim_end_matches(';').trim();
        let (width, name) = match rest.strip_prefix('[') {
            Some(r) => {
                let (range, name) = r.split_once(']').expect("a range");
                let hi: usize = range.split(':').next().unwrap().parse().unwrap();
                (hi + 1, name.trim())
            }
            None => (1, rest),
        };
        ports.push((name.to_owned(), input, width));
    }
    (cells.into_iter().collect(), ports)
}

/// Builds the netlist with a random testbench and runs it, with the tracer `flag`
/// (`--trace` or `--trace-fst`), into `dir`; returns the path of the trace.
fn simulate(
    dir: &std::path::Path,
    flag: &str,
    ext: &str,
    netlist: &std::path::Path,
    top: &str,
    cycles: u64,
) -> PathBuf {
    let trace = dir.join(format!("sim.{ext}"));
    if trace.exists() {
        return trace;
    }
    let text = std::fs::read_to_string(netlist).expect("the netlist");
    let (cells, ports) = netlist_shape(&text, top);
    let models = PathBuf::from(std::env::var("SC_SKY130_MODELS").expect("SC_SKY130_MODELS"));
    let verilator = PathBuf::from(std::env::var("SC_VERILATOR").expect("SC_VERILATOR"));
    std::fs::create_dir_all(dir).unwrap();
    let mut tb =
        String::from("`timescale 1ns/1ps\nmodule tb;\n  reg clk_i = 0;\n  reg rst_ni = 0;\n");
    let mut conn = Vec::new();
    let mut random = Vec::new();
    for (name, input, width) in &ports {
        match (name.as_str(), input) {
            ("clk_i" | "rst_ni", _) => conn.push(format!(".{name}({name})")),
            (_, true) => {
                tb.push_str(&format!("  reg [{}:0] {name};\n", width - 1));
                conn.push(format!(".{name}({name})"));
                random.push((name.clone(), *width));
            }
            (_, false) => conn.push(format!(".{name}()")),
        }
    }
    tb.push_str(&format!(
        "  {top} dut({});\n  always #5 clk_i = ~clk_i;\n  integer i;\n  initial begin\n",
        conn.join(", ")
    ));
    tb.push_str("    $dumpfile(`DUMPFILE);\n    $dumpvars(0, tb);\n");
    for (name, _) in &random {
        tb.push_str(&format!("    {name} = 0;\n"));
    }
    tb.push_str(&format!("    repeat (4) @(posedge clk_i);\n    #1 rst_ni = 1;\n    for (i = 0; i < {cycles}; i = i + 1) begin\n      @(negedge clk_i);\n"));
    for (name, width) in &random {
        let words = vec!["$urandom"; width.div_ceil(32)].join(", ");
        tb.push_str(&format!("      {name} = {{{words}}};\n"));
    }
    tb.push_str("    end\n    $finish;\n  end\nendmodule\n");
    std::fs::write(dir.join("tb.v"), &tb).unwrap();
    // The models of the cells that the netlist uses: `cells/<kind>/<cell>.functional.v`.
    let mut files = vec![netlist.to_path_buf()];
    let mut include = String::new();
    for c in &cells {
        let kind = c.rsplit_once('_').map_or(c.as_str(), |(k, n)| {
            if n.bytes().all(|b| b.is_ascii_digit()) {
                k
            } else {
                c.as_str()
            }
        });
        let f = models
            .join("cells")
            .join(kind)
            .join(format!("sky130_fd_sc_hd__{c}.functional.v"));
        if f.exists() {
            include = models.join("cells").join(kind).display().to_string();
            files.push(f);
        }
    }
    files.push(dir.join("tb.v"));
    let list = files
        .iter()
        .map(|f| f.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    std::fs::write(dir.join("files.f"), list).unwrap();
    let obj = dir.join(format!("obj_{ext}"));
    // `SC_WAVE_VL_FLAGS`: more arguments of Verilator (the include and library paths of lz4
    // and zlib, which the FST tracer needs).
    let extra: Vec<String> = std::env::var("SC_WAVE_VL_FLAGS")
        .unwrap_or_default()
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    let status = std::process::Command::new(verilator.join("bin/verilator"))
        .args([
            "--binary",
            flag,
            "--timing",
            "-Wno-fatal",
            "-j",
            "6",
            "--top-module",
            "tb",
        ])
        .args([
            "--x-assign",
            "fast",
            "--x-initial",
            "fast",
            "-DFUNCTIONAL",
            "-DUNIT_DELAY=",
        ])
        .arg(format!("-DDUMPFILE=\"sim.{ext}\""))
        .arg(format!("-I{include}"))
        .args(["-f".to_owned(), dir.join("files.f").display().to_string()])
        .args([
            "--Mdir".to_owned(),
            obj.display().to_string(),
            "-o".to_owned(),
            "vl".to_owned(),
        ])
        .args(&extra)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("verilator");
    assert!(status.success(), "verilator failed");
    let status = std::process::Command::new(obj.join("vl"))
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .status()
        .expect("the simulation");
    assert!(status.success());
    trace
}

/// Simulates the gate-level netlist `SC_WAVE_NETLIST` (module `SC_WAVE_TOP`, default
/// `ibex_minimal_synth`) of the sky130 library with random inputs for `SC_WAVE_CYCLES` clock
/// cycles (default 20000) under Verilator (`SC_VERILATOR`, the directory with `bin/verilator`),
/// with the PDK functional models of `SC_SKY130_MODELS`; the FST tracer needs the lz4 and zlib
/// headers and libraries in `SC_WAVE_VL_FLAGS` (`-CFLAGS -I... -LDFLAGS "-L... -llz4 -lz"`).
/// The traces go to `SC_WAVE_WORK` (default in the temp directory). It reads the FST at 1 and at
/// `SC_WAVE_THREADS` threads, and with `SC_WAVE_VCD=1` the VCD of the same run too, and requires
/// the same numbers from all of them.
#[test]
#[ignore = "measurement"]
fn measure_gate_level_simulation() {
    let Ok(netlist) = std::env::var("SC_WAVE_NETLIST") else {
        eprintln!("set SC_WAVE_NETLIST, SC_SKY130_MODELS and SC_VERILATOR");
        return;
    };
    let top = std::env::var("SC_WAVE_TOP").unwrap_or_else(|_| "ibex_minimal_synth".to_owned());
    let cycles = env("SC_WAVE_CYCLES", 20_000u64);
    let threads = env("SC_WAVE_THREADS", 8usize);
    let dir = std::env::var("SC_WAVE_WORK")
        .map(PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir().join("sc-wave-gate-level"));
    let netlist = PathBuf::from(netlist);
    let fst = simulate(
        &dir.join("fst"),
        "--trace-fst",
        "fst",
        &netlist,
        &top,
        cycles,
    );
    let one = report_activity("gate-level fst", &fst, 1);
    let many = report_activity("gate-level fst", &fst, threads);
    assert!(
        one == many,
        "the FST gives other numbers at {threads} threads"
    );
    if env("SC_WAVE_VCD", 1u8) == 1 {
        let vcd = simulate(&dir.join("vcd"), "--trace", "vcd", &netlist, &top, cycles);
        let v1 = report_activity("gate-level vcd", &vcd, 1);
        let vn = report_activity("gate-level vcd", &vcd, threads);
        assert!(v1 == vn, "the VCD gives other numbers at {threads} threads");
        assert!(
            v1 == one,
            "the VCD and the FST of one run give other numbers"
        );
    }
}
