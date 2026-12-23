//! The tree source of the global route step: the engine decides it, in one place.

use sc_core::geom::Point;
use sc_route::{TopologySource, global_topology};
use sc_steiner::{Lut, SteinerKnobs, Tree, steiner};

/// `n` pins from a fixed generator (a net of distinct points is not needed: the pin IDs differ).
fn pins(n: usize) -> Vec<Point> {
    let mut s = 0x2545_F491_4F6C_DD1D_u64;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        i32::try_from(s % 10_000).unwrap()
    };
    (0..n)
        .map(|_| Point {
            x: next(),
            y: next(),
        })
        .collect()
}

fn expect(pins: &[Point], knobs: &SteinerKnobs) -> Tree {
    let ids: Vec<(Point, u32)> = pins
        .iter()
        .enumerate()
        .map(|(k, &p)| (p, u32::try_from(k).unwrap()))
        .collect();
    steiner(&ids, knobs, Lut::load().unwrap())
}

#[test]
fn nthu_builds_flute_trees_above_the_degree_of_the_estimate_and_maze_does_not() {
    let p = pins(40);
    let mut buf = Vec::new();
    let nthu = global_topology("nthu", 11, 0.45)
        .unwrap()
        .tree(&p, &mut buf);
    let maze = global_topology("maze", 11, 0.45)
        .unwrap()
        .tree(&p, &mut buf);
    let flute = expect(&p, &SteinerKnobs::min_length());
    let pd = expect(&p, &SteinerKnobs::new(11, 0.45));
    assert_eq!(nthu.length(), flute.length());
    assert_eq!(
        (nthu.nodes, nthu.edges),
        (flute.nodes.clone(), flute.edges.clone())
    );
    assert_eq!(maze.length(), pd.length());
    assert_eq!(
        (maze.nodes, maze.edges),
        (pd.nodes.clone(), pd.edges.clone())
    );
    assert!(
        flute.length() < pd.length(),
        "{} {}",
        flute.length(),
        pd.length()
    );
}

#[test]
fn small_nets_get_the_same_tree_with_both_engines() {
    let p = pins(9);
    let mut buf = Vec::new();
    let a = global_topology("nthu", 11, 0.45)
        .unwrap()
        .tree(&p, &mut buf);
    let b = global_topology("maze", 11, 0.45)
        .unwrap()
        .tree(&p, &mut buf);
    assert_eq!((a.nodes, a.edges), (b.nodes, b.edges));
}

/// A net of thousands of pins (a clock or a reset) builds with the net breaking of FLUTE.
#[test]
fn a_net_of_thousands_of_pins_gets_a_flute_tree() {
    let p = pins(5000);
    let mut buf = Vec::new();
    let t0 = std::time::Instant::now();
    let t = global_topology("nthu", 11, 0.45)
        .unwrap()
        .tree(&p, &mut buf);
    eprintln!("5000 pins: {:?}", t0.elapsed());
    assert!(t.nodes.len() >= 5000);
    assert_eq!(t.length(), expect(&p, &SteinerKnobs::min_length()).length());
}
