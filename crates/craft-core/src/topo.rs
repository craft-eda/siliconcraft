//! Kahn's topological order: the one serial count of in-degrees of the workspace (A. B. Kahn,
//! "Topological sorting of large networks", CACM 5(11), 1962, doi 10.1145/368996.369025).
//!
//! `craft_kernel::levels` is the parallel form that gives levels; this gives an order, and the
//! caller names how it breaks ties between ready nodes.

/// Which ready node goes next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ties {
    /// The one that became ready first.
    First,
    /// The one that became ready last.
    Last,
}

/// The nodes of the graph of `n` nodes in an order where every node comes after its
/// predecessors. `succ(v, visit)` calls `visit` with each successor of `v` (a repeated arc
/// counts once per call). Nodes on a cycle or behind one are missing from the result, so the
/// order is complete when its length is `n`. Serial: one visit per node and arc.
#[must_use]
pub fn kahn(n: usize, succ: impl Fn(usize, &mut dyn FnMut(usize)), ties: Ties) -> Vec<usize> {
    let mut indeg = vec![0_u32; n];
    for v in 0..n {
        succ(v, &mut |w| indeg[w] += 1);
    }
    // `ready` is read from `at` (`First`, a queue) or from its end (`Last`, a stack).
    let mut ready: Vec<usize> = (0..n).filter(|&v| indeg[v] == 0).collect();
    let mut order = Vec::with_capacity(n);
    let mut at = 0;
    loop {
        let v = if ties == Ties::First {
            let Some(&v) = ready.get(at) else { break };
            at += 1;
            v
        } else {
            let Some(v) = ready.pop() else { break };
            v
        };
        order.push(v);
        succ(v, &mut |w| {
            indeg[w] -= 1;
            if indeg[w] == 0 {
                ready.push(w);
            }
        });
    }
    order
}

#[cfg(test)]
mod tests {
    use super::{Ties, kahn};

    /// 0 -> 2, 1 -> 2, 1 -> 3, 4 alone; 5 <-> 6 on a cycle behind 4.
    const ROWS: [&[usize]; 7] = [&[2], &[2, 3], &[], &[], &[5], &[6], &[5]];

    fn run(ties: Ties) -> Vec<usize> {
        kahn(7, |v, f| ROWS[v].iter().for_each(|&w| f(w)), ties)
    }

    #[test]
    fn ties_pick_the_node_the_policy_names() {
        assert_eq!(run(Ties::First), vec![0, 1, 4, 2, 3]);
        assert_eq!(run(Ties::Last), vec![4, 1, 3, 0, 2]);
    }

    #[test]
    fn a_cycle_and_what_is_behind_it_are_left_out() {
        assert_eq!(run(Ties::First).len(), 5);
        assert_eq!(kahn(0, |_, _| {}, Ties::First), Vec::<usize>::new());
    }
}
