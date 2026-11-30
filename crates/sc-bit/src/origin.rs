//! Origins: the RTL scope a node, cell or instance comes from.
//!
//! An origin is a row of a scope tree: in a top body a row of the instance tree of the `hier`
//! record (depth first; the flat body of the stage `lower` numbers its occurrences the same way and
//! stores the tree with the module), in a stamp body a scope relative to the module. The Bit IR stores the number only
//! (and the scope count of each module, `BitIr::module_scopes`); the tree comes from the
//! caller as a [`ScopeTree`]. [`pick_origin`] is the one rule that gives a new row its origin
//! from the origins it was built from (see the design page "Bit IR").

use std::collections::HashSet;

/// The parent relation of a scope tree. Scope 0 is the root (the module itself).
pub trait ScopeTree {
    /// The parent of `scope`, none for the root and for a scope the tree does not know.
    fn parent(&self, scope: u32) -> Option<u32>;
}

/// A tree in which every scope other than 0 hangs directly on scope 0. It is the tree of a
/// module whose scopes are not nested, and what a caller without a `hier` record passes.
#[derive(Copy, Clone, Debug, Default)]
pub struct FlatScopes;

impl ScopeTree for FlatScopes {
    fn parent(&self, scope: u32) -> Option<u32> {
        (scope != 0).then_some(0)
    }
}

/// A tree given as the parent row of each scope (`u32::MAX` for none).
#[derive(Copy, Clone, Debug)]
pub struct ParentRows<'a>(pub &'a [u32]);

impl ScopeTree for ParentRows<'_> {
    fn parent(&self, scope: u32) -> Option<u32> {
        self.0
            .get(scope as usize)
            .copied()
            .filter(|&p| p != u32::MAX)
    }
}

/// The scope tree of one module as the Bit IR stores it ([`crate::BitIr::scope_trees`]): the
/// parent row of each scope, or, for a module without a tree, the tree of [`FlatScopes`].
#[derive(Copy, Clone, Debug)]
pub enum ModuleScopes<'a> {
    /// No tree is stored: every scope hangs on scope 0.
    Flat,
    /// The parent of each scope (`u32::MAX` for scope 0).
    Rows(&'a [u32]),
}

impl ScopeTree for ModuleScopes<'_> {
    fn parent(&self, scope: u32) -> Option<u32> {
        match self {
            ModuleScopes::Flat => FlatScopes.parent(scope),
            ModuleScopes::Rows(r) => ParentRows(r).parent(scope),
        }
    }
}

/// The lowest common ancestor of `a` and `b`, or none when the tree joins them nowhere. A
/// scope is its own ancestor. The walk is bounded by the number of steps a tree of
/// `u32` rows can have, so a parent loop in a bad tree ends it.
#[must_use]
pub fn lca(tree: &(impl ScopeTree + ?Sized), a: u32, b: u32) -> Option<u32> {
    if a == b {
        return Some(a);
    }
    let mut up_a = HashSet::new();
    let mut s = Some(a);
    while let Some(x) = s {
        if !up_a.insert(x) {
            break;
        }
        s = tree.parent(x);
    }
    let mut seen = HashSet::new();
    let mut s = Some(b);
    while let Some(x) = s {
        if up_a.contains(&x) {
            return Some(x);
        }
        if !seen.insert(x) {
            break;
        }
        s = tree.parent(x);
    }
    None
}

/// The origin that most of `votes` name. Equal counts are decided by the lowest common
/// ancestor of the tied origins (the tie-break only), then, when the tree joins them nowhere,
/// by the lower scope row. No vote gives 0, the scope of the module itself.
#[must_use]
pub fn pick_origin(tree: &(impl ScopeTree + ?Sized), votes: &[u32]) -> u32 {
    let mut v = votes.to_vec();
    v.sort_unstable();
    let mut best = 0usize;
    let mut tied: Vec<u32> = Vec::new();
    let mut i = 0;
    while i < v.len() {
        let mut j = i;
        while j < v.len() && v[j] == v[i] {
            j += 1;
        }
        let n = j - i;
        if n > best {
            best = n;
            tied.clear();
        }
        if n == best {
            tied.push(v[i]);
        }
        i = j;
    }
    let Some((&first, rest)) = tied.split_first() else {
        return 0;
    };
    let mut acc = Some(first);
    for &t in rest {
        acc = acc.and_then(|a| lca(tree, a, t));
    }
    acc.unwrap_or(first)
}

#[cfg(test)]
mod tests {
    use super::*;

    // 0 -> 1 -> 3, 0 -> 2 -> 4, 4 -> 5
    const TREE: [u32; 6] = [u32::MAX, 0, 0, 1, 2, 4];

    #[test]
    fn lca_walks_to_the_common_ancestor() {
        assert_eq!(lca(&ParentRows(&TREE), 3, 5), Some(0));
        assert_eq!(lca(&ParentRows(&TREE), 5, 2), Some(2));
        assert_eq!(lca(&ParentRows(&TREE), 4, 4), Some(4));
        assert_eq!(lca(&FlatScopes, 7, 9), Some(0));
    }

    #[test]
    fn lca_of_unrelated_or_looping_scopes_is_none() {
        let forest = [u32::MAX, u32::MAX];
        assert_eq!(lca(&ParentRows(&forest), 0, 1), None);
        let looped = [1, 0, 1];
        assert_eq!(lca(&ParentRows(&looped), 2, 9), None);
    }

    #[test]
    fn the_majority_wins_whatever_the_tree_says() {
        assert_eq!(pick_origin(&ParentRows(&TREE), &[3, 5, 5, 3, 5]), 5);
    }

    #[test]
    fn a_tie_goes_to_the_lowest_common_ancestor() {
        assert_eq!(pick_origin(&ParentRows(&TREE), &[5, 4]), 4);
        assert_eq!(pick_origin(&ParentRows(&TREE), &[3, 5]), 0);
    }

    #[test]
    fn a_tie_without_a_common_ancestor_goes_to_the_lower_row() {
        let forest = [u32::MAX, u32::MAX, u32::MAX];
        assert_eq!(pick_origin(&ParentRows(&forest), &[2, 1]), 1);
    }

    #[test]
    fn no_vote_is_the_module_scope() {
        assert_eq!(pick_origin(&FlatScopes, &[]), 0);
    }
}
