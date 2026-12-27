//! Strongly connected components: the one Tarjan search of the workspace.

/// The components of [`tarjan`] in one array: the members of all components in component
/// order, and where each component starts, so a graph of `n` nodes costs two allocations.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Sccs {
    /// The members of every component, each component ascending.
    pub members: Vec<u32>,
    /// The start of each component in `members`, and the end of the last one.
    pub starts: Vec<u32>,
}

impl Sccs {
    /// The number of components.
    #[must_use]
    pub fn len(&self) -> usize {
        self.starts.len().saturating_sub(1)
    }

    /// Whether there is no component.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The members of component `c`, ascending.
    #[must_use]
    pub fn get(&self, c: usize) -> &[u32] {
        &self.members[self.starts[c] as usize..self.starts[c + 1] as usize]
    }

    /// The components in order.
    pub fn iter(&self) -> impl Iterator<Item = &[u32]> {
        (0..self.len()).map(|c| self.get(c))
    }
}

/// The strongly connected components of the graph of `n` nodes whose arcs from node `v` are
/// `row(v)`, Tarjan's search without recursion (R. Tarjan, "Depth-First Search and Linear Graph
/// Algorithms", SIAM J. Comput. 1(2), 1972, doi 10.1137/0201010).
/// Each component is sorted; a component comes after every component it has an arc to.
///
/// Serial: one visit per node and arc.
#[must_use]
pub fn tarjan<'a>(n: usize, row: impl Fn(usize) -> &'a [u32]) -> Sccs {
    const UNSET: u32 = u32::MAX;
    let id = |i: usize| u32::try_from(i).unwrap_or(UNSET);
    let mut index = vec![UNSET; n];
    let mut low = vec![0_u32; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<u32> = Vec::new();
    let mut counter = 0_u32;
    let mut comps = Sccs {
        members: Vec::with_capacity(n),
        starts: vec![0],
    };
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
            if let Some(&w) = row(v).get(e) {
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
                    let from = comps.members.len();
                    while let Some(x) = stack.pop() {
                        on_stack[x as usize] = false;
                        comps.members.push(x);
                        if x as usize == v {
                            break;
                        }
                    }
                    comps.members[from..].sort_unstable();
                    comps.starts.push(id(comps.members.len()));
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
mod tests {
    use super::tarjan;

    #[test]
    fn components_come_after_the_components_they_reach() {
        // 0 -> 1 -> 2 -> 1, 2 -> 3, 3 -> 3, 4 alone.
        let rows: [&[u32]; 5] = [&[1], &[2], &[1, 3], &[3], &[]];
        let got = tarjan(5, |v| rows[v]);
        let got: Vec<&[u32]> = got.iter().collect();
        assert_eq!(got, [&[3][..], &[1, 2], &[0], &[4]]);
    }

    #[test]
    fn empty_graph_has_no_components() {
        assert_eq!(tarjan(0, |_| &[]).len(), 0);
    }
}
