#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::geom::{Point, Rect};
use craft_core::id::LayerId;
use craft_db::TrackDir;
use craft_db::library::{Direction, Layer, LayerKind};
use craft_db::tracks::TrackPattern;

use super::*;
use crate::slots::Edge;

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// The layers `l`, no layer rules, 1000 DBU per micron, no manufacturing grid.
fn tech(l: &[Layer]) -> PinTech<'_> {
    PinTech {
        layers: l,
        rules: &[],
        dbu_per_micron: 1000,
        grid: 0,
    }
}

fn layer(name: &str, kind: LayerKind, direction: Option<Direction>, pitch: i32) -> Layer {
    Layer {
        masks: None,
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

/// `met1` vertical, `via1` a cut, `met2` horizontal, `met3` vertical, `met4` horizontal, all
/// routing layers of pitch 10.
fn stack() -> Vec<Layer> {
    vec![
        layer("met1", LayerKind::Routing, Some(Direction::Vertical), 10),
        layer("via1", LayerKind::Cut, None, 0),
        layer("met2", LayerKind::Routing, Some(Direction::Horizontal), 10),
        layer("met3", LayerKind::Routing, Some(Direction::Vertical), 10),
        layer("met4", LayerKind::Routing, Some(Direction::Horizontal), 10),
    ]
}

/// One track pattern per layer and direction from the layer's pitch and offset on that axis,
/// none for a pitch of 0.
fn lef(layers: &[Layer]) -> impl Fn(LayerId, TrackDir) -> Vec<TrackPattern> + '_ {
    |id, dir| {
        let l = &layers[id.index()];
        let (pitch, offset) = match dir {
            TrackDir::X => (l.pitch.x, l.offset.x),
            TrackDir::Y => (l.pitch.y, l.offset.y),
        };
        if pitch > 0 {
            vec![TrackPattern {
                start: offset,
                count: 1_000_000,
                step: pitch,
                mask: None,
            }]
        } else {
            Vec::new()
        }
    }
}

fn names(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

fn given() -> PinRequest {
    PinRequest {
        horizontal: names(&["met2"]),
        vertical: names(&["met1"]),
        boundary: Some(PinBoundary::Die),
        min_spacing_tracks: Some(1),
        corner_keepout_um: Some(0.0),
    }
}

fn err(r: Result<PinRules, Diagnostic>) -> (String, String) {
    let e = r.unwrap_err();
    (e.code().as_str().to_owned(), e.message)
}

fn ids(v: &[EdgeLayer]) -> Vec<u32> {
    v.iter().map(|e| e.layer.raw()).collect()
}

#[test]
fn each_list_gives_the_layers_of_its_edges_in_order() {
    let req = PinRequest {
        horizontal: names(&["met4", "met2"]),
        vertical: names(&["met1", "met3"]),
        ..given()
    };
    let r = resolve(&tech(&stack()), &req, &lef(&stack())).unwrap();
    assert_eq!(ids(&r.slots.vertical), [0, 3]);
    assert_eq!(ids(&r.slots.horizontal), [4, 2]);
    assert_eq!(r.layer_names(Edge::Top), "met1, met3");
    assert_eq!(r.layer_names(Edge::Right), "met4, met2");
    assert_eq!(r.layer_name(LayerId::new(3)), "met3");
    assert!(r.notes.is_empty(), "every rule is given");
    assert_eq!(r.slots.min_tracks, 1);
}

#[test]
fn each_layer_reads_the_pitch_and_offset_along_its_edges() {
    let mut l = stack();
    l[0].pitch = p(10, 20);
    l[0].offset = p(3, 5);
    l[2].pitch = p(20, 30);
    l[2].offset = p(7, 9);
    let r = resolve(&tech(&l), &given(), &lef(&l)).unwrap();
    let (v, h) = (r.slots.vertical[0], r.slots.horizontal[0]);
    assert_eq!((v.pitch, v.offset), (10, 3));
    assert_eq!((h.pitch, h.offset), (30, 9));
}

#[test]
fn the_defaults_are_the_die_two_tracks_and_15_tracks_of_keep_out() {
    let req = PinRequest {
        boundary: None,
        min_spacing_tracks: None,
        corner_keepout_um: None,
        ..given()
    };
    let r = resolve(&tech(&stack()), &req, &lef(&stack())).unwrap();
    assert_eq!(r.boundary, PinBoundary::Die);
    assert_eq!(r.slots.min_tracks, 2);
    assert_eq!(
        (r.slots.vertical[0].keepout, r.slots.horizontal[0].keepout),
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
fn the_default_keep_out_is_per_layer_and_at_most_one_micron() {
    let mut l = stack();
    l[0].pitch = p(100, 100);
    let req = PinRequest {
        vertical: names(&["met1", "met3"]),
        corner_keepout_um: None,
        ..given()
    };
    let r = resolve(&tech(&l), &req, &lef(&l)).unwrap();
    // met1: 15 * 100 = 1500, capped at 1000; met3 and met2: 150.
    assert_eq!(
        r.slots
            .vertical
            .iter()
            .chain(&r.slots.horizontal)
            .map(|e| e.keepout)
            .collect::<Vec<_>>(),
        [1000, 150, 150]
    );
    assert!(
        r.notes[0].message.ends_with(
            ": 1000 DBU on met1 (bottom and top), 150 DBU on met3 (bottom and top), 150 DBU on met2 (left and right)"
        ),
        "{}",
        r.notes[0].message
    );
}

#[test]
fn a_given_keep_out_rounds_up_to_whole_dbu() {
    let req = PinRequest {
        corner_keepout_um: Some(0.0105),
        ..given()
    };
    let r = resolve(&tech(&stack()), &req, &lef(&stack())).unwrap();
    assert_eq!(
        (r.slots.vertical[0].keepout, r.slots.horizontal[0].keepout),
        (11, 11)
    );
}

#[test]
fn a_layer_of_the_wrong_direction_is_pin0002() {
    let req = PinRequest {
        horizontal: names(&["met2", "met3"]),
        ..given()
    };
    let (c, m) = err(resolve(&tech(&stack()), &req, &lef(&stack())));
    assert_eq!(c, "PIN0002");
    assert_eq!(
        m,
        "io_layers_horizontal names met3, whose preferred direction is vertical; the list needs horizontal layers"
    );
    let req = PinRequest {
        vertical: names(&["met2"]),
        ..given()
    };
    let (c, m) = err(resolve(&tech(&stack()), &req, &lef(&stack())));
    assert_eq!(c, "PIN0002");
    assert_eq!(
        m,
        "io_layers_vertical names met2, whose preferred direction is horizontal; the list needs vertical layers"
    );
    let mut l = stack();
    l[0].direction = None;
    let (c, m) = err(resolve(&tech(&l), &given(), &lef(&l)));
    assert_eq!(c, "PIN0002");
    assert!(m.contains("whose preferred direction is none"), "{m}");
}

#[test]
fn a_layer_without_tracks_along_its_edges_is_pin0007() {
    let mut l = stack();
    l[0].pitch = p(0, 10);
    let (c, m) = err(resolve(&tech(&l), &given(), &lef(&l)));
    assert_eq!(c, "PIN0007");
    assert_eq!(
        m,
        "I/O pin layer met1 has no vertical tracks (positions along x, the direction of its edges); pin slots are tracks"
    );
    let mut l = stack();
    l[2].pitch = p(10, 0);
    let (c, m) = err(resolve(&tech(&l), &given(), &lef(&l)));
    assert_eq!(c, "PIN0007");
    assert!(
        m.starts_with("I/O pin layer met2 has no horizontal tracks (positions along y"),
        "{m}"
    );
    // A pattern of no tracks counts as none.
    let l = stack();
    let empty = |id: LayerId, dir: TrackDir| {
        let mut v = lef(&l)(id, dir);
        if id.raw() == 0 {
            v[0].count = 0;
        }
        v
    };
    let (c, _) = err(resolve(&tech(&l), &given(), &empty));
    assert_eq!(c, "PIN0007");
}

#[test]
fn each_track_pattern_of_a_layer_gives_its_own_slots() {
    let l = stack();
    let two = |id: LayerId, dir: TrackDir| {
        if id.raw() == 0 && dir == TrackDir::X {
            vec![
                TrackPattern {
                    start: 5,
                    count: 3,
                    step: 10,
                    mask: None,
                },
                TrackPattern {
                    start: 40,
                    count: 2,
                    step: 20,
                    mask: None,
                },
            ]
        } else {
            lef(&l)(id, dir)
        }
    };
    let req = PinRequest {
        corner_keepout_um: None,
        ..given()
    };
    let r = resolve(&tech(&l), &req, &two).unwrap();
    let v: Vec<(i64, i64, i64, i64)> = r
        .slots
        .vertical
        .iter()
        .map(|e| (e.offset, e.pitch, e.count, e.keepout))
        .collect();
    // The default keep-out is 15 tracks of each pattern's own step.
    assert_eq!(v, [(5, 10, 3, 150), (40, 20, 2, 300)]);
    assert_eq!(ids(&r.slots.vertical), [0, 0]);
}

#[test]
fn too_few_slots_is_pin0004() {
    // 400 by 400 with the default spacing and keep-out: 3 slots per edge (x 180 to 220).
    let req = PinRequest {
        min_spacing_tracks: None,
        corner_keepout_um: None,
        ..given()
    };
    let r = resolve(&tech(&stack()), &req, &lef(&stack())).unwrap();
    let b = Rect {
        lo: p(0, 0),
        hi: p(400, 400),
    };
    assert_eq!(r.spread(b, 12).unwrap().len(), 12);
    let e = r.spread(b, 13).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0004");
    assert_eq!(
        e.message,
        "13 ports need as many pin slots; the die edges hold 12, 1 short: bottom and top 3 each (met1: 3), left and right 3 each (met2: 3); spacing 2 tracks; corner keep-out 150 DBU on met1, 150 DBU on met2. Add layers to io_layers_horizontal or io_layers_vertical, make the die larger (a lower utilisation or another aspect ratio), or lower io_min_spacing_tracks or io_corner_keepout_um"
    );
}

#[test]
fn pin0004_gives_the_slots_of_each_layer_of_each_edge() {
    // 100 by 60, one track of spacing, no keep-out; met3 and met4 get a pitch of 30. Bottom
    // and top: met1 on x = 10 to 90, 9 slots, and met3 on x = 30, 60 and 90, 3 slots. Left and
    // right: met2 on y = 10 to 50, 5 slots, and met4 on y = 30, 1 slot. 36 in all.
    let mut l = stack();
    l[3].pitch = p(30, 30);
    l[4].pitch = p(30, 30);
    let req = PinRequest {
        horizontal: names(&["met2", "met4"]),
        vertical: names(&["met1", "met3"]),
        ..given()
    };
    let r = resolve(&tech(&l), &req, &lef(&l)).unwrap();
    let b = Rect {
        lo: p(0, 0),
        hi: p(100, 60),
    };
    assert_eq!(r.spread(b, 36).unwrap().len(), 36);
    let e = r.spread(b, 40).unwrap_err();
    assert_eq!(e.code().as_str(), "PIN0004");
    assert_eq!(
        e.message,
        "40 ports need as many pin slots; the die edges hold 36, 4 short: bottom and top 12 each (met1: 9, met3: 3), left and right 6 each (met2: 5, met4: 1); spacing 1 tracks; corner keep-out 0 DBU on met1, 0 DBU on met3, 0 DBU on met2, 0 DBU on met4. Add layers to io_layers_horizontal or io_layers_vertical, make the die larger (a lower utilisation or another aspect ratio), or lower io_min_spacing_tracks or io_corner_keepout_um"
    );
}

#[test]
fn bad_rule_values_are_pin0005() {
    let cases = [
        (
            PinRequest {
                horizontal: Vec::new(),
                ..given()
            },
            "io_layers_horizontal is empty; it must name at least one routing layer",
        ),
        (
            PinRequest {
                vertical: Vec::new(),
                ..given()
            },
            "io_layers_vertical is empty; it must name at least one routing layer",
        ),
        (
            PinRequest {
                vertical: names(&["met1", "met3", "met1"]),
                ..given()
            },
            "io_layers_vertical names met1 twice; it must name each layer once",
        ),
        (
            PinRequest {
                min_spacing_tracks: Some(0),
                ..given()
            },
            "io_min_spacing_tracks is 0; it must be above 0",
        ),
        (
            PinRequest {
                corner_keepout_um: Some(1e10),
                ..given()
            },
            "io_corner_keepout_um is 10000000000; it must be at most the largest coordinate at 1000 DBU per micron",
        ),
    ];
    for (req, want) in cases {
        let (c, m) = err(resolve(&tech(&stack()), &req, &lef(&stack())));
        assert_eq!((c.as_str(), m.as_str()), ("PIN0005", want));
    }
    for k in [-0.001, f64::NAN, f64::INFINITY] {
        let req = PinRequest {
            corner_keepout_um: Some(k),
            ..given()
        };
        let (c, m) = err(resolve(&tech(&stack()), &req, &lef(&stack())));
        assert_eq!(c, "PIN0005", "{k}");
        assert_eq!(
            m,
            format!("io_corner_keepout_um is {k}; it must be a finite number, 0 or more")
        );
    }
}

#[test]
fn a_name_that_is_not_a_routing_layer_is_pin0006() {
    for bad in ["met9", "via1"] {
        let req = PinRequest {
            vertical: names(&["met1", bad]),
            ..given()
        };
        let (c, m) = err(resolve(&tech(&stack()), &req, &lef(&stack())));
        assert_eq!(c, "PIN0006", "{bad}");
        assert_eq!(
            m,
            format!(
                "io_layers_vertical names {bad}, which is not a routing layer of the library set; routing layers: met1, met2, met3, met4"
            )
        );
    }
}

#[test]
fn pin_shapes_follow_the_layer_of_the_slot() {
    let mut l = stack();
    l[3].width = 6;
    let req = PinRequest {
        vertical: names(&["met1", "met3"]),
        ..given()
    };
    let r = resolve(&tech(&l), &req, &lef(&l)).unwrap();
    let b = Rect {
        lo: p(0, 0),
        hi: p(60, 80),
    };
    let grid = r.grid(b);
    let on = |layer: u32| {
        grid.iter()
            .find(|s| s.edge == Edge::Bottom && s.layer.raw() == layer)
            .unwrap()
    };
    assert_eq!(r.shape(&on(0)), crate::pin_rect(Edge::Bottom, 4, 4));
    assert_eq!(r.shape(&on(3)), crate::pin_rect(Edge::Bottom, 6, 6));
}

/// The rules of `stack`: `met1` has an area of 0.0676 um2 and `met2` 0.24 um2, at 1000 DBU per
/// micron.
fn with_areas() -> Vec<craft_db::library::LayerRules> {
    let mut v = vec![craft_db::library::LayerRules::default(); stack().len()];
    v[0].area_um2 = Some(0.0676);
    v[2].area_um2 = Some(0.24);
    v
}

#[test]
fn a_pin_shape_meets_the_area_of_its_layer_on_every_edge() {
    let mut l = stack();
    l[0].width = 140;
    l[2].width = 300;
    let rules = with_areas();
    let t = PinTech {
        layers: &l,
        rules: &rules,
        dbu_per_micron: 1000,
        grid: 5,
    };
    let req = PinRequest {
        vertical: names(&["met1"]),
        horizontal: names(&["met2"]),
        ..given()
    };
    let r = resolve(&t, &req, &lef(&l)).unwrap();
    let b = Rect {
        lo: p(0, 0),
        hi: p(6000, 8000),
    };
    let grid = r.grid(b);
    let on = |edge: Edge| grid.iter().find(|s| s.edge == edge).unwrap();
    // 67600 / 140 is 482.9: 483, up to the grid, 485. The width stays along the edge, the depth
    // reaches into the boundary.
    assert_eq!(on(Edge::Bottom).layer.raw(), 0);
    assert_eq!(
        r.shape(&on(Edge::Bottom)),
        Rect {
            lo: p(-70, 0),
            hi: p(70, 485)
        }
    );
    assert_eq!(
        r.shape(&on(Edge::Top)),
        Rect {
            lo: p(-70, -485),
            hi: p(70, 0)
        }
    );
    // 240000 / 300 is 800.
    assert_eq!(
        r.shape(&on(Edge::Left)),
        Rect {
            lo: p(0, -150),
            hi: p(800, 150)
        }
    );
    assert_eq!(
        r.shape(&on(Edge::Right)),
        Rect {
            lo: p(-800, -150),
            hi: p(0, 150)
        }
    );
}

#[test]
fn a_library_without_layer_rules_gives_the_square() {
    let l = stack();
    let t = tech(&l);
    assert_eq!(t.min_area(LayerId::new(0)), None);
    assert_eq!(t.min_depth(LayerId::new(0), 4), 4);
}

#[test]
fn pin_rules_slot_count_matches_grid_len() {
    let l = stack();
    let req = PinRequest {
        horizontal: names(&["met2", "met4"]),
        vertical: names(&["met1", "met3"]),
        min_spacing_tracks: Some(2),
        corner_keepout_um: Some(0.05),
        boundary: Some(PinBoundary::Die),
    };
    let r = resolve(&tech(&l), &req, &lef(&l)).unwrap();
    for b in [
        Rect {
            lo: p(0, 0),
            hi: p(50, 50),
        },
        Rect {
            lo: p(0, 0),
            hi: p(400, 600),
        },
        Rect {
            lo: p(0, 0),
            hi: p(10_000, 12_000),
        },
    ] {
        assert_eq!(r.slot_count(b), r.grid(b).len(), "{b:?}");
    }
}

#[test]
fn the_area_of_a_layer_is_the_strictest_of_area_and_lef58_area() {
    let l = stack();
    let rule = |area_um2| craft_db::library::AreaRule {
        area_um2,
        mask: None,
        except_min_width: None,
        except_edge_length: None,
        except_min_size: Vec::new(),
        except_step: None,
        rect_width: None,
        except_rectangle: false,
    };
    let mut rules = vec![craft_db::library::LayerRules::default(); l.len()];
    rules[0].area_rules = vec![rule(0.04), rule(0.02)];
    rules[2].area_um2 = Some(0.05);
    rules[2].area_rules = vec![rule(0.03)];
    let t = PinTech {
        layers: &l,
        rules: &rules,
        dbu_per_micron: 1000,
        grid: 1,
    };
    assert_eq!(t.min_area(LayerId::new(0)), Some(40_000));
    assert_eq!(t.min_area(LayerId::new(2)), Some(50_000));
    assert_eq!(t.min_depth(LayerId::new(0), 100), 400);
}
