//! Strongly connected components of a directed graph that hold a cycle.
//!
//! [`cyclic_components`] trims the graph, takes the components of the pivots out of what is left
//! in parallel, and splits the rest with [`tarjan`]:
//!
//! 1. The nodes that no cycle reaches are the ones [`levels`](crate::levels()) gives a level
//!    (Kahn's count). Drop them.
//! 2. Of the rest, the nodes that reach no cycle are the ones the same count gives a level on the
//!    reversed arcs. Drop them too. What is left, the core, holds every cycle and the nodes
//!    between cycles (trimming, as in Fleischer, Hendrickson and Pinar, "On identifying strongly
//!    connected components in parallel", IPDPS Workshops 2000, doi 10.1007/3-540-45591-4_62).
//! 3. While the core has more than [`TARJAN_BOUND`] nodes, one forward-backward step of the same
//!    paper: the pivot is the node with the largest product of in-degree and out-degree (the
//!    lowest index on a tie), the nodes it reaches and the nodes that reach it are two parallel
//!    searches ([`reach`](crate::reach)), and their intersection is the component of the pivot.
//!    Take it out, trim what is left (step 1 and 2 again) and repeat, at most [`MAX_STEPS`]
//!    times. A core that is one giant component (every design whose clock gates and registers
//!    feed each other) is gone in the first step.
//! 4. [`tarjan`] on what is left (R. Tarjan, "Depth-First Search and Linear Graph Algorithms",
//!    SIAM J. Comput. 1(2), 1972, doi 10.1137/0201010), without recursion.
//!
//! Serial: the search of step 4, inherently ordered, on at most [`TARJAN_BOUND`] nodes when the
//! steps of 3 take out the components that hold most of the core (one step per giant
//! component). A core of many components of comparable size, none of them a giant, takes
//! [`MAX_STEPS`] steps and leaves the rest to the serial search, which then grows with the
//! design. Steps 1 to 3, the building of the sub-graphs and the numbering are parallel. The
//! result does not depend on the thread count: the trimmed sets and the reaches are sets, the
//! pivot is a maximum with a fixed tie break, and the search runs on its nodes in node order.
//!
//! Memory: the levels and the reversed sub-graph of the nodes that survive step 1 (a few `u32`
//! arrays by node and by arc of that part), then the core, its reversed graph and two bit sets.

use sc_api::diag::Diagnostic;
use sc_db::Csr;

use crate::codes;
use crate::csr::csr_from_pairs;
use crate::levels::{levels, reach};
use crate::reduce::{GRAIN, tree_reduce};
use crate::rows::{compact, fill_rows, map_range, row_offsets, scatter};
use crate::sort::sort_by_key;

/// The size of a core below which [`tarjan`] takes it whole: a serial search over 16 384 nodes
/// and their arcs is about a millisecond, less than the passes of one more step.
pub const TARJAN_BOUND: usize = 1 << 14;

/// The most forward-backward steps before [`tarjan`] takes the rest, whatever its size: every
/// step costs a pass over the rest and takes out one component.
pub const MAX_STEPS: usize = 8;

/// The components of a graph that hold a cycle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cyclic {
    /// The component of each node, `u32::MAX` for a node on no cycle.
    pub comp: Vec<u32>,
    /// The nodes of each component, ascending; the components in order of their first node.
    pub comps: Vec<Vec<u32>>,
}

/// The components of the `n` nodes of the graph `succ` that hold a cycle: more than one node,
/// or a node with an arc to itself. `check` runs before each wave of the trimming and each step.
///
/// # Errors
///
/// The error of `check`, and `KRN0007` when a sub-graph does not fit the `u32` offsets.
///
/// # Panics
///
/// When `succ` has fewer than `n` rows or names a node `>= n`.
pub fn cyclic_components(
    n: usize,
    succ: &Csr<u32>,
    check: impl Fn() -> Result<(), Diagnostic>,
) -> Result<Cyclic, Diagnostic> {
    cyclic_components_with(n, succ, check, TARJAN_BOUND)
}

/// [`cyclic_components`] with the size of the core that [`tarjan`] takes whole given: a test
/// sets it small to take the forward-backward steps on a small graph. The result does not
/// depend on it.
///
/// # Errors
///
/// As [`cyclic_components`].
///
/// # Panics
///
/// As [`cyclic_components`].
#[doc(hidden)]
pub fn cyclic_components_with(
    n: usize,
    succ: &Csr<u32>,
    check: impl Fn() -> Result<(), Diagnostic>,
    bound: usize,
) -> Result<Cyclic, Diagnostic> {
    let mut rest = trim(n, succ, &check)?;
    let mut found: Vec<Vec<u32>> = Vec::new();
    let mut steps = 0;
    while rest.len() > bound && steps < MAX_STEPS {
        check()?;
        steps += 1;
        let sub = induced(&rest, succ, false)?;
        let rev = induced(&rest, succ, true)?;
        let pivot = pivot(&sub, &rev);
        let down = reach(rest.len(), vec![pivot], |v, visit| {
            sub.row(v as usize).iter().for_each(|&w| visit(w));
        });
        let up = reach(rest.len(), vec![pivot], |v, visit| {
            rev.row(v as usize).iter().for_each(|&w| visit(w));
        });
        let in_both = |i: usize| (down[i / 64] & up[i / 64]) >> (i % 64) & 1 == 1;
        let comp: Vec<u32> = compact(rest.len(), in_both)
            .into_iter()
            .map(|i| rest[i as usize])
            .collect();
        if comp.len() > 1 || sub.row(pivot as usize).contains(&pivot) {
            found.push(comp);
        }
        let others: Vec<u32> = compact(rest.len(), |i| !in_both(i))
            .into_iter()
            .map(|i| rest[i as usize])
            .collect();
        drop((sub, rev));
        // What is left may have lost its cycles with the component.
        let sub = induced(&others, succ, false)?;
        rest = trim(others.len(), &sub, &check)?
            .into_iter()
            .map(|i| others[i as usize])
            .collect();
    }
    let sub = induced(&rest, succ, false)?;
    found.extend(
        tarjan(&sub)
            .into_iter()
            .filter(|c| c.len() > 1 || sub.row(c[0] as usize).contains(&c[0]))
            .map(|c| {
                c.into_iter()
                    .map(|i| rest[i as usize])
                    .collect::<Vec<u32>>()
            }),
    );
    drop(sub);
    // Members ascend (the core does and Tarjan sorts each component); order the components.
    sort_by_key(&mut found, |c| c[0]);
    let comps = found;
    let starts = row_offsets(comps.len(), |k| {
        u32::try_from(comps[k].len()).unwrap_or(u32::MAX)
    })
    .ok_or_else(|| Diagnostic::new(codes::LIMIT, "the components do not fit u32"))?;
    let total = starts.last().map_or(0, |&t| t as usize);
    let comp = scatter(n, u32::MAX, total, |i| {
        let k = starts.partition_point(|&s| s as usize <= i) - 1;
        Some((
            comps[k][i - starts[k] as usize],
            u32::try_from(k).unwrap_or(u32::MAX),
        ))
    });
    Ok(Cyclic { comp, comps })
}

/// The nodes of the graph `succ` of `n` nodes that lie on a cycle or between two cycles,
/// ascending: steps 1 and 2.
fn trim(
    n: usize,
    succ: &Csr<u32>,
    check: &impl Fn() -> Result<(), Diagnostic>,
) -> Result<Vec<u32>, Diagnostic> {
    let fwd = levels(n, succ, check)?;
    // On or behind a cycle.
    let behind = compact(n, |v| fwd.level[v] == u32::MAX);
    drop(fwd);
    let rev = induced(&behind, succ, true)?;
    let back = levels(behind.len(), &rev, check)?;
    drop(rev);
    // Also on or before a cycle: the core.
    Ok(compact(behind.len(), |i| back.level[i] == u32::MAX)
        .into_iter()
        .map(|i| behind[i as usize])
        .collect())
}

/// The node with the largest product of in-degree and out-degree, the lowest index on a tie.
fn pivot(sub: &Csr<u32>, rev: &Csr<u32>) -> u32 {
    let n = sub.offsets.len().saturating_sub(1);
    let ids = map_range(n, |i| u32::try_from(i).unwrap_or(u32::MAX));
    let score = |i: u32| (sub.row(i as usize).len() as u64) * (rev.row(i as usize).len() as u64);
    let best = |a: u32, b: u32| {
        let (sa, sb) = (score(a), score(b));
        if sb > sa || (sb == sa && b < a) { b } else { a }
    };
    tree_reduce(&ids, GRAIN, |c| c.iter().copied().fold(c[0], best), best).unwrap_or(0)
}

/// The arcs of `succ` between the nodes `nodes` (ascending), numbered by position in `nodes`,
/// reversed when `reverse`.
fn induced(nodes: &[u32], succ: &Csr<u32>, reverse: bool) -> Result<Csr<u32>, Diagnostic> {
    let local = |w: u32| nodes.binary_search(&w).ok();
    let offsets = row_offsets(nodes.len(), |i| {
        let k = succ
            .row(nodes[i] as usize)
            .iter()
            .filter(|&&w| local(w).is_some())
            .count();
        u32::try_from(k).unwrap_or(u32::MAX)
    })
    .ok_or_else(|| Diagnostic::new(codes::LIMIT, "the arcs of a sub-graph do not fit u32"))?;
    let ids = |i: usize, put: &mut dyn FnMut(u32)| {
        for &w in succ.row(nodes[i] as usize) {
            if let Some(l) = local(w) {
                put(u32::try_from(l).unwrap_or(u32::MAX));
            }
        }
    };
    if reverse {
        let pairs = fill_rows(&offsets, (0_u32, 0_u32), |i, row| {
            let mut k = 0;
            ids(i, &mut |l| {
                row[k] = (l, u32::try_from(i).unwrap_or(u32::MAX));
                k += 1;
            });
        });
        csr_from_pairs(nodes.len(), &pairs)
    } else {
        let items = fill_rows(&offsets, 0_u32, |i, row| {
            let mut k = 0;
            ids(i, &mut |l| {
                row[k] = l;
                k += 1;
            });
        });
        Ok(Csr { offsets, items })
    }
}

/// The strongly connected components of the graph `succ`, Tarjan's search without recursion.
/// Each component is sorted; a component comes after every component it has an arc to.
///
/// Serial: one visit per node and arc.
#[must_use]
pub fn tarjan(succ: &Csr<u32>) -> Vec<Vec<u32>> {
    const UNSET: u32 = u32::MAX;
    let n = succ.offsets.len().saturating_sub(1);
    let id = |i: usize| u32::try_from(i).unwrap_or(UNSET);
    let mut index = vec![UNSET; n];
    let mut low = vec![0_u32; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<u32> = Vec::new();
    let mut counter = 0_u32;
    let mut comps = Vec::new();
    for root in 0..n {
        if index[root] != UNSET {
            continue;
        }
        index[root] = counter;
        low[root] = counter;
        counter += 1;
        stack.push(id(root));
        on_stack[root] = true;
        // A frame: the node and the next arc to follow.
        let mut call: Vec<(usize, usize)> = vec![(root, 0)];
        while let Some(&(v, e)) = call.last() {
            if let Some(&w) = succ.row(v).get(e) {
                if let Some(top) = call.last_mut() {
                    top.1 += 1;
                }
                let w = w as usize;
                if index[w] == UNSET {
                    index[w] = counter;
                    low[w] = counter;
                    counter += 1;
                    stack.push(id(w));
                    on_stack[w] = true;
                    call.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
            } else {
                call.pop();
                if low[v] == index[v] {
                    let mut comp = Vec::new();
                    while let Some(x) = stack.pop() {
                        on_stack[x as usize] = false;
                        comp.push(x);
                        if x as usize == v {
                            break;
                        }
                    }
                    comp.sort_unstable();
                    comps.push(comp);
                }
                if let Some(&(p, _)) = call.last() {
                    low[p] = low[p].min(low[v]);
                }
            }
        }
    }
    comps
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::needless_range_loop,
    reason = "test data stays small"
)]
mod tests {
    use super::*;
    use crate::determinism_check;
    use crate::testing::splitmix64;

    /// The components by mutual reachability, the slow way.
    fn naive(n: usize, succ: &Csr<u32>) -> Vec<Vec<u32>> {
        let mut reach = vec![vec![false; n]; n];
        for v in 0..n {
            reach[v][v] = true;
            for &w in succ.row(v) {
                reach[v][w as usize] = true;
            }
        }
        for k in 0..n {
            for i in 0..n {
                if reach[i][k] {
                    for j in 0..n {
                        if reach[k][j] {
                            reach[i][j] = true;
                        }
                    }
                }
            }
        }
        let mut seen = vec![false; n];
        let mut out = Vec::new();
        for v in 0..n {
            if seen[v] {
                continue;
            }
            let c: Vec<u32> = (0..n)
                .filter(|&w| reach[v][w] && reach[w][v])
                .map(|w| w as u32)
                .collect();
            for &w in &c {
                seen[w as usize] = true;
            }
            out.push(c);
        }
        out
    }

    fn graph(n: usize, seed: u64, arcs: u64) -> Csr<u32> {
        let mut s = seed;
        let mut pairs = Vec::new();
        for _ in 0..arcs {
            let a = (splitmix64(&mut s) % n as u64) as u32;
            let b = (splitmix64(&mut s) % n as u64) as u32;
            pairs.push((a, b));
        }
        crate::csr_from_pairs(n, &pairs).unwrap()
    }

    #[test]
    fn tarjan_equals_mutual_reachability() {
        for seed in 0..20 {
            let n = 40;
            let g = graph(n, seed, 55);
            let mut got = tarjan(&g);
            got.sort();
            let mut want = naive(n, &g);
            want.sort();
            assert_eq!(got, want, "seed {seed}");
        }
    }

    #[test]
    fn cyclic_components_are_the_components_with_a_cycle() {
        for seed in 0..20 {
            let n = 60;
            let g = graph(n, seed, 70);
            let got = determinism_check(|| cyclic_components(n, &g, || Ok(())).unwrap());
            let mut want: Vec<Vec<u32>> = naive(n, &g)
                .into_iter()
                .filter(|c| c.len() > 1 || g.row(c[0] as usize).contains(&c[0]))
                .collect();
            want.sort_by_key(|c| c[0]);
            assert_eq!(got.comps, want, "seed {seed}");
            for (k, c) in want.iter().enumerate() {
                for &v in c {
                    assert_eq!(got.comp[v as usize], k as u32);
                }
            }
            let inside: usize = want.iter().map(Vec::len).sum();
            assert_eq!(got.comp.iter().filter(|&&c| c != u32::MAX).count(), inside);
        }
    }

    /// The forward-backward steps (a core bound of 0 takes every step) give the components of the
    /// mutual reachability and of the serial search alone, at any thread count.
    #[test]
    fn forward_backward_steps_equal_the_serial_search() {
        for seed in 0..20 {
            let n = 60;
            let g = graph(n, seed, 90);
            let got = determinism_check(|| cyclic_components_with(n, &g, || Ok(()), 0).unwrap());
            let mut want: Vec<Vec<u32>> = naive(n, &g)
                .into_iter()
                .filter(|c| c.len() > 1 || g.row(c[0] as usize).contains(&c[0]))
                .collect();
            want.sort_by_key(|c| c[0]);
            assert_eq!(got.comps, want, "seed {seed}");
            let alone = cyclic_components_with(n, &g, || Ok(()), usize::MAX).unwrap();
            assert_eq!(got, alone, "seed {seed}");
        }
    }

    /// A giant component, a few small ones and a chain between them: numbered the same by the
    /// steps and by the search alone, and the same at 1 and 8 threads.
    #[test]
    fn a_giant_component_is_taken_in_the_first_step() {
        let n = 40_000_usize;
        let mut s = 5_u64;
        let mut pairs: Vec<(u32, u32)> = Vec::new();
        // The giant: a ring over 0..30000 with random chords.
        for v in 0..30_000_u32 {
            pairs.push((v, (v + 1) % 30_000));
            let w = (splitmix64(&mut s) % 30_000) as u32;
            pairs.push((v, w));
        }
        // Rings of three, a self-loop, and arcs between the parts.
        for k in 0..100_u32 {
            let b = 30_000 + 3 * k;
            pairs.extend([(b, b + 1), (b + 1, b + 2), (b + 2, b)]);
            pairs.push((k, b + 1));
        }
        pairs.push((35_000, 35_000));
        pairs.push((35_001, 35_002));
        let g = crate::csr_from_pairs(n, &pairs).unwrap();
        let got = determinism_check(|| cyclic_components(n, &g, || Ok(())).unwrap());
        // The core is above the bound, so the first step took the giant component.
        assert!(got.comps[0].len() > 29_000, "{}", got.comps[0].len());
        let alone = cyclic_components_with(n, &g, || Ok(()), usize::MAX).unwrap();
        assert_eq!(got, alone);
        let small = got.comps.iter().filter(|c| c.len() == 3).count();
        assert_eq!(small, 100);
        assert_ne!(got.comp[35_000], u32::MAX);
        assert_eq!(got.comp[35_001], u32::MAX);
    }

    /// The pivot has the largest product of in-degree and out-degree, the lowest index on a tie.
    #[test]
    fn the_pivot_is_the_node_of_most_arcs_with_the_lowest_index_on_a_tie() {
        // 0 -> 1, 0 -> 2, 1 -> 0, 2 -> 0, 3 -> 0, 0 -> 3: node 0 has 3 in and 3 out.
        let pairs = [
            (0_u32, 1_u32),
            (0, 2),
            (1, 0),
            (2, 0),
            (3, 0),
            (0, 3),
            (4, 5),
            (5, 4),
        ];
        let rev: Vec<(u32, u32)> = pairs.iter().map(|&(a, b)| (b, a)).collect();
        let sub = crate::csr_from_pairs(6, &pairs).unwrap();
        let rsub = crate::csr_from_pairs(6, &rev).unwrap();
        assert_eq!(determinism_check(|| pivot(&sub, &rsub)), 0);
        // Without node 0 the pairs 1, 2, 3 tie at 1 and the lowest wins.
        let pairs = [(1_u32, 2_u32), (2, 3), (3, 1), (4, 5), (5, 4)];
        let rev: Vec<(u32, u32)> = pairs.iter().map(|&(a, b)| (b, a)).collect();
        let sub = crate::csr_from_pairs(6, &pairs).unwrap();
        let rsub = crate::csr_from_pairs(6, &rev).unwrap();
        assert_eq!(determinism_check(|| pivot(&sub, &rsub)), 1);
    }

    #[test]
    fn a_self_loop_is_a_component_and_a_chain_is_not() {
        // 0 -> 1 -> 2 -> 2, 3 -> 4 -> 3, 5 alone.
        let g = crate::csr_from_pairs(6, &[(0, 1), (1, 2), (2, 2), (3, 4), (4, 3)]).unwrap();
        let c = cyclic_components(6, &g, || Ok(())).unwrap();
        assert_eq!(c.comps, vec![vec![2], vec![3, 4]]);
        assert_eq!(c.comp, vec![u32::MAX, u32::MAX, 0, 1, 1, u32::MAX]);
    }

    #[test]
    fn a_check_error_stops_the_trim() {
        let g = crate::csr_from_pairs(2, &[(0_u32, 1_u32)]).unwrap();
        let e =
            cyclic_components(2, &g, || Err(Diagnostic::new(codes::INVALID, "stop"))).unwrap_err();
        assert_eq!(e.message, "stop");
    }
}
