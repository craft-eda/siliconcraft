//! Writes the `.aag` windows of the BDD crate comparison (ignored, a fixture generator).
//!
//! Input: the Word IR text of a design (`SC_BDD_WORD`, from `io.write_word`). The design is
//! lowered to the Bit IR (stage `lower`); then, for each module:
//! - `next-state` windows: the data cone of a flop without an enable, cut after `SC_BDD_DEPTH`
//!   levels (default 8); the cut nodes are free inputs; the flop output `q` is always an input
//!   named `q`; output 0 is the data `d`.
//! - `mux` windows: a tree of at least 3 levels of 2:1 multiplexers (`s&x | !s&y`), data
//!   operands that are multiplexers are followed up to 5 levels, selects and other operands are
//!   free inputs; output 0 is the root.
//!
//! Files go to `SC_BDD_OUT` as `<name>-<kind>-<k>.aag`. Windows are picked at a fixed stride so
//! that a run is reproducible. `SC_BDD_MAX` (default 40) windows per kind, `SC_BDD_LEAVES`
//! (default 48) is the leaf cap, `SC_BDD_DEPTH` the cone depth and `SC_BDD_MUXLEVELS` (default 5)
//! the levels of a mux tree. `SC_BDD_SCLIB` (colon separated `.sclib` files) and `SC_BDD_PIPE` (the
//! pipeline before the Bit IR, default the Word passes of the stage `lower`) are for a design
//! with macros.
//!
//! `SC_BDD_WORD=ibex.sw SC_BDD_OUT=dir SC_BDD_NAME=ibex cargo nextest run -p sc-synth
//! --run-ignored only --no-capture bdd_fixtures`
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stderr,
    clippy::cast_possible_truncation,
    reason = "a fixture generator, run by hand"
)]

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::sync::Arc;

use sc_bit::{BitIr, Lit, NodeId, NodeKind};
use sc_synth::host::{IrText, WordText, run_text};

use crate::common::fixture;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

/// One window: the gates in topological order, the leaves, the root literal.
#[derive(Clone)]
struct Window {
    leaves: Vec<NodeId>,
    gates: Vec<NodeId>,
    root: Lit,
    /// Index into `leaves` of the flop output, for a next-state window.
    q: Option<usize>,
}

fn is_gate(ir: &BitIr, n: NodeId) -> bool {
    matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
}

/// The cone of `root` cut at `depth` levels; leaves in first-visit order.
fn cone(ir: &BitIr, root: Lit, depth: u32, q: Option<NodeId>) -> Window {
    let mut leaves: Vec<NodeId> = Vec::new();
    let mut seen_leaf: HashSet<NodeId> = HashSet::new();
    let mut gates: Vec<NodeId> = Vec::new();
    let mut done: HashSet<NodeId> = HashSet::new();
    fn visit(
        ir: &BitIr,
        n: NodeId,
        d: u32,
        depth: u32,
        leaves: &mut Vec<NodeId>,
        seen_leaf: &mut HashSet<NodeId>,
        gates: &mut Vec<NodeId>,
        done: &mut HashSet<NodeId>,
    ) {
        if n.raw() == 0 {
            return;
        }
        if !is_gate(ir, n) || d >= depth {
            if seen_leaf.insert(n) {
                leaves.push(n);
            }
            return;
        }
        if !done.insert(n) {
            return;
        }
        for l in ir.fanins(n) {
            visit(ir, l.node(), d + 1, depth, leaves, seen_leaf, gates, done);
        }
        gates.push(n);
    }
    visit(
        ir,
        root.node(),
        0,
        depth,
        &mut leaves,
        &mut seen_leaf,
        &mut gates,
        &mut done,
    );
    let qi = q.map(|q| {
        if seen_leaf.insert(q) {
            leaves.push(q);
        }
        leaves.iter().position(|&x| x == q).unwrap()
    });
    Window {
        leaves,
        gates,
        root,
        q: qi,
    }
}

/// The select and the two data literals of a mux gate `!( !(s&x) & !(!s&y) )` (up to the root
/// polarity), or none.
fn mux_of(ir: &BitIr, n: NodeId) -> Option<(Lit, Lit, Lit)> {
    if ir.node_kind(n) != NodeKind::And {
        return None;
    }
    let [a, b] = ir.fanins(n);
    if !a.is_compl() || !b.is_compl() {
        return None;
    }
    let (na, nb) = (a.node(), b.node());
    if ir.node_kind(na) != NodeKind::And || ir.node_kind(nb) != NodeKind::And || na == nb {
        return None;
    }
    let [a0, a1] = ir.fanins(na);
    let [b0, b1] = ir.fanins(nb);
    for (s, x) in [(a0, a1), (a1, a0)] {
        for (t, y) in [(b0, b1), (b1, b0)] {
            if s.node() == t.node() && s.is_compl() != t.is_compl() && s.node().raw() != 0 {
                // the root literal is the complement of the And node: n = !(...) means the
                // function is s ? x : y with the node itself complemented
                return Some((s, x, y));
            }
        }
    }
    None
}

fn mux_window(ir: &BitIr, root: NodeId, levels: u32) -> Window {
    let mut leaves: Vec<NodeId> = Vec::new();
    let mut seen_leaf: HashSet<NodeId> = HashSet::new();
    let mut gates: Vec<NodeId> = Vec::new();
    let mut done: HashSet<NodeId> = HashSet::new();
    fn leaf(n: NodeId, leaves: &mut Vec<NodeId>, seen: &mut HashSet<NodeId>) {
        if n.raw() != 0 && seen.insert(n) {
            leaves.push(n);
        }
    }
    fn go(
        ir: &BitIr,
        n: NodeId,
        d: u32,
        levels: u32,
        leaves: &mut Vec<NodeId>,
        seen: &mut HashSet<NodeId>,
        gates: &mut Vec<NodeId>,
        done: &mut HashSet<NodeId>,
    ) {
        let m = if d < levels { mux_of(ir, n) } else { None };
        let Some((s, x, y)) = m else {
            leaf(n, leaves, seen);
            return;
        };
        if !done.insert(n) {
            return;
        }
        leaf(s.node(), leaves, seen);
        for l in [x, y] {
            go(ir, l.node(), d + 1, levels, leaves, seen, gates, done);
        }
        // the three gates of the mux
        let [a, b] = ir.fanins(n);
        gates.push(a.node());
        gates.push(b.node());
        gates.push(n);
    }
    go(
        ir,
        root,
        0,
        levels,
        &mut leaves,
        &mut seen_leaf,
        &mut gates,
        &mut done,
    );
    // gates of shared inner nodes may repeat: keep first occurrence
    let mut seen = HashSet::new();
    gates.retain(|g| seen.insert(*g));
    Window {
        leaves,
        gates,
        root: Lit::new(root, false),
        q: None,
    }
}

fn mux_height(ir: &BitIr, n: NodeId, memo: &mut HashMap<NodeId, u32>) -> u32 {
    if let Some(&h) = memo.get(&n) {
        return h;
    }
    let h = match mux_of(ir, n) {
        None => 0,
        Some((_, x, y)) => {
            1 + mux_height(ir, x.node(), memo).max(mux_height(ir, y.node(), memo))
        }
    };
    memo.insert(n, h);
    h
}

/// The ASCII AIGER text of the window: inputs are the leaves, output 0 the root. An XOR gate is
/// written as three ANDs.
fn aag(ir: &BitIr, w: &Window) -> String {
    let mut base: HashMap<NodeId, u32> = HashMap::new();
    let mut next = 1u32;
    for &l in &w.leaves {
        base.insert(l, next * 2);
        next += 1;
    }
    let lit = |base: &HashMap<NodeId, u32>, l: Lit| -> u32 {
        if l.node().raw() == 0 {
            u32::from(l.is_compl())
        } else {
            base[&l.node()] ^ u32::from(l.is_compl())
        }
    };
    let mut ands: Vec<(u32, u32, u32)> = Vec::new();
    for &g in &w.gates {
        let [a, b] = ir.fanins(g);
        let (la, lb) = (lit(&base, a), lit(&base, b));
        if ir.node_kind(g) == NodeKind::And {
            let v = next;
            next += 1;
            base.insert(g, v * 2);
            ands.push((v * 2, la, lb));
        } else {
            // a ^ b = !(!(a & !b) & !(!a & b))
            let (t1, t2, v) = (next, next + 1, next + 2);
            next += 3;
            ands.push((t1 * 2, la, lb ^ 1));
            ands.push((t2 * 2, la ^ 1, lb));
            ands.push((v * 2, t1 * 2 + 1, t2 * 2 + 1));
            base.insert(g, v * 2 + 1);
        }
    }
    let out = lit(&base, w.root);
    let mut t = String::new();
    writeln!(t, "aag {} {} 0 1 {}", next - 1, w.leaves.len(), ands.len()).unwrap();
    for i in 1..=w.leaves.len() {
        writeln!(t, "{}", i * 2).unwrap();
    }
    writeln!(t, "{out}").unwrap();
    for (l, a, b) in ands {
        writeln!(t, "{l} {a} {b}").unwrap();
    }
    for i in 0..w.leaves.len() {
        if w.q == Some(i) {
            writeln!(t, "i{i} q").unwrap();
        } else {
            writeln!(t, "i{i} x{i}").unwrap();
        }
    }
    writeln!(t, "o0 root").unwrap();
    t
}

fn pick<T: Clone>(v: &[T], max: usize) -> Vec<T> {
    if v.len() <= max {
        return v.to_vec();
    }
    (0..max).map(|k| v[k * v.len() / max].clone()).collect()
}

#[test]
#[ignore = "a fixture generator; needs SC_BDD_WORD, SC_BDD_OUT and SC_BDD_NAME"]
fn bdd_fixtures() {
    let (Some(word), Some(out), Some(name)) = (
        env("SC_BDD_WORD"),
        env("SC_BDD_OUT"),
        env("SC_BDD_NAME"),
    ) else {
        eprintln!("bdd_fixtures: SC_BDD_WORD, SC_BDD_OUT and SC_BDD_NAME are not set, skipped");
        return;
    };
    let depth: u32 = env("SC_BDD_DEPTH").and_then(|s| s.parse().ok()).unwrap_or(8);
    let max: usize = env("SC_BDD_MAX").and_then(|s| s.parse().ok()).unwrap_or(40);
    let cap: usize = env("SC_BDD_LEAVES")
        .and_then(|s| s.parse().ok())
        .unwrap_or(48);
    let levels: u32 = env("SC_BDD_MUXLEVELS")
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    let text = std::fs::read_to_string(&word).unwrap();
    let w = WordText::read(&text, &word).unwrap_or_else(|d| panic!("{d:?}"));
    let pipe = env("SC_BDD_PIPE")
        .unwrap_or_else(|| "word(expand_array_get,expand_shiftx,refine_undef,expand_mul,lower)".to_owned());
    // `SC_BDD_SCLIB`: `.sclib` files (colon separated) for a design that instantiates macros
    let libs = match env("SC_BDD_SCLIB") {
        Some(l) => {
            let paths: Vec<String> = l.split(':').map(str::to_owned).collect();
            Arc::new(sc_db::LibSet::load("tt", &paths).unwrap())
        }
        None => Arc::new(fixture::libs().clone()),
    };
    let made = run_text(IrText::Word(w), &pipe, None, Some(&libs)).unwrap_or_else(|d| panic!("{d:?}"));
    let IrText::Bit(b) = made else {
        panic!("lower gives a Bit IR")
    };
    let ir = &b.ir;
    std::fs::create_dir_all(&out).unwrap();

    let mut next_state: Vec<Window> = Vec::new();
    let mut mux: Vec<Window> = Vec::new();
    let mut flops = 0usize;
    let mut no_en = 0usize;
    for m in ir.modules() {
        let nodes = ir.nodes_of(m);
        for &n in &nodes {
            let Some(s) = ir.seq_of(n) else { continue };
            let info = ir.seq_info(s);
            if info.kind != NodeKind::Dff {
                continue;
            }
            flops += 1;
            if info.en.is_some() {
                continue;
            }
            no_en += 1;
            let mut d = depth;
            while d >= 4 {
                let win = cone(ir, info.data, d, Some(n));
                if win.leaves.len() <= cap && win.gates.len() >= 8 {
                    next_state.push(win);
                    break;
                }
                if win.leaves.len() <= cap {
                    break;
                }
                d -= 1;
            }
        }
        // mux trees: maximal by height
        let mut memo = HashMap::new();
        let mut roots: Vec<(u32, NodeId)> = nodes
            .iter()
            .filter(|&&n| mux_of(ir, n).is_some())
            .map(|&n| (mux_height(ir, n, &mut memo), n))
            .filter(|&(h, _)| h >= 3)
            .collect();
        roots.sort_by_key(|&(h, n)| (std::cmp::Reverse(h), n.raw()));
        let mut covered: HashSet<NodeId> = HashSet::new();
        for (_, r) in roots {
            if covered.contains(&r) {
                continue;
            }
            let win = mux_window(ir, r, levels);
            if win.leaves.len() > cap || win.gates.len() < 9 {
                continue;
            }
            for g in &win.gates {
                covered.insert(*g);
            }
            mux.push(win);
        }
    }
    let ns = pick(&next_state, max);
    let mx = pick(&mux, max);
    for (k, w) in ns.iter().enumerate() {
        std::fs::write(format!("{out}/{name}-next-{k:03}.aag"), aag(ir, w)).unwrap();
    }
    for (k, w) in mx.iter().enumerate() {
        std::fs::write(format!("{out}/{name}-mux-{k:03}.aag"), aag(ir, w)).unwrap();
    }
    eprintln!(
        "bdd_fixtures {name}: {flops} flops, {no_en} without enable, {} next-state windows (kept {}), {} mux windows (kept {})",
        next_state.len(),
        ns.len(),
        mux.len(),
        mx.len()
    );
}
