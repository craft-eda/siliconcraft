//! Small grids and nets built by hand.

#![allow(dead_code, reason = "shared by the modules")]

use craft_core::geom::{Point, Rect};
use sc_grid::capacity::{LayerInput, TrackLayer, TrackPattern};
use sc_grid::{CapacityMap, TileGrid};
use sc_route::cost::LogisticCost;
use sc_route::grid::RouteGrid;
use sc_route::pattern::{DpCtx, NetTree};

/// The units of the loop rows: 1000 DBU per um and the layers `L0`, `L1`, ... (`n` of them).
pub fn units(n: usize) -> sc_route::RowUnits {
    sc_route::RowUnits {
        dbu_per_um: 1000,
        layers: (0..n).map(|i| format!("L{i}")).collect(),
    }
}

pub fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// A grid of `nx` by `ny` GCells of 100 DBU, with `layers` layers alternating horizontal,
/// vertical (from horizontal), each with one track every 10 DBU (10 tracks per GCell), and
/// the rectangles `blocked[l]` blocking layer `l`.
pub fn grid(nx: i32, ny: i32, layers: usize, blocked: &[Vec<Rect>]) -> RouteGrid {
    RouteGrid::new(&tile_cap(nx, ny, layers, blocked)).unwrap()
}

/// The capacity of [`grid`] before the edge view: free tracks per GCell.
pub fn tile_cap(nx: i32, ny: i32, layers: usize, blocked: &[Vec<Rect>]) -> CapacityMap {
    let area = Rect::new(pt(0, 0), pt(100 * nx, 100 * ny));
    let tiles = TileGrid::new(area, 100, 100).unwrap();
    let tracks: Vec<TrackLayer> = (0..layers)
        .map(|l| {
            let horizontal = l % 2 == 0;
            let side = if horizontal { 100 * ny } else { 100 * nx };
            TrackLayer {
                horizontal,
                patterns: vec![TrackPattern {
                    start: 5,
                    count: u32::try_from(side / 10).unwrap(),
                    step: 10,
                    mask: None,
                }],
                bloat: 0,
            }
        })
        .collect();
    let empty = Vec::new();
    let inputs: Vec<LayerInput<'_>> = tracks
        .iter()
        .enumerate()
        .map(|(l, t)| LayerInput {
            id: craft_core::id::LayerId::new(u32::try_from(l).unwrap()),
            tracks: t,
            shapes: blocked.get(l).unwrap_or(&empty),
            pads: &[],
        })
        .collect();
    CapacityMap::build(&tiles, &inputs).unwrap()
}

/// A cost with no congestion term and a via worth `via` DBU of wire.
pub fn flat_cost(via: u64) -> LogisticCost {
    LogisticCost::new(0.0, 1.0, via)
}

/// The context on `grid` with `cost` at the start costs.
pub fn ctx<'a>(grid: &'a RouteGrid, cost: &'a LogisticCost, pin_layer: i32, z: bool) -> DpCtx<'a> {
    DpCtx {
        grid,
        cost,
        demand: None,
        history: None,
        pin_layer,
        own: None,
        z,
    }
}

/// A tree with its cells on `grid`.
pub struct Owned {
    pub nodes: Vec<Point>,
    pub cells: Vec<(u16, u16)>,
    pub edges: Vec<[u32; 2]>,
    pub pins: usize,
}

impl Owned {
    pub fn new(grid: &RouteGrid, nodes: Vec<Point>, edges: Vec<[u32; 2]>, pins: usize) -> Owned {
        let cells = nodes.iter().map(|&p| grid.cell(p, 0).unwrap()).collect();
        Owned {
            nodes,
            cells,
            edges,
            pins,
        }
    }

    pub fn tree(&self) -> NetTree<'_> {
        NetTree {
            nodes: &self.nodes,
            cells: &self.cells,
            edges: &self.edges,
            pins: self.pins,
        }
    }
}
