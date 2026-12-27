//! The Elmore delay of an RC tree: the one definition of the tree form.
//!
//! The timer and the sizing model both read an RC tree as parent, resistance and capacitance
//! per node. The lumped closed forms of CTS and the optimiser are other models and live with
//! their users.

/// The downstream capacitance and the Elmore delay of every node of an RC tree.
///
/// `parent[i]` is the parent of node `i` (node 0 is the root), `r[i]` the resistance in kOhm
/// from the parent to node `i` and `c[i]` the capacitance in fF at the node, pins included. A
/// child comes after its parent: `parent[i] < i` for `i > 0`. Returns `(down, delay)`: `down[i]`
/// is the capacitance of the subtree of `i` in fF and `delay[i]` the Elmore delay from the root
/// in ps (kOhm times fF is ps). Capacitances are summed in descending node order, so the
/// result is the same on every host. Serial: one visit per node.
#[must_use]
pub fn elmore(parent: &[u32], r: &[f64], c: &[f64]) -> (Vec<f64>, Vec<f64>) {
    let n = parent.len();
    // Children come after their parent: a reverse sweep adds each finished node into its parent.
    let mut down = c.to_vec();
    for i in (1..n).rev() {
        debug_assert!((parent[i] as usize) < i, "a child comes after its parent");
        down[parent[i] as usize] += down[i];
    }
    let mut delay = vec![0.0; n];
    for i in 1..n {
        delay[i] = delay[parent[i] as usize] + r[i] * down[i];
    }
    (down, delay)
}

#[cfg(test)]
mod tests {
    use super::elmore;

    #[test]
    fn chain_with_a_branch_by_hand() {
        // Root 0; node 1 (r 2, c 3); node 2 below 1 (r 4, c 5); node 3 below 1 (r 1, c 1).
        let (down, delay) = elmore(&[0, 0, 1, 1], &[0.0, 2.0, 4.0, 1.0], &[0.0, 3.0, 5.0, 1.0]);
        assert_eq!(down, [9.0, 9.0, 5.0, 1.0]);
        assert_eq!(delay, [0.0, 18.0, 38.0, 19.0]);
    }
}
