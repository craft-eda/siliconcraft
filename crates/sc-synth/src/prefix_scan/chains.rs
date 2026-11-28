//! Linear and circular (G, P) chains in the bit view.
//!
//! A step reads the carry before it: `out = g | (p & c)`. An and-scan is the step with `g = 0`
//! (`out = c & p`), an or-scan the step with `p = 1` (`out = c | g`), and a `mux(s, d, c)` is
//! the step with `g = s & d` and `p = !s`. The steps are found on the and-inverter graph, for
//! both polarities of each node, as the structural shapes
//!
//! - `out = !(!g & !(p & c))` (the general step, the inner node is `p & c`),
//! - `out = !(!g & !c)` (the or-scan),
//! - `out = c & p` (the and-scan);
//!
//! the operands of each and-node are tried in both orders. A step is taken only when `g` and
//! `p` do not read `c`. Each signal gets the longest chain of steps below it (the depth),
//! which fixes one carry for each step, so the steps form a forest; the forest is cut into paths
//! (the longest path first), and a path is a scan when it has enough steps, when at least two
//! of its carries are read by something besides the next step (otherwise it is a reduction, not a
//! scan), and when `g` and `p` read none of its carries.
//!
//! The wrap of a circular chain is the second set of steps that read the carry out of the top:
//! `c[k] = g[k] | (p[k] & c_top)` with the `(g, p)` of the first pass.

use std::collections::BTreeMap;

use super::aig::{Aig, Sig, SigExt, sig};

/// The operator of a scan.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ScanKind {
    /// The general step `g | (p & c)`: priority selects, arbiters, carries.
    Gp,
    /// Every step is `c & p`.
    And,
    /// Every step is `c | g`.
    Or,
}

/// One step of a scan: `out = g | (p & previous out)`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// The carry after the step.
    pub out: Sig,
    /// The generate term.
    pub g: Sig,
    /// The propagate term.
    pub p: Sig,
}

/// A chain of steps.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scan {
    /// The operator.
    pub kind: ScanKind,
    /// The carry into the first step.
    pub base: Sig,
    /// The steps, first (lowest) first.
    pub steps: Vec<Step>,
    /// The carries of the second pass of a circular chain: `g | (p & top)` with the `(g, p)`
    /// of a step of the first pass. Empty for a linear chain.
    pub wrap: Vec<Sig>,
    /// The carries that something besides the next step reads.
    pub observed: u32,
    /// Whether no inner node of a step (the `p & c` node) has a reader besides its step, so the
    /// chain is exactly the recurrence.
    pub clean: bool,
}

#[derive(Copy, Clone)]
struct Cand {
    c: Sig,
    g: Sig,
    p: Sig,
    inner: Option<usize>,
}

/// The visit bound of one read-dependence search.
const DEP_BUDGET: usize = 256;
/// The visit bound of the check of a whole chain.
const CHAIN_BUDGET: usize = 4096;

fn raw(s: Sig) -> usize {
    s.raw() as usize
}

/// Whether the cone of `x` reads the node of `c`, looking only at nodes above it (a node is
/// built after its fanins). A search that runs out of budget says yes.
fn reads(aig: &Aig, x: Sig, c: Sig) -> bool {
    let mut stack = vec![x.index()];
    let mut seen = Vec::new();
    while let Some(n) = stack.pop() {
        if n == c.index() {
            return true;
        }
        if n < c.index() || seen.contains(&n) {
            continue;
        }
        if seen.len() >= DEP_BUDGET {
            return true;
        }
        seen.push(n);
        if let Some(g) = aig.gate(n) {
            stack.extend(g.fanins.iter().map(|f| f.index()));
        }
    }
    false
}

/// The candidate steps of the signal `out` of the and-node with fanins `u`, `v`, of one class:
/// 0 the general step, 1 the and-scan, 2 the or-scan. A chain has steps of one class, so a
/// general step is never taken as an and-scan step and an or-scan step in a row.
fn candidates(aig: &Aig, out: Sig, u: Sig, v: Sig, class: usize) -> Vec<Cand> {
    let mut out_c = Vec::new();
    if !out.is_compl() {
        if class != 1 {
            return out_c;
        }
        for (c, p) in [(u, v), (v, u)] {
            out_c.push(Cand {
                c,
                g: Sig::FALSE,
                p,
                inner: None,
            });
        }
        return out_c;
    }
    if class == 1 {
        return out_c;
    }
    let (a, b) = (u.not(), v.not());
    if class == 2 {
        for (c, g) in [(a, b), (b, a)] {
            out_c.push(Cand {
                c,
                g,
                p: Sig::TRUE,
                inner: None,
            });
        }
        return out_c;
    }
    for (x, y) in [(a, b), (b, a)] {
        if !y.is_compl()
            && let Some([p, q]) = aig.fanins(y)
        {
            for (c, pp) in [(p, q), (q, p)] {
                out_c.push(Cand {
                    c,
                    g: x,
                    p: pp,
                    inner: Some(y.index()),
                });
            }
        }
    }
    out_c
}

/// The best step of each signal and its depth, both indexed by [`raw`].
fn steps_of(aig: &Aig, class: usize) -> (Vec<Option<Cand>>, Vec<u32>) {
    let n = aig.len();
    let mut best: Vec<Option<Cand>> = vec![None; n * 2];
    let mut depth = vec![0u32; n * 2];
    for node in 1..n {
        let Some([u, v]) = aig.and_fanins(node) else {
            continue;
        };
        for inverted in [false, true] {
            let out = sig(node, inverted);
            let mut top: Option<(u32, Cand)> = None;
            for c in candidates(aig, out, u, v, class) {
                if c.c.index() == 0 || reads(aig, c.g, c.c) || reads(aig, c.p, c.c) {
                    continue;
                }
                let d = depth[raw(c.c)];
                if top.as_ref().is_none_or(|(t, _)| d > *t) {
                    top = Some((d, c));
                }
            }
            if let Some((d, c)) = top {
                best[raw(out)] = Some(c);
                depth[raw(out)] = d + 1;
            }
        }
    }
    (best, depth)
}

fn sig_of(raw: usize) -> Sig {
    sig(raw / 2, raw % 2 == 1)
}

/// The circular chains: the signals that read the top of a path with the `(g, p)` of its steps,
/// and have no reader chain of their own. Returns the removed signals by their top.
fn wraps(
    best: &[Option<Cand>],
    depth: &[u32],
    kids: &BTreeMap<usize, Vec<usize>>,
    min_steps: u32,
) -> BTreeMap<usize, Vec<usize>> {
    let mut found = BTreeMap::new();
    for (top, ks) in kids {
        if depth[*top] < min_steps || ks.len() < 2 {
            continue;
        }
        if ks.iter().any(|k| kids.contains_key(k)) {
            continue;
        }
        let mut seen = Vec::new();
        let mut at = *top;
        while let Some(c) = best[at] {
            seen.push((c.g, c.p, c.c));
            at = raw(c.c);
        }
        let hits: Vec<usize> = ks
            .iter()
            .copied()
            .filter(|k| {
                best[*k].is_some_and(|c| {
                    seen.iter()
                        .any(|(g, p, base)| *g == c.g && (c.p == *p || c.p == *base))
                })
            })
            .collect();
        if hits.len() >= 2 && hits.len() * 2 >= depth[*top] as usize {
            found.insert(*top, hits);
        }
    }
    found
}

/// The paths of the forest, each as the signals of its steps from the first.
fn paths(
    best: &[Option<Cand>],
    kids: &BTreeMap<usize, Vec<usize>>,
    removed: &[bool],
) -> Vec<Vec<usize>> {
    let n = best.len();
    let mut height = vec![1u32; n];
    for out in (0..n).rev() {
        if removed[out] {
            continue;
        }
        if let Some(c) = best[out] {
            let p = raw(c.c);
            height[p] = height[p].max(height[out] + 1);
        }
    }
    let mut heavy: BTreeMap<usize, usize> = BTreeMap::new();
    for (p, ks) in kids {
        let pick = ks
            .iter()
            .copied()
            .filter(|k| !removed[*k])
            .fold(None::<usize>, |acc, k| match acc {
                Some(a) if height[a] >= height[k] => Some(a),
                _ => Some(k),
            });
        if let Some(k) = pick {
            heavy.insert(*p, k);
        }
    }
    let mut out = Vec::new();
    for s in 0..n {
        let Some(c) = best[s] else { continue };
        if removed[s] || (best[raw(c.c)].is_some() && heavy.get(&raw(c.c)) == Some(&s)) {
            continue;
        }
        let mut path = vec![s];
        while let Some(next) = heavy.get(path.last().unwrap_or(&s)) {
            path.push(*next);
        }
        out.push(path);
    }
    out
}

/// Whether the cones of the `g` and `p` of `steps` read one of the carries.
fn reads_own_carry(aig: &Aig, steps: &[Step]) -> bool {
    let mut carries: Vec<usize> = steps.iter().map(|s| s.out.index()).collect();
    carries.sort_unstable();
    let low = carries[0];
    let mut seen = Vec::new();
    let mut stack: Vec<usize> = steps
        .iter()
        .flat_map(|s| [s.g.index(), s.p.index()])
        .collect();
    while let Some(n) = stack.pop() {
        if n < low || seen.contains(&n) {
            continue;
        }
        if carries.binary_search(&n).is_ok() {
            return true;
        }
        if seen.len() >= CHAIN_BUDGET {
            return false;
        }
        seen.push(n);
        if let Some(g) = aig.gate(n) {
            stack.extend(g.fanins.iter().map(|f| f.index()));
        }
    }
    false
}

/// A path of the forest of one class.
struct Found<'a> {
    class: usize,
    path: Vec<usize>,
    best: &'a [Option<Cand>],
    wrap: &'a BTreeMap<usize, Vec<usize>>,
}

/// The scans of `aig` with at least `min_steps` steps.
#[must_use]
pub fn find(aig: &Aig, min_steps: u32) -> Vec<Scan> {
    let classes: Vec<(Vec<Option<Cand>>, Vec<u32>)> = (0..3).map(|c| steps_of(aig, c)).collect();
    let mut wrap_of: Vec<BTreeMap<usize, Vec<usize>>> = Vec::new();
    let mut all: Vec<(usize, Vec<usize>)> = Vec::new();
    for (class, (best, depth)) in classes.iter().enumerate() {
        let mut kids: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (s, c) in best.iter().enumerate() {
            if let Some(c) = c {
                kids.entry(raw(c.c)).or_default().push(s);
            }
        }
        let wrap = wraps(best, depth, &kids, min_steps);
        let mut removed = vec![false; best.len()];
        for k in wrap.values().flatten() {
            removed[*k] = true;
        }
        all.extend(paths(best, &kids, &removed).into_iter().map(|p| (class, p)));
        wrap_of.push(wrap);
    }
    let votes = |class: usize, p: &[usize]| -> u32 {
        // The duals of an and-scan and an or-scan are the same nodes; the polarity that the
        // readers use says which one the design means.
        p.iter()
            .map(|s| aig.readers_of(sig_of(*s)))
            .fold(0, u32::saturating_add)
            .saturating_mul(u32::from(class != 0))
    };
    all.sort_by_key(|(class, p)| {
        (
            std::cmp::Reverse(p.len()),
            *class != 0,
            std::cmp::Reverse(votes(*class, p)),
            *class,
            p[0],
        )
    });
    let mut claimed = vec![false; aig.len()];
    let mut scans = Vec::new();
    for (class, path) in all {
        let f = Found {
            class,
            path,
            best: &classes[class].0,
            wrap: &wrap_of[class],
        };
        if let Some(scan) = accept(aig, &f, min_steps, &claimed) {
            for s in &f.path {
                claimed[*s / 2] = true;
                if let Some(n) = f.best[*s].and_then(|c| c.inner) {
                    claimed[n] = true;
                }
            }
            scans.push(scan);
        }
    }
    scans.sort_by_key(|s| s.steps[0].out);
    scans
}

/// The scan of a path, when it passes the checks.
fn accept(aig: &Aig, f: &Found<'_>, min_steps: u32, claimed: &[bool]) -> Option<Scan> {
    let path = &f.path;
    if path.len() < min_steps as usize || path.iter().any(|s| claimed[*s / 2]) {
        return None;
    }
    let steps: Vec<Step> = path
        .iter()
        .filter_map(|s| {
            f.best[*s].map(|c| Step {
                out: sig_of(*s),
                g: c.g,
                p: c.p,
            })
        })
        .collect();
    let last = steps.len() - 1;
    let observed = steps
        .iter()
        .enumerate()
        .filter(|(i, s)| aig.readers(s.out) >= if *i == last { 1 } else { 2 })
        .count();
    // A priority select (`mux(s, d, c)`: `g = s & d`, `p = !s`) is a chain whatever reads its
    // inner carries; any other shape must show its carries, or it is a reduction.
    let is_mux =
        |s: &Step| !s.g.is_compl() && aig.fanins(s.g).is_some_and(|f| f.contains(&s.p.not()));
    let need = if steps.iter().all(is_mux) {
        1
    } else {
        steps.len().min(2)
    };
    if observed < need || reads_own_carry(aig, &steps) {
        return None;
    }
    let clean = path
        .iter()
        .filter_map(|s| f.best[*s].and_then(|c| c.inner))
        .all(|n| aig.readers(sig(n, false)) == 1);
    let top = raw(steps[last].out);
    Some(Scan {
        kind: match f.class {
            0 => ScanKind::Gp,
            1 => ScanKind::And,
            _ => ScanKind::Or,
        },
        base: f.best[path[0]].map_or(Sig::FALSE, |c| c.c),
        wrap: f
            .wrap
            .get(&top)
            .map(|w| w.iter().map(|r| sig_of(*r)).collect())
            .unwrap_or_default(),
        observed: u32::try_from(observed).unwrap_or(u32::MAX),
        clean,
        steps,
    })
}
