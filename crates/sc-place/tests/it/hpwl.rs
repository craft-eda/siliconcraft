//! Exact HPWL: hand values, the contest convention, one-pin nets, orientation and determinism.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "tests"
)]

use crate::common;

use common::{Parts, design, inst, load_db, model, nets as nets_text, nodes, obj, pl, scl};
use craft_core::geom::{Orient, Point, Rect};
use craft_db::PlaceStatus;
use craft_kernel::run_at;
use sc_place::{hpwl, hpwl_f64, hpwl_per_net, hpwl_split};

fn four_cells() -> Parts {
    Parts {
        nodes: nodes(&[
            ("a", 2, 2, false),
            ("b", 2, 2, false),
            ("c", 2, 2, false),
            ("d", 2, 2, false),
        ]),
        nets: nets_text(&[
            &[("a", 0.0, 0.0), ("b", 0.0, 0.0), ("c", 0.0, 0.0)],
            &[("b", 1.0, -1.0), ("d", -1.0, 0.0)],
            &[("a", 0.0, 0.0)],
            &[("c", 0.0, 0.0), ("d", 0.0, 0.0)],
        ]),
        pl: pl(&[
            ("a", 0, 0, false),
            ("b", 10, 4, false),
            ("c", 3, 8, false),
            ("d", 7, 2, false),
        ]),
        scl: scl(&[(0, 2, 1, 0, 40)]),
    }
}

#[test]
fn hpwl_hand_value() {
    let db = design(&four_cells());
    let (m, _) = model(&db);
    let (pos, orient) = (m.objs.at.clone(), m.objs.orient.clone());
    // Cell centres are the lower-left corner plus (1, 1).
    // n0: a (1,1), b (11,5), c (4,9): width 10, height 8.
    // n1: b + (1,-1) = (12,4), d (8,3) + (-1,0) = (7,3): width 5, height 1.
    // n2: one pin.
    // n3: c (4,9), d (8,3): width 4, height 6.
    // The values are doubled.
    assert_eq!(hpwl_per_net(&m, &pos, &orient), [36, 12, 0, 20]);
    let h = hpwl(&m, &pos, &orient);
    assert_eq!(h.twice_dbu, 68);
    assert_eq!(h.whole_dbu(), Some(34));
    assert_eq!(h.dbu(), 34.0);
    let xs: Vec<f64> = pos.iter().map(|p| f64::from(p.x)).collect();
    let ys: Vec<f64> = pos.iter().map(|p| f64::from(p.y)).collect();
    assert_eq!(hpwl_f64(&m, &xs, &ys, &orient), 34.0);

    // Moving a by 5 to the right shortens n0 to width 7 and leaves the others: 15 + 6 + 0 + 10.
    let mut moved = pos.clone();
    moved[obj(&m, "a")] = Point { x: 5, y: 0 };
    assert_eq!(hpwl(&m, &moved, &orient).whole_dbu(), Some(31));
}

#[test]
fn one_pin_net_is_zero() {
    let db = design(&four_cells());
    let (m, _) = model(&db);
    let mut pos = m.objs.at.clone();
    // Wherever the only pin of n2 goes, the net stays at 0.
    pos[obj(&m, "a")] = Point { x: 30, y: 30 };
    assert_eq!(hpwl_per_net(&m, &pos, &m.objs.orient)[2], 0);
}

#[test]
fn non_finite_position_gives_nan() {
    let db = design(&four_cells());
    let (m, _) = model(&db);
    let pos = m.objs.at.clone();
    let o = &m.objs.orient;
    let mut xs: Vec<f64> = pos.iter().map(|p| f64::from(p.x)).collect();
    let ys: Vec<f64> = pos.iter().map(|p| f64::from(p.y)).collect();
    xs[obj(&m, "b")] = f64::NAN;
    assert!(hpwl_f64(&m, &xs, &ys, o).is_nan());
    xs[obj(&m, "b")] = f64::INFINITY;
    assert!(hpwl_f64(&m, &xs, &ys, o).is_nan());
}

#[test]
fn hpwl_f64_sums_fractions_exactly_to_the_resolution() {
    let db = design(&four_cells());
    let (m, _) = model(&db);
    let pos = m.objs.at.clone();
    let mut xs: Vec<f64> = pos.iter().map(|p| f64::from(p.x)).collect();
    let ys: Vec<f64> = pos.iter().map(|p| f64::from(p.y)).collect();
    // Move a left by 0.25: n0 grows by 0.25 (a is the left end), the others do not change.
    xs[obj(&m, "a")] -= 0.25;
    assert_eq!(hpwl_f64(&m, &xs, &ys, &m.objs.orient), 34.25);
}

/// The contest's rule, written from the text of `hpwl.pl`: a pin is at the node's lower-left
/// corner (`.pl`) plus half its size plus the offset (`.nets`), the orientation is ignored, and
/// a net is the width plus the height of its pin box. It reads the files as text.
fn contest_hpwl(nodes_txt: &str, nets_txt: &str, pl_txt: &str) -> f64 {
    use std::collections::HashMap;
    let mut size = HashMap::new();
    for l in nodes_txt.lines().filter(|l| l.starts_with('\t')) {
        let f: Vec<&str> = l.split_whitespace().collect();
        size.insert(
            f[0],
            (f[1].parse::<f64>().unwrap(), f[2].parse::<f64>().unwrap()),
        );
    }
    let mut at = HashMap::new();
    for l in pl_txt.lines().skip(1) {
        let f: Vec<&str> = l.split_whitespace().collect();
        at.insert(
            f[0],
            (f[1].parse::<f64>().unwrap(), f[2].parse::<f64>().unwrap()),
        );
    }
    let mut total = 0.0;
    let mut pins: Vec<(f64, f64)> = Vec::new();
    let mut flush = |pins: &mut Vec<(f64, f64)>| {
        if pins.len() > 1 {
            let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
            for &(x, y) in pins.iter() {
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
            total += (x1 - x0) + (y1 - y0);
        }
        pins.clear();
    };
    for l in nets_txt.lines() {
        if l.starts_with("NetDegree") {
            flush(&mut pins);
        } else if l.starts_with('\t') {
            let f: Vec<&str> = l.split_whitespace().collect();
            let (w, h) = size[f[0]];
            let (x, y) = at[f[0]];
            let (ox, oy) = (f[3].parse::<f64>().unwrap(), f[4].parse::<f64>().unwrap());
            pins.push((x + w / 2.0 + ox, y + h / 2.0 + oy));
        }
    }
    flush(&mut pins);
    total
}

#[test]
fn hpwl_matches_contest_convention() {
    // Odd sizes: the centre is on a half unit and the offsets are half units that cancel it.
    let parts = Parts {
        nodes: nodes(&[
            ("u", 3, 5, false),
            ("v", 5, 3, false),
            ("w", 2, 2, false),
            ("t", 1, 1, true),
        ]),
        nets: nets_text(&[
            &[("u", 0.5, -1.5), ("v", -2.5, 1.5), ("w", 1.0, -1.0)],
            &[("v", 2.5, -0.5), ("t", 0.5, 0.5), ("u", -1.5, 2.5)],
            &[("w", 0.0, 0.0), ("t", 0.5, 0.5)],
        ]),
        pl: pl(&[
            ("u", 10, 20, false),
            ("v", 30, 10, false),
            ("w", 7, 33, false),
            ("t", 41, 2, true),
        ]),
        scl: scl(&[(0, 2, 1, 0, 100)]),
    };
    let want = contest_hpwl(&parts.nodes, &parts.nets, &parts.pl);
    let db = design(&parts);
    let (m, _) = model(&db);
    let got = hpwl(&m, &m.objs.at, &m.objs.orient);
    assert!(want > 0.0);
    // Every value is a whole number, so the contest sum is exact in f64.
    assert_eq!(got.dbu(), want);
    assert_eq!(want.fract(), 0.0);
}

#[test]
fn orientation_moves_pins_where_hpwl_pl_does_not() {
    // The model applies the orientation to the pin offset; `hpwl.pl` ignores it. On the contest
    // data every node is `N`, so both agree there. Here a mirrored cell shows the difference.
    let parts = Parts {
        nodes: nodes(&[("a", 10, 4, false), ("b", 2, 4, false)]),
        nets: nets_text(&[&[("a", -4.0, 0.0), ("b", 0.0, 0.0)]]),
        pl: pl(&[("a", 0, 0, false), ("b", 20, 0, false)]),
        scl: scl(&[(0, 4, 1, 0, 40)]),
    };
    let mut db = design(&parts);
    let (m, _) = model(&db);
    // a's pin at x = 5 - 4 = 1; b's pin at x = 21.
    assert_eq!(hpwl(&m, &m.objs.at, &m.objs.orient).dbu(), 20.0);
    let a = inst(&db, "a");
    let mut t = db.begin();
    t.place(a, Point { x: 0, y: 0 }, Orient::FN, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("flip");
    let (m, _) = model(&db);
    // Mirrored about the y axis, a's pin is at x = 9.
    assert_eq!(hpwl(&m, &m.objs.at, &m.objs.orient).dbu(), 12.0);
}

#[test]
fn fs_cell_with_an_off_centre_pin_follows_the_orientation() {
    // a is 10 by 4 with its pin 4 left and 1 above the centre: from the lower-left corner, (1, 3).
    // b is 2 by 4 at (20, 4) with its pin on the centre: (21, 6).
    let parts = Parts {
        nodes: nodes(&[("a", 10, 4, false), ("b", 2, 4, false)]),
        nets: nets_text(&[&[("a", -4.0, 1.0), ("b", 0.0, 0.0)]]),
        pl: pl(&[("a", 0, 0, false), ("b", 20, 4, false)]),
        scl: scl(&[(0, 4, 1, 0, 40), (4, 4, 1, 0, 40)]),
    };
    let (m, _) = model(&design(&parts));
    let (pos, mut orient) = (m.objs.at.clone(), m.objs.orient.clone());
    let a = obj(&m, "a");
    // North: the pin is at (1, 3); width 20, height 3.
    assert_eq!(hpwl(&m, &pos, &orient).whole_dbu(), Some(23));
    // Flipped south (mirrored about the x axis): the pin is at (1, 1); width 20, height 5. The
    // model was built from a north snapshot and the engine passes the orientation it chose.
    orient[a] = Orient::FS;
    assert_eq!(hpwl(&m, &pos, &orient).whole_dbu(), Some(25));
    let slot = m.obj_pins.row(a)[0] as usize;
    assert_eq!(m.pin_off2(a, slot, Orient::FS), [2, 2]);
    let xs: Vec<f64> = pos.iter().map(|p| f64::from(p.x)).collect();
    let ys: Vec<f64> = pos.iter().map(|p| f64::from(p.y)).collect();
    assert_eq!(hpwl_f64(&m, &xs, &ys, &orient), 25.0);
    // A model built from an FS snapshot gives the same offset.
    let mut db = design(&parts);
    let ai = inst(&db, "a");
    let mut t = db.begin();
    t.place(ai, Point { x: 0, y: 0 }, Orient::FS, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("fs");
    let (m2, _) = model(&db);
    assert_eq!(
        hpwl(&m2, &m2.objs.at, &m2.objs.orient).whole_dbu(),
        Some(25)
    );
}

#[test]
fn half_unit_pins_make_a_half_unit_total_like_hpwl_pl() {
    // The pin of a (10 by 4) is at (1.5, 1) from its lower-left corner, the pin of b (2 by 4,
    // pin on the centre) at (1, 2). With a at the origin and b at (20, 0) the net is
    // (21 - 1.5) + (2 - 1) = 20.5, as hpwl.pl computes it from the centres and offsets.
    let p = Parts {
        nodes: nodes(&[("a", 10, 4, false), ("b", 2, 4, false)]),
        nets: nets_text(&[&[("a", -4.0, -1.0), ("b", 0.0, 0.0)]]),
        pl: pl(&[("a", 0, 0, false), ("b", 20, 0, false)]),
        scl: scl(&[(0, 4, 1, 0, 40)]),
    };
    let db = load_db(&p, |lib| {
        let m = lib
            .masters
            .iter_mut()
            .find(|m| m.size.x == 10)
            .expect("the 10 wide master");
        m.pins[0].shapes[0].rect = Rect::new(Point { x: 1, y: 1 }, Point { x: 2, y: 1 });
    });
    let (m, _) = model(&db);
    let h = hpwl(&m, &m.objs.at, &m.objs.orient);
    assert_eq!(h.twice_dbu, 41);
    assert_eq!(h.whole_dbu(), None);
    assert_eq!(h.dbu(), 20.5);
    let xs: Vec<f64> = m.objs.at.iter().map(|p| f64::from(p.x)).collect();
    let ys: Vec<f64> = m.objs.at.iter().map(|p| f64::from(p.y)).collect();
    assert_eq!(hpwl_f64(&m, &xs, &ys, &m.objs.orient), 20.5);
}

#[test]
fn hpwl_bits_1_8_16() {
    // 5000 nets of 2 to 4 pins on 1000 cells: several chunks of the per-net pass.
    let cells: Vec<String> = (0..1000).map(|i| format!("c{i}")).collect();
    let spec: Vec<(&str, i32, i32, bool)> =
        cells.iter().map(|s| (s.as_str(), 2, 2, false)).collect();
    let at: Vec<(&str, i32, i32, bool)> = cells
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), (i as i32 % 50) * 2, (i as i32 / 50) * 2, false))
        .collect();
    let mut state = 12_345_u64;
    let mut next = move || {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) as usize
    };
    let net_pins: Vec<Vec<(&str, f64, f64)>> = (0..5000)
        .map(|_| {
            let k = 2 + next() % 3;
            (0..k)
                .map(|_| (cells[next() % 1000].as_str(), 0.0, 0.0))
                .collect()
        })
        .collect();
    let refs: Vec<&[(&str, f64, f64)]> = net_pins.iter().map(Vec::as_slice).collect();
    let parts = Parts {
        nodes: nodes(&spec),
        nets: nets_text(&refs),
        pl: pl(&at),
        scl: scl(&(0..20).map(|r| (r * 2, 2, 1, 0, 100)).collect::<Vec<_>>()),
    };
    let db = design(&parts);
    let (m, _) = model(&db);
    let pos = m.objs.at.clone();
    let orient = m.objs.orient.clone();
    let xs: Vec<f64> = pos.iter().map(|p| f64::from(p.x) + 0.3).collect();
    let ys: Vec<f64> = pos.iter().map(|p| f64::from(p.y) - 0.1).collect();
    let one = run_at(1, || {
        (
            hpwl_per_net(&m, &pos, &orient),
            hpwl_f64(&m, &xs, &ys, &orient).to_bits(),
        )
    })
    .unwrap();
    assert!(one.0.iter().sum::<i64>() > 0);
    for threads in [8, 16] {
        let again = run_at(threads, || {
            (
                hpwl_per_net(&m, &pos, &orient),
                hpwl_f64(&m, &xs, &ys, &orient).to_bits(),
            )
        })
        .unwrap();
        assert_eq!(again, one, "{threads} threads");
    }
    assert_eq!(hpwl(&m, &pos, &orient).twice_dbu, one.0.iter().sum::<i64>());
}

#[test]
fn hpwl_split_is_widths_and_heights() {
    let db = design(&four_cells());
    let (m, _) = model(&db);
    let (pos, orient) = (m.objs.at.clone(), m.objs.orient.clone());
    // Widths 10, 5, 4 and heights 8, 1, 6, as in `hpwl_hand_value`, doubled.
    let s = hpwl_split(&m, &pos, &orient);
    assert_eq!((s.x_twice_dbu, s.y_twice_dbu), (38, 30));
    assert_eq!((s.x_dbu(), s.y_dbu()), (19.0, 15.0));
    assert_eq!(s.total(), hpwl(&m, &pos, &orient));
    for t in [1, 2, 8] {
        run_at(t, || assert_eq!(hpwl_split(&m, &pos, &orient), s)).unwrap();
    }
}
