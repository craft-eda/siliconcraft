#![allow(clippy::unwrap_used, reason = "test code")]

use sc_core::geom::{Point, Rect};
use sc_core::id::LayerId;
use sc_db::library::{Direction, Layer, LayerKind};

use super::*;

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn layer(name: &str, kind: LayerKind, direction: Option<Direction>, pitch: i32) -> Layer {
    Layer {
        name: name.into(),
        kind,
        direction,
        pitch: p(pitch, pitch),
        offset: p(0, 0),
        width: 4,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    }
}

/// `met1` vertical, `via1` a cut, `met2` horizontal, both routing layers of pitch 10.
fn stack() -> Vec<Layer> {
    vec![
        layer("met1", LayerKind::Routing, Some(Direction::Vertical), 10),
        layer("via1", LayerKind::Cut, None, 0),
        layer("met2", LayerKind::Routing, Some(Direction::Horizontal), 10),
    ]
}

const MET1: LayerId = LayerId::new(0);
const MET2: LayerId = LayerId::new(2);

fn given() -> PinRequest {
    PinRequest {
        boundary: Some(PinBoundary::Die),
        min_spacing_tracks: Some(1),
        corner_keepout_um: Some(0.0),
    }
}

fn err(r: Result<PinRules, Diagnostic>) -> (String, String) {
    let e = r.unwrap_err();
    (e.code().as_str().to_owned(), e.message)
}

#[test]
fn a_vertical_io_layer_takes_the_next_horizontal_layer() {
    let r = resolve(&stack(), MET1, 1000, &given()).unwrap();
    assert_eq!(
        r.layers,
        PinLayers {
            bottom_top: MET1,
            left_right: MET2
        }
    );
    assert_eq!(
        (r.layer_name(Edge::Top), r.layer_name(Edge::Left)),
        ("met1", "met2")
    );
    assert_eq!(r.layers.of(Edge::Bottom), MET1);
    assert_eq!(r.layers.of(Edge::Right), MET2);
    assert!(r.notes.is_empty(), "every rule is given");
    assert_eq!(r.slots.min_tracks, 1);
}

#[test]
fn a_horizontal_io_layer_serves_the_left_and_right_edges() {
    let mut l = stack();
    l[0].direction = Some(Direction::Horizontal);
    l[2].direction = Some(Direction::Vertical);
    let r = resolve(&l, MET1, 1000, &given()).unwrap();
    assert_eq!(
        r.layers,
        PinLayers {
            bottom_top: MET2,
            left_right: MET1
        }
    );
}

#[test]
fn each_edge_reads_the_pitch_and_offset_along_it() {
    let mut l = stack();
    l[0].pitch = p(10, 20);
    l[0].offset = p(3, 5);
    l[2].pitch = p(20, 30);
    l[2].offset = p(7, 9);
    let r = resolve(&l, MET1, 1000, &given()).unwrap();
    assert_eq!(
        (r.slots.bottom_top.pitch, r.slots.bottom_top.offset),
        (10, 3)
    );
    assert_eq!(
        (r.slots.left_right.pitch, r.slots.left_right.offset),
        (30, 9)
    );
}

#[test]
fn the_defaults_are_the_die_two_tracks_and_15_tracks_of_keep_out() {
    let r = resolve(&stack(), MET1, 1000, &PinRequest::default()).unwrap();
    assert_eq!(r.boundary, PinBoundary::Die);
    assert_eq!(r.slots.min_tracks, 2);
    assert_eq!(
        (r.slots.bottom_top.keepout, r.slots.left_right.keepout),
        (150, 150)
    );
    let notes: Vec<(&str, &str)> = r
        .notes
        .iter()
        .map(|n| (n.code().as_str(), n.message.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            (
                "PIN0001",
                "io_edge is not given: the I/O pins go on the die edge, the default of the reference pin placer"
            ),
            (
                "PIN0001",
                "io_min_spacing_tracks is not given: 2 tracks between I/O pins, the default of the reference pin placer"
            ),
            (
                "PIN0001",
                "io_corner_keepout_um is not given: 15 tracks, at most 1 micron, the default of the reference pin placer: 150 DBU on met1 (bottom and top), 150 DBU on met2 (left and right)"
            ),
        ]
    );
}

#[test]
fn the_default_keep_out_is_at_most_one_micron() {
    let mut l = stack();
    l[0].pitch = p(100, 100);
    let r = resolve(&l, MET1, 1000, &PinRequest::default()).unwrap();
    assert_eq!(
        (r.slots.bottom_top.keepout, r.slots.left_right.keepout),
        (1000, 150)
    );
}

#[test]
fn a_given_keep_out_rounds_up_to_whole_dbu() {
    let req = PinRequest {
        corner_keepout_um: Some(0.0105),
        ..given()
    };
    let r = resolve(&stack(), MET1, 1000, &req).unwrap();
    assert_eq!(
        (r.slots.bottom_top.keepout, r.slots.left_right.keepout),
        (11, 11)
    );
}

#[test]
fn a_missing_layer_of_the_other_direction_is_pin0002() {
    let head = |l: &str| {
        format!(
            "io_layer {l} serves one edge direction and the other takes the next routing layer above it; "
        )
    };
    let (c, m) = err(resolve(&stack(), MET2, 1000, &given()));
    assert_eq!(c, "PIN0002");
    assert_eq!(m, format!("{}no routing layer is above met2", head("met2")));
    let mut l = stack();
    l[0].direction = None;
    let (c, m) = err(resolve(&l, MET1, 1000, &given()));
    assert_eq!(c, "PIN0002");
    assert_eq!(
        m,
        format!(
            "{}met1 has the direction none, not horizontal or vertical",
            head("met1")
        )
    );
    let mut l = stack();
    l[2].direction = Some(Direction::Vertical);
    let (c, m) = err(resolve(&l, MET1, 1000, &given()));
    assert_eq!(c, "PIN0002");
    assert_eq!(
        m,
        format!(
            "{}the next routing layer met2 has the direction vertical, and met1 has vertical",
            head("met1")
        )
    );
}

#[test]
fn a_layer_without_a_pitch_along_its_edges_is_pin0003() {
    let mut l = stack();
    l[0].pitch = p(0, 10);
    let (c, m) = err(resolve(&l, MET1, 1000, &given()));
    assert_eq!(c, "PIN0003");
    assert_eq!(
        m,
        "I/O pin layer met1 has the track pitch 0 DBU along x, the direction of its edges; pin slots need a pitch above 0"
    );
    let mut l = stack();
    l[2].pitch = p(10, 0);
    let (c, m) = err(resolve(&l, MET1, 1000, &given()));
    assert_eq!(c, "PIN0003");
    assert!(
        m.starts_with("I/O pin layer met2 has the track pitch 0 DBU along y"),
        "{m}"
    );
}

#[test]
fn too_few_slots_is_pin0004() {
    // 400 by 400 with the defaults: 3 slots per edge (x 180 to 220).
    let r = resolve(&stack(), MET1, 1000, &PinRequest::default()).unwrap();
    let b = Rect {
        lo: p(0, 0),
        hi: p(400, 400),
    };
    assert_eq!(r.spread(b, 12).unwrap().len(), 12);
    let e = r.spread(b, 13).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0004");
    assert_eq!(
        e.message,
        "13 ports need as many pin slots; the die edges hold 12 (bottom and top on met1: 3 each, left and right on met2: 3 each) at a spacing of 2 tracks and corner keep-outs of 150 and 150 DBU"
    );
}

#[test]
fn bad_rule_values_are_pin0005() {
    let req = PinRequest {
        min_spacing_tracks: Some(0),
        ..given()
    };
    let (c, m) = err(resolve(&stack(), MET1, 1000, &req));
    assert_eq!(c, "PIN0005");
    assert_eq!(m, "io_min_spacing_tracks is 0; it must be above 0");
    for k in [-0.001, f64::NAN, f64::INFINITY] {
        let req = PinRequest {
            corner_keepout_um: Some(k),
            ..given()
        };
        let (c, m) = err(resolve(&stack(), MET1, 1000, &req));
        assert_eq!(c, "PIN0005", "{k}");
        assert_eq!(
            m,
            format!("io_corner_keepout_um is {k}; it must be a finite number, 0 or more")
        );
    }
    let req = PinRequest {
        corner_keepout_um: Some(1e10),
        ..given()
    };
    let (c, m) = err(resolve(&stack(), MET1, 1000, &req));
    assert_eq!(c, "PIN0005");
    assert_eq!(
        m,
        "io_corner_keepout_um is 10000000000; it must be at most the largest coordinate at 1000 DBU per micron"
    );
}

#[test]
fn pin_shapes_follow_the_layer_of_the_edge() {
    let mut l = stack();
    l[2].width = 6;
    let r = resolve(&l, MET1, 1000, &given()).unwrap();
    assert_eq!(r.shape(Edge::Bottom), pin_shape(Edge::Bottom, 4));
    assert_eq!(r.shape(Edge::Left), pin_shape(Edge::Left, 6));
}
