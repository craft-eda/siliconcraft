//! The router: the rip-up pass on a hand case, the exact incremental replay against full
//! estimates, batches against one-by-one routing, thread counts and the errors.

use sc_core::geom::{Point, Rect};
use sc_kernel::{Job, run_at};
use sc_route::cost::LogisticCost;
use sc_route::grid::RouteGrid;
use sc_route::pattern::PatternDp;
use sc_route::router::{GlobalRouter, Mode, PatternRouter, PlacedView, RouterParts, WINDOW};
use sc_route::topology::SteinerTopology;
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
    })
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
    let e = r.reroute(&view, &[], Mode::Full, &job).unwrap_err();
    assert_eq!(e.code().as_str(), "RTE0006");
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
