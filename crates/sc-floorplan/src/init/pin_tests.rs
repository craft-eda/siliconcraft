//! `init` with the pin steps: no pins, fixed pins kept, the stored port rules.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{LayerId, PortId};
use craft_db::{Db, PlaceStatus};
use sc_pins::ports::{Group, Interval};
use sc_pins::{Edge, PinBoundary, PinRecord, PortRules};

use super::tests::{code, design, params, plan, unit};
use super::{InitParams, IoPins};

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn none() -> InitParams {
    InitParams {
        die_um: None,
        core_um: None,
        io_pins: IoPins::None,
        ..params()
    }
}

fn with_rules(db: &mut Db, rules: PortRules) {
    let mut t = db.begin();
    t.set_extension(Arc::new(PinRecord {
        geometry: None,
        rules,
        io: None,
        made: Vec::new(),
        ring: Vec::new(),
    }))
    .unwrap();
    let _ = t.commit("rules");
}

fn points(db: &Db, p: &InitParams) -> Vec<(u32, Point)> {
    plan(db, p)
        .unwrap()
        .io
        .iter()
        .map(|i| (i.port.raw(), i.at))
        .collect()
}

#[test]
fn pins_none_places_no_pin_and_keeps_the_geometry() {
    let db = design(unit(), "c4", 4, 8);
    let plan = plan(&db, &none()).unwrap();
    assert_eq!(plan.io, []);
    assert_eq!(plan.fixed_pins, 0);
    assert_eq!(plan.geometry.boundary, Some(PinBoundary::Die));
    assert_eq!(plan.geometry.min_spacing_tracks, Some(1));
    assert_eq!(plan.geometry.horizontal, ["met2"]);
    // The pin rules are still checked.
    let bad = InitParams {
        die_um: None,
        core_um: None,
        pins: sc_pins::PinRequest {
            horizontal: vec!["met1".into()],
            ..params().pins
        },
        ..none()
    };
    assert_eq!(code(plan_of(&db, &bad)).0, "PIN0002");
}

fn plan_of(db: &Db, p: &InitParams) -> Result<super::Plan, craft_api::diag::Diagnostic> {
    plan(db, p)
}

#[test]
fn the_geometry_settles_the_defaults() {
    let db = design(unit(), "c4", 4, 8);
    let p = InitParams {
        die_um: None,
        core_um: None,
        pins: sc_pins::PinRequest {
            boundary: None,
            min_spacing_tracks: None,
            ..params().pins
        },
        ..none()
    };
    let g = plan(&db, &p).unwrap().geometry;
    assert_eq!(
        (g.boundary, g.min_spacing_tracks),
        (Some(PinBoundary::Die), Some(2))
    );
}

/// A fixed pin of port 0 at (10, 0) on met1.
fn fixed(db: &mut Db) {
    let mut t = db.begin();
    let pin = t.add_io_pin(PortId::new(0)).unwrap();
    t.set_io_pin_shape(
        pin,
        Some(LayerId::new(0)),
        Rect {
            lo: p(-2, 0),
            hi: p(2, 4),
        },
    )
    .unwrap();
    t.place_io_pin(pin, p(10, 0), Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("fixed");
}

#[test]
fn a_fixed_pin_stays_and_holds_its_slot() {
    // Die 40 by 80: slots 0 to 2 on the bottom (x 10, 20, 30), 3 to 9 on the right (y 10 to
    // 70), 10 to 12 on the top, 13 to 19 on the left. The fixed pin of port 0 holds slot 0, so
    // 19 slots are free (1 to 19) for 7 ports: free[floor((2i + 1) * 19 / 14)] is slot 2, 5,
    // 7, 10, 13, 15 and 18.
    let mut db = design(unit(), "c4", 4, 8);
    fixed(&mut db);
    let plan = plan(&db, &params()).unwrap();
    assert_eq!(plan.fixed_pins, 1);
    assert_eq!(
        plan.io
            .iter()
            .map(|i| (i.port.raw(), i.at))
            .collect::<Vec<_>>(),
        [
            (1, p(30, 0)),
            (2, p(40, 30)),
            (3, p(40, 50)),
            (4, p(30, 80)),
            (5, p(0, 70)),
            (6, p(0, 50)),
            (7, p(0, 20)),
        ]
    );
    // With no pins, the fixed pin still stays.
    let none = plan_of(&db, &none()).unwrap();
    assert_eq!((none.io.len(), none.fixed_pins), (0, 1));
}

#[test]
fn a_pin_that_is_not_fixed_is_still_flp0004() {
    let mut db = design(unit(), "c4", 4, 8);
    let mut t = db.begin();
    let pin = t.add_io_pin(PortId::new(0)).unwrap();
    t.place_io_pin(pin, p(10, 0), Orient::N, PlaceStatus::Placed)
        .unwrap();
    let _ = t.commit("placed");
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "FLP0004");
    assert!(m.contains("I/O pins: 1"), "{m}");
}

#[test]
fn the_even_spread_skips_the_excluded_intervals() {
    let mut db = design(unit(), "c4", 4, 8);
    with_rules(
        &mut db,
        PortRules {
            excluded: vec![Interval {
                edge: Edge::Bottom,
                from: 0,
                to: 40,
            }],
            ..PortRules::default()
        },
    );
    let got = points(&db, &params());
    assert_eq!(got.len(), 8);
    assert!(got.iter().all(|(_, at)| at.y != 0), "{got:?}");
}

#[test]
fn the_even_spread_with_port_rules_is_pin0017() {
    let mut db = design(unit(), "c4", 4, 8);
    let rules = PortRules {
        groups: vec![Group {
            name: "g".into(),
            ports: vec!["p0".into(), "p1".into()],
            ordered: true,
        }],
        ..PortRules::default()
    };
    with_rules(&mut db, rules.clone());
    let (c, m) = code(plan(&db, &params()));
    assert_eq!(c, "PIN0017");
    assert_eq!(
        m,
        "pins = \"even\" spreads the I/O pins in port order and does not follow the port rules of the design (1 groups, 0 edge intervals, 0 mirrored pairs, 0 layer rules); use pins = \"none\" and place the pins with floorplan.place_pin, or remove the port rules"
    );
    assert_eq!(plan(&db, &none()).unwrap().io, []);
    // A stored rule whose port is gone is PIN0009.
    let mut gone = rules;
    gone.groups[0].ports[1] = "q".into();
    with_rules(&mut db, gone);
    assert_eq!(code(plan(&db, &none())).0, "PIN0009");
}
