//! The figures of a tree or a subtree: the parallel pass by depth against a plain recursion.

use sc_ctree::record::Role;
use sc_ctree::report::{depth_ranges, report_ranges};

use crate::sample::adopted;

/// What the figures of the subtree of `n` are, by a recursion from `n`.
fn reference(t: &sc_ctree::Tree, n: u32) -> (u64, u64, u64, u64, u32, i64, i64, i64) {
    // (sinks, gates, buffers, inverters, levels, wire, max path, min path)
    let mut acc = (0, 0, 0, 0, 0, 0, 0, i64::MAX);
    let mut stack = vec![(n, 0u32, 0i64)];
    while let Some((i, level, path)) = stack.pop() {
        match t.role(i) {
            Role::Sink => acc.0 += 1,
            Role::Gate => acc.1 += 1,
            Role::Buffer => acc.2 += 1,
            Role::Inverter => acc.3 += 1,
            Role::Root | Role::Steiner => {}
        }
        if i != n {
            acc.5 += t.wire(i);
        }
        if matches!(t.role(i), Role::Sink | Role::Gate) {
            acc.4 = acc.4.max(level);
            acc.6 = acc.6.max(path);
            acc.7 = acc.7.min(path);
        }
        for c in t.children(i) {
            let own = u32::from(matches!(
                t.role(c),
                Role::Buffer | Role::Inverter | Role::Gate
            ));
            stack.push((c, level + own, path + t.wire(c)));
        }
    }
    if acc.7 == i64::MAX {
        acc.7 = 0;
    }
    acc
}

#[test]
fn the_figures_of_every_subtree_are_those_of_a_recursion_at_any_thread_count() {
    let (s, rec) = adopted();
    let d = s.db.snapshot().design;
    assert!(
        rec.trees().iter().any(|t| t.len() > 2),
        "a tree of several depths"
    );
    for t in rec.trees() {
        for threads in [1, 2, 7] {
            for n in 0..t.len() {
                let r = craft_kernel::pool::run_at(threads, || {
                    report_ranges(&d, t, &depth_ranges(t, n))
                })
                .unwrap()
                .unwrap();
                let got = (
                    r.sinks,
                    r.gates,
                    r.buffers,
                    r.inverters,
                    r.levels,
                    r.wire_dbu,
                    r.max_path_dbu,
                    r.min_path_dbu,
                );
                assert_eq!(got, reference(t, n), "node {n} at {threads} threads");
            }
        }
    }
    let t = rec.tree(0).unwrap();
    // The depths of the root are the levels of the record by breadth.
    let ranges = depth_ranges(t, 0);
    assert_eq!(ranges.iter().map(|r| r.end - r.start).sum::<u32>(), t.len());
    assert!(ranges.windows(2).all(|w| w[0].end <= w[1].start));
}
