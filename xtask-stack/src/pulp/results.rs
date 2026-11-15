//! The result file of a corpus sweep: one JSON file per sweep and target, never rewritten.
//!
//! The fields follow the result schema of the corpus proposal (identity, versions, outcome,
//! size, cost, machine). Results are tracking only: there is no expected status. Every row
//! carries the load average before and after it, so runtimes can be compared fairly. The
//! output is deterministic for equal rows: maps are sorted and floats are written by
//! `serde_json`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// The version of the row layout. A change of a field's meaning needs a new version.
pub(crate) const SCHEMA_VERSION: u32 = 2;

/// The arguments that ask the version control whether the tree has changes. The result files are
/// left out, so the runs of one session can be recorded one after the other before they are
/// committed.
pub(crate) const DIRTY_ARGS: [&str; 5] = [
    "status",
    "--porcelain",
    "--",
    ".",
    ":(exclude)bench/results",
];

/// The directory that the result file of a run goes to: `bench/results/` with `--record` (after
/// the check of `benchmarks::require_recordable`), else `target/bench/corpus/<corpus>/`.
/// A dry run writes nothing (`None`).
pub(crate) fn output_dir(root: &Path, dry: bool, record: bool) -> Result<Option<PathBuf>> {
    output_dir_of(root, super::set::Corpus::Pulp, dry, record)
}

/// [`output_dir`] for the corpus `corpus`.
pub(crate) fn output_dir_of(
    root: &Path,
    corpus: super::set::Corpus,
    dry: bool,
    record: bool,
) -> Result<Option<PathBuf>> {
    if dry {
        return Ok(None);
    }
    if record {
        crate::benchmarks::require_recordable(root)?;
        return Ok(Some(root.join(corpus.results_dir())));
    }
    Ok(Some(root.join(corpus.scratch_dir())))
}

/// The outcome of one variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Status {
    /// Elaborated without an error.
    Ok,
    /// An error of the design or of the frontend.
    Error,
    /// The elaboration worker failed (crash, hang guard, output missing).
    WorkerError,
    /// Killed at the time limit.
    Timeout,
    /// Killed at the memory cap.
    MemoryCap,
    /// The measured process ended without a result: a crash, or a signal from outside the
    /// harness.
    Crash,
}

impl Status {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Error => "error",
            Status::WorkerError => "worker_error",
            Status::Timeout => "timeout",
            Status::MemoryCap => "memory_cap",
            Status::Crash => "crash",
        }
    }
}

/// The size of the Word IR of an elaborated design.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct WordSize {
    pub modules: u64,
    pub ops: u64,
    pub registers: u64,
    pub latches: u64,
    /// The bytes of the sections that a checkpoint of the Word IR would hold.
    pub bytes: u64,
    /// The SHA-256 of those bytes: equal for two runs of one design and one set of knobs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// The errors of the structural check of the Word IR.
    pub verify_errors: u64,
}

/// What the measured process reports about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Outcome {
    /// `ok`, `error` or `worker_error`; the harness sets the others.
    pub status: Option<Status>,
    /// The error codes and how often each was raised.
    pub error_codes: BTreeMap<String, u64>,
    /// The warning codes and how often each was raised.
    pub warning_codes: BTreeMap<String, u64>,
    /// The unsupported constructs (`context/name` of `RTL0302`), sorted.
    pub constructs: Vec<String>,
    /// The slang diagnostic names of the errors and how often each was raised.
    pub slang: BTreeMap<String, u64>,
    /// The first error: code and message, or the first error line of a reference tool.
    pub first_error: Option<String>,
    /// The Word IR of our frontend.
    pub word: Option<WordSize>,
    /// The cell count that the reference tool prints after elaboration.
    pub reference_cells: Option<u64>,
}

/// One row: a variant on one target.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Row {
    /// `pulp/<design.variant>`.
    pub design_id: String,
    /// The cell count estimate of the manifest.
    pub cells_estimate: u64,
    pub status: Status,
    /// The Slang options of the variant (`yosys-slang.args`); the options of the package for
    /// every variant (`common/yosys.tcl`) come on top of them.
    pub slang_args: Vec<String>,
    /// Whether the tool read the variant with all of them. For our frontend each option is a
    /// knob, or is already the behaviour of the frontend (the log gives the reason).
    pub slang_args_applied: bool,
    /// What the measured process reported.
    pub outcome: Outcome,
    /// The exit code of the measured process, when it exited.
    pub exit_code: Option<i32>,
    /// The signal that ended the measured process, when one did.
    pub signal: Option<i32>,
    pub wall_s: f64,
    /// `ru_maxrss` of the process tree: the largest resident set of any single process of it.
    pub max_rss_mib: u64,
    /// The largest sum of the resident sets of the tree in one 100 ms sample.
    pub sampled_peak_mib: u64,
    /// Processes still running after the measured process ended, which the harness killed.
    pub leftover_processes: u64,
    /// `/proc/loadavg` (1, 5, 15 minutes) before and after.
    pub loadavg_start: String,
    pub loadavg_end: String,
    /// The log of the run, relative to the workspace root (under the ignored `out/`).
    pub log: String,
}

/// A variant that the sweep did not run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Skipped {
    pub design_id: String,
    pub reason: String,
}

/// The machine of a sweep.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Machine {
    /// The first 16 hex digits of the SHA-256 of `/etc/machine-id`.
    pub host_id: String,
    pub cpu_model: String,
    pub cores: u64,
    pub mem_total_mib: u64,
    pub kernel: String,
}

impl Machine {
    /// The host that times and memory compare on: the first 16 hex digits of the SHA-256 of the CPU
    /// model, the core count and the memory in whole GiB. Not `host_id`: each nightly run gets a
    /// fresh VM with a new machine id on the same hardware. Whole GiB, so a kernel that reserves a
    /// few MiB more does not make a new host.
    pub fn host_key(&self) -> String {
        let text = format!(
            "{}\n{}\n{}",
            self.cpu_model,
            self.cores,
            self.mem_total_mib / 1024
        );
        crate::place_eval::sha256_hex(text.as_bytes())[..16].to_owned()
    }
}

/// One sweep of one target over the corpus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sweep {
    pub schema_version: u32,
    /// `<UTC time>-<target>`, also the file name.
    #[serde(rename = "sweep_id")]
    pub id: String,
    /// `sc-elaborate` or `yosys-elaborate`.
    pub target_id: String,
    /// The `VERSION` and `SOURCE_COMMIT` of the package and its store path.
    pub corpus_version: String,
    pub corpus_commit: String,
    pub corpus_path: String,
    pub siliconcraft_commit: String,
    pub siliconcraft_dirty: bool,
    /// SHA-256 of `flake.lock`.
    pub flake_lock_sha256: String,
    /// The version line of the tool (the worker manifest for ours, `yosys -V` for Yosys).
    pub tool_version: String,
    pub timeout_s: u64,
    pub mem_cap_mib: u64,
    pub machine: Machine,
    pub rows: Vec<Row>,
    pub skipped: Vec<Skipped>,
}

impl Sweep {
    /// The JSON text, with a final newline.
    pub(crate) fn text(&self) -> Result<String> {
        if self.schema_version != SCHEMA_VERSION {
            bail!(
                "sweep schema version {} is not {SCHEMA_VERSION}",
                self.schema_version
            );
        }
        let mut s = serde_json::to_string_pretty(self).context("writing the sweep")?;
        s.push('\n');
        Ok(s)
    }

    /// Parses a result file.
    pub(crate) fn parse(text: &str) -> Result<Sweep> {
        let s: Sweep = serde_json::from_str(text).context("parsing a sweep")?;
        if s.schema_version != SCHEMA_VERSION {
            bail!(
                "sweep schema version {} is not {SCHEMA_VERSION}",
                s.schema_version
            );
        }
        Ok(s)
    }

    /// Writes the file `<dir>/<target>/<sweep id>.json`; an existing file is an error, so a
    /// result is never rewritten.
    pub(crate) fn write(&self, dir: &Path) -> Result<PathBuf> {
        write_new(dir, &self.target_id, &self.id, &self.text()?)
    }

    /// The table of the sweep: one line per variant, then the count per status, error code,
    /// construct and slang diagnostic.
    pub(crate) fn summary(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "variant\tstatus\twall_s\tmax_rss_mib\tload\tword_ops\tregs\tfirst_error"
        );
        for r in &self.rows {
            let ops = r
                .outcome
                .word
                .as_ref()
                .map_or("-".to_owned(), |w| w.ops.to_string());
            let regs = r
                .outcome
                .word
                .as_ref()
                .map_or("-".to_owned(), |w| w.registers.to_string());
            let _ = writeln!(
                s,
                "{}\t{}\t{:.1}\t{}\t{}\t{ops}\t{regs}\t{}",
                r.design_id,
                r.status.as_str(),
                r.wall_s,
                r.max_rss_mib,
                r.loadavg_start,
                r.outcome.first_error.as_deref().unwrap_or("-")
            );
        }
        for k in &self.skipped {
            let _ = writeln!(s, "{}\tskipped\t{}", k.design_id, k.reason);
        }
        let mut status: BTreeMap<&str, u64> = BTreeMap::new();
        let mut codes: BTreeMap<&str, u64> = BTreeMap::new();
        let mut constructs: BTreeMap<&str, u64> = BTreeMap::new();
        let mut slang: BTreeMap<&str, u64> = BTreeMap::new();
        for r in &self.rows {
            *status.entry(r.status.as_str()).or_default() += 1;
            for c in r.outcome.error_codes.keys() {
                *codes.entry(c).or_default() += 1;
            }
            for c in &r.outcome.constructs {
                *constructs.entry(c).or_default() += 1;
            }
            for c in r.outcome.slang.keys() {
                *slang.entry(c).or_default() += 1;
            }
        }
        for (label, map) in [
            ("status", &status),
            ("error code (variants)", &codes),
            ("unsupported construct (variants)", &constructs),
            ("slang error (variants)", &slang),
        ] {
            let list: Vec<String> = map.iter().map(|(k, v)| format!("{k} {v}")).collect();
            let _ = writeln!(
                s,
                "{label}: {}",
                if list.is_empty() {
                    "-".to_owned()
                } else {
                    list.join(", ")
                }
            );
        }
        s
    }
}

/// Writes `<dir>/<target>/<id>.json`; an existing file is an error, so a result is never
/// rewritten.
pub(crate) fn write_new(dir: &Path, target: &str, id: &str, text: &str) -> Result<PathBuf> {
    let dir = dir.join(target);
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    let path = dir.join(format!("{id}.json"));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .with_context(|| {
            format!(
                "cannot create {} (results are never rewritten)",
                path.display()
            )
        })?;
    std::io::Write::write_all(&mut f, text.as_bytes())?;
    Ok(path)
}

/// The UTC time of `secs` since 1970 as `YYYYMMDDTHHMMSSZ` (the civil calendar algorithm of
/// H. Hinnant, "chrono-Compatible Low-Level Date Algorithms").
pub(crate) fn utc_stamp(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Reads the `issues` map of a result file.
pub(crate) type IssueReader = fn(&str) -> Result<BTreeMap<String, u64>>;

/// The `issues` of the newest stamped file of `<dir>/<target>` (the greatest file name other than
/// `except`) that parses, cut to the keys in `classes`. A file that does not parse is skipped
/// with a note. No such file: an empty map.
pub(crate) fn carried_issues(
    dir: &Path,
    target: &str,
    except: &str,
    classes: &BTreeSet<String>,
    read: IssueReader,
) -> BTreeMap<String, u64> {
    let dir = dir.join(target);
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| super::stale::is_stamped(n) && n != except)
        .collect();
    names.sort_unstable_by(|a, b| b.cmp(a));
    for name in names {
        let path = dir.join(&name);
        let prev = std::fs::read_to_string(&path)
            .map_err(anyhow::Error::from)
            .and_then(|t| read(&t));
        match prev {
            Ok(issues) => {
                return issues
                    .into_iter()
                    .filter(|(k, _)| classes.contains(k))
                    .collect();
            }
            Err(e) => println!("note: {} is skipped for the issues: {e:#}", path.display()),
        }
    }
    BTreeMap::new()
}

/// Prints the carried keys and the classes that still have no issue, one line each.
pub(crate) fn print_issues(classes: &BTreeSet<String>, issues: &BTreeMap<String, u64>) {
    let carried: Vec<String> = issues.iter().map(|(k, n)| format!("{k} #{n}")).collect();
    let open: Vec<&str> = classes
        .iter()
        .filter(|c| !issues.contains_key(*c))
        .map(String::as_str)
        .collect();
    let list = |v: &[String]| {
        if v.is_empty() {
            "-".to_owned()
        } else {
            v.join(", ")
        }
    };
    println!(
        "issues carried from the last recorded file: {}",
        list(&carried)
    );
    println!(
        "failure classes without an issue: {}",
        list(&open.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>())
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vm(host_id: &str, cpu_model: &str, mem_total_mib: u64) -> Machine {
        Machine {
            host_id: host_id.into(),
            cpu_model: cpu_model.into(),
            cores: 16,
            mem_total_mib,
            kernel: "6.12".into(),
        }
    }

    #[test]
    fn the_host_key_is_the_hardware_and_not_the_machine_id() {
        let a = vm("675184d491ba3c43", "AMD EPYC 9B45", 64305);
        assert_eq!(
            a.host_key(),
            vm("c9ebf6f4d1dc909a", "AMD EPYC 9B45", 64305).host_key()
        );
        assert_eq!(a.host_key(), vm("x", "AMD EPYC 9B45", 63999).host_key());
        assert_ne!(a.host_key(), vm("x", "AMD EPYC 9B45", 65536).host_key());
        assert_ne!(
            a.host_key(),
            vm("x", "Intel(R) Core(TM) i7-14700", 64305).host_key()
        );
        let more_cores = Machine {
            cores: 28,
            ..a.clone()
        };
        assert_ne!(a.host_key(), more_cores.host_key());
        let key = a.host_key();
        assert_eq!(key.len(), 16);
        assert_eq!(
            key,
            crate::place_eval::sha256_hex(b"AMD EPYC 9B45\n16\n62")[..16]
        );
    }

    fn set(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    fn map(v: &[(&str, u64)]) -> BTreeMap<String, u64> {
        v.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect()
    }

    fn reader(t: &str) -> Result<BTreeMap<String, u64>> {
        Ok(serde_json::from_str(t)?)
    }

    fn put(dir: &Path, name: &str, text: &str) {
        let d = dir.join("t");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(name), text).unwrap();
    }

    #[test]
    fn only_the_issues_of_classes_that_occur_are_carried() {
        let tmp = tempfile::tempdir().unwrap();
        put(
            tmp.path(),
            "20261101T000000Z-t.json",
            r#"{"a/timeout": 1, "b/error": 2}"#,
        );
        let got = carried_issues(
            tmp.path(),
            "t",
            "20261102T000000Z-t.json",
            &set(&["a/timeout", "c/new"]),
            reader,
        );
        assert_eq!(got, map(&[("a/timeout", 1)]));
    }

    #[test]
    fn the_newest_earlier_file_is_used_and_the_file_itself_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        put(tmp.path(), "20261101T000000Z-t.json", r#"{"a/timeout": 1}"#);
        put(tmp.path(), "20261102T000000Z-t.json", r#"{"a/timeout": 2}"#);
        put(tmp.path(), "20261103T000000Z-t.json", r#"{"a/timeout": 3}"#);
        let got = carried_issues(
            tmp.path(),
            "t",
            "20261103T000000Z-t.json",
            &set(&["a/timeout"]),
            reader,
        );
        assert_eq!(got, map(&[("a/timeout", 2)]));
    }

    #[test]
    fn a_file_that_does_not_parse_is_skipped() {
        let tmp = tempfile::tempdir().unwrap();
        put(tmp.path(), "20261101T000000Z-t.json", r#"{"a/timeout": 1}"#);
        put(tmp.path(), "20261102T000000Z-t.json", "not json");
        let got = carried_issues(
            tmp.path(),
            "t",
            "20261103T000000Z-t.json",
            &set(&["a/timeout"]),
            reader,
        );
        assert_eq!(got, map(&[("a/timeout", 1)]));
    }

    #[test]
    fn no_earlier_file_carries_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let got = carried_issues(tmp.path(), "t", "x.json", &set(&["a/timeout"]), reader);
        assert_eq!(got, BTreeMap::new());
    }

    fn machine() -> Machine {
        Machine {
            host_id: "0123456789abcdef".into(),
            cpu_model: "cpu".into(),
            cores: 16,
            mem_total_mib: 1024,
            kernel: "6.12".into(),
        }
    }

    fn row(id: &str, status: Status, codes: &[(&str, u64)], constructs: &[&str]) -> Row {
        Row {
            design_id: format!("pulp/{id}"),
            cells_estimate: 20_000,
            status,
            slang_args: vec!["--ignore-assertions".into()],
            slang_args_applied: false,
            outcome: Outcome {
                status: Some(status),
                error_codes: codes.iter().map(|(c, n)| ((*c).to_owned(), *n)).collect(),
                constructs: constructs.iter().map(|c| (*c).to_owned()).collect(),
                first_error: (status != Status::Ok).then(|| "RTL0302 m".to_owned()),
                word: (status == Status::Ok).then_some(WordSize {
                    modules: 3,
                    ops: 120,
                    registers: 7,
                    ..WordSize::default()
                }),
                ..Outcome::default()
            },
            exit_code: Some(0),
            signal: None,
            wall_s: 1.25,
            max_rss_mib: 300,
            sampled_peak_mib: 310,
            leftover_processes: 0,
            loadavg_start: "1.00 2.00 3.00".into(),
            loadavg_end: "1.10 2.00 3.00".into(),
            log: "out/corpus/x.log".into(),
        }
    }

    fn sweep() -> Sweep {
        Sweep {
            schema_version: SCHEMA_VERSION,
            id: "20261028T120000Z-sc-elaborate".into(),
            target_id: "sc-elaborate".into(),
            corpus_version: "v0.1.0".into(),
            corpus_commit: "03d3".into(),
            corpus_path: "/nix/store/x".into(),
            siliconcraft_commit: "abc".into(),
            siliconcraft_dirty: false,
            flake_lock_sha256: "f".into(),
            tool_version: "slang".into(),
            timeout_s: 1800,
            mem_cap_mib: 24_576,
            machine: machine(),
            rows: vec![
                row("a.x", Status::Ok, &[], &[]),
                row(
                    "b.y",
                    Status::Error,
                    &[("RTL0302", 2), ("RTL0110", 1)],
                    &["expr/x", "stmt/y"],
                ),
                row("c.z", Status::Error, &[("RTL0302", 1)], &["expr/x"]),
            ],
            skipped: vec![Skipped {
                design_id: "pulp/d.w".into(),
                reason: "100M cells is above --max-size 5M".into(),
            }],
        }
    }

    #[test]
    fn the_file_round_trips_and_has_sorted_codes() {
        let s = sweep();
        let text = s.text().unwrap();
        assert_eq!(Sweep::parse(&text).unwrap(), s);
        let a = text.find("\"RTL0110\"").unwrap();
        let b = text.find("\"RTL0302\"").unwrap();
        assert!(a < b, "codes are not sorted");
        assert!(text.contains("\"status\": \"error\""), "{text}");
        assert!(
            text.contains("\"loadavg_start\": \"1.00 2.00 3.00\""),
            "{text}"
        );
        assert!(text.ends_with("}\n"));
    }

    #[test]
    fn a_wrong_schema_version_or_field_is_rejected() {
        let mut s = sweep();
        s.schema_version = 3;
        assert_eq!(
            s.text().unwrap_err().to_string(),
            "sweep schema version 3 is not 2"
        );
        let text =
            sweep()
                .text()
                .unwrap()
                .replacen("\"schema_version\": 2", "\"schema_version\": 1", 1);
        assert_eq!(
            Sweep::parse(&text).unwrap_err().to_string(),
            "sweep schema version 1 is not 2"
        );
        let text = sweep()
            .text()
            .unwrap()
            .replacen("\"wall_s\"", "\"wall\"", 1);
        assert!(Sweep::parse(&text).is_err());
    }

    #[test]
    fn a_result_file_is_never_rewritten() {
        let tmp = tempfile::tempdir().unwrap();
        let p = sweep().write(tmp.path()).unwrap();
        assert_eq!(
            p,
            tmp.path()
                .join("sc-elaborate/20261028T120000Z-sc-elaborate.json")
        );
        let e = sweep().write(tmp.path()).unwrap_err();
        assert!(e.to_string().contains("results are never rewritten"), "{e}");
    }

    #[test]
    fn the_summary_counts_variants_per_status_code_and_construct() {
        let s = sweep().summary();
        assert!(
            s.contains("pulp/a.x\tok\t1.2\t300\t1.00 2.00 3.00\t120\t7\t-\n"),
            "{s}"
        );
        assert!(
            s.contains("pulp/d.w\tskipped\t100M cells is above --max-size 5M\n"),
            "{s}"
        );
        assert!(s.contains("status: error 2, ok 1\n"), "{s}");
        assert!(
            s.contains("error code (variants): RTL0110 1, RTL0302 2\n"),
            "{s}"
        );
        assert!(
            s.contains("unsupported construct (variants): expr/x 2, stmt/y 1\n"),
            "{s}"
        );
        assert!(s.contains("slang error (variants): -\n"), "{s}");
    }

    #[test]
    fn utc_stamps_follow_the_calendar() {
        assert_eq!(utc_stamp(0), "19700101T000000Z");
        assert_eq!(utc_stamp(951_782_400), "20000229T000000Z");
        assert_eq!(utc_stamp(1_798_502_400 + 3_661), "20261229T010101Z");
    }
}
