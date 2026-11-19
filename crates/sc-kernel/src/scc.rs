//! Strongly connected components of a directed graph that hold a cycle.
//!
//! [`cyclic_components`] first trims the graph in parallel and then splits what is left with
//! [`tarjan`]:
//!
//! 1. The nodes that no cycle reaches are the ones [`levels`](crate::levels()) gives a level
//!    (Kahn's count). Drop them.
//! 2. Of the rest, the nodes that reach no cycle are the ones the same count gives a level on the
//!    reversed arcs. Drop them too. What is left, the core, holds every cycle and the nodes
//!    between cycles (trimming, as in Fleischer, Hendrickson and Pinar, "On identifying strongly
//!    connected components in parallel", IPDPS Workshops 2000, doi 10.1007/3-540-45591-4_62).
//! 3. [`tarjan`] on the core (R. Tarjan, "Depth-First Search and Linear Graph Algorithms", SIAM
//!    J. Comput. 1(2), 1972, doi 10.1137/0201010), without recursion.
//!
//! Serial: the search of step 3, inherently ordered, on the core only: its size is the number of
//! nodes that lie on a cycle or between two cycles, which is small beside the graph for a
//! design whose feedback is local (a counter, a hold loop) and grows with the feedback of the
//! design. Steps 1 and 2 and the building of the sub-graphs are parallel. The result does not
//! depend on the thread count: the trimmed sets are sets, and the search runs on the core in
//! node order.
//!
//! Memory: the levels and the reversed sub-graph of the nodes that survive step 1 (a few `u32`
//! arrays by node and by arc of that part), then the core.

use sc_api::diag::Diagnostic;
use sc_db::Csr;

use crate::codes;
use crate::csr::csr_from_pairs;
use crate::levels::levels;
use crate::rows::{compact, fill_rows, row_offsets};

/// The components of a graph that hold a cycle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cyclic {
    /// The component of each node, `u32::MAX` for a node on no cycle.
    pub comp: Vec<u32>,
    /// The nodes of each component, ascending; the components in order of their first node.
    pub comps: Vec<Vec<u32>>,
}

/// The components of the `n` nodes of the graph `succ` that hold a cycle: more than one node,
/// or a node with an arc to itself. `check` runs before each wave of the trimming.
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
    let fwd = levels(n, succ, &check)?;
    // On or behind a cycle.
    let behind = compact(n, |v| fwd.level[v] == u32::MAX);
    drop(fwd);
    let rev = induced(&behind, succ, true)?;
    let back = levels(behind.len(), &rev, &check)?;
    drop(rev);
    // Also on or before a cycle: the core.
    let core: Vec<u32> = compact(behind.len(), |i| back.level[i] == u32::MAX)
        .into_iter()
        .map(|i| behind[i as usize])
        .collect();
    drop(behind);
    drop(back);
    let sub = induced(&core, succ, false)?;
    let mut comps: Vec<Vec<u32>> = tarjan(&sub)
        .into_iter()
        .filter(|c| c.len() > 1 || sub.row(c[0] as usize).contains(&c[0]))
        .map(|c| c.into_iter().map(|i| core[i as usize]).collect())
        .collect();
    // Members ascend (the core does and Tarjan sorts each component); order the components.
    comps.sort_unstable_by_key(|c| c[0]);
    let mut comp = vec![u32::MAX; n];
    for (k, c) in comps.iter().enumerate() {
        for &v in c {
            comp[v as usize] = u32::try_from(k).unwrap_or(u32::MAX);
        }
    }
    Ok(Cyclic { comp, comps })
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
