//! Row 0 of the repair as the first pass: every clip of the first row routes its nets, the clips
//! of a colour at once, and later rows leave the clips without a marker alone.

use sc_api::live::Live;
use sc_kernel::Job;
use sc_route::detailed::{DetailedInput, DetailedOptions, DetailedResult, route};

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
    sc_kernel::run_at(threads, go).unwrap()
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
