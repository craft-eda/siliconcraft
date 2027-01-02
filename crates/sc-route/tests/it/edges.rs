//! The resource is the edge between two neighbouring GCells: capacity, demand and the
//! price of a step are per edge, counted from centre to centre.

use craft_core::geom::Rect;
use sc_route::grid::Leg;

use crate::common::{grid, pt};

/// The `(tile, length)` pieces a leg walks.
fn walked(g: &sc_route::grid::RouteGrid, leg: &Leg) -> Vec<(usize, i64)> {
    let mut out = Vec::new();
    g.walk(leg, |t, len| out.push((t, len)));
    out
}

#[test]
fn a_leg_puts_one_gcell_of_demand_on_every_edge_it_crosses() {
    // 6 GCells of 100 in one row. From the centre of GCell 1 to the centre of GCell 4: the
    // edges 1-2, 2-3 and 3-4, held by the tiles 2, 3 and 4.
    let g = grid(6, 1, 2, &[]);
    assert_eq!(
        walked(&g, &Leg::new(0, 0, 150, 450)),
        vec![(2, 100), (3, 100), (4, 100)]
    );
    // The same legs from pins anywhere inside the same two GCells snap to the same edges.
    assert_eq!(
        walked(&g, &Leg::new(0, 0, 101, 499)),
        walked(&g, &Leg::new(0, 0, 150, 450))
    );
    // Inside one GCell: no edge.
    assert_eq!(walked(&g, &Leg::new(0, 0, 110, 190)), vec![]);
    // A vertical layer in column 2 of a 2 by 4 grid.
    let v = grid(3, 4, 2, &[]);
    assert_eq!(
        walked(&v, &Leg::new(1, 2, 350, 50)),
        vec![(5, 100), (8, 100), (11, 100)]
    );
}

#[test]
fn the_capacity_of_an_edge_is_the_smaller_of_its_two_gcells() {
    // Layer 0 of a row of 6 GCells with GCell 3 blocked: every track of the GCell is cut.
    let blocked = vec![vec![Rect::new(pt(300, 0), pt(400, 100))]];
    let g = grid(6, 1, 2, &blocked);
    let c = g.cap();
    let ten = 10 * 256;
    let at = |l: usize, t: u32| c.tracks(l, t);
    // The first GCell of the row has no edge; the edges into and out of the blocked GCell
    // have no tracks; the others have all ten.
    assert_eq!(
        (0..6).map(|t| at(0, t)).collect::<Vec<_>>(),
        vec![0, ten, ten, 0, 0, ten]
    );
    // The vertical layer of a row of one GCell has no edge.
    assert_eq!(at(1, 0), 0);
}

#[test]
fn overflow_sits_on_the_edges_a_net_crosses_and_nowhere_else() {
    use sc_route::cost::LogisticCost;
    use sc_route::pattern::PatternDp;
    use sc_route::router::{PatternRouter, PlacedView, RouterParts, WINDOW};
    use sc_route::topology::SteinerTopology;
    use sc_route::{Negotiation, RouteGlobalKnobs, RouteMazeKnobs};
    use sc_steiner::SteinerKnobs;

    struct Nets(Vec<Vec<craft_core::geom::Point>>);
    impl PlacedView for Nets {
        fn net_count(&self) -> usize {
            self.0.len()
        }
        fn pins(&self, net: usize, out: &mut Vec<craft_core::geom::Point>) {
            out.clear();
            out.extend_from_slice(&self.0[net]);
        }
    }
    // One track per GCell on the horizontal layer (9 of 10 blocked).
    let blocked = vec![vec![Rect::new(pt(0, 10), pt(600, 100))]];
    let g = grid(6, 1, 2, &blocked);
    let mut r = PatternRouter::new(RouterParts {
        grid: g.clone(),
        cost: Box::new(LogisticCost::new(4.0, 1.0, 20)),
        topology: Box::new(SteinerTopology::new(SteinerKnobs::new(11, 0.45)).unwrap()),
        assign: Box::new(PatternDp),
        pin_layer: -1,
        z: true,
        window: WINDOW,
        schedule: sc_route::router::Schedule::default(),
        negotiation: Negotiation::from_knobs(
            &RouteGlobalKnobs::default(),
            &RouteMazeKnobs::default(),
            LogisticCost::new(4.0, 1.0, 20),
            20,
            crate::common::units(32),
        ),
    });
    // Two nets from near the left of GCell 1 to near the right of GCell 3: they cross the
    // edges 1-2 and 2-3 and put two wires on each, against one track.
    let view = Nets(vec![
        vec![pt(110, 50), pt(390, 50)],
        vec![pt(190, 50), pt(310, 50)],
    ]);
    r.estimate(&view, &craft_kernel::Job::new(None)).unwrap();
    let d: Vec<u32> = (0..6).map(|t| r.first_demand().get(0, t)).collect();
    assert_eq!(d, vec![0, 0, 200, 200, 0, 0]);
    let over: Vec<bool> = (0..6)
        .map(|t| (i64::from(d[t]) << 8) > g.cap().length(0, u32::try_from(t).unwrap()))
        .collect();
    assert_eq!(over, vec![false, false, true, true, false, false]);
}

#[test]
fn a_pattern_leg_and_a_maze_step_cost_the_same_on_an_edge_next_to_a_short_tile() {
    use sc_grid::capacity::{LayerInput, TrackLayer, TrackPattern};
    use sc_grid::{CapacityMap, TileGrid};
    use sc_route::cost::{LogisticCost, NthuCost};
    use sc_route::grid::{DemandMap, RouteGrid};
    use sc_route::maze::MazeUnits;
    use sc_route::pattern::DpCtx;

    // Tiles of 100, 100 and 50 along the horizontal layer: the last edge joins centres 75
    // apart and is held by the short tile.
    let area = Rect::new(pt(0, 0), pt(250, 100));
    let tiles = TileGrid::new(area, 100, 100).unwrap();
    let layer = |horizontal: bool| TrackLayer {
        horizontal,
        patterns: vec![TrackPattern {
            start: 5,
            count: if horizontal { 10 } else { 25 },
            step: 10,
            mask: None,
        }],
        bloat: 0,
    };
    let tracks = [layer(true), layer(false)];
    let empty = Vec::new();
    let inputs: Vec<LayerInput<'_>> = tracks
        .iter()
        .enumerate()
        .map(|(l, t)| LayerInput {
            id: craft_core::id::LayerId::new(u32::try_from(l).unwrap()),
            tracks: t,
            shapes: &empty,
            pads: &[],
        })
        .collect();
    let g = RouteGrid::new(&CapacityMap::build(&tiles, &inputs).unwrap()).unwrap();
    let cost = NthuCost::new(&LogisticCost::new(0.0, 1.0, 20), 1);
    let demand = DemandMap::new(g.layers(), g.tiles().len());
    let history = vec![0_u32; g.layers() * g.tiles().len()];
    let c = DpCtx {
        grid: &g,
        cost: &cost,
        demand: Some(&demand),
        history: Some(&history),
        pin_layer: -1,
        own: None,
        z: false,
    };
    let units = MazeUnits::new(&g, &cost);
    let unit = |t: usize| u64::from(c.unit(0, t));
    // The maze step from GCell 1 to GCell 2 is the centre distance times the edge unit.
    let (c1, c2) = (g.centre_x(1), g.centre_x(2));
    assert_eq!(c2 - c1, 75);
    let maze_step = ((c2 - c1).unsigned_abs() * unit(2)) >> units.shift();
    let leg = Leg::new(0, 0, c1, c2);
    assert_eq!(c.leg_cost(&leg) >> units.shift(), maze_step);
    // The demand of the same leg is the length of the holding GCell.
    assert_eq!(walked(&g, &leg), vec![(2, 50)]);
}
