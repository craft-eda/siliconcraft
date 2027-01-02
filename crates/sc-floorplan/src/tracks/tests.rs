#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::geom::{Point, Rect};
use craft_core::id::LayerId;
use craft_db::TrackDir;
use craft_db::library::{Direction, LayerKind};
use craft_db::tracks::TrackPattern;

use super::{PlannedTracks, TrackRuleUm, of_layer, plan, replace, rules, trial_rules};
use crate::init::tests::{design_on, layer, library, libset_of, unit};

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn die(w: i32, h: i32) -> Rect {
    Rect {
        lo: p(0, 0),
        hi: p(w, h),
    }
}

/// The test library: `met1` (vertical) and `met2` (horizontal), pitch 10, offset 0, width 4,
/// and the cut layer `via1`; 1000 DBU per micron.
fn libs() -> craft_db::LibSet {
    libset_of(library(unit(), Vec::new()))
}

fn rule(layer: &str, xo: f64, xp: f64, yo: f64, yp: f64) -> TrackRuleUm {
    TrackRuleUm {
        layer: layer.into(),
        x_offset_um: xo,
        x_pitch_um: xp,
        y_offset_um: yo,
        y_pitch_um: yp,
        x_mask: None,
        x_same_mask: false,
        y_mask: None,
        y_same_mask: false,
    }
}

fn err(given: &[TrackRuleUm]) -> (String, String) {
    let e = rules(&libs(), Some(given)).unwrap_err();
    (e.code().as_str().to_owned(), e.message)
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
fn without_rules_every_routing_layer_takes_its_lef_pitch_and_offset() {
    let mut lib = library(unit(), Vec::new());
    lib.layers[1].offset = p(5, 3);
    lib.layers[1].pitch = p(20, 30);
    let r = rules(&libset_of(lib), None).unwrap();
    let got: Vec<(u32, i32, i32, i32, i32, i32)> = r
        .rules
        .iter()
        .map(|(t, w, _)| {
            (
                t.layer.raw(),
                t.x_offset,
                t.x_pitch,
                t.y_offset,
                t.y_pitch,
                *w,
            )
        })
        .collect();
    assert_eq!(got, [(0, 0, 10, 0, 10, 4), (1, 5, 20, 3, 30, 4)]);
    let notes: Vec<(&str, &str)> = r
        .notes
        .iter()
        .map(|n| (n.code().as_str(), n.message.as_str()))
        .collect();
    assert_eq!(
        notes,
        [(
            "FLP0045",
            "tracks is not given: every routing layer takes tracks from its LEF pitch and offset (offset/pitch in DBU), the rule of the reference floorplanner: met1 x 0/10 y 0/10, met2 x 5/20 y 3/30"
        )]
    );
}

#[test]
fn the_default_leaves_out_a_layer_without_pitch_with_a_warning() {
    let mut lib = library(unit(), Vec::new());
    lib.layers[0].pitch = p(0, 0);
    let r = rules(&libset_of(lib), None).unwrap();
    assert_eq!(r.rules.len(), 1);
    assert_eq!(r.rules[0].0.layer, LayerId::new(1));
    assert_eq!(r.notes[0].code().as_str(), "FLP0045");
    assert_eq!(r.notes[1].code().as_str(), "FLP0048");
    assert_eq!(
        r.notes[1].message,
        "routing layer met1 has the LEF pitch 0 by 0 DBU, so the default rule makes no tracks on it"
    );
}

#[test]
fn a_negative_lef_offset_needs_rules() {
    let mut lib = library(unit(), Vec::new());
    lib.layers[1].offset = p(-270, -270);
    let e = rules(&libset_of(lib), None).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0047");
    assert_eq!(
        e.message,
        "the track rule of met2 (the LEF pitch and offset; give `tracks`) has x_offset = -0.27 um; it must be 0 or more"
    );
}

#[test]
fn the_trial_rules_leave_out_a_layer_with_a_negative_lef_offset() {
    let mut lib = library(unit(), Vec::new());
    lib.layers[1].offset = p(-270, -270);
    let r = trial_rules(&libset_of(lib));
    let layers: Vec<u32> = r.rules.iter().map(|(t, ..)| t.layer.raw()).collect();
    assert_eq!(layers, [0]);
    let notes: Vec<&str> = r.notes.iter().map(|n| n.code().as_str()).collect();
    assert_eq!(notes, ["FLP0045", "FLP0173"]);
    assert_eq!(
        r.notes[1].message,
        "the trial placement file has no tracks on met2: the track rule of met2 (the LEF pitch and offset; give `tracks`) has x_offset = -0.27 um; it must be 0 or more"
    );
    // With every LEF value in range the rules are those of `floorplan.init`.
    let (a, b) = (trial_rules(&libs()), rules(&libs(), None).unwrap());
    assert_eq!(a.rules, b.rules);
    assert_eq!(a.notes, b.notes);
}

#[test]
fn given_rules_are_checked_and_converted() {
    let r = rules(
        &libs(),
        Some(&[
            rule("met2", 0.005, 0.02, 0.0, 0.01),
            rule("met1", 0.0, 0.01, 0.003, 0.04),
        ]),
    )
    .unwrap();
    assert_eq!(r.notes.len(), 0);
    let got: Vec<(u32, i32, i32, i32, i32)> = r
        .rules
        .iter()
        .map(|(t, ..)| (t.layer.raw(), t.x_offset, t.x_pitch, t.y_offset, t.y_pitch))
        .collect();
    assert_eq!(got, [(1, 5, 20, 0, 10), (0, 0, 10, 3, 40)]);
}

#[test]
fn rule_values_out_of_range_are_flp0047() {
    assert_eq!(
        err(&[]),
        (
            "FLP0047".into(),
            "tracks is empty; it must hold at least one rule, or be left out for the LEF pitch and offset of every routing layer".into()
        )
    );
    let (c, m) = err(&[rule("met1", -0.01, 0.01, 0.0, 0.01)]);
    assert_eq!(c, "FLP0047");
    assert_eq!(
        m,
        "the track rule of met1 (tracks[0]) has x_offset = -0.01 um; it must be 0 or more"
    );
    let (c, m) = err(&[
        rule("met1", 0.0, 0.01, 0.0, 0.01),
        rule("met2", 0.0, 0.01, 0.0, 0.0),
    ]);
    assert_eq!(c, "FLP0047");
    assert_eq!(
        m,
        "the track rule of met2 (tracks[1]) has y_pitch = 0 um; it must be above 0"
    );
    let (c, m) = err(&[rule("met1", 0.0, 0.0105, 0.0, 0.01)]);
    assert_eq!(c, "FLP0047");
    assert_eq!(
        m,
        "the track rule of met1 (tracks[0]) has x_pitch_um = 0.0105 um; it must be a whole number of DBU (1000 per micron) in the coordinate range"
    );
    let (c, m) = err(&[rule("met1", 0.0, 0.01, f64::NAN, 0.01)]);
    assert_eq!(c, "FLP0047");
    assert_eq!(
        m,
        "the track rule of met1 (tracks[0]) has y_offset_um = NaN; it must be a finite number"
    );
}

#[test]
fn a_rule_on_a_layer_that_is_not_routing_is_flp0046() {
    for bad in ["via1", "met9"] {
        let (c, m) = err(&[
            rule("met1", 0.0, 0.01, 0.0, 0.01),
            rule(bad, 0.0, 0.01, 0.0, 0.01),
        ]);
        assert_eq!(c, "FLP0046");
        assert_eq!(
            m,
            format!(
                "tracks[1] names {bad}, which is not a routing layer of the library set; routing layers: met1, met2"
            )
        );
    }
}

/// The `M2` rules of the ASAP7 platform of the reference flow (`make_tracks.tcl`): one X
/// pattern seven times and seven Y patterns, one per track of a 270 nm row.
#[test]
fn rules_of_one_layer_add_their_patterns_once_each() {
    let mut lib = library(unit(), Vec::new());
    lib.layers.push({
        let mut m2 = layer("M2", LayerKind::Routing, Some(Direction::Horizontal), 36);
        m2.width = 18;
        m2
    });
    let libs = libset_of(lib);
    let given: Vec<TrackRuleUm> = [0.045, 0.081, 0.117, 0.153, 0.189, 0.225, 0.270]
        .into_iter()
        .map(|y| rule("M2", 0.009, 0.036, y, 0.270))
        .chain([rule("met1", 0.0, 0.01, 0.0, 0.01)])
        .collect();
    let r = rules(&libs, Some(&given)).unwrap();
    let (planned, notes) = plan(&libs, die(2700, 2700), &r.rules);
    assert_eq!(notes.len(), 0);
    let m2 = LayerId::new(3);
    // X: (2700 - 9) / 36 + 1 = 75 from 9; 9 - 9 = 0 is inside. Last 9 + 74 * 36 = 2673.
    assert_eq!(of_layer(&planned, m2, TrackDir::X), [pat(9, 75, 36)]);
    // Y: from each offset, (2700 - y) / 270 + 1 tracks; the last of the 270 rule is at
    // 2700, 2700 + 9 > 2700, so 9.
    assert_eq!(
        of_layer(&planned, m2, TrackDir::Y),
        [
            pat(45, 10, 270),
            pat(81, 10, 270),
            pat(117, 10, 270),
            pat(153, 10, 270),
            pat(189, 10, 270),
            pat(225, 10, 270),
            pat(270, 9, 270),
        ]
    );
    // Grouped by layer in rule order, X before Y.
    let order: Vec<(u32, TrackDir)> = planned
        .iter()
        .map(|t| (t.layer.raw(), t.dir))
        .collect::<Vec<_>>()
        .into_iter()
        .fold(Vec::new(), |mut v, x| {
            if v.last() != Some(&x) {
                v.push(x);
            }
            v
        });
    assert_eq!(
        order,
        [
            (3, TrackDir::X),
            (3, TrackDir::Y),
            (0, TrackDir::X),
            (0, TrackDir::Y)
        ]
    );
}

#[test]
fn a_rule_that_makes_no_tracks_is_a_warning() {
    let libs = libs();
    let r = rules(
        &libs,
        Some(&[
            rule("met1", 0.0, 0.01, 0.06, 0.01),
            rule("met2", 0.0, 0.1, 0.0, 0.01),
        ]),
    )
    .unwrap();
    // met1: y_offset 60 past a die 50 high: no tracks at all. met2: one x track at 100 in a
    // die 100 wide, whose half width 2 reaches past it; y from 10.
    let (planned, notes) = plan(&libs, die(100, 50), &r.rules);
    assert_eq!(
        planned,
        [PlannedTracks {
            layer: LayerId::new(1),
            dir: TrackDir::Y,
            pattern: pat(10, 4, 10)
        }]
    );
    let notes: Vec<(&str, &str)> = notes
        .iter()
        .map(|n| (n.code().as_str(), n.message.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            (
                "FLP0048",
                "the track rule of met1 makes no tracks: y_offset is 60 DBU, past the die side of 50 DBU"
            ),
            (
                "FLP0048",
                "the track rule of met2 makes no x tracks: the die leaves no room for a track whose half width stays inside"
            ),
        ]
    );
}

#[test]
#[allow(
    clippy::many_single_char_names,
    reason = "rows a, b, c and the transaction"
)]
fn replace_deletes_the_patterns_of_the_named_layers_only() {
    let mut db = design_on(library(unit(), Vec::new()), 1, 0);
    let (c, m) = {
        let e = replace(&db.snapshot().design, None).unwrap_err();
        (e.code().as_str().to_owned(), e.message)
    };
    assert_eq!(
        (c.as_str(), m.as_str()),
        ("FLP0049", "the design has no die; tracks run over the die")
    );
    let mut t = db.begin();
    t.set_die(Some(die(100, 100))).unwrap();
    let a = t.add_track(LayerId::new(0), TrackDir::X, 1, 2, 3).unwrap();
    let b = t.add_track(LayerId::new(1), TrackDir::Y, 1, 2, 3).unwrap();
    let c = t.add_track(LayerId::new(0), TrackDir::Y, 1, 2, 3).unwrap();
    t.delete_track(c).unwrap();
    let _ = t.commit("tracks");
    let r = replace(
        &db.snapshot().design,
        Some(&[rule("met1", 0.0, 0.01, 0.0, 0.05)]),
    )
    .unwrap();
    assert_eq!(r.delete, [a]);
    assert!(!r.delete.contains(&b));
    assert_eq!(
        r.add,
        [
            PlannedTracks {
                layer: LayerId::new(0),
                dir: TrackDir::X,
                pattern: pat(10, 9, 10)
            },
            PlannedTracks {
                layer: LayerId::new(0),
                dir: TrackDir::Y,
                pattern: pat(50, 1, 50)
            },
        ]
    );
    // The default names every routing layer: both patterns go.
    let r = replace(&db.snapshot().design, None).unwrap();
    assert_eq!(r.delete, [a, b]);
    assert_eq!(r.notes[0].code().as_str(), "FLP0045");
}
