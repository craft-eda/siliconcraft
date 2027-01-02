//! Hostile and degenerate input: a huge net, objects stacked on one point, objects far away.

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

use common::{Parts, design, model, nets as nets_text, nodes, pl, scl, start};
use craft_core::geom::Point;
use sc_place::check::OVERLAP_PAIR_CAP;
use sc_place::codes::OVERLAP;
use sc_place::{check, hpwl};

#[test]
fn net_with_10k_pins_builds() {
    let n = 10_000;
    let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let cells: Vec<(&str, i32, i32, bool)> =
        names.iter().map(|s| (s.as_str(), 2, 4, false)).collect();
    let pins: Vec<(&str, f64, f64)> = names.iter().map(|s| (s.as_str(), 0.0, 0.0)).collect();
    let at: Vec<(&str, i32, i32, bool)> = names
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let i = i32::try_from(i).unwrap();
            (s.as_str(), (i % 100) * 2, (i / 100) * 4, false)
        })
        .collect();
    let parts = Parts {
        nodes: nodes(&cells),
        nets: nets_text(&[&pins]),
        pl: pl(&at),
        scl: scl(&(0..100).map(|r| (r * 4, 4, 1, 0, 200)).collect::<Vec<_>>()),
    };
    let (m, notes) = model(&design(&parts));
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(m.nets.row(0).len(), n);
    assert_eq!(m.pin_c2.len(), n);
    let pos = m.objs.at.clone();
    // Cells are 2 by 4. Centres run from x 1 (c0) to 199 (c99) and from y 2 to 398.
    assert_eq!(
        hpwl(&m, &pos, &m.objs.orient).whole_dbu(),
        Some((199 - 1) + (398 - 2))
    );
    // The grid is legal.
    let orient = m.objs.orient.clone();
    assert!(check(&m, &pos, &orient).is_legal());
}

/// `n` cells of 2 by 2 in a row of sites, all at the same point.
fn stacked(n: usize) -> Parts {
    let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let cells: Vec<(&str, i32, i32, bool)> =
        names.iter().map(|s| (s.as_str(), 2, 2, false)).collect();
    let at: Vec<(&str, i32, i32, bool)> = names.iter().map(|s| (s.as_str(), 0, 0, false)).collect();
    let pins: Vec<(&str, f64, f64)> = names.iter().map(|s| (s.as_str(), 0.0, 0.0)).collect();
    Parts {
        nodes: nodes(&cells),
        nets: nets_text(&[&pins]),
        pl: pl(&at),
        scl: scl(&[(0, 2, 1, 0, 10)]),
    }
}

#[test]
fn stacked_cells_count_every_pair() {
    let n = 200;
    let (m, _) = model(&design(&stacked(n)));
    let (pos, orient) = start(&m);
    let r = check(&m, &pos, &orient);
    let v = r.get(&OVERLAP).unwrap();
    assert_eq!(v.count, (n * (n - 1) / 2) as u64);
    assert!(!v.truncated);
    assert_eq!(v.first.len(), 10);
    // Nothing else is wrong: the cells are on the row and on sites.
    assert_eq!(r.violations.len(), 1);
}

#[test]
fn stacked_cells_stop_at_the_pair_cap() {
    // 3000 cells on one point have 4 498 500 pairs, above the cap of 4 194 304.
    let n = 3000;
    assert!((n * (n - 1) / 2) as u64 > OVERLAP_PAIR_CAP);
    let (m, _) = model(&design(&stacked(n)));
    let (pos, orient) = start(&m);
    let r = check(&m, &pos, &orient);
    let v = r.get(&OVERLAP).unwrap();
    assert!(v.truncated);
    assert_eq!(v.count, OVERLAP_PAIR_CAP);
}

#[test]
fn objects_far_outside_do_not_overflow() {
    let (m, _) = model(&design(&stacked(3)));
    let (mut pos, orient) = start(&m);
    pos[0] = Point {
        x: i32::MAX - 1,
        y: i32::MAX - 1,
    };
    pos[1] = Point {
        x: i32::MIN,
        y: i32::MIN,
    };
    let r = check(&m, &pos, &orient);
    // Two cells are outside the rows; the third stays and overlaps nothing.
    assert_eq!(r.get(&sc_place::codes::OUTSIDE_ROWS).unwrap().count, 2);
    assert!(r.get(&OVERLAP).is_none());
    assert!(hpwl(&m, &pos, &orient).twice_dbu > 0);
}
