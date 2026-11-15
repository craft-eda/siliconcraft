//! `finish.fillers` and the row checks of `place.check` on the small sky130 flow: no gap after
//! the fill, the same cells twice, a gap and a far cell found with their codes, a bad master and
//! a taken name refused.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; tables and coordinates"
)]

use std::sync::Arc;

use sc_api::event::EventBody;
use sc_app::flow::Flow;
use sc_app::session::Session;
use sc_app::{BuildId, Registry};
use serde_json::json;

use super::place_sky130::{Memory, flow_text, step};

const FILLERS: [&str; 4] = [
    "sky130_fd_sc_hd__fill_1",
    "sky130_fd_sc_hd__fill_2",
    "sky130_fd_sc_hd__fill_4",
    "sky130_fd_sc_hd__fill_8",
];

/// The flow text with the tap step before the global placement.
fn with_taps(text: &str) -> String {
    let tap = step(
        "taps",
        "floorplan.tapcells",
        &json!({"tap_master": "sky130_fd_sc_hd__tapvpwrvgnd_1", "distance_um": 14.0}),
    );
    text.replacen(
        "[[step]]\npath = \"global\"",
        &format!("{tap}[[step]]\npath = \"global\""),
        1,
    )
}

/// Runs a flow that may fail: whether it passed, the codes with their messages and the session.
fn run_any(text: &str) -> (bool, Vec<(String, String)>, Session) {
    let build = BuildId::from_parts("0.0.0", None, false);
    let reg = Arc::new(Registry::standard(&build).unwrap());
    let mut s = Session::new(reg.clone(), build.clone(), &sc_worker::Workers::default()).unwrap();
    let flow = Flow::parse(text, "flow.toml", &reg).unwrap();
    let opts = sc_app::prepare::RunOptions {
        from: None,
        to: None,
        set: Vec::new(),
        hermetic: false,
        python: false,
        build,
        workers: sc_worker::Workers::default(),
    };
    let sink = Memory::default();
    let r = s
        .run_flow(&flow, &opts, &mut [Box::new(sink.clone())])
        .unwrap();
    let diags = sink
        .0
        .lock()
        .unwrap()
        .events
        .iter()
        .filter_map(|e| match &e.body {
            EventBody::Diagnostic { diagnostic, .. } => Some((
                diagnostic.code().as_str().to_owned(),
                diagnostic.message.clone(),
            )),
            _ => None,
        })
        .collect();
    (r.ok, diags, s)
}

fn fill_step(masters: &[&str]) -> String {
    step(
        "fill",
        "finish.fillers",
        &json!({"filler_masters": masters, "decap_masters": ["sky130_fd_sc_hd__decap_4"]}),
    )
}

fn check_step(extra: &serde_json::Value) -> String {
    let mut p = json!({"require": "legal"});
    p.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    step("rows", "place.check", &p)
}

/// The cells of the design as (name, master, x, y), sorted.
fn cells(s: &Session) -> Vec<(String, String, i32, i32)> {
    let snap = s.db().snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let mut v = Vec::new();
    for i in 0..d.insts.len() {
        if !d.insts.is_alive(sc_core::id::InstId::new(i)) {
            continue;
        }
        let sc_db::MasterRef::LibCell(c) = *d.insts.master.get(i) else {
            continue;
        };
        v.push((
            d.names.get(d.insts.name.get(i).raw()).to_string(),
            libs.master(c).name.clone(),
            *d.insts.x.get(i),
            *d.insts.y.get(i),
        ));
    }
    v.sort();
    v
}

#[test]
fn fillers_leave_no_gap_and_are_the_same_twice() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "{}{}{}",
        flow_text(dir.path()),
        fill_step(&FILLERS),
        check_step(&json!({"require_filled": true}))
    );
    let (ok, diags, s) = run_any(&text);
    assert!(ok, "{diags:?}");
    assert!(diags.iter().all(|(c, _)| c != "PLC1003"), "{diags:?}");
    let all = cells(&s);
    assert!(all.iter().any(|c| c.0.starts_with("FILL_")), "{all:?}");
    assert!(all.iter().any(|c| c.0.starts_with("DECAP_")), "{all:?}");
    // From the tables: the widths of the cells of each row add up to the row.
    let snap = s.db().snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    for r in 0..d.rows.len() {
        let (o, n, step) = (
            *d.rows.origin.get(r),
            *d.rows.count.get(r),
            *d.rows.step.get(r),
        );
        let mut width = 0i64;
        for i in 0..d.insts.len() {
            if d.insts.is_alive(sc_core::id::InstId::new(i)) && *d.insts.y.get(i) == o.y {
                let sc_db::MasterRef::LibCell(c) = *d.insts.master.get(i) else {
                    continue;
                };
                width += i64::from(libs.master(c).size.x);
            }
        }
        assert_eq!(width, i64::from(n) * i64::from(step.x), "row {r}");
    }
    let (ok2, _, s2) = run_any(&text);
    assert!(ok2);
    assert_eq!(cells(&s2), all);
}

#[test]
fn a_row_with_gaps_is_plc0108() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "{}{}",
        flow_text(dir.path()),
        check_step(&json!({"require_filled": true}))
    );
    let (ok, diags, _) = run_any(&text);
    assert!(!ok);
    let (_, msg) = diags.iter().find(|(c, _)| c == "PLC0108").unwrap();
    assert!(
        msg.contains("row sites are covered by no cell; first: row "),
        "{msg}"
    );
    assert!(diags.iter().all(|(c, _)| c != "PLC0109"));
}

#[test]
fn a_cell_far_from_a_tap_is_plc0110_and_taps_cure_it() {
    let dir = tempfile::tempdir().unwrap();
    let base = flow_text(dir.path());
    let far = format!("{base}{}", check_step(&json!({"tap_distance_um": 14.0})));
    let (ok, diags, _) = run_any(&far);
    assert!(!ok);
    let (_, msg) = diags.iter().find(|(c, _)| c == "PLC0110").unwrap();
    assert!(
        msg.starts_with("20 standard cells have no well tap cell within 14 um"),
        "{msg}"
    );

    // Without a recorded distance, taps or the param: no check and no note.
    let none = format!("{base}{}", check_step(&json!({})));
    let (ok, diags, _) = run_any(&none);
    assert!(ok, "{diags:?}");
    assert!(diags.iter().all(|(c, _)| c != "PLC0112"), "{diags:?}");

    // `floorplan.tapcells` records its distance, which the check then uses.
    let near = format!("{}{}", with_taps(&base), check_step(&json!({})));
    let (ok, diags, _) = run_any(&near);
    assert!(ok, "{diags:?}");
    assert!(diags.iter().all(|(c, _)| c != "PLC0112"), "{diags:?}");

    // The param replaces the record.
    let tight = format!(
        "{}{}",
        with_taps(&base),
        check_step(&json!({"tap_distance_um": 0.5}))
    );
    let (ok, diags, _) = run_any(&tight);
    assert!(!ok);
    assert!(diags.iter().any(|(c, _)| c == "PLC0110"), "{diags:?}");
}

#[test]
fn a_bad_tap_distance_is_plc0111() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "{}{}",
        flow_text(dir.path()),
        check_step(&json!({"tap_distance_um": -1.0}))
    );
    let (ok, diags, _) = run_any(&text);
    assert!(!ok);
    assert!(diags.iter().any(|(c, _)| c == "PLC0111"), "{diags:?}");
}

#[test]
fn a_logic_master_is_plc1001() {
    let dir = tempfile::tempdir().unwrap();
    let text = format!(
        "{}{}",
        flow_text(dir.path()),
        step(
            "fill",
            "finish.fillers",
            &json!({"filler_masters": ["sky130_fd_sc_hd__inv_1"]})
        )
    );
    let (ok, diags, _) = run_any(&text);
    assert!(!ok);
    let (_, msg) = diags.iter().find(|(c, _)| c == "PLC1001").unwrap();
    assert!(
        msg.contains("`sky130_fd_sc_hd__inv_1` is not a filler cell"),
        "{msg}"
    );
}

#[test]
fn narrow_gaps_are_plc1003_and_a_second_run_hits_taken_names() {
    let dir = tempfile::tempdir().unwrap();
    let first = format!(
        "{}{}",
        flow_text(dir.path()),
        step(
            "fill",
            "finish.fillers",
            &json!({"filler_masters": ["sky130_fd_sc_hd__fill_8"]})
        )
    );
    // Gaps of fewer than eight sites stay empty: a warning, not a failure.
    let (ok, diags, _) = run_any(&first);
    assert!(ok, "{diags:?}");
    let (_, msg) = diags.iter().find(|(c, _)| c == "PLC1003").unwrap();
    assert!(msg.contains("stay empty; first: row "), "{msg}");

    let second = format!(
        "{first}{}",
        step(
            "fill_more",
            "finish.fillers",
            &json!({"filler_masters": ["sky130_fd_sc_hd__fill_1"]})
        )
    );
    let (ok, diags, _) = run_any(&second);
    assert!(!ok);
    assert!(diags.iter().any(|(c, _)| c == "PLC1002"), "{diags:?}");
}
