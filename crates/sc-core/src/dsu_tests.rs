//! Tests of the serial [`Dsu`](crate::dsu::Dsu).

use crate::dsu::Dsu;
use proptest::prelude::*;

#[test]
fn join_reports_a_merge_only_once() {
    let mut d: Dsu = Dsu::new(4);
    assert!(d.union(1, 3));
    assert!(!d.union(3, 1));
    assert!(d.same(1, 3));
    assert!(!d.same(0, 1));
}

#[test]
fn the_least_member_is_the_root_in_any_order() {
    for order in [
        [(5, 2), (2, 7), (7, 4)],
        [(7, 4), (2, 7), (5, 2)],
        [(4, 2), (5, 7), (7, 2)],
    ] {
        let mut d: Dsu = Dsu::new(8);
        for (a, b) in order {
            d.union(a, b);
        }
        for x in [2, 4, 5, 7] {
            assert_eq!(d.find(x), 2, "root of {x}");
        }
        assert_eq!(d.find(3), 3);
    }
}

#[test]
fn a_long_chain_keeps_the_least_root() {
    let mut d: Dsu<usize> = Dsu::new(1000);
    for i in (1..1000).rev() {
        d.union(i, i - 1);
    }
    assert_eq!(d.find(999), 0);
    assert_eq!(d.len(), 1000);
}

#[test]
fn union_keep_keeps_the_root_of_the_first() {
    let mut d: Dsu<usize> = Dsu::new(5);
    assert!(d.union_keep(3, 1));
    assert!(!d.union_keep(1, 3));
    assert_eq!((d.find(1), d.find(3)), (3, 3));
    assert!(d.union_keep(4, 1));
    assert_eq!(d.find(1), 4);
    assert!(d.union_keep(0, 4));
    assert_eq!((d.find(3), d.find(4)), (0, 0));
}

#[test]
fn push_adds_a_set_of_its_own() {
    let mut d: Dsu<usize> = Dsu::new(0);
    assert!(d.is_empty());
    let (a, b) = (d.push(), d.push());
    assert_eq!((a, b), (0, 1));
    assert!(d.union(b, a));
    assert_eq!(d.find(b), 0);
}

// Runs with the fixed seed of `cargo xtask ci` (`PROPTEST_RNG_SEED`).
proptest! {
    #[test]
    fn matches_a_naive_labelling(
        n in 1_usize..40,
        joins in prop::collection::vec((0_usize..40, 0_usize..40), 0..80),
    ) {
        let mut d: Dsu = Dsu::new(n);
        let mut label: Vec<usize> = (0..n).collect();
        for (a, b) in joins {
            let (a, b) = (a % n, b % n);
            let (la, lb) = (label[a], label[b]);
            let merged = la != lb;
            if merged {
                let (lo, hi) = (la.min(lb), la.max(lb));
                label.iter_mut().filter(|l| **l == hi).for_each(|l| *l = lo);
            }
            prop_assert_eq!(d.union(u32::try_from(a).unwrap(), u32::try_from(b).unwrap()), merged);
        }
        for (x, l) in label.iter().enumerate() {
            // The naive label is the least member of the set: the root rule.
            prop_assert_eq!(d.find(u32::try_from(x).unwrap()), u32::try_from(*l).unwrap());
        }
    }
}
