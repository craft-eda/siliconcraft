//! The tracks of a layer without track patterns: the track rule of the floorplan on its LEF
//! pitch and offset (the rule itself is tested in `craft-db`). The layers and shapes of a whole
//! design are tested end to end in `sc-app` (`place_congestion`).

#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use craft_core::geom::{Point, Rect};
use craft_core::id::LayerId;
use craft_db::library::{
    DelayKind, DesignRules, Direction, Layer, LayerKind, Library, RouteRules, Thresholds,
};
use craft_db::{Db, Design, LibSet, LoadedLib, TrackDir};
use sc_grid::capacity::TrackPattern;
use sc_grid::layers::routing_layers;

fn layer(name: &str, direction: Direction, pitch: i32, offset: i32, width: i32) -> Layer {
    Layer {
        masks: None,
        name: name.into(),
        kind: LayerKind::Routing,
        direction: Some(direction),
        pitch: Point { x: pitch, y: pitch },
        offset: Point {
            x: offset,
            y: offset,
        },
        width,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    }
}

fn libs(layers: Vec<Layer>) -> LibSet {
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: RouteRules::default(),
        name: "t".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 1,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers,
        sites: Vec::new(),
        masters: Vec::new(),
        families: Vec::new(),
        footprints: Vec::new(),
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "t.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

fn area(w: i32, h: i32) -> Rect {
    Rect::new(Point { x: 0, y: 0 }, Point { x: w, y: h })
}

fn pat(start: i32, count: u32, step: i32) -> TrackPattern {
    TrackPattern {
        start,
        count,
        step,
        mask: None,
    }
}

#[test]
fn a_layer_without_patterns_takes_the_floorplan_rule_with_a_note() {
    // met3: offset 340, pitch 680, width 300 over 0..10880: 340 to 10540, 16 tracks.
    let l = libs(vec![layer("met3", Direction::Horizontal, 680, 340, 300)]);
    let (layers, notes) =
        routing_layers(&Design::new(), &l, area(10_880, 10_880), "met3", "met3").unwrap();
    assert_eq!(layers[0].tracks.patterns, [pat(340, 16, 680)]);
    assert!(layers[0].from_pitch);
    assert_eq!(notes[0].code().as_str(), "GRD0014");
    assert_eq!(
        notes[0].message,
        "routing layer `met3` has no horizontal tracks; they are taken every 680 DBU from 340 DBU (the layer pitch and offset) by the track rule of the floorplan"
    );
    // An offset of 0 is one pitch, and the last track keeps half its width inside: 250, 500,
    // 750 (1000 + 50 is past the area).
    let l = libs(vec![layer("m", Direction::Vertical, 250, 0, 100)]);
    let (layers, _) = routing_layers(&Design::new(), &l, area(1000, 1000), "m", "m").unwrap();
    assert_eq!(layers[0].tracks.patterns, [pat(250, 3, 250)]);
}

#[test]
fn design_patterns_win_without_a_note() {
    let l = libs(vec![layer("met3", Direction::Horizontal, 680, 340, 300)]);
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(l.clone()).unwrap();
    t.add_track(LayerId::new(0), TrackDir::Y, 100, 5, 700)
        .unwrap();
    t.add_track(LayerId::new(0), TrackDir::X, 7, 5, 700)
        .unwrap();
    let _ = t.commit("tracks");
    let snap = db.snapshot();
    let (layers, notes) =
        routing_layers(&snap.design, &l, area(10_880, 10_880), "met3", "met3").unwrap();
    assert_eq!(layers[0].tracks.patterns, [pat(100, 5, 700)]);
    assert!(!layers[0].from_pitch);
    assert_eq!(notes.len(), 0);
}

#[test]
fn a_lef_rule_that_makes_no_tracks_is_grd0017() {
    let l = libs(vec![layer("M2", Direction::Horizontal, 36, -270, 18)]);
    let e = routing_layers(&Design::new(), &l, area(1000, 1000), "M2", "M2").unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0017");
    assert_eq!(
        e.message,
        "routing layer `M2` has no horizontal tracks, and its LEF pitch and offset make none over the area: x_offset is -270 DBU, below 0; add tracks with `floorplan.tracks`"
    );
    let l = libs(vec![layer("M2", Direction::Horizontal, 36, 2000, 18)]);
    let e = routing_layers(&Design::new(), &l, area(1000, 1000), "M2", "M2").unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0017");
    assert!(
        e.message.ends_with(
            "x_offset is 2000 DBU, past the side of 1000 DBU; add tracks with `floorplan.tracks`"
        ),
        "{}",
        e.message
    );
    let l = libs(vec![layer("M2", Direction::Horizontal, 0, 0, 18)]);
    let e = routing_layers(&Design::new(), &l, area(1000, 1000), "M2", "M2").unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0015");
}
