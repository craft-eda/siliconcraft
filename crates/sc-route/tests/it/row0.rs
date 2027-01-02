//! Row 0 of the repair as the first pass: every clip of the first row routes its nets, the clips
//! of a colour at once, and later rows leave the clips without a marker alone.

use craft_api::live::Live;
use craft_core::geom::Point;
use craft_db::library::RightWayOnGridOnly;
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_route::detailed::{
    DetailedInput, DetailedOptions, DetailedResult, Terminal, ViaOnlyPin, route,
};

use crate::detailed::{input, net, options, store_of, tech, term};

fn row0(iterations: u32) -> DetailedOptions {
    DetailedOptions {
        iterations,
        ..options()
    }
}

fn run(i: &DetailedInput, o: &DetailedOptions, threads: usize) -> DetailedResult {
    let e = store_of(tech(|_| {}), Vec::new());
    let go = || {
        route(
            i,
            e.clone(),
            o,
            &Job::default(),
            &Live::none(),
            &crate::common::units(3),
        )
        .unwrap()
    };
    craft_kernel::run_at(threads, go).unwrap()
}

/// A net along row `y` of the die from the cell `x0` to the cell `x1` of layer 0, a pin at each
/// end.
fn along(id: u32, y: u16, x0: u16, x1: u16) -> sc_route::detailed::DetailedNet {
    let at = |x: u16| i32::from(x) * 2000 + 100 + (i32::try_from(id % 5).unwrap()) * 200;
    let ypos = i32::from(y) * 2000 + 100 + (i32::try_from(id % 5).unwrap()) * 200;
    let mut n = net(id, vec![term(at(x0), ypos, 0), term(at(x1), ypos, 0)]);
    n.wires = vec![(0, y, x0, x1)];
    n
}

#[test]
fn a_net_through_three_clips_is_routed_by_row_zero_and_ends_at_one_point_on_each_edge() {
    // 21 GCells: clips of 7 GCells, so the net crosses the edges at 14000 and 28000.
    let i = input(21, vec![along(3, 3, 1, 19)]);
    let r = run(&i, &row0(0), 1);
    assert_eq!(r.opens, Vec::<u32>::new());
    let n = &r.routes[0];
    let reach = |x: i32| {
        n.wires
            .iter()
            .any(|w| w.a.x.min(w.b.x) <= x && w.a.x.max(w.b.x) >= x)
    };
    assert!(reach(14000) && reach(28000), "{n:?}");
    assert_eq!(r.repair.iterations.len(), 1, "row 0 is iteration 0");
    assert_eq!(r.repair.iterations[0].windows, 9);
    assert_eq!(
        r.repair.iterations[0].mode,
        Some(sc_route::detailed::strategy::RipUp::All)
    );
}

#[test]
fn a_net_with_one_pin_is_not_routed_and_two_nets_in_one_clip_both_are() {
    let mut lone = net(1, vec![term(100, 500, 0)]);
    lone.wires = vec![(0, 0, 0, 0)];
    let i = input(7, vec![lone, along(2, 2, 0, 3), along(3, 4, 1, 5)]);
    let r = run(&i, &row0(0), 1);
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(r.routes[0].wires.len(), 0);
    assert_ne!(r.routes[1].wires.len(), 0);
    assert_ne!(r.routes[2].wires.len(), 0);
}

#[test]
fn row_zero_is_written_back_and_a_clean_state_ends_the_repair() {
    let i = input(14, vec![along(2, 2, 0, 12)]);
    let r = run(&i, &row0(2), 1);
    assert_eq!(r.opens, Vec::<u32>::new());
    let it = &r.repair.iterations;
    // A clean state ends the repair after row 0.
    // Every clip is a window, the two with a net run, and the clean state ends the repair.
    assert_eq!(
        (it[0].windows, it[0].clips_run, it[0].violations),
        (4, 2, 0)
    );
    assert_eq!(it.len(), 1, "{it:?}");
    assert_ne!(r.routes[0].wires.len(), 0);
}

#[test]
fn row_zero_is_the_same_at_one_and_sixteen_threads() {
    let nets: Vec<_> = (0..12)
        .map(|k| along(k + 1, (k % 6) as u16, (k % 3) as u16, 12 + (k % 4) as u16))
        .collect();
    let i = input(14, nets);
    let one = run(&i, &row0(3), 1);
    let many = run(&i, &row0(3), 16);
    assert_eq!(one.routes, many.routes);
    assert_eq!(one.opens, many.opens);
    // The metal row 0 starts from and the points it reads from it are the same too.
    assert_eq!(one.ta.wires, many.ta.wires);
    assert_ne!(one.ta.wires, []);
}

#[test]
fn a_net_that_crosses_a_clip_edge_meets_it_at_the_track_of_its_wire_of_track_assignment() {
    let i = input(21, vec![along(3, 3, 1, 19)]);
    let r = run(&i, &row0(0), 1);
    assert_eq!(r.opens, Vec::<u32>::new());
    let n = &r.routes[0];
    for edge in [14000, 28000] {
        // The wire of track assignment that crosses the edge, and the track it is on.
        let wire =
            r.ta.wires
                .iter()
                .find(|w| w.net == 0 && w.layer == 0 && w.lo < edge && edge <= w.hi)
                .unwrap_or_else(|| panic!("no wire crosses {edge}: {:?}", r.ta.wires));
        let met = n.wires.iter().any(|w| {
            w.layer == 0
                && w.a.y == wire.track
                && w.b.y == wire.track
                && w.a.x.min(w.b.x) <= edge
                && w.a.x.max(w.b.x) >= edge
        });
        assert!(met, "the route misses ({edge}, {}): {n:?}", wire.track);
    }
}

#[test]
fn a_net_through_a_clip_without_a_pin_that_runs_before_its_neighbours_keeps_its_metal() {
    // Clips of 7 GCells; the columns of the clips are 0 to 3. The middle clip (column 2) has the
    // colour 0 and runs before the clips of both pins (column 1 and 3, colour 2), so its plan has
    // the points of the wire of track assignment on both edges and no pin.
    let i = input(28, vec![along(3, 3, 10, 24)]);
    let r = run(&i, &row0(0), 1);
    assert_eq!(r.opens, Vec::<u32>::new());
    let n = &r.routes[0];
    let covers = |x0: i32, x1: i32| {
        n.wires
            .iter()
            .any(|w| w.a.x.min(w.b.x) <= x0 && w.a.x.max(w.b.x) >= x1)
    };
    assert!(covers(28000, 42000), "{n:?}");
}

/// Row 0 over a pin of `m1` that only a via may reach, at or beside the clip edge x = 14000:
/// `bars` are the pins of one net at the edge (their ports), and one more pin of the net lies
/// far on the other side, so a wire has to cross. `m2` holds its wires on its tracks
/// (x = 100 + 200 k, so the edge is on none) and the tracks of `m3` are none of those of `m1`.
fn across_an_edge(bars: &[(i32, i32, i32)], threads: usize) -> DetailedResult {
    let access = |x: i32, y: i32| Terminal {
        at: Point { x, y },
        layer: 1,
        via: Some(0),
    };
    let pin = |x0: i32, x1: i32, y: i32| ViaOnlyPin {
        layer: 0,
        shapes: vec![(0, rect(x0, y - 50, x1, y + 50))],
        pads: Vec::new(),
    };
    // The access point of a bar: the `m2` track in it that is nearest to its west end.
    let point = |x0: i32, y: i32| access((x0 + 30 + 99) / 200 * 200 + 100, y);
    let far = (11_500, 11_900, 500);
    let all: Vec<(i32, i32, i32)> = bars.iter().copied().chain([far]).collect();
    let mut n = net(3, all.iter().map(|&(x0, _, y)| point(x0, y)).collect());
    n.via_only = all.iter().map(|&(x0, x1, y)| pin(x0, x1, y)).collect();
    n.wires = vec![(0, 0, 5, 7)];
    let mut i = input(21, vec![n]);
    i.layers[2].tracks = (0..209).map(|k| 200 + k * 200).collect();
    let t = tech(|r| {
        r[2].right_way_on_grid_only = Some(RightWayOnGridOnly { check_mask: false });
    });
    let e = store_of(t, Vec::new());
    craft_kernel::run_at(threads, || {
        route(
            &i,
            e.clone(),
            &row0(2),
            &Job::default(),
            &Live::none(),
            &crate::common::units(3),
        )
        .unwrap()
    })
    .unwrap()
}

/// A pin across the edge, two ports of one pin across it, and a pin that begins just past it:
/// the wire of track assignment crosses the edge on the track of the pin or right before it.
#[test]
fn a_pin_reached_by_a_via_only_at_a_clip_edge_leaves_no_net_open() {
    let cases: [&[(i32, i32, i32)]; 3] = [
        &[(13_800, 14_200, 500)],
        &[(13_800, 14_200, 500), (13_800, 14_200, 900)],
        &[(14_060, 14_400, 500)],
    ];
    let mut wrong = Vec::new();
    for bars in cases {
        let r = across_an_edge(bars, 1);
        if !r.opens.is_empty() {
            wrong.push(format!("open {bars:?} {:?}", r.routes));
        }
        // The edge is crossed two layers above the pins, on a track of `m3`.
        let over = r.routes[0]
            .wires
            .iter()
            .any(|w| w.layer == 2 && w.a.x.min(w.b.x) <= 14_000 && w.a.x.max(w.b.x) >= 14_000);
        if !over {
            wrong.push(format!("crossing {bars:?} {:?}", r.routes));
        }
        // No wire of `m1` touches a pin of the net: each is reached by its via.
        for w in r.routes[0].wires.iter().filter(|w| w.layer == 0) {
            let (x0, x1) = (w.a.x.min(w.b.x) - 50, w.a.x.max(w.b.x) + 50);
            let (y0, y1) = (w.a.y.min(w.b.y) - 50, w.a.y.max(w.b.y) + 50);
            if bars
                .iter()
                .any(|&(a, b, y)| x0 <= b && a <= x1 && y0 <= y + 50 && y - 50 <= y1)
            {
                wrong.push(format!("planar {bars:?} {w:?}"));
            }
        }
        assert_eq!(r.routes, across_an_edge(bars, 8).routes, "{bars:?}");
    }
    assert_eq!(wrong, Vec::<String>::new());
}
