//! The 2D stage of `route.global.engine = nthu`: the plane on hand cases, one test per rule with
//! a fault switch that turns the rule off, and the engine on random cases.

use sc_kernel::{Job, run_at};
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

fn nthu_parts(g: &sc_route::grid::RouteGrid, iterations: i64) -> RouterParts {
    let mut parts = router_parts(g, WINDOW);
    let knobs = RouteGlobalKnobs {
        engine: "nthu".into(),
        nthu_iterations: iterations,
        nthu_box: 4,
        ..RouteGlobalKnobs::default()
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
    let states: Vec<_> = [1, 2, 8]
        .into_iter()
        .map(|t| run_at(t, || run_nthu(&g, &view, 12).state()).unwrap())
        .collect();
    assert_eq!(states[0], states[1]);
    assert_eq!(states[0], states[2]);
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

mod assign {
    use sc_route::grid::DemandMap;
    use sc_route::nthu::assign::{Faults, net_cost, solve_net};

    use crate::common::grid;
    use crate::router::next;

    const SIDE: usize = 5;
    const LAYERS: usize = 4;

    /// A random tree of `n` edges on the 5 by 5 tiles, grown from tile 12: the sorted edge ids
    /// and two pin tiles, a leaf and the root.
    fn tree(s: &mut u64, n: usize) -> (Vec<usize>, Vec<u32>) {
        let mut tiles = vec![12_usize];
        let mut edges: Vec<usize> = Vec::new();
        while edges.len() < n {
            let a = tiles[usize::try_from(next(s)).unwrap() % tiles.len()];
            let (x, y) = (a % SIDE, a / SIDE);
            let (b, e) = match next(s) % 4 {
                0 if x + 1 < SIDE => (a + 1, 2 * (a + 1)),
                1 if x > 0 => (a - 1, 2 * a),
                2 if y + 1 < SIDE => (a + SIDE, 2 * (a + SIDE) + 1),
                3 if y > 0 => (a - SIDE, 2 * a + 1),
                _ => continue,
            };
            if tiles.contains(&b) || edges.contains(&e) {
                continue;
            }
            tiles.push(b);
            edges.push(e);
        }
        edges.sort_unstable();
        let last = u32::try_from(*tiles.last().unwrap()).unwrap();
        (edges, vec![12, last])
    }

    /// The least cost over every choice of a layer of the right direction for each edge.
    fn brute(
        g: &sc_route::grid::RouteGrid,
        cur: &DemandMap,
        edges: &[usize],
        pins: &[u32],
        pin: usize,
    ) -> i64 {
        let opts: Vec<Vec<u8>> = edges
            .iter()
            .map(|&e| {
                (0..LAYERS)
                    .filter(|&l| g.horizontal(l) == e.is_multiple_of(2))
                    .map(|l| u8::try_from(l).unwrap())
                    .collect()
            })
            .collect();
        let mut best = i64::MAX;
        let mut pick = vec![0_usize; edges.len()];
        loop {
            let layers: Vec<u8> = pick.iter().zip(&opts).map(|(&k, o)| o[k]).collect();
            best = best.min(net_cost(g, cur, SIDE, edges, pins, pin, &layers));
            let mut i = 0;
            while i < pick.len() {
                pick[i] += 1;
                if pick[i] < opts[i].len() {
                    break;
                }
                pick[i] = 0;
                i += 1;
            }
            if i == pick.len() {
                return best;
            }
        }
    }

    /// The cost of the program's answer minus the brute-force least, summed over the cases.
    fn excess(faults: Faults, loaded: bool, pin: usize) -> i64 {
        let g = grid(5, 5, LAYERS, &[]);
        let cur = DemandMap::new(LAYERS, SIDE * SIDE);
        if loaded {
            // Every vertical edge on layer 1 is full; the cheap way up for them is gone.
            for t in 0..SIDE * SIDE {
                cur.add(1, t, 10_000);
            }
        }
        let mut s = 3;
        let mut total = 0;
        for _ in 0..60 {
            let n = 3 + usize::try_from(next(&mut s) % 6).unwrap();
            let (edges, pins) = tree(&mut s, n);
            let got = solve_net(&g, &cur, SIDE, &edges, &pins, pin, faults);
            let cost = net_cost(&g, &cur, SIDE, &edges, &pins, pin, &got);
            let least = brute(&g, &cur, &edges, &pins, pin);
            assert!(cost >= least);
            total += cost - least;
        }
        total
    }

    #[test]
    fn the_program_finds_the_least_cost_of_every_choice_of_layers() {
        assert_eq!(excess(Faults::default(), false, 0), 0);
        assert_eq!(excess(Faults::default(), true, 2), 0);
    }

    #[test]
    fn a_tile_pays_for_one_stack_and_not_for_each_edge_against_its_parent() {
        let f = Faults {
            parent_only: true,
            ..Faults::default()
        };
        let all: i64 = [(false, 0), (false, 2), (true, 0), (true, 2), (false, 3)]
            .into_iter()
            .map(|(loaded, pin)| excess(f, loaded, pin))
            .sum();
        assert!(all > 0);
    }

    #[test]
    fn the_layer_of_a_pin_is_part_of_the_stack_of_its_tile() {
        let f = Faults {
            no_pin_stack: true,
            ..Faults::default()
        };
        assert!(excess(f, false, 2) > 0);
    }

    #[test]
    fn an_edge_over_its_capacity_costs_more_than_one_under_it() {
        let f = Faults {
            no_capacity: true,
            ..Faults::default()
        };
        assert!(excess(f, true, 0) > 0);
    }
}
