//! One level of clusters from the logical hierarchy (Hier-RTLMP section IV, one level).
//!
//! The thresholds are those of the reference implementation for one level with a coarsening
//! ratio `r`: at least `max(floor(cells / r), 1000)` and at most five times that many standard
//! cells, at least `max(floor(macros / r), 1)` and at most five times that many macros
//! (`src/mpl/src/clusterEngine.cpp` of the reference implementation). From the top down, a scope above a maximum is dissolved into its
//! children, and its own cells form a cluster of their own; any other scope is a leaf cluster
//! with its whole subtree. Leaves below both minimums under one parent are merged into one
//! cluster with the own cells of that parent (Hier-RTLMP merges small clusters of one logical
//! module by their connection signature; one merge per parent is the first version). A leaf
//! without children above the maximum stays one cluster (the paper bipartitions it).
//!
//! Each cluster gives one soft block (its standard cells) and one hard block per macro master
//! (its macros of that master, to be tiled), as Hier-RTLMP's Algorithm 2 lines 14 and 15 do
//! after the macros are grouped by footprint.
//!
//! Serial and linear in the scopes and macros: the tree is the size of the logical hierarchy,
//! which is small against the design.

use crate::problem::{Macro, NONE, Scope};

/// The clusters of one level.
#[derive(Debug, Default, PartialEq)]
pub struct Clusters {
    /// The cluster of each scope.
    pub scope_cluster: Vec<u32>,
    /// The standard cells of each cluster and their area in square DBU.
    pub cells: Vec<(u32, u64)>,
    /// The name of each cluster: the path of its scope, or of the parent of a merge with
    /// `+` appended.
    pub names: Vec<String>,
    /// The macro groups: the macros (problem indices, in problem order) of one master in one
    /// cluster, and that cluster. In order of the first macro.
    pub groups: Vec<(Vec<u32>, u32)>,
    /// The thresholds: minimum and maximum cells, minimum and maximum macros.
    pub thresholds: [u64; 4],
}

/// The clusters of the scopes and macros of a problem for the coarsening ratio `ratio` (at
/// least 2).
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "the steps of the module documentation in order"
)]
pub fn clusters(scopes: &[Scope], macros: &[Macro], ratio: u64) -> Clusters {
    let n = scopes.len();
    // Subtree totals: children come after their parent in depth-first order.
    let mut own_macros = vec![0_u64; n];
    for m in macros {
        own_macros[m.scope as usize] += 1;
    }
    let mut tot_cells: Vec<u64> = scopes.iter().map(|s| u64::from(s.cells)).collect();
    let mut tot_macros = own_macros.clone();
    let mut children: Vec<Vec<u32>> = vec![Vec::new(); n];
    for s in (1..n).rev() {
        let par = scopes[s].parent;
        if par == NONE || par as usize >= n {
            continue;
        }
        tot_cells[par as usize] += tot_cells[s];
        tot_macros[par as usize] += tot_macros[s];
    }
    for (s, sc) in scopes.iter().enumerate().skip(1) {
        let par = sc.parent;
        if par != NONE && (par as usize) < n {
            children[par as usize].push(u32::try_from(s).unwrap_or(NONE));
        }
    }
    let ratio = ratio.max(2);
    let min_c = (tot_cells[0] / ratio).max(1000);
    let max_c = min_c * ratio / 2;
    let min_m = (tot_macros[0] / ratio).max(1);
    let max_m = min_m * ratio / 2;

    let mut out = Clusters {
        scope_cluster: vec![NONE; n],
        thresholds: [min_c, max_c, min_m, max_m],
        ..Clusters::default()
    };
    // Depth first from the top: (scope, dissolved).
    let mut stack = vec![0_u32];
    let mut leaves_of: Vec<Vec<u32>> = vec![Vec::new(); n];
    let mut dissolved = vec![false; n];
    while let Some(s) = stack.pop() {
        let su = s as usize;
        let big = tot_cells[su] > max_c || tot_macros[su] > max_m;
        if (s == 0 || big) && !children[su].is_empty() {
            dissolved[su] = true;
            for &c in children[su].iter().rev() {
                stack.push(c);
            }
        } else if s != 0 {
            leaves_of[scopes[su].parent as usize].push(s);
        } else {
            // A top without children: one leaf, the top itself.
            leaves_of[0].push(0);
        }
    }
    // Clusters per dissolved scope, in scope order: its kept leaves, then the merge of the
    // small leaves with its own cells.
    let assign = |root: u32, cluster: u32, out: &mut Clusters| {
        let mut st = vec![root];
        while let Some(s) = st.pop() {
            out.scope_cluster[s as usize] = cluster;
            for &c in &children[s as usize] {
                st.push(c);
            }
        }
    };
    for s in 0..n {
        if !(dissolved[s] || s == 0 && leaves_of[0] == [0]) {
            continue;
        }
        let mut small = Vec::new();
        for &l in &leaves_of[s] {
            let lu = l as usize;
            if tot_cells[lu] == 0 && tot_macros[lu] == 0 {
                continue;
            }
            if l != 0 && tot_cells[lu] < min_c && tot_macros[lu] < min_m {
                small.push(l);
                continue;
            }
            let c = u32::try_from(out.names.len()).unwrap_or(NONE);
            out.names.push(scopes[lu].path.clone());
            assign(l, c, &mut out);
        }
        if !dissolved[s] {
            continue;
        }
        let own = scopes[s].cells > 0 || own_macros[s] > 0;
        if own || !small.is_empty() {
            let c = u32::try_from(out.names.len()).unwrap_or(NONE);
            let path = &scopes[s].path;
            out.names.push(if small.is_empty() {
                path.clone()
            } else {
                format!("{path}+")
            });
            out.scope_cluster[s] = c;
            for l in small {
                assign(l, c, &mut out);
            }
        }
    }
    let k = out.names.len();
    out.cells = vec![(0, 0); k];
    for (s, sc) in scopes.iter().enumerate() {
        let c = out.scope_cluster[s];
        if c != NONE {
            out.cells[c as usize].0 += sc.cells;
            out.cells[c as usize].1 += sc.area;
        }
    }
    // Macro groups by (cluster, master), in order of their first macro.
    let mut key_group: Vec<((u32, u32), u32)> = Vec::new();
    for (i, m) in macros.iter().enumerate() {
        let c = out.scope_cluster[m.scope as usize];
        let key = (c, m.master);
        let i = u32::try_from(i).unwrap_or(NONE);
        if let Some(&(_, g)) = key_group.iter().find(|(k, _)| *k == key) {
            out.groups[g as usize].0.push(i);
        } else {
            key_group.push((key, u32::try_from(out.groups.len()).unwrap_or(NONE)));
            out.groups.push((vec![i], c));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft_core::id::InstId;

    use super::*;

    fn scope(path: &str, parent: u32, cells: u32) -> Scope {
        Scope {
            path: path.to_owned(),
            parent,
            cells,
            area: u64::from(cells) * 10,
        }
    }

    fn mac(scope: u32, master: u32) -> Macro {
        Macro {
            inst: InstId::new(0),
            name: Arc::from("m"),
            master,
            obj: 0,
            scope,
        }
    }

    /// 40 100 cells and 4 macros at ratio 10 give 4 010 to 20 050 cells and 1 to 5 macros.
    /// `a` (32 000 cells in all) is above the maximum and dissolves into `a/x` and `a/y`;
    /// `a/x` stays one cluster although it is above the maximum (no children); `b` and `a/y`
    /// are below both minimums and merge with the own cells of their parent; `c` is a leaf,
    /// and its macros make one group per master.
    #[test]
    fn large_scopes_dissolve_small_ones_merge_and_macros_group_by_master() {
        let scopes = vec![
            scope("", NONE, 100),
            scope("a", 0, 1_000),
            scope("a/x", 1, 30_000),
            scope("a/y", 1, 1_000),
            scope("b", 0, 2_000),
            scope("c", 0, 6_000),
        ];
        let macros = vec![mac(5, 0), mac(5, 1), mac(5, 0), mac(5, 1)];
        let cl = clusters(&scopes, &macros, 10);
        assert_eq!(cl.thresholds, [4_010, 20_050, 1, 5]);
        assert_eq!(cl.names, ["c", "+", "a/x", "a+"]);
        assert_eq!(cl.scope_cluster, [1, 3, 2, 3, 1, 0]);
        assert_eq!(
            cl.cells,
            [
                (6_000, 60_000),
                (2_100, 21_000),
                (30_000, 300_000),
                (2_000, 20_000)
            ]
        );
        assert_eq!(cl.groups, [(vec![0, 2], 0), (vec![1, 3], 0)]);
    }

    /// A design without a recorded hierarchy is one cluster with every cell and macro.
    #[test]
    fn a_flat_design_is_one_cluster() {
        let scopes = vec![scope("", NONE, 5_000)];
        let macros = vec![mac(0, 0), mac(0, 0)];
        let cl = clusters(&scopes, &macros, 10);
        assert_eq!(cl.names, [""]);
        assert_eq!(cl.cells, [(5_000, 50_000)]);
        assert_eq!(cl.groups, [(vec![0, 1], 0)]);
    }
}
