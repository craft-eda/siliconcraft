//! The 2D stage of `route.global.engine = nthu`: the plane on hand cases, one test per rule with
//! a fault switch that turns the rule off, and the engine on random cases.

use craft_kernel::{Job, run_at};
use sc_route::maze::for_wire_demand;
use sc_route::nthu::plane::{Faults, Net, Plane, Tp, edge_between};
use sc_route::router::{PatternRouter, RouterParts, WINDOW};
use sc_route::{Negotiation, RouteGlobalKnobs, RouteMazeKnobs};

use crate::common::units;
use crate::router::{Nets, random_case, router_parts};

fn net(nodes: &[u32], npins: usize, tps: &[(usize, usize, &[u32])]) -> Net {
    Net {
        npins,
        nodes: nodes.to_vec(),
        tps: tps
            .iter()
            .map(|&(a, b, r)| Tp {
                a,
                b,
                route: r.to_vec(),
            })
            .collect(),
    }
}

/// The edge into tile `t` from the left.
fn h(t: usize) -> usize {
    2 * t
}

/// The edge into tile `t` from below.
fn v(t: usize) -> usize {
    2 * t + 1
}

#[test]
fn the_rebuild_leaves_each_edge_in_one_segment() {
    // 3 by 2 tiles. Pins A (tile 0), B (tile 2), C (tile 4) and three segments that share
    // edges: A-B, A-C and B-C all pass tile 1.
    let n = net(
        &[0, 2, 4],
        3,
        &[(0, 1, &[0, 1, 2]), (0, 2, &[0, 1, 4]), (1, 2, &[2, 1, 4])],
    );
    let build = |faults| {
        let mut p = Plane::new(3, 2, &[9.0; 6], &[9.0; 6], vec![n.clone()], faults);
        // Edge 0-1 is held by two segments before the rebuild.
        assert_eq!(p.holders(0, h(1)), 2);
        p.rebuild(&[0]).unwrap();
        p
    };
    let p = build(Faults::default());
    let edges = [h(1), h(2), v(4)];
    for e in edges {
        assert_eq!(p.holders(0, e), 1, "edge {e}");
        assert_eq!(p.demand(e), 1);
    }
    // A tree on three pins with the Steiner point at tile 1: three segments, 2 edges each...
    // tile 1 is a node of degree 3, so each chain is one edge.
    assert_eq!(p.nets()[0].tps.len(), 3);
    assert_eq!(p.nets()[0].nodes, vec![0, 2, 4, 1]);
    let total: usize = p.nets()[0].tps.iter().map(|t| t.route.len() - 1).sum();
    assert_eq!(total, 3);
    // Without the rebuild the edge stays in two segments.
    let q = build(Faults {
        no_rebuild: true,
        ..Faults::default()
    });
    assert_eq!(q.holders(0, h(1)), 2);
}

/// Four tiles: P, Q and R go from tile 0 to tile 1 on the edge into tile 1 (capacity 1, so two
/// of overflow); A goes from tile 2 to tile 3 on the edge into tile 3 (capacity 1, full but not
/// over). The detour of P through tile 2 and 3 uses A's edge: P takes it, as its edge into
/// tile 1 costs more, and A's edge is over capacity during the iteration.
fn during_iteration(faults: Faults) -> Vec<(u32, u32)> {
    let direct: &[u32] = &[0, 1];
    let nets = vec![
        net(&[0, 1], 2, &[(0, 1, direct)]),
        net(&[0, 1], 2, &[(0, 1, direct)]),
        net(&[0, 1], 2, &[(0, 1, direct)]),
        net(&[2, 3], 2, &[(0, 1, &[2, 3])]),
    ];
    // tiles: 0 1 / 2 3. Edges into 1 and 3 from the left have capacity 1, the vertical ones 10.
    let hcap = [0.0, 1.0, 0.0, 1.0];
    let vcap = [0.0, 0.0, 10.0, 10.0];
    let mut p = Plane::new(2, 2, &hcap, &vcap, nets, faults);
    assert!(p.demand(h(1)) > 1 && p.demand(h(3)) == 1);
    p.trace_reroutes();
    p.iterate(1, 3);
    p.take_trace()
}

#[test]
fn a_segment_that_becomes_overflowed_during_an_iteration_is_rerouted_in_it() {
    let trace = during_iteration(Faults::default());
    // P goes first and moves onto A's edge, which overflows; A is checked later in the same
    // iteration and rerouted.
    assert_eq!(trace.first(), Some(&(0, 0)));
    assert!(trace.contains(&(3, 0)), "{trace:?}");
    // With the list frozen at the start of the iteration, A is never looked at.
    let frozen = during_iteration(Faults {
        frozen_list: true,
        ..Faults::default()
    });
    assert!(!frozen.contains(&(3, 0)), "{frozen:?}");
    assert_eq!(frozen.first(), Some(&(0, 0)));
}

/// The cost of the paper at iteration `i` for an edge with demand `d`, capacity `c` and history
/// `hist`, in floating point and from the equations.
fn paper_cost(i: f64, d: f64, c: f64, hist: f64) -> f64 {
    let b = 1.0 - (-5.0 * (-0.1 * i).exp()).exp();
    let ik = i * (1.5 + 3.0 * b);
    let r = (d + 1.0) / c;
    let f = ik / (ik - (hist - 1.0));
    b + hist * (r * f).powi(5)
}

#[test]
fn the_cost_is_refreshed_before_the_history_grows() {
    // One edge over capacity (2 of 1). At iteration 2 its cost reads the history of the
    // iterations before (1) and the history grows to 2 after.
    let n = |r: &[u32]| net(&[0, 1], 2, &[(0, 1, r)]);
    let make = |faults| {
        Plane::new(
            2,
            1,
            &[0.0, 1.0],
            &[0.0, 0.0],
            vec![n(&[0, 1]), n(&[0, 1])],
            faults,
        )
    };
    let mut p = make(Faults::default());
    p.begin_iteration(2);
    assert_eq!(p.history(h(1)), 2);
    let want = paper_cost(2.0, 2.0, 1.0, 1.0);
    assert!((p.edge_cost_now(h(1)) - want).abs() < 1e-9 * want);
    let mut q = make(Faults {
        history_first: true,
        ..Faults::default()
    });
    q.begin_iteration(2);
    let after = paper_cost(2.0, 2.0, 1.0, 2.0);
    assert!((q.edge_cost_now(h(1)) - after).abs() < 1e-9 * after);
    assert!(after > want);
}

#[test]
fn a_bend_costs_only_on_edges_the_net_does_not_hold() {
    // 3 by 3 tiles; the net holds the L 0, 1, 2, 5, 8 as one segment. A search from tile 0 to
    // tile 8 follows it for nothing: its edges are free and so is the turn at tile 2.
    let l: &[u32] = &[0, 1, 2, 5, 8];
    let n = net(&[0, 8], 2, &[(0, 1, l)]);
    let run = |faults| {
        let mut p = Plane::new(3, 3, &[9.0; 9], &[9.0; 9], vec![n.clone()], faults);
        p.begin_net(0);
        let (path, cost) = p
            .search(&[0], &[8], (0, 0, 2, 2), None, f64::INFINITY)
            .unwrap();
        assert_eq!(path, l);
        cost
    };
    assert_eq!(run(Faults::default()), 0.0);
    // The bend cost at iteration 1 is floor(4 * 0.989) = 3.
    let c = run(Faults {
        bend_on_held: true,
        ..Faults::default()
    });
    assert_eq!(c, 3.0);
}

#[test]
fn a_bend_on_a_new_edge_costs_the_floor_of_four_times_the_base() {
    let n = net(&[0, 8], 2, &[(0, 1, &[0, 1, 2, 5, 8])]);
    let mut p = Plane::new(3, 3, &[9.0; 9], &[9.0; 9], vec![n], Faults::default());
    // A search of net 0 from tile 3 to tile 7 uses new edges only.
    p.begin_net(0);
    let (path, cost) = p
        .search(&[3], &[7], (0, 0, 2, 2), None, f64::INFINITY)
        .unwrap();
    // Two new edges and one bend, by either of the two routes of equal cost.
    assert!(path == vec![3, 4, 7] || path == vec![3, 6, 7], "{path:?}");
    let edges: f64 = path
        .windows(2)
        .map(|w| p.edge_cost_now(edge_between(3, w[0], w[1])))
        .sum();
    assert!((cost - (edges + 3.0)).abs() < 1e-9, "{cost} {edges}");
}

/// The least cost from `a` to `b` inside `bx` over (tile, arrival direction), by the plain
/// relaxation of every edge until nothing improves: the cost of an edge of the plane, a bend of
/// `bend` between a horizontal and a vertical step.
#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "a grid of a few tiles"
)]
fn relaxed(
    p: &Plane,
    (nx, ny): (usize, usize),
    a: usize,
    b: usize,
    bx: (usize, usize, usize, usize),
    bend: f64,
) -> f64 {
    let mut d = vec![f64::INFINITY; nx * ny * 3];
    d[a * 3] = 0.0;
    loop {
        let mut moved = false;
        for t in 0..nx * ny {
            let (x, y) = (t % nx, t / nx);
            for dir in 0..3 {
                let g = d[t * 3 + dir];
                if g.is_infinite() {
                    continue;
                }
                for (dx, dy, nd) in [(1_i64, 0_i64, 1), (-1, 0, 1), (0, 1, 2), (0, -1, 2)] {
                    let (px, py) = (x as i64 + dx, y as i64 + dy);
                    if px < bx.0 as i64 || px > bx.2 as i64 || py < bx.1 as i64 || py > bx.3 as i64
                    {
                        continue;
                    }
                    let nt = py as usize * nx + px as usize;
                    let e = edge_between(nx, t as u32, nt as u32);
                    let mut c = g + p.edge_cost_now(e);
                    if dir != 0 && dir != nd {
                        c += bend;
                    }
                    if c < d[nt * 3 + nd] {
                        d[nt * 3 + nd] = c;
                        moved = true;
                    }
                }
            }
        }
        if !moved {
            break;
        }
    }
    (0..3).map(|k| d[b * 3 + k]).fold(f64::INFINITY, f64::min)
}

#[allow(
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "a grid of a few tiles"
)]
#[test]
fn the_search_finds_the_least_cost_of_a_plain_relaxation_on_random_costs() {
    // Random capacities and demand give every edge its own cost; the net searched holds
    // nothing, so each edge costs its own cost and each turn 3 at iteration 1. All four steps
    // out of a tile are used, in the whole grid and in a box inside it.
    let (nx, ny) = (7_usize, 6_usize);
    let mut seed = 0x9e37_79b9_u64;
    let mut next = move |m: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % m
    };
    for _ in 0..40 {
        let cap: Vec<f64> = (0..nx * ny).map(|_| 1.0 + next(5) as f64).collect();
        let vcap: Vec<f64> = (0..nx * ny).map(|_| 1.0 + next(5) as f64).collect();
        let mut nets = Vec::new();
        for _ in 0..12 {
            let y = next(ny as u64) as usize;
            let (x0, x1) = (
                next(nx as u64 - 1) as usize,
                1 + next(nx as u64 - 1) as usize,
            );
            let (lo, hi) = (x0.min(x1), x0.max(x1));
            let route: Vec<u32> = (lo..=hi).map(|x| (y * nx + x) as u32).collect();
            if route.len() > 1 {
                nets.push(net(
                    &[route[0], route[route.len() - 1]],
                    2,
                    &[(0, 1, &route)],
                ));
            }
        }
        nets.push(net(&[0, 0], 2, &[]));
        let free = nets.len() - 1;
        let mut p = Plane::new(nx, ny, &cap, &vcap, nets, Faults::default());
        p.begin_net(free);
        for bx in [(0, 0, nx - 1, ny - 1), (1, 1, nx - 2, ny - 2)] {
            let a = (bx.1 + next((bx.3 - bx.1 + 1) as u64) as usize) * nx
                + bx.0
                + next((bx.2 - bx.0 + 1) as u64) as usize;
            let b = (bx.1 + next((bx.3 - bx.1 + 1) as u64) as usize) * nx
                + bx.0
                + next((bx.2 - bx.0 + 1) as u64) as usize;
            if a == b {
                continue;
            }
            let want = relaxed(&p, (nx, ny), a, b, bx, 3.0);
            let (path, cost) = p
                .search(&[a as u32], &[b as u32], bx, None, f64::INFINITY)
                .unwrap();
            assert!((cost - want).abs() < 1e-9 * want, "{cost} against {want}");
            assert_eq!((path[0] as usize, path[path.len() - 1] as usize), (a, b));
        }
    }
}

fn nthu_parts(g: &sc_route::grid::RouteGrid, iterations: i64) -> RouterParts {
    nthu_parts_with(
        g,
        &RouteGlobalKnobs {
            nthu_iterations: iterations,
            ..RouteGlobalKnobs::default()
        },
    )
}

fn nthu_parts_with(g: &sc_route::grid::RouteGrid, knobs: &RouteGlobalKnobs) -> RouterParts {
    let mut parts = router_parts(g, WINDOW);
    let knobs = RouteGlobalKnobs {
        engine: "nthu".into(),
        nthu_box: 4,
        ..knobs.clone()
    };
    parts.pin_layer = 0;
    parts.negotiation = Negotiation::from_knobs(
        &knobs,
        &RouteMazeKnobs::default(),
        sc_route::cost::LogisticCost::new(4.0, 1.0, 20),
        20,
        units(32),
    );
    parts
}

fn run_nthu(g: &sc_route::grid::RouteGrid, view: &Nets, iterations: i64) -> PatternRouter {
    let mut r = PatternRouter::new(nthu_parts(g, iterations));
    r.route(view, &Job::new(None)).unwrap();
    r
}

#[test]
fn every_net_is_connected_on_its_pin_layer_and_the_demand_is_that_of_its_runs() {
    let (g, mut view, mut s) = random_case(11, 300);
    // Nets of many pins too.
    for _ in 0..60 {
        let k = 8 + usize::try_from(crate::router::next(&mut s) % 25).unwrap();
        view.0
            .push((0..k).map(|_| crate::router::point(&mut s, 1200)).collect());
    }
    let r = run_nthu(&g, &view, 20);
    let mut demand = vec![0_u64; g.layers() * g.tiles().len()];
    let (mut runs, mut vias, mut pins) = (Vec::new(), Vec::new(), Vec::new());
    for net in 0..view.0.len() {
        r.wires(net, &mut runs, &mut vias);
        r.pin_cells(net, &mut pins);
        for_wire_demand(&g, &runs, |l, t, len| {
            demand[l * g.tiles().len() + t] += u64::try_from(len).unwrap();
        });
        // Nodes (layer, x, y) joined by runs and vias.
        let mut nodes: Vec<(u8, u16, u16)> = Vec::new();
        let mut edges: Vec<(usize, usize)> = Vec::new();
        let id = |n: (u8, u16, u16), nodes: &mut Vec<(u8, u16, u16)>| {
            nodes.iter().position(|&m| m == n).unwrap_or_else(|| {
                nodes.push(n);
                nodes.len() - 1
            })
        };
        for run in &runs {
            let at = |c: u16| {
                if g.horizontal(usize::from(run.layer)) {
                    (run.layer, c, run.line)
                } else {
                    (run.layer, run.line, c)
                }
            };
            for c in run.lo..run.hi {
                let (a, b) = (id(at(c), &mut nodes), id(at(c + 1), &mut nodes));
                edges.push((a, b));
            }
        }
        for via in &vias {
            let (a, b) = (
                id((via.layer, via.x, via.y), &mut nodes),
                id((via.layer + 1, via.x, via.y), &mut nodes),
            );
            edges.push((a, b));
        }
        let mut distinct = pins.clone();
        distinct.sort_unstable();
        distinct.dedup();
        if distinct.len() < 2 {
            continue;
        }
        let start = id((0, distinct[0].0, distinct[0].1), &mut nodes);
        let mut seen = vec![false; nodes.len()];
        let mut stack = vec![start];
        seen[start] = true;
        while let Some(u) = stack.pop() {
            for &(a, b) in &edges {
                for (x, y) in [(a, b), (b, a)] {
                    if x == u && !seen[y] {
                        seen[y] = true;
                        stack.push(y);
                    }
                }
            }
        }
        for &(x, y) in &distinct {
            let k = nodes.iter().position(|&m| m == (0, x, y));
            assert!(
                k.is_some_and(|k| seen[k]),
                "net {net} pin ({x}, {y}) pins {distinct:?} runs {runs:?} vias {vias:?}"
            );
        }
    }
    for l in 0..g.layers() {
        for t in 0..g.tiles().len() {
            assert_eq!(
                u64::from(r.demand().get(l, t)),
                demand[l * g.tiles().len() + t],
                "layer {l} tile {t}"
            );
        }
    }
    let rep = r.negotiation().unwrap();
    assert!(rep.iterations.len() >= 2);
    assert_eq!(
        rep.kept().iteration,
        rep.iterations.last().unwrap().iteration
    );
}

#[test]
fn the_engine_is_the_same_at_one_two_and_eight_threads() {
    let (g, view, _) = random_case(5, 400);
    let states: Vec<_> = [1, 2, 8, 28]
        .into_iter()
        .map(|t| run_at(t, || run_nthu(&g, &view, 12).state()).unwrap())
        .collect();
    assert_eq!(states[0], states[1]);
    assert_eq!(states[0], states[2]);
    assert_eq!(states[0], states[3]);
}

#[test]
fn the_default_engine_is_the_maze() {
    assert_eq!(RouteGlobalKnobs::default().engine, "maze");
    let n = crate::router::negotiation();
    assert_eq!(n.engine, sc_route::nthu::Engine::Maze);
    let k = RouteGlobalKnobs {
        engine: "nthu".into(),
        ..RouteGlobalKnobs::default()
    };
    let n = Negotiation::from_knobs(
        &k,
        &RouteMazeKnobs::default(),
        sc_route::cost::LogisticCost::new(4.0, 1.0, 20),
        20,
        units(32),
    );
    assert_eq!(n.engine, sc_route::nthu::Engine::Nthu);
}

/// The tiles of the pins of `net` joined by the edges its segments hold.
fn joined(p: &Plane, ni: usize) -> bool {
    let net = &p.nets()[ni];
    let mut adj: std::collections::HashMap<u32, Vec<u32>> = std::collections::HashMap::new();
    for tp in &net.tps {
        for w in tp.route.windows(2) {
            adj.entry(w[0]).or_default().push(w[1]);
            adj.entry(w[1]).or_default().push(w[0]);
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![net.nodes[0]];
    seen.insert(net.nodes[0]);
    while let Some(u) = stack.pop() {
        for &v in adj.get(&u).map_or(&[][..], Vec::as_slice) {
            if seen.insert(v) {
                stack.push(v);
            }
        }
    }
    net.nodes[..net.npins].iter().all(|t| seen.contains(t))
}

#[test]
fn nets_of_many_pins_stay_connected_through_every_iteration_and_the_rebuild() {
    let (nx, ny) = (24_usize, 24_usize);
    let mut s = 99_u64;
    let mut nets = Vec::new();
    for _ in 0..60 {
        let k = 2 + usize::try_from(crate::router::next(&mut s) % 30).unwrap();
        let mut tiles: Vec<u32> = (0..k)
            .map(|_| {
                u32::try_from(crate::router::next(&mut s) % u64::try_from(nx * ny).unwrap())
                    .unwrap()
            })
            .collect();
        tiles.sort_unstable();
        tiles.dedup();
        if tiles.len() < 2 {
            continue;
        }
        // A chain of segments through the pins in tile order, and one more from every pin to
        // the one two on: cycles, so segments are given up as redundant, each while the
        // others it was joined by may already have been.
        let tps: Vec<Tp> = (1..tiles.len())
            .map(|i| (i - 1, i))
            .chain((2..tiles.len()).map(|i| (i - 2, i)))
            .map(|(a, b)| Tp {
                a,
                b,
                route: Vec::new(),
            })
            .collect();
        nets.push(Net {
            npins: tiles.len(),
            nodes: tiles,
            tps,
        });
    }
    let n = nx * ny;
    let mut p = Plane::new(
        nx,
        ny,
        &vec![2.0; n],
        &vec![2.0; n],
        nets,
        Faults::default(),
    );
    p.initial();
    for ni in 0..p.nets().len() {
        assert!(joined(&p, ni), "initial, net {ni}");
    }
    for it in 1..=15 {
        let r = p.iterate(it, 3 + it as usize);
        for ni in 0..p.nets().len() {
            assert!(joined(&p, ni), "iteration {it}, net {ni}");
        }
        p.rebuild(&r.dirty).unwrap();
        for ni in 0..p.nets().len() {
            assert!(joined(&p, ni), "rebuild after iteration {it}, net {ni}");
        }
    }
    for _ in 0..3 {
        let r = p.refine(20).unwrap();
        assert!(r.dirty.windows(2).all(|w| w[0] < w[1]));
        for ni in 0..p.nets().len() {
            assert!(joined(&p, ni), "refinement, net {ni}");
        }
    }
}

/// Six by two tiles. Four segments cross the edge into tile 1 (capacity 1, so 3 over) and two
/// cross the edges into tiles 4 and 5 (capacity 1, so 1 over each). The first crosses the most
/// overflow with one edge, the others fewer with two.
fn refine_order(faults: Faults) -> Vec<(u32, u32)> {
    let mut nets: Vec<Net> = (0..4)
        .map(|_| net(&[0, 1], 2, &[(0, 1, &[0, 1])]))
        .collect();
    nets.extend((0..2).map(|_| net(&[3, 5], 2, &[(0, 1, &[3, 4, 5])])));
    let mut hcap = [9.0; 12];
    hcap[1] = 1.0;
    hcap[4] = 1.0;
    hcap[5] = 1.0;
    let mut p = Plane::new(6, 2, &hcap, &[9.0; 12], nets, faults);
    assert_eq!((p.demand(h(1)), p.demand(h(4)), p.demand(h(5))), (4, 2, 2));
    p.trace_reroutes();
    p.refine(3).unwrap();
    p.take_trace()
}

#[test]
fn the_refinement_orders_segments_by_the_overflow_they_cross() {
    // The four segments on the edge with 3 over go before the two on 1 over each twice.
    let t = refine_order(Faults::default());
    assert_eq!(t.first(), Some(&(0, 0)), "{t:?}");
    // By the count of overflowed edges the two with two edges go first.
    let c = refine_order(Faults {
        refine_count_order: true,
        ..Faults::default()
    });
    assert_eq!(c.first(), Some(&(4, 0)), "{c:?}");
}

#[test]
fn the_refinement_tries_monotonic_routing_before_the_maze() {
    // P (tile 4), Q (tile 11) and R (tile 3) on a 4 by 3 plane; the other segment holds the
    // route P, 0, 1, 2, R. The segment P to Q goes now along the top row over the edge into tile
    // 9, which is over capacity. A monotonic path with one bend is free and clean; the maze
    // would take the straight way up from R to Q, which has no bend.
    let build = |faults| {
        let n = net(
            &[4, 11, 3],
            3,
            &[(0, 1, &[4, 8, 9, 10, 11]), (0, 2, &[4, 0, 1, 2, 3])],
        );
        let mut hcap = [9.0; 12];
        hcap[9] = 0.5;
        let mut p = Plane::new(4, 3, &hcap, &[9.0; 12], vec![n], faults);
        p.refine(3).unwrap();
        assert_eq!(p.overflow().edges, 0);
        p
    };
    assert_eq!(
        build(Faults::default()).nets()[0].tps[0].route,
        [4, 5, 6, 7, 11]
    );
    let q = build(Faults {
        refine_no_mono: true,
        ..Faults::default()
    });
    assert_eq!(q.nets()[0].tps[0].route, [3, 7, 11]);
}

#[test]
fn the_refinement_rebuilds_the_two_pin_sets_while_overflow_is_left() {
    // Every edge has capacity 0.5, so every route is over capacity and none can improve: the
    // overflow stays and the net is rebuilt. The segment the others make redundant is given up
    // by the reroute and the rebuild gives each chain of the tree its route again.
    let build = |faults| {
        let n = net(
            &[0, 2, 4],
            3,
            &[(0, 1, &[0, 1, 2]), (0, 2, &[0, 1, 4]), (1, 2, &[2, 1, 4])],
        );
        let mut p = Plane::new(3, 2, &[0.5; 6], &[0.5; 6], vec![n], faults);
        p.refine(3).unwrap();
        assert!(p.overflow().edges > 0);
        p
    };
    let p = build(Faults::default());
    assert!(p.nets()[0].tps.iter().all(|t| t.route.len() >= 2));
    for e in [h(1), h(2), v(4)] {
        assert_eq!(p.holders(0, e), 1, "edge {e}");
    }
    let q = build(Faults {
        refine_no_rebuild: true,
        ..Faults::default()
    });
    assert!(q.nets()[0].tps.iter().any(|t| t.route.is_empty()));
}

#[test]
fn the_plateau_is_the_fall_of_the_least_overflow_over_the_last_half_of_the_iterations() {
    use sc_route::nthu::plateau;
    // After 8 iterations the least overflow is 40 at the half (4) and 36 at the end: a fall of
    // 10 % of its value at the half.
    let floor = [900.0, 300.0, 120.0, 60.0, 40.0, 38.0, 37.0, 36.0, 36.0];
    assert!(plateau(&floor[..9], 0.11));
    assert!(!plateau(&floor[..9], 0.1));
    assert!(!plateau(&floor[..9], 0.0), "0 switches the rule off");
    // The same curve at any scale gives the same answer.
    let big: Vec<f64> = floor.iter().map(|v| v * 1.0e6).collect();
    assert!(plateau(&big, 0.11) && !plateau(&big, 0.1));
    // Two iterations are the least that have a half; fewer never stall.
    assert!(!plateau(&floor[..2], 1.0));
    assert!(plateau(&floor[..3], 1.0));
    // An odd count takes the half below: after 5 iterations the half is 2, where the least
    // overflow is 40 and falls to 8 (80 %); the half above, 3, is at 10 and would give 20 %.
    let odd = [100.0, 50.0, 40.0, 10.0, 9.0, 8.0];
    assert!(!plateau(&odd, 0.5));
}

#[test]
fn the_least_overflow_is_kept_so_far_and_never_the_last() {
    use sc_route::nthu::push_floor;
    let mut floor = vec![5.0];
    for t in [3.0, 4.0, 2.0, 2.5] {
        push_floor(&mut floor, t);
    }
    assert_eq!(floor, [5.0, 3.0, 3.0, 2.0, 2.0]);
}

#[test]
fn the_count_of_idle_refinement_iterations_resets_on_a_lower_overflow_and_starts_at_the_main_end() {
    use sc_route::nthu::Idle;
    let mut idle = Idle::new(5.0);
    // The first iteration that does not go below the overflow the main stage left is idle.
    idle.step(5.0);
    assert!(idle.stalled(1) && !idle.stalled(2));
    // A lower overflow resets the count; a flat one after it counts again from 0.
    idle.step(4.0);
    assert!(!idle.stalled(1));
    idle.step(4.0);
    assert!(idle.stalled(1) && !idle.stalled(2));
    idle.step(3.0);
    idle.step(3.0);
    assert!(!idle.stalled(2), "the count was reset by the fall to 3");
    idle.step(3.0);
    assert!(idle.stalled(2));
    assert!(!idle.stalled(0), "0 never stalls");
}

#[test]
fn the_cost_of_a_bend_is_zero_from_an_iteration_on_and_not_before() {
    use sc_route::nthu::plane::bend_cost;
    let first = (1..200).find(|&i| bend_cost(i) == 0.0).unwrap();
    assert!(first > 10, "the cost of a bend is above 0 early: {first}");
    for i in 1..first {
        assert!(bend_cost(i) > 0.0, "iteration {i}");
    }
    for i in first..300 {
        assert_eq!(bend_cost(i), 0.0, "iteration {i}");
    }
    // The cost at iteration 1 is floor(4 * 0.989).
    assert_eq!(bend_cost(1), 3.0);
}

#[test]
fn the_main_stage_ends_at_a_plateau_of_the_least_overflow_once_the_cost_of_a_bend_is_zero() {
    // A share of 1 asks the least overflow to fall to nothing over the last half: it never
    // does on a case that stays congested, so the stage ends at the first iteration where the
    // plateau is judged, the first with no cost of a bend. With the rule off the same case
    // runs to its bound.
    let first = (1..1000)
        .find(|&i| sc_route::nthu::plane::bend_cost(i) == 0.0)
        .unwrap();
    let bound = i64::from(first) + 6;
    let (g, view) = crate::router::hotspot_case(3, 200);
    let run = |plateau: f64| {
        let mut r = PatternRouter::new(nthu_parts_with(
            &g,
            &RouteGlobalKnobs {
                nthu_iterations: bound,
                nthu_refine_iterations: 0,
                nthu_switch: 0.0,
                nthu_plateau: plateau,
                ..RouteGlobalKnobs::default()
            },
        ));
        r.route(&view, &Job::new(None)).unwrap()
    };
    let free = run(0.0);
    assert!(free.kept().overflowed > 0, "the case must stay congested");
    // The count holds the final row of the layer assignment.
    assert_eq!(
        u64::from(free.runs()),
        u64::try_from(bound).unwrap() + 1,
        "{free:?}"
    );
    let rep = run(1.0);
    assert_eq!(rep.runs(), first + 1, "{rep:?}");
    assert_eq!(rep.main_end, Some(sc_route::MainEnd::Plateau));
    let why = &rep.diagnostics(&crate::common::units(0))[0].message;
    assert!(why.contains("nthu_plateau"), "{why}");
    assert!(why.contains("nthu_refine_iterations"), "{why}");
}

#[test]
fn the_refinement_stage_ends_after_its_patience_without_a_lower_overflow() {
    let (g, view) = crate::router::hotspot_case(5, 200);
    let run = |patience: i64| {
        let mut r = PatternRouter::new(nthu_parts_with(
            &g,
            &RouteGlobalKnobs {
                nthu_iterations: 2,
                nthu_switch: 0.0,
                nthu_refine_iterations: 12,
                nthu_refine_patience: patience,
                ..RouteGlobalKnobs::default()
            },
        ));
        r.route(&view, &Job::new(None)).unwrap()
    };
    let free = run(0);
    assert!(free.kept().overflowed > 0, "the case must stay congested");
    assert_eq!(free.runs(), 2 + 12 + 1, "{free:?}");
    let rep = run(1);
    assert_eq!(rep.stop, sc_route::Stop::Stall, "{rep:?}");
    // It ended on the first iteration that did not lower the overflow: every one before it did.
    let it: Vec<_> = rep.iterations[3..rep.iterations.len() - 1].iter().collect();
    assert!(it.len() < 12, "{rep:?}");
    for w in it.windows(2).take(it.len() - 2) {
        assert!(w[1].overflow < w[0].overflow, "{rep:?}");
    }
    let n = it.len();
    assert!(it[n - 1].overflow >= it[n - 2].overflow, "{rep:?}");
    assert!(
        rep.diagnostics(&crate::common::units(0))[0]
            .message
            .contains("nthu_refine_patience"),
        "{:?}",
        rep.diagnostics(&crate::common::units(0))
    );
    // When the patience runs out on the last iteration the bound allows, the stage still ended
    // on its patience.
    let done = rep.runs() - 1 - 2;
    let mut r = PatternRouter::new(nthu_parts_with(
        &g,
        &RouteGlobalKnobs {
            nthu_iterations: 2,
            nthu_switch: 0.0,
            nthu_refine_iterations: i64::from(done),
            nthu_refine_patience: 1,
            ..RouteGlobalKnobs::default()
        },
    ));
    let last = r.route(&view, &Job::new(None)).unwrap();
    assert_eq!(last.runs(), rep.runs(), "{last:?}");
    assert_eq!(last.stop, sc_route::Stop::Stall, "{last:?}");
}

/// What a search is asked: its ends, its box, the edges the net holds and the bound.
struct Ask<'a> {
    dims: (usize, usize),
    sources: &'a [usize],
    sinks: &'a [usize],
    bx: (usize, usize, usize, usize),
    held: &'a std::collections::HashSet<usize>,
    bend_on_held: bool,
    bound: f64,
}

/// The search of one end on plain arrays and the queue of `(distance bits, state)` of the
/// standard library: a state is (tile, arrival direction 0 none, 1 horizontal, 2 vertical),
/// steps in the order right, left, up, down into tiles of the box, an edge the net holds costs 0
/// and a bend on it costs nothing (unless `bend_on_held`), a bend on another edge costs that of
/// the plane in iteration 1. The path is the one of the first sink popped.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "a grid of a few tiles"
)]
fn first_search(p: &Plane, ask: &Ask) -> Option<(Vec<u32>, f64)> {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;
    let (nx, ny) = ask.dims;
    let bend = sc_route::nthu::plane::bend_cost(1);
    let mut dist = vec![f64::INFINITY; nx * ny * 3];
    let mut par = vec![u32::MAX; nx * ny * 3];
    let mut heap = BinaryHeap::new();
    for &a in ask.sources {
        dist[a * 3] = 0.0;
        heap.push(Reverse((0.0_f64.to_bits(), (a * 3) as u32)));
    }
    while let Some(Reverse((db, st))) = heap.pop() {
        let st = st as usize;
        let g = f64::from_bits(db);
        if g > dist[st] {
            continue;
        }
        let (t, dir) = (st / 3, st % 3);
        if ask.sinks.contains(&t) {
            let mut path = vec![t as u32];
            let mut at = st;
            while par[at] != u32::MAX {
                at = par[at] as usize;
                path.push((at / 3) as u32);
            }
            path.dedup();
            path.reverse();
            return Some((path, g));
        }
        let (x, y) = (t % nx, t / nx);
        for (dx, dy, nd) in [(1_i32, 0_i32, 1_usize), (-1, 0, 1), (0, 1, 2), (0, -1, 2)] {
            let (px, py) = (x as i32 + dx, y as i32 + dy);
            if px < 0 || py < 0 || px >= nx as i32 || py >= ny as i32 {
                continue;
            }
            let (px, py) = (px as usize, py as usize);
            if px < ask.bx.0 || px > ask.bx.2 || py < ask.bx.1 || py > ask.bx.3 {
                continue;
            }
            let nt = py * nx + px;
            let e = edge_between(nx, t as u32, nt as u32);
            let held = ask.held.contains(&e);
            let mut step = if held { 0.0 } else { p.edge_cost_now(e) };
            if dir != 0 && dir != nd && (ask.bend_on_held || !held) {
                step += bend;
            }
            let ng = g + step;
            if ng > ask.bound {
                continue;
            }
            let ns = nt * 3 + nd;
            if ng < dist[ns] {
                dist[ns] = ng;
                par[ns] = st as u32;
                heap.push(Reverse((ng.to_bits(), ns as u32)));
            }
        }
    }
    None
}

/// A random plane of `nx` by `ny` tiles with demand from a few straight routes (so the costs are
/// uneven, with some ties), the net `free` holding a route of its own (its edges cost 0) and the
/// set of the edges it holds.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn search_plane(
    (nx, ny): (usize, usize),
    next: &mut impl FnMut(u64) -> u64,
    loaded: bool,
    bend_on_held: bool,
) -> (Plane, std::collections::HashSet<usize>) {
    let cap = vec![3.0; nx * ny];
    let mut nets = Vec::new();
    if loaded {
        for _ in 0..nx * ny / 4 {
            let y = next(ny as u64) as usize;
            let (x0, x1) = (
                next(nx as u64 - 1) as usize,
                1 + next(nx as u64 - 1) as usize,
            );
            let (lo, hi) = (x0.min(x1), x0.max(x1));
            let route: Vec<u32> = (lo..=hi).map(|x| (y * nx + x) as u32).collect();
            if route.len() > 1 {
                nets.push(net(
                    &[route[0], route[route.len() - 1]],
                    2,
                    &[(0, 1, &route)],
                ));
            }
        }
    }
    // The net of the search: a bent route of its own.
    let (hx, hy) = (next(nx as u64 - 2) as usize, next(ny as u64 - 2) as usize);
    let held_route: Vec<u32> = [(hx, hy), (hx + 1, hy), (hx + 2, hy), (hx + 2, hy + 1)]
        .iter()
        .map(|&(x, y)| (y * nx + x) as u32)
        .collect();
    nets.push(net(
        &[held_route[0], held_route[3]],
        2,
        &[(0, 1, &held_route)],
    ));
    let free = nets.len() - 1;
    let mut p = Plane::new(
        nx,
        ny,
        &cap,
        &cap,
        nets,
        Faults {
            bend_on_held,
            ..Faults::default()
        },
    );
    p.begin_net(free);
    let held = held_route
        .windows(2)
        .map(|w| edge_between(nx, w[0], w[1]))
        .collect();
    (p, held)
}

#[test]
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn the_search_from_both_ends_takes_the_path_of_the_queue_from_the_sources_alone() {
    // Equal costs (the empty plane) give a tie at almost every pop, so the path that comes out
    // is a function of the order of the queue among equal distances; random demand gives
    // some ties and some none. Several sources and sinks, sources and sinks outside the box,
    // edges the net holds, bends on those edges or not. The path, not only its cost, is that
    // of the one-ended search, and a bound equal to the cost keeps it, one below it leaves none.
    let mut seed = 0x2545_f491_u64;
    let mut next = move |m: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % m
    };
    let (mut found, mut held_used) = (0, 0);
    for round in 0..260 {
        // Most rounds on a small plane, the last ones on a larger one (more states left unsettled).
        let (nx, ny) = if round < 160 {
            (9_usize, 7_usize)
        } else {
            (17, 13)
        };
        let (mut p, held) = search_plane((nx, ny), &mut next, round % 2 == 1, round % 3 == 0);
        for _ in 0..6 {
            let mut pick = |n: u64| -> Vec<usize> {
                let mut v: Vec<usize> = (0..1 + next(n))
                    .map(|_| next((nx * ny) as u64) as usize)
                    .collect();
                v.sort_unstable();
                v.dedup();
                v
            };
            let sources = pick(3);
            let sinks: Vec<usize> = pick(3)
                .into_iter()
                .filter(|s| !sources.contains(s))
                .collect();
            if sinks.is_empty() {
                continue;
            }
            // The box leaves out a row or column on a side now and then, so an end may lie
            // outside it.
            let mut trim = || usize::from(next(8) == 0);
            let bx = (trim(), trim(), nx - 1 - trim(), ny - 1 - trim());
            let ask = Ask {
                dims: (nx, ny),
                sources: &sources,
                sinks: &sinks,
                bx,
                held: &held,
                bend_on_held: round % 3 == 0,
                bound: f64::INFINITY,
            };
            let src: Vec<u32> = sources.iter().map(|&s| s as u32).collect();
            let snk: Vec<u32> = sinks.iter().map(|&s| s as u32).collect();
            let run = |p: &mut Plane, bound: f64| p.search(&src, &snk, bx, None, bound);
            let want = first_search(&p, &ask);
            let got = run(&mut p, f64::INFINITY);
            assert_eq!(
                got.as_ref().map(|g| (&g.0, g.1.to_bits())),
                want.as_ref().map(|w| (&w.0, w.1.to_bits())),
                "round {round}, {sources:?} to {sinks:?} in {bx:?}"
            );
            let Some(want) = want else { continue };
            found += 1;
            held_used += usize::from(
                want.0
                    .windows(2)
                    .any(|w| held.contains(&edge_between(nx, w[0], w[1]))),
            );
            let at = Ask {
                bound: want.1,
                ..ask
            };
            let exact = first_search(&p, &at).unwrap();
            assert_eq!(exact, want);
            let got = run(&mut p, want.1).unwrap();
            assert_eq!(got.0, want.0, "bound at the cost");
            assert_eq!(got.1.to_bits(), want.1.to_bits());
            // A bound a little below the cost and one float step below it.
            for bound in [want.1 - 1e-6, want.1.next_down()] {
                let below = Ask { bound, ..at };
                let w = first_search(&p, &below);
                let g = run(&mut p, bound);
                assert_eq!(
                    g.map(|g| g.0),
                    w.map(|w| w.0),
                    "bound {bound} below {}",
                    want.1
                );
            }
            // A bound between the cost and twice it keeps the path.
            let above = run(&mut p, want.1 * 1.5).unwrap();
            assert_eq!(above.0, want.0);
        }
    }
    // The cases hold what they are for: many searches, some on paths that use held edges.
    assert!(found > 400, "{found}");
    assert!(held_used > 8, "{held_used}");
}

#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "a plane of a few thousand tiles"
)]
fn the_search_from_both_ends_settles_few_states_when_one_end_sits_in_a_pocket() {
    // The sink is in a 3 by 3 pocket whose every edge to the rest is full, the source is a few
    // tiles away in the open: the cheapest path crosses one full edge, and the search from the
    // sources alone would settle every tile that is cheaper than that. The two ends settle the
    // pocket and the tiles round the source only.
    let (nx, ny) = (60_usize, 60_usize);
    let pocket = |x: usize, y: usize| (40..43).contains(&x) && (30..33).contains(&y);
    let mut nets = Vec::new();
    let mut add = |a: usize, b: usize| {
        for _ in 0..12 {
            nets.push(net(
                &[a as u32, b as u32],
                2,
                &[(0, 1, &[a as u32, b as u32])],
            ));
        }
    };
    for y in 0..ny {
        for x in 0..nx {
            let t = y * nx + x;
            if x + 1 < nx && pocket(x, y) != pocket(x + 1, y) {
                add(t, t + 1);
            }
            if y + 1 < ny && pocket(x, y) != pocket(x, y + 1) {
                add(t, t + nx);
            }
        }
    }
    let free = nets.len();
    nets.push(net(&[0, 0], 2, &[]));
    let cap = vec![3.0; nx * ny];
    let mut p = Plane::new(nx, ny, &cap, &cap, nets, Faults::default());
    p.begin_net(free);
    let (a, b) = (31 * nx + 33, 31 * nx + 41);
    let bx = (0, 0, nx - 1, ny - 1);
    let ask = Ask {
        dims: (nx, ny),
        sources: &[a],
        sinks: &[b],
        bx,
        held: &std::collections::HashSet::new(),
        bend_on_held: false,
        bound: f64::INFINITY,
    };
    let want = first_search(&p, &ask).unwrap();
    let got = p
        .search(&[a as u32], &[b as u32], bx, None, f64::INFINITY)
        .unwrap();
    assert_eq!(got.0, want.0);
    assert_eq!(got.1.to_bits(), want.1.to_bits());
    // The path crosses a full edge (a cost far above the open ones).
    assert!(want.1 > 20.0, "{}", want.1);
    // The search from one end settles about every tile (3 states each) within that cost.
    assert!(
        p.last_pops() * 4 < (3 * nx * ny) as u64,
        "{} pops for {} states",
        p.last_pops(),
        3 * nx * ny
    );
}

#[test]
fn a_first_refinement_iteration_that_does_not_lower_the_overflow_is_idle() {
    // Every track is blocked, so every wire overflows and no route lowers the overflow: the
    // refinement stage finds nothing to gain and, with a patience of 1, ends after its first
    // iteration, which is already no lower than the overflow the main stage left.
    use craft_core::geom::Rect;
    let all: Vec<Vec<Rect>> = vec![
        vec![Rect::new(
            crate::common::pt(0, 0),
            crate::common::pt(500, 300),
        )],
        vec![Rect::new(
            crate::common::pt(0, 0),
            crate::common::pt(500, 300),
        )],
    ];
    let g = crate::common::grid(5, 3, 2, &all);
    let view = Nets(vec![
        vec![crate::common::pt(50, 150), crate::common::pt(450, 150)],
        vec![crate::common::pt(50, 150), crate::common::pt(450, 150)],
    ]);
    let mut r = PatternRouter::new(nthu_parts_with(
        &g,
        &RouteGlobalKnobs {
            nthu_iterations: 3,
            nthu_switch: 0.0,
            nthu_plateau: 0.0,
            nthu_refine_iterations: 6,
            nthu_refine_patience: 1,
            ..RouteGlobalKnobs::default()
        },
    ));
    let rep = r.route(&view, &Job::new(None)).unwrap();
    assert!(rep.kept().overflowed > 0, "{rep:?}");
    assert_eq!(rep.stop, sc_route::Stop::Stall, "{rep:?}");
    // The iterations of the refinement stage, bar the final row of the layer assignment.
    let refine = rep.iterations[..rep.iterations.len() - 1]
        .iter()
        .filter(|s| s.refine)
        .count();
    assert_eq!(refine, 1, "{rep:?}");
}
