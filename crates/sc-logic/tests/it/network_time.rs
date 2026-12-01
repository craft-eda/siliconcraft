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
//! The operations are generic over `Storage`, so the session of the Bit IR (`BitNet`) runs the same
//! code as the `IncAig`. Three implementations, one process each:
//!
//! - `incaig`: the operations on an `IncAig`, and the conversions `from_aig`, `to_inc`, `from_inc`.
//! - `bitbody`: the same operations on a session opened on a Bit IR module read from the file, and
//!   the session open and the commit.
//! - `conv`: the path that the session replaces, on the same Bit IR module: the export of the
//!   module as a job, `from_aig`, `to_inc`, `from_inc` and `to_aig`, and the splice of the answer
//!   back (`export_job` and `splice_job` of `sc-bit`, which the flow's `prepare_splice` and
//!   `splice_prepared` build on).
//!
//! Inputs (`SC_LOGIC_FILES`, `,` separated). An entry is a path to an AIGER file, or
//! `gen:<ands>` (a seeded random AIG of that many AND gates, made in memory), or `flat:<gates>`
//! (a body shaped like a lowered design: AND and XOR rows, flops, rows not in topological order
//! and mixed with the rows of another module; the Bit IR only, so `bitbody`). A suffix `@perm`
//! puts the rows of the Bit IR in a seeded random order (not topological, with the rows of
//! another module in between, so not contiguous) and renumbers the `IncAig` by the same
//! permutation, so both implementations hold the same network under the same ids.
//!
//! Memory. Each (impl, file) prints `MEM` lines: the bytes (in use, allocated) of every structure
//! of the network and of the session, and of the columns of the Bit IR; `COPIES` lines: the
//! copies of the network (an `IncAig`, or a Bit IR with the session on it) that the bench made
//! for one run of each row, so a row's cost is not mistaken for the cost of the network; and
//! `PEAK` lines: the peak resident memory a row reached above the resident memory when it
//! started (the peak mark is reset before each row, `/proc/self/clear_refs`).
//!
//! `SC_NET_WARM` (default 3) and `SC_NET_MIN_RUNS` (default 15) set the warm-up runs and the least
//! number of timed runs of the `steady` mode; a design of 400k gates needs fewer to finish.
//!
//! `SC_NET_SKIP` is a `,` separated list of row name prefixes that are not run (the 10 percent
//! replace of a random AIG of 400k gates takes minutes). `SC_NET_COMMIT_PCT` (default 10) is the
//! share of gates replaced before the commit rows.
//!
//! `SC_NET_ONLY` is the opposite list: when set, only the rows whose name starts with one of its
//! `,` separated prefixes run.
//!
//! `SC_NET_IMPS` (default `incaig,bitbody,conv`) picks the implementations. `SC_NET_REPS` (default 1) runs each (impl, file) that many times, interleaved (the three
//! implementations of a file, then the next file, then again), so the spread between runs of the
//! same process can be read off; the parent prints the load average before and after.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "a measurement that cannot run is a failed test"
)]

use sc_logic::prelude::*;
use std::fmt::Write as _;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use sc_bit::BitIr;
use sc_bit::UseIndex;
use sc_bit::aiger::{
    aig_to_module, export_job, module_job, prepare_splice, splice_prepared, tracked_nodes,
};
use sc_bit::flat::Serial;
use sc_bit::origin::FlatScopes;
use sc_logic::inc::IncAig;
use sc_logic::rwr::{from_inc, to_inc};
use sc_logic::{BitNet, LocalLit, Obj, Reader, from_aig};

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

/// `replace(g, fanin0(g))` for each pick that is still a live gate with readers, the picks that
/// collapse a reader (`cascade`) or the ones that do not; returns the number done.
///
/// A reader that reads both `g` and `fanin0(g)` collapses to a constant or to the other operand
/// (`x & x`, `x & !x`), and the replacement then runs through the cone of `g` as a cascade of
/// replacements. `Abc_AigReplace` (and so every storage) schedules one replacement for each
/// reader of each replaced node, without removing duplicates, and a node with a reader that waits
/// to be replaced is replaced again for each entry: on a random AIG of 350000 gates one such
/// pick makes tens of millions of pops and does not end in minutes. The algorithm is ABC's, so
/// the plain rows take the picks that do not collapse, and the cascade row takes the ones that
/// do among the last gates (whose cones are small), so a cascade is measured and bounded.
fn replace_picked<N: Storage>(n: &mut N, picked: &[u32], cascade: bool) -> u64 {
    let mut done = 0;
    for &g in picked {
        let Some(gate) = n.gate_of(g) else { continue };
        if n.num_fanouts(g) == 0 {
            continue;
        }
        let new = gate.fanins[0].node();
        let collapses = n.fanouts(g).iter().any(|r| match r {
            Reader::Gate(h) => n
                .gate_of(h)
                .is_some_and(|x| x.fanins.iter().any(|l| l.node() == new)),
            Reader::Out(_) => false,
        });
        if collapses != cascade {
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
    info_lines(&base, g);
    println!("INFO rss_after_read_kb {}", status_kb("VmHWM:"));
    if let Some(g) = g {
        build_rows(g, &fresh);
    }
    walk_rows(&base, &copy);
    edit_rows(&base, &copy);
}

/// The `INFO` line of the base network, and the check that it matches the gates of the file.
fn info_lines<N: Storage>(base: &N, g: Option<&Gates>) {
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
}

/// The rows that build the network from the gates of the file: all misses, then all hits.
fn build_rows<N: Storage>(g: &Gates, fresh: &impl Fn(u32) -> N) {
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

/// The rows of the walks and the level computations on copies of the base network.
fn walk_rows<N: Storage>(base: &N, copy: &impl Fn(&N) -> N) {
    op(
        "fanout_walk_x3",
        || (),
        |()| (0..3).map(|_| fanout_walk(base)).sum::<u64>(),
    );
    // on a copy that the walk may change, so the compiler cannot lift the walk out of the timer
    op(
        "obj_walk_x3",
        || copy(base),
        |n| {
            (0..3)
                .map(|_| obj_walk(std::hint::black_box(&*n)))
                .sum::<u64>()
        },
    );
    op(
        "gate_of_walk_x3",
        || copy(base),
        |n| {
            (0..3)
                .map(|_| {
                    let n = std::hint::black_box(&*n);
                    (0..n.num_ids()).filter(|&i| n.gate_of(i).is_some()).count()
                })
                .sum::<usize>()
        },
    );
    op("levels", || copy(base), AigOps::compute_levels);
    op(
        "reverse_levels",
        || copy(base),
        AigOps::start_reverse_levels,
    );
}

/// The rows that edit copies of the base network.
fn edit_rows<N: Storage>(base: &N, copy: &impl Fn(&N) -> N) {
    for percent in [1u64, 10] {
        let picked = picks(base, percent, 0x5C_u64 + percent);
        op(
            &format!("replace_{percent}pct"),
            || copy(base),
            |n| replace_picked(n, &picked, false),
        );
    }
    // the last 2 percent of the gates: a cascade from one of them reaches few nodes
    let first = base.num_ids() - base.num_ids() / 50;
    let tail: Vec<u32> = picks(base, 100, 7)
        .into_iter()
        .filter(|&g| g >= first)
        .collect();
    op(
        "replace_cascade",
        || copy(base),
        |n| replace_picked(n, &tail, true),
    );
    let roots = picks(base, 100, 1);
    op(
        "mffc_every_gate",
        || copy(base),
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
        || copy(base),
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

/// How an input is laid out: the network of an AIGER file in file order, the same rows in a
/// seeded random order (`@perm`), or a generated flat body (`flat:`).
#[allow(
    clippy::large_enum_variant,
    reason = "one value of the enum is made for each run"
)]
enum Input {
    Aig {
        aig: sc_aiger::Aig,
        perm: Option<u64>,
    },
    Flat(usize),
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
    if let Some(n) = spec.strip_prefix("flat:") {
        return Input::Flat(n.parse().expect("a gate count"));
    }
    let (path, perm) = match spec.strip_suffix("@perm") {
        Some(p) => (p, Some(PERM_SEED)),
        None => (spec, None),
    };
    let data = match path.strip_prefix("gen:") {
        Some(n) => gen_aag(n.parse().expect("a gate count"), 7),
        None => std::fs::read(path).expect("the file reads"),
    };
    let aig = sc_aiger::read(&data, path).expect("an AIGER file");
    Input::Aig { aig, perm }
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

/// `new_of` of `Storage::permute` for the network of `g` in file order, after the rows of the Bit
/// IR of the same permutation: gate `k` becomes the `c`-th gate where `order[c] == k`.
fn new_of(g: &Gates, seed: u64) -> Vec<u32> {
    let order = permutation(g.ands.len(), seed);
    let first = 1 + g.n_inputs;
    let mut new_of: Vec<u32> = (0..first + g.ands.len() as u32).collect();
    for (c, &k) in order.iter().enumerate() {
        new_of[(first + k) as usize] = first + c as u32;
    }
    new_of
}

/// The module of the network `g` as a Bit IR with the gates in the order of `permutation`: the
/// rows are made first and read their operands after, so an operand can be a later row. A row of
/// another module follows half of the gates, so the rows of the module are not contiguous.
fn perm_ir(g: &Gates, seed: u64) -> (BitIr, sc_bit::BModuleId) {
    use sc_bit::Lit;
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let other = ir.add_module("other");
    let mut lits: Vec<Lit> = vec![Lit::FALSE];
    for i in 0..g.n_inputs {
        lits.push(ir.add_input(m, "i", i).expect("an input"));
    }
    let first = lits.len();
    lits.resize(first + g.ands.len(), Lit::FALSE);
    let mut rng = Rng(seed ^ 0xA5);
    for &k in &permutation(g.ands.len(), seed) {
        if rng.next() & 1 == 0 {
            ir.and(other, Lit::TRUE, Lit::TRUE, None).expect("a row");
        }
        lits[first + k as usize] = ir.and(m, Lit::TRUE, Lit::TRUE, None).expect("a row");
    }
    let lit = |lits: &[Lit], l: LocalLit| {
        Lit::from_raw(lits[l.node() as usize].raw() ^ u32::from(l.is_compl()))
    };
    for (k, f) in g.ands.iter().enumerate() {
        let row = lits[first + k].node();
        // operand 1 first: a write sorts the pair, and the placeholder holds the smallest
        // literal, so writing operand 0 first would push the new literal into slot 1 and lose it
        for i in [1, 0] {
            ir.set_fanin(row, i, lit(&lits, f[i])).expect("an operand");
        }
    }
    for (bit, &o) in g.outputs.iter().enumerate() {
        ir.add_output(m, "o", bit as u32, lit(&lits, o))
            .expect("an output");
    }
    (ir, m)
}

/// A flat body shaped like a lowered design (see the module doc): `n` gates, a third of them
/// XOR, a flop for every twelve, the flop outputs read by later gates, rows of another module in
/// between, one clock and a few controls as inputs.
fn flat_ir(n: usize) -> (BitIr, sc_bit::BModuleId) {
    use sc_bit::{DffSpec, Lit};
    let mut ir = BitIr::new();
    let m = ir.add_module("flat");
    let other = ir.add_module("other");
    let clk = ir.add_input(m, "clk", 0).expect("an input");
    let n_in = (n / 64).clamp(16, 4096);
    let mut pool: Vec<Lit> = (0..n_in as u32)
        .map(|i| ir.add_input(m, "i", i).expect("an input"))
        .collect();
    let mut rng = Rng(11);
    let mut read = std::collections::HashSet::new();
    for k in 0..n {
        if rng.next() & 1 == 0 {
            ir.and(other, Lit::TRUE, Lit::TRUE, None).expect("a row");
        }
        let near = |rng: &mut Rng, pool: &[Lit]| {
            let w = pool.len().min(128);
            pool[pool.len() - 1 - rng.next() as usize % w]
        };
        let a = near(&mut rng, &pool);
        let b = if rng.next().is_multiple_of(64) {
            pool[rng.next() as usize % pool.len()]
        } else {
            near(&mut rng, &pool)
        };
        if a.node() == b.node() {
            continue;
        }
        read.insert(a.node());
        read.insert(b.node());
        let a = if rng.next() & 1 == 0 { a } else { a.not() };
        let l = if rng.next().is_multiple_of(3) {
            ir.xor(m, a, b, None).expect("an xor")
        } else {
            ir.and(m, a, b, None).expect("an and")
        };
        pool.push(l);
        if k % 12 == 11 {
            let spec = DffSpec {
                clk,
                d: l,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            };
            let (_, q) = ir.dff(m, spec, "q", None).expect("a flop");
            read.insert(l.node());
            pool.push(q);
        }
    }
    let outs: Vec<Lit> = pool
        .iter()
        .copied()
        .filter(|l| !read.contains(&l.node()))
        .collect();
    for (bit, &o) in outs.iter().enumerate() {
        ir.add_output(m, "o", bit as u32, o).expect("an output");
    }
    (ir, m)
}

fn run_incaig(file: &str) {
    let Input::Aig { aig, perm } = load(file) else {
        println!("INFO skipped: a flat body is a Bit IR only");
        return;
    };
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

/// The Bit IR of the input, its module, and the gates when the input has them.
fn input_ir(file: &str) -> (BitIr, sc_bit::BModuleId, Option<Gates>) {
    match load(file) {
        Input::Aig { aig, perm } => {
            let g = gates_of(&aig);
            let (ir, m) = if let Some(seed) = perm {
                perm_ir(&g, seed)
            } else {
                let x = from_aig(&aig).expect("a combinational AIG");
                let mut ir = BitIr::new();
                let (m, _) = aig_to_module(&x.to_aig(), &mut ir, "m").expect("a module");
                (ir, m)
            };
            (ir, m, Some(g))
        }
        Input::Flat(n) => {
            let (ir, m) = flat_ir(n);
            (ir, m, None)
        }
    }
}

/// A session on a copy of `ir` that shares nothing with it. With `strict` the module has no
/// duplicate gate (the network of an AIG is strashed), so a merge at open means the Bit IR is not
/// the network that the `IncAig` holds.
fn session(ir: &BitIr, m: sc_bit::BModuleId, strict: bool) -> BitNet<Box<BitIr>> {
    let mut copy = ir.clone();
    copy.unshare();
    let (net, report) = BitNet::open(Box::new(counted(copy)), m, &Serial).expect("opens");
    assert!(
        !strict || report.duplicates == 0,
        "the Bit IR of the input has {} duplicate gates",
        report.duplicates
    );
    net
}

/// The bytes of the columns of the Bit IR that a session reads or writes, and the whole IR.
fn ir_lines(who: &str, ir: &BitIr, m: sc_bit::BModuleId, since: Option<&BitIr>) {
    let cols = ir.column_bytes(since);
    let all: u64 = cols.iter().map(|c| c.bytes).sum();
    let copied: u64 = cols.iter().map(|c| c.copied).sum();
    for c in cols.iter().filter(|c| {
        c.bytes > 0 && (c.name.starts_with("nodes.") || c.name == "ports.driver" || c.copied > 0)
    }) {
        println!("MEM {who} {} {} {}", c.name, c.bytes, c.copied);
    }
    let rows = ir.module_rows_bytes(m);
    println!("MEM {who} module_rows {} {}", rows.used, rows.cap);
    println!("MEM {who} ir_total {all} {copied}");
}

/// The parallel map of the open: the one of the kernel, on the pool the caller runs in.
struct KernelPar;

impl sc_bit::flat::Par for KernelPar {
    fn map<R: Send, F: Fn(usize) -> R + Sync>(&self, n: usize, f: F) -> Vec<R> {
        sc_kernel::rows::map_range(n, f)
    }

    fn parts_mut<T: Send, R: Send, F: Fn(usize, &mut [T]) -> R + Sync>(
        &self,
        data: &mut [T],
        bounds: &[usize],
        f: F,
    ) -> Vec<R> {
        let out: std::sync::Mutex<Vec<(usize, R)>> = std::sync::Mutex::new(Vec::new());
        sc_kernel::rows::for_ranges_mut(data, bounds, |k, part| {
            let r = f(k, part);
            out.lock().unwrap().push((k, r));
        });
        let mut v = out.into_inner().unwrap();
        v.sort_by_key(|e| e.0);
        v.into_iter().map(|e| e.1).collect()
    }
}

fn run_bitbody(file: &str) {
    let (ir, m, g) = input_ir(file);
    println!("INFO rss_after_read_kb {}", status_kb("VmHWM:"));
    let empty = |n: u32| {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        for i in 0..n {
            ir.add_input(m, "i", i).expect("an input");
        }
        let mut net = BitNet::open(Box::new(ir), m, &Serial).expect("opens").0;
        // a builder that knows its gate count reserves the room, as a pass that makes gates can
        if let (Some(g), true) = (&g, n > 0) {
            net.body_mut().reserve_gates(g.ands.len());
        }
        net
    };
    let base = session(&ir, m, g.is_some());
    // a copy: the session arrays are cloned, the columns of the Bit IR are shared (an edit is
    // in the session until the commit, which copies the chunks it writes)
    let copy_of = |n: &BitNet<Box<BitIr>>| counted(n.clone());
    mem_lines("bitbody_base", &base.footprint());
    ir_lines("bitbody_ir", &ir, m, None);
    if let Some(g) = &g {
        mem_lines(
            "bench_gates",
            &[(
                "gates",
                sc_bit::Bytes::of_vec(&g.ands) + sc_bit::Bytes::of_vec(&g.outputs),
            )],
        );
    }
    run(g.as_ref(), empty, || copy_of(&base), copy_of);
    probe_rows(&ir, m, &base);
    open_rows(&ir, m);
    commit_rows(m, &base);
}

/// The rows that time the reads of a node in the columns of the IR and in the session.
fn probe_rows(ir: &BitIr, m: sc_bit::BModuleId, base: &BitNet<Box<BitIr>>) {
    // where the read of a node goes: the columns of the IR, then the session
    let nodes = ir.nodes_of(m);
    op(
        "probe_ir_kind_x3",
        || (),
        |()| {
            (0..3)
                .map(|_| {
                    nodes
                        .iter()
                        .filter(|&&n| ir.node_kind(n) == sc_bit::NodeKind::And)
                        .count()
                })
                .sum::<usize>()
        },
    );
    op(
        "probe_ir_fanins_x3",
        || (),
        |()| {
            (0..3)
                .map(|_| {
                    nodes
                        .iter()
                        .map(|&n| u64::from(ir.fanins(n)[0].raw()))
                        .sum::<u64>()
                })
                .sum::<u64>()
        },
    );
    op(
        "probe_session_view_x3",
        || (),
        |()| {
            (0..3)
                .map(|_| {
                    (1..base.num_ids())
                        .filter(|&l| matches!(base.body().view(l), sc_bit::View::And(_)))
                        .count()
                })
                .sum::<usize>()
        },
    );
    op(
        "probe_session_tag_x3",
        || (),
        |()| {
            (0..3)
                .map(|_| {
                    (1..base.num_ids())
                        .map(|l| u64::from(base.body().tag(l)))
                        .sum::<u64>()
                })
                .sum::<u64>()
        },
    );
}

/// The rows of the session open, serial and on the pool of the kernel.
fn open_rows(ir: &BitIr, m: sc_bit::BModuleId) {
    // the session open and the commit of the answer: the path that replaces the conversions
    op(
        "session_open",
        || {
            let mut c = ir.clone();
            c.unshare();
            counted(c)
        },
        |c| BitNet::open(Box::new(std::mem::take(c)), m, &Serial).expect("opens"),
    );
    // the same open on the pool of the kernel (`SC_NET_OPEN_THREADS`, default 8 threads)
    let open_threads: usize = std::env::var("SC_NET_OPEN_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    op(
        "session_open_par",
        || {
            let mut c = ir.clone();
            c.unshare();
            counted(c)
        },
        |c| {
            let c = Box::new(std::mem::take(c));
            sc_kernel::run_at(open_threads, || {
                BitNet::open(c, m, &KernelPar).expect("opens")
            })
            .expect("a pool")
        },
    );
}

/// The rows of the commit of the answer, and the lines of the chunks the edits copied.
fn commit_rows(m: sc_bit::BModuleId, base: &BitNet<Box<BitIr>>) {
    let copy_of = |n: &BitNet<Box<BitIr>>| counted(n.clone());
    let pct: u64 = std::env::var("SC_NET_COMMIT_PCT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10);
    let picked = picks(base, pct, 0x5C_u64 + pct);
    // one copy for each run: the session of the run is the one that is committed
    op(
        "session_commit_10pct",
        || {
            let mut n = copy_of(base);
            replace_picked(&mut n, &picked, false);
            Some(n)
        },
        |n| n.take().expect("a session").commit().expect("commits").1,
    );
    // the journal case: a clone of the IR taken before the edits stays alive, so every edited
    // chunk is copied (the peak of copy-on-write); the clone is dropped after the run
    op(
        "session_commit_10pct_keep",
        || {
            let n = copy_of(base);
            let keep = n.body().ir().clone();
            let mut n = n;
            replace_picked(&mut n, &picked, false);
            Some((n, keep))
        },
        |s| {
            let (n, keep) = s.take().expect("a session");
            (n.commit().expect("commits").0, keep)
        },
    );
    // the chunks that the edits and the commit copied with a clone alive
    let mut n = copy_of(base);
    let keep = n.body().ir().clone();
    replace_picked(&mut n, &picked, false);
    ir_lines("cow_after_edits", n.body().ir(), m, Some(&keep));
    println!("MEM cow_after_edits session_arrays_at_edit 0 0");
    mem_lines("bitbody_edited", &n.footprint());
    let (back, _) = n.commit().expect("commits");
    ir_lines("cow_after_commit", &back, m, Some(&keep));
    println!("INFO rss_peak_kb {}", status_kb("VmHWM:"));
}

/// The conversion path on the module of the file.
fn run_conv(file: &str) {
    let (ir, m, g) = input_ir(file);
    if g.is_none() {
        println!("INFO skipped: the conversion path is of AIGs");
        return;
    }
    println!("INFO rss_after_read_kb {}", status_kb("VmHWM:"));
    let job = module_job(&ir, m).expect("a job");
    let (aig, _) = export_job(&ir, &job).expect("exports");
    let x = from_aig(&aig).expect("a combinational AIG");
    let a = to_inc(&x).expect("an AIG");
    op(
        "conv_export_job",
        || (),
        |()| export_job(&ir, &job).expect("exports"),
    );
    op("conv_from_aig", || (), |()| from_aig(&aig).expect("an AIG"));
    op("conv_to_inc", || (), |()| to_inc(&x).expect("an AIG"));
    // the edit of a pass: 10 percent of the gates replaced; the answer is the edited network
    let mut edited = a.clone();
    let picked = picks(&edited, 10, 0x5C_u64 + 10);
    replace_picked(&mut edited, &picked, false);
    op(
        "conv_from_inc_to_aig",
        || (),
        |()| from_inc(&edited).to_aig(),
    );
    let answer = from_inc(&edited).to_aig();
    // the splice as the flow makes it: the part that reads the IR (`prepare_splice`), the
    // readers of the nodes it touches (`tracked_nodes` and a scan), and the edits
    // (`splice_prepared`)
    op(
        "conv_prepare_splice",
        || (),
        |()| prepare_splice(&ir, &job, &answer, &FlatScopes).expect("prepares"),
    );
    op(
        "conv_splice_index",
        || (),
        |()| {
            let mut idx = UseIndex::default();
            idx.track(tracked_nodes(&ir, &job));
            idx.scan(&ir);
            idx
        },
    );
    let prepared = prepare_splice(&ir, &job, &answer, &FlatScopes).expect("prepares");
    let mut idx0 = UseIndex::default();
    idx0.track(tracked_nodes(&ir, &job));
    idx0.scan(&ir);
    op(
        "conv_splice_prepared",
        || {
            let mut c = ir.clone();
            c.unshare();
            (counted(c), idx0.clone())
        },
        |(c, idx)| {
            splice_prepared(c, idx, &job, &answer, Some(&prepared), &FlatScopes).expect("splices")
        },
    );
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
    let imps = std::env::var("SC_NET_IMPS").unwrap_or_else(|_| "incaig,bitbody,conv".to_owned());
    let imps = imps.as_str();
    let load = || std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    println!("LOAD before {}", load().trim());
    let pairs = (0..reps).flat_map(|rep| {
        files
            .split(',')
            .filter(|f| !f.is_empty())
            .flat_map(move |file| {
                ["incaig", "bitbody", "conv"]
                    .into_iter()
                    .filter(|i| imps.split(',').any(|w| w == *i))
                    .map(move |imp| (rep, imp, file))
            })
    });
    for (rep, imp, file) in pairs {
        {
            let out = Command::new(&exe)
                .args(["--exact", "network_time::child", "--ignored", "--nocapture"])
                .env("SC_NET_CHILD", format!("{imp}|{file}"))
                // the allocator keeps freed blocks (a growing mmap threshold, an arena for each
                // thread), so repeated runs in one process would read as a peak that grows with
                // the runs and the threads; fixed thresholds return them
                .env("MALLOC_MMAP_THRESHOLD_", "131072")
                .env("MALLOC_TRIM_THRESHOLD_", "131072")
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
        "bitbody" => run_bitbody(file),
        "conv" => run_conv(file),
        other => panic!("unknown impl {other}"),
    }
}
