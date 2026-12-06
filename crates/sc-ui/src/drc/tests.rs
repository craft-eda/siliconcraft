//! The model of the DRC panel without a window: what it asks, when, and what it keeps.

use super::wire::{CheckOut, Filter, Hit, LayerCount, Marker, Row, RuleCount, Scope};
use super::{Answer, Ask, Drc, Reply};
use crate::timing::wire::StateWire;

fn ready(build: u64) -> StateWire {
    StateWire {
        state: "ready".into(),
        build: Some(build),
        version: Some(14),
        age_secs: Some(120.0),
        build_secs: Some(41.8),
        markers: Some(1284),
        scope: Some("all".into()),
        ..StateWire::default()
    }
}

fn state(kind: &str) -> StateWire {
    StateWire {
        state: kind.into(),
        ..StateWire::default()
    }
}

fn check() -> CheckOut {
    CheckOut {
        violations: 1284,
        rules: vec![
            RuleCount {
                code: "DRC0004".into(),
                rule: "metal_spacing".into(),
                title: "MetalSpacing".into(),
                count: 586,
            },
            RuleCount {
                code: "DRC0001".into(),
                rule: "short".into(),
                title: "Short".into(),
                count: 212,
            },
        ],
        layers: vec![LayerCount {
            layer: "met2".into(),
            kind: "routing".into(),
            count: 412,
        }],
    }
}

fn answer(ask: &Ask, reply: Reply) -> Answer {
    Answer {
        ask: ask.clone(),
        reply,
    }
}

/// A model whose check of scope all is ready with build 3, its counts in, and the requests of the
/// list it sent and that are not answered yet.
fn loaded_with() -> (Drc, Vec<Ask>) {
    let mut d = Drc::new("c");
    open_with(
        &mut d,
        "c",
        0.0,
        [state("not_run"), state("not_run"), ready(3)],
    );
    let asks = d.tick(0.1);
    assert_eq!(d.scope, Scope::All);
    let chk = asks
        .iter()
        .find(|a| matches!(a, Ask::Check { .. }))
        .unwrap()
        .clone();
    d.apply(0.1, "c", answer(&chk, Reply::Check(check())));
    let rest = asks
        .into_iter()
        .filter(|a| !matches!(a, Ask::Check { .. }))
        .collect();
    (d, rest)
}

/// [`loaded_with`] with the requests of the list answered as empty.
fn loaded() -> Drc {
    let (mut d, asks) = loaded_with();
    for a in asks {
        let r = match a {
            Ask::Page { .. } => Reply::Page(Vec::new(), None),
            Ask::Count { .. } => Reply::Count(0),
            _ => continue,
        };
        d.apply(0.2, "c", answer(&a, r));
    }
    d
}

#[test]
fn a_check_that_has_not_run_is_started_by_the_button_and_polled_while_it_runs() {
    let mut d = Drc::new("c");
    open_with(
        &mut d,
        "c",
        0.0,
        [state("not_run"), state("not_run"), state("not_run")],
    );
    d.set_scope(Scope::All);
    // Not run: nothing more is asked by itself; the check is the user's to start.
    assert_eq!(d.tick(5.0), []);
    assert_eq!(d.analysis(5.0), crate::kit::analysis::AnalysisState::NotRun);
    d.run();
    let asks = d.tick(5.0);
    assert_eq!(
        asks,
        [Ask::Check {
            cid: "c".into(),
            scope: Scope::All
        }]
    );
    // The command answers with the state of the job it started.
    d.apply(5.0, "c", answer(&asks[0], Reply::Pending(state("running"))));
    assert!(d.running());
    assert!(d.needs_wake(5.0));
    let asks = d.tick(6.1);
    assert_eq!(
        asks,
        [Ask::State {
            cid: "c".into(),
            scope: Scope::All
        }]
    );
    // Ready: the counts, the first page and the count of the list are asked under the build.
    d.apply(6.1, "c", answer(&asks[0], Reply::State(ready(7))));
    let asks = d.tick(7.2);
    assert!(asks.iter().any(|a| matches!(a, Ask::Check { .. })));
    assert!(asks.iter().any(
        |a| matches!(a, Ask::Page { build: 7, after: None, filter, .. } if *filter == Filter::default())
    ));
    assert!(asks.iter().any(|a| matches!(
        a,
        Ask::Count {
            build: 7,
            after: None,
            ..
        }
    )));
    // A ready check is the answer of the view: the button asks for no new run.
    d.run();
    assert!(!d.tick(8.0).iter().any(|a| matches!(a, Ask::Rerun { .. })));
    // A failed one (a cancel) runs again.
    let st = Ask::State {
        cid: "c".into(),
        scope: Scope::All,
    };
    d.apply(9.0, "c", answer(&st, Reply::State(state("failed"))));
    d.run();
    assert!(d.tick(11.0).iter().any(|a| matches!(
        a,
        Ask::Rerun {
            scope: Scope::All,
            ..
        }
    )));
}

#[test]
fn the_header_says_the_scope_the_markers_and_the_time_from_the_data() {
    let d = loaded();
    assert_eq!(
        d.info().as_deref(),
        Some("scope all · 1\u{202F}284 markers · 41.8 s")
    );
    assert_eq!(Drc::new("c").info(), None);
}

#[test]
fn a_filter_starts_the_list_over_and_a_click_on_the_same_row_takes_it_off() {
    let (mut d, asks) = loaded_with();
    let count = asks
        .iter()
        .find(|a| matches!(a, Ask::Count { .. }))
        .unwrap()
        .clone();
    d.apply(0.5, "c", answer(&count, Reply::Count(1284)));
    let page = asks
        .into_iter()
        .find(|a| matches!(a, Ask::Page { .. }))
        .unwrap();
    let row = |id: u32| Row {
        id,
        rule: "metal_spacing".into(),
        title: "MetalSpacing".into(),
        layer: "met2".into(),
        rect: [0, 0, 10, 10],
        owners: Vec::new(),
    };
    d.apply(
        1.0,
        "c",
        answer(
            &page,
            Reply::Page(vec![row(1), row(2)], Some("marker:all/2".into())),
        ),
    );
    d.next_page();
    assert_eq!(d.first_index(), 51);
    let asks = d.tick(2.0);
    assert!(
        asks.iter()
            .any(|a| matches!(a, Ask::Page { after: Some(x), .. } if x == "marker:all/2"))
    );
    d.filter_layer(Some("met2"));
    assert_eq!(d.filter.layer.as_deref(), Some("met2"));
    assert_eq!(d.first_index(), 1, "a filter starts at the first page");
    let asks = d.tick(3.0);
    assert!(asks.iter().any(
        |a| matches!(a, Ask::Count { filter, after: None, .. } if filter.layer.as_deref() == Some("met2"))
    ));
    d.filter_layer(Some("met2"));
    assert_eq!(d.filter.layer, None, "the same row takes the filter off");
    d.filter_rule(Some("short"));
    d.filter_within(Some([0, 0, 40_000, 40_000]));
    assert_eq!(
        d.filter,
        Filter {
            rule: Some("short".into()),
            layer: None,
            owner: None,
            within: Some([0, 0, 40_000, 40_000])
        }
    );
    // An owner from the offers: the field is cleared and its name shown on the chip.
    let hit = Hit {
        kind: "net".into(),
        reference: "net:alu_result[17]".into(),
        name: "alu_result[17]".into(),
    };
    d.owner_text = "alu17".into();
    d.filter_owner(Some(&hit));
    assert_eq!(d.filter.owner.as_deref(), Some("net:alu_result[17]"));
    assert_eq!(d.owner_name.as_deref(), Some("alu_result[17]"));
    assert_eq!(d.owner_text, "");
}

#[test]
fn the_owner_field_asks_for_offers_once_per_text() {
    let mut d = Drc::new("c");
    let _ = d.tick(0.0);
    d.owner_text = "alu".into();
    let asks = d.tick(0.0);
    let s = asks
        .iter()
        .find(|a| matches!(a, Ask::Suggest { .. }))
        .unwrap()
        .clone();
    assert_eq!(
        s,
        Ask::Suggest {
            cid: "c".into(),
            text: "alu".into()
        }
    );
    d.apply(0.1, "c", answer(&s, Reply::Hits(Vec::new())));
    assert!(!d.tick(0.2).iter().any(|a| matches!(a, Ask::Suggest { .. })));
}

#[test]
fn a_pick_asks_for_the_marker_and_its_place_and_the_label_has_the_values_in_um() {
    let (mut d, asks) = loaded_with();
    for a in asks {
        if let Ask::Count { after: None, .. } = a {
            d.apply(1.0, "c", answer(&a, Reply::Count(412)));
        }
    }
    d.pick(17, None, None);
    let asks = d.tick(2.0);
    let obj = asks
        .iter()
        .find(|a| matches!(a, Ask::Object { id: 17, .. }))
        .unwrap()
        .clone();
    // Its place is asked once the marker is known to be in the list on screen.
    assert!(
        !asks
            .iter()
            .any(|a| matches!(a, Ask::Count { after: Some(_), .. }))
    );
    let m = Marker {
        id: 17,
        rule: "metal_spacing".into(),
        title: "MetalSpacing".into(),
        layer: "met2".into(),
        rect: [1_284_215, 902_180, 1_284_355, 902_910],
        measure: Some("spacing".into()),
        required: Some(140),
        value: Some(118),
        ..Marker::default()
    };
    d.apply(2.0, "c", answer(&obj, Reply::Object(Box::new(m.clone()))));
    let pos = d
        .tick(2.1)
        .into_iter()
        .find(|a| matches!(a, Ask::Count { after: Some(_), .. }))
        .unwrap();
    assert!(matches!(&pos, Ask::Count { after: Some(x), .. } if x == "marker:all/17"));
    // 409 markers come after it: it is the third.
    d.apply(2.2, "c", answer(&pos, Reply::Count(409)));
    assert_eq!(d.pick.as_ref().unwrap().index, Some(3));
    // A marker outside the filter on screen gets no place.
    d.filter_layer(Some("met1"));
    d.pick(18, None, None);
    let obj18 = d
        .tick(3.0)
        .into_iter()
        .find(|a| matches!(a, Ask::Object { id: 18, .. }))
        .unwrap();
    d.apply(
        3.0,
        "c",
        answer(
            &obj18,
            Reply::Object(Box::new(Marker {
                id: 18,
                rule: "short".into(),
                layer: "met2".into(),
                ..Marker::default()
            })),
        ),
    );
    assert!(
        !d.tick(3.1)
            .iter()
            .any(|a| matches!(a, Ask::Count { after: Some(_), .. }))
    );
    assert_eq!(d.pick.as_ref().unwrap().index, None);
    d.filter_layer(None);
    d.pick(17, None, None);
    d.pick.as_mut().unwrap().marker = Some(m);
    assert_eq!(
        d.label(1000.0).as_deref(),
        Some("MetalSpacing · met2 · 0.118 < 0.140")
    );
    // A marker of a rule kind with no number is named without values.
    let mut short = d.pick.clone().unwrap().marker.unwrap();
    short.measure = None;
    d.pick.as_mut().unwrap().marker = Some(short);
    assert_eq!(d.label(1000.0).as_deref(), Some("MetalSpacing · met2"));
    // A diagonal is the distance between the corners; an area is in µm².
    let diag = Marker {
        measure: Some("diagonal".into()),
        required: Some(100),
        dxy: Some((30, 40)),
        ..Marker::default()
    };
    assert_eq!(
        super::measured(&diag, 1000.0),
        Some(("0.050".into(), "0.100".into()))
    );
    let area = Marker {
        measure: Some("area".into()),
        required: Some(50_000),
        value: Some(40_000),
        ..Marker::default()
    };
    assert_eq!(
        super::measured(&area, 1000.0),
        Some(("0.040".into(), "0.050".into()))
    );
}

#[test]
fn an_answer_of_another_build_scope_or_content_id_is_dropped() {
    let mut d = loaded();
    let old = Ask::Page {
        cid: "c".into(),
        scope: Scope::All,
        build: 2,
        filter: Filter::default(),
        after: None,
    };
    let rows = |d: &Drc| d.page.as_ref().map(|p| p.0.len());
    d.apply(
        1.0,
        "c",
        answer(&old, Reply::Page(vec![Row::default()], None)),
    );
    assert_eq!(rows(&d), Some(0));
    let other = Ask::Page {
        cid: "c".into(),
        scope: Scope::Routed,
        build: 3,
        filter: Filter::default(),
        after: None,
    };
    d.apply(
        1.0,
        "c",
        answer(&other, Reply::Page(vec![Row::default()], None)),
    );
    assert_eq!(rows(&d), Some(0));
    let wrong_cid = Ask::Page {
        cid: "x".into(),
        scope: Scope::All,
        build: 3,
        filter: Filter::default(),
        after: None,
    };
    d.apply(
        1.0,
        "c",
        answer(&wrong_cid, Reply::Page(vec![Row::default()], None)),
    );
    assert_eq!(rows(&d), Some(0));
    // A new build clears what was loaded.
    assert!(d.check.is_some());
    let st = Ask::State {
        cid: "c".into(),
        scope: Scope::All,
    };
    d.apply(2.0, "c", answer(&st, Reply::State(ready(4))));
    assert!(d.check.is_none());
    // Another scope is another job: its own state shows, the check of all does not.
    d.set_scope(Scope::Routed);
    assert_eq!(d.state().map(|s| s.state.as_str()), Some("not_run"));
    assert!(d.check.is_none() && d.build().is_none());
}

/// The count of the HUD follows the view: after a pan or a zoom the old count is not shown, a
/// frame comes to ask for the new box even when the canvas is still, and the count shown is the
/// `design.find` count of the new box.
#[test]
fn the_markers_in_view_follow_the_view_after_a_pan() {
    let mut d = loaded();
    let in_view = |d: &mut Drc, now: f64| {
        d.tick(now)
            .into_iter()
            .find(|a| matches!(a, Ask::InView { .. }))
    };
    d.view = Some([0, 0, 530_000, 530_000]);
    let iv = in_view(&mut d, 1.0).unwrap();
    d.apply(
        1.0,
        "c",
        answer(&iv, Reply::InView(Some(25_532), vec![1], true)),
    );
    assert_eq!(d.in_view_count(), Some(25_532));
    assert!(!d.needs_wake(1.0));
    // A pan: the canvas is still afterwards, and the count of the old box is not shown.
    d.view = Some([100_000, 100_000, 200_000, 200_000]);
    assert_eq!(d.in_view_count(), None);
    assert!(
        d.needs_wake(1.5),
        "a frame must come to ask for the new box"
    );
    let iv = in_view(&mut d, 1.5).unwrap();
    assert!(matches!(
        &iv,
        Ask::InView {
            within: [100_000, 100_000, 200_000, 200_000],
            after: None,
            ..
        }
    ));
    d.apply(
        1.5,
        "c",
        answer(&iv, Reply::InView(Some(412), vec![7], false)),
    );
    assert_eq!(d.in_view_count(), Some(412));
    // A rule taken off on the canvas is another count too.
    d.hidden.insert("short".into());
    assert_eq!(d.in_view_count(), None);
}

#[test]
fn the_hud_steps_through_the_markers_in_view_page_by_page_and_wraps() {
    let mut d = loaded();
    d.view = Some([0, 0, 1000, 1000]);
    let in_view = |d: &mut Drc, now: f64| {
        d.tick(now)
            .into_iter()
            .find(|a| matches!(a, Ask::InView { .. }))
    };
    let iv = in_view(&mut d, 1.0).unwrap();
    assert!(matches!(&iv, Ask::InView { after: None, .. }));
    d.apply(
        1.0,
        "c",
        answer(&iv, Reply::InView(Some(14), vec![4, 9], true)),
    );
    assert_eq!(d.in_view.as_ref().unwrap().count, 14);
    d.step(1);
    assert_eq!(d.pick.as_ref().unwrap().id, 4);
    d.step(1);
    assert_eq!(d.pick.as_ref().unwrap().id, 9);
    // Past the end of the page: the next page, after the last marker of this one.
    d.step(1);
    let iv = in_view(&mut d, 2.0).unwrap();
    assert!(matches!(&iv, Ask::InView { after: Some(9), .. }), "{iv:?}");
    d.apply(
        2.0,
        "c",
        answer(&iv, Reply::InView(None, vec![30, 31], false)),
    );
    assert_eq!(d.pick.as_ref().unwrap().id, 30);
    // Before the first of a page: the page before, its last marker.
    d.step(-1);
    let iv = in_view(&mut d, 3.0).unwrap();
    assert!(matches!(&iv, Ask::InView { after: None, .. }));
    d.apply(
        3.0,
        "c",
        answer(&iv, Reply::InView(Some(14), vec![4, 9], true)),
    );
    assert_eq!(d.pick.as_ref().unwrap().id, 9);
    // After the last marker of the last page: back to the first.
    d.step(1);
    let iv = in_view(&mut d, 4.0).unwrap();
    d.apply(
        4.0,
        "c",
        answer(&iv, Reply::InView(None, vec![30, 31], false)),
    );
    d.step(1);
    assert_eq!(d.pick.as_ref().unwrap().id, 31);
    d.step(1);
    let iv = in_view(&mut d, 5.0).unwrap();
    assert!(matches!(&iv, Ask::InView { after: None, .. }));
    d.apply(
        5.0,
        "c",
        answer(&iv, Reply::InView(Some(14), vec![4, 9], true)),
    );
    assert_eq!(d.pick.as_ref().unwrap().id, 4, "wraps");
    // Previous at the very first marker stays; the same view is not asked again.
    d.step(-1);
    assert_eq!(d.pick.as_ref().unwrap().id, 4);
    assert!(in_view(&mut d, 6.0).is_none());
    // A rule kind switched off asks the markers in view again, of the others only.
    d.hidden.insert("short".into());
    let iv = in_view(&mut d, 7.0).unwrap();
    assert!(matches!(&iv, Ask::InView { rules, .. } if rules == &vec!["metal_spacing".to_owned()]));
}

/// Answers the three states asked when the panel opens, in the order of the control.
fn open_with(d: &mut Drc, cid: &str, now: f64, states: [StateWire; 3]) {
    let asks = d.tick(now);
    assert_eq!(
        asks,
        Scope::ALL.map(|scope| Ask::State {
            cid: cid.into(),
            scope
        })
    );
    for (a, s) in asks.iter().zip(states) {
        d.apply(now, cid, answer(a, Reply::State(s)));
    }
}

#[test]
fn the_panel_opens_on_a_scope_with_a_job() {
    // Nothing picked: the first ready scope in the order of the control, and its counts.
    let mut d = Drc::new("c");
    open_with(&mut d, "c", 0.0, [state("not_run"), ready(2), ready(5)]);
    let asks = d.tick(0.1);
    assert_eq!(d.scope, Scope::Wiring);
    assert!(asks.iter().any(|a| matches!(
        a,
        Ask::Check {
            scope: Scope::Wiring,
            ..
        }
    )));
    // No scope has a job: Routed, and nothing more is asked by itself.
    let mut d = Drc::new("c");
    open_with(
        &mut d,
        "c",
        0.0,
        [state("not_run"), state("not_run"), state("failed")],
    );
    assert_eq!(d.tick(0.1), []);
    assert_eq!(d.scope, Scope::Routed);
    // The scope the user picked wins when it has a job (running counts), for the next content id
    // too.
    d.set_scope(Scope::All);
    d.sync_cid("d");
    open_with(
        &mut d,
        "d",
        1.0,
        [ready(1), state("not_run"), state("running")],
    );
    let _ = d.tick(1.1);
    assert_eq!(d.scope, Scope::All);
    // Picked, but without a job: the first ready one.
    d.sync_cid("e");
    open_with(
        &mut d,
        "e",
        2.0,
        [state("not_run"), ready(1), state("not_run")],
    );
    let _ = d.tick(2.1);
    assert_eq!(d.scope, Scope::Wiring);
}

#[test]
fn a_busy_server_is_asked_again_after_a_backoff() {
    let (mut d, asks) = loaded_with();
    let page = asks
        .into_iter()
        .find(|a| matches!(a, Ask::Page { .. }))
        .unwrap();
    d.apply(1.0, "c", answer(&page, Reply::Busy));
    assert!(!d.tick(1.5).iter().any(|a| matches!(a, Ask::Page { .. })));
    assert!(d.tick(2.1).iter().any(|a| matches!(a, Ask::Page { .. })));
}

// The files of `testdata/` are replies of a served view (`siliconcraft serve ibex-routed-cur.sckpt`, release
// build of this branch, made on 2026-11-12 from the routed Ibex of the flow): `ibex-check.json` is
// `route.check` with `{"scope": "all", "require": "report"}`, `ibex-page-met2.json` the first page
// of `design.find` with `{"kind": "marker", "under": "drc:all", "layer": "met2", "limit": 50,
// "fields": ["rule", "layer", "rect", "owners"]}` and `ibex-marker.json` `design.object` of the
// first metal spacing marker on met2.

/// The texts of one frame of the DRC panel at `w` by `h` points, with their boxes.
fn panel_texts(c: &mut crate::model::Connected, w: f32, h: f32) -> Vec<(String, egui::Rect)> {
    fn walk(s: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match s {
            egui::Shape::Text(t) => out.push((
                t.galley.job.text.clone(),
                t.galley.rect.translate(t.pos.to_vec2()),
            )),
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let ctx = egui::Context::default();
    let mut texts = Vec::new();
    // A few frames: the tables size their columns on the first.
    for _ in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w, h),
            )),
            ..egui::RawInput::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            super::view::panel(ui, c);
        });
        out.textures_delta.clear();
        texts.clear();
        for s in &out.shapes {
            walk(&s.shape, &mut texts);
        }
    }
    texts
}

/// The real check of the routed Ibex at the sizes of the owner's panel: every part of the design
/// is drawn and inside the panel, the header, both tables with their rows, the filter chip with
/// its count, the list with its columns and the pager.
#[test]
fn the_panel_lays_out_every_part_at_the_sizes_of_the_owners_panel() {
    let check: CheckOut = serde_json::from_str(include_str!("testdata/ibex-check.json")).unwrap();
    let page: serde_json::Value =
        serde_json::from_str(include_str!("testdata/ibex-page-met2.json")).unwrap();
    let rows: Vec<Row> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(super::wire::row_of)
        .collect();
    let met2 = check
        .layers
        .iter()
        .find(|l| l.layer == "met2")
        .unwrap()
        .count;
    let (mut c, _dir, _running) = crate::timing::tests::connected();
    for (w, h) in [(1100.0, 450.0), (900.0, 450.0)] {
        c.drc.set_scope(Scope::All);
        c.drc.set_state(Scope::All, ready(1), c.clock);
        c.drc.check = Some((1, check.clone()));
        c.drc.filter.layer = Some("met2".into());
        c.drc.page = Some((rows.clone(), page["next"].as_str().map(str::to_owned)));
        c.drc.count = Some(met2);
        let texts = panel_texts(&mut c, w, h);
        let area = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(w, h));
        let find = |want: &str| texts.iter().find(|t| t.0 == want).map(|t| t.1);
        let at = format!("at {w} x {h}");
        let mut want: Vec<String> = [
            "DRC",
            "Run DRC",
            "Scope",
            "Routed",
            "Wiring",
            "All",
            "By rule",
            "By layer",
            "All rules",
            "#",
            "Rule",
            "Layer",
            "Location (µm)",
            "Owners",
            "Previous",
            "Next 50",
            "layer met2",
            "scope all · 338\u{202F}425 markers · 41.8 s",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        want.push(format!("{} markers", crate::kit::axis::group(met2)));
        want.extend(check.rules.iter().map(|r| r.title.clone()));
        want.extend(check.layers.iter().map(|l| l.layer.clone()));
        for t in &want {
            let r = find(t).unwrap_or_else(|| panic!("`{t}` is not drawn {at}"));
            assert!(
                area.expand(0.5).contains_rect(r),
                "`{t}` {r:?} is outside the panel {at}"
            );
        }
        // The rows of the list: the first marker's place and the pager's range.
        assert!(find("1–50").is_some(), "the pager {at}");
        assert!(
            texts
                .iter()
                .any(|t| t.0.contains(", ") && t.0.contains('.')),
            "a location in µm {at}"
        );
    }
}

/// The buttons of a picked marker in Properties: "Select first owner" selects one object, the
/// first owner, so the button says so.
#[test]
fn the_properties_of_a_marker_offer_to_select_its_first_owner() {
    fn walk(s: &egui::Shape, out: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) => out.push(t.galley.job.text.clone()),
            egui::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let (mut c, _dir, _running) = crate::timing::tests::connected();
    c.drc.pick(17, None, None);
    c.drc.pick.as_mut().unwrap().marker = Some(Marker {
        id: 17,
        rule: "short".into(),
        title: "Short".into(),
        layer: "met1".into(),
        rect: [1000, 2000, 1400, 2200],
        owners: vec![
            super::wire::Owner {
                kind: "net".into(),
                reference: Some("net:7".into()),
                name: "u_core/n7".into(),
            },
            super::wire::Owner {
                kind: "net".into(),
                reference: Some("net:9".into()),
                name: "u_core/n9".into(),
            },
        ],
        ..Marker::default()
    });
    let ctx = egui::Context::default();
    let mut texts = Vec::new();
    for _ in 0..2 {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            assert!(super::view::properties(ui, &mut c));
        });
        out.textures_delta.clear();
        texts.clear();
        for s in &out.shapes {
            walk(&s.shape, &mut texts);
        }
    }
    assert!(texts.iter().any(|t| t == "Zoom to marker"), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Select first owner"), "{texts:?}");
    assert!(!texts.iter().any(|t| t == "Select owners"), "{texts:?}");
}
