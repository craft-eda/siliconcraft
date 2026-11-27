//! The resource model: the one use function, the share of blockages, the memory bound and the
//! refusals.

#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "tests; the use is compared bit for bit on purpose"
)]

use std::sync::Arc;

use sc_core::geom::{Point, Rect};
use sc_core::id::LayerId;
use sc_grid::TileGrid;
use sc_grid::capacity::{CapacityMap, LayerMap, TRACK_FRAC_BITS, layer_use};
use sc_grid::congestion::{Basis, DemandView, LayerDetail, ace, ace_of};
use sc_grid::resource::{ResourceModel, memory_bound};

fn grid(nx: i32, ny: i32, tile: i32) -> TileGrid {
    let r = Rect::new(
        Point { x: 0, y: 0 },
        Point {
            x: nx * tile,
            y: ny * tile,
        },
    );
    TileGrid::new(r, tile, tile).unwrap()
}

fn layer(horizontal: bool, tracks: Vec<u32>) -> LayerMap {
    LayerMap {
        id: LayerId::new(0),
        horizontal,
        tracks,
        track_count: 0,
        total_dbu: 0,
        blocked_dbu: 0,
    }
}

/// A demand with one value per layer and tile, no fractional bits.
struct Demand {
    layers: Vec<Vec<u64>>,
    frac: u32,
    basis: Basis,
}

impl DemandView for Demand {
    fn detail(&self) -> LayerDetail {
        LayerDetail::PerLayer
    }
    fn layers(&self) -> usize {
        self.layers.len()
    }
    fn tiles(&self) -> usize {
        self.layers[0].len()
    }
    fn frac_bits(&self) -> u32 {
        self.frac
    }
    fn basis(&self) -> Basis {
        self.basis
    }
    fn get(&self, layer: usize, tile: u32) -> u64 {
        self.layers[layer][tile as usize]
    }
}

/// Two layers on 3 by 2 tiles of 10 DBU: tile 1 has no tracks on layer 0, tile 4 none on
/// either layer (a blocked tile), the others have one or two tracks.
fn model() -> (ResourceModel, Arc<CapacityMap>) {
    let one = 1_u32 << TRACK_FRAC_BITS;
    let cap = CapacityMap::from_layers(
        grid(3, 2, 10),
        vec![
            layer(true, vec![2 * one, 0, one, one, 0, 2 * one]),
            layer(false, vec![one, one, one, 2 * one, 0, one]),
        ],
    )
    .unwrap();
    let cap = Arc::new(cap);
    (ResourceModel::new(Arc::clone(&cap)), cap)
}

#[test]
fn use_of_is_the_use_of_layer_use_where_there_is_capacity() {
    let (m, cap) = model();
    let d = Demand {
        layers: vec![vec![20, 5, 10, 7, 0, 19], vec![3, 4, 5, 6, 0, 8]],
        frac: 0,
        basis: Basis::Tile,
    };
    for l in 0..2 {
        let want = layer_use(
            &cap,
            l,
            &d.layers[l].iter().map(|&v| v as u32).collect::<Vec<_>>(),
        );
        let mut have: Vec<f64> = (0..6)
            .map(|t| m.use_of(&d, l, t))
            .filter(|u| u.is_finite())
            .collect();
        have.sort_by(|a, b| b.total_cmp(a));
        assert_eq!(have.len(), want.tiles);
        assert_eq!(have[0], want.peak);
    }
    // A tile with demand and no capacity is infinite, one with neither is NaN.
    assert!(m.use_of(&d, 0, 1).is_infinite());
    assert!(m.use_of(&d, 0, 4).is_nan());
    // Tile 0 of layer 0: 20 DBU of wire over 2 tracks of 10 DBU.
    assert_eq!(m.use_of(&d, 0, 0), 1.0);
}

#[test]
fn use_summed_adds_the_layers_and_divides_by_the_free_track_length() {
    let (m, _) = model();
    let d = Demand {
        layers: vec![vec![20, 5, 10, 7, 0, 19], vec![3, 4, 5, 6, 0, 8]],
        frac: 0,
        basis: Basis::Tile,
    };
    // Tile 0: 23 DBU over (2 + 1) tracks of 10 DBU.
    assert_eq!(m.use_summed(&d, 0), 23.0 / 30.0);
    // The scale multiplies first: the order of the placement passes.
    let up = f64::from(1_u32 << TRACK_FRAC_BITS);
    let (v, c) = (23.0_f64, f64::from(m.length_sum(0) as i32));
    assert_eq!(
        m.use_scaled((0, Basis::Tile), 23, 0, 1.25),
        1.25 * (v * up) / (c * 1.0)
    );
}

#[test]
fn ace_takes_the_mean_of_the_highest_shares_of_the_scored_tiles_with_capacity() {
    let (m, _) = model();
    let d = Demand {
        layers: vec![vec![20, 5, 10, 7, 0, 19]],
        frac: 0,
        basis: Basis::Tile,
    };
    // Tile 4 has no capacity and is never ranked, tile 3 is not scored.
    let top = ace(&m, &d, 1.0, &|t| t != 3);
    assert_eq!(top[0].tiles, 1);
    assert_eq!(top[3].tiles, 1);
    // The highest use is tile 0: 20 DBU over its 3 tracks of 10 DBU.
    assert_eq!(top[0].mean, m.use_summed(&d, 0));
    // A tie goes to the first tile and `ace_of` keeps the sort stable.
    let util = [1.0, 1.0, -1.0];
    let t = ace_of(&util, &|_| true);
    assert_eq!(t[0].mean, 1.0);
    assert_eq!(t[0].tiles, 1);
}

#[test]
fn the_share_of_blockages_is_the_nominal_length_over_the_free_length() {
    let g = grid(3, 2, 10);
    let m = ResourceModel::summed(g.clone(), vec![100, 50, 0, 100, 10, 100], 8)
        .unwrap()
        .with_nominal(vec![100, 100, 100, 0, 100, 100])
        .unwrap();
    assert_eq!(m.blockage(0), 0.0);
    assert_eq!(m.blockage(1), 0.5);
    // No free track, and no nominal track: fully blocked.
    assert_eq!(m.blockage(2), 1.0);
    assert_eq!(m.blockage(3), 1.0);
    assert_eq!(m.blockage(4), 1.0 - 10.0 / 100.0);
    // Without a nominal capacity every tile with tracks is open.
    let open = ResourceModel::summed(g, vec![100, 0], 8);
    assert_eq!(open.unwrap_err().code().as_str(), "GRD0021");
}

#[test]
fn the_usable_capacity_is_the_sum_unless_the_caller_gives_it() {
    let g = grid(2, 1, 10);
    let m = ResourceModel::summed(g, vec![256 * 10, 256 * 5], 8).unwrap();
    assert_eq!(m.usable_dbu(), 15.0);
    assert_eq!(m.with_usable_dbu(7.0).usable_dbu(), 7.0);
}

#[test]
fn a_model_counts_its_memory_by_the_bound() {
    let (m, _) = model();
    // 2 layers of 6 tiles, one u32 each; no nominal capacity.
    assert_eq!(m.bytes(), memory_bound(2, 6, false, false));
    assert_eq!(m.bytes(), 4 * 2 * 6);
    let m = m.with_nominal(vec![0; 6]).unwrap();
    assert_eq!(m.bytes(), memory_bound(2, 6, true, false));
    // The edge capacity is derived on first use and then counted.
    let _ = m.edge();
    assert_eq!(m.bytes(), memory_bound(2, 6, true, true));
    let s = ResourceModel::summed(grid(3, 2, 10), vec![0; 6], 8).unwrap();
    assert_eq!(s.bytes(), memory_bound(0, 6, false, false));
    // 10 million nets: about 4 million GCells on 8 layers, the tile capacity, the edge
    // capacity and the share of blockages: 288 MB.
    assert_eq!(memory_bound(8, 4_000_000, true, true), 288_000_000);
}

#[test]
fn the_edge_capacity_is_derived_once_and_shared() {
    let (m, cap) = model();
    let edge = m.edge().unwrap();
    assert_eq!(**edge, cap.edges());
    assert!(std::sync::Arc::ptr_eq(edge, m.edge().unwrap()));
    assert_eq!(m.tile().unwrap(), &*cap);
    assert_eq!(m.edge_length_sum(4), 0);
    // The first tile of a row has no edge into it.
    assert_eq!(m.edge_length_sum(0), 0);
}

#[test]
fn a_demand_on_edges_is_divided_by_the_edge_capacity_and_a_demand_of_tiles_by_the_tile_capacity() {
    let (m, cap) = model();
    let edge = cap.edges();
    let layers = vec![vec![20, 5, 10, 7, 0, 19], vec![3, 4, 5, 6, 0, 8]];
    for (basis, over) in [(Basis::Edge, &edge), (Basis::Tile, &*cap)] {
        let d = Demand {
            layers: layers.clone(),
            frac: 0,
            basis,
        };
        for (l, values) in layers.iter().enumerate() {
            let dem: Vec<u32> = values.iter().map(|&v| v as u32).collect();
            assert_eq!(
                m.layer_use(&d, l),
                layer_use(over, l, &dem),
                "{basis:?} layer {l}"
            );
        }
    }
    // The two differ where an edge is narrower than its tile.
    let tile = Demand {
        layers: layers.clone(),
        frac: 0,
        basis: Basis::Tile,
    };
    let on_edges = Demand {
        layers,
        frac: 0,
        basis: Basis::Edge,
    };
    assert_ne!(m.use_of(&tile, 0, 2), m.use_of(&on_edges, 0, 2));
}

#[test]
fn a_coarse_model_merges_the_capacity_and_refuses_a_factor_of_zero() {
    let g = grid(4, 2, 10);
    let m = ResourceModel::summed(g, vec![1, 2, 3, 4, 5, 6, 7, 8], 8).unwrap();
    let c = m.coarsen(2, 2).unwrap();
    assert_eq!(c.grid().len(), 2);
    assert_eq!(c.length_sum(0), 1 + 2 + 5 + 6);
    assert_eq!(c.length_sum(1), 3 + 4 + 7 + 8);
    let e = m.coarsen(0, 1).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0022");
    assert!(e.message.contains("0 by 1"), "{}", e.message);
}

#[test]
fn the_digest_follows_the_content_of_the_model() {
    let (m, _) = model();
    let same = model().0;
    assert_eq!(m.inputs_digest(), same.inputs_digest());
    let other = model().0.with_usable_dbu(1.0);
    assert_ne!(m.inputs_digest(), other.inputs_digest());
    let nominal = model().0.with_nominal(vec![1; 6]).unwrap();
    assert_ne!(m.inputs_digest(), nominal.inputs_digest());
}
