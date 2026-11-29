//! CPU time and peak memory of the operations of a logic network, one process per (impl, file).
//!
//! Ignored: run in a release build with `SC_LOGIC_FILES` a `:` separated list of AIGER files
//! (the EPFL AIGs of `SC_EPFL`, job files dumped by the `record` mode of `sc_fake_abc`):
//!
//! `cargo nextest run --release -p sc-logic --run-ignored only network_time --no-capture`
//!
//! The parent test starts this test binary again for each (impl, file) with `SC_NET_CHILD` set,
//! so the peak resident memory (`VmHWM`) of a run belongs to that pair only. The operations run
//! 5 times each on a fresh copy; the table has the median and the spread (largest less smallest)
//! of the CPU seconds of the calling thread (`/proc/thread-self/schedstat`).
//!
//! The operations are generic over the traits of `sc_logic::network` where the traits reach, so
//! the network of the Bit IR runs the same code; `Extra` holds what the traits do not (levels,
//! renumbering).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "a measurement that cannot run is a failed test"
)]

use sc_logic::{AigOps, AigPackage, Edit};
use std::process::Command;

use sc_logic::inc::IncAig;
use sc_logic::rwr::{from_inc, to_inc};
use sc_logic::{Build, Fanouts, LocalLit, Network, Reader, from_aig};

const REPEATS: usize = 5;

fn thread_cpu() -> f64 {
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .map_or(0.0, |ns| ns / 1e9)
}

/// A field of `/proc/self/status` in kB.
fn status_kb(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(field))?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

/// What the traits do not hold: levels and renumbering.
trait Extra {
    fn levels(&mut self) -> u32;
    fn reverse_levels(&mut self);
    fn renumber(&self) -> Self;
}

impl Extra for IncAig {
    fn levels(&mut self) -> u32 {
        self.compute_levels()
    }
    fn reverse_levels(&mut self) {
        self.start_reverse_levels();
    }
    fn renumber(&self) -> IncAig {
        self.reassign_ids()
    }
}

/// The gates of the file in file order: fanins as literals over the nodes of the file.
struct Gates {
    n_inputs: u32,
    ands: Vec<[LocalLit; 2]>,
    outputs: Vec<LocalLit>,
}

fn read(file: &str) -> Gates {
    let data = std::fs::read(file).expect("the file reads");
    let aig = sc_aiger::read(&data, file).expect("an AIGER file");
    let x = from_aig(&aig).expect("a combinational AIG");
    Gates {
        n_inputs: x.num_inputs(),
        ands: x.gates().map(|(_, g)| g.fanins).collect(),
        outputs: x.outputs().to_vec(),
    }
}

/// Builds the network in file order; the nodes are made in order, so the map is the identity on
/// node numbers when the network has no outputs before the gates (the outputs come at the end).
fn build<N: Build>(mut n: N, g: &Gates) -> (N, Vec<LocalLit>) {
    let mut map: Vec<LocalLit> = (0..=g.n_inputs).map(|i| LocalLit::new(i, false)).collect();
    for f in &g.ands {
        let m = |l: LocalLit| map[l.node() as usize].not_if(l.is_compl());
        let l = n.make_and(m(f[0]), m(f[1]));
        map.push(l);
    }
    for o in &g.outputs {
        n.add_out(map[o.node() as usize].not_if(o.is_compl()));
    }
    (n, map)
}

/// A seeded generator (splitmix64).
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// The gate nodes picked with the probability `percent`, in node order.
fn picks<N: Network>(n: &N, percent: u64, seed: u64) -> Vec<u32> {
    let mut rng = Rng(seed);
    (1 + n.n_inputs()..n.id_bound())
        .filter(|&i| n.gate_of(i).is_some() && rng.next() % 100 < percent)
        .collect()
}

/// `replace(g, fanin0(g))` for each pick that is still a live gate with readers; returns the
/// number done.
fn replace_picked<N: Edit>(n: &mut N, picked: &[u32]) -> u64 {
    let mut done = 0;
    for &g in picked {
        let Some(gate) = n.gate_of(g) else { continue };
        if n.fanout_count(g) == 0 {
            continue;
        }
        n.replace(g, gate.fanins[0], true);
        done += 1;
    }
    done
}

fn fanout_walk<N: Fanouts>(n: &N) -> u64 {
    let mut sum = 0u64;
    for i in 0..n.id_bound() {
        for r in n.readers(i) {
            sum += match r {
                Reader::Gate(g) => u64::from(g),
                Reader::Out(s) => u64::from(s.0),
            };
        }
    }
    sum
}

/// Times `f` on fresh copies made by `fresh` (not timed): `REPEATS` samples, each the CPU time of
/// `inner` runs divided by `inner`. The scheduler counts CPU time in ticks of 4 ms, so a sample
/// runs the operation until it covers `SAMPLE` seconds (`inner` comes from the wall time of one
/// run). Prints one row: the median and the spread (largest less smallest) of the samples.
fn op<T, R>(name: &str, mut fresh: impl FnMut() -> T, mut f: impl FnMut(&mut T) -> R) {
    const SAMPLE: f64 = 0.25;
    #[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
    let wall = {
        let mut s = fresh();
        let t = std::time::Instant::now();
        let _ = f(&mut s);
        t.elapsed().as_secs_f64()
    };
    let inner = ((SAMPLE / wall.max(1e-7)).ceil() as usize).clamp(1, 100_000);
    let mut t: Vec<f64> = Vec::new();
    for _ in 0..REPEATS {
        let mut cpu = 0.0;
        for _ in 0..inner {
            let mut s = fresh();
            let a = thread_cpu();
            let r = f(&mut s);
            cpu += thread_cpu() - a;
            drop(r);
            drop(s);
        }
        t.push(cpu / inner as f64);
    }
    t.sort_by(f64::total_cmp);
    let spread = t[REPEATS - 1] - t[0];
    println!("ROW {name} {:.9} {spread:.9} inner={inner}", t[REPEATS / 2]);
}

/// The operations on the network type `N`, made by `fresh(n_inputs)`.
fn run<N: Edit + Extra + Clone>(g: &Gates, fresh: impl Fn(u32) -> N) {
    println!(
        "INFO ands {} inputs {} outputs {}",
        g.ands.len(),
        g.n_inputs,
        g.outputs.len()
    );
    println!("INFO rss_after_read_kb {}", status_kb("VmHWM:"));
    let base = build(fresh(g.n_inputs), g).0;
    assert_eq!(base.n_outputs() as usize, g.outputs.len());
    op(
        "build_miss",
        || fresh(g.n_inputs),
        |n| build(std::mem::replace(n, fresh(0)), g),
    );
    println!("INFO rss_after_build_kb {}", status_kb("VmHWM:"));
    // the second build over the same network: every gate is a hit
    op(
        "build_hit",
        || build(fresh(g.n_inputs), g).0,
        |n| {
            let mut map: Vec<LocalLit> =
                (0..=g.n_inputs).map(|i| LocalLit::new(i, false)).collect();
            for f in &g.ands {
                let m = |l: LocalLit| map[l.node() as usize].not_if(l.is_compl());
                let l = n.make_and(m(f[0]), m(f[1]));
                map.push(l);
            }
            map.len()
        },
    );
    op(
        "fanout_walk_x3",
        || (),
        |()| (0..3).map(|_| fanout_walk(&base)).sum::<u64>(),
    );
    op("levels", || base.clone(), Extra::levels);
    op("reverse_levels", || base.clone(), Extra::reverse_levels);
    for percent in [1u64, 10] {
        let picked = picks(&base, percent, 0x5C_u64 + percent);
        op(
            &format!("replace_{percent}pct"),
            || base.clone(),
            |n| replace_picked(n, &picked),
        );
    }
    let roots = picks(&base, 100, 1);
    op(
        "mffc_every_gate",
        || base.clone(),
        |n| {
            let mut sum = 0u64;
            for &r in &roots {
                n.next_trav();
                sum += u64::from(n.mffc_label(r, &[]));
            }
            sum
        },
    );
    op("renumber", || (), |()| base.renumber().id_bound());
}

/// The conversions between the network and the `Xag` of the passes (`from_aig`, `to_inc`,
/// `from_inc`) and the copy of the Aig package.
fn run_conversions(aig: &sc_aiger::Aig) {
    let x = from_aig(aig).expect("a combinational AIG");
    let a = to_inc(&x).expect("an AIG");
    op("from_aig", || (), |()| from_aig(aig).expect("an AIG"));
    op("to_inc", || (), |()| to_inc(&x).expect("an AIG"));
    op("from_inc", || (), |()| from_inc(&a));
    op("aig_dup_dfs", || (), |()| a.aig_dup_dfs());
}

fn run_incaig(file: &str) {
    let data = std::fs::read(file).expect("the file reads");
    let aig = sc_aiger::read(&data, file).expect("an AIGER file");
    let g = read(file);
    println!(
        "INFO ands {} inputs {} outputs {}",
        g.ands.len(),
        g.n_inputs,
        g.outputs.len()
    );
    println!("INFO rss_after_read_kb {}", status_kb("VmHWM:"));
    run(&g, IncAig::new);
    run_conversions(&aig);
    println!("INFO rss_peak_kb {}", status_kb("VmHWM:"));
}

#[test]
#[ignore = "a measurement: SC_LOGIC_FILES, release build"]
fn network_time() {
    let Ok(files) = std::env::var("SC_LOGIC_FILES") else {
        println!("SC_LOGIC_FILES is not set");
        return;
    };
    let exe = std::env::current_exe().expect("the test binary");
    for file in files.split(':').filter(|f| !f.is_empty()) {
        for imp in ["incaig"] {
            let out = Command::new(&exe)
                .args(["--exact", "network_time::child", "--ignored", "--nocapture"])
                .env("SC_NET_CHILD", format!("{imp}|{file}"))
                .output()
                .expect("the child runs");
            let text = String::from_utf8_lossy(&out.stdout);
            println!("== {imp} {file}");
            for l in text
                .lines()
                .filter(|l| l.starts_with("ROW ") || l.starts_with("INFO "))
            {
                println!("{l}");
            }
            assert!(
                out.status.success(),
                "the child failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}

#[test]
#[ignore = "started by network_time"]
fn child() {
    let Ok(spec) = std::env::var("SC_NET_CHILD") else {
        return;
    };
    let (imp, file) = spec.split_once('|').expect("impl|file");
    match imp {
        "incaig" => run_incaig(file),
        other => panic!("unknown impl {other}"),
    }
}
