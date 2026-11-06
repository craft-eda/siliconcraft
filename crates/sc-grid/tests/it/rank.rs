//! Ranking and the shares of the highest tiles.

#![allow(
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "exact sums of small values"
)]

use sc_grid::rank::{TOP_PER_MILLE, rank_desc, top_shares};

#[test]
fn ranks_highest_first_with_ties_in_tile_order() {
    let mut v = vec![(1.0, 0), (3.0, 1), (3.0, 2), (2.0, 3), (3.0, 4)];
    rank_desc(&mut v);
    assert_eq!(v, [(3.0, 1), (3.0, 2), (3.0, 4), (2.0, 3), (1.0, 0)]);
}

#[test]
fn shares_round_up_to_whole_tiles() {
    assert_eq!(TOP_PER_MILLE, [5, 10, 20, 50]);
    // 200 tiles of value 200 - t: shares of 1, 2, 4 and 10 tiles.
    let mut v: Vec<(f64, usize)> = (0..200).map(|t| (f64::from(200 - t as i32), t)).collect();
    rank_desc(&mut v);
    let s = top_shares(&v);
    assert_eq!(s.map(|x| x.tiles), [1, 2, 4, 10]);
    assert_eq!(s.map(|x| x.percent), [0.5, 1.0, 2.0, 5.0]);
    assert_eq!(s[0].mean, 200.0);
    assert_eq!(s[1].mean, 199.5);
    assert_eq!(s[2].mean, 198.5);
    assert_eq!(s[3].mean, 195.5);
    // 201 tiles: 0.5 % of 201 is 1.005, rounded up to 2.
    v.push((0.0, 200));
    assert_eq!(top_shares(&v)[0].tiles, 2);
    // Three tiles: every share is at least one tile.
    let s = top_shares(&[(4.0, 0), (2.0, 1), (1.0, 2)]);
    assert_eq!(s.map(|x| x.tiles), [1, 1, 1, 1]);
    // Nothing ranked.
    let s = top_shares(&[]);
    assert_eq!(s.map(|x| (x.tiles, x.mean)), [(0, 0.0); 4]);
}
