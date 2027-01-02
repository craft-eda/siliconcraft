//! Tests of `post_order`, the one topological order of the Bit IR.
#![allow(
    clippy::unwrap_used,
    reason = "test code: the graphs are small and fixed"
)]

use craft_bit::{Loop, post_order};

/// The graph as a table: the two fanins of each node, `None` for none.
fn walk(g: &[[Option<usize>; 2]], entered: impl Fn(usize) -> bool) -> Result<Vec<usize>, Loop> {
    post_order(g.len(), entered, |i, k| g[i][k])
}

#[test]
fn fanins_come_first_and_the_walk_starts_at_the_lowest_index() {
    // 3 reads 1 and 2, 2 reads 0 and 1, 4 reads 3 and 0.
    let g = [
        [None, None],
        [None, None],
        [Some(0), Some(1)],
        [Some(1), Some(2)],
        [Some(3), Some(0)],
    ];
    assert_eq!(walk(&g, |_| true).unwrap(), [0, 1, 2, 3, 4]);
    // Node 0 reads 2, which reads 1: the walk from 0 emits 1, 2 and then 0.
    let g = [[Some(2), None], [None, None], [Some(1), None]];
    assert_eq!(walk(&g, |_| true).unwrap(), [1, 2, 0]);
    // The first fanin is taken first: 0 reads 2 then 1.
    let g = [[Some(2), Some(1)], [None, None], [None, None]];
    assert_eq!(walk(&g, |_| true).unwrap(), [2, 1, 0]);
}

#[test]
fn a_node_that_is_not_entered_is_neither_a_root_nor_a_fanin() {
    let g = [[None, None], [Some(0), None], [Some(1), Some(0)]];
    assert_eq!(walk(&g, |i| i != 1).unwrap(), [0, 2]);
}

#[test]
fn a_loop_is_reported_with_its_path_from_the_node_where_it_closes() {
    // 1 reads 2, 2 reads 3, 3 reads 1; 0 is outside the loop and reads 1.
    let g = [
        [Some(1), None],
        [Some(2), None],
        [Some(3), None],
        [None, Some(1)],
    ];
    let l = walk(&g, |_| true).unwrap_err();
    assert_eq!(
        l,
        Loop {
            node: 1,
            path: vec![1, 2, 3]
        }
    );
}
