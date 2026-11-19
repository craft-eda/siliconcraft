//! The cost of `propagate` on the routed `ibex.minimal` (ignored: it needs the plain netlist and
//! SDC of `bench/reference/ibex-routed` in the folder `SC_POWER_IBEX`; decompress the `.zst`
//! file first). Run each test alone, it prints wall time, CPU time and peak memory:
//! `SC_POWER_IBEX=<dir> cargo nextest run -p sc-power --run-ignored only --no-capture measure_`.
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    reason = "a measurement: wall-clock time is its result, and nothing reads it back"
)]

use std::collections::BTreeMap;

use sc_kernel::{Job, run_at};
use sc_power::{PowerKnobs, propagate};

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

fn measure(threads: usize, wide: bool) {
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
    let timer = common::timer(&snap);
    let (_, built) = usage();
    println!("timer built, peak RSS so far {built:.0} MiB");
    for round in 0..3 {
        let (cpu0, _) = usage();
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
        let (cpu1, hwm) = usage();
        let cpu = cpu1 - cpu0;
        println!(
            "threads {threads} round {round}: wall {wall:.3} s, cpu {cpu:.3} s, efficiency \
             {:.2}, peak RSS {hwm:.0} MiB, nets {}",
            cpu / (wall * f64::from(u32::try_from(threads).unwrap())),
            a.flat().len()
        );
        if round == 0 {
            for d in &diags {
                println!("{} {}", d.code().as_str(), d.message);
            }
        }
    }
}

#[test]
#[ignore = "measurement: needs the reference netlist"]
fn measure_1_thread() {
    measure(1, false);
}

#[test]
#[ignore = "measurement: needs the reference netlist"]
fn measure_8_threads() {
    measure(8, false);
}

#[test]
#[ignore = "measurement: a generated design, SC_POWER_WIDE cells per level"]
fn measure_wide_1_thread() {
    measure(1, true);
}

#[test]
#[ignore = "measurement: a generated design, SC_POWER_WIDE cells per level"]
fn measure_wide_8_threads() {
    measure(8, true);
}
