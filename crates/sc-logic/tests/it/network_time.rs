//! CPU time and peak memory of the operations of a logic network, one process per (impl, file).
//!
//! Ignored: run in a release build with `SC_LOGIC_FILES` a `,` separated list of AIGER files
//! (the EPFL AIGs of `SC_EPFL`, job files dumped by the `record` mode of `sc_fake_abc`):
//!
//! `cargo nextest run --release -p sc-logic --run-ignored only network_time --no-capture`
//!
//! The parent test starts this test binary again for each (impl, file) with `SC_NET_CHILD` set,
//! so the peak resident memory (`VmHWM`) of a run belongs to that pair only.
//!
//! Two ways to time an operation (`SC_NET_MODE`):
//!
//! - `steady` (the default): the operation runs many times in the one process, each run on a fresh
//!   copy that is made and dropped outside the timed part, after three warm-up runs. The table has
//!   the median, the spread (90th percentile less smallest, wall time of one run) and the number
//!   of runs. This is what D1 compares: a run that is cold (first touch of the memory, a new
//!   allocator state) is not what a pass sees.
//! - `cold`: the CPU time of the calling thread (`/proc/thread-self/schedstat`, ticks of 4 ms, so
//!   a sample is several runs), 5 samples on fresh copies, median and spread (largest less
//!   smallest).
//!
//! The operations are generic over `Storage`, so a new storage runs the same code as the
//! `IncAig`. One implementation, one process for each file:
//!
//! - `incaig`: the operations on an `IncAig`, and the conversions `from_aig` (the `Xag`), `to_inc`
//!   and `from_inc`.
//!
//! Inputs (`SC_LOGIC_FILES`, `,` separated). An entry is a path to an AIGER file, or
//! `gen:<ands>` (a seeded random AIG of that many AND gates, made in memory). A suffix `@perm`
//! renumbers the `IncAig` by a seeded random permutation (the ids are not topological).
//!
//! Memory. Each file prints `MEM` lines: the bytes (in use, allocated) of every structure of the
//! network; `COPIES` lines: the copies of the network that the bench made for one run of each
//! row, so a row's cost is not mistaken for the cost of the network; and `PEAK` lines: the peak
//! resident memory a row reached above the resident memory when it started (the peak mark is
//! reset before each row, `/proc/self/clear_refs`).
//!
//! `SC_NET_WARM` (default 3) and `SC_NET_MIN_RUNS` (default 15) set the warm-up runs and the least
//! number of timed runs of the `steady` mode; a design of 400k gates needs fewer to finish.
//!
//! `SC_NET_SKIP` is a `,` separated list of row name prefixes that are not run (the 10 percent
//! replace of a random AIG of 400k gates takes minutes). `SC_NET_ONLY` is the opposite list: when
//! set, only the rows whose name starts with one of its `,` separated prefixes run.
//!
//! `SC_NET_REPS` (default 1) runs each file that many times, so the spread between runs of the
//! same process can be read off; the parent prints the load average before and after.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::too_many_lines,
    reason = "a measurement that cannot run is a failed test"
)]

use sc_logic::prelude::*;
use std::fmt::Write as _;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use sc_logic::inc::IncAig;
use sc_logic::rwr::{from_inc, to_inc};
use sc_logic::{LocalLit, Obj, Reader, from_aig};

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

/// The copies of a network that the bench made (see `op`).
static COPIES: AtomicU64 = AtomicU64::new(0);

fn counted<T>(v: T) -> T {
    COPIES.fetch_add(1, Ordering::Relaxed);
    v
}

/// Resets the peak resident memory mark (`VmHWM`) to the current resident memory.
fn reset_peak() {
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

/// A `MEM` line for each part: bytes in use, bytes allocated.
fn mem_lines(who: &str, parts: &[(&str, sc_bit::Bytes)]) {
    let mut total = sc_bit::Bytes::default();
    for (name, b) in parts {
        println!("MEM {who} {name} {} {}", b.used, b.cap);
        total += *b;
    }
    println!("MEM {who} total {} {}", total.used, total.cap);
}

/// The gates of the file in file order: fanins as literals over the nodes of the file.
struct Gates {
    n_inputs: u32,
    ands: Vec<[LocalLit; 2]>,
    outputs: Vec<LocalLit>,
}

fn gates_of(aig: &sc_aiger::Aig) -> Gates {
    let x = from_aig(aig).expect("a combinational AIG");
    Gates {
        n_inputs: x.num_inputs(),
        ands: x.gates().map(|(_, g)| g.fanins).collect(),
        outputs: x.outputs().to_vec(),
    }
}

/// Builds the network in file order; the nodes are made in order, so the map is the identity on
/// node numbers when the network has no outputs before the gates (the outputs come at the end).
fn build<N: Storage>(mut n: N, g: &Gates) -> (N, Vec<LocalLit>) {
    let mut map: Vec<LocalLit> = (0..=g.n_inputs).map(|i| LocalLit::new(i, false)).collect();
    for f in &g.ands {
        let m = |l: LocalLit| map[l.node() as usize].not_if(l.is_compl());
        let l = n.and(m(f[0]), m(f[1]));
        map.push(l);
    }
    for o in &g.outputs {
        n.push_output(map[o.node() as usize].not_if(o.is_compl()));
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
fn picks<N: Storage>(n: &N, percent: u64, seed: u64) -> Vec<u32> {
    let mut rng = Rng(seed);
    (1 + n.num_inputs()..n.num_ids())
        .filter(|&i| n.is_and(i) && rng.next() % 100 < percent)
        .collect()
}

/// `replace(g, fanin0(g))` for each pick that is still a live gate with readers; returns the
/// number done.
fn replace_picked<N: Storage>(n: &mut N, picked: &[u32]) -> u64 {
    let mut done = 0;
    for &g in picked {
        let Some(gate) = n.gate_of(g) else { continue };
        if n.num_fanouts(g) == 0 {
            continue;
        }
        n.replace(g, gate.fanins[0], true);
        done += 1;
    }
    done
}

fn fanout_walk<N: Storage>(n: &N) -> u64 {
    let mut sum = 0u64;
    for i in 0..n.num_ids() {
        for r in n.fanouts(i) {
            sum += match r {
                Reader::Gate(g) => u64::from(g),
                Reader::Out(s) => u64::from(s.0),
            };
        }
    }
    sum
}

/// What a pass reads of every node: its object and, for a gate, its operands.
fn obj_walk<N: Storage>(n: &N) -> u64 {
    let mut sum = 0u64;
    for i in 0..n.num_ids() {
        if let Obj::And([a, b]) = n.obj(i) {
            sum += u64::from(a.raw()) + u64::from(b.raw());
        }
    }
    sum
}

/// Times `f` on fresh copies made by `fresh` (not timed) and prints one row: the median and the
/// spread of the runs and how many there were (see the module doc for the two modes), then the
/// copies of the network per run (`COPIES`, counted by `counted`) and the peak resident memory
/// above the start (`PEAK`).
fn op<T, R>(name: &str, mut fresh: impl FnMut() -> T, mut f: impl FnMut(&mut T) -> R) {
    if std::env::var("SC_NET_SKIP")
        .is_ok_and(|s| s.split(',').any(|p| !p.is_empty() && name.starts_with(p)))
    {
        return;
    }
    if std::env::var("SC_NET_ONLY")
        .is_ok_and(|s| !s.split(',').any(|p| !p.is_empty() && name.starts_with(p)))
    {
        return;
    }
    let copies0 = COPIES.load(Ordering::Relaxed);
    let rss0 = status_kb("VmRSS:");
    reset_peak();
    let calls = if std::env::var("SC_NET_MODE").is_ok_and(|m| m == "cold") {
        cold(name, &mut fresh, &mut f)
    } else {
        steady(name, &mut fresh, &mut f)
    };
    let copies = COPIES.load(Ordering::Relaxed) - copies0;
    println!("COPIES {name} {:.2}", copies as f64 / calls as f64);
    println!("PEAK {name} {}", status_kb("VmHWM:").saturating_sub(rss0));
}

/// Returns the number of calls of `fresh`.
#[allow(clippy::disallowed_methods, reason = "wall time of a measurement")]
fn steady<T, R>(
    name: &str,
    fresh: &mut impl FnMut() -> T,
    f: &mut impl FnMut(&mut T) -> R,
) -> usize {
    const BUDGET: f64 = 0.4;
    let env = |k: &str, d: usize| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let warm = env("SC_NET_WARM", 3);
    let min_runs = env("SC_NET_MIN_RUNS", 15);
    // each run returns the time of the operation and the time of the whole run (the copy that
    // `fresh` makes and the drop of the result included): the budget is of the whole run
    let mut one = || {
        let t0 = std::time::Instant::now();
        let mut s = fresh();
        let t = std::time::Instant::now();
        let r = f(&mut s);
        let e = t.elapsed().as_secs_f64();
        drop(r);
        drop(s);
        (e, t0.elapsed().as_secs_f64())
    };
    for _ in 0..warm {
        one();
    }
    let probe = one().1;
    let runs = ((BUDGET / probe.max(1e-7)).ceil() as usize).clamp(min_runs, 3000);
    let mut t: Vec<f64> = (0..runs).map(|_| one().0).collect();
    t.sort_by(f64::total_cmp);
    let spread = t[runs * 9 / 10] - t[0];
    println!("ROW {name} {:.9} {spread:.9} inner={runs}", t[runs / 2]);
    warm + 1 + runs
}

/// The CPU time of the thread over `inner` runs per sample, `REPEATS` samples. The scheduler
/// counts CPU time in ticks of 4 ms, so a sample runs the operation until it covers a quarter of
/// a second (`inner` comes from the wall time of one run). Returns the number of calls of
/// `fresh`.
fn cold<T, R>(name: &str, fresh: &mut impl FnMut() -> T, f: &mut impl FnMut(&mut T) -> R) -> usize {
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
    1 + REPEATS * inner
}

/// The operations on the network type `N`: `fresh(n_inputs)` makes a network with that many inputs
/// and no gate, `make_base` the network of the file, and `copy` an independent copy of it (one
/// that shares no memory that a write would have to copy first). `g` is the gates of the file when
/// the network is made from them (the rows that build it again need them).
fn run<N: Storage>(
    g: Option<&Gates>,
    fresh: impl Fn(u32) -> N,
    make_base: impl Fn() -> N,
    copy: impl Fn(&N) -> N,
) {
    let base = make_base();
    if let Some(g) = g {
        println!(
            "INFO ands {} inputs {} outputs {}",
            g.ands.len(),
            g.n_inputs,
            g.outputs.len()
        );
        assert_eq!(base.num_outputs() as usize, g.outputs.len());
        assert_eq!(base.num_ids(), 1 + g.n_inputs + g.ands.len() as u32);
    } else {
        println!(
            "INFO ids {} inputs {} outputs {}",
            base.num_ids(),
            base.num_inputs(),
            base.num_outputs()
        );
    }
    println!("INFO rss_after_read_kb {}", status_kb("VmHWM:"));
    if let Some(g) = g {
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
                    let l = n.and(m(f[0]), m(f[1]));
                    map.push(l);
                }
                map.len()
            },
        );
    }
    op(
        "fanout_walk_x3",
        || (),
        |()| (0..3).map(|_| fanout_walk(&base)).sum::<u64>(),
    );
    // on a copy that the walk may change, so the compiler cannot lift the walk out of the timer
    op(
        "obj_walk_x3",
        || copy(&base),
        |n| {
            (0..3)
                .map(|_| obj_walk(std::hint::black_box(&*n)))
                .sum::<u64>()
        },
    );
    op(
        "gate_of_walk_x3",
        || copy(&base),
        |n| {
            (0..3)
                .map(|_| {
                    let n = std::hint::black_box(&*n);
                    (0..n.num_ids()).filter(|&i| n.gate_of(i).is_some()).count()
                })
                .sum::<usize>()
        },
    );
    op("levels", || copy(&base), AigOps::compute_levels);
    op(
        "reverse_levels",
        || copy(&base),
        AigOps::start_reverse_levels,
    );
    for percent in [1u64, 10] {
        let picked = picks(&base, percent, 0x5C_u64 + percent);
        op(
            &format!("replace_{percent}pct"),
            || copy(&base),
            |n| replace_picked(n, &picked),
        );
    }
    let roots = picks(&base, 100, 1);
    op(
        "mffc_every_gate",
        || copy(&base),
        |n| {
            let mut sum = 0u64;
            for &r in &roots {
                n.next_trav();
                sum += u64::from(n.mffc_label(r, &[]));
            }
            sum
        },
    );
    op(
        "renumber",
        || copy(&base),
        |n| {
            n.renumber();
            n.num_ids()
        },
    );
}

/// The conversions between the network and the `Xag` of the passes (`from_aig`, `to_inc`,
/// `from_inc`) and the copy of the Aig package.
fn run_conversions(aig: &sc_aiger::Aig) {
    let x = from_aig(aig).expect("a combinational AIG");
    let a = to_inc(&x).expect("an AIG");
    op("from_aig", || (), |()| from_aig(aig).expect("an AIG"));
    op("to_inc", || (), |()| to_inc(&x).expect("an AIG"));
    op("from_inc", || (), |()| from_inc(&a));
    op("aig_dup_dfs", || (), |()| a.aig_dup_dfs_copy());
}

/// How an input is laid out: the network of an AIGER file in file order, or the same gates in a
/// seeded random order (`@perm`).
struct Input {
    aig: sc_aiger::Aig,
    perm: Option<u64>,
}

/// The seed of the row permutation of `@perm`.
const PERM_SEED: u64 = 0x00C0_FFEE;

/// A seeded random AIG of about `ands` AND gates in the ASCII form: each gate reads two earlier
/// nodes, mostly among the last 128 (like a netlist), rarely any (like a shared signal, 1 in 64); the
/// outputs are the nodes that nothing reads.
fn gen_aag(ands: usize, seed: u64) -> Vec<u8> {
    let n_in = (ands / 64).clamp(16, 4096);
    let mut rng = Rng(seed);
    let mut read = vec![false; 1 + n_in + ands];
    let mut text = String::new();
    for k in 0..ands {
        let v = n_in + 1 + k;
        let near = |rng: &mut Rng| v - 1 - (rng.next() as usize % (v - 1).min(128));
        let a = near(&mut rng);
        let mut b = if rng.next().is_multiple_of(64) {
            1 + rng.next() as usize % (v - 1)
        } else {
            near(&mut rng)
        };
        if b == a {
            b = if a > 1 { a - 1 } else { a + 1 };
        }
        read[a] = true;
        read[b] = true;
        let la = 2 * a + (rng.next() & 1) as usize;
        let lb = 2 * b + (rng.next() & 1) as usize;
        writeln!(text, "{} {} {}", 2 * v, la.max(lb), la.min(lb)).unwrap();
    }
    let outs: Vec<usize> = (1..=n_in + ands).filter(|&v| !read[v]).collect();
    let mut out = format!("aag {} {n_in} 0 {} {ands}\n", n_in + ands, outs.len());
    for i in 1..=n_in {
        writeln!(out, "{}", 2 * i).unwrap();
    }
    for &v in &outs {
        writeln!(out, "{}", 2 * v + (v & 1)).unwrap();
    }
    out.push_str(&text);
    out.into_bytes()
}

fn load(spec: &str) -> Input {
    let (path, perm) = match spec.strip_suffix("@perm") {
        Some(p) => (p, Some(PERM_SEED)),
        None => (spec, None),
    };
    let data = match path.strip_prefix("gen:") {
        Some(n) => gen_aag(n.parse().expect("a gate count"), 7),
        None => std::fs::read(path).expect("the file reads"),
    };
    let aig = sc_aiger::read(&data, path).expect("an AIGER file");
    Input { aig, perm }
}

/// A seeded permutation of `n` gates: `order[c]` is the gate made `c`-th.
fn permutation(n: usize, seed: u64) -> Vec<u32> {
    let mut order: Vec<u32> = (0..n as u32).collect();
    let mut rng = Rng(seed);
    for i in (1..n).rev() {
        order.swap(i, rng.next() as usize % (i + 1));
    }
    order
}

/// `new_of` of `Storage::permute` for the network of `g` in file order: gate `k` becomes the
/// `c`-th gate where `order[c] == k`.
fn new_of(g: &Gates, seed: u64) -> Vec<u32> {
    let order = permutation(g.ands.len(), seed);
    let first = 1 + g.n_inputs;
    let mut new_of: Vec<u32> = (0..first + g.ands.len() as u32).collect();
    for (c, &k) in order.iter().enumerate() {
        new_of[(first + k) as usize] = first + c as u32;
    }
    new_of
}

fn run_incaig(file: &str) {
    let Input { aig, perm } = load(file);
    let g = gates_of(&aig);
    println!("INFO rss_after_read_kb {}", status_kb("VmHWM:"));
    let build_base = || {
        let mut n = build(IncAig::new(g.n_inputs), &g).0;
        if let Some(seed) = perm {
            let new_of = new_of(&g, seed);
            n.permute(&new_of, n.num_ids());
        }
        n
    };
    mem_lines("incaig_base", &build_base().footprint());
    mem_lines(
        "bench_gates",
        &[(
            "gates",
            sc_bit::Bytes::of_vec(&g.ands) + sc_bit::Bytes::of_vec(&g.outputs),
        )],
    );
    run(Some(&g), IncAig::new, build_base, |n: &IncAig| {
        counted(n.clone())
    });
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
    let reps: usize = std::env::var("SC_NET_REPS")
        .ok()
        .and_then(|r| r.parse().ok())
        .unwrap_or(1);
    let load = || std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!("LOAD before {}", load().trim());
    let pairs = (0..reps).flat_map(|rep| {
        files
            .split(',')
            .filter(|f| !f.is_empty())
            .map(move |file| (rep, "incaig", file))
    });
    for (rep, imp, file) in pairs {
        {
            let out = Command::new(&exe)
                .args(["--exact", "network_time::child", "--ignored", "--nocapture"])
                .env("SC_NET_CHILD", format!("{imp}|{file}"))
                .output()
                .expect("the child runs");
            let text = String::from_utf8_lossy(&out.stdout);
            println!("== {imp} {file} rep {rep}");
            for l in text.lines().filter(|l| {
                ["ROW ", "INFO ", "MEM ", "COPIES ", "PEAK "]
                    .iter()
                    .any(|p| l.starts_with(p))
            }) {
                println!("{l}");
            }
            assert!(
                out.status.success(),
                "the child failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
    println!("LOAD after {}", load().trim());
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
