//! The stage record of the one `synthesize` step of the corpus flows.
//!
//! The flows run the command as a user does: one plain `synthesize` step, with no window. The
//! command opens one phase around each stage (`stage_<name>`, `phases.json` of the run) and
//! prints the output of each stage under the name of the stage. This module cuts the finished
//! step into one row and one output for each stage that ran, under the row names the metrics,
//! the budgets and the result history always had (`lower`, `sweep`, `opt`, ...), so every
//! reader of per-step data keeps its keys. What the command spends outside its stages (reading
//! the checkpoint, writing it) stays on the row of the step itself.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use super::phases::{self, PhaseRow};
use super::results::Status;
use super::synth::StepRow;

/// The path of the step in the flow.
pub(crate) const STEP: &str = "synthesize";

/// A stage of `synthesize` as the rows know it.
pub(crate) struct Stage {
    /// The name of the row: the step name of the rows before the flows ran one step.
    pub row: &'static str,
    /// The name of the stage: its output key and the end of its phase `stage_<name>`.
    pub stage: &'static str,
}

/// The prefix of the stage command of a row (`synthesize:<stage>`).
#[cfg(test)]
pub(crate) const STAGE_PREFIX: &str = "synthesize:";

/// The rows with their stage command (the name the schema of its output has in the registry
/// checks, never a command of a flow), for the checks that read the schema of each output.
#[cfg(test)]
pub(crate) fn commands() -> Vec<(&'static str, &'static str)> {
    STAGES
        .iter()
        .map(|s| {
            let command: &'static str =
                Box::leak(format!("{STAGE_PREFIX}{}", s.stage).into_boxed_str());
            (s.row, command)
        })
        .collect()
}

/// The stages, in the order the command runs them.
pub(crate) const STAGES: [Stage; 12] = [
    Stage {
        row: "lower",
        stage: "lower",
    },
    Stage {
        row: "sweep",
        stage: "dce",
    },
    Stage {
        row: "opt",
        stage: "logic_opt",
    },
    Stage {
        row: "clock_gate",
        stage: "clock_gating",
    },
    Stage {
        row: "datapath",
        stage: "datapath",
    },
    Stage {
        row: "map",
        stage: "map",
    },
    Stage {
        row: "uniquify",
        stage: "uniquify",
    },
    Stage {
        row: "dft_insert",
        stage: "scan",
    },
    Stage {
        row: "remap",
        stage: "remap",
    },
    Stage {
        row: "ties",
        stage: "ties",
    },
    Stage {
        row: "trees_logical",
        stage: "logical_trees",
    },
    Stage {
        row: "buffer",
        stage: "buffer",
    },
];

/// Whether `name` is the row of a stage.
pub(crate) fn is_row(name: &str) -> bool {
    STAGES.iter().any(|s| s.row == name)
}

/// The peak resident memory in bytes of each phase of the run in `run_dir`, by phase path; a
/// missing or unreadable file gives none.
fn peaks(run_dir: &Path) -> BTreeMap<String, u64> {
    let Ok(text) = std::fs::read_to_string(run_dir.join("phases.json")) else {
        return BTreeMap::new();
    };
    peaks_of(&text)
}

fn peaks_of(text: &str) -> BTreeMap<String, u64> {
    let Ok(v) = serde_json::from_str::<Value>(text) else {
        return BTreeMap::new();
    };
    v.get("phases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some((
                e.get("path")?.as_str()?.to_owned(),
                e.get("peak_rss_bytes")?.as_u64()?,
            ))
        })
        .collect()
}

/// Writes the printed output of each stage in `keep` (row names) as `<row>.output.json` in
/// `work`, from the first JSON value of `log`, in full (the rows of the sweep file keep arrays
/// shortened). A stage the step did not run has no file.
pub(crate) fn keep_outputs(work: &Path, log: &str, keep: &[&str]) {
    let Ok(json) = super::timing::first_json(log) else {
        return;
    };
    let Some(Ok(out)) = serde_json::Deserializer::from_str(json)
        .into_iter::<Value>()
        .next()
    else {
        return;
    };
    for s in STAGES.iter().filter(|s| keep.contains(&s.row)) {
        if let Some(o) = out.get(s.stage)
            && let Ok(text) = serde_json::to_string_pretty(o)
        {
            let _ = std::fs::write(work.join(format!("{}.output.json", s.row)), text);
        }
    }
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// The rows and the outputs of the stages of a finished step: `whole` is the row of the step,
/// `output` its printed output (arrays shortened), `run_dir` its run folder. The rows are the
/// stages that ran, then the row of the step with what its stages did not spend. A step that did
/// not end `ok`, or whose run recorded no stage phase, gives the row of the step alone.
pub(crate) fn split(
    whole: &StepRow,
    output: Option<&Value>,
    run_dir: &Path,
) -> (Vec<StepRow>, Vec<(String, Value)>) {
    split_with(whole, output, &phases::read(run_dir), &peaks(run_dir))
}

fn split_with(
    whole: &StepRow,
    output: Option<&Value>,
    all: &[PhaseRow],
    peaks: &BTreeMap<String, u64>,
) -> (Vec<StepRow>, Vec<(String, Value)>) {
    let mut rows = Vec::new();
    let mut outputs = Vec::new();
    if whole.status != Status::Ok {
        return (vec![whole.clone()], outputs);
    }
    let (mut wall, mut cpu) = (0.0, 0.0);
    for s in &STAGES {
        let name = format!("stage_{}", s.stage);
        let Some(top) = all.iter().find(|p| p.path == name) else {
            continue;
        };
        let inner = format!("{name}/");
        let mib = peaks.get(&name).map_or(0, |b| b / (1024 * 1024));
        wall += top.wall_s;
        cpu += top.cpu_s;
        rows.push(StepRow {
            step: s.row.to_owned(),
            status: Status::Ok,
            wall_s: round1(top.wall_s),
            cpu_s: round1(top.cpu_s),
            max_rss_mib: mib,
            sampled_peak_mib: mib,
            exit_code: whole.exit_code,
            signal: whole.signal,
            first_error: None,
            loadavg: None,
            phases: all
                .iter()
                .filter_map(|p| {
                    p.path.strip_prefix(&inner).map(|rest| PhaseRow {
                        path: rest.to_owned(),
                        ..p.clone()
                    })
                })
                .collect(),
            output_bytes: None,
        });
        if let Some(o) = output.and_then(|o| o.get(s.stage)) {
            outputs.push((s.row.to_owned(), o.clone()));
        }
    }
    if rows.is_empty() {
        return (vec![whole.clone()], Vec::new());
    }
    let mut rest = whole.clone();
    rest.wall_s = round1((whole.wall_s - wall).max(0.0));
    rest.cpu_s = round1((whole.cpu_s - cpu).max(0.0));
    rest.phases = all
        .iter()
        .filter(|p| !p.path.starts_with("stage_"))
        .cloned()
        .collect();
    rows.push(rest);
    (rows, outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole() -> StepRow {
        StepRow {
            step: STEP.to_owned(),
            status: Status::Ok,
            wall_s: 10.0,
            cpu_s: 40.0,
            max_rss_mib: 900,
            sampled_peak_mib: 950,
            exit_code: Some(0),
            signal: None,
            first_error: None,
            loadavg: Some("1.0".into()),
            phases: Vec::new(),
            output_bytes: Some(77),
        }
    }

    const PHASES: &str = r#"{"schema_version":1,"threads":8,"phases":[
        {"step":"synthesize","path":"stage_lower","calls":1,"wall_s":2.0,"cpu_s":6.0,"peak_rss_bytes":104857600},
        {"step":"synthesize","path":"stage_lower/commit","calls":1,"wall_s":0.5,"cpu_s":0.5},
        {"step":"synthesize","path":"stage_dce","calls":1,"wall_s":3.0,"cpu_s":9.0,"peak_rss_bytes":209715200},
        {"step":"synthesize","path":"stage_logical_trees","calls":1,"wall_s":1.0,"cpu_s":2.0}]}"#;

    #[test]
    fn a_step_is_cut_into_the_rows_of_its_stages_under_their_old_names() {
        let out: Value = serde_json::json!({
            "stages": ["lower", "dce", "logical_trees"],
            "lower": {"a": 1}, "dce": {"b": 2}, "logical_trees": {"buffers": 3}
        });
        let (rows, outs) = split_with(
            &whole(),
            Some(&out),
            &phases::parse(PHASES),
            &peaks_of(PHASES),
        );
        let names: Vec<&str> = rows.iter().map(|r| r.step.as_str()).collect();
        assert_eq!(names, ["lower", "sweep", "trees_logical", STEP]);
        assert_eq!(rows[0].wall_s, 2.0);
        assert_eq!(rows[0].max_rss_mib, 100);
        assert_eq!(rows[0].phases.len(), 1);
        assert_eq!(rows[0].phases[0].path, "commit");
        assert_eq!(rows[1].max_rss_mib, 200);
        // What the stages did not spend stays on the step, with its checkpoint.
        assert_eq!(rows[3].wall_s, 4.0);
        assert_eq!(rows[3].cpu_s, 23.0);
        assert_eq!(rows[3].output_bytes, Some(77));
        let keys: Vec<&str> = outs.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["lower", "sweep", "trees_logical"]);
        assert_eq!(outs[2].1["buffers"], 3);
    }

    #[test]
    fn a_failed_step_or_a_run_without_stage_phases_is_one_row() {
        let mut bad = whole();
        bad.status = Status::Error;
        let (rows, outs) = split_with(&bad, None, &phases::parse(PHASES), &BTreeMap::new());
        assert_eq!((rows.len(), outs.len()), (1, 0));
        let (rows, _) = split_with(&whole(), None, &[], &BTreeMap::new());
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].step, STEP);
    }
}
