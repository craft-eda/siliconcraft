//! Zero capacity from an obstruction: a GCell and layer with no track costs more than any
//! detour through free ones, in the pattern route, the maze and the whole router, and a pin
//! inside such a region still connects.

use craft_core::geom::Rect;
use craft_kernel::{Job, run_at};
use sc_route::cost::{CostModel, LogisticCost, NthuCost, RefineCost, UNIT};
use sc_route::grid::{DemandMap, RouteGrid};
use sc_route::maze::{MazeBox, MazeUnits, MazeWork, route_net};
use sc_route::pattern::{
    DpCtx, EdgeRec, GridRun, LayerAssign, PatternDp, Scratch, Z_VHV, route_cost,
};
use sc_route::router::{PatternRouter, WINDOW};

use crate::common::{Owned, ctx, grid, pt};
use crate::router::{Nets, negotiation, router_neg};

fn route(c: &DpCtx<'_>, net: &Owned) -> (u64, Vec<EdgeRec>) {
    let mut out = Vec::new();
    let cost = PatternDp.assign(c, &net.tree(), &mut Scratch::default(), &mut out);
    (cost, out)
}

#[test]
fn a_gcell_with_no_capacity_costs_more_than_a_detour_through_free_ones() {
    // Layer 0 (horizontal) has no track in rows 0 and 3, so both L shapes from (0, 0) to
    // (2, 3) run along such a row. A via costs 5000 DBU and the Z through row 1 has two more
    // vias than an L, which is far more than a crossing at the cost of a full edge (3 times a
    // free one at the start): only a cost far above that sends the route round.
    let blocked = vec![vec![
        Rect::new(pt(0, 0), pt(300, 100)),
        Rect::new(pt(0, 300), pt(300, 400)),
    ]];
    let g = grid(3, 4, 2, &blocked);
    let cost = LogisticCost::new(4.0, 8.0, 5000);
    let net = Owned::new(&g, vec![pt(50, 50), pt(250, 350)], vec![[0, 1]], 2);
    let c = ctx(&g, &cost, -1, true);
    let (total, recs) = route(&c, &net);
    assert_eq!(recs.len(), 1);
    assert_eq!((recs[0].kind, recs[0].bend), (Z_VHV, 1), "{recs:?}");
    assert_eq!(route_cost(&c, &net.tree(), &recs), total);
    assert_eq!(route(&c, &net), (total, recs));
}

#[test]
fn a_pin_in_a_gcell_with_no_capacity_on_any_layer_still_connects() {
    let blocked = vec![
        vec![Rect::new(pt(0, 0), pt(100, 100))],
        vec![Rect::new(pt(0, 0), pt(100, 100))],
    ];
    let g = grid(3, 3, 2, &blocked);
    let free = grid(3, 3, 2, &[]);
    let cost = LogisticCost::new(4.0, 8.0, 10);
    let net = Owned::new(&g, vec![pt(50, 50), pt(250, 250)], vec![[0, 1]], 2);
    let (total, recs) = route(&ctx(&g, &cost, -1, true), &net);
    let (base, _) = route(&ctx(&free, &cost, -1, true), &net);
    assert_eq!(recs.len(), 1);
    assert!(total > base && total < u64::MAX / 4, "{total} {base}");
}

#[test]
fn the_cost_of_no_capacity_is_the_largest_multiplier_and_held_there() {
    let c = LogisticCost::new(4.0, 1.0, 7);
    // No track, with and without demand: the same, and above every multiplier with a track.
    let blocked = c.wire_unit(0, 0, 100, 0, 0);
    assert_eq!(blocked, c.max_unit());
    assert_eq!(c.wire_unit(0, 0, 100, 5000, 0), blocked);
    assert!(blocked > c.wire_unit(0, 1, 100, 100_000, 0));
    assert!(blocked > 1000 * UNIT);
    assert_eq!(c.max_step(100), u64::from(blocked) * 100);
    // The negotiated cost holds it as well.
    let n = NthuCost::new(&c, 3);
    assert_eq!(n.wire_unit(0, 0, 100, 0, 0), n.max_unit());
    // And the cost of the refinement stage, above an edge that one more wire overflows.
    let r = RefineCost::new(&c);
    assert_eq!(r.wire_unit(0, 0, 100, 0, 0), r.max_unit());
    assert!(r.wire_unit(0, 0, 100, 0, 0) > r.wire_unit(0, 1, 100, 100_000, 0));
}

#[test]
fn the_maze_goes_round_a_wall_with_no_capacity_instead_of_through_it() {
    // Layers 0 to 3 have no track in columns 0 to 14 of rows 4 to 6; layer 4 (horizontal) is
    // free but cannot go up. Two pins in column 3 on the two sides: the route leaves the wall
    // at its end, since a crossing costs more than the detour.
    let wall = Rect::new(pt(0, 400), pt(1500, 700));
    let blocked: Vec<Vec<Rect>> = (0..4).map(|_| vec![wall]).collect();
    let g = grid(30, 12, 5, &blocked);
    let cost = NthuCost::new(&LogisticCost::new(0.0, 1.0, 20), 1);
    let demand = DemandMap::new(g.layers(), g.tiles().len());
    let history = vec![0; g.layers() * g.tiles().len()];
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
    let pins = [(3, 1), (3, 9)];
    let bx = MazeBox::around(&pins, 20, &g);
    let (mut runs, mut vias): (Vec<GridRun>, Vec<_>) = (Vec::new(), Vec::new());
    route_net(
        &c,
        &units,
        (bx, u16::MAX),
        &pins,
        &mut MazeWork::default(),
        &mut runs,
        &mut vias,
    );
    assert!(runs.len() > 1, "{runs:?}");
    for r in &runs {
        let vertical = r.layer % 2 == 1;
        let in_wall = vertical && r.line <= 14 && r.lo <= 6 && r.hi >= 4;
        assert!(!in_wall, "{r:?} crosses the wall");
    }
}

fn wall_case() -> (RouteGrid, Nets) {
    let wall = Rect::new(pt(0, 400), pt(1500, 700));
    let blocked: Vec<Vec<Rect>> = (0..4).map(|_| vec![wall]).collect();
    let g = grid(30, 12, 5, &blocked);
    let view = Nets::of(vec![
        vec![pt(350, 150), pt(350, 950)],
        vec![pt(550, 150), pt(550, 950)],
        vec![pt(150, 250), pt(250, 1050)],
    ]);
    (g, view)
}

/// The demand on layers 0 to 3 in the wall, in DBU, and the state of the router.
fn routed_wall(g: &RouteGrid, view: &Nets) -> (u64, PatternRouter) {
    let mut r = router_neg(g, WINDOW, negotiation());
    r.route(view, &Job::new(None)).unwrap();
    let mut in_wall = 0_u64;
    for l in 0..4 {
        for (t, d) in r.demand().layer(l).into_iter().enumerate() {
            if g.cap().length(l, u32::try_from(t).unwrap()) == 0 {
                in_wall += u64::from(d);
            }
        }
    }
    (in_wall, r)
}

#[test]
fn nets_across_a_wall_leave_it_and_the_result_is_the_same_at_any_thread_count() {
    let (g, view) = wall_case();
    let states: Vec<_> = [1, 2, 8]
        .into_iter()
        .map(|t| {
            run_at(t, || {
                let (w, r) = routed_wall(&g, &view);
                (w, r.state())
            })
            .unwrap()
        })
        .collect();
    assert_eq!(states[0].0, 0, "wire in the wall");
    assert_eq!(states[0], states[1]);
    assert_eq!(states[0], states[2]);
}

/// A wall on layers 0 to 3 in columns 0 to 49 of rows 8 to 11 of a 60 by 20 grid (layer 4
/// is horizontal and cannot cross it), and nets from row 1 to row 18 in columns 5 and 7, far
/// from its end: the way round lies 43 columns beyond their pins.
fn long_wall_case() -> (RouteGrid, Nets) {
    let wall = Rect::new(pt(0, 800), pt(5000, 1200));
    let blocked: Vec<Vec<Rect>> = (0..4).map(|_| vec![wall]).collect();
    let g = grid(60, 20, 5, &blocked);
    let view = Nets::of(vec![
        vec![pt(550, 150), pt(550, 1850)],
        vec![pt(750, 150), pt(750, 1850)],
    ]);
    (g, view)
}

#[test]
fn a_net_across_a_wall_wider_than_the_largest_margin_goes_round_it_at_any_thread_count() {
    // The largest margin, 4 GCells, holds no way round the wall: only a box that covers the
    // wall the route crossed does.
    let (g, view) = long_wall_case();
    let mut neg = negotiation();
    neg.margin_max = 4;
    let states: Vec<_> = [1, 2, 8]
        .into_iter()
        .map(|t| {
            run_at(t, || {
                let mut r = router_neg(&g, WINDOW, neg.clone());
                r.route(&view, &Job::new(None)).unwrap();
                let mut in_wall = 0_u64;
                for l in 0..4 {
                    for (t, d) in r.demand().layer(l).into_iter().enumerate() {
                        if g.cap().length(l, u32::try_from(t).unwrap()) == 0 {
                            in_wall += u64::from(d);
                        }
                    }
                }
                (
                    in_wall,
                    r.negotiation().unwrap().kept().overflowed,
                    r.state(),
                )
            })
            .unwrap()
        })
        .collect();
    assert_eq!(states[0].0, 0, "wire in the wall");
    assert_eq!(states[0].1, 0, "overflow left");
    assert_eq!(states[0], states[1]);
    assert_eq!(states[0], states[2]);
}
