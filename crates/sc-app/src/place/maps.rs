//! What the commands that report a map of tiles share: the grid over the die and the output of
//! a tile and of the highest shares.

use sc_core::geom::Rect;
use sc_grid::TileGrid;
use sc_grid::rank::{TOP_PER_MILLE, TopShare};
use schemars::JsonSchema;
use serde::Serialize;

pub(crate) use sc_grid::usable::{die, die_grid};

/// A tile of the grid.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PeakTile {
    /// The column, from the left.
    pub column: u64,
    /// The row, from the bottom.
    pub row: u64,
    /// The lower-left corner of the tile in microns.
    pub x_um: f64,
    /// The lower-left corner of the tile in microns.
    pub y_um: f64,
}

impl PeakTile {
    pub(crate) fn of(grid: &TileGrid, (i, j): (usize, usize), dbu_per_um: u32) -> PeakTile {
        let at = grid.tile(i, j).lo;
        let um = |v: i32| f64::from(v) / f64::from(dbu_per_um);
        PeakTile {
            column: i as u64,
            row: j as u64,
            x_um: um(at.x),
            y_um: um(at.y),
        }
    }
}

/// The mean of the highest share of the tiles.
#[derive(Debug, Serialize, JsonSchema)]
pub struct TopOut {
    /// The share in percent: 0.5, 1, 2 or 5.
    pub percent: f64,
    /// The tiles of the share, rounded up, at least 1.
    pub tiles: u64,
    /// Their mean value.
    pub mean: f64,
}

pub(crate) fn top_out(top: &[TopShare]) -> Vec<TopOut> {
    top.iter()
        .map(|t| TopOut {
            percent: t.percent,
            tiles: t.tiles as u64,
            mean: t.mean,
        })
        .collect()
}

/// The metric name of a share: `<prefix>.top_0_5` for 0.5 percent.
pub(crate) fn top_metric(prefix: &str, per_mille: u32) -> String {
    let whole = per_mille / 10;
    match per_mille % 10 {
        0 => format!("{prefix}.top_{whole}"),
        f => format!("{prefix}.top_{whole}_{f}"),
    }
}

/// The metric names of the shares, in the order of [`TOP_PER_MILLE`].
pub(crate) fn top_metrics(prefix: &str) -> [String; 4] {
    TOP_PER_MILLE.map(|pm| top_metric(prefix, pm))
}

#[cfg(test)]
mod tests {
    use super::top_metric;

    #[test]
    fn share_metric_names() {
        assert_eq!(top_metric("place.rudy", 5), "place.rudy.top_0_5");
        assert_eq!(top_metric("place.rudy", 50), "place.rudy.top_5");
        assert_eq!(top_metric("place.congestion", 10), "place.congestion.top_1");
    }
}

/// The blocking shapes of each layer as the placement maps count them: the pads of special vias
/// join the other shapes, so a pad takes the free-length fraction of a track like any shape.
/// The router capacity (`sc_grid::usable`) blocks a track whole in each tile a pad reaches; the
/// maps of placement do not read it yet.
pub(crate) fn pads_as_shapes(shapes: Vec<Vec<Rect>>, pads: Vec<Vec<Rect>>) -> Vec<Vec<Rect>> {
    shapes
        .into_iter()
        .zip(pads)
        .map(|(mut s, p)| {
            s.extend(p);
            s
        })
        .collect()
}
