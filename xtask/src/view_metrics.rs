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

fn excerpt_cell(cell: &Value, source: &str) -> bool {
    let Some(width) = cell["clip"]["max"][0]
        .as_f64()
        .zip(cell["clip"]["min"][0].as_f64())
        .map(|(right, left)| right - left)
    else {
        return false;
    };
    let Some(advance) = cell["advance"].as_f64().filter(|advance| *advance > 0.0) else {
        return false;
    };
    let budget = (width / advance).floor();
    // Source20 names are ASCII and bounded to 30 bytes; no arbitrary allocation
    // or integer conversion is needed to check the observed column budget.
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
    if expected == source {
        return visible == source;
    }
    // The source excerpt includes its explicit ellipsis. egui may replace the
    // final source glyph with its own ellipsis to fit that cell's exact width.
    visible == expected
        || visible
            == format!(
                "{}…",
                source
                    .chars()
                    .take(expected.chars().count().saturating_sub(2))
                    .collect::<String>()
            )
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
    for cell in cells.iter().filter(|cell| {
        cell["submitted"]
            .as_str()
            .is_some_and(|text| text.starts_with("place."))
    }) {
        ensure!(
            NAMES.iter().any(|name| excerpt_cell(cell, name)),
            "Metrics has a wrong displayed source excerpt"
        );
    }
    let mut visible = Vec::new();
    for (seq, name) in NAMES.iter().enumerate() {
        if let Some(cell) = cells.iter().find(|cell| excerpt_cell(cell, name)) {
            let y = &cell["position"][1];
            ensure!(
                cells.iter().any(|value| value["position"][1] == *y
                    && value["visible"] == TOKENS[seq]
                    && value["submitted"] == TOKENS[seq]),
                "Metrics visible row {seq} has wrong source value"
            );
            visible.push(seq);
        }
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
        let cell = json!({"clip":{"min":[0.0,0.0],"max":[192.0,24.0]},"advance":8.0,"submitted":"place.violations.orienta…","visible":"place.violations.orient…"});
        assert!(excerpt_cell(&cell, NAMES[6]));
        let mut wrong = cell;
        wrong["visible"] = json!("place.violations.overla…");
        assert!(!excerpt_cell(&wrong, NAMES[6]));
        assert!(raw_report(&report().replace(NAMES[6], "place.violations.orientations")).is_err());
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
            cells.push(json!({"clip":{"min":[0.0,0.0],"max":[192.0,24.0]},"advance":8.0,"submitted":submitted,"visible":visible,"position":[0,seq]}));
            cells.push(json!({"submitted":TOKENS[seq],"visible":TOKENS[seq],"position":[200,seq]}));
        }
        let before = json!({"key":key,"rows_visible":true,"viewport_settled":true,"rows_records":4,"die_records":1,"scene_request":11});
        let after = json!({"key":key,"rows_visible":false,"viewport_settled":true,"rows_records":0,"die_records":1,"scene_request":12});
        json!({"initial":key,"initial_selection":selected,"accepted_geometry":[],"displayed":{"key":key,"selection":[selected],"scope":{"scene_request":12},"die_records":[[0,0,29_900,10_880]]},"native_interactions":{"rows_visibility_setup":{"input_path":"actual Placement rows checkbox via raw_input_hook","checkbox_rect":[[0,0],[16,16]],"point":[8,8],"press_input_frame":5,"release_input_frame":6,"before":before,"after":after}},"console":{"raw_report":report(),"expected":key,"identity_painted":format!("{operation}\nexpected: {key:?}"),"terminal_fields_painted":format!("Accepted · recovery NotNeeded · readiness Ready · publication Detached\nresult key: {:?}",Some(key))},"metrics":{"visibility":after,"displayed_geometry":[],"painted":["Final command metrics",operation,"Accepted · recovery NotNeeded","Retained 8 of 8 rows · omitted 0"],"cells":cells}})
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
            ("/metrics/cells", json!([]), "both HPWL"),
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
