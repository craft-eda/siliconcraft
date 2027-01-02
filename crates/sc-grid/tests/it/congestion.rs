//! The estimator interface: the provider `rudy`, the dirty set, what a consumer needs and the
//! doubled pins of a view.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    reason = "tests"
)]

use craft_core::geom::{Point, Rect};
use craft_kernel::{Job, run_at};
use sc_grid::TileGrid;
use sc_grid::congestion::{
    CongestionEstimator, CostClass, DirtySet, EstimatorMeta, LayerDetail, Need, PlacedView, Point2,
    UpdateKind, admits,
};
use sc_grid::resource::ResourceModel;
use sc_grid::rudy::{DEMAND_FRAC_BITS, NetBox, RudyEstimator, rudy_boxes};

/// Nets as pin lists in doubled coordinates; `pins` gives them halved and rounded down.
struct Nets(Vec<Vec<Point2>>);

impl PlacedView for Nets {
    fn net_count(&self) -> usize {
        self.0.len()
    }
    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        out.clear();
        out.extend(self.0[net].iter().map(|q| Point {
            x: q[0].div_euclid(2) as i32,
            y: q[1].div_euclid(2) as i32,
        }));
    }
    fn pins_doubled(&self, net: usize, out: &mut Vec<Point2>) {
        out.clear();
        out.extend_from_slice(&self.0[net]);
    }
}

/// Nets in whole DBU with the default `pins_doubled`.
struct Whole(Vec<Vec<Point>>);

impl PlacedView for Whole {
    fn net_count(&self) -> usize {
        self.0.len()
    }
    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        out.clear();
        out.extend_from_slice(&self.0[net]);
    }
}

fn grid(w: i32, h: i32, tile: i32) -> TileGrid {
    TileGrid::new(
        Rect::new(Point { x: 0, y: 0 }, Point { x: w, y: h }),
        tile,
        tile,
    )
    .unwrap()
}

fn model(g: &TileGrid) -> ResourceModel {
    ResourceModel::summed(g.clone(), vec![1000; g.len()], 8).unwrap()
}

#[test]
fn the_default_doubled_pins_are_the_pins_times_two_and_a_view_can_give_a_half_unit() {
    let w = Whole(vec![vec![Point { x: 3, y: 5 }, Point { x: 7, y: -2 }]]);
    let mut out = Vec::new();
    w.pins_doubled(0, &mut out);
    assert_eq!(out, vec![[6, 10], [14, -4]]);
    // A pin on a half unit: the doubled value is exact and the plain pin rounds down.
    let h = Nets(vec![vec![[7, 11], [14, -3]]]);
    h.pins_doubled(0, &mut out);
    assert_eq!(out, vec![[7, 11], [14, -3]]);
    let mut p = Vec::new();
    h.pins(0, &mut p);
    assert_eq!(p, vec![Point { x: 3, y: 5 }, Point { x: 7, y: -2 }]);
}

#[test]
fn the_rudy_provider_gives_the_map_of_the_boxes_of_the_doubled_pins() {
    let g = grid(30, 20, 10);
    // Net 0 spans (5, 5) to (15, 15); net 1 has one pin, no wire; net 2 has a half unit.
    let view = Nets(vec![
        vec![[10, 10], [30, 30]],
        vec![[4, 4]],
        vec![[1, 1], [41, 1]],
    ]);
    let mut e = RudyEstimator::new();
    let c = e
        .update(&view, DirtySet::All, &model(&g), &Job::new(None))
        .unwrap();
    assert_eq!(c.nets, vec![0, 1, 2]);
    let want = rudy_boxes(
        &g,
        &[
            Some(NetBox {
                lo2: [10, 10],
                hi2: [30, 30],
            }),
            None,
            Some(NetBox {
                lo2: [1, 1],
                hi2: [41, 1],
            }),
        ],
    )
    .unwrap();
    let d = e.demand();
    assert_eq!(
        (d.layers(), d.tiles(), d.frac_bits()),
        (1, 6, DEMAND_FRAC_BITS)
    );
    assert_eq!(d.detail(), LayerDetail::Summed);
    for t in 0..6_u32 {
        assert_eq!(d.get(0, t), u64::try_from(want.demand[t as usize]).unwrap());
    }
    assert_eq!(
        &*d.slice(0),
        &want.demand.iter().map(|&v| v as u64).collect::<Vec<_>>()[..]
    );
    let m = e.meta();
    assert_eq!(
        (m.id, m.update, m.cost),
        ("rudy", UpdateKind::Rebuild, CostClass::InLoop)
    );
}

#[test]
fn the_rudy_provider_rebuilds_whatever_the_dirty_set_says() {
    let g = grid(30, 20, 10);
    let mut view = Nets(vec![vec![[10, 10], [30, 30]], vec![[0, 0], [20, 20]]]);
    let (res, job) = (model(&g), Job::new(None));
    let mut e = RudyEstimator::new();
    e.update(&view, DirtySet::All, &res, &job).unwrap();
    view.0[1] = vec![[40, 0], [58, 38]];
    // Net 0 is the only net named, and the map is the fresh one of both nets.
    let c = e.update(&view, DirtySet::Nets(&[0]), &res, &job).unwrap();
    assert_eq!(c.nets, vec![0]);
    let mut f = RudyEstimator::new();
    f.update(&view, DirtySet::All, &res, &job).unwrap();
    assert_eq!(e.state_digest(), f.state_digest());
}

#[test]
fn the_rudy_provider_is_the_same_at_one_eight_and_sixteen_threads() {
    let g = grid(2000, 2000, 50);
    let mut s = 1_u64;
    let mut next = move || {
        s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (s >> 33) as i64
    };
    let nets: Vec<Vec<Point2>> = (0..5000)
        .map(|_| {
            (0..2 + next() % 3)
                .map(|_| [next() % 4000, next() % 4000])
                .collect()
        })
        .collect();
    let view = Nets(nets);
    let res = model(&g);
    let digests: Vec<_> = [1, 8, 16]
        .into_iter()
        .map(|t| {
            run_at(t, || {
                let mut e = RudyEstimator::new();
                e.update(&view, DirtySet::All, &res, &Job::new(None))
                    .unwrap();
                e.state_digest()
            })
            .unwrap()
        })
        .collect();
    assert_eq!(digests[0], digests[1]);
    assert_eq!(digests[0], digests[2]);
}

#[test]
fn a_pin_outside_the_grid_is_a_code_with_the_net() {
    let g = grid(30, 20, 10);
    let view = Nets(vec![vec![[0, 0], [10, 10]], vec![[0, 0], [100, 10]]]);
    let e = RudyEstimator::new()
        .update(&view, DirtySet::All, &model(&g), &Job::new(None))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0023");
    assert!(
        e.message
            .starts_with("1 net with a pin outside the tile grid; first: net 1;"),
        "{}",
        e.message
    );
}

#[test]
fn a_consumer_is_refused_a_provider_that_gives_less_or_costs_more() {
    let meta = |layers, cost| EstimatorMeta {
        id: "stub",
        layers,
        update: UpdateKind::Rebuild,
        cost,
        phase: "congestion.estimate.rudy",
    };
    let per_layer = Need {
        layers: LayerDetail::PerLayer,
        max_cost: CostClass::PerStep,
    };
    assert!(admits(
        &meta(LayerDetail::PerLayer, CostClass::InLoop),
        &per_layer
    ));
    assert!(admits(
        &meta(LayerDetail::PerLayer, CostClass::PerStep),
        &per_layer
    ));
    // A summed map where layers are read, and a sign-off cost where a step is allowed.
    assert!(!admits(
        &meta(LayerDetail::Summed, CostClass::InLoop),
        &per_layer
    ));
    assert!(!admits(
        &meta(LayerDetail::PerLayer, CostClass::SignOff),
        &per_layer
    ));
}

#[test]
fn a_summed_need_is_met_by_a_per_layer_provider_by_summing_its_layers() {
    let meta = |layers, cost| EstimatorMeta {
        id: "stub",
        layers,
        update: UpdateKind::Rebuild,
        cost,
        phase: "congestion.estimate.pattern",
    };
    let summed = Need {
        layers: LayerDetail::Summed,
        max_cost: CostClass::InLoop,
    };
    assert!(admits(
        &meta(LayerDetail::Summed, CostClass::InLoop),
        &summed
    ));
    assert!(admits(
        &meta(LayerDetail::PerLayer, CostClass::InLoop),
        &summed
    ));
    // The cost still decides.
    assert!(!admits(
        &meta(LayerDetail::PerLayer, CostClass::PerStep),
        &summed
    ));
}

#[test]
fn the_dirty_set_names_nets() {
    assert!(DirtySet::All.contains(7));
    assert!(DirtySet::Nets(&[1, 4, 9]).contains(4));
    assert!(!DirtySet::Nets(&[1, 4, 9]).contains(5));
}
