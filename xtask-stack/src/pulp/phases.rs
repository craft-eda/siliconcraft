//! The phases of a flow step as the corpus rows keep them: `phases.json` of the step's run
//! directory (`siliconcraft run`; page `design/platform/phase-recording`).

use std::path::Path;

use serde::{Deserialize, Serialize};

/// One phase of a step: its path, how often it ran and what it cost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PhaseRow {
    pub path: String,
    pub calls: u64,
    pub wall_s: f64,
    pub cpu_s: f64,
    /// The time with at most one thread busy. Absent where the host has no `/proc`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub one_thread_s: Option<f64>,
}

#[derive(Deserialize)]
struct File {
    phases: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    calls: u64,
    wall_s: f64,
    cpu_s: f64,
    #[serde(default)]
    one_thread_s: Option<f64>,
}

/// The phases of `text` (the content of a `phases.json`), in file order. A text that is not
/// that file gives none.
pub(crate) fn parse(text: &str) -> Vec<PhaseRow> {
    let Ok(file) = serde_json::from_str::<File>(text) else {
        return Vec::new();
    };
    file.phases
        .into_iter()
        .map(|e| PhaseRow {
            path: e.path,
            calls: e.calls,
            wall_s: e.wall_s,
            cpu_s: e.cpu_s,
            one_thread_s: e.one_thread_s,
        })
        .collect()
}

/// The phases of the step that ran in `run_dir`. A missing or unreadable file gives none: the
/// row of the step does not depend on it.
pub(crate) fn read(run_dir: &Path) -> Vec<PhaseRow> {
    std::fs::read_to_string(run_dir.join("phases.json"))
        .map(|t| parse(&t))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `global` step of the sky130 `ibex.minimal` run at 20 threads (measured on the NAS),
    /// the first phases only. The last one has no `one_thread_s`, as on a host without `/proc`.
    const FIXTURE: &str = r#"{"schema_version":1,"threads":20,"phases":[
        {"step":"global","path":"model","calls":2,"wall_s":0.016936442,"cpu_s":0.043736999999999984,"one_thread_s":0.009651684},
        {"step":"global","path":"global","calls":2,"wall_s":0.499578971,"cpu_s":4.055609,"one_thread_s":0.08989690900000001},
        {"step":"global","path":"commit","calls":1,"wall_s":0.002660317,"cpu_s":0.002747}]}"#;

    #[test]
    fn phases_of_a_step_are_read() {
        let p = parse(FIXTURE);
        assert_eq!(p.len(), 3);
        assert_eq!(
            p[1],
            PhaseRow {
                path: "global".into(),
                calls: 2,
                wall_s: 0.499_578_971,
                cpu_s: 4.055_609,
                one_thread_s: Some(0.089_896_909_000_000_01),
            }
        );
        assert_eq!(p[0].path, "model");
        assert_eq!(p[2].one_thread_s, None);
        assert_eq!(p[2].calls, 1);
    }

    #[test]
    fn a_missing_or_unreadable_file_gives_no_phases() {
        let dir = std::env::temp_dir().join(format!("sc-phases-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(read(&dir), Vec::new());
        std::fs::write(dir.join("phases.json"), "{not json").unwrap();
        assert_eq!(read(&dir), Vec::new());
        std::fs::write(dir.join("phases.json"), FIXTURE).unwrap();
        assert_eq!(read(&dir).len(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
