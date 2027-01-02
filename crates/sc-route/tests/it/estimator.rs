//! The providers `pattern` and `global` of the congestion estimator interface: an update equals
//! a fresh estimate, at any thread count, and the provider refuses what it cannot route.

use craft_kernel::{Job, run_at};
use sc_grid::ResourceModel;
use sc_grid::congestion::{
    Basis, CongestionEstimator, CostClass, DemandView, DirtySet, LayerDetail, UpdateKind,
};
use sc_route::PatternEstimator;
use sc_route::grid::RouteGrid;

use crate::common::tile_cap;
use crate::router::{
    Nets, hotspot_blocked, hotspot_case, next, point, random_blocked, random_nets, router_parts,
};

/// The model of the tight 12 by 12 grid, the grid the router plans on (the edge capacity of
/// the model) and random nets.
fn case(seed: u64, nets: usize) -> (ResourceModel, RouteGrid, Nets, u64) {
    let res = ResourceModel::new(tile_cap(12, 12, 3, &random_blocked()));
    let g = RouteGrid::from_model(&res).unwrap();
    let (view, s) = random_nets(seed, nets);
    (res, g, view, s)
}

/// The same for the 16 by 16 grid of four layers whose middle is congested, so the maze has
/// nets to route.
fn hot_case(seed: u64, nets: usize) -> (ResourceModel, RouteGrid, Nets, u64) {
    let res = ResourceModel::new(tile_cap(16, 16, 4, &hotspot_blocked()));
    let g = RouteGrid::from_model(&res).unwrap();
    let (_, view) = hotspot_case(seed, nets);
    (res, g, view, 99)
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
fn fresh(res: &ResourceModel, g: &RouteGrid, view: &Nets, global: bool) -> PatternEstimator {
    let mut e = provider(g, global);
    e.update(view, DirtySet::All, res, &Job::new(None)).unwrap();
    e
}

/// What a run leaves: the digest and demand of the live provider and of a fresh one, and the
/// maze nets of the live one.
struct Run {
    live: [u8; 32],
    fresh: [u8; 32],
    same_demand: bool,
    maze: usize,
}

/// Builds on a placement, applies `rounds` rounds of changes with the dirty nets given to the
/// update, and compares with a fresh provider on the final placement. A round moves pins, adds
/// or takes away a pin of a net, and now and then leaves a net with one pin. With `drop_one`
/// the last dirty net of every round is not reported.
fn run(global: bool, nets: usize, rounds: usize, drop_one: bool) -> Run {
    let (res, g, mut view, mut s) = if global {
        hot_case(13, nets)
    } else {
        case(23, nets)
    };
    let side = if global { 1600 } else { 1200 };
    let job = Job::new(None);
    let mut live = provider(&g, global);
    live.update(&view, DirtySet::All, &res, &job).unwrap();
    for _ in 0..rounds {
        let mut dirty = Vec::new();
        for _ in 0..1 + next(&mut s) % 8 {
            let net = usize::try_from(next(&mut s)).unwrap() % nets;
            let pins = &mut view.0[net];
            match next(&mut s) % 5 {
                0 => pins.push(point(&mut s, side)),
                1 if pins.len() > 2 => {
                    pins.pop();
                }
                2 => pins.truncate(1),
                _ => {
                    let k = usize::try_from(next(&mut s)).unwrap() % pins.len();
                    pins[k] = point(&mut s, side);
                }
            }
            dirty.push(u32::try_from(net).unwrap());
        }
        dirty.sort_unstable();
        dirty.dedup();
        if drop_one {
            dirty.pop();
        }
        live.update(&view, DirtySet::Nets(&dirty), &res, &job)
            .unwrap();
    }
    let f = fresh(&res, &g, &view, global);
    Run {
        live: live.state_digest(),
        fresh: f.state_digest(),
        same_demand: values(live.demand()) == values(f.demand()),
        maze: live.router().maze_nets().len(),
    }
}

#[test]
fn the_pattern_provider_after_updates_equals_a_fresh_one() {
    let r = run(false, 200, 6, false);
    assert_eq!(r.live, r.fresh);
    assert!(r.same_demand);
}

#[test]
fn a_dropped_dirty_net_makes_the_update_differ_from_a_fresh_estimate() {
    // Every round drops its last dirty net: the state is no longer the fresh one.
    let r = run(false, 200, 6, true);
    assert_ne!(r.live, r.fresh);
}

#[test]
fn the_global_provider_after_updates_equals_a_fresh_one_with_the_maze_at_work() {
    let r = run(true, 150, 3, false);
    assert!(r.maze > 0, "the case must send nets to the maze");
    assert_eq!(r.live, r.fresh);
    assert!(r.same_demand);
    assert_eq!(
        provider(&case(1, 4).1, true).meta().update,
        UpdateKind::ExactIncremental
    );
}

#[test]
fn the_digests_are_the_same_at_one_eight_and_sixteen_threads() {
    for global in [false, true] {
        let d: Vec<_> = [1, 8, 16]
            .into_iter()
            .map(|t| {
                let r = run_at(t, || run(global, 150, 4, false)).unwrap();
                (r.live, r.fresh, r.same_demand)
            })
            .collect();
        assert!(d.iter().all(|x| x.0 == x.1 && x.2));
        assert_eq!(d[0], d[1]);
        assert_eq!(d[0], d[2]);
    }
}

#[test]
fn nets_added_and_taken_away_come_through_all_and_equal_a_fresh_provider() {
    let (res, g, mut view, mut s) = case(5, 80);
    let job = Job::new(None);
    for global in [false, true] {
        let mut e = provider(&g, global);
        e.update(&view, DirtySet::All, &res, &job).unwrap();
        // Fewer nets, then more.
        let keep = view.0.len() - 17;
        view.0.truncate(keep);
        e.update(&view, DirtySet::All, &res, &job).unwrap();
        assert_eq!(
            e.state_digest(),
            fresh(&res, &g, &view, global).state_digest()
        );
        for _ in 0..30 {
            let pins = (0..3).map(|_| point(&mut s, 1200)).collect();
            view.0.push(pins);
        }
        e.update(&view, DirtySet::All, &res, &job).unwrap();
        assert_eq!(
            e.state_digest(),
            fresh(&res, &g, &view, global).state_digest()
        );
        view.0.truncate(80);
    }
}

#[test]
fn dirty_nets_for_a_view_with_another_net_count_are_refused_with_a_code_of_their_own() {
    let (res, g, mut view, _) = case(2, 30);
    let job = Job::new(None);
    let mut e = provider(&g, false);
    e.update(&view, DirtySet::All, &res, &job).unwrap();
    view.0.pop();
    let err = e
        .update(&view, DirtySet::Nets(&[0]), &res, &job)
        .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0049");
    assert!(
        err.message.contains("has 30 nets and the view has 29"),
        "{}",
        err.message
    );
}

#[test]
fn the_providers_state_what_they_are() {
    let g = case(1, 4).1;
    let (p, q) = (provider(&g, false).meta(), provider(&g, true).meta());
    assert_eq!((p.id, q.id), ("pattern", "global"));
    assert_eq!(
        (p.layers, q.layers),
        (LayerDetail::PerLayer, LayerDetail::PerLayer)
    );
    assert_eq!((p.cost, q.cost), (CostClass::InLoop, CostClass::SignOff));
    assert_eq!(p.phase, "congestion.estimate.pattern");
    assert_eq!(q.phase, "congestion.estimate.global");
}

#[test]
fn a_model_of_another_grid_is_refused() {
    let (_, g, view, _) = case(1, 4);
    let other = ResourceModel::new(tile_cap(6, 6, 3, &[vec![], vec![], vec![]]));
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
fn a_model_with_the_same_shape_and_another_reserve_is_refused() {
    let (res, g, view, _) = case(1, 4);
    let mut cap = tile_cap(12, 12, 3, &random_blocked());
    cap.derate_uniform(0, sc_grid::capacity::RATIO_ONE / 2);
    let other = ResourceModel::new(cap);
    let mut e = provider(&g, false);
    let err = e
        .update(&view, DirtySet::All, &other, &Job::new(None))
        .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0047");
    assert!(err.message.contains("another reserve"), "{}", err.message);
    // The model the router was built from is the same capacity, shared.
    e.update(&view, DirtySet::All, &res, &Job::new(None))
        .unwrap();
    // A model built apart with the same content is the same capacity too.
    let same = ResourceModel::new(tile_cap(12, 12, 3, &random_blocked()));
    e.update(&view, DirtySet::All, &same, &Job::new(None))
        .unwrap();
}

#[test]
fn the_use_of_the_model_over_the_demand_of_the_provider_is_the_use_of_each_layer() {
    // The router plans on the edge capacity of the model, so the model's use of its demand is
    // the use `route.estimate` reports per layer (RTE0046): the same map, the same division.
    let (res, g, view, _) = case(5, 300);
    let e = fresh(&res, &g, &view, false);
    let d = e.demand();
    assert_eq!(d.basis(), Basis::Edge);
    for l in 0..3 {
        let from_router = sc_grid::capacity::layer_use(
            g.cap(),
            l,
            &(0..144)
                .map(|t| e.router().demand().get(l, t))
                .collect::<Vec<_>>(),
        );
        let from_model = res.layer_use(d, l);
        assert_eq!(from_model, from_router);
        assert!(from_model.tiles > 0 && from_model.peak > 0.0);
    }
    // And the tile-capacity division would give another number: the capacities differ.
    assert_ne!(res.edge().unwrap().lengths(), res.tile().unwrap().lengths());
}

#[test]
fn the_demand_view_lends_the_values_of_the_router() {
    let (res, g, view, _) = case(5, 60);
    let e = fresh(&res, &g, &view, false);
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
}
