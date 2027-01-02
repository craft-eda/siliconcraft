#![allow(clippy::unwrap_used, reason = "test code")]

use std::num::NonZeroU8;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::LayerId;
use craft_db::TrackDir;
use craft_db::library::{
    MasterClass, MasterPin, PinDirection, PinThresholds, PinUse, Shape, SiteClass,
};
use craft_db::tracks::{TrackMask, TrackPattern};

use super::{Masked, SiteRow, assign, assign_or_leave_out};
use crate::init::tests::{
    design_of, lef_rule, library, libset_of, master, params, plan, site_sized,
};
use crate::tracks::{PlannedTracks, TrackRuleUm, replace, rules};

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// A pin with one shape on `met2` (layer 1), or on `met1` (layer 0) with `layer` 0.
fn pin(name: &str, layer: u32, rect: (i32, i32, i32, i32), mask: u32) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction: PinDirection::Input,
        use_: PinUse::Signal,
        cap_ff: 0.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function: None,
        three_state: None,
        shapes: vec![Shape {
            layer: LayerId::new(layer),
            rect: Rect::new(p(rect.0, rect.1), p(rect.2, rect.3)),
            mask: Some(mask),
        }],
        thresholds: PinThresholds::default(),
        pad: None,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    }
}

/// Cells of `height`, 40 wide, on the site `unit` of `site_width`, and `masks` masks on `met1`
/// (vertical, pitch 10) and `met2` (horizontal, pitch 10).
fn libs(
    masks: u32,
    site_width: i32,
    height: i32,
    cells: &[(&str, Vec<MasterPin>)],
) -> craft_db::LibSet {
    let extra = cells
        .iter()
        .map(|(name, pins)| {
            let mut m = master(name, MasterClass::Core, p(40, height));
            m.pins = pins.clone();
            m
        })
        .collect();
    let site = site_sized("unit", SiteClass::Core, site_width, height);
    let mut lib = library(vec![site], extra);
    // The cells of the base library have another height and do not count.
    lib.layers[0].masks = Some(masks);
    lib.layers[1].masks = Some(masks);
    libset_of(lib)
}

/// `n` rows of height `height` from y = 0, all `N` or alternating `N` and `FS`.
fn rows(n: i32, height: i32, flip: bool) -> Vec<SiteRow<'static>> {
    (0..n)
        .map(|r| SiteRow {
            site: "unit",
            origin: p(0, r * height),
            orient: if flip && r % 2 == 1 {
                Orient::FS
            } else {
                Orient::N
            },
            count: 10,
            step: p(20, 0),
        })
        .collect()
}

/// One cycling pattern of `met2` (`Y`) or `met1` (`X`) tracks every 10 from `start`.
fn tracks(dir: TrackDir, start: i32) -> Vec<PlannedTracks> {
    vec![PlannedTracks {
        layer: LayerId::new(u32::from(dir == TrackDir::Y)),
        dir,
        pattern: TrackPattern {
            start,
            count: 100,
            step: 10,
            mask: None,
        },
    }]
}

/// The first mask chosen, or the code of the failure.
fn choose(
    libs: &craft_db::LibSet,
    rows: &[SiteRow<'_>],
    dir: TrackDir,
    start: i32,
) -> Result<u8, String> {
    let mut planned = tracks(dir, start);
    let Masked { failed, note } = assign(libs, rows, &mut planned);
    if let Some(f) = failed.first() {
        assert!(note.is_none());
        assert_eq!(planned[0].pattern.mask, None, "never a silent choice");
        return Err(f.why.code().as_str().to_owned());
    }
    assert_eq!(note.unwrap().code().as_str(), "FLP0176");
    let mask = planned[0].pattern.mask.unwrap();
    assert!(!mask.same);
    Ok(mask.first.get())
}

/// A horizontal pin at the height `y` of the cell.
fn level(name: &str, y: i32, mask: u32) -> MasterPin {
    pin(name, 1, (0, y - 2, 30, y + 2), mask)
}

/// Two masks, the pin on the second track of an unflipped row from y = 0. The track of the
/// pin in row `r` is `r T + 1` (`N`) and `(r + 1) T - 1` (`FS`) for `T` tracks per row, so the
/// answer depends on `T` and on the flip.
#[test]
fn rows_with_odd_even_and_fractional_tracks_flipped_and_unflipped() {
    let conflict = || Err("FLP0175".to_owned());
    for (height, flip, want) in [
        // Three tracks: row 1 unflipped starts on the other mask, flipped it does not.
        (30, false, conflict()),
        (30, true, Ok(1)),
        // Four tracks agree both ways.
        (40, false, Ok(1)),
        (40, true, Ok(1)),
        // Three and a half tracks: row 2 unflipped and row 1 flipped are on the other mask.
        (35, false, conflict()),
        (35, true, conflict()),
    ] {
        let l = libs(2, 20, height, &[("a", vec![level("A", 10, 2)])]);
        let got = choose(&l, &rows(3, height, flip), TrackDir::Y, 0);
        assert_eq!(got, want, "height {height} flip {flip}");
    }
}

#[test]
fn the_choice_follows_the_pin_mask_and_the_track_offset() {
    let l = libs(2, 20, 40, &[("a", vec![level("A", 10, 1)])]);
    assert_eq!(choose(&l, &rows(3, 40, true), TrackDir::Y, 0), Ok(2));
    // Tracks half a pitch off the row edges: a flipped row mirrors the cycle for an even and
    // an odd number of tracks alike, and unflipped rows see an even number only.
    for height in [30, 40] {
        let l = libs(2, 20, height, &[("a", vec![level("A", 5, 1)])]);
        let up = choose(&l, &rows(3, height, false), TrackDir::Y, 5);
        assert_eq!(up.is_ok(), height == 40, "{height}");
        assert_eq!(
            choose(&l, &rows(3, height, true), TrackDir::Y, 5),
            Err("FLP0175".to_owned()),
            "{height}"
        );
    }
}

#[test]
fn three_masks() {
    // Three tracks per row: the unflipped rows repeat the cycle, a flipped row maps track `a`
    // to `-a`, which agrees for the track on the row edge only.
    let l = libs(3, 20, 30, &[("a", vec![level("A", 10, 3)])]);
    assert_eq!(choose(&l, &rows(4, 30, false), TrackDir::Y, 0), Ok(2));
    assert_eq!(
        choose(&l, &rows(4, 30, true), TrackDir::Y, 0),
        Err("FLP0175".to_owned())
    );
    let l = libs(3, 20, 30, &[("a", vec![level("A", 0, 3)])]);
    assert_eq!(choose(&l, &rows(4, 30, true), TrackDir::Y, 0), Ok(3));
    // Four tracks per row do not hold a whole number of cycles.
    let l = libs(3, 20, 40, &[("a", vec![level("A", 0, 3)])]);
    assert_eq!(
        choose(&l, &rows(4, 40, false), TrackDir::Y, 0),
        Err("FLP0175".to_owned())
    );
}

#[test]
fn the_error_names_the_layer_and_the_cells() {
    let l = libs(
        2,
        20,
        40,
        &[
            ("a", vec![level("A", 10, 1)]),
            ("b", vec![level("B", 20, 2)]),
            ("c", vec![level("C", 10, 2)]),
        ],
    );
    let mut planned = tracks(TrackDir::Y, 0);
    let out = assign(&l, &rows(2, 40, true), &mut planned);
    assert_eq!(out.failed.len(), 1);
    // Cells `a` and `b` agree (the pin of `b` is one track up with the other mask); the first
    // row of the first cell that asks is named.
    assert_eq!(
        out.failed[0].why.message,
        "no first mask of the Y tracks of layer met2 agrees with the cell pins: pin A of cell a on a N row needs mask 2, and pin C of cell c on a N row needs mask 1"
    );
}

#[test]
fn vertical_tracks_agree_at_every_site_and_in_mirrored_rows() {
    // A vertical pin on the track 10 from the left edge of the cell.
    let a = || vec![("a", vec![pin("A", 0, (8, 5, 12, 35), 2)])];
    // Sites of two pitches keep the cycle, sites of one pitch do not.
    let wide = libs(2, 20, 40, &a());
    assert_eq!(choose(&wide, &rows(2, 40, true), TrackDir::X, 0), Ok(1));
    let narrow = libs(2, 10, 40, &a());
    let mut sites = rows(2, 40, true);
    for r in &mut sites {
        r.step = p(10, 0);
    }
    assert_eq!(
        choose(&narrow, &sites, TrackDir::X, 0),
        Err("FLP0175".to_owned())
    );
    // A mirrored row puts the pin 30 from the left edge, three tracks in.
    let mut mirrored = rows(2, 40, false);
    mirrored[1].orient = Orient::FN;
    assert_eq!(choose(&wide, &mirrored, TrackDir::X, 0), Ok(1));
    // Tracks from 3: the pin 6 to 8 is on a track only in the mirrored row, 33 from the edge.
    let odd = libs(2, 20, 40, &[("a", vec![pin("A", 0, (6, 5, 8, 35), 1)])]);
    assert_eq!(choose(&odd, &mirrored, TrackDir::X, 3), Ok(2));
}

#[test]
fn shapes_that_lie_on_no_track_ask_for_nothing() {
    let free = |pins: Vec<MasterPin>| {
        let l = libs(2, 20, 30, &[("a", pins)]);
        let mut planned = tracks(TrackDir::Y, 0);
        let out = assign(&l, &rows(3, 30, false), &mut planned);
        assert!(out.failed.is_empty(), "{:?}", out.failed);
        let note = out.note.unwrap().message;
        assert_eq!(
            note,
            "first track masks chosen, cycling from there: met2 Y mask 1 (no cell pin lies on these tracks)"
        );
    };
    // As wide as the step: not one track. Across the tracks. Between two tracks.
    free(vec![pin("A", 1, (0, 5, 30, 15), 2)]);
    free(vec![pin("A", 1, (0, 8, 2, 14), 2)]);
    free(vec![pin("A", 1, (0, 12, 30, 18), 2)]);
    // A pin without a mask.
    let mut bare = level("A", 10, 2);
    bare.shapes[0].mask = None;
    free(vec![bare]);
}

/// The pins of a cell need not have the spacing of the planned tracks: a pin off the centre of
/// a track has no say, also when the track line touches it.
#[test]
fn a_pin_off_the_centre_of_a_track_asks_for_nothing() {
    // Pin `B` (19 to 23) holds the track line 20 and has the mask of its neighbour `A`.
    let uneven = || vec![level("A", 10, 2), level("B", 21, 2)];
    let l = libs(2, 20, 40, &[("a", uneven())]);
    assert_eq!(choose(&l, &rows(3, 40, true), TrackDir::Y, 0), Ok(1));
    // An odd width: the centre line is half a unit off the track 20.
    let odd = pin("B", 1, (0, 18, 30, 23), 2);
    let l = libs(2, 20, 40, &[("a", vec![level("A", 10, 2), odd])]);
    assert_eq!(choose(&l, &rows(3, 40, true), TrackDir::Y, 0), Ok(1));
    // On the centre it counts.
    let l = libs(
        2,
        20,
        40,
        &[("a", vec![level("A", 10, 2), level("B", 20, 2)])],
    );
    assert_eq!(
        choose(&l, &rows(3, 40, true), TrackDir::Y, 0),
        Err("FLP0175".to_owned())
    );
}

fn masked_rule(layer: &str, x: Option<u32>, y: Option<u32>, same: bool) -> TrackRuleUm {
    TrackRuleUm {
        x_mask: x,
        x_same_mask: same && x.is_some(),
        y_mask: y,
        y_same_mask: same && y.is_some(),
        ..lef_rule(layer)
    }
}

#[test]
fn a_rule_checks_its_masks() {
    let l = libs(3, 20, 40, &[]);
    let r = rules(&l, Some(&[masked_rule("met2", Some(3), Some(1), true)])).unwrap();
    let mask = |m: u8| {
        Some(TrackMask {
            first: NonZeroU8::new(m).unwrap(),
            same: true,
        })
    };
    assert_eq!((r.rules[0].2.x, r.rules[0].2.y), (mask(3), mask(1)));
    for (rule, why) in [
        (
            masked_rule("met2", Some(4), None, false),
            "the track rule of met2 (tracks[0]) has x_mask = 4; the layer has 3 mask(s)",
        ),
        (
            masked_rule("met2", None, Some(0), false),
            "the track rule of met2 (tracks[0]) has y_mask = 0; the layer has 3 mask(s)",
        ),
        (
            TrackRuleUm {
                y_same_mask: true,
                ..lef_rule("met2")
            },
            "the track rule of met2 (tracks[0]) has y_same_mask without y_mask",
        ),
    ] {
        let e = rules(&l, Some(&[rule])).unwrap_err();
        assert_eq!((e.code().as_str(), e.message.as_str()), ("FLP0174", why));
    }
}

#[test]
fn several_patterns_need_their_masks() {
    let l = libs(2, 20, 40, &[]);
    let two = |mask: Option<u32>| {
        let mut b = masked_rule("met2", mask, mask, true);
        b.x_offset_um = 0.02;
        b.y_offset_um = 0.02;
        [masked_rule("met2", mask, mask, true), b]
    };
    let die = Rect::new(p(0, 0), p(400, 400));
    let r = rules(&l, Some(&two(None))).unwrap();
    let (mut planned, _) = crate::tracks::plan(&l, die, &r.rules);
    let out = assign(&l, &[], &mut planned);
    let codes: Vec<&str> = out.failed.iter().map(|f| f.why.code().as_str()).collect();
    assert_eq!(codes, ["FLP0177", "FLP0177"]);
    let r = rules(&l, Some(&two(Some(2)))).unwrap();
    let (mut planned, _) = crate::tracks::plan(&l, die, &r.rules);
    let given = planned.clone();
    let out = assign(&l, &[], &mut planned);
    assert!(out.failed.is_empty() && out.note.is_none());
    assert_eq!(planned, given);
    // The same tracks with two masks.
    let r = rules(
        &l,
        Some(&[
            masked_rule("met2", Some(1), Some(1), true),
            masked_rule("met2", Some(2), Some(2), true),
        ]),
    )
    .unwrap();
    let (mut planned, _) = crate::tracks::plan(&l, die, &r.rules);
    let out = assign(&l, &[], &mut planned);
    let codes: Vec<&str> = out.failed.iter().map(|f| f.why.code().as_str()).collect();
    assert_eq!(codes, ["FLP0174", "FLP0174"]);
}

#[test]
fn the_trial_file_leaves_out_what_has_no_mask() {
    let l = libs(2, 20, 30, &[("a", vec![level("A", 10, 2)])]);
    let mut planned = tracks(TrackDir::Y, 0);
    planned.extend(tracks(TrackDir::X, 0));
    let notes = assign_or_leave_out(&l, &rows(3, 30, false), &mut planned);
    let codes: Vec<&str> = notes.iter().map(|n| n.code().as_str()).collect();
    assert_eq!(codes, ["FLP0176", "FLP0178"]);
    assert_eq!(planned.len(), 1);
    assert_eq!(planned[0].dir, TrackDir::X);
}

/// `floorplan.init` and `floorplan.tracks` give the tracks their masks, and stop when none
/// agrees.
#[test]
fn the_floorplan_steps_mask_their_tracks() {
    // The test floorplan: site `unit` 20 by 40, no margin, a die of whole rows.
    let l = || libs(2, 20, 40, &[("a", vec![level("A", 10, 2)])]);
    let db = design_of(l(), "a", 4, 0);
    let mut params = params();
    params.tracks = Some(vec![lef_rule("met1"), lef_rule("met2")]);
    let made = plan(&db, &params).unwrap();
    assert!(made.rows.len() > 1);
    let first: Vec<(TrackDir, u32, u8)> = made
        .tracks
        .iter()
        .map(|t| (t.dir, t.layer.raw(), t.pattern.mask.unwrap().first.get()))
        .collect();
    assert_eq!(
        first,
        [
            (TrackDir::X, 0, 1),
            (TrackDir::Y, 0, 1),
            (TrackDir::X, 1, 1),
            // The tracks start one pitch in, so the pin at 10 is on the first one.
            (TrackDir::Y, 1, 2),
        ]
    );
    assert!(made.notes.iter().any(|n| n.code().as_str() == "FLP0176"));

    // The design as the plan made it: the same tracks from `floorplan.tracks`.
    let mut db = design_of(l(), "a", 4, 0);
    let mut t = db.begin();
    t.set_die(Some(made.die)).unwrap();
    for r in &made.rows {
        t.add_row(&r.name, &r.site, r.origin, r.orient, r.count, r.step);
    }
    let _ = t.commit("rows");
    let again = replace(&db.snapshot().design, params.tracks.as_deref()).unwrap();
    assert_eq!(again.add, made.tracks);
    assert!(again.notes.iter().any(|n| n.code().as_str() == "FLP0176"));

    // Rows of three tracks: no first mask fits the flipped and unflipped rows.
    let bad = libs(2, 20, 35, &[("a", vec![level("A", 10, 2)])]);
    let db = design_of(bad, "a", 4, 0);
    let e = plan(&db, &params).unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0175");
    assert!(
        e.message.contains("layer met2") && e.message.contains("cell a"),
        "{}",
        e.message
    );
}
