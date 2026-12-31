//! The record of the plain `optimize` steps of the corpus flows.
//!
//! The flows run the command as a user does: a plain `optimize` at four points of the flow
//! (`optimize_coarse`, `optimize_global`, `optimize_legal`, `optimize_cts`), which picks its own
//! phases. The command opens one live phase for each phase it runs (`phases.json` of the run)
//! and prints the output of each under its name. This module cuts a finished step into one row
//! and one output for each group of phases that was a step of its own before, under the row
//! names the metrics, the budgets and the result history always had (`repair`, `timing_gp`,
//! `timing_hold`, ...), so every reader of per-step data keeps its keys. What the command
//! spends outside its phases (reading the checkpoint, writing it, the legality probe) stays on
//! the row of the step itself.

use std::path::Path;

use serde_json::Value;

use super::phases::{self, PhaseRow};
use super::results::Status;
use super::step_output;
use super::synth::StepRow;

/// The first optimize call: the coarse placement, with its stage named (`stage = "coarse"`,
/// the one parameter of the flow: the state of the coarse placement is the one of the global
/// placement).
pub(crate) const COARSE: &str = "optimize_coarse";
/// The call on the second global placement.
pub(crate) const GLOBAL: &str = "optimize_global";
/// The call on the legal placement.
pub(crate) const LEGAL: &str = "optimize_legal";
/// The call after the clock tree.
pub(crate) const CTS: &str = "optimize_cts";

/// The steps of the flow that run `optimize`, in flow order.
pub(crate) const STEPS: [&str; 4] = [COARSE, GLOBAL, LEGAL, CTS];

/// The steps the flow may leave out as a group: a run that measures without the timing repair
/// (`--timing-steps`) leaves out the calls after the coarse one.
pub(crate) const TIMING_STEPS: [&str; 3] = [GLOBAL, LEGAL, CTS];

/// A row of a call: the phases of the command that the row was a step for.
struct Row {
    /// The name of the row, the step name of the flows that ran one step for it.
    row: &'static str,
    /// The phases of the row, in the order the command runs them; the live phase `joint` (the
    /// round of the joint sizing) belongs to the phase it follows.
    phases: &'static [&'static str],
}

const COARSE_ROWS: &[Row] = &[
    Row {
        row: "unbuffer",
        phases: &["unbuffer"],
    },
    Row {
        row: "trees",
        phases: &["trees"],
    },
    Row {
        row: "drc_coarse",
        phases: &["design_rules"],
    },
    Row {
        row: "rebuffer_coarse",
        phases: &["rebuffer"],
    },
];

const GLOBAL_ROWS: &[Row] = &[
    Row {
        row: "repair",
        phases: &["design_rules"],
    },
    Row {
        row: "rebuffer_final",
        phases: &["rebuffer"],
    },
    Row {
        row: "timing_gp",
        phases: &["setup", "restructure", "joint", "recovery"],
    },
];

const LEGAL_ROWS: &[Row] = &[
    Row {
        row: "repair_legal",
        phases: &["design_rules"],
    },
    Row {
        row: "timing_legal",
        phases: &["setup", "joint", "recovery"],
    },
];

const CTS_ROWS: &[Row] = &[
    Row {
        row: "repair_last",
        phases: &["design_rules"],
    },
    Row {
        row: "timing_cts",
        phases: &["setup", "joint", "recovery"],
    },
    Row {
        row: "timing_hold",
        phases: &["hold"],
    },
];

fn rows_of(step: &str) -> Option<&'static [Row]> {
    match step {
        COARSE => Some(COARSE_ROWS),
        GLOBAL => Some(GLOBAL_ROWS),
        LEGAL => Some(LEGAL_ROWS),
        CTS => Some(CTS_ROWS),
        _ => None,
    }
}

/// Whether `step` is a step of the flow that runs `optimize`.
pub(crate) fn is_step(step: &str) -> bool {
    STEPS.contains(&step)
}

/// Whether `name` is the row of a phase group of an optimize step.
#[cfg(test)]
pub(crate) fn is_row(name: &str) -> bool {
    STEPS
        .iter()
        .filter_map(|s| rows_of(s))
        .flatten()
        .any(|r| r.row == name)
}

/// The rows of every step, in flow order: the names the keys of the metrics have.
#[cfg(test)]
pub(crate) fn all_rows() -> Vec<&'static str> {
    STEPS.iter().flat_map(|s| rows(s)).collect()
}

/// The rows of `step` in order.
#[cfg(test)]
pub(crate) fn rows(step: &str) -> Vec<&'static str> {
    rows_of(step).into_iter().flatten().map(|r| r.row).collect()
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// The top path of a live phase: the part before the first `/`.
fn top(path: &str) -> &str {
    path.split_once('/').map_or(path, |(t, _)| t)
}

/// The rows and the outputs of a finished optimize step: `whole` is the row of the step,
/// `output` its printed output (arrays shortened), `run_dir` its run folder. The rows are the
/// groups of phases that ran, then the row of the step with what its phases did not spend. A
/// step that did not end `ok`, or whose run recorded no phase of a group, gives the row of
/// the step alone for it.
pub(crate) fn split(
    whole: &StepRow,
    output: Option<&Value>,
    run_dir: &Path,
) -> (Vec<StepRow>, Vec<(String, Value)>) {
    split_with(whole, output, &phases::read(run_dir))
}

fn split_with(
    whole: &StepRow,
    output: Option<&Value>,
    all: &[PhaseRow],
) -> (Vec<StepRow>, Vec<(String, Value)>) {
    let mut rows = Vec::new();
    let mut outputs = Vec::new();
    let Some(groups) = rows_of(&whole.step) else {
        return (vec![whole.clone()], outputs);
    };
    if whole.status != Status::Ok {
        return (vec![whole.clone()], outputs);
    }
    let ran: Vec<&Value> = output
        .and_then(|o| o.get("phases"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .collect();
    let (mut wall, mut cpu) = (0.0, 0.0);
    for g in groups {
        let mine: Vec<&PhaseRow> = all
            .iter()
            .filter(|p| g.phases.contains(&top(&p.path)))
            .collect();
        let sel: Vec<Value> = ran
            .iter()
            .filter(|p| {
                p.get("phase")
                    .and_then(Value::as_str)
                    .is_some_and(|n| g.phases.contains(&n))
            })
            .map(|p| (*p).clone())
            .collect();
        if sel.is_empty() {
            continue;
        }
        let (w, c) = mine
            .iter()
            .filter(|p| !p.path.contains('/'))
            .fold((0.0, 0.0), |(w, c), p| (w + p.wall_s, c + p.cpu_s));
        wall += w;
        cpu += c;
        rows.push(StepRow {
            step: g.row.to_owned(),
            status: Status::Ok,
            wall_s: round1(w),
            cpu_s: round1(c),
            max_rss_mib: 0,
            sampled_peak_mib: 0,
            exit_code: whole.exit_code,
            signal: whole.signal,
            first_error: None,
            loadavg: None,
            phases: mine.into_iter().cloned().collect(),
            output_bytes: None,
        });
        let report = step_output::optimize_report(&serde_json::json!({ "phases": sel }))
            .unwrap_or_else(|e| panic!("the output of the step `{}`: {e}", whole.step));
        outputs.push((g.row.to_owned(), report));
    }
    if rows.is_empty() {
        return (vec![whole.clone()], Vec::new());
    }
    let mut rest = whole.clone();
    rest.wall_s = round1((whole.wall_s - wall).max(0.0));
    rest.cpu_s = round1((whole.cpu_s - cpu).max(0.0));
    rest.phases = all
        .iter()
        .filter(|p| !groups.iter().any(|g| g.phases.contains(&top(&p.path))))
        .cloned()
        .collect();
    rows.push(rest);
    (rows, outputs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn whole(step: &str) -> StepRow {
        StepRow {
            step: step.to_owned(),
            status: Status::Ok,
            wall_s: 30.0,
            cpu_s: 100.0,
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

    fn phase(path: &str, wall: f64, cpu: f64) -> PhaseRow {
        PhaseRow {
            path: path.to_owned(),
            calls: 1,
            wall_s: wall,
            cpu_s: cpu,
            one_thread_s: None,
        }
    }

    #[test]
    fn a_call_is_cut_into_the_rows_it_was_steps_for() {
        let out = serde_json::json!({"stage": "post_cts", "phases": [
            {"phase": "design_rules", "ran": true, "design_rules": {"buffers": 2}},
            {"phase": "setup", "ran": true, "setup": {"kept_rounds": 3}},
            {"phase": "hold", "ran": true, "hold": {"kept_rounds": 1}},
            {"phase": "recovery", "ran": true, "recovery": {"stop": "limit"}}]});
        let all = vec![
            phase("design_rules", 1.0, 4.0),
            phase("design_rules/timing", 0.5, 1.0),
            phase("setup", 10.0, 40.0),
            phase("hold", 5.0, 10.0),
            phase("recovery", 6.0, 12.0),
            phase("read", 2.0, 2.0),
        ];
        let (rows, outs) = split_with(&whole(CTS), Some(&out), &all);
        let names: Vec<&str> = rows.iter().map(|r| r.step.as_str()).collect();
        assert_eq!(names, ["repair_last", "timing_cts", "timing_hold", CTS]);
        assert_eq!(rows[0].wall_s, 1.0);
        assert_eq!(rows[0].phases.len(), 2);
        // The row of `timing_cts` is the setup and the recovery, as it was one step.
        assert_eq!(rows[1].wall_s, 16.0);
        assert_eq!(rows[1].cpu_s, 52.0);
        // What the phases did not spend stays on the step, with its checkpoint.
        assert_eq!(rows[3].wall_s, 8.0);
        assert_eq!(rows[3].output_bytes, Some(77));
        let keys: Vec<&str> = outs.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, ["repair_last", "timing_cts", "timing_hold"]);
        assert_eq!(outs[0].1["buffers"], 2);
        assert_eq!(outs[1].1["kept_rounds"], 3);
        assert_eq!(outs[1].1["recovery"]["stop"], "limit");
        assert_eq!(outs[2].1["kept_rounds"], 1);
    }

    #[test]
    fn a_phase_that_did_not_run_has_no_row_and_a_failed_step_is_one_row() {
        let out = serde_json::json!({"phases": [
            {"phase": "design_rules", "ran": true, "design_rules": {"buffers": 0}},
            {"phase": "setup", "ran": true, "setup": {"kept_rounds": 0}}]});
        let all = vec![phase("design_rules", 1.0, 1.0), phase("setup", 2.0, 2.0)];
        let (rows, _) = split_with(&whole(LEGAL), Some(&out), &all);
        let names: Vec<&str> = rows.iter().map(|r| r.step.as_str()).collect();
        assert_eq!(names, ["repair_legal", "timing_legal", LEGAL]);
        let mut bad = whole(LEGAL);
        bad.status = Status::Error;
        let (rows, outs) = split_with(&bad, None, &all);
        assert_eq!((rows.len(), outs.len()), (1, 0));
    }

    #[test]
    fn every_row_is_known_by_its_old_name() {
        assert_eq!(
            rows(GLOBAL),
            ["repair", "rebuffer_final", "timing_gp"],
            "{GLOBAL}"
        );
        assert!(is_row("timing_hold") && is_row("drc_coarse") && !is_row("legalize"));
    }
}
