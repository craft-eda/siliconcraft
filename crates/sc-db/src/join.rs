//! The one join of nets across module borders.
//!
//! [`Classes`] is a set of nodes (nets, or the nets of every scope of an expanded hierarchy)
//! that callers join with [`Classes::union`], in any order and from any number of threads, and
//! [`Classes::finish`] reads. Two numbers come out for each node:
//!
//! - the **root** of its class: the lowest node of the class, whatever the order of the joins.
//!   It is the identity of the class and the order of the classes.
//! - the **name** of its class: the node whose name the joined net takes, the shallowest level
//!   first and then the lowest node, among the nodes that have a depth. The name the user wrote
//!   at the top wins.
//!
//! Callers: [`crate::hier::join_nets`] (placement, power, pin placement and the timer source,
//! on the nets of a uniquified design) and `flatten` (on the nets of each scope).
//!
//! Parallel: the joins are a lock-free union-find ([`crate::union_find`], the larger root under
//! the smaller one), the roots and the names are one pass over the nodes each, in parallel. Same
//! partition, roots and names at any thread count. Memory: 4 bytes a node for the parents and 4 for the roots (the parents go when the roots are
//! made), and 8 bytes a node for the name keys (dropped at the end) and 4 for
//! the names while a depth is given. No serial step grows with the design.

use std::convert::Infallible;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use rayon::prelude::*;

use crate::hier::{HierarchyStorage, UnboundedStorage};
use crate::union_find::{find, union};

/// The number of node `i`: a design has fewer than `u32::MAX` nets, so no node is clipped.
fn node(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// The order of the nodes that name a class: the shallowest level, then the lowest node. The one
/// rule of every reader that names a joined net.
#[must_use]
pub fn name_key(depth: u32, node: u32) -> u64 {
    u64::from(depth) << 32 | u64::from(node)
}

/// The nodes of a class that has no node with a depth have this name.
pub const NO_NAME: u32 = u32::MAX;

/// `f(i)` for `i` in `0..n`: on the pool of the caller, or in order when `parallel` is false (a
/// caller that admits its allocations exactly keeps the calling thread: the pool allocates).
pub(crate) fn each(n: usize, parallel: bool, f: impl Fn(usize) + Sync + Send) {
    if parallel {
        (0..n).into_par_iter().for_each(f);
    } else {
        (0..n).for_each(f);
    }
}

/// Appends `f(i)` for `i` in `0..n` to `v`, in order, with the room already reserved.
fn fill<T: Send>(v: &mut Vec<T>, n: usize, parallel: bool, f: impl Fn(usize) -> T + Sync + Send) {
    if parallel {
        v.par_extend((0..n).into_par_iter().map(f));
    } else {
        v.extend((0..n).map(f));
    }
}

/// Nodes and the joins between them, before [`Classes::finish`].
pub struct Classes {
    parent: Vec<AtomicU32>,
}

/// The classes: the root and the name of each node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Joined {
    /// For each node, the lowest node of its class.
    pub root: Vec<u32>,
    /// For each node, the node of its class with the least `(depth, node)`, or [`NO_NAME`]; empty
    /// when no depth was given.
    pub name: Vec<u32>,
}

impl Classes {
    /// `n` nodes, each in a class of its own.
    ///
    /// # Errors
    /// The caller's check or storage error unchanged.
    pub fn new<E>(
        n: usize,
        check: &mut impl FnMut() -> Result<(), E>,
        storage: &impl HierarchyStorage<E>,
    ) -> Result<Self, E> {
        check()?;
        let mut parent: Vec<AtomicU32> = storage.vector(n, "hierarchy.parents")?;
        storage.room(0, n, n.min(parent.capacity()), "hierarchy.parents")?;
        fill(&mut parent, n, storage.parallel(), |i| {
            AtomicU32::new(node(i))
        });
        Ok(Self { parent })
    }

    /// [`Classes::new`] with ordinary allocation and no check.
    #[must_use]
    pub fn unbounded(n: usize) -> Self {
        match Self::new(n, &mut || Ok::<(), Infallible>(()), &UnboundedStorage) {
            Ok(c) => c,
            Err(never) => match never {},
        }
    }

    /// [`Classes::finish`] with ordinary allocation and no check.
    #[must_use]
    pub fn finish_unbounded(self, depth: Option<&(dyn Fn(u32) -> Option<u32> + Sync)>) -> Joined {
        match self.finish(depth, &mut || Ok::<(), Infallible>(()), &UnboundedStorage) {
            Ok(j) => j,
            Err(never) => match never {},
        }
    }

    /// Joins the classes of nodes `a` and `b`. Safe from several threads.
    pub fn union(&self, a: u32, b: u32) {
        union(&self.parent, a, b);
    }

    /// The classes, with the name of each when `depth` is given: `depth(n)` is the level of node
    /// `n`, `None` for a node that cannot name a class.
    ///
    /// # Errors
    /// The caller's check or storage error unchanged.
    pub fn finish<E>(
        self,
        depth: Option<&(dyn Fn(u32) -> Option<u32> + Sync)>,
        check: &mut impl FnMut() -> Result<(), E>,
        storage: &impl HierarchyStorage<E>,
    ) -> Result<Joined, E> {
        check()?;
        let n = self.parent.len();
        // The root of every node, found by the parents (a lost race only shortens a path), in a
        // vector admitted by the storage like the parents; the parents go when it is made.
        let mut root: Vec<u32> = storage.vector(n, "hierarchy.roots")?;
        storage.room(0, n, n.min(root.capacity()), "hierarchy.roots")?;
        fill(&mut root, n, storage.parallel(), |i| {
            find(&self.parent, node(i))
        });
        drop(self.parent);
        let Some(depth) = depth else {
            return Ok(Joined {
                root,
                name: Vec::new(),
            });
        };
        check()?;
        let mut key: Vec<AtomicU64> = storage.vector(n, "hierarchy.name_keys")?;
        storage.room(0, n, n.min(key.capacity()), "hierarchy.name_keys")?;
        fill(&mut key, n, storage.parallel(), |_| {
            AtomicU64::new(u64::MAX)
        });
        each(n, storage.parallel(), |i| {
            if let Some(d) = depth(node(i)) {
                key[root[i] as usize].fetch_min(name_key(d, node(i)), Ordering::Relaxed);
            }
        });
        check()?;
        let mut name: Vec<u32> = storage.vector(n, "hierarchy.names")?;
        storage.room(0, n, n.min(name.capacity()), "hierarchy.names")?;
        fill(&mut name, n, storage.parallel(), |i| {
            match key[root[i] as usize].load(Ordering::Relaxed) {
                u64::MAX => NO_NAME,
                k => u32::try_from(k & u64::from(u32::MAX)).unwrap_or(NO_NAME),
            }
        });
        Ok(Joined { root, name })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn classes(n: usize, edges: &[(u32, u32)]) -> Classes {
        let mut ok = || Ok::<(), Infallible>(());
        let c = Classes::new(n, &mut ok, &UnboundedStorage).unwrap();
        for &(a, b) in edges {
            c.union(a, b);
        }
        c
    }

    fn finish(c: Classes, depth: Option<&(dyn Fn(u32) -> Option<u32> + Sync)>) -> Joined {
        c.finish(depth, &mut || Ok::<(), Infallible>(()), &UnboundedStorage)
            .unwrap()
    }

    #[test]
    fn the_root_is_the_lowest_node_and_the_name_the_shallowest() {
        // Nodes 0..6; 4 and 5 are on the top (depth 0), the others one or two levels down.
        let depths = [2, 1, 1, 2, 0, 0];
        let d = |n: u32| Some(depths[n as usize]);
        let j = finish(classes(6, &[(0, 1), (1, 4), (2, 3)]), Some(&d));
        assert_eq!(j.root, [0, 0, 2, 2, 0, 5]);
        // Class {0, 1, 4}: node 4 is on the top. Class {2, 3}: node 2 is shallower than 3.
        assert_eq!(j.name, [4, 4, 2, 2, 4, 5]);
    }

    #[test]
    fn equal_depth_takes_the_lowest_node_and_a_node_without_depth_never_names() {
        let d = |n: u32| (n != 0).then_some(1);
        let j = finish(classes(4, &[(0, 3), (3, 2)]), Some(&d));
        assert_eq!(j.root, [0, 1, 0, 0]);
        assert_eq!(j.name, [2, 1, 2, 2]);
        let none = |_: u32| None;
        assert_eq!(
            finish(classes(2, &[(0, 1)]), Some(&none)).name,
            [NO_NAME; 2]
        );
    }

    #[test]
    fn the_order_of_the_joins_does_not_matter() {
        let edges: Vec<(u32, u32)> = (0..200)
            .map(|i| ((i * 7) % 61, (i * 13 + 5) % 61))
            .collect();
        let mut rev = edges.clone();
        rev.reverse();
        let d = |n: u32| Some(n % 5);
        assert_eq!(
            finish(classes(61, &edges), Some(&d)),
            finish(classes(61, &rev), Some(&d))
        );
    }

    #[test]
    fn the_classes_are_the_same_at_one_and_at_eight_threads() {
        let edges: Vec<(u32, u32)> = (0..40_000_u32)
            .map(|i| ((i * 7919) % 9973, (i * 104_729 + 17) % 9973))
            .collect();
        let d = |n: u32| Some(n % 7);
        let run = |threads: usize| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(threads)
                .build()
                .unwrap()
                .install(|| {
                    let c = classes(9973, &[]);
                    edges.par_chunks(5_000).for_each(|chunk| {
                        for &(a, b) in chunk {
                            c.union(a, b);
                        }
                    });
                    finish(c, Some(&d))
                })
        };
        assert_eq!(run(1), run(8));
    }
}
