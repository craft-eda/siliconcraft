//! The order of the terminals of a level.
#![allow(clippy::cast_possible_truncation, reason = "test code")]

use sc_buffer::cluster::hilbert_index;

/// The first-order Hilbert curve over the four quadrant corners: lower left, upper left, upper
/// right, lower right; and the curve of order 2 over the 16 cells of a 4 by 4 grid in its
/// known order.
#[test]
fn the_hilbert_index_visits_the_quadrants_in_curve_order() {
    let h = 1_u32 << 31;
    let q = 1_u64 << 62;
    assert_eq!(hilbert_index(0, 0), 0);
    assert_eq!(
        hilbert_index(0, h),
        q,
        "the upper left quadrant starts at its corner"
    );
    assert_eq!(hilbert_index(h, h), 2 * q);
    assert_eq!(hilbert_index(h, 0) / q, 3);
    assert_eq!(
        hilbert_index(u32::MAX, 0),
        u64::MAX,
        "the curve ends at the lower right"
    );
    // Order 2 (the centres of cells of side 2^30) in the known order: each step to a
    // neighbour, from the lower left to the lower right cell.
    let c = 1_u32 << 30;
    let want = [
        (0, 0),
        (1, 0),
        (1, 1),
        (0, 1),
        (0, 2),
        (0, 3),
        (1, 3),
        (1, 2),
        (2, 2),
        (2, 3),
        (3, 3),
        (3, 2),
        (3, 1),
        (2, 1),
        (2, 0),
        (3, 0),
    ];
    for (k, &(x, y)) in want.iter().enumerate() {
        assert_eq!(
            hilbert_index(x * c + c / 2, y * c + c / 2) >> 60,
            k as u64,
            "({x}, {y})"
        );
    }
}
