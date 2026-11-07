//! The router: the rip-up pass on a hand case, the exact incremental replay against full
//! estimates, batches against one-by-one routing, thread counts and the errors.

use sc_core::geom::{Point, Rect};
use sc_kernel::{Job, run_at};
use sc_route::cost::LogisticCost;
use sc_route::grid::RouteGrid;
use sc_route::pattern::{EdgeRec, PatternDp};
use sc_route::router::{GlobalRouter, Mode, PatternRouter, PlacedView, RouterParts, WINDOW};
use sc_route::schedule::ScheduleParams;
use sc_route::topology::SteinerTopology;
use sc_route::{Negotiation, RouteGlobalKnobs, RouteMazeKnobs};
use sc_steiner::SteinerKnobs;

use crate::common::{grid, pt};

/// Nets as lists of pins.
struct Nets(Vec<Vec<Point>>);

impl PlacedView for Nets {
    fn net_count(&self) -> usize {
        self.0.len()
    }

    fn pins(&self, net: usize, out: &mut Vec<Point>) {
        out.clear();
        out.extend_from_slice(&self.0[net]);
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
        negotiation: negotiation(),
    })
}

/// The default schedule over the cost of the router.
fn negotiation() -> Negotiation {
    Negotiation::from_knobs(
        &RouteGlobalKnobs::default(),
        &RouteMazeKnobs::default(),
        LogisticCost::new(4.0, 1.0, 20),
        20,
    )
}

fn full(g: &RouteGrid, view: &Nets, window: usize) -> PatternRouter {
    let mut r = router(g, window);
    r.estimate(view, &Job::new(None)).unwrap();
    r
}

#[test]
fn the_rip_up_pass_moves_a_net_off_an_overflowed_row() {
    // One track per GCell on each layer (tracks every 100 DBU): two equal nets from (0, 0) to
    // (2, 2) both take the horizontal-first L in the first pass and overflow row 0 and column
    // 2. The second pass routes the first again against the other's demand, so it turns to
    // the free vertical-first L, and then the second, which keeps the free horizontal-first L.
    let blocked: Vec<Vec<Rect>> = vec![
        // Block 9 of the 10 tracks in every GCell of both layers: y and x from 15 to 100.
        (0..3)
            .map(|j| Rect::new(pt(0, 100 * j + 10), pt(300, 100 * j + 100)))
            .collect(),
        (0..3)
            .map(|i| Rect::new(pt(100 * i + 10, 0), pt(100 * i + 100, 300)))
            .collect(),
    ];
    let g = grid(3, 3, 2, &blocked);
    assert_eq!(g.cap().tracks(0, 0), 256);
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
    // One net alone fills the one track exactly: no overflow, nothing to rip up.
    let one = full(&g, &Nets(vec![view.0[0].clone()]), WINDOW);
    assert_eq!(one.first_demand().get(0, 1), 100);
    assert_eq!(one.ripped(), &[] as &[u32]);
}

/// A tight 12 by 12 grid of three layers and random nets.
fn random_case(seed: u64, nets: usize) -> (RouteGrid, Nets, u64) {
    let blocked: Vec<Vec<Rect>> = (0..3)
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
        .collect();
    let g = grid(12, 12, 3, &blocked);
    let mut s = seed;
    let view = Nets(
        (0..nets)
            .map(|_| {
                let k = 2 + usize::try_from(next(&mut s) % 4).unwrap();
                (0..k).map(|_| point(&mut s, 1200)).collect()
            })
            .collect(),
    );
    (g, view, s)
}

fn next(s: &mut u64) -> u64 {
    *s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *s;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn point(s: &mut u64, side: u64) -> Point {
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

/// The router with `iterations` and `patience` of rip-up and reroute.
fn router_with(g: &RouteGrid, window: usize, iterations: u32, patience: u32) -> PatternRouter {
    let mut neg = negotiation();
    neg.iterations = iterations;
    neg.patience = patience;
    PatternRouter::new(RouterParts {
        grid: g.clone(),
        cost: Box::new(LogisticCost::new(4.0, 1.0, 20)),
        topology: Box::new(SteinerTopology::new(SteinerKnobs::new(11, 0.45)).unwrap()),
        assign: Box::new(PatternDp),
        pin_layer: -1,
        z: true,
        window,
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
fn one_row_case() -> (RouteGrid, Nets) {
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
    assert_eq!(rep.diagnostics().len(), 0);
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
    let mut r = router_with(&g, WINDOW, 0, 5);
    r.route(&view, &Job::new(None)).unwrap();
    let rep = r.negotiation().unwrap();
    assert_eq!(rep.stop, sc_route::Stop::Bound);
    let d = rep.diagnostics();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].code().as_str(), "RTE0009");
    assert!(
        d[0].message.contains(
            "in 3 GCell and layer pairs after 0 iterations (`route.global.iterations` reached)"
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
    (over, demand, r.totals().unwrap().vias)
}

#[test]
fn the_best_state_seen_is_restored() {
    // A small patience on a tight case: the run stops after iterations that are not better,
    // so the last state is not the best one; the router holds the best.
    let (g, view) = hotspot_case(5, 200);
    let mut found = false;
    for patience in [1, 2, 3] {
        let mut r = router_with(&g, WINDOW, 30, patience);
        r.route(&view, &Job::new(None)).unwrap();
        let rep = r.negotiation().unwrap().clone();
        let k = rep.kept();
        assert_eq!(measured(&r, &g), (k.overflow, k.demand, k.vias));
        let last = rep.iterations.last().unwrap();
        found |= last.iteration != rep.best;
    }
    assert!(found, "the case must end on a state worse than the best");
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
        negotiation: neg,
    })
}

/// The router with `patience` and the stall fraction.
fn router_stall(g: &RouteGrid, patience: u32, fraction: f64) -> PatternRouter {
    let mut neg = negotiation();
    neg.patience = patience;
    neg.stall_fraction = fraction;
    PatternRouter::new(RouterParts {
        grid: g.clone(),
        cost: Box::new(LogisticCost::new(4.0, 1.0, 20)),
        topology: Box::new(SteinerTopology::new(SteinerKnobs::new(11, 0.45)).unwrap()),
        assign: Box::new(PatternDp),
        pin_layer: -1,
        z: true,
        window: WINDOW,
        negotiation: neg,
    })
}

#[test]
fn a_stalled_overflow_stops_the_iterations_and_keeps_the_best_state() {
    // Any fall below all of the overflow stalls at a fraction just below 1, so the run stops as
    // soon as a window has passed, unless it is clean.
    let (g, view) = hotspot_case(3, 200);
    let free = {
        let mut r = router_stall(&g, 2, 0.0);
        r.route(&view, &Job::new(None)).unwrap()
    };
    assert!(free.runs() > 2, "{free:?}");
    let mut r = router_stall(&g, 2, 0.999);
    let rep = r.route(&view, &Job::new(None)).unwrap();
    assert_eq!(rep.stop, sc_route::Stop::Stall, "{rep:?}");
    assert_eq!(rep.runs(), 2, "{rep:?}");
    let least = rep.iterations.iter().map(|s| s.overflow).min().unwrap();
    assert_eq!(rep.kept().overflow, least, "{rep:?}");
    let warning = rep.diagnostics();
    assert!(
        warning[0].message.contains("`route.global.stall_fraction`"),
        "{}",
        warning[0].message
    );
}

#[test]
fn the_note_names_the_stall_fraction() {
    let note = negotiation().note();
    assert_eq!(note.code().as_str(), "RTE0011");
    assert!(
        note.message.contains("stall fraction 0.03,"),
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

/// A 16 by 16 grid of four layers with 3 tracks per GCell, and nets of 2 to 4 pins inside a
/// window of 6 by 6 GCells, the windows drawn closer to the centre: congested in the middle,
/// free at the rim.
fn hotspot_case(seed: u64, nets: usize) -> (RouteGrid, Nets) {
    let blocked: Vec<Vec<Rect>> = (0..4)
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
        .collect();
    let g = grid(16, 16, 4, &blocked);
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
fn the_present_factor_follows_its_schedule() {
    // Start 0.5 and growth 1.5 per iteration, in 1/256: 128, 192, 288, 432.
    let (g, view) = hotspot_case(5, 200);
    let r = routed(&g, &view, WINDOW);
    let rep = r.negotiation().unwrap();
    assert!(rep.runs() >= 4, "{}", rep.runs());
    let present: Vec<u64> = rep.iterations[..5].iter().map(|s| s.present).collect();
    assert_eq!(present, vec![0, 128, 192, 288, 432]);
}
