//! The occurrence walk and the two functions on the definition graph.

use std::cell::Cell;
use std::collections::BTreeMap;

use craft_db::occurrence::{
    CutKind, HierSource, by_depth, callee_first, occurrence_counts, occurrences, occurrences_once,
};

/// A tree given as modules `0..n`; instance `(name, Some(child))` or a leaf cell.
struct Tree {
    tops: Vec<u32>,
    insts: Vec<Vec<(&'static str, Option<u32>)>>,
    calls: Cell<u32>,
}

impl Tree {
    fn new(tops: &[u32], insts: Vec<Vec<(&'static str, Option<u32>)>>) -> Self {
        Self {
            tops: tops.to_vec(),
            insts,
            calls: Cell::new(0),
        }
    }

    /// Three levels, fan-out 4: module 0 has `a..d` of module 1, which has `a..d` of module 2,
    /// which has a leaf cell.
    fn fan4() -> Self {
        let names = ["a", "b", "c", "d"];
        Self::new(
            &[0],
            vec![
                names.iter().map(|&n| (n, Some(1))).collect(),
                names.iter().map(|&n| (n, Some(2))).collect(),
                vec![("cell", None)],
            ],
        )
    }
}

impl HierSource for Tree {
    type Module = u32;
    fn tops(&self) -> Vec<u32> {
        self.tops.clone()
    }
    fn instances(&self, m: u32) -> Vec<(&str, Option<u32>)> {
        self.calls.set(self.calls.get() + 1);
        self.insts[m as usize].clone()
    }
}

#[test]
fn walk_is_depth_first_in_instance_order() {
    let t = Tree::new(
        &[0],
        vec![
            vec![("a", Some(1)), ("leaf", None), ("b", Some(2))],
            vec![("x", Some(2))],
            vec![],
        ],
    );
    let occ = occurrences(&t);
    assert_eq!(occ.modules(), [0, 1, 2, 2]);
    assert_eq!(occ.parents(), [u32::MAX, 0, 1, 0]);
    let names: Vec<&str> = (0..4).map(|o| occ.name(o)).collect();
    assert_eq!(names, ["", "a", "x", "b"]);
    assert_eq!(occ.path(2).unwrap().as_flat(), "a/x");
    assert_eq!(occ.path(0).unwrap().as_flat(), "");
    assert_eq!(occ.cuts(), []);
}

#[test]
fn counts_without_walking() {
    let t = Tree::fan4();
    let counts = occurrence_counts(&t);
    assert_eq!(counts, BTreeMap::from([(0, 1), (1, 4), (2, 16)]));
    // One call per module: the 21 occurrences were never visited.
    assert_eq!(t.calls.get(), 3);
    let w = Tree::fan4();
    assert_eq!(occurrences(&w).len(), 21);
    assert_eq!(w.calls.get(), 21);
    // The depth lists make no table either.
    let t = Tree::fan4();
    assert_eq!(by_depth(&t), vec![vec![2], vec![1], vec![0]]);
    assert_eq!(t.calls.get(), 3);
}

#[test]
fn counts_agree_with_the_table() {
    let t = Tree::new(
        &[0],
        vec![
            vec![("a", Some(1)), ("b", Some(1)), ("c", Some(2))],
            vec![("x", Some(2)), ("y", Some(2))],
            vec![("z", Some(3))],
            vec![],
        ],
    );
    let mut from_table: BTreeMap<u32, u64> = BTreeMap::new();
    for &m in occurrences(&t).modules() {
        *from_table.entry(m).or_default() += 1;
    }
    assert_eq!(occurrence_counts(&t), from_table);
    assert_eq!(from_table, BTreeMap::from([(0, 1), (1, 2), (2, 5), (3, 5)]));
    assert_eq!(by_depth(&t), vec![vec![3], vec![2], vec![1], vec![0]]);
}

#[test]
fn a_module_on_its_own_path_is_cut_and_recorded() {
    let t = Tree::new(&[0], vec![vec![("a", Some(1))], vec![("loop", Some(0))]]);
    let occ = occurrences(&t);
    assert_eq!(occ.modules(), [0, 1]);
    assert_eq!(occ.cuts().len(), 1);
    let c = &occ.cuts()[0];
    assert_eq!((c.kind, c.parent, c.at), (CutKind::OnPath, 1, 2));
    assert_eq!(occ.path_of_cut(c).unwrap().as_flat(), "a/loop");
    // The graph functions leave the closing instance out too.
    assert_eq!(occurrence_counts(&t), BTreeMap::from([(0, 1), (1, 1)]));
    assert_eq!(by_depth(&t), vec![vec![1], vec![0]]);
}

#[test]
fn once_expands_each_module_one_time() {
    let t = Tree::fan4();
    let occ = occurrences_once(&t);
    assert_eq!(occ.modules(), [0, 1, 2]);
    assert_eq!(t.calls.get(), 3);
    assert_eq!(occ.cuts().len(), 6);
    assert!(occ.cuts().iter().all(|c| c.kind == CutKind::Repeat));
}

#[test]
fn several_tops_are_several_trees() {
    let t = Tree::new(
        &[0, 1],
        vec![vec![("a", Some(2))], vec![("b", Some(2))], vec![]],
    );
    let occ = occurrences(&t);
    assert_eq!(occ.modules(), [0, 2, 1, 2]);
    assert_eq!(occ.parents(), [u32::MAX, 0, u32::MAX, 2]);
    assert_eq!(
        occurrence_counts(&t),
        BTreeMap::from([(0, 1), (1, 1), (2, 2)])
    );
}

#[test]
fn callee_first_is_post_order_from_the_roots_in_their_order() {
    // 0 -> 1 -> 3, 0 -> 2 -> 3, 4 alone; a module twice under one parent is met once.
    let kids = |m: u32| match m {
        0 => vec![1, 2, 1],
        1 | 2 => vec![3],
        _ => vec![],
    };
    assert_eq!(callee_first(vec![0, 4], kids), [3, 1, 2, 0, 4]);
    // A later root met earlier as a callee keeps its first place.
    assert_eq!(callee_first(vec![4, 2, 0], kids), [4, 3, 2, 1, 0]);
    assert_eq!(callee_first(Vec::<u32>::new(), kids), Vec::<u32>::new());
}

#[test]
fn callee_first_cuts_the_edge_that_closes_a_loop() {
    let kids = |m: u32| match m {
        0 => vec![1],
        1 => vec![0, 2],
        _ => vec![],
    };
    assert_eq!(callee_first(vec![0], kids), [2, 1, 0]);
}
