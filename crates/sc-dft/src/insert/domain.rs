//! Domains and chains: which flops form a group, how many chains a group gets and how long
//! each is. Pure functions of the flop list; no design access.

use crate::record::{DomainKey, Edge};

/// How the domains are formed (`dft.mix`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mix {
    /// One group per clock port and edge.
    #[default]
    None,
    /// One group per clock port: its falling-edge cells before its rising-edge cells.
    Edges,
}

/// A run of flops, as a range of the ordered flop list, that get chains of their own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Group {
    /// The domain recorded for the chains of the group.
    pub key: DomainKey,
    /// The flops, as indices into the flop list, in chain order.
    pub flops: Vec<usize>,
}

/// The groups of `domains` (one per flop, already ordered by domain key, then by hierarchy path
/// and name). With [`Mix::Edges`] the falling-edge flops of a clock move before its rising-edge
/// flops (the order inside each run is kept) and one group holds the clock.
pub(crate) fn groups(domains: &[DomainKey], mix: Mix) -> Vec<Group> {
    let mut order: Vec<usize> = (0..domains.len()).collect();
    if mix == Mix::Edges {
        // Stable: inside a (clock, edge) run the order of the rule check stays.
        order.sort_by_key(|&i| (domains[i].clock, domains[i].edge == Edge::Rising));
    }
    let mut out: Vec<Group> = Vec::new();
    for i in order {
        let d = domains[i];
        let same = |g: &Group| match mix {
            Mix::None => g.key == d,
            Mix::Edges => g.key.clock == d.clock,
        };
        if let Some(g) = out.last_mut().filter(|g| same(g)) {
            // A rising-edge cell makes the recorded domain rising.
            if mix == Mix::Edges && d.edge == Edge::Rising {
                g.key.edge = Edge::Rising;
            }
            g.flops.push(i);
        } else {
            out.push(Group {
                key: d,
                flops: vec![i],
            });
        }
    }
    out
}

/// The lengths of the chains of a group of `n` flops: `chains` chains at least, and at most
/// `max_length` flops in each when it is not 0; never more chains than flops. The lengths
/// differ by at most one, the longer ones first.
pub(crate) fn lengths(n: usize, chains: usize, max_length: usize) -> Vec<usize> {
    if n == 0 {
        return Vec::new();
    }
    let mut c = chains.max(1);
    if max_length > 0 {
        c = c.max(n.div_ceil(max_length));
    }
    let c = c.min(n);
    (0..c).map(|k| n / c + usize::from(k < n % c)).collect()
}

/// The number of chains of every group, in group order.
pub(crate) fn chain_count(groups: &[Group], chains: usize, max_length: usize) -> usize {
    groups
        .iter()
        .map(|g| lengths(g.flops.len(), chains, max_length).len())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::id::PortId;

    fn key(c: u32, edge: Edge) -> DomainKey {
        DomainKey {
            clock: PortId::new(c),
            edge,
        }
    }

    #[test]
    fn lengths_balance() {
        assert_eq!(lengths(10, 3, 0), vec![4, 3, 3]);
        assert_eq!(lengths(10, 1, 4), vec![4, 3, 3]);
        assert_eq!(lengths(10, 5, 4), vec![2, 2, 2, 2, 2]);
        assert_eq!(lengths(2, 5, 0), vec![1, 1]);
        assert_eq!(lengths(0, 3, 0).len(), 0);
    }

    #[test]
    fn edges_put_falling_first() {
        let d = [
            key(1, Edge::Rising),
            key(1, Edge::Rising),
            key(1, Edge::Falling),
            key(2, Edge::Rising),
        ];
        let g = groups(&d, Mix::Edges);
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].flops, vec![2, 0, 1]);
        assert_eq!(g[0].key.edge, Edge::Rising);
        assert_eq!(groups(&d, Mix::None).len(), 3);
    }
}
