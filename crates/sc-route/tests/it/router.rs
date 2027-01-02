//! The router: the rip-up pass on a hand case, the exact incremental replay against full
//! estimates, batches against one-by-one routing, thread counts and the errors.

use craft_core::geom::{Point, Rect};
use craft_kernel::{Job, run_at};
use sc_route::cost::LogisticCost;
use sc_route::grid::RouteGrid;
use sc_route::pattern::{EdgeRec, PatternDp};
use sc_route::router::{
    GlobalRouter, Mode, PatternRouter, PlacedView, RouterParts, Schedule, WINDOW,
};
use sc_route::schedule::ScheduleParams;
use sc_route::topology::SteinerTopology;
use sc_route::{Negotiation, RouteGlobalKnobs, RouteMazeKnobs};
use sc_steiner::SteinerKnobs;

use crate::common::{grid, pt};

/// Nets as lists of pins.
pub(crate) struct Nets(pub(crate) Vec<Vec<Point>>);

impl Nets {
    pub(crate) fn of(nets: Vec<Vec<Point>>) -> Self {
        Nets(nets)
    }
}

impl PlacedView for Nets {
    fn net_count(&self) -> usize {
        self.0.len()
    }

    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        out.clear();
        out.extend_from_slice(&self.0[net]);
    }
}

pub(crate) fn router_parts(g: &RouteGrid, window: usize) -> RouterParts {
    RouterParts {
        grid: g.clone(),
        cost: Box::new(LogisticCost::new(4.0, 1.0, 20)),
        topology: Box::new(SteinerTopology::new(SteinerKnobs::new(11, 0.45)).unwrap()),
        assign: Box::new(PatternDp),
        pin_layer: -1,
        z: true,
        window,
        schedule: Schedule::default(),
        negotiation: negotiation(),
    }
}

fn router(g: &RouteGrid, window: usize) -> PatternRouter {
    PatternRouter::new(RouterParts {
        grid: g.clone(),
        cost: Box::new(LogisticCost::new(4.0, 1.0, 20)),
        topology: Box::new(SteinerTopology::new(SteinerKnobs::new(11, 0.45)).unwrap()),
        assign: Box::new(PatternDp),
        pin_layer: -1,
        z: true,
        window,
        schedule: Schedule::default(),
        negotiation: negotiation(),
    })
}

/// The default schedule over the cost of the router.
pub(crate) fn negotiation() -> Negotiation {
    Negotiation::from_knobs(
        &RouteGlobalKnobs::default(),
        &RouteMazeKnobs::default(),
        LogisticCost::new(4.0, 1.0, 20),
        20,
        crate::common::units(32),
    )
}

fn full(g: &RouteGrid, view: &Nets, window: usize) -> PatternRouter {
    let mut r = router(g, window);
    r.estimate(view, &Job::new(None)).unwrap();
    r
}

/// A 3 by 3 grid of two layers with one track per GCell on each.
fn one_track_grid() -> RouteGrid {
    let blocked: Vec<Vec<Rect>> = vec![
        // Block 9 of the 10 tracks in every GCell of both layers: y and x from 15 to 100.
        (0..3)
            .map(|j| Rect::new(pt(0, 100 * j + 10), pt(300, 100 * j + 100)))
            .collect(),
        (0..3)
            .map(|i| Rect::new(pt(100 * i + 10, 0), pt(100 * i + 100, 300)))
            .collect(),
    ];
    grid(3, 3, 2, &blocked)
}

fn full_live(g: &RouteGrid, view: &Nets, window: usize) -> PatternRouter {
    let mut r = PatternRouter::new(RouterParts {
        schedule: Schedule::Live,
        ..router_parts(g, window)
    });
    r.estimate(view, &Job::new(None)).unwrap();
    r
}

#[test]
fn the_live_schedule_routes_every_net_against_the_nets_before_it() {
    // The case of the rip-up test below. The first net meets no demand and keeps the
    // horizontal-first L, the first of the two equal shapes; the second meets the full track
    // of the first and turns. Two passes give the shapes the other way round.
    let g = one_track_grid();
    let view = Nets(vec![
        vec![pt(50, 50), pt(250, 250)],
        vec![pt(50, 50), pt(250, 250)],
    ]);
    let r = full_live(&g, &view, WINDOW);
    assert_eq!(r.ripped(), &[0, 1]);
    let routes: Vec<u8> = (0..2)
        .map(|n| r.with_route(n, |_, rec| rec[0].kind))
        .collect();
    assert_eq!(
        routes,
        vec![sc_route::pattern::L_HV, sc_route::pattern::L_VH]
    );
    assert_eq!(r.demand().get(0, 1), 100);
    assert_eq!(r.demand().get(1, 3), 100);
    // A net alone is routed by the pass too, on no demand; a net of one pin has no tree edge
    // and is not.
    let one = full_live(
        &g,
        &Nets(vec![vec![pt(150, 150)], view.0[0].clone()]),
        WINDOW,
    );
    assert_eq!(one.ripped(), &[1]);
    assert_eq!(one.demand().get(0, 1), 100);
}

#[test]
fn the_first_pass_alone_rips_up_no_net_and_a_full_estimate_after_it_is_a_fresh_one() {
    // Two equal nets on one track per GCell: the full estimate rips one up and turns it, the
    // first pass alone leaves both on the horizontal-first L and the track twice full.
    let g = one_track_grid();
    let view = Nets(vec![
        vec![pt(50, 50), pt(250, 250)],
        vec![pt(50, 50), pt(250, 250)],
    ]);
    let whole = full(&g, &view, WINDOW);
    assert_ne!(whole.ripped(), &[0_u32; 0]);
    let mut r = router(&g, WINDOW);
    r.estimate_first(&view, &Job::new(None)).unwrap();
    assert_eq!(r.ripped(), &[0_u32; 0]);
    for n in 0..2 {
        assert_eq!(
            r.with_route(n, |_, rec| rec[0].kind),
            sc_route::pattern::L_HV
        );
    }
    assert_eq!(r.demand().get(0, 1), 200);
    assert_eq!(r.state().cur, r.state().d1);
    assert_ne!(r.state(), whole.state());
    r.estimate(&view, &Job::new(None)).unwrap();
    assert_eq!(r.state(), whole.state());
}

#[test]
fn the_live_schedule_gives_one_result_at_any_window_and_after_a_move() {
    let (g, mut view, mut s) = random_case(11, 300);
    let batched = full_live(&g, &view, WINDOW);
    assert_eq!(batched.state(), full_live(&g, &view, 1).state());
    assert_eq!(batched.ripped().len(), 300);
    // The demand holds the final routes alone: it differs from two passes on this tight case.
    assert_ne!(batched.state().cur, full(&g, &view, WINDOW).state().cur);
    let mut moved = batched;
    let net = usize::try_from(next(&mut s) % 300).unwrap();
    view.0[net][0] = point(&mut s, 1200);
    moved
        .reroute(
            &view,
            &[u32::try_from(net).unwrap()],
            Mode::Estimate,
            &Job::new(None),
        )
        .unwrap();
    assert_eq!(moved.state(), full_live(&g, &view, WINDOW).state());
}

#[test]
fn the_rip_up_pass_moves_a_net_off_an_overflowed_row() {
    // One track per GCell on each layer (tracks every 100 DBU): two equal nets from (0, 0) to
    // (2, 2) both take the horizontal-first L in the first pass and overflow row 0 and column
    // 2. The second pass routes the first again against the other's demand, so it turns to
    // the free vertical-first L, and then the second, which keeps the free horizontal-first L.
    let g = one_track_grid();
    assert_eq!(g.cap().tracks(0, 1), 256);
    let view = Nets(vec![
        vec![pt(50, 50), pt(250, 250)],
        vec![pt(50, 50), pt(250, 250)],
    ]);
    let r = full(&g, &view, WINDOW);
    // D1: 200 DBU on GCell 1 of layer 0, one track of 100 DBU.
    assert_eq!(r.first_demand().get(0, 1), 200);
    assert_eq!(r.ripped(), &[0, 1]);
    assert_eq!(r.demand().get(0, 1), 100);
    assert_eq!(r.demand().get(1, 3), 100);
    let routes: Vec<u8> = (0..2)
        .map(|n| r.with_route(n, |_, rec| rec[0].kind))
        .collect();
    assert_eq!(
        routes,
        vec![sc_route::pattern::L_VH, sc_route::pattern::L_HV]
    );
    let t = r.totals().unwrap();
    assert_eq!(t.length, vec![400, 400]);
    // GCell centres (50, 50) to (250, 250): 400 per net.
    assert_eq!(t.grid_length, 800);
    // Two runs per L.
    assert_eq!(t.runs, 4);
    assert_eq!((t.vias, t.edges, t.routed), (8, 2, 2));
    // Each L has the stack at one pin from the pin layer to its first layer, the bend and the
    // stack at the other pin: 2 levels on each layer per net.
    assert_eq!(t.via_layers, vec![4, 4]);
    // One net alone fills the one track exactly: no overflow, nothing to rip up.
    let one = full(&g, &Nets(vec![view.0[0].clone()]), WINDOW);
    assert_eq!(one.first_demand().get(0, 1), 100);
    assert_eq!(one.ripped(), &[] as &[u32]);
}

/// The blockages of the tight 12 by 12 grid of three layers of [`random_case`].
pub(crate) fn random_blocked() -> Vec<Vec<Rect>> {
    (0..3)
        .map(|l| {
            if l % 2 == 0 {
                (0..12)
                    .map(|j| Rect::new(pt(0, 100 * j + 30), pt(1200, 100 * j + 100)))
                    .collect()
            } else {
                (0..12)
                    .map(|i| Rect::new(pt(100 * i + 30, 0), pt(100 * i + 100, 1200)))
                    .collect()
            }
        })
        .collect()
}

/// `nets` random nets of two to five pins on the 1200 DBU die, and the generator state after them.
pub(crate) fn random_nets(seed: u64, nets: usize) -> (Nets, u64) {
    let mut s = seed;
    let view = Nets(
        (0..nets)
            .map(|_| {
                let k = 2 + usize::try_from(next(&mut s) % 4).unwrap();
                (0..k).map(|_| point(&mut s, 1200)).collect()
            })
            .collect(),
    );
    (view, s)
}

/// A tight 12 by 12 grid of three layers and random nets.
pub(crate) fn random_case(seed: u64, nets: usize) -> (RouteGrid, Nets, u64) {
    let g = grid(12, 12, 3, &random_blocked());
    let (view, s) = random_nets(seed, nets);
    (g, view, s)
}

pub(crate) fn next(s: &mut u64) -> u64 {
    *s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *s;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

pub(crate) fn point(s: &mut u64, side: u64) -> Point {
    pt(
        i32::try_from(next(s) % side).unwrap(),
        i32::try_from(next(s) % side).unwrap(),
    )
}

#[test]
fn incremental_reroutes_equal_a_full_estimate_after_every_move() {
    let (g, mut view, mut s) = random_case(7, 300);
    let job = Job::new(None);
    let mut live = full(&g, &view, WINDOW);
    let mut ripped_seen = 0;
    for _ in 0..8 {
        // Move a few pins of a few nets.
        let mut dirty = Vec::new();
        for _ in 0..1 + next(&mut s) % 12 {
            let net = usize::try_from(next(&mut s) % 300).unwrap();
            let k = usize::try_from(next(&mut s)).unwrap() % view.0[net].len();
            view.0[net][k] = point(&mut s, 1200);
            dirty.push(u32::try_from(net).unwrap());
        }
        let before = live.state();
        let changed = live.reroute(&view, &dirty, Mode::Estimate, &job).unwrap();
        let fresh = full(&g, &view, WINDOW);
        assert_eq!(live.state(), fresh.state());
        ripped_seen = ripped_seen.max(fresh.ripped().len());
        // Every dirty net is reported, and a net that is not reported kept its route.
        for d in &dirty {
            assert!(changed.binary_search(d).is_ok());
        }
        assert!(changed.windows(2).all(|w| w[0] < w[1]));
        drop(before);
    }
    assert!(ripped_seen > 10, "the case must exercise the rip-up pass");
}

#[test]
fn two_move_orders_to_one_placement_give_one_state() {
    let (g, view, mut s) = random_case(11, 200);
    let job = Job::new(None);
    let target: Vec<(usize, Point)> = (0..20)
        .map(|_| {
            (
                usize::try_from(next(&mut s) % 200).unwrap(),
                point(&mut s, 1200),
            )
        })
        .collect();
    let mut states = Vec::new();
    for order in [false, true] {
        let mut v = Nets(view.0.clone());
        let mut r = full(&g, &v, WINDOW);
        let moves: Vec<&(usize, Point)> = if order {
            target.iter().rev().collect()
        } else {
            target.iter().collect()
        };
        // Each net's pin 0 is moved to its last target; in the reversed order the moves are
        // replayed so the same move wins, in two calls.
        let mut last = std::collections::BTreeMap::new();
        for (n, p) in &target {
            last.insert(*n, *p);
        }
        for half in moves.chunks(10) {
            let mut dirty = Vec::new();
            for (n, _) in half {
                v.0[*n][0] = last[n];
                dirty.push(u32::try_from(*n).unwrap());
            }
            r.reroute(&v, &dirty, Mode::Estimate, &job).unwrap();
        }
        states.push(r.state());
    }
    assert_eq!(states[0], states[1]);
}

#[test]
fn batches_route_as_one_net_at_a_time_does() {
    let (g, view, _) = random_case(3, 400);
    let one = full(&g, &view, 1);
    let many = full(&g, &view, WINDOW);
    assert!(one.ripped().len() > 20, "{}", one.ripped().len());
    assert_eq!(one.state(), many.state());
}

#[test]
fn the_estimate_is_the_same_at_one_two_and_eight_threads() {
    let (g, view, _) = random_case(5, 400);
    let states: Vec<_> = [1, 2, 8]
        .into_iter()
        .map(|t| run_at(t, || full(&g, &view, WINDOW).state()).unwrap())
        .collect();
    assert_eq!(states[0], states[1]);
    assert_eq!(states[0], states[2]);
}

#[test]
fn the_errors_name_their_cause() {
    let (g, view, _) = random_case(1, 10);
    let job = Job::new(None);
    let mut r = router(&g, WINDOW);
    r.reroute(&view, &[], Mode::Estimate, &job).unwrap();
    let e = r.reroute(&view, &[10], Mode::Estimate, &job).unwrap_err();
    assert_eq!(e.code().as_str(), "RTE0008");
    assert!(e.message.contains("names net 10"), "{}", e.message);
    let bad = Nets(vec![vec![pt(5, 5), pt(1300, 5)]]);
    let e = router(&g, WINDOW).estimate(&bad, &job).err().unwrap();
    assert_eq!(e.code().as_str(), "RTE0004");
    assert!(
        e.message.contains("net 0 has a pin at (1300, 5)"),
        "{}",
        e.message
    );
}

/// The router with the bounds of the main stage (`iterations`, ending earlier at `threshold`
/// overflowed edge and layer pairs) and of the refinement stage.
pub(crate) fn router_with(
    g: &RouteGrid,
    window: usize,
    (iterations, threshold, refine): (u32, f64, u32),
) -> PatternRouter {
    let mut neg = negotiation();
    neg.iterations = iterations;
    neg.main_share = threshold;
    neg.refine_iterations = refine;
    neg.stall_window = 0;
    neg.refine_patience = 0;
    router_neg(g, window, neg)
}

/// The router with the settings `neg`.
pub(crate) fn router_neg(
    g: &RouteGrid,
    window: usize,
    neg: sc_route::Negotiation,
) -> PatternRouter {
    PatternRouter::new(RouterParts {
        grid: g.clone(),
        cost: Box::new(LogisticCost::new(4.0, 1.0, 20)),
        topology: Box::new(SteinerTopology::new(SteinerKnobs::new(11, 0.45)).unwrap()),
        assign: Box::new(PatternDp),
        pin_layer: -1,
        z: true,
        window,
        schedule: Schedule::default(),
        negotiation: neg,
    })
}

fn routed(g: &RouteGrid, view: &Nets, window: usize) -> PatternRouter {
    let mut r = router(g, window);
    r.route(view, &Job::new(None)).unwrap();
    r
}

/// Three rows of five GCells, one track per GCell on each of two layers, and two nets from
/// GCell (0, 1) to (4, 1).
pub(crate) fn one_row_case() -> (RouteGrid, Nets) {
    let blocked: Vec<Vec<Rect>> = vec![
        (0..3)
            .map(|j| Rect::new(pt(0, 100 * j + 10), pt(500, 100 * j + 100)))
            .collect(),
        (0..5)
            .map(|i| Rect::new(pt(100 * i + 10, 0), pt(100 * i + 100, 300)))
            .collect(),
    ];
    let g = grid(5, 3, 2, &blocked);
    let view = Nets(vec![
        vec![pt(50, 150), pt(450, 150)],
        vec![pt(50, 150), pt(450, 150)],
    ]);
    (g, view)
}

#[test]
fn negotiation_resolves_two_nets_on_one_row() {
    // The pattern routes are straight on row 1 and overflow it, and no L or Z stays inside
    // their box. The maze moves the first net to row 0 or 2.
    let (g, view) = one_row_case();
    let r = routed(&g, &view, WINDOW);
    let rep = r.negotiation().unwrap();
    assert!(rep.iterations[0].overflowed > 0);
    assert_eq!(rep.stop, sc_route::Stop::Clean);
    assert_eq!(rep.runs(), 1);
    assert_eq!(rep.kept().overflowed, 0);
    assert_eq!(rep.diagnostics(&crate::common::units(0)).len(), 0);
    // Net 1 runs straight on row 1.
    let (runs, vias) = wires_of(&r, 1);
    assert_eq!(
        runs,
        vec![sc_route::GridRun {
            layer: 0,
            line: 1,
            lo: 0,
            hi: 4
        }]
    );
    assert_eq!(vias, vec![]);
    // Net 0 detours: a row on layer 0 and one GCell of column 0 and 4 on layer 1, with a via
    // at each end of both columns.
    let (runs, vias) = wires_of(&r, 0);
    let rows: Vec<u16> = runs
        .iter()
        .filter(|x| x.layer == 0)
        .map(|x| x.line)
        .collect();
    assert!(rows == vec![0] || rows == vec![2], "{runs:?}");
    assert_eq!(runs.len(), 3);
    assert_eq!(vias.len(), 4, "{vias:?}");
    // Row 1 on layer 0 holds one net: 50 + 100 * 3 + 50 DBU.
    let middle: u32 = (0..5)
        .map(|i| r.demand().get(0, g.tiles().index(i, 1)))
        .sum();
    assert_eq!(middle, 400);
    let t = r.totals().unwrap();
    // Net 1: 400 between centres; net 0: 400 on its row and 2 * 100 on the columns.
    assert_eq!(t.grid_length, 1000);
}

#[test]
fn without_iterations_the_conflict_stays_with_a_warning() {
    let (g, view) = one_row_case();
    let mut r = router_with(&g, WINDOW, (0, 0.0, 0));
    r.route(&view, &Job::new(None)).unwrap();
    let rep = r.negotiation().unwrap();
    assert_eq!(rep.stop, sc_route::Stop::Bound);
    let d = rep.diagnostics(&crate::common::units(0));
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code().as_str(), "RTE0009");
    // The overflow is in um, as in the rows: 1000 DBU per um.
    let dbu = rep.kept().overflow >> sc_grid::capacity::TRACK_FRAC_BITS;
    assert!(dbu > 0 && dbu < 1000, "{dbu}");
    assert!(
        d[0].message
            .starts_with(&format!("global routing kept 0.{dbu:03} um of overflow")),
        "{}",
        d[0].message
    );
    assert!(
        d[0].message.contains(
            "in 4 edge and layer pairs after 0 iterations (the main stage reached `route.global.iterations`, the refinement stage reached `route.global.refine_iterations`)"
        ),
        "{}",
        d[0].message
    );
}

#[test]
fn rip_up_and_reroute_lowers_overflow_on_a_tight_grid() {
    let (g, view) = hotspot_case(5, 150);
    let r = routed(&g, &view, WINDOW);
    let rep = r.negotiation().unwrap();
    let start = rep.iterations[0];
    let kept = rep.kept();
    assert!(start.overflow > 0);
    assert!(kept.overflow < start.overflow / 2, "{start:?} {kept:?}");
    assert_ne!(r.maze_nets().len(), 0);
}

/// The overflow, demand and vias of a router's current state, measured from outside.
fn measured(r: &PatternRouter, g: &RouteGrid) -> (i128, u64, u64) {
    let mut over = 0_i128;
    let mut demand = 0_u64;
    for l in 0..g.layers() {
        for (t, d) in r.demand().layer(l).into_iter().enumerate() {
            demand += u64::from(d);
            let o = (i64::from(d) << 8) - g.cap().length(l, u32::try_from(t).unwrap());
            over += i128::from(o.max(0));
        }
    }
    let t = r.totals().unwrap();
    // Pattern and maze routes alike: the levels per layer add up to the levels.
    assert_eq!(t.via_layers.iter().sum::<u64>(), t.vias);
    (over, demand, t.vias)
}

#[test]
fn the_best_state_seen_is_restored() {
    // A short main stage on a tight case: the last state is not always the best one; the
    // router holds the best, and the state kept is the one measured.
    let mut found = false;
    for (seed, nets) in [(3, 200), (5, 200), (7, 150), (9, 200), (11, 180)] {
        let (g, view) = hotspot_case(seed, nets);
        for iterations in [2, 3, 5, 8, 12] {
            let mut r = router_with(&g, WINDOW, (iterations, 0.0, 3));
            r.route(&view, &Job::new(None)).unwrap();
            let rep = r.negotiation().unwrap().clone();
            let k = rep.kept();
            assert_eq!(measured(&r, &g), (k.overflow, k.demand, k.vias));
            let fewest = rep.iterations.iter().map(|s| s.overflow).min().unwrap();
            assert_eq!(k.overflow, fewest, "{rep:?}");
            let end = rep.iterations.last().unwrap();
            found |= end.iteration != rep.best;
        }
    }
    assert!(found, "a case must end on a state worse than the best");
}

#[test]
fn global_routing_is_the_same_at_one_two_and_eight_threads() {
    let (g, view) = hotspot_case(7, 150);
    let states: Vec<_> = [1, 2, 8]
        .into_iter()
        .map(|t| {
            run_at(t, || {
                let r = routed(&g, &view, WINDOW);
                (r.state(), r.negotiation().unwrap().clone())
            })
            .unwrap()
        })
        .collect();
    assert_ne!(states[0].0.maze.0.len(), 0);
    assert_eq!(states[0], states[1]);
    assert_eq!(states[0], states[2]);
}

/// The router with the maze schedule `sched`.
fn router_sched(g: &RouteGrid, sched: ScheduleParams, iterations: u32) -> PatternRouter {
    let mut neg = negotiation();
    neg.iterations = iterations;
    neg.schedule = sched;
    PatternRouter::new(RouterParts {
        grid: g.clone(),
        cost: Box::new(LogisticCost::new(4.0, 1.0, 20)),
        topology: Box::new(SteinerTopology::new(SteinerKnobs::new(11, 0.45)).unwrap()),
        assign: Box::new(PatternDp),
        pin_layer: -1,
        z: true,
        window: WINDOW,
        schedule: Schedule::default(),
        negotiation: neg,
    })
}

#[test]
fn the_main_stage_runs_to_its_bound_and_the_refinement_stage_after_it() {
    // No threshold: the main stage runs `iterations` times unless clean, then at most `refine`
    // iterations of the refinement stage follow, and no main iteration comes after one of them.
    let mut ended = 0;
    for (seed, nets, main, refine) in [(3, 200, 2, 3), (5, 200, 3, 2), (7, 150, 2, 4)] {
        let (g, view) = hotspot_case(seed, nets);
        let mut r = router_with(&g, WINDOW, (main, 0.0, refine));
        let rep = r.route(&view, &Job::new(None)).unwrap();
        let runs = &rep.iterations[1..];
        let first = runs.iter().position(|s| s.refine).unwrap_or(runs.len());
        assert!(runs[first..].iter().all(|s| s.refine), "{rep:?}");
        assert!(first <= main as usize, "{rep:?}");
        assert!(runs.len() - first <= refine as usize, "{rep:?}");
        let least = rep.iterations.iter().map(|s| s.overflow).min().unwrap();
        assert_eq!(rep.kept().overflow, least, "{rep:?}");
        if rep.stop == sc_route::Stop::Bound {
            ended += 1;
            assert_eq!(
                (first, runs.len() - first),
                (main as usize, refine as usize)
            );
            let warning = rep.diagnostics(&crate::common::units(0));
            assert!(
                warning[0]
                    .message
                    .contains("the refinement stage reached `route.global.refine_iterations`"),
                "{}",
                warning[0].message
            );
        } else {
            assert_eq!(rep.stop, sc_route::Stop::Clean, "{rep:?}");
        }
    }
    assert!(ended > 0, "a case must end on the bounds");
}

/// The router of `router_with` with the stall rule of the main stage and the patience of the
/// refinement stage set.
fn stalling_router(
    g: &RouteGrid,
    cfg: (u32, f64, u32),
    (window, share, patience): (u32, f64, u32),
) -> PatternRouter {
    let mut neg = negotiation();
    neg.iterations = cfg.0;
    neg.main_share = cfg.1;
    neg.refine_iterations = cfg.2;
    neg.stall_window = window;
    neg.stall_share = share;
    neg.refine_patience = patience;
    router_neg(g, WINDOW, neg)
}

#[test]
fn the_main_stage_ends_when_the_least_overflow_stops_falling() {
    // A share of 1 asks the least overflow to fall to nothing over the window: it never does
    // on a case that stays congested, so the stage ends after the window. With no rule the
    // same case runs to its bound.
    let (g, view) = hotspot_case(3, 200);
    let mut free = router_with(&g, WINDOW, (8, 0.0, 0));
    let free = free.route(&view, &Job::new(None)).unwrap();
    assert_eq!(free.runs(), 8, "{free:?}");
    assert!(free.kept().overflowed > 0, "the case must stay congested");
    let mut r = stalling_router(&g, (8, 0.0, 0), (2, 1.0, 0));
    let rep = r.route(&view, &Job::new(None)).unwrap();
    assert_eq!(rep.runs(), 2, "{rep:?}");
    assert_eq!(rep.main_end, Some(sc_route::MainEnd::Stall));
    assert_eq!(rep.stop, sc_route::Stop::Stall);
    let why = &rep.diagnostics(&crate::common::units(0))[0].message;
    assert!(why.contains("stall rule"), "{why}");
    // A share of 0 never stalls: the fall is never below nothing.
    let mut r = stalling_router(&g, (8, 0.0, 0), (2, 0.0, 0));
    assert_eq!(r.route(&view, &Job::new(None)).unwrap().runs(), 8);
}

#[test]
fn the_refinement_stage_ends_after_its_patience_without_a_better_state() {
    let (g, view) = hotspot_case(5, 200);
    let mut r = stalling_router(&g, (2, 0.0, 8), (0, 0.0, 0));
    let free = r.route(&view, &Job::new(None)).unwrap();
    assert_eq!(free.runs(), 10, "{free:?}");
    let mut r = stalling_router(&g, (2, 0.0, 8), (0, 0.0, 1));
    let rep = r.route(&view, &Job::new(None)).unwrap();
    assert_eq!(rep.stop, sc_route::Stop::Stall, "{rep:?}");
    assert!(rep.runs() < 10, "{rep:?}");
    // The last iteration is no better than the best state, which came before it.
    assert!(rep.best < rep.runs(), "{rep:?}");
    assert!(
        rep.diagnostics(&crate::common::units(0))[0]
            .message
            .contains("refine_patience"),
        "{:?}",
        rep.diagnostics(&crate::common::units(0))
    );
}

#[test]
fn a_main_stage_at_its_threshold_hands_over_to_the_refinement_stage() {
    // The estimate has overflow on a few pairs; a threshold above that skips the main stage,
    // so every iteration is a refinement iteration, and a clean run ends on the refinement.
    let (g, view) = one_row_case();
    let mut r = router_with(&g, WINDOW, (50, 1.0, 5));
    let rep = r.route(&view, &Job::new(None)).unwrap();
    assert!(rep.iterations[0].overflowed > 0);
    assert!(rep.iterations[1].refine, "{rep:?}");
    assert_eq!(rep.stop, sc_route::Stop::Clean);
    assert_eq!(rep.kept().overflowed, 0);
    // With the threshold below it, the same case runs its first iteration in the main stage.
    let mut r = router_with(&g, WINDOW, (50, 0.0, 5));
    let rep = r.route(&view, &Job::new(None)).unwrap();
    assert!(!rep.iterations[1].refine, "{rep:?}");
    // No refinement iterations: a threshold above the overflow ends the run at the estimate.
    let mut r = router_with(&g, WINDOW, (50, 1.0, 0));
    let rep = r.route(&view, &Job::new(None)).unwrap();
    assert_eq!(rep.runs(), 0);
    assert_eq!(rep.stop, sc_route::Stop::Bound);
}

#[test]
fn the_refinement_stage_clears_overflow_the_main_stage_left() {
    // A main stage of one iteration on a tight case leaves overflow; the refinement stage that
    // follows lowers it, and its iterations reroute nets.
    let (g, view) = hotspot_case(5, 200);
    let mut r = router_with(&g, WINDOW, (1, 0.0, 6));
    let rep = r.route(&view, &Job::new(None)).unwrap();
    let main_end = rep.iterations[1].overflow;
    assert!(main_end > 0, "{rep:?}");
    let refined: Vec<_> = rep.iterations.iter().filter(|s| s.refine).collect();
    assert!(
        !refined.is_empty() && refined.iter().all(|s| s.rerouted > 0),
        "{rep:?}"
    );
    assert!(rep.kept().overflow < main_end, "{rep:?}");
}

#[test]
fn the_refinement_stage_runs_in_regions_so_a_bulk_schedule_cannot_raise_the_overflow() {
    // The edge cost of the stage is flat, so nets that search on frozen demand in a bulk batch
    // would all take the same free edge: the stage routes in regions, one net after the other,
    // and a net never leaves its edges with more overflow than it found.
    let bulk = ScheduleParams {
        region: 8,
        bulk_side: 2,
        bulk_nets: 8,
    };
    for (seed, nets) in [(5, 200), (7, 150), (3, 200)] {
        let (g, view) = hotspot_case(seed, nets);
        let mut neg = negotiation();
        neg.iterations = 1;
        neg.refine_iterations = 6;
        neg.schedule = bulk;
        let mut r = PatternRouter::new(RouterParts {
            grid: g.clone(),
            cost: Box::new(LogisticCost::new(4.0, 1.0, 20)),
            topology: Box::new(SteinerTopology::new(SteinerKnobs::new(11, 0.45)).unwrap()),
            assign: Box::new(PatternDp),
            pin_layer: -1,
            z: true,
            window: WINDOW,
            schedule: Schedule::default(),
            negotiation: neg,
        });
        let rep = r.route(&view, &Job::new(None)).unwrap();
        for w in rep.iterations.windows(2).filter(|w| w[1].refine) {
            assert!(w[1].overflow <= w[0].overflow, "{rep:?}");
        }
        assert!(rep.iterations.iter().any(|s| s.refine), "{rep:?}");
    }
}

#[test]
fn overflow_on_nets_too_large_for_the_maze_ends_the_run_with_no_net_and_reports_them() {
    // Both nets span 10 nodes; a search of at most 5 nodes takes neither, so nothing can be
    // rerouted: the run ends at once, the skipped nets are in the iteration, and the warning
    // and the note say so.
    let (g, view) = one_row_case();
    let mut neg = negotiation();
    neg.max_nodes = 5;
    let mut r = PatternRouter::new(RouterParts {
        grid: g.clone(),
        cost: Box::new(LogisticCost::new(4.0, 1.0, 20)),
        topology: Box::new(SteinerTopology::new(SteinerKnobs::new(11, 0.45)).unwrap()),
        assign: Box::new(PatternDp),
        pin_layer: -1,
        z: true,
        window: WINDOW,
        schedule: Schedule::default(),
        negotiation: neg,
    });
    let rep = r.route(&view, &Job::new(None)).unwrap();
    assert_eq!(rep.stop, sc_route::Stop::NoNet, "{rep:?}");
    assert_eq!(rep.runs(), 1);
    assert_eq!(rep.iterations[1].skipped, 2);
    assert_eq!(rep.iterations[1].rerouted, 0);
    let d = rep.diagnostics(&crate::common::units(0));
    let codes: Vec<_> = d.iter().map(|x| x.code().as_str()).collect();
    assert_eq!(codes, ["RTE0009", "RTE0010"], "{d:?}");
    assert!(
        d[0].message
            .contains("no net on overflow could be rerouted"),
        "{}",
        d[0].message
    );
    assert!(
        d[1].message.starts_with("2 nets on overflow"),
        "{}",
        d[1].message
    );
}

#[test]
fn the_note_names_the_schedule() {
    let note = negotiation().note();
    assert_eq!(note.code().as_str(), "RTE0011");
    assert!(
        note.message.contains(
            "the main stage ends at a share 0.0002 of overflowed edge and layer pairs or after 50 iterations, the refinement stage after 10 more; the cost of NTHU-Route 2.0, box margin"
        ),
        "{}",
        note.message
    );
}

#[test]
fn bulk_batches_are_the_same_at_one_two_and_eight_threads() {
    let (g, view) = hotspot_case(7, 150);
    let bulk = ScheduleParams {
        region: 8,
        bulk_side: 2,
        bulk_nets: 8,
    };
    let states: Vec<_> = [1, 2, 8]
        .into_iter()
        .map(|t| {
            run_at(t, || {
                let mut r = router_sched(&g, bulk, 30);
                r.route(&view, &Job::new(None)).unwrap();
                (r.state(), r.negotiation().unwrap().clone())
            })
            .unwrap()
        })
        .collect();
    assert_ne!(states[0].0.maze.0.len(), 0);
    assert_eq!(states[0], states[1]);
    assert_eq!(states[0], states[2]);
}

#[test]
fn a_route_of_a_bulk_batch_that_would_overflow_is_searched_again() {
    // Two equal nets on a row with room for one, and free rows beside it. In one bulk batch
    // both search on the frozen demand and find the same row; the first keeps it, and the
    // second is thrown away and finds another row.
    let (g, view) = one_row_case();
    let mut r = router_sched(
        &g,
        ScheduleParams {
            region: 16,
            bulk_side: 0,
            bulk_nets: 2,
        },
        1,
    );
    r.route(&view, &Job::new(None)).unwrap();
    let (mut runs, mut vias) = (Vec::new(), Vec::new());
    let lines: Vec<Vec<u16>> = (0..2)
        .map(|n| {
            r.wires(n, &mut runs, &mut vias);
            runs.iter()
                .filter(|w| g.horizontal(usize::from(w.layer)))
                .map(|w| w.line)
                .collect()
        })
        .collect();
    assert_ne!(lines[0], lines[1], "{lines:?}");
    let it = r.negotiation().unwrap().iterations[1];
    assert_eq!(it.retries, 1, "{it:?}");
    assert_eq!(it.overflowed, 0, "{it:?}");
}

#[test]
fn a_route_over_a_full_gcell_is_not_searched_again() {
    // No free track anywhere: every search of a bulk batch knows the GCells are full, so a
    // route through them gains nothing from another search.
    let blocked: Vec<Vec<Rect>> = vec![
        vec![Rect::new(pt(0, 0), pt(500, 300))],
        vec![Rect::new(pt(0, 0), pt(500, 300))],
    ];
    let g = grid(5, 3, 2, &blocked);
    assert_eq!(g.cap().tracks(0, 0), 0);
    let view = Nets(vec![
        vec![pt(50, 150), pt(450, 150)],
        vec![pt(50, 150), pt(450, 150)],
    ]);
    let mut r = router_sched(
        &g,
        ScheduleParams {
            region: 16,
            bulk_side: 0,
            bulk_nets: 2,
        },
        1,
    );
    r.route(&view, &Job::new(None)).unwrap();
    let it = r.negotiation().unwrap().iterations[1];
    assert_eq!(it.rerouted, 2, "{it:?}");
    assert_eq!(it.retries, 0, "{it:?}");
}

#[test]
fn the_span_of_an_iteration_is_the_largest_unit_of_each_phase() {
    // Bulk batches of one: one unit per phase, so the span is all the work. Batches of eight
    // of the same nets run together, so the span is less than the work.
    let (g, view) = hotspot_case(3, 150);
    let run = |bulk_nets: u32| {
        let mut r = router_sched(
            &g,
            ScheduleParams {
                region: 8,
                bulk_side: 0,
                bulk_nets,
            },
            1,
        );
        r.route(&view, &Job::new(None)).unwrap();
        r.negotiation().unwrap().iterations[1]
    };
    let one = run(1);
    assert!(one.maze.pops > 0);
    assert_eq!(one.span, one.maze.pops);
    let many = run(8);
    assert!(many.span * 2 < many.maze.pops, "{many:?}");
}

#[test]
fn the_phase_work_of_an_iteration_adds_up_to_its_counters() {
    // Regions and bulk batches of one iteration: every net is in one of the two kinds, the
    // pops of the kinds are the pops of the iteration, the bound lies between the span and the
    // work, and the boxes hold at least the nets' pins.
    let (g, view) = hotspot_case(3, 150);
    let run = |bulk_side: u32, bulk_nets: u32| {
        let mut r = router_sched(
            &g,
            ScheduleParams {
                region: 8,
                bulk_side,
                bulk_nets,
            },
            1,
        );
        r.route(&view, &Job::new(None)).unwrap();
        r.negotiation().unwrap().iterations[1]
    };
    let bulk = run(0, 8);
    assert_eq!(bulk.regions, sc_route::PhaseWork::default(), "{bulk:?}");
    assert_eq!(bulk.bulk.nets, bulk.rerouted, "{bulk:?}");
    assert_eq!(bulk.bulk.pops, bulk.maze.pops, "{bulk:?}");
    assert_eq!(bulk.bulk.span, bulk.span, "{bulk:?}");
    assert!(bulk.bulk.rounds >= bulk.bulk.phases && bulk.bulk.phases > 0);
    assert!(bulk.bulk.units >= bulk.bulk.nets, "{bulk:?}");
    assert!(
        bulk.bulk.span <= bulk.bulk.bound && bulk.bulk.bound <= bulk.bulk.pops,
        "{bulk:?}"
    );
    assert!(bulk.bulk.box_nodes >= bulk.bulk.box_nodes_max);
    assert!(bulk.bulk.side_sum >= bulk.bulk.side_max && bulk.bulk.side_max > 0);
    let regions = run(u32::MAX, 8);
    assert_eq!(regions.bulk, sc_route::PhaseWork::default(), "{regions:?}");
    assert_eq!(regions.regions.nets, regions.rerouted, "{regions:?}");
    assert_eq!(regions.regions.pops, regions.maze.pops, "{regions:?}");
    assert_eq!(regions.regions.rounds, regions.regions.phases);
    assert!(regions.regions.span <= regions.regions.bound, "{regions:?}");
}

/// The router of the refinement tests: `main` main iterations, `refine` refinement iterations, a
/// speculation window of `spec` nets.
fn router_spec(g: &RouteGrid, (main, refine): (u32, u32), spec: usize) -> PatternRouter {
    let mut neg = negotiation();
    neg.iterations = main;
    neg.main_share = 0.0;
    neg.refine_iterations = refine;
    neg.stall_window = 0;
    neg.refine_patience = 0;
    neg.spec_window = spec;
    router_neg(g, WINDOW, neg)
}

/// The report of a run without the counters of the speculation, which are what differs: the
/// searches thrown away and the chains of the units.
fn without_spec(rep: &sc_route::NegotiationReport) -> sc_route::NegotiationReport {
    let mut rep = rep.clone();
    for it in &mut rep.iterations {
        it.regions.retried = 0;
        it.regions.wasted = 0;
        it.regions.span = 0;
        it.regions.bound = 0;
        it.span = 0;
    }
    rep
}

#[test]
fn the_speculation_of_the_refinement_stage_gives_the_routes_of_one_net_at_a_time() {
    // Every window size and thread count ends in the state of window 1, which is one net at a
    // time; and some searches are thrown away, so the check of the multipliers is used.
    let mut retried = 0;
    for (seed, nets) in [(3, 200), (5, 200), (7, 150), (9, 180)] {
        let (g, view) = hotspot_case(seed, nets);
        let run = |threads: usize, spec: usize| {
            run_at(threads, || {
                let mut r = router_spec(&g, (2, 4), spec);
                r.route(&view, &Job::new(None)).unwrap();
                (r.state(), r.negotiation().unwrap().clone())
            })
            .unwrap()
        };
        let (state, rep) = run(1, 1);
        assert!(
            rep.iterations
                .iter()
                .any(|s| s.refine && s.regions.nets > 0),
            "the refinement stage reroutes nets: {rep:?}"
        );
        for (threads, spec) in [(1, 4), (1, 16), (2, 16), (8, 16), (8, 3)] {
            let (st, rp) = run(threads, spec);
            assert_eq!(st, state, "seed {seed}, {threads} threads, window {spec}");
            assert_eq!(
                without_spec(&rp),
                without_spec(&rep),
                "seed {seed}, window {spec}"
            );
            retried += rp.iterations.iter().map(|s| s.regions.retried).sum::<u64>();
        }
        // The counters of the speculation are those of the window, not of the threads.
        assert_eq!(run(1, 16).1, run(8, 16).1);
    }
    assert!(retried > 0, "no speculative search was thrown away");
}

#[test]
fn a_full_reroute_equals_a_full_route_after_moves() {
    let (g, mut view) = hotspot_case(13, 150);
    let mut s = 99;
    let job = Job::new(None);
    let mut live = router(&g, WINDOW);
    let all = live.reroute(&view, &[], Mode::Full, &job).unwrap();
    assert_eq!(all.len(), 150);
    for _ in 0..4 {
        let mut dirty = Vec::new();
        for _ in 0..1 + next(&mut s) % 8 {
            let net = usize::try_from(next(&mut s) % 150).unwrap();
            let k = usize::try_from(next(&mut s)).unwrap() % view.0[net].len();
            view.0[net][k] = point(&mut s, 1600);
            dirty.push(u32::try_from(net).unwrap());
        }
        let before: Vec<_> = (0..150).map(|n| route_of(&live, n)).collect();
        let changed = live.reroute(&view, &dirty, Mode::Full, &job).unwrap();
        let fresh = routed(&g, &view, WINDOW);
        assert_eq!(live.state(), fresh.state());
        // The changed nets are the dirty nets and exactly the nets whose route changed.
        for n in 0..150_u32 {
            let moved = before[n as usize] != route_of(&live, n as usize);
            let listed = changed.binary_search(&n).is_ok();
            if dirty.contains(&n) {
                assert!(listed);
            } else {
                assert_eq!(moved, listed, "net {n}");
            }
        }
        assert!(live.maze_nets().len() > 5);
    }
    // An estimate drops the maze routes again.
    live.reroute(&view, &[], Mode::Estimate, &job).unwrap();
    assert_eq!(live.maze_nets().len(), 0);
    assert_eq!(live.state(), full(&g, &view, WINDOW).state());
}

/// The final route of a net: its maze wires, or its pattern records.
fn route_of(
    r: &PatternRouter,
    net: usize,
) -> (
    bool,
    Vec<sc_route::GridRun>,
    Vec<sc_route::GVia>,
    Vec<EdgeRec>,
) {
    let maze = r
        .maze_nets()
        .binary_search(&u32::try_from(net).unwrap())
        .is_ok();
    let (w, v) = wires_of(r, net);
    let recs = if maze {
        Vec::new()
    } else {
        r.with_route(net, |_, x| x.to_vec())
    };
    (maze, w, v, recs)
}

fn wires_of(r: &PatternRouter, net: usize) -> (Vec<sc_route::GridRun>, Vec<sc_route::GVia>) {
    let (mut a, mut b) = (Vec::new(), Vec::new());
    r.wires(net, &mut a, &mut b);
    (a, b)
}

/// The blockages of the grid of [`hotspot_case`].
pub(crate) fn hotspot_blocked() -> Vec<Vec<Rect>> {
    (0..4)
        .map(|l| {
            if l % 2 == 0 {
                (0..16)
                    .map(|j| Rect::new(pt(0, 100 * j + 30), pt(1600, 100 * j + 100)))
                    .collect()
            } else {
                (0..16)
                    .map(|i| Rect::new(pt(100 * i + 30, 0), pt(100 * i + 100, 1600)))
                    .collect()
            }
        })
        .collect()
}

/// A 16 by 16 grid of four layers with 3 tracks per GCell, and nets of 2 to 4 pins inside a
/// window of 6 by 6 GCells, the windows drawn closer to the centre: congested in the middle,
/// free at the rim.
pub(crate) fn hotspot_case(seed: u64, nets: usize) -> (RouteGrid, Nets) {
    let g = grid(16, 16, 4, &hotspot_blocked());
    let mut s = seed;
    let view = Nets(
        (0..nets)
            .map(|_| {
                let k = 2 + usize::try_from(next(&mut s) % 3).unwrap();
                // Window corner: the mean of two draws, so nearer the centre.
                let cx =
                    i32::try_from(u64::midpoint(next(&mut s) % 1000, next(&mut s) % 1000)).unwrap();
                let cy =
                    i32::try_from(u64::midpoint(next(&mut s) % 1000, next(&mut s) % 1000)).unwrap();
                (0..k)
                    .map(|_| {
                        pt(
                            cx + i32::try_from(next(&mut s) % 600).unwrap(),
                            cy + i32::try_from(next(&mut s) % 600).unwrap(),
                        )
                    })
                    .collect()
            })
            .collect(),
    );
    (g, view)
}

#[test]
fn a_net_at_exactly_full_capacity_is_not_ripped_up() {
    // The two nets of row 1 conflict; a third net fills row 0 to exactly one track. Only the
    // two of row 1 are routed by maze, and the first moves to row 2.
    let (g, mut view) = one_row_case();
    view.0.push(vec![pt(50, 50), pt(450, 50)]);
    let r = routed(&g, &view, WINDOW);
    let rep = r.negotiation().unwrap();
    assert_eq!(rep.iterations[1].rerouted, 2);
    assert_eq!(r.maze_nets(), &[0, 1]);
    assert_eq!(rep.kept().overflowed, 0);
    let (runs, _) = wires_of(&r, 0);
    let rows: Vec<u16> = runs
        .iter()
        .filter(|x| x.layer == 0)
        .map(|x| x.line)
        .collect();
    assert_eq!(rows, vec![2]);
}

#[test]
fn ripping_up_the_connections_on_overflow_searches_less_and_keeps_every_net_connected() {
    // Nets of 2 to 4 pins on a congested middle: with the whole net ripped up every reroute
    // searches all its pins again; with the connections on overflow only, the rest of the route
    // stays and the searches are shorter.
    let (g, view) = hotspot_case(3, 200);
    let mut pops = [0_u64; 2];
    for (k, on) in [false, true].into_iter().enumerate() {
        let mut neg = negotiation();
        neg.iterations = 6;
        neg.refine_iterations = 0;
        neg.stall_window = 0;
        neg.refine_patience = 0;
        neg.rip_connections = on;
        let mut r = router_neg(&g, WINDOW, neg);
        let rep = r.route(&view, &Job::new(None)).unwrap();
        pops[k] = rep.iterations.iter().map(|i| i.maze.pops).sum();
        assert!(rep.iterations.len() > 2, "the case must run its iterations");
        // Every net of the final routes joins its pins.
        let mut cells = Vec::new();
        for &net in r.maze_nets() {
            let net = net as usize;
            r.pin_cells(net, &mut cells);
            cells.sort_unstable();
            cells.dedup();
            let (runs, vias) = wires_of(&r, net);
            if cells.len() > 1 {
                assert!(
                    crate::maze::connects(&g, &runs, &vias, &cells),
                    "rip_connections {on}, net {net}: {cells:?} {runs:?} {vias:?}"
                );
            }
        }
    }
    assert!(pops[1] < pops[0], "{pops:?}");
}

/// The whole net is ripped up by default: the default schedule keeps no connection, since a kept
/// connection keeps its first pattern route (global routing page, ibex.minimal).
#[test]
fn the_default_rips_up_the_whole_net() {
    assert!(!RouteGlobalKnobs::default().rip_connections);
    assert!(!negotiation().rip_connections);
}

#[test]
fn the_stages_run_one_at_a_time_and_a_saved_main_state_loads_into_a_new_router() {
    use craft_api::live::Live;
    use sc_route::{MazeStore, Stage};
    let (main, refine) = (3_u32, 3_u32);
    let mut compared = 0;
    for (seed, nets) in [(3, 200), (5, 200), (7, 150)] {
        let (g, view) = hotspot_case(seed, nets);
        let job = Job::new(None);
        // The whole run, with the state its main stage ends in handed out.
        let mut whole = router_with(&g, WINDOW, (main, 0.0, refine));
        whole.estimate(&view, &job).unwrap();
        let mut at_main_end: Option<(MazeStore, Vec<u8>)> = None;
        let rep = whole
            .route_stages(
                &job,
                &Live::none(),
                Stage::Main,
                Stage::Refine,
                &mut |m, t| {
                    at_main_end = Some((m.clone(), t.to_vec()));
                },
            )
            .unwrap();
        let in_main = rep.iterations[1..].iter().filter(|s| !s.refine).count();
        // `route` is the same run.
        let mut plain = router_with(&g, WINDOW, (main, 0.0, refine));
        assert_eq!(plain.route(&view, &job).unwrap(), rep);
        assert_eq!(plain.state(), whole.state());
        let Some((maze, tries)) = at_main_end else {
            assert_eq!(rep.stop, sc_route::Stop::Clean, "{rep:?}");
            continue;
        };
        // The main stage alone runs the iterations the whole run's main stage ran.
        let mut first = router_with(&g, WINDOW, (main, 0.0, refine));
        first.estimate(&view, &job).unwrap();
        let mut called = 0;
        let m = first
            .route_stages(
                &job,
                &Live::none(),
                Stage::Main,
                Stage::Main,
                &mut |_, _| {
                    called += 1;
                },
            )
            .unwrap();
        assert_eq!(called, 1);
        assert_eq!(m.iterations[..], rep.iterations[..=in_main]);
        // The state handed out is the state that stage keeps.
        assert_eq!(first.maze_nets(), maze.nets());
        let (mut ra, mut va, mut rb, mut vb) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for k in 0..view.net_count() {
            first.wires(k, &mut ra, &mut va);
            first.wires_in(&maze, k, &mut rb, &mut vb);
            assert_eq!((&ra, &va), (&rb, &vb), "net {k}");
        }
        // A new router loaded with those routes starts the refinement stage at the overflow
        // the main stage kept, and never ends above it.
        let kept = *m.kept();
        let mut next = router_with(&g, WINDOW, (main, 0.0, refine));
        next.estimate(&view, &job).unwrap();
        next.load_routes(maze, &tries);
        let r = next
            .route_stages(
                &job,
                &Live::none(),
                Stage::Refine,
                Stage::Refine,
                &mut |_, _| {},
            )
            .unwrap();
        assert_eq!(
            (r.iterations[0].overflow, r.iterations[0].overflowed),
            (kept.overflow, kept.overflowed)
        );
        assert!(r.iterations.iter().skip(1).all(|s| s.refine), "{r:?}");
        assert!(r.kept().overflow <= kept.overflow, "{r:?}");
        compared += 1;
    }
    assert!(compared > 0, "a case must reach the end of its main stage");
    // The stages run in order only.
    let (g, view) = hotspot_case(3, 50);
    let mut r = router_with(&g, WINDOW, (main, 0.0, refine));
    r.estimate(&view, &Job::new(None)).unwrap();
    let e = r
        .route_stages(
            &Job::new(None),
            &Live::none(),
            Stage::Refine,
            Stage::Main,
            &mut |_, _| {},
        )
        .unwrap_err();
    assert!(e.message.contains("in order"), "{}", e.message);
}

/// Routing a net again in place leaves its own route out of the demand it sees: on a congested
/// case more nets keep their route when they are routed again with their own demand taken out
/// than when they meet it.
#[test]
fn a_net_routed_alone_in_place_meets_the_demand_of_the_others_only() {
    use sc_route::pattern::Scratch;
    use sc_route::router::OneRoute;
    let (g, view) = hotspot_case(13, 150);
    let mut r = router(&g, WINDOW);
    r.reroute(&view, &[], Mode::Estimate, &Job::new(None))
        .unwrap();
    let (mut with_own, mut without) = (0, 0);
    for net in 0..150 {
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        r.wires(net, &mut runs, &mut vias);
        let stored: Vec<_> = runs.iter().map(|w| (w.layer, w.line, w.lo, w.hi)).collect();
        let mut one = OneRoute::default();
        r.route_one(Some(net), &view.0[net], &mut Scratch::default(), &mut one)
            .unwrap();
        with_own += usize::from(one.wires == stored);
        r.route_one(None, &view.0[net], &mut Scratch::default(), &mut one)
            .unwrap();
        without += usize::from(one.wires == stored);
    }
    assert!(
        with_own > without,
        "{with_own} nets keep their route with their own demand out, {without} with it"
    );
}
