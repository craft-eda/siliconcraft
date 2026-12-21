//! The layer assignment of `route.global.engine = nthu` (COLA): one test per rule, each with a
//! switch of `assign::Faults` that turns the rule off, and the dynamic program against brute
//! force.

use sc_route::grid::DemandMap;
use sc_route::nthu::assign::{
    Congestion, Faults, NetStat, assign_with, congestion_of, net_cost, net_order, remove_cycles,
    solve_net,
};
use sc_route::nthu::plane::{Net, Plane, Tp};

use crate::common::grid;
use crate::router::next;

const SIDE: usize = 5;
const LAYERS: usize = 4;
/// One track in the fixed point of the capacity.
const TRACK: i64 = 256;
/// The length of a tile of `grid`: the demand one net puts on an edge.
const LEN: u32 = 100;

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

/// Puts `n` nets of demand on layer `l` of tile `t`.
fn fill(cur: &DemandMap, l: usize, t: usize, n: u32) {
    cur.add(l, t, i64::from(n * LEN));
}

/// The least cost over every choice of a layer of the right direction for each edge.
fn brute(
    g: &sc_route::grid::RouteGrid,
    cur: &DemandMap,
    cong: &Congestion,
    edges: &[usize],
    pins: &[u32],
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
        best = best.min(net_cost(g, cur, cong, edges, pins, &layers));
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

/// The cost of the program's answer minus the brute-force least, summed over the cases. No 2D
/// edge has overflow and no layer edge may have any, so a layer edge at its capacity is not
/// allowed: `loaded` fills every vertical edge on layer 1.
fn excess(faults: Faults, loaded: bool, pin: usize) -> i64 {
    let g = grid(5, 5, LAYERS, &[]);
    let cur = DemandMap::new(LAYERS, SIDE * SIDE);
    if loaded {
        for t in 0..SIDE * SIDE {
            fill(&cur, 1, t, 10);
        }
    }
    let o1 = vec![0_i64; 2 * SIDE * SIDE];
    let cong = Congestion {
        o1: &o1,
        bound: [0, 0],
        nx: SIDE,
        pin,
    };
    let mut s = 3;
    let mut total = 0;
    for _ in 0..60 {
        let n = 3 + usize::try_from(next(&mut s) % 6).unwrap();
        let (edges, pins) = tree(&mut s, n);
        let got = solve_net(&g, &cur, &cong, &edges, &pins, faults);
        let cost = net_cost(&g, &cur, &cong, &edges, &pins, &got);
        let least = brute(&g, &cur, &cong, &edges, &pins);
        assert!(least < 1 << 40, "a case with no allowed layer");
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

/// One vertical edge into tile 12 from tile 7, pins on layer 1, layers 1 and 3 to choose: the
/// layer the program gives it.
fn one_edge(faults: Faults, load: [u32; 2], o1: i64, bound: i64) -> u8 {
    let g = grid(5, 5, LAYERS, &[]);
    let cur = DemandMap::new(LAYERS, SIDE * SIDE);
    fill(&cur, 1, 12, load[0]);
    fill(&cur, 3, 12, load[1]);
    let mut all = vec![0_i64; 2 * SIDE * SIDE];
    all[25] = o1;
    let cong = Congestion {
        o1: &all,
        bound: [bound, bound],
        nx: SIDE,
        pin: 1,
    };
    solve_net(&g, &cur, &cong, &[25], &[7, 12], faults)[0]
}

#[test]
fn a_layer_edge_may_not_take_the_total_overflow_above_that_of_its_2d_edge() {
    // Layer 1 is full: one more net is one track over, the 2D edge has none.
    let f = Faults::default();
    assert_eq!(one_edge(f, [10, 0], 0, 10 * TRACK), 3);
    let off = Faults {
        no_total_condition: true,
        ..f
    };
    assert_eq!(one_edge(off, [10, 0], 0, 10 * TRACK), 1);
}

#[test]
fn a_layer_edge_may_not_pass_the_bound_on_the_maximum_overflow() {
    // Layer 1 is two over and the 2D edge has four to give; one more would be three over,
    // above the bound of one.
    let f = Faults::default();
    assert_eq!(one_edge(f, [12, 0], 4 * TRACK, TRACK), 3);
    let off = Faults {
        no_max_condition: true,
        ..f
    };
    assert_eq!(one_edge(off, [12, 0], 4 * TRACK, TRACK), 1);
}

#[test]
fn of_two_layers_that_cost_the_same_vias_the_one_with_less_fill_wins() {
    // The pins are on layer 2, so layers 1 and 3 are one level each; layer 1 has 5 nets.
    let g = grid(5, 5, LAYERS, &[]);
    let cur = DemandMap::new(LAYERS, SIDE * SIDE);
    fill(&cur, 1, 12, 5);
    let o1 = vec![0_i64; 2 * SIDE * SIDE];
    let cong = Congestion {
        o1: &o1,
        bound: [10 * TRACK, 10 * TRACK],
        nx: SIDE,
        pin: 2,
    };
    let at = |faults| solve_net(&g, &cur, &cong, &[25], &[7, 12], faults)[0];
    assert_eq!(at(Faults::default()), 3);
    let off = Faults {
        no_fill_tie: true,
        ..Faults::default()
    };
    assert_eq!(at(off), 1);
}

#[test]
fn an_edge_with_no_allowed_layer_takes_the_one_with_the_least_violation() {
    // Layer 1 would be 3 over, layer 3 one over: both above the bound of 0.
    assert_eq!(one_edge(Faults::default(), [12, 10], 0, 0), 3);
    assert_eq!(one_edge(Faults::default(), [10, 12], 0, 0), 1);
}

#[test]
fn the_bound_and_the_overflow_of_the_2d_edges_follow_the_demand_left_after_the_cycles() {
    let (o1, bound) = congestion_of(&[5, 3, 0], &[2.5, 3.0, 4.0], [2, 3]);
    assert_eq!(o1, vec![640, 0, 0]);
    // The most overflow, 2.5 tracks, over 2 layers is 1.25, up to 2 whole tracks; over 3
    // layers it is 0.83, up to 1.
    assert_eq!(bound, [2 * TRACK, TRACK]);
}

fn stat(length: usize, pins: usize) -> NetStat {
    NetStat { length, pins }
}

#[test]
fn nets_go_by_pins_per_edge_then_fewer_pins() {
    let stats = [
        Some(stat(4, 2)), // 0.5
        Some(stat(6, 6)), // 1.0
        Some(stat(2, 2)), // 1.0, fewer pins than net 1
        None,
        Some(stat(4, 2)),  // 0.5, after net 0
        Some(stat(40, 3)), // 0.075
    ];
    assert_eq!(net_order(&stats, Faults::default()), vec![2, 1, 0, 4, 5]);
    let f = Faults {
        shortest_first: true,
        ..Faults::default()
    };
    assert_eq!(net_order(&stats, f), vec![2, 0, 4, 1, 5]);
}

#[test]
fn the_cycles_of_a_net_are_cut_and_its_pins_stay_joined() {
    // The square of tiles 6, 7, 11, 12 and a tail to tile 13.
    let mut edges = vec![2 * 7, 2 * 12 + 1, 2 * 12, 2 * 11 + 1, 2 * 13];
    edges.sort_unstable();
    let kept = remove_cycles(SIDE, &edges, &[6, 13]);
    assert_eq!(kept.len(), 4);
    assert!(kept.contains(&(2 * 13)));
    // Every tile of the net is still reached from tile 6.
    let mut reach = vec![6_usize];
    for _ in 0..5 {
        for &e in &kept {
            let (t, horizontal) = (e / 2, e % 2 == 0);
            let a = if horizontal { t - 1 } else { t - SIDE };
            if reach.contains(&a) && !reach.contains(&t) {
                reach.push(t);
            }
            if reach.contains(&t) && !reach.contains(&a) {
                reach.push(a);
            }
        }
    }
    reach.sort_unstable();
    assert_eq!(reach, vec![6, 7, 11, 12, 13]);
}

fn plane(nets: Vec<Net>) -> Plane {
    let n = SIDE * SIDE;
    Plane::new(
        SIDE,
        SIDE,
        &vec![20.0; n],
        &vec![20.0; n],
        nets,
        sc_route::nthu::plane::Faults::default(),
    )
}

fn pair(a: u32, b: u32) -> Net {
    Net {
        npins: 2,
        nodes: vec![a, b],
        tps: vec![Tp {
            a: 0,
            b: 1,
            route: vec![a, b],
        }],
    }
}

/// The overflow of the layer edges of tile `t` on layers 0 and 2, in tracks.
fn over(cur: &DemandMap, t: usize) -> [i64; 2] {
    let o = |l: usize| (i64::from(cur.get(l, t) / LEN) - 10).max(0);
    [o(0), o(2)]
}

fn run(nets: Vec<Net>, faults: Faults) -> DemandMap {
    let g = grid(5, 5, LAYERS, &[]);
    let p = plane(nets);
    let cur = DemandMap::new(LAYERS, SIDE * SIDE);
    assign_with(&g, &p, 0, &cur, 8, faults).unwrap();
    cur
}

#[test]
fn the_maximum_overflow_of_the_2d_result_is_kept() {
    // 22 nets over one edge of 20 tracks: 2 over, so a layer edge may have 1 and the two
    // together 2.
    let nets: Vec<Net> = (0..22).map(|_| pair(11, 12)).collect();
    let cur = run(nets.clone(), Faults::default());
    assert_eq!(over(&cur, 12), [1, 1]);
    // Without the maximum condition the first layer takes both.
    let f = Faults {
        no_max_condition: true,
        ..Faults::default()
    };
    assert_eq!(over(&run(nets, f), 12), [2, 0]);
}

#[test]
fn the_edges_that_close_a_cycle_get_no_layer() {
    let cycle = Net {
        npins: 2,
        nodes: vec![6, 12],
        tps: vec![
            Tp {
                a: 0,
                b: 1,
                route: vec![6, 7, 12],
            },
            Tp {
                a: 0,
                b: 1,
                route: vec![6, 11, 12],
            },
        ],
    };
    let total = |cur: &DemandMap| -> u32 {
        (0..LAYERS)
            .flat_map(|l| (0..SIDE * SIDE).map(move |t| (l, t)))
            .map(|(l, t)| cur.get(l, t))
            .sum()
    };
    assert_eq!(total(&run(vec![cycle.clone()], Faults::default())), 3 * LEN);
    let f = Faults {
        keep_cycles: true,
        ..Faults::default()
    };
    assert_eq!(total(&run(vec![cycle], f)), 4 * LEN);
}
