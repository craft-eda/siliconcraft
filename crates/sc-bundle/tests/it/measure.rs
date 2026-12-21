//! Measurements of a synthetic bundle, not run by default. `measure_write` writes a netlist
//! part of `SC_BUNDLE_NODES` nodes (default 10 million), one net per node and four pins per
//! net, into `SC_BUNDLE_DIR`; `measure_open` opens it. Run each in its own process with the
//! thread count under test (`RAYON_NUM_THREADS`) and read the time and peak memory from the
//! process (`/usr/bin/time -v`); the design page `placement/placement-bundle` has the numbers.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::disallowed_methods,
    clippy::cast_precision_loss,
    reason = "synthetic values; a measurement reads the clock, the CPU time and the thread count"
)]

use std::path::PathBuf;
use std::time::Instant;

use sc_bundle::{Cluster, Netlist, NetlistWriter};

fn dir() -> PathBuf {
    PathBuf::from(std::env::var("SC_BUNDLE_DIR").expect("set SC_BUNDLE_DIR"))
}

/// The values written at a time: the memory of the writer is one block per column.
const BLOCK: u64 = 1 << 16;

fn nodes() -> u64 {
    std::env::var("SC_BUNDLE_NODES").map_or(10_000_000, |v| v.parse().expect("SC_BUNDLE_NODES"))
}

/// A cheap value of index `i`, so the columns are not runs of one value.
fn mix(i: u64) -> u64 {
    i.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 33
}

#[test]
#[ignore = "a measurement: run with --run-ignored and SC_BUNDLE_DIR"]
fn measure_write() {
    let (d, n) = (dir(), nodes());
    let pins = 4 * n;
    let t = Instant::now();
    let w = NetlistWriter::create(&d, 1000).unwrap();
    let mut cols_n = (
        w.column::<i32>("node_w", n).unwrap(),
        w.column::<i32>("node_h", n).unwrap(),
        w.column::<u8>("node_kind", n).unwrap(),
        w.column::<i32>("node_cluster", n).unwrap(),
    );
    let mut start = 0;
    while start < n {
        let end = (start + BLOCK).min(n);
        let r = start..end;
        cols_n
            .0
            .extend(
                &r.clone()
                    .map(|i| (mix(i) % 400) as i32 + 10)
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        cols_n
            .1
            .extend(&r.clone().map(|_| 200).collect::<Vec<_>>())
            .unwrap();
        cols_n
            .2
            .extend(
                &r.clone()
                    .map(|i| u8::from(i % 1000 == 0))
                    .collect::<Vec<_>>(),
            )
            .unwrap();
        cols_n
            .3
            .extend(&r.map(|i| (i % 64) as i32).collect::<Vec<_>>())
            .unwrap();
        start = end;
    }
    cols_n.0.finish().unwrap();
    cols_n.1.finish().unwrap();
    cols_n.2.finish().unwrap();
    cols_n.3.finish().unwrap();
    let mut ns = w.column::<u64>("net_start", n + 1).unwrap();
    let mut pn = w.column::<u32>("pin_node", pins).unwrap();
    let mut dx = w.column::<i32>("pin_dx", pins).unwrap();
    let mut dy = w.column::<i32>("pin_dy", pins).unwrap();
    let mut start = 0;
    while start <= n {
        let end = (start + BLOCK).min(n + 1);
        ns.extend(&(start..end).map(|i| 4 * i).collect::<Vec<_>>())
            .unwrap();
        start = end;
    }
    let mut start = 0;
    while start < pins {
        let end = (start + BLOCK).min(pins);
        let r = start..end;
        pn.extend(&r.clone().map(|p| (mix(p) % n) as u32).collect::<Vec<_>>())
            .unwrap();
        dx.extend(&r.clone().map(|p| (p % 7) as i32).collect::<Vec<_>>())
            .unwrap();
        dy.extend(&r.map(|p| (p % 11) as i32).collect::<Vec<_>>())
            .unwrap();
        start = end;
    }
    for c in [ns.finish(), pn.finish(), dx.finish(), dy.finish()] {
        c.unwrap();
    }
    let clusters = (0..64)
        .map(|k| Cluster {
            name: format!("c{k}"),
            path: format!("top/u{k}"),
        })
        .collect();
    w.finish(clusters).unwrap();
    eprintln!(
        "measure_write: {n} nodes, {pins} pins, {:.2} s",
        t.elapsed().as_secs_f64()
    );
}

/// The CPU time of this process in clock ticks (user plus system), from `/proc/self/stat`.
fn cpu_ticks() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("/proc/self/stat");
    // The fields after the command name, which ends with the last `)`.
    let rest = &stat[stat.rfind(')').expect("stat") + 2..];
    let f: Vec<&str> = rest.split(' ').collect();
    // utime and stime are fields 14 and 15 of the line, 12 and 13 after the name.
    f[11].parse::<u64>().unwrap() + f[12].parse::<u64>().unwrap()
}

/// The tasks of this process in state `R` (running), the calling thread left out.
fn running_tasks(me: &str) -> usize {
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
        return 0;
    };
    dir.filter_map(Result::ok)
        .filter(|e| e.file_name().to_str() != Some(me))
        .filter(|e| {
            std::fs::read_to_string(e.path().join("stat")).is_ok_and(|st| {
                st.rfind(')')
                    .is_some_and(|k| st[k + 1..].trim_start().starts_with('R'))
            })
        })
        .count()
}

/// Samples the running tasks every millisecond until `stop`; returns the samples with exactly
/// one task running and all samples with at least one.
fn sample(stop: &std::sync::atomic::AtomicBool) -> (u64, u64) {
    let me = std::fs::read_link("/proc/thread-self")
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let (mut one, mut busy) = (0u64, 0u64);
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        match running_tasks(&me) {
            0 => {}
            1 => {
                one += 1;
                busy += 1;
            }
            _ => busy += 1,
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    (one, busy)
}

#[test]
#[ignore = "a measurement: run with --run-ignored and SC_BUNDLE_DIR"]
fn measure_open() {
    let threads = rayon::current_num_threads();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let (n, wall, cpu, (one, busy)) = std::thread::scope(|sc| {
        let sampler = sc.spawn(|| sample(&stop));
        let c0 = cpu_ticks();
        let t = Instant::now();
        let n = Netlist::open(&dir()).unwrap();
        let wall = t.elapsed().as_secs_f64();
        // Clock ticks are 1/100 s on Linux.
        let cpu = (cpu_ticks() - c0) as f64 / 100.0;
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        (n, wall, cpu, sampler.join().unwrap())
    });
    eprintln!(
        "measure_open: {} nodes, {} pins, {threads} threads, wall {wall:.3} s, cpu {cpu:.2} s, efficiency {:.2}, one thread busy {:.2} of {busy} samples",
        n.nodes(),
        n.pins(),
        cpu / (wall * threads as f64),
        one as f64 / busy.max(1) as f64
    );
}
