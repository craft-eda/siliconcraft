//! The `instantgr` engine through the router: on a host with a GPU and a build with the
//! kernels every net is routed and connected; anywhere else the engine is the error
//! `RTE0053` and nothing else runs in its place.

use craft_api::live::Live;
use craft_kernel::Job;
use sc_route::grid::RouteGrid;
use sc_route::maze::for_wire_demand;
use sc_route::nthu::Engine;
use sc_route::router::{PatternRouter, WINDOW};
use sc_route::{Negotiation, RouteGlobalKnobs, RouteMazeKnobs, Stage};

use crate::common::{grid, pt, units};
use crate::maze::connects;
use crate::router::{Nets, random_case, router_parts};

#[test]
fn the_instantgr_engine_routes_every_net_on_a_gpu_and_is_an_error_without_one() {
    let (g, view, _) = random_case(5, 200);
    let mut parts = router_parts(&g, WINDOW);
    parts.pin_layer = 0;
    parts.negotiation = Negotiation::from_knobs(
        &RouteGlobalKnobs {
            engine: "instantgr".into(),
            ..RouteGlobalKnobs::default()
        },
        &RouteMazeKnobs::default(),
        sc_route::cost::LogisticCost::new(4.0, 1.0, 20),
        20,
        units(32),
    );
    let mut r = PatternRouter::new(parts);
    let job = Job::new(None);
    r.estimate(&view, &job).unwrap();
    assert!(
        !r.ripped().is_empty(),
        "the case has no net for a second pass"
    );
    let before = r.state();
    let run = r.route_stages(
        &job,
        &Live::none(),
        Stage::Main,
        Stage::Refine,
        &mut |_, _| {},
    );
    let report = match run {
        Ok(report) => report,
        Err(d) => {
            // No GPU, or a build without `SC_NVCC`: this error, and the estimate untouched.
            assert_eq!(d.code().as_str(), "RTE0053", "{}", d.message);
            assert_eq!(r.state(), before);
            return;
        }
    };
    assert_eq!(report.engine, Engine::Instantgr);
    let mut demand = vec![0_u64; g.layers() * g.tiles().len()];
    let (mut runs, mut vias, mut pins) = (Vec::new(), Vec::new(), Vec::new());
    for net in 0..view.0.len() {
        r.wires(net, &mut runs, &mut vias);
        r.pin_cells(net, &mut pins);
        pins.sort_unstable();
        pins.dedup();
        if pins.len() > 1 {
            assert!(connects(&g, &runs, &vias, &pins), "net {net}");
        }
        for_wire_demand(&g, &runs, |l, t, len| {
            demand[l * g.tiles().len() + t] += u64::try_from(len).unwrap();
        });
    }
    // The demand of the router is that of the stored wires.
    for l in 0..g.layers() {
        for t in 0..g.tiles().len() {
            assert_eq!(
                u64::from(r.demand().get(l, t)),
                demand[l * g.tiles().len() + t]
            );
        }
    }
    // A second run gives the same routes.
    let first = r.state();
    r.route_stages(
        &job,
        &Live::none(),
        Stage::Main,
        Stage::Refine,
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(r.state().maze, first.maze);
    // The engine reads the trees only: after the first pass alone it gives the same routes.
    r.estimate_first(&view, &job).unwrap();
    r.route_stages(
        &job,
        &Live::none(),
        Stage::Main,
        Stage::Refine,
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(r.state().maze, first.maze);
    // A whole run of the router does the same and spends no second pass of the estimate.
    r.route(&view, &job).unwrap();
    assert_eq!(r.state().maze, first.maze);
    assert_eq!(r.ripped(), &[0_u32; 0]);
}

/// The engine on `view` with or without its second stage: the overflow of the router, the
/// most overflow of an edge and the routes; `None` without a GPU. Every net is connected.
fn overflow_and_routes(
    g: &RouteGrid,
    view: &Nets,
    detours: bool,
) -> Option<(i128, i64, sc_route::router::State)> {
    let mut parts = router_parts(g, WINDOW);
    parts.pin_layer = 0;
    parts.negotiation = Negotiation::from_knobs(
        &RouteGlobalKnobs {
            engine: "instantgr".into(),
            instantgr_detours: detours,
            ..RouteGlobalKnobs::default()
        },
        &RouteMazeKnobs::default(),
        sc_route::cost::LogisticCost::new(4.0, 1.0, 20),
        20,
        units(32),
    );
    let mut r = PatternRouter::new(parts);
    let job = Job::new(None);
    r.estimate_first(view, &job).unwrap();
    let report = r
        .route_stages(
            &job,
            &Live::none(),
            Stage::Main,
            Stage::Refine,
            &mut |_, _| {},
        )
        .ok()?;
    let (mut runs, mut vias, mut pins) = (Vec::new(), Vec::new(), Vec::new());
    for net in 0..view.0.len() {
        r.wires(net, &mut runs, &mut vias);
        r.pin_cells(net, &mut pins);
        pins.sort_unstable();
        pins.dedup();
        if pins.len() > 1 {
            assert!(connects(g, &runs, &vias, &pins), "net {net}");
        }
    }
    let last = &report.iterations[1];
    Some((last.overflow, last.max_overflow, r.state()))
}

#[test]
fn the_second_stage_moves_nets_off_a_full_column_to_the_columns_beside_it() {
    // 4 columns of 24 GCells; layer 1 alone runs along y, with 10 tracks per GCell. 30 nets
    // between the ends of column 1 have no other shape in the first stage: 30 wires on 10
    // tracks over 23 edges. Each crosses more than 12 full edges, so the second stage routes
    // it again; its pins are 23 GCells apart, so a column up to 15% of that away is offered,
    // which is every other column, and the four columns hold all 30.
    let g = grid(4, 24, 3, &[]);
    let view = Nets::of(vec![vec![pt(150, 50), pt(150, 2350)]; 30]);
    let Some((first, worst, routes)) = overflow_and_routes(&g, &view, false) else {
        return;
    };
    let (second, worst_after, detoured) = overflow_and_routes(&g, &view, true).unwrap();
    assert_ne!(routes.maze, detoured.maze);
    assert!(second * 4 < first, "{second} against {first}");
    assert!(worst_after * 2 < worst, "{worst_after} against {worst}");
    // The same run again gives the same routes.
    let again = overflow_and_routes(&g, &view, true).unwrap();
    assert_eq!(again.2.maze, detoured.maze);
}
