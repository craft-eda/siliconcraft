//! The one topological order of the gates of the Bit IR: a depth-first post-order.
//!
//! The walk starts at the lowest index that is not done, takes the fanins of a node in order
//! (a gate has two) and emits a node after both. The order is a function of the graph and of
//! the indices alone, so every pass that walks the IR this way gets the same order. Passes
//! that order for another purpose (by level, by rank, in ascending number) are not this order
//! and do not use it.

/// The fanins of a node the walk looks at: a gate of the Bit IR has two.
pub const FANINS: usize = 2;

/// A loop that the walk found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loop {
    /// The index at which the loop closes: a node that the walk was inside of when a fanin
    /// led back to it.
    pub node: usize,
    /// The walk from `node` up to the node whose fanin closed the loop, in the order the walk
    /// entered them.
    pub path: Vec<usize>,
}

/// The depth-first post-order of the nodes `0..n` that are `entered`: fanins before their node.
///
/// `dep(i, k)` is fanin `k` (below [`FANINS`]) of node `i`, or `None` for a fanin that is no
/// node of the walk. A fanin that is not `entered` is no node of the walk either, and so is a
/// root that is not. Marks and stack are sized by `n`; the walk is iterative.
///
/// # Errors
/// The [`Loop`] at the first fanin that leads back to a node the walk is inside of.
pub fn post_order(
    n: usize,
    entered: impl Fn(usize) -> bool,
    dep: impl Fn(usize, usize) -> Option<usize>,
) -> Result<Vec<usize>, Loop> {
    // 0 not seen, 1 on the stack, 2 done.
    let mut state = vec![0u8; n];
    let mut out = Vec::with_capacity(n);
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for root in 0..n {
        if state[root] != 0 || !entered(root) {
            continue;
        }
        state[root] = 1;
        stack.push((root, 0));
        while let Some(&mut (g, ref mut k)) = stack.last_mut() {
            if *k == FANINS {
                state[g] = 2;
                out.push(g);
                stack.pop();
                continue;
            }
            let c = dep(g, *k);
            *k += 1;
            let Some(c) = c.filter(|&c| entered(c)) else {
                continue;
            };
            match state[c] {
                0 => {
                    state[c] = 1;
                    stack.push((c, 0));
                }
                1 => {
                    let at = stack.iter().position(|&(x, _)| x == c).unwrap_or(0);
                    return Err(Loop {
                        node: c,
                        path: stack[at..].iter().map(|&(x, _)| x).collect(),
                    });
                }
                _ => {}
            }
        }
    }
    Ok(out)
}
