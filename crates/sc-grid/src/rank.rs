//! Ranking the tiles of a map and the mean of its highest shares.
//!
//! The shares are 0.5, 1, 2 and 5 percent of the tiles, the shares of the ACE congestion
//! metric (Wei et al., "GLARE: Global and Local Wiring Aware Routability Evaluation", DAC 2012,
//! doi 10.1145/2228360.2228499). A share is rounded up to whole tiles, at least one.

use craft_kernel::{GRAIN, sort_by, tree_reduce};

/// The shares that [`top_shares`] averages, in per mille: 0.5, 1, 2 and 5 percent.
pub const TOP_PER_MILLE: [u32; 4] = [5, 10, 20, 50];

/// The mean value of the highest share of the tiles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TopShare {
    /// The share in percent.
    pub percent: f64,
    /// The tiles of the share: the share of all ranked tiles, rounded up, at least 1; 0 when
    /// nothing is ranked.
    pub tiles: usize,
    /// The mean value of those tiles; 0 when nothing is ranked.
    pub mean: f64,
}

/// Sorts `(value, tile)` pairs highest value first, ties in tile order. The sort is the stable
/// parallel sort, so the order does not depend on the thread count. The values are finite.
pub fn rank_desc(v: &mut [(f64, usize)]) {
    sort_by(v, |a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
}

/// The mean of each share of [`TOP_PER_MILLE`] of `ranked` (sorted by [`rank_desc`]), each sum
/// a fixed-tree reduction, so the result does not depend on the thread count.
#[must_use]
pub fn top_shares(ranked: &[(f64, usize)]) -> [TopShare; 4] {
    let n = ranked.len();
    TOP_PER_MILLE.map(|pm| {
        let percent = f64::from(pm) / 10.0;
        if n == 0 {
            return TopShare {
                percent,
                tiles: 0,
                mean: 0.0,
            };
        }
        let k = (n * pm as usize).div_ceil(1000).max(1);
        let sum = tree_reduce(
            &ranked[..k],
            GRAIN,
            |s| s.iter().map(|v| v.0).fold(0.0, |a, b| a + b),
            |a, b| a + b,
        )
        .unwrap_or(0.0);
        #[allow(clippy::cast_precision_loss, reason = "a tile count")]
        let mean = sum / k as f64;
        TopShare {
            percent,
            tiles: k,
            mean,
        }
    })
}
