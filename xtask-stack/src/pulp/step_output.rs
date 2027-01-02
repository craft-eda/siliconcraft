//! The printed output of a flow step (`siliconcraft run --print-output`) and the size of its checkpoint,
//! as the corpus rows keep them.

use std::path::Path;

use craft_api::progress::route_detailed_iter;
use serde_json::Value;

use super::results::Status;
use super::timing;

/// The longest array a row keeps. A longer one is replaced by its length.
pub(crate) const MAX_ARRAY: usize = 64;

/// The first JSON value of a step's log, with every array longer than `MAX_ARRAY` replaced by
/// its length (recursively). `None` unless the step ended `ok` and the log has a JSON value.
pub(crate) fn step_output(status: Status, log: &str) -> Option<Value> {
    step_output_of(status, log, "")
}

/// The command of the optimisation steps of the flow: `optimize` with one phase, or with the
/// phases `setup` and `restructure` (the step `timing_gp`).
pub(crate) const OPTIMIZE: &str = "optimize";

/// The phases that the steps of the flow run, one phase each.
const PHASES: [&str; 6] = [
    "setup",
    "trees",
    "unbuffer",
    "rebuffer",
    "hold",
    "design_rules",
];

/// The phase that the flow step `step` runs: `trees` and `unbuffer` are the steps of the same
/// names, `rebuffer_coarse` and `rebuffer_final` run `rebuffer`, `timing_hold` is the hold repair,
/// the four design-rule repairs run `design_rules`, every other step of `optimize` is a setup
/// repair.
#[cfg(test)]
pub(crate) fn optimize_phase(step: &str) -> &'static str {
    match step {
        "trees" => "trees",
        "unbuffer" => "unbuffer",
        "rebuffer_coarse" | "rebuffer_final" => "rebuffer",
        "timing_hold" => "hold",
        "drc_coarse" | "repair" | "repair_legal" | "repair_last" => "design_rules",
        _ => "setup",
    }
}

/// [`step_output`] of a step that runs `command`. The output of `optimize` is the report of its
/// one phase (`setup`, `trees`, `unbuffer`, `rebuffer`, `hold` or `design_rules`), so a row keeps `trees.buffers` and not
/// `trees.phases._.trees.buffers`; any other `optimize` output is a fault of the flow list and
/// stops the harness with its reason.
pub(crate) fn step_output_of(status: Status, log: &str, command: &str) -> Option<Value> {
    if status != Status::Ok {
        return None;
    }
    let json = timing::first_json(log).ok()?;
    let value = serde_json::Deserializer::from_str(json)
        .into_iter::<Value>()
        .next()?
        .ok()?;
    if command == OPTIMIZE {
        let report = optimize_report(&value)
            .unwrap_or_else(|e| panic!("the output of a step of `optimize`: {e}"));
        return Some(shorten(report));
    }
    Some(shorten(value))
}

/// The phases that may follow `setup` in one `optimize` step of the flow, in the order
/// `optimize` runs them: the report of each goes under its name into the report of `setup`.
const AFTER_SETUP: [&str; 2] = ["restructure", "recovery"];

/// The second report of the phase `recovery`: that of the pass `recover_buffers`, which the
/// phase runs first with `opt.recovery.buffers`. It goes under this name into the report of
/// `setup`, next to `recovery`; a phase that did not run the pass has none.
const RECOVERY_BUFFERS: &str = "recovery_buffers";

/// The report of an `optimize` output that ran exactly one phase of [`PHASES`], or the phase
/// `setup` followed by `restructure`, `recovery` or both: then the report of `setup` with the
/// report of each later phase under the name of the phase, so the keys of a setup row are the
/// same with and without them. Anything else is an error.
pub(crate) fn optimize_report(value: &Value) -> Result<Value, String> {
    let phases = value
        .get("phases")
        .and_then(Value::as_array)
        .ok_or("no `phases`")?;
    let report = |p: &Value, name: &str| {
        p.get(name)
            .filter(|s| s.is_object())
            .cloned()
            .ok_or_else(|| format!("the phase `{name}` has no report"))
    };
    match phases.as_slice() {
        [p] => {
            let name = phase_of(p);
            if !PHASES.contains(&name) {
                return Err(format!(
                    "expected one of the phases {PHASES:?}, got `{name}`"
                ));
            }
            report(p, name)
        }
        [a, rest @ ..] if phase_of(a) == "setup" && follows_setup(rest) => {
            let mut row = report(a, "setup")?;
            for p in rest {
                let name = phase_of(p);
                row[name] = report(p, name)?;
                if name == "recovery"
                    && let Some(b) = p.get(RECOVERY_BUFFERS).filter(|b| b.is_object())
                {
                    row[RECOVERY_BUFFERS] = b.clone();
                }
            }
            Ok(row)
        }
        _ => Err(format!(
            "expected exactly one phase, or `setup` and then `restructure` or `recovery`, got {} phase(s)",
            phases.len()
        )),
    }
}

/// Whether `rest` is a part of [`AFTER_SETUP`] in its order, each phase at most once.
fn follows_setup(rest: &[Value]) -> bool {
    let mut next = 0;
    rest.iter().all(|p| {
        let at = AFTER_SETUP[next..].iter().position(|n| *n == phase_of(p));
        at.is_some_and(|k| {
            next += k + 1;
            true
        })
    })
}

/// The name of the phase of one entry of the `phases` of an `optimize` output.
fn phase_of(p: &Value) -> &str {
    p.get("phase").and_then(Value::as_str).unwrap_or("")
}

/// The node of the output schema of `optimize` that a row keeps: the report of `phase`.
#[cfg(test)]
pub(crate) fn optimize_phase_schema(schema: &Value, phase: &str) -> Value {
    let node = &schema["$defs"]["PhaseOut"]["properties"][phase];
    let r = node["anyOf"][0]["$ref"]
        .as_str()
        .or_else(|| node["$ref"].as_str())
        .unwrap_or_else(|| {
            panic!("the phase `{phase}` of the schema of `optimize` names no report")
        });
    let name = r.rsplit('/').next().unwrap_or(r);
    schema["$defs"][name].clone()
}

/// The node of the output schema of `optimize` that the row of `step` keeps: the report of its
/// phase, for `timing_gp` the report of `restructure` under the key `restructure` and for
/// every setup step the reports of `recovery` under the keys `recovery` and
/// `recovery_buffers`, as `optimize_report` builds the row.
#[cfg(test)]
pub(crate) fn optimize_step_schema(schema: &Value, step: &str) -> Value {
    let phase = optimize_phase(step);
    let mut node = optimize_phase_schema(schema, phase);
    let later: &[&str] = match (phase, step) {
        ("setup", "timing_gp") => &AFTER_SETUP,
        ("setup", _) => &AFTER_SETUP[1..],
        _ => &[],
    };
    for name in later {
        let report = &schema["$defs"]["PhaseOut"]["properties"][*name];
        assert!(
            report.is_object(),
            "the schema of `optimize` has no phase `{name}`"
        );
        node["properties"][*name] = report.clone();
    }
    if !later.is_empty() {
        let report = &schema["$defs"]["PhaseOut"]["properties"][RECOVERY_BUFFERS];
        assert!(
            report.is_object(),
            "the schema of `optimize` has no report `{RECOVERY_BUFFERS}`"
        );
        node["properties"][RECOVERY_BUFFERS] = report.clone();
    }
    node
}

/// The size in bytes of the checkpoint `<step>.sckpt` that the step wrote in `run_dir`
/// (`run-<step>`), read right after the step. `None` when there is none: the step did not
/// write one, or only the small alias of a query step in a multi-step run.
pub(crate) fn checkpoint_bytes(run_dir: &Path, step: &str) -> Option<u64> {
    std::fs::metadata(run_dir.join("checkpoints").join(format!("{step}.sckpt")))
        .ok()
        .filter(std::fs::Metadata::is_file)
        .map(|m| m.len())
}

fn shorten(v: Value) -> Value {
    match v {
        Value::Array(a) if a.len() > MAX_ARRAY => Value::from(a.len()),
        Value::Array(a) => Value::Array(a.into_iter().map(shorten).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, x)| (k, shorten(x))).collect()),
        other => other,
    }
}

/// What a detailed route that printed no output (a limit stopped it, or it failed) leaves in its
/// run folder: the violations after each finished pass, from the rows of `stream.jsonl`, under
/// the key and with the pass numbers (the first is 1) of the output of `route.detailed`. `None`
/// when no pass finished.
pub(crate) fn stopped_route(run_dir: &Path) -> Option<Value> {
    violations_per_pass(&std::fs::read_to_string(run_dir.join("stream.jsonl")).ok()?)
}

fn violations_per_pass(stream: &str) -> Option<Value> {
    let kind = route_detailed_iter();
    let field = kind.fields.iter().position(|f| f.name == "violations")?;
    let mut passes = serde_json::Map::new();
    // The last line of a stopped run may be cut off.
    for v in stream
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
    {
        if v["kind"] != "row" || v["row_kind"] != kind.name {
            continue;
        }
        if let (Some(iter), Some(n)) = (v["iter"].as_u64(), v["values"][field].as_f64()) {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a row carries the count as a float"
            )]
            passes.insert((iter + 1).to_string(), Value::from(n as u64));
        }
    }
    (!passes.is_empty()).then(|| serde_json::json!({ "violations_per_pass": passes }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_checkpoint_size_is_that_of_the_step_file_only() {
        let dir = std::env::temp_dir().join(format!("sc-ckpt-{}", std::process::id()));
        let cps = dir.join("checkpoints");
        std::fs::create_dir_all(&cps).unwrap();
        assert_eq!(checkpoint_bytes(&dir, "global"), None);
        std::fs::write(cps.join("global.alias"), b"xx").unwrap();
        std::fs::write(cps.join("legalize.sckpt"), vec![0u8; 7]).unwrap();
        assert_eq!(
            checkpoint_bytes(&dir, "global"),
            None,
            "an alias is not a checkpoint"
        );
        assert_eq!(checkpoint_bytes(&dir, "legalize"), Some(7));
        std::fs::write(cps.join("global.sckpt"), vec![0u8; 1234]).unwrap();
        assert_eq!(checkpoint_bytes(&dir, "global"), Some(1234));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_output_of_a_setup_only_optimize_is_its_setup_report() {
        let one = json!({"stage": "placed", "phases": [
            {"phase": "setup", "ran": true, "design_rules": null,
             "setup": {"end": {"setup_wns_ps": 5.0}}}]});
        let log = format!("{}\n", serde_json::to_string_pretty(&one).unwrap());
        assert_eq!(
            step_output_of(Status::Ok, &log, OPTIMIZE),
            Some(json!({"end": {"setup_wns_ps": 5.0}}))
        );
        // The same output of another command is kept whole.
        assert_eq!(step_output_of(Status::Ok, &log, "x"), Some(one));
    }

    #[test]
    fn the_output_of_a_trees_unbuffer_rebuffer_or_hold_optimize_is_its_phase_report() {
        for (phase, key) in [
            ("trees", "buffers"),
            ("unbuffer", "trees"),
            ("rebuffer", "roots"),
            ("hold", "kept_rounds"),
        ] {
            let one = json!({"stage": "placed", "phases": [
                {"phase": phase, "ran": true, phase: {key: 3}}]});
            let log = format!("{}\n", serde_json::to_string_pretty(&one).unwrap());
            let v = step_output_of(Status::Ok, &log, OPTIMIZE).unwrap();
            assert_eq!(v[key], 3, "{phase}");
            assert!(v.get("phases").is_none(), "{phase}");
        }
    }

    #[test]
    fn the_output_of_setup_and_restructure_is_the_setup_report_with_the_restructure_report() {
        let two = json!({"stage": "placed", "phases": [
            {"phase": "setup", "ran": true, "setup": {"end": {"setup_wns_ps": -5.0}}},
            {"phase": "restructure", "ran": true,
             "restructure": {"end": {"wns_ps": -2.0}, "kept_rounds": 1}}]});
        let log = format!("{}\n", serde_json::to_string_pretty(&two).unwrap());
        assert_eq!(
            step_output_of(Status::Ok, &log, OPTIMIZE),
            Some(json!({"end": {"setup_wns_ps": -5.0},
                        "restructure": {"end": {"wns_ps": -2.0}, "kept_rounds": 1}}))
        );
    }

    #[test]
    fn the_output_of_setup_then_recovery_is_the_setup_report_with_the_recovery_report() {
        let setup = json!({"phase": "setup", "ran": true, "setup": {"end": {"setup_wns_ps": 5.0}}});
        let restructure =
            json!({"phase": "restructure", "ran": true, "restructure": {"kept_rounds": 1}});
        let recovery = json!({"phase": "recovery", "ran": true, "recovery": {"cells": 7}});
        let out = |phases: &[&Value]| {
            let v = json!({"stage": "placed", "phases": phases});
            step_output_of(
                Status::Ok,
                &format!("{}\n", serde_json::to_string_pretty(&v).unwrap()),
                OPTIMIZE,
            )
        };
        assert_eq!(
            out(&[&setup, &recovery]),
            Some(json!({"end": {"setup_wns_ps": 5.0}, "recovery": {"cells": 7}}))
        );
        // The report of the buffer recovery of the phase goes next to it.
        let both = json!({"phase": "recovery", "ran": true, "recovery": {"cells": 7},
                          "recovery_buffers": {"removed": 3}});
        assert_eq!(
            out(&[&setup, &both]),
            Some(
                json!({"end": {"setup_wns_ps": 5.0}, "recovery": {"cells": 7},
                        "recovery_buffers": {"removed": 3}})
            )
        );
        assert_eq!(
            out(&[&setup, &restructure, &recovery]),
            Some(
                json!({"end": {"setup_wns_ps": 5.0}, "restructure": {"kept_rounds": 1},
                        "recovery": {"cells": 7}})
            )
        );
    }

    #[test]
    #[should_panic(expected = "got 3 phase(s)")]
    fn the_phases_after_setup_in_another_order_are_an_error() {
        let v = json!({"stage": "placed", "phases": [
            {"phase": "setup", "ran": true, "setup": {"end": {}}},
            {"phase": "recovery", "ran": true, "recovery": {"cells": 7}},
            {"phase": "restructure", "ran": true, "restructure": {"kept_rounds": 1}}]});
        let log = format!("{}\n", serde_json::to_string_pretty(&v).unwrap());
        let _ = step_output_of(Status::Ok, &log, OPTIMIZE);
    }

    #[test]
    #[should_panic(expected = "the phase `restructure` has no report")]
    fn a_restructure_phase_without_its_report_is_an_error() {
        let two = json!({"stage": "placed", "phases": [
            {"phase": "setup", "ran": true, "setup": {"end": {}}},
            {"phase": "restructure", "ran": true, "restructure": null}]});
        let log = format!("{}\n", serde_json::to_string_pretty(&two).unwrap());
        let _ = step_output_of(Status::Ok, &log, OPTIMIZE);
    }

    #[test]
    #[should_panic(expected = "got 2 phase(s)")]
    fn an_optimize_output_with_two_phases_is_an_error() {
        let two = json!({"stage": "placed", "phases": [
            {"phase": "design_rules", "ran": true}, {"phase": "setup", "ran": true}]});
        let log = format!("{}\n", serde_json::to_string_pretty(&two).unwrap());
        let _ = step_output_of(Status::Ok, &log, OPTIMIZE);
    }

    #[test]
    fn keeps_the_whole_json() {
        let log =
            "note: x\n{\n\"a\": {\"b\": [1, 2, {\"c\": null}], \"d\": \"s\"}, \"e\": 1.5\n}\n";
        assert_eq!(
            step_output(Status::Ok, log),
            Some(json!({"a": {"b": [1, 2, {"c": null}], "d": "s"}, "e": 1.5}))
        );
    }

    #[test]
    fn long_arrays_become_their_length() {
        let long: Vec<u32> = (0..65).collect();
        let kept: Vec<u32> = (0..64).collect();
        let nested: Vec<Value> = vec![json!({"x": long.clone()}); 2];
        let text = serde_json::to_string_pretty(&json!({
            "long": long, "kept": kept, "nested": nested
        }))
        .unwrap();
        let v = step_output(Status::Ok, &text).unwrap();
        assert_eq!(v["long"], 65);
        assert_eq!(v["kept"].as_array().unwrap().len(), 64);
        assert_eq!(v["nested"][1]["x"], 65);
    }

    #[test]
    fn a_failed_step_keeps_its_cost_and_has_no_output() {
        let log = "{\n\"a\": 1\n}\n";
        for s in [Status::Error, Status::Timeout, Status::Crash] {
            assert_eq!(step_output(s, log), None, "{s:?}");
        }
        assert_eq!(step_output(Status::Ok, "no json here"), None);
    }

    #[test]
    fn the_old_summary_keys_are_still_there() {
        let log = "{\n\"start\": {\"setup_wns_ps\": -300.0},\n\"end\": {\"setup_wns_ps\": -250.0, \"violating\": 30},\n\"rounds\": [{\"hold_endpoints\": 7}]\n}\n";
        let v = step_output(Status::Ok, log).unwrap();
        assert_eq!(v["end"]["setup_wns_ps"], -250.0);
        assert_eq!(v["end"]["violating"], 30);
        assert_eq!(v["start"]["setup_wns_ps"], -300.0);
        assert_eq!(v["rounds"][0]["hold_endpoints"], 7);
    }

    /// Rows of the `droute` step of a sky130 `ibex.full` run (the values are cut to the two first
    /// passes), with a row of another loop and a last line that the stop cut off.
    const STREAM: &str = r#"{"t_ms":1,"kind":"step_begin","step":"droute","command":"route.detailed"}
{"t_ms":319202,"kind":"row","step":"droute","row_kind":"route.detailed.iter","iter":0,"limit":64,"values":[657863.0,365050.0,298800.0,65775.0,467.0,8.0,0.0,0.0,17041129.705,2901509.0],"depth":0}
{"t_ms":319202,"kind":"detail","step":"droute","row_kind":"route.detailed.iter","iter":0,"labels":["met1","met2"],"values":[4752559.44,5664568.1]}
{"t_ms":319300,"kind":"row","step":"droute","row_kind":"route.global.iter","iter":1,"limit":64,"values":[1.0,2.0],"depth":0}
{"t_ms":926997,"kind":"row","step":"droute","row_kind":"route.detailed.iter","iter":1,"limit":64,"values":[669622.0,306079.0,251052.0,54710.0,317.0,0.0,0.0,0.0,16814320.885,2836423.0],"depth":0}
{"t_ms":930000,"kind":"row","step":"droute","row_kind":"route.detailed.iter","iter":2,"li"#;

    #[test]
    fn a_stopped_route_keeps_the_violations_of_its_finished_passes() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(stopped_route(dir.path()), None);
        let file = dir.path().join("stream.jsonl");
        std::fs::write(&file, STREAM).unwrap();
        assert_eq!(
            stopped_route(dir.path()),
            Some(serde_json::json!({"violations_per_pass": {"1": 365_050, "2": 306_079}}))
        );
        // Stopped before its first pass ended.
        std::fs::write(&file, STREAM.lines().next().unwrap()).unwrap();
        assert_eq!(stopped_route(dir.path()), None);
    }
}
