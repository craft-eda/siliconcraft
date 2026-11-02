//! Independent source20 report and actual Metrics paint checks for ui-review.
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json, value::RawValue};

const NAMES: [&str; 8] = [
    "place.hpwl.dbu",
    "place.hpwl.um",
    "place.violations.fixed_moved",
    "place.violations.outside_rows",
    "place.violations.off_grid",
    "place.violations.overlap",
    "place.violations.orientation",
    "place.violations.truncated",
];
const TOKENS: [&str; 8] = [
    "288560.0", "288.56", "0.0", "0.0", "0.0", "0.0", "0.0", "0.0",
];

#[derive(Deserialize)]
struct Metric<'a> {
    name: &'a str,
    step: &'a str,
    seq: usize,
    #[serde(borrow)]
    iter: &'a RawValue,
    #[serde(borrow)]
    value: &'a RawValue,
}
#[derive(Deserialize)]
struct Data<'a> {
    output: Value,
    diagnostics: Value,
    #[serde(borrow)]
    metrics: Vec<Metric<'a>>,
}
#[derive(Deserialize)]
struct Report<'a> {
    availability: &'a str,
    #[serde(borrow)]
    data: Data<'a>,
}

fn raw_report(raw: &str) -> Result<()> {
    let report: Report<'_> = serde_json::from_str(raw)?;
    ensure!(
        report.availability == "available",
        "Metrics report unavailable"
    );
    ensure!(
        report.data.output
            == json!({"hpwl_dbu":288_560.0,"hpwl_um":288.56,"objects":30,"nets":26,"violations":[]}),
        "Metrics output differs from independent source20 values"
    );
    ensure!(
        report.data.diagnostics == json!([]),
        "Metrics report has unexpected diagnostics"
    );
    ensure!(
        report.data.metrics.len() == 8,
        "Metrics report must have eight source rows"
    );
    for (seq, row) in report.data.metrics.iter().enumerate() {
        ensure!(
            row.name == NAMES[seq]
                && row.step == "session_command.c1"
                && row.seq == seq
                && row.iter.get() == "null",
            "Metrics raw row {seq} has wrong source name, step, sequence or iteration"
        );
        ensure!(
            row.value.get() == TOKENS[seq],
            "Metrics raw row {seq} has wrong exact numeric token"
        );
    }
    Ok(())
}

fn rect(value: &Value) -> Option<[f64; 4]> {
    let bounds = [
        value["min"][0].as_f64()?,
        value["min"][1].as_f64()?,
        value["max"][0].as_f64()?,
        value["max"][1].as_f64()?,
    ];
    (bounds.iter().all(|number| number.is_finite())
        && bounds[0] < bounds[2]
        && bounds[1] < bounds[3])
        .then_some(bounds)
}
fn contains(outer: [f64; 4], inner: [f64; 4]) -> bool {
    outer[0] <= inner[0] && outer[1] <= inner[1] && outer[2] >= inner[2] && outer[3] >= inner[3]
}
#[allow(
    clippy::float_cmp,
    reason = "copied clip edges identify the same column exactly"
)]
fn column(left: [f64; 4], right: [f64; 4]) -> bool {
    [left[0], left[2]] == [right[0], right[2]]
}
#[allow(
    clippy::float_cmp,
    reason = "copied clip edges identify the same row band exactly"
)]
fn band(left: [f64; 4], right: [f64; 4]) -> bool {
    [left[1], left[3]] == [right[1], right[3]]
}
fn table_rows(cells: &[Value]) -> Result<Vec<(&Value, &Value)>> {
    let exact = |cell: &Value, text: &str| cell["submitted"] == text && cell["visible"] == text;
    let summaries = cells
        .iter()
        .filter(|cell| exact(cell, "Retained 8 of 8 rows · omitted 0"))
        .collect::<Vec<_>>();
    ensure!(
        summaries.len() == 1,
        "Metrics table retained-count context is missing or ambiguous"
    );
    let panel = rect(&summaries[0]["clip"]).context("Metrics table omitted panel clip")?;
    let summary_y = summaries[0]["position"][1]
        .as_f64()
        .context("Metrics table omitted count position")?;
    ensure!(
        cells.iter().any(|cell| exact(cell, "Final command metrics")
            && rect(&cell["clip"]) == Some(panel)
            && cell["position"][1].as_f64().is_some_and(|y| y < summary_y)),
        "Metrics table omitted its actual panel title"
    );
    let mut headers = Vec::new();
    for name in cells.iter().filter(|cell| exact(cell, "Name")) {
        let Some(n) =
            rect(&name["clip"]).filter(|clip| contains(panel, *clip) && clip[1] > summary_y)
        else {
            continue;
        };
        for value in cells.iter().filter(|cell| exact(cell, "Value")) {
            if let Some(v) = rect(&value["clip"])
                .filter(|clip| contains(panel, *clip) && band(n, *clip) && clip[0] > n[2])
            {
                headers.push((n, v));
            }
        }
    }
    ensure!(
        headers.len() == 1,
        "Metrics table headers are missing or ambiguous"
    );
    let (name_column, value_column) = headers[0];
    let mut names = cells
        .iter()
        .filter_map(|cell| {
            rect(&cell["clip"])
                .filter(|clip| {
                    column(*clip, name_column)
                        && clip[1] >= name_column[3]
                        && contains(panel, *clip)
                })
                .map(|clip| (cell, clip))
        })
        .collect::<Vec<_>>();
    names.sort_by(|(_, left), (_, right)| left[1].total_cmp(&right[1]));
    ensure!(
        names.len() <= NAMES.len(),
        "Metrics table contains extra Name rows"
    );
    let mut rows = Vec::new();
    let mut bottom = name_column[3];
    for (name, clip) in names {
        ensure!(
            clip[1] >= bottom,
            "Metrics table has duplicate or overlapping Name rows"
        );
        bottom = clip[3];
        let values = cells
            .iter()
            .filter(|cell| {
                rect(&cell["clip"])
                    .is_some_and(|value| column(value, value_column) && band(value, clip))
            })
            .collect::<Vec<_>>();
        ensure!(
            values.len() == 1,
            "Metrics table row omitted its unique Value-column cell"
        );
        rows.push((name, values[0]));
    }
    Ok(rows)
}
fn excerpt_cell(cell: &Value, source: &str) -> bool {
    let Some(clip) = rect(&cell["clip"]) else {
        return false;
    };
    let Some(bounds) = rect(&cell["visual_bounds"]) else {
        return false;
    };
    let Some(elided) = cell["galley_elided"].as_bool() else {
        return false;
    };
    if !contains(clip, bounds) {
        return false;
    }
    let Some(advance) = serde_json::from_value::<f32>(cell["advance"].clone())
        .ok()
        .filter(|advance| advance.is_finite() && *advance > 0.0)
    else {
        return false;
    };
    // Name and Value use the product's 24*M minimum. Painted rectangles are
    // GUI-rounded, so a minimum-width clip can be slightly less than 24*M.
    let width = (clip[2] - clip[0]).max(f64::from(24.0 * advance));
    let budget = (width / f64::from(advance)).floor();
    let used = source
        .chars()
        .enumerate()
        .take_while(|(index, _)| f64::from(u32::try_from(*index).unwrap_or(u32::MAX)) < budget)
        .map(|(_, c)| c)
        .collect::<String>();
    let expected = if used.len() < source.len() {
        format!("{used}…")
    } else {
        used
    };
    if cell["submitted"] != expected {
        return false;
    }
    let visible = cell["visible"].as_str().unwrap_or("");
    if !elided {
        return visible == expected;
    }
    visible.strip_suffix('…').is_some_and(|prefix| {
        !prefix.is_empty()
            && prefix.len() < source.len()
            && expected
                .strip_suffix('…')
                .unwrap_or(&expected)
                .starts_with(prefix)
    })
}

fn visibility_setup(source: &Value) -> Result<()> {
    let setup = &source["native_interactions"]["rows_visibility_setup"];
    ensure!(
        setup["input_path"] == "actual Placement rows checkbox via raw_input_hook",
        "Metrics Rows visibility setup is missing actual checkbox evidence"
    );
    let before = &setup["before"];
    let after = &setup["after"];
    ensure!(
        before["rows_visible"] == true
            && before["viewport_settled"] == true
            && before["rows_records"] == 4
            && before["die_records"] == 1
            && before["key"] == source["initial"],
        "Metrics Rows visibility setup has wrong initial source state"
    );
    ensure!(
        after["rows_visible"] == false
            && after["viewport_settled"] == true
            && after["rows_records"] == 0
            && after["die_records"] == 1
            && after["key"] == source["initial"],
        "Metrics Rows visibility setup did not observe hidden Rows and settled Die"
    );
    let old = before["scene_request"]
        .as_u64()
        .context("Metrics Rows visibility setup omitted initial scene request")?;
    let new = after["scene_request"]
        .as_u64()
        .context("Metrics Rows visibility setup omitted replacement scene request")?;
    ensure!(
        old > 0 && new > 0 && new != old,
        "Metrics Rows visibility setup retained the old scene request"
    );
    let press = setup["press_input_frame"]
        .as_u64()
        .context("Metrics Rows visibility setup omitted actual press frame")?;
    let release = setup["release_input_frame"]
        .as_u64()
        .context("Metrics Rows visibility setup omitted actual release frame")?;
    ensure!(
        press > 0 && press.checked_add(1) == Some(release),
        "Metrics Rows visibility setup did not deliver successive native input frames"
    );
    let number = |value: &Value| {
        value
            .as_f64()
            .filter(|value| value.is_finite())
            .context("Metrics Rows visibility setup omitted actual checkbox target")
    };
    let left = number(&setup["checkbox_rect"][0][0])?;
    let top = number(&setup["checkbox_rect"][0][1])?;
    let right = number(&setup["checkbox_rect"][1][0])?;
    let bottom = number(&setup["checkbox_rect"][1][1])?;
    ensure!(
        right - left > 9.0
            && right - left <= 24.0
            && (right - left - (bottom - top)).abs() < 0.01
            && (number(&setup["point"][0])? - left.midpoint(right)).abs() < 0.01
            && (number(&setup["point"][1])? - top.midpoint(bottom)).abs() < 0.01,
        "Metrics Rows visibility setup has wrong painted checkbox target"
    );
    let current = &source["metrics"]["visibility"];
    ensure!(
        current == after
            && source["displayed"]["scope"]["scene_request"] == after["scene_request"]
            && source["displayed"]["die_records"] == json!([[0, 0, 29_900, 10_880]]),
        "Metrics Rows visibility setup does not match the captured source scene"
    );
    Ok(())
}

pub(super) fn verify(source: &Value) -> Result<Vec<usize>> {
    visibility_setup(source)?;
    let raw = source["console"]["raw_report"]
        .as_str()
        .context("Metrics capture omitted complete raw report")?;
    raw_report(raw)?;
    ensure!(
        source["displayed"]["key"] == source["initial"]
            && source["initial"] == source["console"]["expected"],
        "Metrics changed displayed source key"
    );
    ensure!(
        source["displayed"]["selection"] == json!([source["initial_selection"]]),
        "Metrics changed selected source identity"
    );
    ensure!(
        source["metrics"]["displayed_geometry"].is_array()
            && source["metrics"]["displayed_geometry"] == source["accepted_geometry"],
        "Metrics changed source scene geometry"
    );
    let initial: sc_view::ViewKey = serde_json::from_value(source["initial"].clone())?;
    let identity = source["console"]["identity_painted"]
        .as_str()
        .context("Metrics omitted actual operation context")?;
    let (operation, expected) = identity
        .split_once('\n')
        .context("Metrics operation omitted source authority")?;
    ensure!(
        expected == format!("expected: {initial:?}"),
        "Metrics has wrong expected authority"
    );
    let words = operation.split_whitespace().collect::<Vec<_>>();
    ensure!(
        matches!(words.as_slice(), ["operation", id, "·", "request", request] if id.split_once(':').is_some_and(|(incarnation,number)| incarnation.parse::<u64>().is_ok_and(|n|n>0) && number == "1") && request.parse::<u64>().is_ok_and(|n|n>0)),
        "Metrics has wrong command operation/request identity"
    );
    let fixed = source["console"]["terminal_fields_painted"]
        .as_str()
        .context("Metrics omitted fixed terminal fields")?;
    ensure!(
        fixed.starts_with("Accepted · recovery NotNeeded · readiness Ready · publication ")
            && fixed.ends_with(&format!("result key: {:?}", Some(initial))),
        "Metrics has wrong outcome, readiness, recovery or returned authority"
    );
    let painted = source["metrics"]["painted"]
        .as_array()
        .context("Metrics omitted actual painted table")?;
    for text in [
        "Final command metrics",
        operation,
        "Accepted · recovery NotNeeded",
        "Retained 8 of 8 rows · omitted 0",
    ] {
        ensure!(
            painted.iter().any(|value| value == text),
            "Metrics omitted visible context: {text}"
        );
    }
    let cells = source["metrics"]["cells"]
        .as_array()
        .context("Metrics omitted painted cell evidence")?;
    let mut visible = Vec::new();
    for (name, value) in table_rows(cells)? {
        ensure!(
            name["galley_elided"].is_boolean() && value["galley_elided"].is_boolean(),
            "Metrics table omitted actual Galley elision evidence"
        );
        let matches = NAMES
            .iter()
            .enumerate()
            .filter(|(_, source)| excerpt_cell(name, source))
            .map(|(seq, _)| seq)
            .collect::<Vec<_>>();
        ensure!(
            matches.len() == 1,
            "Metrics has a wrong displayed source excerpt"
        );
        let seq = matches[0];
        ensure!(
            visible.last().is_none_or(|previous| *previous < seq),
            "Metrics table source rows are swapped or duplicated"
        );
        ensure!(
            value["visible"] == TOKENS[seq]
                && value["submitted"] == TOKENS[seq]
                && excerpt_cell(value, TOKENS[seq]),
            "Metrics visible row {seq} has wrong source value"
        );
        visible.push(seq);
    }
    ensure!(
        visible.contains(&0) && visible.contains(&1) && visible.iter().any(|seq| *seq >= 2),
        "Metrics must visibly show both HPWL values and a genuine zero violation row"
    );
    Ok(visible)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires explicit retained SC_UI_METRICS_FRAME metadata JSON"]
    fn metrics_saved_dark_whole_frame_classification() {
        let path =
            std::env::var_os("SC_UI_METRICS_FRAME").expect("explicit saved metadata path required");
        let metadata: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        let outside = metadata["source"]["metrics"]["cells"]
            .as_array()
            .unwrap()
            .iter()
            .find(|cell| cell["submitted"] == "place.sckpt")
            .unwrap();
        eprintln!("saved outside checkpoint tab: {outside}");
        let rows = table_rows(metadata["source"]["metrics"]["cells"].as_array().unwrap()).unwrap();
        assert_eq!(rows.len(), 8);
        for (seq, (name, value)) in rows.iter().enumerate() {
            assert_eq!(name["submitted"], NAMES[seq]);
            assert_eq!(value["submitted"], TOKENS[seq]);
        }
        assert!(
            verify(&metadata["source"])
                .unwrap_err()
                .to_string()
                .contains("Galley elision evidence")
        );
        eprintln!(
            "saved Dark classification matches eight ordered real rows; old schema is not retroactively accepted"
        );
    }
    fn report() -> String {
        json!({"availability":"available","data":{"output":{"hpwl_dbu":288_560.0,"hpwl_um":288.56,"objects":30,"nets":26,"violations":[]},"diagnostics":[],"metrics":NAMES.iter().zip(TOKENS).enumerate().map(|(seq,(name,token))|json!({"step":"session_command.c1","seq":seq,"iter":null,"name":name,"value":serde_json::from_str::<Value>(token).unwrap()})).collect::<Vec<_>>()}}).to_string()
    }
    #[test]
    fn metrics_raw_checks_full_names_values_and_context() {
        let raw = report();
        raw_report(&raw).unwrap();
        for (from, to, message) in [
            ("288560.0", "288561.0", "Metrics output"),
            (
                "place.violations.orientation",
                "place.violations.orientations",
                "wrong source name",
            ),
            (
                "session_command.c1",
                "session_command.c2",
                "wrong source name",
            ),
            ("\"value\":0.0", "\"value\":0", "exact numeric token"),
        ] {
            let error = raw_report(&raw.replace(from, to)).unwrap_err().to_string();
            assert!(error.contains(message), "{from}: {error}");
        }
    }
    #[test]
    fn metrics_narrow_excerpt_keeps_exact_raw_name_separate() {
        // Owned real Craft collector witness, scale 1. This is not a native frame.
        let rounded = json!({"submitted":"place.violations.orienta…","visible":"place.violations.orient…","galley_elided":true,"visual_bounds":{"min":[1.34375,6.5],"max":[165.34375,18.5]},"clip":{"min":[0.0,0.0],"max":[165.59375,24.0]},"position":[0.34375,4.5],"advance":6.900_000_095_367_432});
        assert!(excerpt_cell(&rounded, NAMES[6]));
        let cell = painted_cell(
            "place.violations.orienta…",
            "place.violations.orient…",
            [0.0, 0.0, 192.0, 24.0],
            [0.0, 4.0],
            true,
        );
        assert!(excerpt_cell(&cell, NAMES[6]));
        let mut wrong = cell.clone();
        wrong["visible"] = json!("place.violations.overla…");
        assert!(!excerpt_cell(&wrong, NAMES[6]));
        assert!(raw_report(&report().replace(NAMES[6], "place.violations.orientations")).is_err());
        for (field, value) in [
            ("galley_elided", Value::Null),
            ("galley_elided", json!(false)),
            ("visible", json!("place.violations.orient")),
            ("submitted", json!("place.violations.orient…")),
            ("visual_bounds", json!({"min":[0,0],"max":[193,16]})),
        ] {
            let mut wrong = cell.clone();
            wrong[field] = value;
            assert!(!excerpt_cell(&wrong, NAMES[6]), "{field}");
        }
    }
    fn painted_cell(
        submitted: &str,
        visible: &str,
        clip: [f64; 4],
        position: [f64; 2],
        elided: bool,
    ) -> Value {
        let width = f64::from(u32::try_from(visible.chars().count()).unwrap()) * 8.0;
        json!({"submitted":submitted,"visible":visible,"clip":{"min":[clip[0],clip[1]],"max":[clip[2],clip[3]]},"position":position,"advance":8.0,"galley_elided":elided,"visual_bounds":{"min":position,"max":[position[0]+width,position[1]+16.0]}})
    }
    fn source() -> Value {
        let key = sc_view::ViewKey {
            session: sc_view::SessionId([7; 16]),
            design: 9,
            generation: 2,
            epoch: 3,
            revision: 0,
        };
        let selected = json!({"key":key,"object":{"kind":"instance","raw":0}});
        let operation = "operation 2:1 · request 17";
        let mut cells = Vec::new();
        for (seq, name) in NAMES.iter().enumerate() {
            let submitted = if name.len() > 24 {
                format!("{}…", &name[..24])
            } else {
                (*name).to_owned()
            };
            let visible = if name.len() > 24 {
                format!("{}…", &name[..23])
            } else {
                (*name).to_owned()
            };
            let top = 74.0 + f64::from(u32::try_from(seq).unwrap()) * 24.0;
            cells.push(painted_cell(
                &submitted,
                &visible,
                [10.0, top, 202.0, top + 24.0],
                [10.0, top + 4.0],
                name.len() > 24,
            ));
            cells.push(painted_cell(
                TOKENS[seq],
                TOKENS[seq],
                [210.0, top, 402.0, top + 24.0],
                [210.0, top + 4.0],
                false,
            ));
        }
        for (text, clip, point) in [
            (
                "Final command metrics",
                [0.0, 0.0, 600.0, 400.0],
                [8.0, 4.0],
            ),
            (
                "Retained 8 of 8 rows · omitted 0",
                [0.0, 0.0, 600.0, 400.0],
                [8.0, 30.0],
            ),
            ("Name", [10.0, 50.0, 202.0, 74.0], [10.0, 54.0]),
            ("Value", [210.0, 50.0, 402.0, 74.0], [210.0, 54.0]),
            ("place.sckpt", [0.0, 0.0, 100.0, 24.0], [0.0, 4.0]),
        ] {
            cells.push(painted_cell(text, text, clip, point, false));
        }
        let before = json!({"key":key,"rows_visible":true,"viewport_settled":true,"rows_records":4,"die_records":1,"scene_request":11});
        let after = json!({"key":key,"rows_visible":false,"viewport_settled":true,"rows_records":0,"die_records":1,"scene_request":12});
        json!({"initial":key,"initial_selection":selected,"accepted_geometry":[],"displayed":{"key":key,"selection":[selected],"scope":{"scene_request":12},"die_records":[[0,0,29_900,10_880]]},"native_interactions":{"rows_visibility_setup":{"input_path":"actual Placement rows checkbox via raw_input_hook","checkbox_rect":[[0,0],[16,16]],"point":[8,8],"press_input_frame":5,"release_input_frame":6,"before":before,"after":after}},"console":{"raw_report":report(),"expected":key,"identity_painted":format!("{operation}\nexpected: {key:?}"),"terminal_fields_painted":format!("Accepted · recovery NotNeeded · readiness Ready · publication Detached\nresult key: {:?}",Some(key))},"metrics":{"visibility":after,"displayed_geometry":[],"painted":["Final command metrics",operation,"Accepted · recovery NotNeeded","Retained 8 of 8 rows · omitted 0"],"cells":cells}})
    }
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one whole-frame fixture keeps outside, inside, swapped and header controls together"
    )]
    fn metrics_whole_frame_scopes_columns_rows_and_preserves_source_order() {
        let mut outside = source();
        outside["metrics"]["cells"]
            .as_array_mut()
            .unwrap()
            .push(painted_cell(
                "place.foreign",
                "place.foreign",
                [450.0, 74.0, 600.0, 98.0],
                [450.0, 78.0],
                false,
            ));
        assert_eq!(verify(&outside).unwrap(), (0..8).collect::<Vec<_>>());
        for text in ["place.sckpt", "unknown.metric"] {
            let mut wrong = source();
            wrong["metrics"]["cells"][0]["submitted"] = json!(text);
            wrong["metrics"]["cells"][0]["visible"] = json!(text);
            assert!(
                verify(&wrong)
                    .unwrap_err()
                    .to_string()
                    .contains("wrong displayed source excerpt")
            );
        }
        let mut wrong = source();
        wrong["metrics"]["cells"][1]["visible"] = json!("288561.0");
        wrong["metrics"]["cells"]
            .as_array_mut()
            .unwrap()
            .push(painted_cell(
                TOKENS[0],
                TOKENS[0],
                [450.0, 74.0, 600.0, 98.0],
                [450.0, 78.0],
                false,
            ));
        assert!(
            verify(&wrong)
                .unwrap_err()
                .to_string()
                .contains("wrong source value")
        );
        let mut swapped = source();
        swapped["metrics"]["cells"][0] = painted_cell(
            NAMES[1],
            NAMES[1],
            [10.0, 74.0, 202.0, 98.0],
            [10.0, 78.0],
            false,
        );
        swapped["metrics"]["cells"][1] = painted_cell(
            TOKENS[1],
            TOKENS[1],
            [210.0, 74.0, 402.0, 98.0],
            [210.0, 78.0],
            false,
        );
        swapped["metrics"]["cells"][2] = painted_cell(
            NAMES[0],
            NAMES[0],
            [10.0, 98.0, 202.0, 122.0],
            [10.0, 102.0],
            false,
        );
        swapped["metrics"]["cells"][3] = painted_cell(
            TOKENS[0],
            TOKENS[0],
            [210.0, 98.0, 402.0, 122.0],
            [210.0, 102.0],
            false,
        );
        assert!(
            verify(&swapped)
                .unwrap_err()
                .to_string()
                .contains("swapped")
        );
        let mut no_headers = source();
        no_headers["metrics"]["cells"]
            .as_array_mut()
            .unwrap()
            .retain(|cell| cell["submitted"] != "Name");
        assert!(
            verify(&no_headers)
                .unwrap_err()
                .to_string()
                .contains("headers")
        );
        let mut duplicate = source();
        let header = duplicate["metrics"]["cells"]
            .as_array()
            .unwrap()
            .iter()
            .find(|cell| cell["submitted"] == "Value")
            .unwrap()
            .clone();
        duplicate["metrics"]["cells"]
            .as_array_mut()
            .unwrap()
            .push(header);
        assert!(
            verify(&duplicate)
                .unwrap_err()
                .to_string()
                .contains("ambiguous")
        );
    }
    #[test]
    fn metrics_capture_requires_observed_rows_checkbox_setup() {
        let mut missing = source();
        missing["native_interactions"]["rows_visibility_setup"] = Value::Null;
        assert!(
            verify(&missing)
                .unwrap_err()
                .to_string()
                .contains("Rows visibility setup")
        );
        for (pointer, value) in [
            (
                "/native_interactions/rows_visibility_setup/after/rows_visible",
                json!(true),
            ),
            (
                "/native_interactions/rows_visibility_setup/after/viewport_settled",
                json!(false),
            ),
            (
                "/native_interactions/rows_visibility_setup/after/rows_records",
                json!(4),
            ),
            (
                "/native_interactions/rows_visibility_setup/after/die_records",
                json!(0),
            ),
            (
                "/native_interactions/rows_visibility_setup/after/scene_request",
                json!(11),
            ),
            (
                "/native_interactions/rows_visibility_setup/press_input_frame",
                Value::Null,
            ),
            ("/metrics/visibility/rows_visible", json!(true)),
        ] {
            let mut wrong = source();
            *wrong.pointer_mut(pointer).unwrap() = value;
            assert!(
                verify(&wrong)
                    .unwrap_err()
                    .to_string()
                    .contains("Rows visibility setup"),
                "{pointer}"
            );
        }
    }
    #[test]
    fn metrics_capture_requires_real_terminal_and_visible_table_context() {
        let expected = source();
        verify(&expected).unwrap();
        for (pointer, value, message) in [
            ("/console/raw_report", Value::Null, "complete raw report"),
            ("/metrics/painted", json!([]), "visible context"),
            ("/metrics/cells", json!([]), "retained-count"),
            (
                "/console/identity_painted",
                json!("operation 2:2 · request 17\nwrong"),
                "expected authority",
            ),
            (
                "/metrics/cells/1/visible",
                json!("288561.0"),
                "wrong source value",
            ),
            (
                "/metrics/cells/12/visible",
                json!("place.violations.wrong…"),
                "wrong displayed source excerpt",
            ),
        ] {
            let mut wrong = expected.clone();
            *wrong.pointer_mut(pointer).unwrap() = value;
            assert!(
                verify(&wrong).unwrap_err().to_string().contains(message),
                "{pointer}"
            );
        }
    }
}
