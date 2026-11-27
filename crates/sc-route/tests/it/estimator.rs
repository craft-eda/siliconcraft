//! The providers `pattern` and `global` of the congestion estimator interface: an update equals
//! a fresh estimate, at any thread count, and the provider refuses what it cannot route.

use sc_core::geom::Point;
use sc_grid::ResourceModel;
use sc_grid::congestion::{
    CongestionEstimator, CostClass, DemandView, DirtySet, LayerDetail, UpdateKind,
};
use sc_kernel::{Job, run_at};
use sc_route::PatternEstimator;
use sc_route::grid::RouteGrid;

use crate::common::pt;
use crate::router::{Nets, next, point, random_case, router_parts};

fn model(g: &RouteGrid) -> ResourceModel {
    ResourceModel::new(g.cap().clone())
}

fn provider(g: &RouteGrid, global: bool) -> PatternEstimator {
    if global {
        PatternEstimator::global(router_parts(g, 512))
    } else {
        PatternEstimator::pattern(router_parts(g, 512))
    }
}

/// The demand of every layer and tile, read through the trait.
fn values(d: &dyn DemandView) -> Vec<u64> {
    (0..d.layers())
        .flat_map(|l| d.slice(l).into_owned())
        .collect()
}

/// A fresh provider on `view`.
fn fresh(g: &RouteGrid, view: &Nets, global: bool) -> PatternEstimator {
    let mut e = provider(g, global);
    e.update(view, DirtySet::All, &model(g), &Job::new(None))
        .unwrap();
    e
}

/// Builds on a placement, applies `moves` rounds of moves with the dirty nets given to the
/// update, and returns the digest and demand of the live provider and of a fresh one.
fn run(global: bool, nets: usize, moves: usize, drop_one: bool) -> ([u8; 32], [u8; 32], bool) {
    let (g, mut view, mut s) = random_case(23, nets);
    let res = model(&g);
    let job = Job::new(None);
    let mut live = provider(&g, global);
    live.update(&view, DirtySet::All, &res, &job).unwrap();
    for _ in 0..moves {
        let mut dirty = Vec::new();
        for _ in 0..1 + next(&mut s) % 8 {
            let net = usize::try_from(next(&mut s)).unwrap() % nets;
            let k = usize::try_from(next(&mut s)).unwrap() % view.0[net].len();
            view.0[net][k] = point(&mut s, 1200);
            dirty.push(u32::try_from(net).unwrap());
        }
        dirty.sort_unstable();
        dirty.dedup();
        if drop_one {
            // The mutation: one moved net is not reported.
            dirty.pop();
        }
        live.update(&view, DirtySet::Nets(&dirty), &res, &job)
            .unwrap();
    }
    let f = fresh(&g, &view, global);
    let same_demand = values(live.demand()) == values(f.demand());
    (live.state_digest(), f.state_digest(), same_demand)
}

#[test]
fn the_pattern_provider_after_updates_equals_a_fresh_one() {
    let (live, fresh, demand) = run(false, 200, 6, false);
    assert_eq!(live, fresh);
    assert!(demand);
}

#[test]
fn a_dropped_dirty_net_makes_the_update_differ_from_a_fresh_estimate() {
    // Every round drops its last dirty net: the state is no longer the fresh one.
    let (live, fresh, _) = run(false, 200, 6, true);
    assert_ne!(live, fresh);
}

#[test]
fn the_global_provider_after_updates_equals_a_fresh_one() {
    // Open point 4: `Mode::Full` after a dirty update is a fresh `Mode::Full`, so `global`
    // declares an exact incremental update.
    let (live, fresh, demand) = run(true, 120, 3, false);
    assert_eq!(live, fresh);
    assert!(demand);
    assert_eq!(
        provider(&random_case(1, 4).0, true).meta().update,
        UpdateKind::ExactIncremental
    );
}

#[test]
fn the_digests_are_the_same_at_one_eight_and_sixteen_threads() {
    for global in [false, true] {
        let d: Vec<_> = [1, 8, 16]
            .into_iter()
            .map(|t| run_at(t, || run(global, 150, 4, false)).unwrap())
            .collect();
        assert!(d.iter().all(|x| x.0 == x.1 && x.2));
        assert_eq!(d[0], d[1]);
        assert_eq!(d[0], d[2]);
    }
}

#[test]
fn the_providers_state_what_they_are() {
    let g = random_case(1, 4).0;
    let (p, q) = (provider(&g, false).meta(), provider(&g, true).meta());
    assert_eq!((p.id, q.id), ("pattern", "global"));
    assert_eq!(
        (p.layers, q.layers),
        (LayerDetail::PerLayer, LayerDetail::PerLayer)
    );
    assert_eq!((p.cost, q.cost), (CostClass::InLoop, CostClass::SignOff));
    assert_eq!(p.phase(), "congestion.estimate.pattern");
    assert_eq!(q.phase(), "congestion.estimate.global");
}

#[test]
fn a_model_of_another_grid_is_refused() {
    let (g, view, _) = random_case(1, 4);
    let other = ResourceModel::new(
        crate::common::grid(6, 6, 3, &[vec![], vec![], vec![]])
            .cap()
            .clone(),
    );
    let mut e = provider(&g, false);
    let err = e
        .update(&view, DirtySet::All, &other, &Job::new(None))
        .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0047");
    assert!(
        err.message.contains("3 layers on 12 by 12 tiles"),
        "{}",
        err.message
    );
}

#[test]
fn the_demand_view_lends_the_values_of_the_router() {
    let (g, view, _) = random_case(5, 60);
    let e = fresh(&g, &view, false);
    let d = e.demand();
    assert_eq!((d.layers(), d.tiles(), d.frac_bits()), (3, 144, 0));
    assert_eq!(d.detail(), LayerDetail::PerLayer);
    for l in 0..3 {
        let s = d.slice(l);
        for t in 0..144_u32 {
            assert_eq!(s[t as usize], d.get(l, t));
            assert_eq!(
                s[t as usize],
                u64::from(e.router().demand().get(l, t as usize))
            );
        }
    }
    // A provider that has estimated nothing has no demand.
    let none = provider(&g, false);
    assert_eq!(none.demand().layers(), 3);
    let _: Point = pt(0, 0);
}
