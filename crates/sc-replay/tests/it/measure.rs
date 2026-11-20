//! The cost of the replay of an RTL trace on the routed `ibex.minimal` (ignored: it needs the
//! plain netlist and an FST of the RTL simulation of `bench timing-correlate --design
//! ibex.minimal --rtl-trace`: `SC_REPLAY_NETLIST` is `.../rtl-trace/gate/netlist.v` and
//! `SC_REPLAY_TRACE` is `.../rtl-trace/loop_mem/trace.fst`; `SC_REPLAY_THREADS` is the thread
//! count, 8 by default, and `SC_REPLAY_WORDS` the words per net, the default of the replay
//! otherwise). Run alone, it prints wall time, CPU time, efficiency, the share of the time with at
//! most one thread busy, peak memory and the load average, for each phase (the netlist, the trace,
//! the pairing, the plan, and the whole replay, of which the sampling and the evaluation are what
//! the phases before it do not take):
//! `cargo nextest run --release -p sc-replay --run-ignored only --no-capture measure_replay`.
//! `measure_replay_generated` does the same on a generated netlist of `SC_REPLAY_CELLS` cells
//! (default 1000000) on `SC_REPLAY_INPUTS` inputs (default 1000) over `SC_REPLAY_CYCLES` cycles
//! (default 4096). `SC_REPLAY_COUNTS=0` leaves out the counts of the cells, `SC_REPLAY_MEMORY_MB`
//! sets the memory limit of the replay.
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::ignored_unit_patterns,
    clippy::manual_is_multiple_of,
    reason = "a measurement: wall-clock time is its result, and nothing reads it back"
)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sc_db::Db;
use sc_kernel::run_at;
use sc_replay::{Params, replay};
use sc_wave::Wave;

use crate::common;

/// The user and system CPU seconds of this process, and its peak resident memory in MiB.
fn usage() -> (f64, f64) {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let rest = &stat[stat.rfind(')').unwrap() + 2..];
    let f: Vec<&str> = rest.split(' ').collect();
    // Fields 14 and 15 of the line are utime and stime, in clock ticks of 10 ms.
    let cpu = (f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap()) / 100.0;
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let hwm = status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|l| l.trim().strip_suffix("kB"))
        .map(|k| k.trim().parse::<f64>().unwrap() / 1024.0)
        .unwrap();
    (cpu, hwm)
}

/// Samples the run time of every thread of the process (but its own) every 2 ms, and counts the
/// samples in which at most one thread ran for more than half of the interval.
struct Sampler {
    stop: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<(u64, u64)>,
}

impl Sampler {
    fn start() -> Sampler {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let me = std::fs::read_link("/proc/thread-self")
                .unwrap()
                .file_name()
                .unwrap()
                .to_owned();
            let read = || -> BTreeMap<String, u64> {
                let mut m = BTreeMap::new();
                for e in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
                    if e.file_name() == me {
                        continue;
                    }
                    if let Ok(t) = std::fs::read_to_string(e.path().join("schedstat")) {
                        let ns = t
                            .split(' ')
                            .next()
                            .and_then(|x| x.parse().ok())
                            .unwrap_or(0);
                        m.insert(e.file_name().to_string_lossy().into_owned(), ns);
                    }
                }
                m
            };
            let (mut total, mut le1) = (0_u64, 0_u64);
            let mut before = read();
            let mut at = std::time::Instant::now();
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(2));
                let now = read();
                let dt = at.elapsed().as_nanos() as u64;
                at = std::time::Instant::now();
                let busy = now
                    .iter()
                    .filter(|(k, v)| {
                        v.saturating_sub(before.get(*k).copied().unwrap_or(**v)) * 2 > dt
                    })
                    .count();
                total += 1;
                if busy <= 1 {
                    le1 += 1;
                }
                before = now;
            }
            (total, le1)
        });
        Sampler { stop, handle }
    }

    /// The share of samples with at most one busy thread.
    fn finish(self) -> f64 {
        self.stop.store(true, Ordering::Relaxed);
        let (total, le1) = self.handle.join().unwrap();
        le1 as f64 / total.max(1) as f64
    }
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap()
        .split(' ')
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Runs `f` on `threads` threads and prints the phase: wall time, CPU time, efficiency, the
/// share of the time with at most one thread busy, the peak RSS so far and the load.
fn phase<T: Send>(name: &str, threads: usize, f: impl FnOnce() -> T + Send) -> T {
    let (cpu0, _) = usage();
    let load0 = load();
    let sampler = Sampler::start();
    let start = std::time::Instant::now();
    let r = run_at(threads, f).unwrap();
    let wall = start.elapsed().as_secs_f64();
    let one_busy = sampler.finish();
    let (cpu1, hwm) = usage();
    let cpu = cpu1 - cpu0;
    println!(
        "PHASE {name:<8} threads {threads:>2}: wall {wall:>8.3} s, cpu {cpu:>8.3} s, efficiency {:.2}, \
         one thread busy {:>3.0} percent, peak RSS {hwm:.0} MiB, load before {load0}",
        cpu / (wall * threads as f64),
        100.0 * one_busy
    );
    r
}

/// The phases of one replay at `threads` threads, then the whole replay.
fn phases(snap: &sc_db::Snapshot, wave: &Wave, scope: &str, clock: &str, threads: usize) {
    let nl = phase("netlist", threads, || {
        sc_replay::Netlist::new(&snap.design).unwrap()
    });
    let trace = phase("trace", threads, || {
        sc_replay::read_trace(wave, scope).unwrap()
    });
    let mut m = phase("pairing", threads, || {
        sc_replay::map_names(
            &nl.flop_names(),
            &nl.other_seq(),
            &nl.port_names(),
            &trace.bits,
        )
    });
    let toggles = phase("toggles", threads, || {
        sc_replay::bit_toggles(wave, &trace.bits, &m.pending, None, None).unwrap()
    });
    m.split_unpaired(&trace.bits, &toggles);
    let to_u32 = |v: usize| u32::try_from(v).unwrap();
    let matches = sc_replay::plan::Matches {
        flops: m
            .pairs
            .iter()
            .map(|&(f, b)| (to_u32(f), to_u32(b)))
            .collect(),
        ports: m
            .port_pairs
            .iter()
            .map(|&(f, b)| (to_u32(f), to_u32(b)))
            .collect(),
        no_counts: std::env::var("SC_REPLAY_COUNTS").is_ok_and(|v| v == "0"),
    };
    let plan = phase("plan", threads, || {
        sc_replay::Plan::new(&nl, clock, &matches).unwrap()
    });
    let words: Option<usize> = std::env::var("SC_REPLAY_WORDS")
        .ok()
        .map(|v| v.parse().unwrap());
    let mut p = Params::new(scope, clock);
    p.words = words;
    p.counts = std::env::var("SC_REPLAY_COUNTS").map_or(true, |v| v != "0");
    p.memory = std::env::var("SC_REPLAY_MEMORY_MB")
        .map_or(sc_replay::run::DEFAULT_MEMORY, |v| {
            v.parse::<usize>().unwrap() << 20
        });
    let r = phase("replay", threads, || replay(&nl, wave, &p).unwrap());
    println!(
        "RESULT threads {threads}: nets {}, nodes {}, levels {}, cycles {}, words {}, bound {} MiB, simulated {:.3}",
        nl.nets.len(),
        plan.graph.len(),
        plan.graph.depth(),
        r.cycles,
        r.words,
        r.bound >> 20,
        r.simulated_share()
    );
}

fn threads_list() -> Vec<usize> {
    std::env::var("SC_REPLAY_THREADS")
        .unwrap_or_else(|_| "1,8,28".to_owned())
        .split(',')
        .map(|v| v.parse().unwrap())
        .collect()
}

#[test]
#[ignore = "needs the netlist and the trace of the rtl trace step"]
fn measure_replay_ibex() {
    let netlist = std::env::var("SC_REPLAY_NETLIST").expect("SC_REPLAY_NETLIST");
    let trace = std::env::var("SC_REPLAY_TRACE").expect("SC_REPLAY_TRACE");
    let text = std::fs::read(&netlist).unwrap();
    let (parsed, _) = sc_verilog::read::read(&text, "netlist.v").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    sc_io::verilog::load(&[parsed], Some("ibex_minimal_synth"), &mut t).unwrap();
    let _ = t.commit("t");
    let snap = db.snapshot();
    let wave = Wave::open(&trace).unwrap();
    for threads in threads_list() {
        for _ in 0..2 {
            phases(&snap, &wave, "ibex_tb/dut", "clk_i", threads);
        }
    }
}

/// A generated netlist: `inputs` inputs, `cells` cells of two inputs each reading recent nets,
/// and a VCD of `cycles` cycles of random inputs.
#[test]
#[ignore = "a measurement of a large generated design"]
fn measure_replay_generated() {
    use std::fmt::Write as _;
    let env = |k: &str, d: usize| std::env::var(k).map_or(d, |v| v.parse().unwrap());
    let (cells, inputs, cycles) = (
        env("SC_REPLAY_CELLS", 1_000_000),
        env("SC_REPLAY_INPUTS", 1000),
        env("SC_REPLAY_CYCLES", 4096),
    );
    let mut x = 0x2545_F491_4F6C_DD1D_u64;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut v = String::with_capacity(cells * 70);
    v.push_str("module top(input clk");
    for i in 0..inputs {
        write!(v, ", input i{i}").unwrap();
    }
    v.push_str(");\n");
    for k in 0..cells {
        writeln!(v, "wire w{k};").unwrap();
    }
    let name = |n: usize| {
        if n < inputs {
            format!("i{n}")
        } else {
            format!("w{}", n - inputs)
        }
    };
    let kinds = ["and2_1", "or2_1", "xor2_1", "nand2_1"];
    for k in 0..cells {
        let avail = inputs + k;
        let pick = |r: &mut dyn FnMut() -> u64| {
            if r() % 4 == 0 {
                (r() % avail as u64) as usize
            } else {
                avail - 1 - (r() % avail.min(2000) as u64) as usize
            }
        };
        let (a, b) = (pick(&mut next), pick(&mut next));
        let kind = kinds[(next() % 4) as usize];
        let out = if kind == "nand2_1" { "Y" } else { "X" };
        writeln!(
            v,
            "sky130_fd_sc_hd__{kind} c{k} (.A({}), .B({}), .{out}(w{k}));",
            name(a),
            name(b)
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let (parsed, _) = sc_verilog::read::read(v.as_bytes(), "gen.v").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    sc_io::verilog::load(&[parsed], Some("top"), &mut t).unwrap();
    let _ = t.commit("t");
    let snap = db.snapshot();
    let mut s = String::from(
        "$timescale 1ns $end\n$scope module tb $end\n$scope module dut $end\n$var wire 1 c clk $end\n",
    );
    for i in 0..inputs {
        writeln!(s, "$var wire 1 s{i} i{i} $end").unwrap();
    }
    s.push_str("$upscope $end\n$upscope $end\n$enddefinitions $end\n#0\n0c\n");
    for k in 0..cycles {
        writeln!(s, "#{}", 10 * k + 2).unwrap();
        for i in 0..inputs {
            if k == 0 || next() % 4 == 0 {
                writeln!(s, "{}s{i}", next() % 2).unwrap();
            }
        }
        writeln!(s, "#{}\n1c\n#{}\n0c", 10 * k + 5, 10 * k + 8).unwrap();
    }
    writeln!(s, "#{}", 10 * cycles + 9).unwrap();
    let wave = Wave::from_vcd_bytes(s.as_bytes()).unwrap();
    drop(s);
    for threads in threads_list() {
        phases(&snap, &wave, "tb/dut", "clk", threads);
    }
}
