//! The cost of `propagate` on the routed `ibex.minimal` (ignored: it needs the plain netlist and
//! SDC of `bench/reference/ibex-routed` in the folder `SC_POWER_IBEX`; decompress the `.zst`
//! file first; `SC_POWER_RING` sets the nets of the ring test, 350000 by default, about a million nets in one component). Run each test alone, it prints wall time, CPU time and peak memory:
//! `SC_POWER_IBEX=<dir> cargo nextest run -p sc-power --run-ignored only --no-capture measure_`.
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::ignored_unit_patterns,
    clippy::format_push_string,
    reason = "a measurement: wall-clock time is its result, and nothing reads it back"
)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sc_kernel::{Job, run_at};
use sc_power::{Group, PowerKnobs, analyse, propagate};
use sc_timing::Scenario;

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

/// One timed run of `analyse` at `threads` threads; the first round prints the totals and notes.
fn power_round(
    timer: &mut sc_timing::Timer,
    snap: &sc_db::Snapshot,
    acts: &sc_power::Activities,
    threads: usize,
    round: usize,
) {
    let (cpu0, _) = usage();
    let load0 = load();
    let sampler = Sampler::start();
    let start = std::time::Instant::now();
    let (rep, diags) = run_at(threads, || {
        analyse(timer, Scenario(0), snap, acts, &Job::new(None)).unwrap()
    })
    .unwrap();
    let wall = start.elapsed().as_secs_f64();
    let one_busy = sampler.finish();
    let (cpu1, hwm) = usage();
    let cpu = cpu1 - cpu0;
    println!(
        "power threads {threads} round {round}: wall {wall:.3} s, cpu {cpu:.3} s, \
         efficiency {:.2}, at most one thread busy {:.0} percent of the time, peak RSS \
         {hwm:.0} MiB, instances {}, load before {load0}",
        cpu / (wall * f64::from(u32::try_from(threads).unwrap())),
        100.0 * one_busy,
        rep.per_inst.len()
    );
    if round == 0 {
        for g in Group::ALL {
            let p = rep.groups[&g];
            println!(
                "{:14} leakage {:12.3} nW internal {:14.1} nW switching {:14.1} nW",
                g.name(),
                p.leakage_nw,
                p.internal_nw,
                p.switching_nw
            );
        }
        let t = rep.total();
        println!(
            "total          leakage {:12.3} nW internal {:14.1} nW switching {:14.1} nW",
            t.leakage_nw, t.internal_nw, t.switching_nw
        );
        println!("activity share {:?}", rep.activity_share);
        for d in &diags {
            println!("{} {}", d.code().as_str(), d.message);
        }
    }
}

/// A ring of `n` flops with an AND and an XOR in front of each: one component of 3 `n` nets,
/// where every net moves in the first sweeps (the gain of a hop is a half).
fn ring_logic(n: usize) -> String {
    use std::fmt::Write as _;
    let mut v = String::from("module top(input clk");
    for i in 0..n {
        write!(v, ", input a{i}, input b{i}").unwrap();
    }
    v.push_str(");\n");
    for i in 0..n {
        let p = (i + n - 1) % n;
        writeln!(
            v,
            "wire g{i}, h{i}, q{i};\n\
             sky130_fd_sc_hd__and2_1 ga{i} (.A(a{i}), .B(q{p}), .X(g{i}));\n\
             sky130_fd_sc_hd__xor2_1 gx{i} (.A(g{i}), .B(b{i}), .X(h{i}));\n\
             sky130_fd_sc_hd__dfxtp_1 f{i} (.CLK(clk), .D(h{i}), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Design {
    Ibex,
    Wide,
    Ring,
}

fn measure(threads: usize, design: Design, power: bool) {
    let snap = if design == Design::Ring {
        let n = std::env::var("SC_POWER_RING")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(350_000);
        common::design(&ring_logic(n), common::SDC)
    } else if design == Design::Wide {
        let n = std::env::var("SC_POWER_WIDE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(150_000);
        common::design(&crate::activity::wide(n), common::SDC)
    } else {
        let Ok(dir) = std::env::var("SC_POWER_IBEX") else {
            eprintln!("SC_POWER_IBEX is not set");
            return;
        };
        let dir = std::path::Path::new(&dir);
        let v = std::fs::read_to_string(dir.join("netlist.v")).unwrap();
        let sdc = std::fs::read_to_string(dir.join("flow.sdc")).unwrap();
        let (netlist, _) = sc_verilog::read::read(v.as_bytes(), "netlist.v").unwrap();
        let mut db = sc_db::Db::new();
        let mut t = db.begin();
        t.set_libs(common::sky130().clone()).unwrap();
        sc_io::verilog::load(&[netlist], Some("ibex_minimal_synth"), &mut t).unwrap();
        let cmds = sc_io::sdc::read(sdc.as_bytes(), "flow.sdc").unwrap().0;
        t.add_constraints("flow.sdc", "default", cmds).unwrap();
        let _ = t.commit("ibex");
        db.snapshot()
    };
    let mut timer = common::timer(&snap);
    let (_, built) = usage();
    println!("timer built, peak RSS so far {built:.0} MiB");
    let acts = propagate(
        &timer,
        &snap,
        &PowerKnobs::default(),
        &BTreeMap::new(),
        &Job::new(None),
    )
    .unwrap()
    .0;
    for round in 0..3 {
        if power {
            power_round(&mut timer, &snap, &acts, threads, round);
            continue;
        }
        let (cpu0, _) = usage();
        let load0 = load();
        let sampler = Sampler::start();
        let start = std::time::Instant::now();
        let (a, diags) = run_at(threads, || {
            propagate(
                &timer,
                &snap,
                &PowerKnobs::default(),
                &BTreeMap::new(),
                &Job::new(None),
            )
            .unwrap()
        })
        .unwrap();
        let wall = start.elapsed().as_secs_f64();
        let one_busy = sampler.finish();
        let (cpu1, hwm) = usage();
        let cpu = cpu1 - cpu0;
        println!(
            "threads {threads} round {round}: wall {wall:.3} s, cpu {cpu:.3} s, efficiency \
             {:.2}, at most one thread busy {:.0} percent of the time, peak RSS {hwm:.0} MiB, \
             nets {}, load before {load0}",
            cpu / (wall * f64::from(u32::try_from(threads).unwrap())),
            100.0 * one_busy,
            a.flat().len()
        );
        if round == 0 {
            println!("{:?}", a.solve());
            for d in &diags {
                println!("{} {}", d.code().as_str(), d.message);
            }
        }
    }
}

#[test]
#[ignore = "measurement: needs the reference netlist"]
fn measure_1_thread() {
    measure(1, Design::Ibex, false);
}

#[test]
#[ignore = "measurement: needs the reference netlist"]
fn measure_8_threads() {
    measure(8, Design::Ibex, false);
}

#[test]
#[ignore = "measurement: a generated design, SC_POWER_WIDE cells per level"]
fn measure_wide_1_thread() {
    measure(1, Design::Wide, false);
}

#[test]
#[ignore = "measurement: a generated design, SC_POWER_WIDE cells per level"]
fn measure_wide_8_threads() {
    measure(8, Design::Wide, false);
}

#[test]
#[ignore = "measurement: a generated ring of SC_POWER_RING flops, one component of about a million nets"]
fn measure_ring_1_thread() {
    measure(1, Design::Ring, false);
}

#[test]
#[ignore = "measurement: a generated ring of SC_POWER_RING flops, one component of about a million nets"]
fn measure_ring_8_threads() {
    measure(8, Design::Ring, false);
}

#[test]
#[ignore = "measurement: needs the reference netlist"]
fn measure_power_1_thread() {
    measure(1, Design::Ibex, true);
}

#[test]
#[ignore = "measurement: needs the reference netlist"]
fn measure_power_8_threads() {
    measure(8, Design::Ibex, true);
}

#[test]
#[ignore = "measurement: a generated design, SC_POWER_WIDE cells per level"]
fn measure_power_wide_1_thread() {
    measure(1, Design::Wide, true);
}

#[test]
#[ignore = "measurement: a generated design, SC_POWER_WIDE cells per level"]
fn measure_power_wide_8_threads() {
    measure(8, Design::Wide, true);
}

/// The instances of a SAIF file below `top`, built from the `/` of the net names.
#[derive(Default)]
struct Tree {
    kids: BTreeMap<String, Tree>,
    nets: Vec<(String, u32)>,
}

fn escaped(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if !(c.is_ascii_alphanumeric() || c == '_') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn write_tree(t: &Tree, s: &mut String) {
    use std::fmt::Write as _;
    if !t.nets.is_empty() {
        s.push_str("(NET\n");
        for (name, i) in &t.nets {
            let t1 = 1000 * u64::from(i % 997);
            writeln!(
                s,
                "({name} (T0 {}) (T1 {t1}) (TC {}))",
                1_000_000_u64 - t1,
                i % 5003
            )
            .unwrap();
        }
        s.push_str(")\n");
    }
    for (k, v) in &t.kids {
        writeln!(s, "(INSTANCE {}", escaped(k)).unwrap();
        write_tree(v, s);
        s.push_str(")\n");
    }
}

/// A backward SAIF file with an entry for every net of the top module, in the instance
/// hierarchy of the `/` of the names: `TC` from the index, the times add up to the duration. A bit
/// net is written in the bus form.
fn saif_of_every_net(d: &sc_db::Design) -> String {
    let mut root = Tree::default();
    for i in 0..d.nets.len() {
        let Some(name) = sc_power::annotation::net_name(d, i) else {
            continue;
        };
        let (path, local) = name.rsplit_once('/').unwrap_or(("", &name));
        let (base, bit) = match local.rfind('[') {
            Some(k) if *d.nets.bit.get(i) != i32::MIN => (&local[..k], &local[k..]),
            _ => (local, ""),
        };
        let mut node = &mut root;
        for seg in path.split('/').filter(|p| !p.is_empty()) {
            node = node.kids.entry(seg.to_owned()).or_default();
        }
        node.nets.push((format!("{}{bit}", escaped(base)), i));
    }
    let mut s = String::from(
        "(SAIFILE\n(SAIFVERSION \"2.0\")\n(DIRECTION \"backward\")\n(DESIGN \"top\")\n\
         (DIVIDER /)\n(TIMESCALE 1 ns)\n(DURATION 1000000)\n(INSTANCE top\n",
    );
    write_tree(&root, &mut s);
    s.push_str(")\n)\n");
    s
}

fn measure_saif(threads: usize, wide: bool) {
    let snap = if wide {
        let n = std::env::var("SC_POWER_WIDE")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(150_000);
        common::design(&crate::activity::wide(n), common::SDC)
    } else {
        let Ok(dir) = std::env::var("SC_POWER_IBEX") else {
            eprintln!("SC_POWER_IBEX is not set");
            return;
        };
        let v = std::fs::read_to_string(std::path::Path::new(&dir).join("netlist.v")).unwrap();
        let (netlist, _) = sc_verilog::read::read(v.as_bytes(), "netlist.v").unwrap();
        let mut db = sc_db::Db::new();
        let mut t = db.begin();
        t.set_libs(common::sky130().clone()).unwrap();
        sc_io::verilog::load(&[netlist], Some("ibex_minimal_synth"), &mut t).unwrap();
        let _ = t.commit("ibex");
        db.snapshot()
    };
    let text = saif_of_every_net(&snap.design);
    let (_, base) = usage();
    println!(
        "saif file {:.1} MiB, design loaded, peak RSS so far {base:.0} MiB",
        text.len() as f64 / 1_048_576.0
    );
    for round in 0..3 {
        let (cpu0, _) = usage();
        let load0 = load();
        let sampler = Sampler::start();
        let start = std::time::Instant::now();
        let (out, ts) = run_at(threads, || {
            let (saif, _) = sc_saif::read(text.as_bytes(), "all.saif").unwrap();
            let t_read = start.elapsed().as_secs_f64();
            let m =
                sc_power::annotation::annotate_saif(&saif, "top", "all.saif", &snap.design, false)
                    .unwrap();
            let t_ann = start.elapsed().as_secs_f64();
            if round == 0 {
                for d in m.report.notes() {
                    println!("{} {}", d.code().as_str(), d.message);
                }
            }
            let dn = sc_power::annotation::DesignNets::of(&snap.design).unwrap();
            let a = m.annotation.apply(&snap.design, &dn);
            (
                (m.report.annotated, m.report.nets, a.nets.len()),
                (t_read, t_ann, start.elapsed().as_secs_f64()),
            )
        })
        .unwrap();
        let wall = start.elapsed().as_secs_f64();
        let one_busy = sampler.finish();
        let (cpu1, hwm) = usage();
        let cpu = cpu1 - cpu0;
        println!(
            "saif threads {threads} round {round}: wall {wall:.3} s (read {:.3}, annotate {:.3}, \
             apply {:.3}), cpu {cpu:.3} s, efficiency {:.2}, at most one thread busy {:.0} \
             percent, peak RSS {hwm:.0} MiB (design alone {base:.0}), annotated {} of {} nets, \
             applied {}, load before {load0}",
            ts.0,
            ts.1 - ts.0,
            ts.2 - ts.1,
            cpu / (wall * f64::from(u32::try_from(threads).unwrap())),
            100.0 * one_busy,
            out.0,
            out.1,
            out.2
        );
    }
}

#[test]
#[ignore = "measurement: needs the reference netlist"]
fn measure_saif_1_thread() {
    measure_saif(1, false);
}

#[test]
#[ignore = "measurement: needs the reference netlist"]
fn measure_saif_8_threads() {
    measure_saif(8, false);
}

#[test]
#[ignore = "measurement: a generated design, SC_POWER_WIDE cells per level"]
fn measure_saif_wide_1_thread() {
    measure_saif(1, true);
}

#[test]
#[ignore = "measurement: a generated design, SC_POWER_WIDE cells per level"]
fn measure_saif_wide_8_threads() {
    measure_saif(8, true);
}

/// A hierarchical netlist: `m` modules that are each instantiated once under the top, in a
/// chain; each holds `w` inverters in a chain and has the ports `i` and `o`. Every module has
/// one instance, so the read is not refused (`PWR0058`).
fn hier_netlist(m: usize, w: usize) -> String {
    use std::fmt::Write as _;
    let mut v = String::new();
    for k in 0..m {
        writeln!(v, "module b{k} (input i, output o);").unwrap();
        for j in 0..w.saturating_sub(1) {
            writeln!(v, "wire t{j};").unwrap();
        }
        for j in 0..w {
            let a = if j == 0 {
                "i".to_owned()
            } else {
                format!("t{}", j - 1)
            };
            let y = if j + 1 == w {
                "o".to_owned()
            } else {
                format!("t{j}")
            };
            writeln!(v, "sky130_fd_sc_hd__inv_1 g{j} (.A({a}), .Y({y}));").unwrap();
        }
        v.push_str("endmodule\n");
    }
    v.push_str("module top (input a, output y);\n");
    for k in 1..m {
        writeln!(v, "wire s{k};").unwrap();
    }
    for k in 0..m {
        let i = if k == 0 {
            "a".to_owned()
        } else {
            format!("s{k}")
        };
        let o = if k + 1 == m {
            "y".to_owned()
        } else {
            format!("s{}", k + 1)
        };
        writeln!(v, "b{k} x{k} (.i({i}), .o({o}));").unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The module-boundary join (`sc_db::hier::join_nets`, parallel, one class lookup for each net of the
/// design) of a hierarchical design, and the whole match of a one-entry file on it:
/// `SC_POWER_HIER` modules (2000 by default) of `SC_POWER_HIER_WIDTH` inverters (100). It prints
/// each step, three rounds. Run alone: `cargo nextest run -p sc-power --run-ignored only
/// --no-capture measure_hier`.
fn measure_hier(threads: usize) {
    let var = |k: &str, d: usize| {
        std::env::var(k)
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(d)
    };
    let (m, w) = (var("SC_POWER_HIER", 2000), var("SC_POWER_HIER_WIDTH", 100));
    let v = hier_netlist(m, w);
    let (netlist, _) = sc_verilog::read::read(v.as_bytes(), "hier.v").unwrap();
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    sc_io::verilog::load(&[netlist], Some("top"), &mut t).unwrap();
    let _ = t.commit("hier");
    let snap = db.snapshot();
    let d = &snap.design;
    println!(
        "hier threads {threads}: {m} modules of {w} inverters: {} nets, {} instances, {} pins",
        d.nets.len(),
        d.insts.len(),
        d.pins.len()
    );
    let text = "(SAIFILE\n(SAIFVERSION \"2.0\")\n(DIRECTION \"backward\")\n(DESIGN \"top\")\n\
                (DIVIDER /)\n(TIMESCALE 1 ns)\n(DURATION 1000)\n(INSTANCE top (NET (a (T0 500) \
                (T1 500) (TC 10))))\n)\n";
    let (saif, _) = sc_saif::read(text.as_bytes(), "one.saif").unwrap();
    for round in 0..3 {
        let load0 = load();
        let (out, _) = run_at(threads, || {
            let t0 = std::time::Instant::now();
            let prefix = sc_db::hier::module_prefixes(d).unwrap();
            let t_prefix = t0.elapsed().as_secs_f64();
            let t1 = std::time::Instant::now();
            let classes = sc_db::hier::join_nets(d, &prefix);
            let t_join = t1.elapsed().as_secs_f64();
            let t2 = std::time::Instant::now();
            let mut roots = 0_u64;
            for k in 0..d.nets.len() {
                roots += u64::from(classes.find(k) == k);
            }
            let t_find = t2.elapsed().as_secs_f64();
            let t3 = std::time::Instant::now();
            let r =
                sc_power::annotation::annotate_saif(&saif, "top", "one.saif", d, false).unwrap();
            let t_all = t3.elapsed().as_secs_f64();
            ((t_prefix, t_join, t_find, t_all, roots, r.report.nets), ())
        })
        .unwrap();
        // A file with one instance for each cell, as a simulation with the models of the cells
        // writes it: the walk over the instances of the file is as long as the design.
        if round == 0 {
            let mut c = String::from(
                "(SAIFILE\n(SAIFVERSION \"2.0\")\n(DIRECTION \"backward\")\n(DESIGN \"top\")\n\
                 (DIVIDER /)\n(TIMESCALE 1 ns)\n(DURATION 1000)\n(INSTANCE top\n",
            );
            for k in 0..m {
                c.push_str(&format!("(INSTANCE x{k}\n"));
                for j in 0..w {
                    c.push_str(&format!(
                        "(INSTANCE g{j} (NET (A (T0 500) (T1 500) (TC 1)) (Y (T0 500) (T1 500) (TC 2))))\n"
                    ));
                }
                c.push_str(")\n");
            }
            c.push_str(")\n)\n");
            let (cs, _) = sc_saif::read(c.as_bytes(), "cells.saif").unwrap();
            for r in 0..3 {
                let (res, _) = run_at(threads, || {
                    let t = std::time::Instant::now();
                    let m = sc_power::annotation::annotate_saif(&cs, "top", "cells.saif", d, false)
                        .unwrap();
                    ((t.elapsed().as_secs_f64(), m.report.entries), ())
                })
                .unwrap();
                println!(
                    "hier threads {threads} cells file round {r}: {} entries, annotate {:.3} s",
                    res.1, res.0
                );
            }
        }
        println!(
            "hier threads {threads} round {round}: prefixes {:.3} s, join_nets {:.3} s, one find per \
             net {:.3} s ({} flat nets of {}), whole annotate {:.3} s, load before {load0}",
            out.0, out.1, out.2, out.4, out.5, out.3
        );
    }
}

#[test]
#[ignore = "measurement: a generated hierarchical design, SC_POWER_HIER modules"]
fn measure_hier_1_thread() {
    measure_hier(1);
}

#[test]
#[ignore = "measurement: a generated hierarchical design, SC_POWER_HIER modules"]
fn measure_hier_8_threads() {
    measure_hier(8);
}

/// Reads the Verilator trace `SC_POWER_TRACE` (a VCD or an FST) or the SAIF file `SC_POWER_SAIF`
/// of the same gate-level run of `ibex.minimal` (written by `cargo xtask bench timing-correlate
/// --design ibex.minimal --power --simulate`: `sim_verilator*/sim.*` of its work folder) and
/// matches it to the netlist of `SC_POWER_IBEX` under the scope `SC_POWER_SCOPE` (default
/// `TOP/sc_vtb/dut`), three rounds, with the matcher of `io.read_waveform` and `io.read_saif`.
/// `SC_POWER_END` is the end of the window in ticks (default the end of the file).
fn measure_trace(threads: usize, saif: bool) {
    let (Ok(dir), Ok(file)) = (
        std::env::var("SC_POWER_IBEX"),
        std::env::var(if saif {
            "SC_POWER_SAIF"
        } else {
            "SC_POWER_TRACE"
        }),
    ) else {
        eprintln!("SC_POWER_IBEX and SC_POWER_TRACE (SC_POWER_SAIF) are not set");
        return;
    };
    let scope = std::env::var("SC_POWER_SCOPE").unwrap_or_else(|_| "TOP/sc_vtb/dut".to_owned());
    let end: Option<u64> = std::env::var("SC_POWER_END")
        .ok()
        .and_then(|s| s.parse().ok());
    let v = std::fs::read_to_string(std::path::Path::new(&dir).join("netlist.v")).unwrap();
    let (netlist, _) = sc_verilog::read::read(v.as_bytes(), "netlist.v").unwrap();
    let mut db = sc_db::Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    sc_io::verilog::load(&[netlist], Some("ibex_minimal_synth"), &mut t).unwrap();
    let _ = t.commit("ibex");
    let snap = db.snapshot();
    let (_, base) = usage();
    let size = std::fs::metadata(&file).unwrap().len();
    println!(
        "{} {:.1} MiB, design loaded, peak RSS so far {base:.0} MiB",
        if saif { "saif" } else { "trace" },
        size as f64 / 1_048_576.0
    );
    for round in 0..3 {
        let (cpu0, _) = usage();
        let load0 = load();
        let sampler = Sampler::start();
        let start = std::time::Instant::now();
        let (out, ts) = run_at(threads, || {
            let m = if saif {
                let bytes = std::fs::read(&file).unwrap();
                let (s, _) = sc_saif::read(&bytes, &file).unwrap();
                drop(bytes);
                sc_power::annotation::annotate_saif(&s, &scope, &file, &snap.design, false).unwrap()
            } else {
                let w = sc_wave::Wave::open(&file).unwrap();
                sc_power::annotation::annotate_wave(
                    &w,
                    &scope,
                    Some(0),
                    end,
                    &file,
                    &snap.design,
                    false,
                )
                .unwrap()
                .matched
            };
            let t_match = start.elapsed().as_secs_f64();
            if round == 0 {
                for d in m.report.notes() {
                    println!("{} {}", d.code().as_str(), d.message);
                }
            }
            let dn =
                sc_power::annotation::DesignNets::of_source(&snap.design, m.report.kind).unwrap();
            let a = m.annotation.apply(&snap.design, &dn);
            (
                (
                    m.report.entries,
                    m.report.annotated,
                    m.report.nets,
                    a.nets.len(),
                ),
                (t_match, start.elapsed().as_secs_f64()),
            )
        })
        .unwrap();
        let wall = start.elapsed().as_secs_f64();
        let one_busy = sampler.finish();
        let (cpu1, hwm) = usage();
        let cpu = cpu1 - cpu0;
        println!(
            "{} threads {threads} round {round}: wall {wall:.3} s (read and match {:.3}, apply \
             {:.3}), cpu {cpu:.3} s, efficiency {:.2}, at most one thread busy {:.0} percent, peak \
             RSS {hwm:.0} MiB (design alone {base:.0}), {} entries, annotated {} of {} nets, \
             applied {}, load before {load0}",
            if saif { "saif" } else { "trace" },
            ts.0,
            ts.1 - ts.0,
            cpu / (wall * f64::from(u32::try_from(threads).unwrap())),
            100.0 * one_busy,
            out.0,
            out.1,
            out.2,
            out.3
        );
    }
}

#[test]
#[ignore = "measurement: needs the reference netlist and a Verilator trace"]
fn measure_trace_1_thread() {
    measure_trace(1, false);
}

#[test]
#[ignore = "measurement: needs the reference netlist and a Verilator trace"]
fn measure_trace_8_threads() {
    measure_trace(8, false);
}

#[test]
#[ignore = "measurement: needs the reference netlist and the SAIF file of the same run"]
fn measure_trace_saif_1_thread() {
    measure_trace(1, true);
}

#[test]
#[ignore = "measurement: needs the reference netlist and the SAIF file of the same run"]
fn measure_trace_saif_8_threads() {
    measure_trace(8, true);
}
