#![allow(clippy::unwrap_used, reason = "test code")]

use super::*;
use crate::file::{build, parse};
use crate::fixture::{MET1, MET2, MET3, die, err, geometry, port, ports, pt, request};

fn rules(text: &str) -> PortRules {
    build(
        &parse(text, "r.toml").unwrap(),
        &ports(),
        1000,
        Some(&request()),
    )
    .unwrap()
    .rules
}

fn bound(text: &str) -> Bound {
    bind(&rules(text), &geometry(), die(), &ports()).unwrap()
}

fn slot(edge: Edge, x: i32, y: i32, layer: LayerId) -> Slot {
    Slot {
        index: 0,
        at: pt(x, y),
        edge,
        layer,
    }
}

#[test]
fn an_interval_is_measured_from_the_lower_left_corner() {
    let b = Rect {
        lo: pt(100, 200),
        hi: pt(500, 600),
    };
    let iv = |edge| {
        Interval {
            edge,
            from: 10,
            to: 20,
        }
        .on(b)
    };
    assert_eq!((iv(Edge::Bottom).from, iv(Edge::Bottom).to), (110, 120));
    assert_eq!((iv(Edge::Top).from, iv(Edge::Top).to), (110, 120));
    assert_eq!((iv(Edge::Left).from, iv(Edge::Left).to), (210, 220));
    assert_eq!((iv(Edge::Right).from, iv(Edge::Right).to), (210, 220));
    let i = iv(Edge::Left);
    assert!(i.contains(Edge::Left, 210) && i.contains(Edge::Left, 220));
    assert!(!i.contains(Edge::Left, 209) && !i.contains(Edge::Left, 221));
    assert!(!i.contains(Edge::Right, 215));
}

#[test]
fn bind_ties_ports_and_layers() {
    let b = bound(
        "[[group]]\nname = \"g\"\nports = [\"d[1]\", \"d[0]\"]\nordered = true\n[[mirror]]\nports = [\"tx_p\", \"tx_n\"]\n[[layer]]\nports = [\"p3\"]\nlayers = [\"met3\"]\n[[region]]\nports = [\"p2\"]\nedge = \"left\"\nfrom_um = 0.0\nto_um = 0.05\n",
    );
    assert_eq!(b.groups[0].ports, [port("d[1]"), port("d[0]")]);
    assert_eq!(b.port_rules[port("d[0]")].group, Some(0));
    assert_eq!(b.mirrors, [(port("tx_p"), port("tx_n"))]);
    assert_eq!(b.port_rules[port("tx_n")].mirror, Some(0));
    assert_eq!(b.layer_sets, [vec![MET3]]);
    assert_eq!(b.port_rules[port("p3")].layers, Some(0));
    assert_eq!(b.region_ports, [vec![port("p2")]]);
    assert_eq!(b.port_rules[port("p1")], PortRule::default());
}

#[test]
fn bind_refuses_a_port_that_is_gone_and_a_layer_out_of_the_lists() {
    let r = rules("[[group]]\nname = \"g\"\nports = [\"p0\", \"p1\"]\nordered = false\n");
    let fewer: Vec<String> = ports().into_iter().filter(|p| p != "p1").collect();
    let (code, msg) = err(bind(&r, &geometry(), die(), &fewer));
    assert_eq!(code, "PIN0009");
    assert_eq!(
        msg,
        "group g names port p1, which the top module does not have; set the pin rules again"
    );
    let r = PortRules {
        layers: vec![LayerRule {
            ports: vec!["p0".into()],
            layers: vec!["met4".into()],
        }],
        ..PortRules::default()
    };
    let (code, msg) = err(bind(&r, &geometry(), die(), &ports()));
    assert_eq!(code, "PIN0013");
    assert!(
        msg.starts_with("a layer rule names met4, which is in neither pin layer list"),
        "{msg}"
    );
}

#[test]
fn allows_tests_the_exclusion_the_interval_and_the_layer() {
    let b = bound(
        "[[exclude]]\nedge = \"bottom\"\nfrom_um = 0.0\nto_um = 0.02\n[[region]]\nports = [\"p0\"]\nedge = \"left\"\nfrom_um = 0.03\nto_um = 0.05\n[[layer]]\nports = [\"p1\"]\nlayers = [\"met3\"]\n",
    );
    let p2 = port("p2");
    // The exclusion holds for every port, both ends included.
    assert!(!b.allows(p2, &slot(Edge::Bottom, 20, 0, MET1)));
    assert!(b.allows(p2, &slot(Edge::Bottom, 30, 0, MET1)));
    assert!(b.allows(p2, &slot(Edge::Top, 20, 100, MET1)));
    // The interval of p0.
    let p0 = port("p0");
    assert!(b.allows(p0, &slot(Edge::Left, 0, 30, MET2)));
    assert!(b.allows(p0, &slot(Edge::Left, 0, 50, MET2)));
    assert!(!b.allows(p0, &slot(Edge::Left, 0, 60, MET2)));
    assert!(!b.allows(p0, &slot(Edge::Right, 100, 40, MET2)));
    // The layer of p1.
    let p1 = port("p1");
    assert!(b.allows(p1, &slot(Edge::Top, 50, 100, MET3)));
    assert!(!b.allows(p1, &slot(Edge::Top, 50, 100, MET1)));
}

#[test]
fn free_slots_leave_out_exclusions_and_the_spacing_of_fixed_pins() {
    let geo = geometry();
    let grid = geo.grid(die());
    // Bottom: 18 slots (10..90 on met1 and met3), right 9, top 18, left 9.
    assert_eq!(grid.len(), 54);
    let b = bound("[[exclude]]\nedge = \"bottom\"\nfrom_um = 0.0\nto_um = 0.02\n");
    let free = b.free_slots(&grid, &geo, &[]);
    // 10 and 20 on both layers are out.
    assert_eq!(free.len(), 50);
    assert_eq!(free[0], 4);
    // A fixed pin on met1 at 50 holds the met1 slots closer than one track (just 50); one at
    // 52 (off track) holds 50 and 60 (distance 2 and 8); met3 keeps its slots.
    let fixed = [PinAt {
        port: 0,
        at: pt(52, 0),
        layer: Some(MET1),
        shape: None,
    }];
    let free = b.free_slots(&grid, &geo, &fixed);
    assert_eq!(free.len(), 48);
    let pos: Vec<(i32, LayerId)> = free
        .iter()
        .map(|&i| grid.get(i).unwrap())
        .filter(|s| s.edge == Edge::Bottom)
        .map(|s| (s.at.x, s.layer))
        .collect();
    assert!(!pos.contains(&(50, MET1)) && !pos.contains(&(60, MET1)));
    assert!(pos.contains(&(50, MET3)) && pos.contains(&(40, MET1)) && pos.contains(&(70, MET1)));
    // A fixed pin off the edges holds nothing.
    let off = [PinAt {
        port: 0,
        at: pt(50, 50),
        layer: Some(MET1),
        shape: None,
    }];
    assert_eq!(b.free_slots(&grid, &geo, &off).len(), 50);
}

#[test]
fn an_interval_with_fewer_slots_than_ports_is_pin0016() {
    let geo = geometry();
    let grid = geo.grid(die());
    // The left edge has met2 only: 30, 40 and 50 are three slots.
    let ok = bound(
        "[[region]]\nports = [\"p0\", \"p1\", \"p2\"]\nedge = \"left\"\nfrom_um = 0.03\nto_um = 0.05\n",
    );
    assert_eq!(ok.check_region_slots(&grid, &geo), Ok(()));
    let short = bound(
        "[[region]]\nports = [\"p0\", \"p1\", \"p2\", \"p3\"]\nedge = \"left\"\nfrom_um = 0.03\nto_um = 0.05\n",
    );
    let (code, msg) = err(short.check_region_slots(&grid, &geo));
    assert_eq!(code, "PIN0016");
    assert_eq!(
        msg,
        "edge interval rule 1 (left edge from 30 to 50 DBU) has 4 ports and 3 slots on the layers they may use (met2), outside the excluded intervals, at a spacing of 1 tracks; widen the interval, add layers, lower io_min_spacing_tracks or move ports to another rule"
    );
    // On the bottom edge both vertical layers count, unless a layer rule narrows them, and an
    // exclusion takes slots away.
    let both = bound(
        "[[region]]\nports = [\"p0\", \"p1\", \"p2\", \"p3\"]\nedge = \"bottom\"\nfrom_um = 0.03\nto_um = 0.04\n",
    );
    assert_eq!(both.check_region_slots(&grid, &geo), Ok(()));
    let one = bound(
        "[[region]]\nports = [\"p0\", \"p1\", \"p2\", \"p3\"]\nedge = \"bottom\"\nfrom_um = 0.03\nto_um = 0.04\n[[layer]]\nports = [\"p0\", \"p1\", \"p2\", \"p3\"]\nlayers = [\"met1\"]\n",
    );
    assert_eq!(err(one.check_region_slots(&grid, &geo)).0, "PIN0016");
    let cut = bound(
        "[[region]]\nports = [\"p0\", \"p1\", \"p2\", \"p3\"]\nedge = \"bottom\"\nfrom_um = 0.03\nto_um = 0.04\n[[exclude]]\nedge = \"bottom\"\nfrom_um = 0.035\nto_um = 0.045\n",
    );
    assert_eq!(err(cut.check_region_slots(&grid, &geo)).0, "PIN0016");
}
