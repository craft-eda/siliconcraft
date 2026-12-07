#![allow(clippy::unwrap_used, reason = "test code")]

use super::*;
use crate::check::check;
use crate::file::{build, parse};
use crate::fixture::{MET1, MET2, die, err, geometry, port, ports, pt};
use crate::ports::{PortRules, bind};

fn rules(text: &str) -> PortRules {
    build(
        &parse(text, "r.toml").unwrap(),
        &ports(),
        1000,
        Some(&crate::fixture::request()),
    )
    .unwrap()
    .rules
}

const ASSIGN: Settings = Settings {
    method: Method::Assign,
    section_slots: 200,
};
const NEAREST: Settings = Settings {
    method: Method::Nearest,
    section_slots: 200,
};

/// A want of port `name` pulled to the point (x, y).
fn at(name: &str, x: i64, y: i64) -> Want {
    Want {
        port: port(name),
        anchor: Anchor::point(2 * x, 2 * y),
        limit: None,
    }
}

/// Runs the assignment under the rule text `text` with the fixed pins `fixed`; the points of
/// the result by port name.
fn run_with(
    text: &str,
    fixed: &[PinAt],
    wants: &[Want],
    s: &Settings,
) -> Result<(Outcome, Vec<(String, Point)>), Diagnostic> {
    let geo = geometry();
    let bound = bind(&rules(text), &geo, die(), &ports())?;
    let grid = geo.grid(die());
    let free = bound.free_slots(&grid, &geo, fixed);
    let out = assign(&geo, &grid, &bound, &ports(), fixed, &free, wants, s)?;
    let names = ports();
    let pts = out
        .pins
        .iter()
        .map(|a| (names[a.port].clone(), a.slot.at))
        .collect();
    Ok((out, pts))
}

fn run(wants: &[Want], s: &Settings) -> Vec<(String, Point)> {
    run_with("", &[], wants, s).unwrap().1
}

fn point_of(v: &[(String, Point)], name: &str) -> Point {
    v.iter().find(|p| p.0 == name).unwrap().1
}

/// The pins of an outcome as the check takes them, with the fixed pins.
fn pins_of(out: &Outcome, fixed: &[PinAt]) -> Vec<PinAt> {
    let mut v: Vec<PinAt> = out
        .pins
        .iter()
        .map(|a| PinAt {
            port: a.port,
            at: a.slot.at,
            layer: Some(a.slot.layer),
            shape: None,
        })
        .chain(fixed.iter().copied())
        .collect();
    v.sort_by_key(|p| p.port);
    v
}

#[test]
fn the_cost_is_the_half_perimeter_with_the_slot() {
    let a = Anchor {
        lo: [20, 40],
        hi: [60, 80],
    };
    // Inside the box in x, below it in y: the box grows to y = 0.
    assert_eq!(a.cost(pt(15, 0)), 40 + 80);
    // Left of it and inside in y.
    assert_eq!(a.cost(pt(0, 30)), 60 + 40);
    assert_eq!(Anchor::point(10, 0).cost(pt(5, 0)), 0);
    assert_eq!(Anchor::point(10, 0).cost(pt(10, 0)), 10);
}

#[test]
fn a_port_takes_the_slot_nearest_its_net() {
    for s in [ASSIGN, NEAREST] {
        let v = run(&[at("p0", 31, 5), at("p1", 100, 72)], &s);
        assert_eq!(point_of(&v, "p0"), pt(30, 0), "{s:?}");
        assert_eq!(point_of(&v, "p1"), pt(100, 70), "{s:?}");
    }
}

#[test]
fn the_exact_assignment_beats_the_greedy_one() {
    // Both want the left edge (one layer, slots at y = 10, ..., 90). p1 sits on y = 30, p0
    // between 30 and 40, nearer 30. In port order p0 takes 30 and p1 must move; the exact
    // assignment moves p0 to 40 for a lower sum.
    let wants = [at("p0", 0, 34), at("p1", 0, 30)];
    let near = run(&wants, &NEAREST);
    assert_eq!(point_of(&near, "p0"), pt(0, 30));
    assert_ne!(point_of(&near, "p1"), pt(0, 30));
    let exact = run(&wants, &ASSIGN);
    assert_eq!(point_of(&exact, "p0"), pt(0, 40));
    assert_eq!(point_of(&exact, "p1"), pt(0, 30));
    let sum = |s: &Settings| -> i64 {
        run_with("", &[], &wants, s)
            .unwrap()
            .0
            .pins
            .iter()
            .map(|a| a.cost)
            .sum()
    };
    assert_eq!(sum(&ASSIGN), 2 * 6);
    assert_eq!(sum(&NEAREST), 2 * (4 + 10));
}

#[test]
fn sections_cut_each_edge_into_near_equal_runs() {
    // 18 slots on the bottom and top edges (two layers), 9 on the left and right edges.
    let s = |per| Settings {
        method: Method::Assign,
        section_slots: per,
    };
    let count = |per| {
        run_with("", &[], &[at("p0", 50, 0)], &s(per))
            .unwrap()
            .0
            .sections
    };
    assert_eq!(count(200), 4);
    assert_eq!(count(9), 2 + 1 + 2 + 1);
    assert_eq!(count(4), 5 + 3 + 5 + 3);
    assert_eq!(count(1), 54);
}

#[test]
fn a_full_section_sends_the_next_port_to_the_next_best_section() {
    // Sections of 3 left-edge slots: {90, 80, 70}, {60, 50, 40}, {30, 20, 10}. Four ports
    // want y = 70; the fourth finds the first section (cost 10 at its middle, 80) full and
    // goes to the next best, the middle one (cost 20 at 50), where 60 is nearest.
    let s = Settings {
        method: Method::Assign,
        section_slots: 3,
    };
    let wants = [
        at("p0", 0, 70),
        at("p1", 0, 70),
        at("p2", 0, 70),
        at("p3", 0, 70),
    ];
    let v = run_with("", &[], &wants, &s).unwrap().1;
    let mut ys: Vec<i32> = v.iter().map(|p| p.1.y).collect();
    ys.sort_unstable();
    assert!(v.iter().all(|p| p.1.x == 0), "{v:?}");
    assert_eq!(ys, [60, 70, 80, 90]);
}

#[test]
fn a_port_goes_to_the_section_of_its_cheapest_slot() {
    // Sections of at most 5 left-edge slots: {90, 80, 70, 60} and {50, 40, 30, 20, 10}. A port
    // at y = 52 is nearest 50; by the middle slots (70 and 30) the first section would look
    // cheaper and the port would end at 60.
    let s = Settings {
        method: Method::Assign,
        section_slots: 5,
    };
    let v = run_with("", &[], &[at("p0", 0, 52)], &s).unwrap().1;
    assert_eq!(point_of(&v, "p0"), pt(0, 50));
}

#[test]
fn every_port_gets_its_own_slot_and_the_result_is_clean() {
    let names = ports();
    let wants: Vec<Want> = (0..names.len())
        .map(|i| {
            let i = i64::try_from(i).unwrap();
            Want {
                port: usize::try_from(i).unwrap(),
                anchor: Anchor::point(2 * (50 + i % 3), 2 * (40 + i % 5)),
                limit: None,
            }
        })
        .collect();
    for s in [ASSIGN, NEAREST] {
        let (out, _) = run_with("", &[], &wants, &s).unwrap();
        assert_eq!(out.pins.len(), names.len());
        let mut idx: Vec<u64> = out.pins.iter().map(|a| a.slot.index).collect();
        idx.sort_unstable();
        idx.dedup();
        assert_eq!(idx.len(), names.len(), "two ports in one slot");
        let geo = geometry();
        let bound = bind(&PortRules::default(), &geo, die(), &names).unwrap();
        let r = check(&bound, &geo, &names, &pins_of(&out, &[]));
        assert!(r.clean(), "{:?}", r.errors());
    }
}

#[test]
fn an_ordered_group_takes_a_run_in_list_order() {
    // d[3] wants the far right and d[0] the far left; the list order wins.
    let text = "[[group]]\nname = \"bus\"\nports = [\"d[0]\", \"d[1]\", \"d[2]\", \"d[3]\"]\nordered = true\n";
    let wants = [
        at("d[0]", 80, 0),
        at("d[1]", 60, 0),
        at("d[2]", 40, 0),
        at("d[3]", 20, 0),
        at("p0", 50, 0),
    ];
    let (out, v) = run_with(text, &[], &wants, &ASSIGN).unwrap();
    let geo = geometry();
    let bound = bind(&rules(text), &geo, die(), &ports()).unwrap();
    let r = check(&bound, &geo, &ports(), &pins_of(&out, &[]));
    let bad: Vec<_> = r
        .kinds
        .iter()
        .filter(|k| k.count > 0 && k.code != codes::MISSING)
        .collect();
    assert!(bad.is_empty(), "{bad:?}");
    let x: Vec<i32> = (0..4).map(|i| point_of(&v, &format!("d[{i}]")).x).collect();
    assert!(x.windows(2).all(|w| w[0] <= w[1]), "{x:?}");
    assert!(v.iter().all(|p| p.1.y == 0), "{v:?}");
}

#[test]
fn an_unordered_group_follows_its_targets() {
    let text = "[[group]]\nname = \"bus\"\nports = [\"d[0]\", \"d[1]\", \"d[2]\", \"d[3]\"]\nordered = false\n";
    let wants = [
        at("d[0]", 0, 80),
        at("d[1]", 0, 60),
        at("d[2]", 0, 40),
        at("d[3]", 0, 20),
    ];
    let (out, v) = run_with(text, &[], &wants, &ASSIGN).unwrap();
    // Four consecutive left-edge slots, d[0] highest: the targets' order down the edge.
    let y: Vec<i32> = (0..4).map(|i| point_of(&v, &format!("d[{i}]")).y).collect();
    // The runs 70..40 and 60..30 both cost 40; the first in slot order (down the left edge)
    // wins.
    assert_eq!(y, [70, 60, 50, 40]);
    assert!(v.iter().all(|p| p.1.x == 0), "{v:?}");
    let cost: i64 = out.pins.iter().map(|a| a.cost).sum();
    assert_eq!(cost, 2 * 40);
}

#[test]
fn a_group_does_not_straddle_a_fixed_pin() {
    // A fixed pin at y = 50 on the left edge: the group of four that wants y = 50 must sit on
    // one side of it.
    let text = "[[group]]\nname = \"bus\"\nports = [\"d[0]\", \"d[1]\", \"d[2]\", \"d[3]\"]\nordered = false\n";
    let fixed = [PinAt {
        port: port("p9"),
        at: pt(0, 50),
        layer: Some(MET2),
        shape: None,
    }];
    let wants: Vec<Want> = (0..4).map(|i| at(&format!("d[{i}]"), 0, 50)).collect();
    let (out, v) = run_with(text, &fixed, &wants, &ASSIGN).unwrap();
    let y: Vec<i32> = v.iter().map(|p| p.1.y).collect();
    assert!(
        y.iter().all(|&y| y > 50) || y.iter().all(|&y| y < 50),
        "{y:?}"
    );
    let geo = geometry();
    let bound = bind(&rules(text), &geo, die(), &ports()).unwrap();
    let r = check(&bound, &geo, &ports(), &pins_of(&out, &fixed));
    assert_eq!(
        r.kinds
            .iter()
            .find(|k| k.code == codes::GROUP_APART)
            .unwrap()
            .count,
        0
    );
}

#[test]
fn a_mirrored_pair_sits_across_the_boundary() {
    let text = "[[mirror]]\nports = [\"tx_p\", \"tx_n\"]\n";
    let wants = [at("tx_p", 20, 0), at("tx_n", 40, 100)];
    let (out, v) = run_with(text, &[], &wants, &ASSIGN).unwrap();
    let (a, b) = (point_of(&v, "tx_p"), point_of(&v, "tx_n"));
    assert_eq!(a.x, b.x);
    assert_eq!((a.y, b.y), (0, 100));
    assert!((20..=40).contains(&a.x), "{a:?}");
    let geo = geometry();
    let bound = bind(&rules(text), &geo, die(), &ports()).unwrap();
    let r = check(&bound, &geo, &ports(), &pins_of(&out, &[]));
    assert_eq!(
        r.kinds
            .iter()
            .find(|k| k.code == codes::MIRROR)
            .unwrap()
            .count,
        0
    );
}

#[test]
fn a_pair_with_a_fixed_member_takes_the_slot_across_from_it() {
    let text = "[[mirror]]\nports = [\"tx_p\", \"tx_n\"]\n";
    let fixed = [PinAt {
        port: port("tx_p"),
        at: pt(0, 70),
        layer: Some(MET2),
        shape: None,
    }];
    let v = run_with(text, &fixed, &[at("tx_n", 50, 0)], &ASSIGN)
        .unwrap()
        .1;
    assert_eq!(point_of(&v, "tx_n"), pt(100, 70));
}

#[test]
fn an_edge_interval_and_a_layer_rule_hold_against_the_cost() {
    // p0 wants the bottom edge but must be on the left edge from 60 to 80; p1 wants x = 30 on
    // the bottom but must be on met1. p2 wants the same point on any layer: the exact
    // assignment gives p1 the met1 slot at 30, the nearest method in want order gives it p2.
    let text = "[[region]]\nports = [\"p0\"]\nedge = \"left\"\nfrom_um = 0.06\nto_um = 0.08\n[[layer]]\nports = [\"p1\"]\nlayers = [\"met1\"]\n";
    for s in [ASSIGN, NEAREST] {
        let wants = [at("p0", 50, 0), at("p2", 30, 0), at("p1", 30, 0)];
        let (out, v) = run_with(text, &[], &wants, &s).unwrap();
        assert_eq!(point_of(&v, "p0"), pt(0, 60), "{s:?}");
        let p1 = out.pins.iter().find(|a| a.port == port("p1")).unwrap();
        assert_eq!(p1.slot.layer, MET1, "{s:?}");
        let want = if s == ASSIGN { pt(30, 0) } else { pt(20, 0) };
        assert_eq!(p1.slot.at, want, "{s:?}");
    }
}

#[test]
fn a_section_counts_only_the_slots_of_the_region_as_room() {
    // Sections of 3 left-edge slots: {90, 80, 70}, {60, 50, 40}, {30, 20, 10}. Three ports must
    // be on the left edge from 30 to 50 and want y = 45. The middle section is cheapest and has
    // three slots, but only 50 and 40 are in the region: the third port goes to 30.
    let text = "[[region]]\nports = [\"p0\", \"p1\", \"p2\"]\nedge = \"left\"\nfrom_um = 0.03\nto_um = 0.05\n";
    let s = Settings {
        method: Method::Assign,
        section_slots: 3,
    };
    let wants = [at("p0", 0, 45), at("p1", 0, 45), at("p2", 0, 45)];
    let v = run_with(text, &[], &wants, &s).unwrap().1;
    let mut ys: Vec<i32> = v.iter().map(|p| p.1.y).collect();
    ys.sort_unstable();
    assert!(v.iter().all(|p| p.1.x == 0), "{v:?}");
    assert_eq!(ys, [30, 40, 50]);
}

#[test]
fn a_port_with_a_region_moves_a_free_port_to_another_section() {
    // p0, p1 and p2 have no rule and fill the middle section {60, 50, 40}; p3 may only take 40.
    // The section step moves one of them to the next section of the same cost, {90, 80, 70}, so
    // every port gets a slot.
    let text = "[[region]]\nports = [\"p3\"]\nedge = \"left\"\nfrom_um = 0.035\nto_um = 0.045\n";
    let s = Settings {
        method: Method::Assign,
        section_slots: 3,
    };
    let wants = [
        at("p0", 0, 50),
        at("p1", 0, 50),
        at("p2", 0, 50),
        at("p3", 0, 50),
    ];
    let v = run_with(text, &[], &wants, &s).unwrap().1;
    assert_eq!(point_of(&v, "p3"), pt(0, 40));
    let mut ys: Vec<i32> = v.iter().map(|p| p.1.y).collect();
    ys.sort_unstable();
    assert_eq!(ys, [40, 50, 60, 70]);
}

#[test]
fn a_move_limit_keeps_a_pin_near_where_it_was() {
    // p0 wants the top right; with a limit of 20 from (0, 30) it stays within 20 of it.
    let limited = Want {
        limit: Some(Limit {
            at: pt(0, 30),
            max: 20,
        }),
        ..at("p0", 90, 100)
    };
    for s in [ASSIGN, NEAREST] {
        let v = run(&[limited], &s);
        assert_eq!(point_of(&v, "p0"), pt(0, 50), "{s:?}");
    }
    let free = run(&[at("p0", 90, 100)], &ASSIGN);
    assert_eq!(point_of(&free, "p0").y, 100);
}

#[test]
fn too_many_ports_is_pin0004() {
    let geo = geometry();
    let bound = bind(&PortRules::default(), &geo, die(), &ports()).unwrap();
    let grid = geo.grid(die());
    let free: Vec<u64> = (0..3).collect();
    let wants = [
        at("p0", 0, 0),
        at("p1", 0, 0),
        at("p2", 0, 0),
        at("p3", 0, 0),
    ];
    let (code, msg) = err(assign(
        &geo,
        &grid,
        &bound,
        &ports(),
        &[],
        &free,
        &wants,
        &ASSIGN,
    ));
    assert_eq!(code, "PIN0004");
    assert!(msg.starts_with("4 ports need as many pin slots"), "{msg}");
}

#[test]
fn no_slot_left_is_pin0038_naming_the_port() {
    // A move limit of 0 from a point that is no slot leaves p3 nothing.
    let w = Want {
        limit: Some(Limit {
            at: pt(0, 35),
            max: 0,
        }),
        ..at("p3", 0, 35)
    };
    for s in [ASSIGN, NEAREST] {
        let (code, msg) = err(run_with("", &[], &[w], &s));
        assert_eq!(code, "PIN0038", "{s:?}");
        assert!(msg.starts_with("port p3 has no free slot left"), "{msg}");
    }
    // A group of four on an edge interval with three slots.
    let text = "[[group]]\nname = \"bus\"\nports = [\"d[0]\", \"d[1]\", \"d[2]\", \"d[3]\"]\nordered = false\n[[region]]\ngroups = [\"bus\"]\nedge = \"left\"\nfrom_um = 0.0\nto_um = 0.035\n";
    let wants: Vec<Want> = (0..4).map(|i| at(&format!("d[{i}]"), 0, 20)).collect();
    let r = (|| {
        let geo = geometry();
        let bound = bind(&rules(text), &geo, die(), &ports())?;
        let grid = geo.grid(die());
        let free = bound.free_slots(&grid, &geo, &[]);
        assign(&geo, &grid, &bound, &ports(), &[], &free, &wants, &ASSIGN)
    })();
    let (code, msg) = err(r);
    assert_eq!(code, "PIN0038");
    assert!(msg.starts_with("group bus has 4 ports to place"), "{msg}");
}

#[test]
fn the_result_does_not_depend_on_the_thread_count() {
    let names = ports();
    let wants: Vec<Want> = (0..names.len())
        .map(|i| {
            let i = i64::try_from(i).unwrap();
            Want {
                port: usize::try_from(i).unwrap(),
                anchor: Anchor::point(2 * ((i * 37) % 100), 2 * ((i * 53) % 100)),
                limit: None,
            }
        })
        .collect();
    let text = "[[group]]\nname = \"bus\"\nports = [\"d[0]\", \"d[1]\", \"d[2]\", \"d[3]\"]\nordered = false\n[[mirror]]\nports = [\"tx_p\", \"tx_n\"]\n";
    let at_threads = |n: usize| {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap();
        pool.install(|| {
            let s = Settings {
                method: Method::Assign,
                section_slots: 5,
            };
            run_with(text, &[], &wants, &s).unwrap().0
        })
    };
    let one = at_threads(1);
    assert_eq!(one.pins.len(), names.len());
    for n in [2, 4, 8] {
        assert_eq!(at_threads(n), one, "{n} threads");
    }
}
